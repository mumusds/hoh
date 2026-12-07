//! The formal live driver of TEST-014-05 (ADR-045 decision 6): three authenticated agents through the frozen
//! candidate's host, product, runner and persistence, each with a read-only tool turn read before and after its end,
//! a detach/reconnect, and one explicitly cancelled turn. Only scripts/product/adapter-live.sh runs it (ignored test);
//! its E-live environment puts the registered snapshot C' first on PATH and gives the login-status records in
//! `$HOH_LIVE_OUT/login-status/`. No new `HOH_LIVE_*` variable is read (S2D-R-404). The verdict of each turn comes
//! from [`super::verdict`] alone (DC-S2-VERDICT); every check below only produces its inputs.

#![allow(dead_code)]

use super::faults::{self, Family};
use super::host_io::{self, R, exchange, quoted, rows};
use super::judge::{self, Classes, Part};
use super::login;
use super::observe::{self, Observation};
use super::verdict::{
    self, Assertion, Cancel, Class, End, Fault, Outcome, Probe, Seen, Status, Turn,
};
use hoh_app::host::{Executor, Gate, Host, HostConfig, Outcome as Ended, Refusal, Started, Work};
use hoh_core::persistence::SessionStart;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::retry::FailureClass;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// How long the three normal turns may take, from the run's start to the cancel trigger: the three compat suites
/// (3 x SUITE_LIMIT, decision 4), claude's own retries of a 401 (about 10 retries, about 5 minutes, before its given-up
/// frame: the lead's input S2B2-R-204), and the turns themselves.
pub const LOOP: Duration = Duration::from_secs(60 * 60);
/// The bounded wait for the snapshot's three compat entries to be Verified (decision 4).
pub const COMPAT: Duration = Duration::from_secs(15 * 60);
/// How long the cancel turn may take to show its tool and its `sleep 120`.
pub const CANCEL_TOOL: Duration = Duration::from_secs(20 * 60);
/// The process groups' bound after the cancel (claude_live.rs:9-11).
pub const GONE: Duration = Duration::from_secs(16);
/// How long the run's cancel may take to end its turns.
pub const CLEANUP: Duration = Duration::from_secs(120);
/// The before-read cadence (decision 6: every <= 250 ms).
pub const POLL: Duration = Duration::from_millis(250);
/// The verdict's file and its raw evidence directory in HOH_LIVE_OUT (the scenario directory).
pub const VERDICT: &str = "publicstreams-live-verdict.json";
pub const RAW: &str = "publicstreams-live";
/// The developer task of the normal run and of the cancel run.
const TASK: &str = "T-T01405";
const CANCEL_TASK: &str = "T-T01405-CANCEL";
/// The roles of the normal run and their agents (decision 6: the default team).
pub const ROLES: [(&str, &str); 3] = [("developer", "claude"), ("qa", "pi"), ("reviewer", "codex")];

/// The markers of one check: each role's two file markers and its reply marker (decision 6, "夹具").
#[derive(Debug, Clone)]
pub struct Markers {
    pub files: BTreeMap<String, [(String, String); 2]>,
    pub reply: BTreeMap<String, String>,
}

fn random_hex() -> R<String> {
    use std::io::Read as _;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Markers {
    pub fn new() -> R<Markers> {
        let mut files = BTreeMap::new();
        let mut reply = BTreeMap::new();
        for (role, _) in ROLES {
            let file = |x: &str| -> R<(String, String)> {
                Ok((
                    format!("t014-05-{role}-{x}.txt"),
                    format!("HOH-T01405-{role}-{x}-{}", random_hex()?),
                ))
            };
            files.insert(role.to_owned(), [file("a")?, file("b")?]);
            reply.insert(
                role.to_owned(),
                format!("HOH-T01405-{role}-reply-{}", random_hex()?),
            );
        }
        Ok(Markers { files, reply })
    }

    /// The developer task's title (the Developer's prompt carries it).
    pub fn task(&self) -> String {
        let [(a, _), (b, _)] = &self.files["developer"];
        format!(
            "用你的读文件工具每个文件单独调用一次，读 `{a}` 与 `{b}`，把两行原样按这个顺序写进 `t014-05-result.md` 并提交这一处改动，\
             然后以 TaskResult 报告 COMPLETED。在你的公共回复（最终回答）里原样写出回复标记 {}。不要改其他文件。",
            self.reply["developer"]
        )
    }

    /// The criterion's text: QA's and the Reviewer's prompts are made by the product from the task and this text.
    pub fn criterion(&self) -> String {
        let [(qa_a, _), (qa_b, _)] = &self.files["qa"];
        let [(rv_a, _), (rv_b, _)] = &self.files["reviewer"];
        format!(
            "`t014-05-result.md` 含开发者两个文件的两行。验证与审查都须用读文件工具每个文件单独调用一次读出各自的两个文件并在报告中原样引用：\
             QA 读 `{qa_a}` 与 `{qa_b}`，并在公共回复里原样写出回复标记 {}；Reviewer 读 `{rv_a}` 与 `{rv_b}`，并在公共回复里原样写出回复标记 {}。",
            self.reply["qa"], self.reply["reviewer"]
        )
    }
}

/// The cancel turn's prompt (claude_live.rs:227-229: a background `sleep 120`; 2.1.318 refuses a lone foreground one).
pub const CANCEL_PROMPT: &str = "Use your Bash tool to run exactly this command and wait for it: `sleep 120 & wait`. Then report COMPLETED.";

/// The cancel trigger (decision 6, S2D-R-359): the three normal turns SETTLED, or one BLOCKED or FAILED, or the run at
/// a terminal state, or the first verification round closed; the first that happens.
pub fn cancel_trigger(
    states: &BTreeMap<String, String>,
    run_state: &str,
    round_closed: bool,
) -> Option<String> {
    if round_closed {
        return Some("the first verification round closed".to_owned());
    }
    if matches!(
        run_state,
        "BLOCKED" | "CANCELLED" | "FAILED" | "COMPLETED" | "INCOMPLETE"
    ) {
        return Some(format!("the run is {run_state}"));
    }
    if let Some((role, state)) = states
        .iter()
        .find(|(_, s)| matches!(s.as_str(), "FAILED" | "BLOCKED"))
    {
        return Some(format!("{role} {state}"));
    }
    if ROLES
        .iter()
        .all(|(role, _)| states.get(*role).is_some_and(|s| s == "SETTLED"))
    {
        return Some("the three turns SETTLED".to_owned());
    }
    None
}

/// The snapshot C' the check's PATH starts with (`<C'>/bin`, then `<C'>/node/bin`): its root and registration.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    pub registration: Value,
}

impl Snapshot {
    pub fn on_path(path: &std::ffi::OsStr) -> Option<Snapshot> {
        let mut dirs = std::env::split_paths(path);
        let bin = dirs.next()?;
        let root = std::fs::canonicalize(bin.parent()?).ok()?;
        if bin.file_name()? != "bin"
            || std::fs::canonicalize(dirs.next()?).ok()? != root.join("node/bin")
        {
            return None;
        }
        let registration =
            serde_json::from_slice(&std::fs::read(root.join("snapshot.json")).ok()?).ok()?;
        Some(Snapshot { root, registration })
    }

    pub fn agent(&self, agent: &str) -> &Value {
        &self.registration["agents"][agent]
    }

    pub fn implementation(&self, agent: &str) -> PathBuf {
        self.root.join(
            self.agent(agent)["implementation_relpath"]
                .as_str()
                .unwrap_or_default(),
        )
    }

    pub fn node(&self) -> PathBuf {
        self.root.join(
            self.registration["node"]["relpath"]
                .as_str()
                .unwrap_or_default(),
        )
    }

    pub fn id(&self) -> String {
        self.registration["snapshot_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

/// The product binary's WAL self-test probe.
fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    <sha2::Sha256 as sha2::Digest>::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> R<String> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// The fixture project: six seed files (mode 0444, checked by stat), the spec and the check plan, the team and a
/// zero repair budget; the specification's sha256 and the six files' blob hashes.
pub fn fixture(project: &Path, markers: &Markers) -> R<(String, BTreeMap<String, String>)> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(project)?;
    git(project, &["init", "-q"])?;
    let hooks = project.join(".git/hooks");
    for (key, value) in [
        ("user.name", "HoH live fixture"),
        ("user.email", "hoh-live@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", &hooks.display().to_string()),
    ] {
        git(project, &["config", key, value])?;
    }
    let [(dev_a, mark_a), (dev_b, mark_b)] = &markers.files["developer"];
    let spec = json!({"requirements": [{"id": "REQ-091", "title": "t014-05",
        "acceptance": [{"id": "AC-091-01", "test_id": "TEST-091-01", "body": markers.criterion()}]}]});
    let spec_text = super::app_common::spec::write(project, &spec, "result")?;
    let check = format!(
        "if grep -qx '{mark_a}' t014-05-result.md && grep -qx '{mark_b}' t014-05-result.md; then s=PASS; else s=FAIL; fi; \
         printf '{{\"schema_version\": \"1.0\", \"test_id\": \"TEST-091-01\", \"name\": \"test_091_01_result\", \"status\": \"%s\"}}\\n' \"$s\" \
         > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; test \"$s\" = PASS"
    );
    let plan = json!({"schema_version": "1.0", "plan_id": "t014-05", "checks": {"result":
        {"mode": "product", "artifacts": ["test-results.jsonl"], "timeout_seconds": 60, "argv": ["sh", "-c", check]}}});
    std::fs::write(project.join("README.md"), "# t014-05\n")?;
    std::fs::create_dir_all(project.join("tests"))?;
    std::fs::write(
        project.join("tests/check-plan.json"),
        serde_json::to_string_pretty(&plan)? + "\n",
    )?;
    for files in markers.files.values() {
        for (name, marker) in files {
            let path = project.join(name);
            std::fs::write(&path, format!("{marker}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))?;
            let mode = std::fs::metadata(&path)?.permissions().mode() & 0o777;
            if mode != 0o444 {
                return Err(format!("{name}: mode {mode:o}, not 0444").into());
            }
        }
    }
    let _ = (dev_a, dev_b);
    git(project, &["add", "."])?;
    git(project, &["commit", "-q", "-m", "t014-05 fixture"])?;
    let mut blobs = BTreeMap::new();
    for files in markers.files.values() {
        for (name, _) in files {
            blobs.insert(
                name.clone(),
                git(project, &["rev-parse", &format!("HEAD:{name}")])?
                    .trim()
                    .to_owned(),
            );
        }
    }
    let mut config =
        "config_version = \"1.0\"\n\n[budget]\nmax_protocol_repairs = 0\nmax_local_repairs = 0\n"
            .to_owned();
    for (role, agent) in [
        ("commander", "claude"),
        ("cto", "claude"),
        ("developer", "claude"),
        ("qa", "pi"),
        ("researcher", "pi"),
        ("reviewer", "codex"),
    ] {
        config.push_str(&format!("\n[team.{role}]\nagent = \"{agent}\"\n"));
    }
    std::fs::create_dir_all(project.join(".hoh"))?;
    std::fs::write(project.join(".hoh/config.toml"), config)?;
    Ok((sha256_hex(spec_text.as_bytes()), blobs))
}

/// The approved specification and its passed review (verification_live.rs's approve, for REQ-091).
fn approve(project: &Path, spec_sha: &str, criterion: &str) -> R {
    host_io::exec(
        project,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) SELECT 'sv', project_id, '{spec_sha}', 1 FROM projects;
             INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-091', 'sv', 't014-05', 1);
             INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES
               ('AC-091-01', 'REQ-091', 'sv', {}, 'result');
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) SELECT project_id, \
               'sv/review/fixture/reported', NULL, 'spec_review.reported', json_object('review_id', 'sv/review/fixture', \
               'spec_id', 'sv', 'spec_revision', 1, 'status', 'PASS', 'state', 'CURRENT', 'reasons', json_array(), \
               'session_id', 't01405-fixture-spec-reviewer', 'findings', json_array()), \
               strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM projects;",
            quoted(criterion)
        ),
    )
}

/// Run `run_id` RUNNING on the adopted specification with one READY developer task `task` titled `title`.
fn seed(project: &Path, run_id: &str, task: &str, title: &str) -> R {
    let run = quoted(run_id);
    let plan = json!({"run_id": run_id, "tasks": [{"task_id": task, "title": title}]}).to_string();
    host_io::exec(
        project,
        &format!(
            "UPDATE runs SET state = 'RUNNING', spec_id = 'sv' WHERE run_id = {run};
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
               ('{task}', {run}, 'sv', 'READY', 1, 'developer', 1, (SELECT coalesce(max(created_seq), 0) + 1 FROM tasks), 1);
             INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('{task}', 'REQ-091', 'sv');
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) SELECT project_id, \
               {run} || '/plan/live', {run}, 'plan.imported', {}, strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM runs \
               WHERE run_id = {run};",
            quoted(&plan)
        ),
    )
}

/// The product's executor for every role but the Commander, whose turns a fake answers by recording an assumption
/// (verification_live.rs's `Live`: no model turn is spent on supervision).
#[derive(Debug)]
struct Live {
    product: Arc<dyn Executor>,
    spec: String,
    turns: Arc<AtomicU32>,
}

impl Executor for Live {
    fn registry(&self) -> Option<Arc<hoh_app::host::agents::Registry>> {
        self.product.registry()
    }

    fn deliver(&self, work: &Work) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.product.deliver(work)
    }

    fn start(&self, work: &Work) -> Result<Started, Refusal> {
        if work.role == "commander" {
            self.commander(work)
        } else {
            self.product.start(work)
        }
    }

    fn open_session(
        &self,
        start: &SessionStart,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.product.open_session(start)
    }

    fn cancel(&self, work: &Work) -> bool {
        work.role != "commander" && self.product.cancel(work)
    }
}

impl Live {
    fn commander(&self, work: &Work) -> Result<Started, Refusal> {
        use std::os::unix::process::CommandExt as _;
        let transient = FailureClass::Transient { retry_after: None };
        let refusal = |reason: String| Refusal {
            reason,
            class: transient,
            detail: None,
            details: None,
        };
        self.turns.fetch_add(1, Ordering::SeqCst);
        let input = work
            .assignment
            .supervision
            .clone()
            .ok_or_else(|| refusal("NOT_SUPERVISION".to_owned()))?;
        let message = json!({
            "schema_version": "1.0", "message_id": format!("{}/answer", work.attempt_id), "run_id": work.run_id,
            "task_id": "-", "attempt_id": work.attempt_id, "sender_role": "commander",
            "recipient_role": "runtime", "role_epoch": input.role_epoch, "correlation_id": "c",
            "causation_id": input.wake, "idempotency_key": format!("{}/k", work.attempt_id),
            "expected_revision": input.run_revision, "spec_sha256": self.spec, "candidate_id": null,
            "kind": "decision",
            "payload": {"kind": "record_assumption", "statement": "nothing to change", "basis": "the wake"}
        });
        let messages = vec![json!({"nonce": input.nonce, "message": message}).to_string()];
        let mut child = Command::new("sh")
            .args(["-c", "read -r go; exit 0"])
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .process_group(0)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| refusal(format!("SPAWN: {e}")))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let gate = Gate::new(move || {
            use std::io::Write as _;
            let mut stdin = stdin.ok_or("no stdin")?;
            stdin.write_all(b"go\n").map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        let raw_log_path = format!(
            ".hoh/attempts/{}/raw.jsonl",
            work.attempt_id.replace('/', "%2F")
        );
        std::thread::spawn(move || {
            let status = child.wait();
            let until = Instant::now() + Duration::from_secs(5);
            let mut group_gone = hoh_agents::identity::group_empty(pid);
            while !group_gone && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
                group_gone = hoh_agents::identity::group_empty(pid);
            }
            let _ = end.send(Ended {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: "ended".to_owned(),
                group_gone,
                class: transient,
                observed: hoh_core::persistence::Observed {
                    messages,
                    raw_log_path: Some(raw_log_path),
                    ..Default::default()
                },
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

/// An attempt's raw log files by family (layout.rs:22-24 and the adapters' names).
fn raw_logs(project: &Path, attempt: &str, agent: &str) -> Vec<(Family, PathBuf)> {
    let dir = project
        .join(".hoh/attempts")
        .join(attempt.replace('/', "%2F"));
    let names: &[&str] = match agent {
        "codex" => &["app-server.stdout.jsonl", "exec.stdout.jsonl"],
        _ => &["stdout.jsonl"],
    };
    names
        .iter()
        .filter_map(|n| Family::of_log(agent, n).map(|f| (f, dir.join(n))))
        .collect()
}

/// What the driver followed of one attempt.
#[derive(Debug, Default)]
pub struct Followed {
    pub attempt: String,
    pub role: String,
    pub agent: String,
    pub pid: Option<u32>,
    pub start: Option<u64>,
    pub state: String,
    pub failure: Option<String>,
    pub cancel_requested: bool,
    pub observation: Observation,
    /// Fault frames read before any stop, and the ones read after it (`after_stop`, never evidence).
    pub faults: Vec<Fault>,
    pub after_stop: Vec<Value>,
    /// Counted before-reads: `(H_before, run snapshot, timeline items)`.
    pub before: Vec<(i64, Value, Vec<Value>)>,
    pub reconnect: Option<Value>,
    /// Fault-cancelled turns: whether the group was gone within 16 s (S2C-R-101). `None` when no fault cancel.
    pub left_within_16s: Option<bool>,
}

/// The first frames of `path` not yet read (complete lines only), with their byte offsets.
fn tail(path: &Path, from: &mut u64) -> Vec<(u64, Value)> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = usize::try_from(*from).unwrap_or(usize::MAX);
    while at < bytes.len() {
        let Some(n) = bytes[at..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let frame = serde_json::from_slice(&bytes[at..at + n]).unwrap_or(Value::Null);
        out.push((at as u64, frame));
        at += n + 1;
    }
    *from = at as u64;
    out
}

/// The detach/reconnect observation (decision 6): SSE from 0 until one public part of `attempt`, H0 = the last seq
/// received; disconnect; 2 s; H1 by getRun; reconnect after H0 until `: upto H`; the (H0, H] events against the
/// timeline. Blocking (hoh_client's stream); run on a thread of its own.
pub fn reconnect(info: &hoh_client::HostInfo, port: u16, run_id: &str, attempt: &str) -> Value {
    use hoh_client::{EventStream as Events, Frame};
    let result = (|| -> R<Value> {
        let mut first = Events::open(info, run_id, 0).map_err(|e| format!("{e:?}"))?;
        let until = Instant::now() + Duration::from_secs(120);
        let mut h0 = 0;
        loop {
            if Instant::now() > until {
                return Err("no public part of the attempt on the first stream".into());
            }
            match first.next_frame()? {
                Some(Frame::Event(e)) => {
                    h0 = e["seq"].as_i64().unwrap_or(h0);
                    let public = e["kind"].as_str().is_some_and(|k| k.starts_with("public."));
                    if public && e["payload"]["attempt_id"] == attempt {
                        break;
                    }
                }
                Some(Frame::Upto(_)) | None => {}
            }
        }
        drop(first);
        std::thread::sleep(Duration::from_secs(2));
        let (_, run) = host_io::exchange_blocking(
            port,
            &info.token,
            "GET",
            &format!("/v1/runs/{run_id}"),
            None,
        )?;
        let h1 = run["watermark"].as_i64().unwrap_or(0);
        let mut second = Events::open(info, run_id, h0).map_err(|e| format!("{e:?}"))?;
        let mut replayed = Vec::new();
        let upto = loop {
            if Instant::now() > until {
                return Err("no `: upto H` on the second stream".into());
            }
            match second.next_frame()? {
                Some(Frame::Event(e)) => replayed.push(e),
                Some(Frame::Upto(h)) => break h,
                None => {}
            }
        };
        let items = host_io::timeline_blocking(port, &info.token, run_id, h0, upto)?;
        let seqs: Vec<i64> = replayed
            .iter()
            .filter_map(|e| e["seq"].as_i64())
            .filter(|s| *s <= upto)
            .collect();
        let timeline: Vec<i64> = items.iter().filter_map(|i| i["seq"].as_i64()).collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        sorted.dedup();
        let once_in_order = sorted == seqs;
        let holds = reconnect_holds(once_in_order, &seqs, &timeline, upto, h1);
        Ok(
            json!({"h0": h0, "h1": h1, "h": upto, "replayed": seqs, "timeline": timeline, "holds": holds}),
        )
    })();
    // An error is not observed: it is not a failing product action (S2C-R-103).
    result.unwrap_or_else(|e| json!({"error": e.to_string(), "not_observed": true}))
}

/// The run's attempts of the normal roles (not the Commander's).
fn attempts(project: &Path, run_id: &str) -> R<Vec<Value>> {
    let found = rows(
        project,
        &format!(
            "SELECT a.attempt_id, a.state, a.pid, a.failure_reason, a.cancel_requested, a.agent, t.role, t.task_id \
             FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = {} AND t.role != 'commander' \
             ORDER BY a.attempt_id",
            quoted(run_id)
        ),
    )?;
    Ok(found.as_array().cloned().unwrap_or_default())
}

/// The committed public events of `attempt` (seq, kind, payload) and their body texts: the payload's inline `text`,
/// else its `refs` segments read from the project's objects (persistence/public.rs `body`); test code, read after the
/// stop as product_public_streams/mod.rs:195 does.
fn public_parts(project: &Path, attempt: &str) -> R<Vec<Part>> {
    let found = rows(
        project,
        &format!(
            "SELECT seq, kind, payload_json FROM events WHERE kind LIKE 'public.%' AND \
             json_extract(payload_json, '$.attempt_id') = {} ORDER BY seq",
            quoted(attempt)
        ),
    )?;
    let mut parts = Vec::new();
    for r in found.as_array().into_iter().flatten() {
        let payload: Value = r["payload_json"]
            .as_str()
            .and_then(|p| serde_json::from_str(p).ok())
            .unwrap_or(Value::Null);
        let text = match payload["text"].as_str() {
            Some(t) => t.to_owned(),
            None => {
                let mut joined = Vec::new();
                for seg in payload["refs"].as_array().into_iter().flatten() {
                    let rel = seg["path"]
                        .as_str()
                        .ok_or("a public segment without its path")?;
                    joined.extend(std::fs::read(project.join(rel))?);
                }
                String::from_utf8_lossy(&joined).into_owned()
            }
        };
        parts.push(Part::of(
            r["seq"].as_u64().unwrap_or_default(),
            r["kind"].as_str().unwrap_or_default(),
            &payload,
            text,
        ));
    }
    Ok(parts)
}

/// Everything the check observed, for the verdict file.
#[derive(Debug, Default)]
pub struct Watch {
    pub followed: BTreeMap<String, Followed>,
    pub fault_cancel: Option<Fault>,
    pub other_cancel: Option<String>,
    pub cancel_answers: Vec<Value>,
    pub run_state: String,
    pub timed_out: bool,
}

/// The driver's run: everything up to the verdict file, in the K0 directory `world`. The returned value says whether
/// the host stopped and the turns' processes are gone (only then is `world` removed).
pub async fn run(
    out: &Path,
    path: &std::ffi::OsString,
    snap: &Snapshot,
    world: &Path,
) -> R<(Value, bool, bool)> {
    let raw = out.join(RAW);
    std::fs::create_dir_all(raw.join("login-status"))?;
    let mut logins = BTreeMap::new();
    for agent in ["claude", "codex", "pi"] {
        let record = login::read(out, agent);
        for ext in ["json", "stdout", "stderr"] {
            let from = out.join("login-status").join(format!("{agent}.{ext}"));
            if from.is_file() {
                std::fs::copy(
                    &from,
                    raw.join("login-status").join(format!("{agent}.{ext}")),
                )?;
            }
        }
        logins.insert(agent.to_owned(), record);
    }
    let markers = Markers::new()?;
    let project = world.join("project");
    let (spec_sha, blobs) = fixture(&project, &markers)?;
    let gate = std::fs::canonicalize(env!("CARGO_BIN_EXE_hoh"))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let xdg = |var: &str, default: &str| {
        std::env::var_os(var).map_or_else(|| home.join(default), PathBuf::from)
    };
    let mut owned = vec![std::fs::canonicalize(world)?, std::fs::canonicalize(out)?];
    if let Some(tmp) = std::env::var_os("TMPDIR").and_then(|t| std::fs::canonicalize(t).ok()) {
        owned.push(tmp);
    }
    let classes = Classes {
        snapshot: snap.root.clone(),
        owned,
        home: home.clone(),
        xdg_config: xdg("XDG_CONFIG_HOME", ".config"),
        xdg_cache: xdg("XDG_CACHE_HOME", ".cache"),
    };
    let mut config = HostConfig::product_with(
        &project,
        hoh_core::config::Config::default(),
        env!("CARGO_BIN_EXE_hoh").into(),
        Arc::new(hoh_app::host::agents::Registry::new(path.clone())),
        None,
    );
    config.port = 0;
    config.store.wal_probe = Some(probe());
    let commander_turns = Arc::new(AtomicU32::new(0));
    let runner = config
        .runner
        .as_mut()
        .ok_or("the product's host has no runner")?;
    runner.context.commander_dir = Some(world.join("state/hoh/commander"));
    runner.executor = Arc::new(Live {
        product: runner.executor.clone(),
        spec: spec_sha.clone(),
        turns: commander_turns.clone(),
    });
    let at = Instant::now();
    let host = Host::start(config).await?;
    let info = hoh_client::HostInfo {
        pid: std::process::id(),
        socket: host.socket.clone(),
        token: host.token.clone(),
    };
    let mut observations = json!({});
    let outcome = async {
        approve(&project, &spec_sha, &markers.criterion())?;
        let run_id = host_io::started(&host, "t01405-run", "TEST-014-05 public streams").await?;
        seed(&project, &run_id, TASK, &markers.task())?;
        let watch = follow(&host, &info, &project, &run_id, snap, &classes, &gate).await?;
        let drained = drained(&project).await;
        // After reads: the turns ended and their pids gone.
        let mut after = BTreeMap::new();
        for (role, f) in &watch.followed {
            let gone = f
                .pid
                .zip(f.start)
                .is_none_or(|(p, s)| !observe::alive(p, s));
            let (_, run) = exchange(&host, "GET", &format!("/v1/runs/{run_id}"), None).await?;
            let h = run["watermark"].as_i64().unwrap_or(0);
            let items = {
                let (port, token, run_id) = (host.port, host.token.clone(), run_id.clone());
                tokio::task::spawn_blocking(move || {
                    host_io::timeline_blocking(port, &token, &run_id, 0, h)
                        .map_err(|e| e.to_string())
                })
                .await??
            };
            after.insert(role.clone(), (gone, h, run, items));
        }
        let cancel_turn = cancel_turn(&host, &info, &project, snap, &classes, &gate).await;
        Ok::<_, Box<dyn std::error::Error>>((run_id, watch, drained, after, cancel_turn))
    }
    .await;
    let sessions = host_io::native_sessions(&project).unwrap_or_default();
    let project_id = rows(&project, "SELECT project_id FROM projects")
        .ok()
        .and_then(|r| r[0]["project_id"].as_str().map(str::to_owned));
    let manifest = std::fs::read(project.join(".hoh/compat-manifest.json")).ok();
    let stopped = host.shutdown().await;
    let killed = project_id
        .as_deref()
        .map(host_io::kill_marked)
        .unwrap_or_default();
    // Every turn's process gone: none carries the project's marker any more.
    let cleared = project_id.as_deref().is_some_and(|id| {
        let until = Instant::now() + GONE;
        loop {
            let left = marked(id);
            if left.is_empty() {
                break true;
            }
            if Instant::now() > until {
                break false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    if let Some(m) = &manifest {
        std::fs::write(raw.join("compat-manifest.json"), m)?;
    }
    let kept = keep_logs(&project, &raw.join("turns"))?;
    observations["elapsed_seconds"] = json!(at.elapsed().as_secs());
    observations["commander_turns"] = json!(commander_turns.load(Ordering::SeqCst));
    observations["killed_after_stop"] = json!(killed);
    observations["cleared"] = json!(cleared);
    observations["raw_logs"] = kept;
    observations["snapshot"] = json!({"root": snap.root, "snapshot_id": snap.id()});
    let verdict = match outcome {
        Ok((run_id, watch, drained, after, cancel_turn)) => {
            match judge_check(
                &project,
                &raw,
                snap,
                &markers,
                &blobs,
                &logins,
                &run_id,
                &watch,
                drained,
                &after,
                cancel_turn,
                manifest.as_deref(),
                &sessions,
                observations,
            ) {
                Ok(v) => v,
                Err(e) => {
                    json!({"status": "FAIL", "detail": format!("the driver stopped: {e}"), "sessions": [],
                                 "fields": {}, "observations": {}})
                }
            }
        }
        Err(e) => {
            json!({"status": "FAIL", "detail": format!("the driver stopped: {e}"), "sessions": sessions,
                         "fields": {}, "observations": observations})
        }
    };
    Ok((verdict, cleared, stopped))
}

/// Processes carrying the project's attempt marker (name and project id compared only).
fn marked(project_id: &str) -> Vec<u32> {
    let marker = format!("{}={project_id}/", hoh_app::host::ATTEMPT_ENV);
    std::fs::read_dir("/proc")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
                .filter(|pid| *pid != std::process::id())
                .filter(|pid| {
                    std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| {
                        env.split(|b| *b == 0)
                            .any(|v| v.starts_with(marker.as_bytes()))
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The turns' raw logs copied into `into/<attempt>/`: each one's name, size and sha256.
fn keep_logs(project: &Path, into: &Path) -> R<Value> {
    let mut kept = Vec::new();
    let Ok(attempts) = std::fs::read_dir(project.join(".hoh/attempts")) else {
        return Ok(json!([]));
    };
    for attempt in attempts.flatten().filter(|e| e.path().is_dir()) {
        let target = into.join(attempt.file_name());
        std::fs::create_dir_all(&target)?;
        for file in std::fs::read_dir(attempt.path())?
            .flatten()
            .filter(|e| e.path().is_file())
        {
            std::fs::copy(file.path(), target.join(file.file_name()))?;
            let (sha256, bytes) = hoh_core::objects::hash_file(&file.path())?;
            kept.push(json!({"attempt": attempt.file_name().to_string_lossy(),
                             "name": file.file_name().to_string_lossy(), "bytes": bytes, "sha256": sha256}));
        }
    }
    Ok(Value::Array(kept))
}

/// Wait, at most [`CLEANUP`], until none of the project's attempts is left unended: those left.
async fn drained(project: &Path) -> Value {
    let until = Instant::now() + CLEANUP;
    loop {
        let left = rows(
            project,
            "SELECT attempt_id, state FROM attempts WHERE state IN ('PREPARED', 'STARTING', 'RUNNING')",
        )
        .unwrap_or_else(|e| json!([{"error": e.to_string()}]));
        if left.as_array().is_some_and(Vec::is_empty) || Instant::now() > until {
            return left;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Follow the normal run until the cancel trigger (or a fault frame) and cancel it: every attempt sampled, its raw log
/// tailed against the rule table, its counted before-reads taken, its reconnect observed once.
async fn follow(
    host: &Host,
    info: &hoh_client::HostInfo,
    project: &Path,
    run_id: &str,
    snap: &Snapshot,
    classes: &Classes,
    gate: &Path,
) -> R<Watch> {
    let mut watch = Watch::default();
    let mut offsets: BTreeMap<PathBuf, u64> = BTreeMap::new();
    let mut frames: BTreeMap<PathBuf, Vec<Value>> = BTreeMap::new();
    let mut reconnects: BTreeMap<String, std::thread::JoinHandle<Value>> = BTreeMap::new();
    let until = Instant::now() + LOOP;
    let _ = snap;
    loop {
        let found = attempts(project, run_id)?;
        let mut states = BTreeMap::new();
        for a in &found {
            let attempt = a["attempt_id"].as_str().unwrap_or_default().to_owned();
            let role = a["role"].as_str().unwrap_or_default().to_owned();
            let agent = a["agent"].as_str().unwrap_or_default().to_owned();
            let f = watch.followed.entry(role.clone()).or_default();
            if !f.attempt.is_empty() && f.attempt != attempt {
                // A second attempt of a role: kept under its own key, counted by the verdict (decision 6, "夹具").
                watch
                    .other_cancel
                    .get_or_insert_with(|| format!("{role}: a second attempt {attempt}"));
            }
            f.attempt.clone_from(&attempt);
            f.role.clone_from(&role);
            f.agent.clone_from(&agent);
            f.state = a["state"].as_str().unwrap_or_default().to_owned();
            f.failure = a["failure_reason"].as_str().map(str::to_owned);
            f.cancel_requested = a["cancel_requested"].as_i64() == Some(1);
            if let Some(pid) = a["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) {
                if f.pid != Some(pid) {
                    f.pid = Some(pid);
                    f.start = observe::stat(pid).map(|(_, s)| s);
                }
                if f.state == "RUNNING" {
                    f.observation.sample(pid, &agent, classes, gate);
                }
            }
            states.insert(role.clone(), f.state.clone());
            // The raw log against the rule table; a fault frame read before any stop cancels the run at once.
            for (family, log) in raw_logs(project, &attempt, &agent) {
                let from = offsets.entry(log.clone()).or_insert(0);
                let all = frames.entry(log.clone()).or_default();
                for (offset, frame) in tail(&log, from) {
                    all.push(frame);
                    let i = all.len() - 1;
                    if let Some(rule) = faults::rule_of(family, all, i) {
                        let at = format!(
                            "{}:{}@{offset}",
                            log.file_name().unwrap_or_default().to_string_lossy(),
                            i + 1
                        );
                        let fault = Fault {
                            family,
                            rule,
                            attempt: attempt.clone(),
                            at,
                        };
                        if fault_cancels_now(
                            watch.fault_cancel.is_some(),
                            watch.other_cancel.is_some(),
                            f.cancel_requested,
                        ) {
                            let (_, answers) = host_io::cancel(
                                host,
                                project,
                                run_id,
                                "t01405-fault",
                                "TEST-014-05: a fault frame",
                            )
                            .await;
                            watch.cancel_answers.push(answers);
                            watch.fault_cancel = Some(fault.clone());
                            f.faults.push(fault);
                        } else {
                            f.after_stop.push(
                                json!({"rule": rule.id, "tag": rule.tag.as_str(), "at": fault.at}),
                            );
                        }
                    }
                }
            }
            // A counted before-read (decision 6, "结束前后读").
            if f.state == "RUNNING"
                && let (Some(pid), Some(start)) = (f.pid, f.start)
                && observe::alive(pid, start)
            {
                let (_, run) = exchange(host, "GET", &format!("/v1/runs/{run_id}"), None).await?;
                let h = run["watermark"].as_i64().unwrap_or(0);
                let items = {
                    let (port, token, run_id) = (host.port, host.token.clone(), run_id.to_owned());
                    tokio::task::spawn_blocking(move || {
                        host_io::timeline_blocking(port, &token, &run_id, 0, h)
                            .map_err(|e| e.to_string())
                    })
                    .await??
                };
                let still = rows(
                    project,
                    &format!(
                        "SELECT state, pid FROM attempts WHERE attempt_id = {}",
                        quoted(&attempt)
                    ),
                )?;
                if still[0]["state"] == "RUNNING"
                    && still[0]["pid"].as_u64() == Some(u64::from(pid))
                    && observe::alive(pid, start)
                {
                    f.before.push((h, run, items));
                }
                // The reconnect, once, when the attempt has a committed public part.
                if !reconnects.contains_key(&role)
                    && rows(
                        project,
                        &format!(
                            "SELECT count(*) AS n FROM events WHERE kind LIKE 'public.%' AND \
                        json_extract(payload_json, '$.attempt_id') = {}",
                            quoted(&attempt)
                        ),
                    )?[0]["n"]
                        .as_i64()
                        > Some(0)
                {
                    let (info, port, run_id, attempt) =
                        (info.clone(), host.port, run_id.to_owned(), attempt.clone());
                    reconnects.insert(
                        role.clone(),
                        std::thread::spawn(move || reconnect(&info, port, &run_id, &attempt)),
                    );
                }
            }
        }
        let run_now = rows(
            project,
            &format!(
                "SELECT state, (SELECT count(*) FROM events WHERE run_id = {r} AND kind = 'verification.round_closed') \
                 AS closed FROM runs WHERE run_id = {r}",
                r = quoted(run_id)
            ),
        )?;
        watch.run_state = run_now[0]["state"].as_str().unwrap_or_default().to_owned();
        let closed = run_now[0]["closed"].as_i64().unwrap_or(0) > 0;
        if watch.fault_cancel.is_some() {
            break;
        }
        if let Some(why) = cancel_trigger(&states, &watch.run_state, closed) {
            let (_, answers) = host_io::cancel(
                host,
                project,
                run_id,
                "t01405-done",
                &format!("TEST-014-05: {why}"),
            )
            .await;
            watch.cancel_answers.push(answers);
            watch.other_cancel = Some(why);
            break;
        }
        if Instant::now() > until {
            let (_, answers) = host_io::cancel(
                host,
                project,
                run_id,
                "t01405-late",
                "TEST-014-05: out of time",
            )
            .await;
            watch.cancel_answers.push(answers);
            watch.other_cancel = Some(format!("no cancel trigger within {} s", LOOP.as_secs()));
            watch.timed_out = true;
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    for (role, handle) in reconnects {
        let seen = handle.join().unwrap_or_else(
            |_| json!({"error": "the reconnect thread panicked", "not_observed": true}),
        );
        if let Some(f) = watch.followed.get_mut(&role) {
            f.reconnect = Some(seen);
        }
    }
    // Fault-cancelled turns: the group must be gone within 16 s (S2C-R-101). Read-only; no signal is sent.
    if watch.fault_cancel.is_some() {
        let world = std::fs::canonicalize(world_of(project)).unwrap_or_else(|_| world_of(project));
        for f in watch.followed.values_mut() {
            if let Some(pid) = f.pid {
                let gone = observe_cleanup(Instant::now(), || {
                    super::procs::left_after(pid, &[], &world).is_ok_and(|left| left.is_empty())
                })
                .await;
                f.left_within_16s = Some(gone.is_some());
            }
        }
    }
    Ok(watch)
}

/// The controlled cancel turn (decision 6, "受控取消回合"): a run of its own with claude's developer task running a
/// background `sleep 120`; once its Bash tool part is committed and the sleep descends from the attempt's pid, a
/// required detach/reconnect, then CancelRun; the cancel ladder, the prefix, the gap and the groups within 16 s.
async fn cancel_turn(
    host: &Host,
    info: &hoh_client::HostInfo,
    project: &Path,
    snap: &Snapshot,
    classes: &Classes,
    gate: &Path,
) -> Value {
    let result = async {
        let run_id = host_io::started(host, "t01405-cancel", "TEST-014-05 cancel").await?;
        seed(project, &run_id, CANCEL_TASK, CANCEL_PROMPT)?;
        let until = Instant::now() + CANCEL_TOOL;
        let mut observation = Observation::default();
        let (attempt, pid, start, sleeps) = loop {
            let found = attempts(project, &run_id)?;
            if let Some(a) = found.iter().find(|a| a["task_id"] == CANCEL_TASK) {
                let attempt = a["attempt_id"].as_str().unwrap_or_default().to_owned();
                if let Some(pid) = a["pid"].as_u64().and_then(|p| u32::try_from(p).ok())
                    && a["state"] == "RUNNING"
                {
                    observation.sample(pid, "claude", classes, gate);
                    let tool = rows(project, &format!("SELECT count(*) AS n FROM events WHERE kind = 'public.tool_started' \
                        AND json_extract(payload_json, '$.attempt_id') = {}", quoted(&attempt)))?[0]["n"].as_i64() > Some(0);
                    let sleeps = super::procs::tool_sleeps(&std::fs::canonicalize(world_of(project))?, pid);
                    if tool && !sleeps.is_empty() {
                        break (attempt, pid, observe::stat(pid).map(|(_, s)| s), sleeps);
                    }
                }
                if matches!(a["state"].as_str(), Some("SETTLED" | "FAILED" | "CANCELLED")) {
                    return Ok::<Value, Box<dyn std::error::Error>>(json!({"status": "FAIL", "attempt": attempt,
                        "detail": format!("the cancel turn ended {} before its tool was seen", a["state"]),
                        "failure": a["failure_reason"], "observation": observation.json()}));
                }
            }
            if Instant::now() > until {
                return Ok(json!({"status": "FAIL", "detail": "no Bash tool with its sleep 120 within the bound",
                                 "observation": observation.json()}));
            }
            tokio::time::sleep(POLL).await;
        };
        let reconnected = {
            let (info, port, r, a) = (info.clone(), host.port, run_id.clone(), attempt.clone());
            tokio::task::spawn_blocking(move || reconnect(&info, port, &r, &a)).await?
        };
        let before = public_parts(project, &attempt)?;
        let (accepted, answers) = host_io::cancel(host, project, &run_id, "t01405-cancel-turn", "TEST-014-05: the controlled cancel").await;
        let at = Instant::now();
        let gone = super::procs::clear_by(at, GONE, || {
            super::procs::left_after(pid, &sleeps, &world_of(project)).is_ok_and(|l| l.is_empty())
        })
        .await;
        let _ = drained(project).await;
        let row = rows(project, &format!("SELECT state, cancel_requested, failure_reason FROM attempts WHERE attempt_id = {}", quoted(&attempt)))?;
        let after = public_parts(project, &attempt)?;
        let ladder = rows(project, &format!("SELECT seq, kind, created_at FROM events WHERE kind LIKE 'cancel.%' AND \
            (json_extract(payload_json, '$.attempt_id') = {a} OR run_id = {r}) ORDER BY seq", a = quoted(&attempt), r = quoted(&run_id)))?;
        let mut problems = Vec::new();
        if row[0]["state"] != "CANCELLED" || row[0]["cancel_requested"].as_i64() != Some(1) {
            problems.push(format!("the attempt is {} with cancel_requested {}", row[0]["state"], row[0]["cancel_requested"]));
        }
        let kinds: Vec<&str> = ladder.as_array().into_iter().flatten().filter_map(|e| e["kind"].as_str()).collect();
        let ordered = kinds.first() == Some(&"cancel.native_cancel") && kinds.last() == Some(&"cancel.reaped");
        if !ordered {
            problems.push(format!("cancel ladder {kinds:?}"));
        }
        let prefix: Vec<(u64, Value)> = before.iter().map(|p| (p.seq, json!(p.text))).collect();
        let whole: Vec<(u64, Value)> = after.iter().map(|p| (p.seq, json!(p.text))).collect();
        if let Err(e) = judge::before_is_prefix(&prefix, &whole) {
            problems.push(e);
        }
        let open_tool = after.iter().any(|p| p.kind == "public.tool_started")
            && !after.iter().any(|p| p.kind == "public.tool_completed");
        let gap = after.iter().any(|p| p.kind == "public.gap");
        if open_tool && !gap {
            problems.push("the open tool part has no public.gap".to_owned());
        }
        if gone.is_none() {
            problems.push(format!("claude's group, the sleep's group or a repository process is left after {} s", GONE.as_secs()));
        }
        if reconnected["holds"] != true {
            problems.push(format!("reconnect: {reconnected}"));
        }
        let implementation = snap.implementation("claude");
        problems.extend(observation.problems("claude", &snap.root, &implementation, &snap.node()));
        Ok(json!({"status": if problems.is_empty() { "PASS" } else { "FAIL" }, "attempt": attempt, "run_id": run_id,
                  "state": row[0]["state"], "pid": pid, "failure": row[0]["failure_reason"],
                  "start": start, "accepted": accepted, "answers": answers, "gone_after_ms": gone.map(|d| d.as_millis()),
                  "ladder": ladder, "reconnect": reconnected, "open_tool_had_gap": open_tool && gap,
                  "problems": problems, "observation": observation.json()}))
    }
    .await;
    result.unwrap_or_else(
        |e| json!({"status": "FAIL", "detail": format!("the cancel turn stopped: {e}")}),
    )
}

/// The K0 world directory of the project (its parent).
fn world_of(project: &Path) -> PathBuf {
    project
        .parent()
        .map_or_else(|| project.to_path_buf(), Path::to_path_buf)
}

/// Each normal turn's assertions (items 1-7) as verdict inputs, the verdicts, the four fields and the verdict file.
#[allow(clippy::too_many_arguments)]
fn judge_check(
    project: &Path,
    raw: &Path,
    snap: &Snapshot,
    markers: &Markers,
    blobs: &BTreeMap<String, String>,
    logins: &BTreeMap<String, login::Record>,
    run_id: &str,
    watch: &Watch,
    drained: Value,
    after: &BTreeMap<String, (bool, i64, Value, Vec<Value>)>,
    cancel_turn: Value,
    manifest: Option<&[u8]>,
    sessions: &[Value],
    mut observations: Value,
) -> R<Value> {
    let manifest: Value = manifest
        .and_then(|m| serde_json::from_slice(m).ok())
        .unwrap_or(Value::Null);
    let normal: Vec<(String, String)> = ROLES
        .iter()
        .map(|(role, agent)| {
            let state = watch
                .followed
                .get(*role)
                .map(|f| f.state.clone())
                .unwrap_or_default();
            ((*agent).to_owned(), state)
        })
        .collect();
    let normal_ref: Vec<(&str, &str)> = normal
        .iter()
        .map(|(agent, state)| (agent.as_str(), state.as_str()))
        .collect();
    let successes = normal_successes(&normal_ref, &cancel_turn);
    // The run's activity facts as the projection counts them (ui/baseline.rs:133-138), for the 455 rule.
    let activities: Vec<judge::Activity> = rows(
        project,
        &format!(
            "SELECT seq, payload_json FROM events WHERE run_id = {} \
        AND kind IN ('public.activity', 'public.usage') ORDER BY seq",
            quoted(run_id)
        ),
    )?
    .as_array()
    .into_iter()
    .flatten()
    .map(|r| {
        let p: Value = r["payload_json"]
            .as_str()
            .and_then(|p| serde_json::from_str(p).ok())
            .unwrap_or(Value::Null);
        judge::Activity {
            seq: r["seq"].as_u64().unwrap_or_default(),
            attempt: p["attempt_id"].as_str().unwrap_or_default().to_owned(),
            activity: p["activity"].as_str().map(str::to_owned),
            usage: p.get("usage").filter(|u| !u.is_null()).cloned(),
            current: p["current"] != Value::Bool(false),
        }
    })
    .collect();
    let mut turns = Vec::new();
    let mut turn_obs = serde_json::Map::new();
    for (role, agent) in ROLES {
        let probe = logins.get(agent).map_or(Probe::Unknown, |r| r.probe);
        let Some(f) = watch.followed.get(role) else {
            let binding = rows(
                project,
                &format!(
                    "SELECT blocked_reason, missing_json FROM role_bindings WHERE run_id = {} AND role = {}",
                    quoted(run_id),
                    quoted(role)
                ),
            )
            .ok()
            .and_then(|rows| rows.as_array().and_then(|rows| rows.first().cloned()));
            let blocked = binding
                .as_ref()
                .and_then(|row| row["blocked_reason"].as_str())
                .unwrap_or("");
            let missing = binding
                .as_ref()
                .and_then(|row| row["missing_json"].as_str())
                .unwrap_or("");
            let login = [blocked, missing].iter().any(|text| {
                text.contains("AUTH") || text.contains("Login") || text.contains("BLOCKED_AUTH")
            });
            let outcome = if login {
                Outcome::RefusedBeforeStart {
                    login: true,
                    reason: if blocked.is_empty() {
                        missing.to_owned()
                    } else {
                        blocked.to_owned()
                    },
                }
            } else {
                Outcome::NotStarted {
                    upstream: upstream_agent(role).to_owned(),
                    cause: format!("no {role} attempt; run {}", watch.run_state),
                }
            };
            turns.push(Turn {
                name: agent.to_owned(),
                family: if agent == "codex" {
                    Family::CodexAppServer
                } else if agent == "pi" {
                    Family::Pi
                } else {
                    Family::Claude
                },
                probe,
                outcome,
                raw_log: false,
                frames: Vec::new(),
                cancel: watch.fault_cancel.clone().map(Cancel::Fault),
                latch: None,
                same_agent_success: false,
                assertions: Vec::new(),
            });
            continue;
        };
        let logs = raw_logs(project, &f.attempt, agent);
        let (family, log) = logs
            .iter()
            .find(|(_, p)| p.is_file())
            .cloned()
            .unwrap_or_else(|| {
                logs.first()
                    .cloned()
                    .unwrap_or((Family::Claude, PathBuf::new()))
            });
        let raw_bytes = std::fs::read(&log).unwrap_or_default();
        let parts = public_parts(project, &f.attempt)?;
        let mut a = Vec::new();
        let fault = watch.fault_cancel.is_some();
        let other_cancel = watch.other_cancel.is_some();
        let record_assertions = f.pid.is_some();
        let no_part_before_f =
            no_part_before_fault(&f.attempt, &log, &parts, watch.fault_cancel.as_ref());
        let unsettled = f.state != "SETTLED" && f.state != "FAILED";
        let output = if fault || (other_cancel && unsettled) {
            Class::NeedsAgentOutputAfterF
        } else {
            Class::PreFFact
        };
        let mut push = |name: &str, class: Class, r: Result<(), String>| {
            if !record_assertions {
                return;
            }
            let seen = match r {
                Ok(()) => seen_of(true, "", fault, other_cancel, class),
                Err(why) => seen_of(false, &why, fault, other_cancel, class),
            };
            a.push(Assertion::new(name, class, seen));
        };
        // 1. The native session id from the raw frames equals the sessions row.
        let native = rows(
            project,
            &format!(
                "SELECT s.native_id FROM sessions s JOIN attempts a ON a.session_id = s.session_id \
            WHERE a.attempt_id = {}",
                quoted(&f.attempt)
            ),
        )?;
        let native_id = native[0]["native_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        push(
            "native_session",
            assertion_class_before_f("native_session", no_part_before_f),
            if !native_id.is_empty() && String::from_utf8_lossy(&raw_bytes).contains(&native_id) {
                Ok(())
            } else {
                Err(format!(
                    "native session {native_id:?} is not in {}",
                    log.display()
                ))
            },
        );
        // 2. Tool pairs with both files, and each part's identity at its frame.
        let files: Vec<(&str, &str)> = markers.files[role]
            .iter()
            .map(|(n, m)| (n.as_str(), m.as_str()))
            .collect();
        push(
            "tool_pairs",
            output,
            if judge::tool_pairs(&parts) >= 2 {
                Ok(())
            } else {
                Err(format!("{} tool pairs", judge::tool_pairs(&parts)))
            },
        );
        push(
            "frame_identity",
            assertion_class_before_f("frame_identity", no_part_before_f),
            judge::parts_locate_frames(&parts, &raw_bytes),
        );
        // 3. Markers on the persisted side, and every public part's seq against its raw offset (S2D-F-203, F-204).
        push(
            "markers",
            output,
            judge::markers_hold(&parts, &raw_bytes, &markers.reply[role], &files),
        );
        push(
            "seq_order",
            Class::PreFFact,
            judge::seq_follows_raw_order(&parts),
        );
        push(
            "complete_with_native_end",
            Class::ProductAction,
            judge::no_invented_complete(&parts, |p| judge::native_end_after(&parts, p, &raw_bytes)),
        );
        if role == "developer" {
            let [(_, ma), (_, mb)] = &markers.files["developer"];
            let shown = git(project, &["log", "--all", "-p", "--", "t014-05-result.md"])
                .unwrap_or_default();
            let (ia, ib) = (shown.find(ma.as_str()), shown.find(mb.as_str()));
            push(
                "result_file",
                output,
                if ia.is_some() && ib.is_some() {
                    Ok(())
                } else {
                    Err("t014-05-result.md lacks a marker".to_owned())
                },
            );
        }
        // 4. The counted before-reads (H_before below the attempt's terminal `attempt.moved`), the usage oracle and
        // the 455 rule at each, claude's usage only from its `result`; the prefix before the end.
        let terminal_seq = rows(project, &format!("SELECT min(seq) AS s FROM events WHERE kind = 'attempt.moved' AND \
            json_extract(payload_json, '$.attempt_id') = {} AND json_extract(payload_json, '$.to') IN \
            ('SETTLED', 'FAILED', 'CANCELLED')", quoted(&f.attempt)))?[0]["s"].as_i64();
        let counted: Vec<&(i64, Value, Vec<Value>)> = f
            .before
            .iter()
            .filter(|(h, _, _)| terminal_seq.is_none_or(|t| *h < t))
            .collect();
        push(
            "prefix_before_end",
            assertion_class_before_f("prefix_before_end", no_part_before_f),
            if counted.iter().any(|(h, _, _)| {
                parts
                    .iter()
                    .any(|p| p.seq <= u64::try_from(*h).unwrap_or_default())
            }) {
                Ok(())
            } else {
                Err("prefix_before_end NOT_OBSERVED".to_owned())
            },
        );
        let result_seq = parts
            .iter()
            .filter(|p| {
                p.received_offset
                    .and_then(|offset| judge::frame_at(&raw_bytes, offset))
                    .and_then(|f| serde_json::from_slice::<Value>(f).ok())
                    .is_some_and(|f| f["type"] == "result")
            })
            .map(|p| p.seq)
            .min();
        if family == Family::Claude {
            push(
                "claude_usage_after_result",
                Class::PreFFact,
                judge::claude_usage_only_after_result(&parts, result_seq),
            );
        }
        let mut usage_problems = Vec::new();
        for (h, run, _) in &counted {
            let h = u64::try_from(*h).unwrap_or_default();
            if let Err(e) = judge::last_activity_holds(
                &activities,
                h,
                &run["projection"]["ui"]["last_activity"],
            ) {
                usage_problems.push(e);
            }
            if family == Family::Claude
                && result_seq.is_none_or(|r| r > h)
                && judge::usage_oracle(&parts, h).is_some()
            {
                usage_problems.push(format!("claude usage before its result at H {h}"));
            }
        }
        push(
            "usage_at_before_reads",
            Class::ProductAction,
            if usage_problems.is_empty() {
                Ok(())
            } else {
                Err(usage_problems.join("; "))
            },
        );
        if let Some((gone, _, _, items)) = after.get(role) {
            let befores: Vec<Vec<Value>> =
                f.before.iter().map(|(_, _, items)| items.clone()).collect();
            let before: Vec<(u64, Value)> = prefix_items(&befores)
                .map(|items| {
                    items
                        .iter()
                        .map(|x| (x["seq"].as_u64().unwrap_or_default(), x.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let whole: Vec<(u64, Value)> = items
                .iter()
                .map(|x| (x["seq"].as_u64().unwrap_or_default(), x.clone()))
                .collect();
            push(
                "before_prefix_of_after",
                Class::ProductAction,
                judge::before_is_prefix(&before, &whole),
            );
            push(
                "pid_gone_after_end",
                Class::ProductAction,
                if *gone {
                    Ok(())
                } else {
                    Err("the attempt's pid is alive after its end".to_owned())
                },
            );
        }
        // 5. The public channel: an unsupported one is the candidate's gap (FAIL, never BLOCKED).
        push(
            "public_channel",
            Class::ProductAction,
            channel_holds(&parts),
        );
        // 6. The compat manifest entry Verified and inside C'.
        push(
            "compat",
            Class::ProductAction,
            compat_holds(&manifest, snap, agent),
        );
        // 7. Neutralisation and closure.
        let problems =
            f.observation
                .problems(agent, &snap.root, &snap.implementation(agent), &snap.node());
        push(
            "closure",
            Class::ProductAction,
            if problems.is_empty() {
                Ok(())
            } else {
                Err(problems.join("; "))
            },
        );
        // The reconnect: a completed miss fails any turn. An error is not observed (S2C-R-103).
        if let Some(seen) = &f.reconnect
            && let Some(why) = reconnect_failure(seen)
        {
            push("reconnect", Class::ProductAction, Err(why));
        }
        if fault {
            push(
                "left_after",
                Class::ProductAction,
                left_after_holds(f.left_within_16s.unwrap_or(false)),
            );
        }
        push(
            "raw_usage",
            Class::PreFFact,
            judge::raw_usage_holds(family_id(family), &raw_bytes, &parts),
        );
        // The cancel ladder and terminal state of a fault-cancelled turn are the product's actions after F.
        let terminal = match f.state.as_str() {
            "SETTLED" => Some(End::Settled),
            "CANCELLED" => Some(End::Cancelled),
            "FAILED" => Some(End::Failed(f.failure.clone().unwrap_or_default())),
            _ => None,
        };
        let outcome = match f.pid {
            Some(pid) => Outcome::Started { pid, terminal },
            None => Outcome::RefusedBeforeStart {
                reason: f.failure.clone().unwrap_or_else(|| f.state.clone()),
                login: f
                    .failure
                    .as_deref()
                    .is_some_and(|r| r.contains("BLOCKED_AUTH") || r.contains("Login")),
            },
        };
        let cancel = match (&watch.fault_cancel, &watch.other_cancel) {
            (Some(fault), _) => Some(Cancel::Fault(fault.clone())),
            // A settled turn can still PASS. A FAILED terminal is the failure, not "no terminal".
            // CANCELLED, or no terminal, under the driver's deadline is table (g).
            (None, Some(why)) if f.state != "SETTLED" && f.state != "FAILED" => {
                Some(Cancel::Other(why.clone()))
            }
            _ => None,
        };
        // The push closure borrows `a`. Drop it before the turn takes ownership.
        drop(push);
        turns.push(Turn {
            name: agent.to_owned(),
            family,
            probe,
            outcome,
            raw_log: !raw_bytes.is_empty(),
            frames: f.faults.clone(),
            cancel,
            latch: None,
            same_agent_success: same_agent_success(agent, f.state == "SETTLED", &successes),
            assertions: a,
        });
        turn_obs.insert(agent.to_owned(), json!({"attempt": f.attempt, "role": role, "state": f.state, "failure": f.failure,
            "pid": f.pid, "start": f.start, "before_reads": f.before.len(), "faults": f.faults.iter().map(|x| json!({"rule": x.rule.id,
            "tag": x.rule.tag.as_str(), "at": x.at})).collect::<Vec<_>>(), "after_stop": f.after_stop, "reconnect": f.reconnect,
            "observation": f.observation.json(), "parts": parts.len(), "log": log.file_name().map(|n| n.to_string_lossy().into_owned())}));
        // Raw evidence: the reads.
        let reads = raw.join("reads");
        std::fs::create_dir_all(&reads)?;
        std::fs::write(
            reads.join(format!("{role}-before.json")),
            serde_json::to_vec_pretty(
                &f.before
                    .iter()
                    .map(|(h, run, items)| json!({"h": h, "run": run, "items": items}))
                    .collect::<Vec<_>>(),
            )?,
        )?;
        if let Some((gone, h, run, items)) = after.get(role) {
            std::fs::write(
                reads.join(format!("{role}-after.json")),
                serde_json::to_vec_pretty(
                    &json!({"pid_gone": gone, "h": h, "run": run, "items": items}),
                )?,
            )?;
        }
    }
    let verdicts = verdict::verdicts(&turns);
    let (cancel_status, cancel_row) = cancel_verdict(&cancel_facts(
        &cancel_turn,
        logins.get("claude").map_or(Probe::Unknown, |r| r.probe),
        watch.fault_cancel.as_ref(),
    ));

    let mut fields: Vec<Status> = verdicts.iter().map(|v| v.status).collect();
    fields.push(cancel_status);
    let status = verdict::row(&fields);
    let mut detail = Vec::new();
    let mut field_json = serde_json::Map::new();
    for (turn, v) in turns.iter().zip(&verdicts) {
        detail.push(format!(
            "{}={}{}",
            turn.name,
            v.status.as_str(),
            if v.reasons.is_empty() {
                String::new()
            } else {
                format!(" ({})", v.reasons.join("; "))
            }
        ));
        field_json.insert(turn.name.clone(), json!({"status": v.status.as_str(), "row": format!("{:?}", v.row), "reasons": v.reasons,
            "login": logins.get(&turn.name).map(|l| json!({"record": format!("login-status/{}.json", turn.name), "probe": format!("{:?}", l.probe)}))}));
    }
    detail.push(format!("cancel={}", cancel_status.as_str()));
    field_json.insert(
        "cancel".to_owned(),
        json!({"status": cancel_status.as_str(), "row": format!("{cancel_row:?}")}),
    );
    std::fs::write(
        raw.join("cancel.json"),
        serde_json::to_vec_pretty(&cancel_turn)?,
    )?;
    std::fs::write(
        raw.join("fault-frames.json"),
        serde_json::to_vec_pretty(&json!({"fault_cancel": watch.fault_cancel.as_ref().map(|f|
        json!({"rule": f.rule.id, "tag": f.rule.tag.as_str(), "attempt": f.attempt, "at": f.at})), "cancel_answers": watch.cancel_answers}))?,
    )?;
    std::fs::write(
        raw.join("agents.json"),
        serde_json::to_vec_pretty(
            &json!({"roles": ROLES.iter().map(|(r, a)| json!({"role": r, "agent": a})).collect::<Vec<_>>(),
        "seed_blobs": blobs}),
        )?,
    )?;
    observations["turns"] = Value::Object(turn_obs);
    observations["cancel"] = cancel_turn;
    observations["run_id"] = json!(run_id);
    observations["drained"] = drained;
    observations["other_cancel"] = json!(watch.other_cancel);
    let sessions: Vec<Value> = sessions
        .iter()
        .map(|s| {
            json!({"agent": s["agent"], "cli_version": s["cli_version"],
        "session_id": s["session_id"], "resolved_model": s["resolved_model"]})
        })
        .collect();
    Ok(
        json!({"status": status.as_str(), "detail": detail.join("; "), "sessions": sessions,
              "fields": Value::Object(field_json), "observations": observations}),
    )
}

/// Decision 6 item 5: the turn's public channel was supported. A `public_stream_unsupported` diagnostic (codex's App
/// Server before S2-b' admits its version) is the candidate's gap, a FAIL with the diagnostic named; a channel whose
/// final answer is held until `item/completed` (S2-b') is supported like any other.
pub fn channel_holds(parts: &[Part]) -> Result<(), String> {
    let unsupported: Vec<u64> = parts
        .iter()
        .filter(|p| {
            p.kind == "public.diagnostic"
                && p.activity.as_deref() == Some("public_stream_unsupported")
        })
        .map(|p| p.seq)
        .collect();
    if unsupported.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "public_stream_unsupported: diagnostic(s) at seq {unsupported:?}"
        ))
    }
}

/// Decision 4: the snapshot agent's manifest entry is Verified with the snapshot's identity.
fn compat_holds(manifest: &Value, snap: &Snapshot, agent: &str) -> Result<(), String> {
    let entries: Vec<&Value> = manifest["entries"]
        .as_array()
        .or_else(|| manifest.as_array())
        .into_iter()
        .flatten()
        .filter(|e| e["agent"] == agent)
        .collect();
    let reg = snap.agent(agent);
    let ok = entries.iter().any(|e| {
        let inside = |key: &str, rel: &str| {
            e[key].as_str().is_some_and(|p| {
                Path::new(p) == snap.root.join(reg[rel].as_str().unwrap_or_default())
            })
        };
        inside("launcher_path", "launcher_relpath")
            && inside("implementation_path", "implementation_relpath")
            && e["launcher_sha256"] == reg["launcher_sha256"]
            && e["implementation_sha256"] == reg["implementation_sha256"]
            && e["cli_version"] == reg["version_line"]
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "compat_pending: no Verified manifest entry of {agent} with the snapshot's identity"
        ))
    }
}

/// The whole test: preconditions, the K0 directory, the run, the cleanup by exact path, the verdict file.
pub async fn main() -> R {
    let out = PathBuf::from(std::env::var_os("HOH_LIVE_OUT").ok_or("HOH_LIVE_OUT is not set")?);
    let path = std::env::var_os("PATH").ok_or("no PATH")?;
    let write = |verdict: &Value| -> R {
        std::fs::write(out.join(VERDICT), serde_json::to_vec_pretty(verdict)?)?;
        Ok(())
    };
    if rustix::process::getuid().is_root() {
        return write(
            &json!({"status": "BLOCKED", "detail": "running as root", "sessions": [], "fields": {}}),
        );
    }
    let Some(snap) = Snapshot::on_path(&path) else {
        return write(
            &json!({"status": "BLOCKED", "detail": "no agent snapshot for this check (PATH does not start with <C'>/bin:<C'>/node/bin)",
                             "sessions": [], "fields": {}}),
        );
    };
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .ok_or("neither XDG_CACHE_HOME nor HOME is set")?
        .join("hoh-live");
    std::fs::create_dir_all(&base)?;
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if real(&base).starts_with(real(&std::env::temp_dir())) {
        return write(
            &json!({"status": "BLOCKED", "detail": format!("the live state's base {} is under the system temp directory", base.display()),
                             "sessions": [], "fields": {}}),
        );
    }
    // The K0 directory: created here, removed by this exact path only once the host stopped and the turns are gone.
    let world = tempfile::Builder::new()
        .prefix("t014-05-")
        .tempdir_in(&base)?
        .keep();
    let result = run(&out, &path, &snap, &world).await;
    let (mut verdict, cleared, stopped) = match result {
        Ok(v) => v,
        Err(e) => (
            json!({"status": "FAIL", "detail": format!("the driver stopped: {e}"), "sessions": [], "fields": {}}),
            false,
            false,
        ),
    };
    // A driver error has no observations object. Insert one before the K0 fields (S2C-R-102).
    if let Some(map) = verdict.as_object_mut() {
        let obs = map.entry("observations").or_insert_with(|| json!({}));
        if !obs.is_object() {
            *obs = json!({});
        }
    }
    verdict["observations"]["world"] = json!(world);
    match world_fate(stopped, cleared) {
        WorldFate::Remove => {
            let removed = std::fs::remove_dir_all(&world);
            verdict["observations"]["world_removed"] = json!(removed.is_ok());
        }
        WorldFate::Keep { because } => {
            verdict["observations"]["world_removed"] = json!(false);
            verdict["observations"]["world_kept_because"] = json!(because);
            if verdict["status"] != "FAIL" {
                let detail = verdict["detail"].as_str().unwrap_or("").to_owned();
                verdict["status"] = json!("FAIL");
                verdict["detail"] = json!(if detail.is_empty() {
                    because.to_owned()
                } else {
                    format!("{detail}; {because}")
                });
            }
        }
    }
    write(&verdict)?;
    if verdict["status"] == "FAIL" {
        return Err(verdict["detail"]
            .as_str()
            .unwrap_or("FAIL")
            .to_owned()
            .into());
    }
    Ok(())
}

/// K0 removal. A failed shutdown keeps the directory even when the turns are gone (S2C-R-102).
pub enum WorldFate {
    Remove,
    Keep { because: &'static str },
}

pub fn world_fate(shutdown_stopped: bool, cleared: bool) -> WorldFate {
    if !shutdown_stopped {
        WorldFate::Keep {
            because: "host.shutdown returned false",
        }
    } else if !cleared {
        WorldFate::Keep {
            because: "the turns' processes were not proven gone",
        }
    } else {
        WorldFate::Remove
    }
}

/// Reconnect synthesis. `upto` must reach `h1` (S2C-R-103 / RA-M6).
pub fn reconnect_holds(
    once_in_order: bool,
    seqs: &[i64],
    timeline: &[i64],
    upto: i64,
    h1: i64,
) -> bool {
    once_in_order && seqs == timeline && upto >= h1
}

/// A completed reconnect that does not hold fails any turn. An error (`not_observed`) is not a product action.
pub fn reconnect_failure(seen: &Value) -> Option<String> {
    if seen["not_observed"] == true || seen["holds"] == true {
        None
    } else if seen.get("holds").is_some() {
        Some(seen.to_string())
    } else {
        None
    }
}

/// Fault cancel gate. A cancel already requested is not asked again (RA-M9).
pub fn fault_cancels_now(already: bool, other: bool, cancel_requested: bool) -> bool {
    !already && !other && !cancel_requested
}

/// The before-read a prefix is taken from: the last counted read (RA-M10).
pub fn prefix_items(befores: &[Vec<Value>]) -> Option<&Vec<Value>> {
    befores.last()
}

/// Upstream name of a turn that never started. qa and reviewer wait on the developer agent (`claude`).
/// A developer turn names no upstream, so it does not cascade onto itself.
pub fn upstream_agent(role: &str) -> &'static str {
    match role {
        "qa" | "reviewer" => "claude",
        _ => "",
    }
}

pub fn normal_successes(normal: &[(&str, &str)], cancel: &Value) -> Vec<String> {
    settled_agents(normal, cancel["state"].as_str() == Some("SETTLED"))
}

/// Agents whose live turns settled, plus the cancel turn's agent when that turn settled (rule (5)).
pub fn settled_agents(normal: &[(&str, &str)], cancel_settled: bool) -> Vec<String> {
    let mut names: Vec<String> = normal
        .iter()
        .filter(|(_, state)| *state == "SETTLED")
        .map(|(agent, _)| (*agent).to_owned())
        .collect();
    if cancel_settled {
        names.push("claude".to_owned());
    }
    names
}

pub fn same_agent_success(agent: &str, this_settled: bool, settled: &[String]) -> bool {
    settled.iter().filter(|s| s.as_str() == agent).count() > usize::from(this_settled)
}

/// How an assertion that did not hold is seen.
/// A non-fault cancel leaves class-N output unobserved (S2C-R-205); everything else that fails is `Fails`.
pub fn seen_of(ok: bool, why: &str, fault: bool, other_cancel: bool, class: Class) -> Seen {
    if ok {
        Seen::Holds
    } else if !fault && other_cancel && class == Class::NeedsAgentOutputAfterF {
        Seen::NotObserved(why.to_owned())
    } else {
        Seen::Fails(why.to_owned())
    }
}

pub async fn observe_cleanup(_cancel_at: Instant, clear: impl FnMut() -> bool) -> Option<Duration> {
    super::procs::clear_by(Instant::now(), GONE, clear).await
}

/// Fault-cancelled turns: the group must be gone within 16 s (S2C-R-101). `cleared == false` fails.
pub fn left_after_holds(gone_within_16s: bool) -> Result<(), String> {
    if gone_within_16s {
        Ok(())
    } else {
        Err("the turns' processes were not gone within 16 s".to_owned())
    }
}

pub fn no_part_before_fault(
    _attempt: &str,
    _log: &Path,
    parts: &[Part],
    fault: Option<&Fault>,
) -> bool {
    let offset = fault.and_then(|f| f.at.rsplit('@').next()?.parse::<u64>().ok());
    offset.is_some_and(|off| {
        !parts
            .iter()
            .any(|p| p.received_offset.is_some_and(|got| got < off))
    })
}

/// Class of a fact that is normally pre-F.
/// On a first-request fault (`no_part_before_f`), `prefix_before_end` and `native_session` need agent output
/// after F, so they do not pre-empt row (a). Other names stay pre-F.
pub fn assertion_class_before_f(name: &str, no_part_before_f: bool) -> Class {
    if no_part_before_f && matches!(name, "prefix_before_end" | "native_session") {
        Class::NeedsAgentOutputAfterF
    } else {
        Class::PreFFact
    }
}

/// The raw-log family id `raw_usage_holds` keys on (ADR-045 family source table).
pub fn family_id(family: Family) -> &'static str {
    match family {
        Family::Claude => "claude-stream-json-v1",
        Family::CodexAppServer => "codex-app-server-v1",
        Family::CodexExec => "codex-exec-v1",
        Family::Pi => "pi-rpc-v1",
    }
}

/// Collect the cancel caller's observations before judgement.
pub fn cancel_facts(record: &Value, probe: Probe, fault: Option<&Fault>) -> CancelFacts {
    let cancel_problems = record["problems"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    let cancel_detail = record["detail"].as_str().unwrap_or("");
    let cancel_failure = record["failure"].as_str().unwrap_or("");
    let product_why = if !cancel_problems.is_empty() {
        cancel_problems
    } else {
        cancel_detail.to_owned()
    };
    let login_text = format!("{cancel_failure} {cancel_detail} {product_why}");
    CancelFacts {
        pid: record["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok()),
        probe_missing: probe == Probe::Missing,
        login_refused: login_text.contains("BLOCKED_AUTH") || login_text.contains("Login"),
        latch_auth: fault.is_some_and(|fault| fault.rule.tag == faults::Tag::Auth),
        product_failed: record["pid"].is_u64() && record["status"] != "PASS",
        product_why,
    }
}

/// Facts the cancel turn hands to the table.
#[derive(Clone, Debug)]
pub struct CancelFacts {
    pub pid: Option<u32>,
    pub probe_missing: bool,
    pub login_refused: bool,
    pub latch_auth: bool,
    pub product_failed: bool,
    pub product_why: String,
}

/// The cancel field is a turn judged by [`verdict`], including its fault latch (S2C-R-201).
pub fn cancel_verdict(facts: &CancelFacts) -> (Status, verdict::Row) {
    let login = facts.login_refused
        || facts.product_why.contains("BLOCKED_AUTH")
        || facts.product_why.contains("Login");
    let probe = if facts.probe_missing {
        Probe::Missing
    } else {
        Probe::LoggedIn
    };
    let (outcome, assertions, raw_log) =
        if facts.pid.is_none() && (facts.login_refused || facts.probe_missing) {
            (
                Outcome::RefusedBeforeStart {
                    login,
                    reason: if login {
                        "LoginMissing".to_owned()
                    } else {
                        facts.product_why.clone()
                    },
                },
                Vec::new(),
                false,
            )
        } else if let Some(pid) = facts.pid.filter(|_| facts.product_failed) {
            (
                Outcome::Started {
                    pid,
                    terminal: Some(End::Cancelled),
                },
                vec![Assertion::new(
                    "product_action",
                    Class::ProductAction,
                    Seen::Fails(facts.product_why.clone()),
                )],
                true,
            )
        } else if let Some(pid) = facts.pid {
            (
                Outcome::Started {
                    pid,
                    terminal: Some(End::Settled),
                },
                Vec::new(),
                true,
            )
        } else {
            (
                Outcome::NotStarted {
                    upstream: String::new(),
                    cause: facts.product_why.clone(),
                },
                Vec::new(),
                false,
            )
        };
    let latch = facts.latch_auth.then(|| Fault {
        family: Family::Claude,
        rule: faults::Rule {
            id: "latch",
            tag: faults::Tag::Auth,
        },
        attempt: String::new(),
        at: String::new(),
    });
    let turn = Turn {
        name: "cancel".to_owned(),
        family: Family::Claude,
        probe,
        outcome,
        raw_log,
        frames: Vec::new(),
        cancel: None,
        latch,
        same_agent_success: false,
        assertions,
    };
    let decided = verdict::verdict(&turn, None);
    (decided.status, decided.row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fix2_cleanup_deadline_is_anchored_at_cancel_r304() {
        let cancel_at = Instant::now() - GONE - Duration::from_secs(1);
        assert_eq!(
            observe_cleanup(cancel_at, || true).await,
            None,
            "a delayed observation cannot start a fresh 16-second window"
        );
    }

    #[test]
    fn fix2_offsets_are_comparable_only_in_the_same_raw_file_r354() {
        let fault = Fault {
            family: Family::CodexAppServer,
            rule: faults::Rule {
                id: "quota",
                tag: faults::Tag::Quota,
            },
            attempt: "A1".into(),
            at: "app-server.stdout.jsonl:2@10".into(),
        };
        let part = Part::of(
            1,
            "public.message",
            &json!({"received_offset":100}),
            "prefix".into(),
        );
        assert!(
            !no_part_before_fault(
                "A2",
                Path::new("stdout.jsonl"),
                std::slice::from_ref(&part),
                Some(&fault)
            ),
            "sibling offset cannot be compared to F's file"
        );
        assert!(
            !no_part_before_fault(
                "A1",
                Path::new("exec.stdout.jsonl"),
                std::slice::from_ref(&part),
                Some(&fault)
            ),
            "a fallback file has its own offset space"
        );
        assert!(no_part_before_fault(
            "A1",
            Path::new("app-server.stdout.jsonl"),
            &[part],
            Some(&fault)
        ));
    }

    #[test]
    fn fix2_cancel_latch_only_own_family_a1() {
        let fault = Fault {
            family: Family::Pi,
            rule: faults::Rule {
                id: "pi.prompt.no_api_key",
                tag: faults::Tag::Auth,
            },
            attempt: "A-pi".into(),
            at: "stdout.jsonl:2@100".into(),
        };
        let record = json!({"status":"PASS", "pid":42, "state":"CANCELLED"});
        let facts = cancel_facts(&record, Probe::LoggedIn, Some(&fault));
        assert_eq!(
            cancel_verdict(&facts).0,
            Status::Pass,
            "a Pi auth frame must not forge a Claude latch"
        );
    }

    #[test]
    fn fix2_cancel_staffing_refusal_a2_a2c() {
        let fault = Fault {
            family: Family::Claude,
            rule: faults::Rule {
                id: "claude.assistant.authentication_failed",
                tag: faults::Tag::Auth,
            },
            attempt: "A-claude".into(),
            at: "stdout.jsonl:2@100".into(),
        };
        for record in [
            json!({"role_binding":{"blocked_reason":"BLOCKED_AUTH", "missing_json":"[]"}}),
            json!({"failure":"BLOCKED_AUTH"}),
        ] {
            let facts = cancel_facts(&record, Probe::LoggedIn, Some(&fault));
            assert_eq!(
                cancel_verdict(&facts),
                (Status::Blocked, verdict::Row::D),
                "staffing and attempt refusal share row d"
            );
        }
    }

    #[test]
    fn fix2_cancel_unknown_probe_is_not_logged_in_p6a() {
        let facts = CancelFacts {
            pid: None,
            probe_missing: false,
            login_refused: true,
            latch_auth: false,
            product_failed: false,
            product_why: "BLOCKED_AUTH".into(),
        };
        assert_eq!(
            cancel_verdict(&facts),
            (Status::Fail, verdict::Row::G),
            "Unknown observed probe must stay Unknown; no contradictory LoggedIn evidence exists"
        );
    }

    #[test]
    fn fix2_cancel_success_counts_cancelled_not_settled_p6c() {
        let cancel = json!({"status":"PASS", "state":"CANCELLED"});
        let successes = normal_successes(&[("pi", "SETTLED"), ("codex", "SETTLED")], &cancel);
        assert!(
            same_agent_success("claude", false, &successes),
            "passing cancel must count for rule (5)"
        );
    }

    #[test]
    fn driver_cancel_trigger_is_the_first_of_the_four_conditions() {
        let states = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        let running = states(&[
            ("developer", "SETTLED"),
            ("qa", "RUNNING"),
            ("reviewer", "RUNNING"),
        ]);
        assert_eq!(cancel_trigger(&running, "RUNNING", false), None);
        assert!(
            cancel_trigger(&running, "RUNNING", true).is_some_and(|w| w.contains("round closed"))
        );
        assert!(cancel_trigger(&running, "FAILED", false).is_some_and(|w| w.contains("FAILED")));
        let failed = states(&[
            ("developer", "SETTLED"),
            ("qa", "FAILED"),
            ("reviewer", "RUNNING"),
        ]);
        assert_eq!(
            cancel_trigger(&failed, "RUNNING", false).as_deref(),
            Some("qa FAILED")
        );
        let done = states(&[
            ("developer", "SETTLED"),
            ("qa", "SETTLED"),
            ("reviewer", "SETTLED"),
        ]);
        assert_eq!(
            cancel_trigger(&done, "RUNNING", false).as_deref(),
            Some("the three turns SETTLED")
        );
        // The developer task never gave a candidate: no QA turn, the run still running, nothing triggers yet.
        let none = states(&[("developer", "RUNNING")]);
        assert_eq!(cancel_trigger(&none, "RUNNING", false), None);
    }

    #[test]
    fn driver_markers_are_unique_and_named_in_the_prompts() {
        let m = Markers::new().unwrap();
        let task = m.task();
        let criterion = m.criterion();
        for (role, files) in &m.files {
            for (name, marker) in files {
                assert!(
                    marker.starts_with(&format!("HOH-T01405-{role}-"))
                        && marker.len() == "HOH-T01405-".len() + role.len() + 3 + 32
                );
                // The prompts name the files, never their markers (the agent must read them).
                assert!(!task.contains(marker.as_str()) && !criterion.contains(marker.as_str()));
                assert!(
                    task.contains(name.as_str()) || criterion.contains(name.as_str()),
                    "{name}"
                );
            }
            let reply = &m.reply[role];
            assert!(
                task.contains(reply.as_str()) || criterion.contains(reply.as_str()),
                "{role}'s reply marker"
            );
        }
        assert_ne!(Markers::new().unwrap().reply["qa"], m.reply["qa"]);
    }

    #[test]
    fn driver_fixture_seeds_read_only_files_and_a_zero_repair_budget() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let m = Markers::new().unwrap();
        let (sha, blobs) = fixture(&project, &m).unwrap();
        assert_eq!(sha.len(), 64);
        assert_eq!(blobs.len(), 6);
        use std::os::unix::fs::PermissionsExt as _;
        for name in blobs.keys() {
            assert_eq!(
                std::fs::metadata(project.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o444,
                "{name}"
            );
        }
        let config = std::fs::read_to_string(project.join(".hoh/config.toml")).unwrap();
        assert!(
            config.contains("max_protocol_repairs = 0") && config.contains("max_local_repairs = 0")
        );
        assert!(
            config.contains("[team.qa]\nagent = \"pi\"")
                && config.contains("[team.reviewer]\nagent = \"codex\"")
        );
    }

    #[test]
    fn driver_finds_the_snapshot_only_at_the_head_of_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snap-20261206-000000000000");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("node/bin")).unwrap();
        std::fs::write(
            root.join("snapshot.json"),
            r#"{"snapshot_id": "snap-20261206-000000000000"}"#,
        )
        .unwrap();
        let path = std::env::join_paths([
            root.join("bin"),
            root.join("node/bin"),
            PathBuf::from("/usr/bin"),
        ])
        .unwrap();
        assert_eq!(
            Snapshot::on_path(&path).map(|s| s.id()).as_deref(),
            Some("snap-20261206-000000000000")
        );
        let late = std::env::join_paths([
            PathBuf::from("/usr/bin"),
            root.join("bin"),
            root.join("node/bin"),
        ])
        .unwrap();
        assert!(
            Snapshot::on_path(&late).is_none(),
            "the snapshot must come first"
        );
    }

    #[test]
    fn driver_tail_reads_only_complete_lines_with_their_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("stdout.jsonl");
        std::fs::write(&log, "{\"a\":1}\n{\"b\":").unwrap();
        let mut from = 0;
        let first = tail(&log, &mut from);
        assert_eq!(first, vec![(0, json!({"a": 1}))]);
        std::fs::write(&log, "{\"a\":1}\n{\"b\":2}\n").unwrap();
        assert_eq!(tail(&log, &mut from), vec![(8, json!({"b": 2}))]);
        assert!(tail(&log, &mut from).is_empty());
    }

    #[test]
    fn driver_the_public_channel_fails_on_unsupported_and_holds_with_held_answers() {
        let part = |seq, kind: &str, payload: Value| Part::of(seq, kind, &payload, String::new());
        // Before S2-b': codex's App Server channel unsupported for the snapshot's version.
        let unsupported = [part(
            4,
            "public.diagnostic",
            json!({"activity": "public_stream_unsupported"}),
        )];
        assert!(
            channel_holds(&unsupported).is_err_and(|e| e.contains("public_stream_unsupported"))
        );
        // After S2-b': the final answer held until item/completed arrives as one complete message part.
        let held = [
            part(5, "public.tool_started", json!({"native_item_id": "t1"})),
            part(
                6,
                "public.tool_completed",
                json!({"native_item_id": "t1", "complete": true}),
            ),
            part(
                9,
                "public.message",
                json!({"native_item_id": "m1", "speaker": "assistant", "complete": true}),
            ),
        ];
        assert_eq!(channel_holds(&held), Ok(()));
        // Another diagnostic is not the unsupported channel.
        assert_eq!(
            channel_holds(&[part(3, "public.diagnostic", json!({"activity": "error"}))]),
            Ok(())
        );
    }

    #[test]
    fn driver_compat_entry_must_carry_the_snapshots_identity() {
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: json!({"agents": {"pi": {"launcher_relpath": "bin/pi", "implementation_relpath": "pi/cli.js",
                "launcher_sha256": "l", "implementation_sha256": "i", "version_line": "1.8.0"}}}),
        };
        let entry = json!({"agent": "pi", "launcher_path": "/s/snap-1/bin/pi", "implementation_path": "/s/snap-1/pi/cli.js",
                           "launcher_sha256": "l", "implementation_sha256": "i", "cli_version": "1.8.0"});
        assert_eq!(
            compat_holds(&json!({"entries": [entry.clone()]}), &snap, "pi"),
            Ok(())
        );
        let mut moved = entry;
        moved["implementation_path"] = json!("/u/.pi/agent/install/cli.js");
        assert!(
            compat_holds(&json!({"entries": [moved]}), &snap, "pi")
                .is_err_and(|e| e.starts_with("compat_pending"))
        );
        assert!(compat_holds(&Value::Null, &snap, "pi").is_err());
    }

    #[test]
    fn driver_world_fate_keeps_k0_when_shutdown_fails_ra_m1() {
        match world_fate(false, true) {
            WorldFate::Keep { because } => {
                assert_eq!(because, "host.shutdown returned false");
            }
            WorldFate::Remove => panic!("a failed shutdown must keep the K0 directory"),
        }
        match world_fate(true, false) {
            WorldFate::Keep { because } => {
                assert_eq!(because, "the turns' processes were not proven gone");
            }
            WorldFate::Remove => panic!("uncleared processes must keep the K0 directory"),
        }
        assert!(matches!(world_fate(true, true), WorldFate::Remove));
    }

    #[test]
    fn driver_reconnect_holds_requires_upto_at_least_h1_ra_m6() {
        let seqs = [2, 3];
        assert!(!reconnect_holds(true, &seqs, &seqs, 3, 4));
        assert!(reconnect_holds(true, &seqs, &seqs, 4, 4));
        assert!(!reconnect_holds(false, &seqs, &seqs, 5, 4));
    }

    #[test]
    fn driver_a_reconnect_error_is_not_observed_and_a_completed_miss_fails_any_turn() {
        let err = json!({"error": "no public part", "not_observed": true});
        assert_eq!(reconnect_failure(&err), None);
        let missed = json!({"h0": 1, "h1": 4, "h": 3, "holds": false});
        assert!(reconnect_failure(&missed).is_some());
        assert_eq!(reconnect_failure(&json!({"holds": true})), None);
    }

    #[test]
    fn driver_fault_cancel_stops_once_cancel_was_requested_ra_m9() {
        assert!(!fault_cancels_now(false, false, true));
        assert!(fault_cancels_now(false, false, false));
        assert!(!fault_cancels_now(true, false, false));
        assert!(!fault_cancels_now(false, true, false));
    }

    #[test]
    fn driver_the_prefix_is_the_last_before_read_ra_m10() {
        let first = vec![json!({"seq": 1})];
        let last = vec![json!({"seq": 9})];
        assert_eq!(prefix_items(&[first, last.clone()]), Some(&last));
    }

    #[test]
    fn driver_a_missing_turn_names_its_upstream_by_the_agent_p1_cascade() {
        // A developer with no attempt and no login refusal matches no turn (empty), so it does not cascade onto
        // itself. qa and reviewer wait on the developer agent, whose Turn.name is "claude".
        assert_eq!(upstream_agent("developer"), "");
        assert_eq!(upstream_agent("qa"), "claude");
        assert_eq!(upstream_agent("reviewer"), "claude");
    }

    #[test]
    fn driver_contradiction_rule_counts_the_cancel_turn_of_the_same_agent() {
        let normal = [
            ("claude", "SETTLED"),
            ("pi", "CANCELLED"),
            ("codex", "SETTLED"),
        ];
        let names = settled_agents(&normal, true);
        assert!(same_agent_success("claude", true, &names));
        assert!(!same_agent_success("codex", true, &names));
        let only_normal = settled_agents(&normal, false);
        assert!(!same_agent_success("claude", true, &only_normal));
        assert!(same_agent_success("claude", false, &only_normal));
    }

    #[test]
    fn driver_a_non_fault_cancel_leaves_agent_output_not_observed() {
        let seen = seen_of(
            false,
            "no reply before the driver's cancel",
            false,
            true,
            Class::NeedsAgentOutputAfterF,
        );
        assert!(matches!(seen, Seen::NotObserved(_)), "{seen:?}");
        let faulted = seen_of(false, "broken", true, false, Class::ProductAction);
        assert!(matches!(faulted, Seen::Fails(_)), "{faulted:?}");
    }

    #[test]
    fn driver_fault_cancelled_turns_fail_when_not_gone_within_16s() {
        assert!(left_after_holds(false).is_err());
        assert!(left_after_holds(true).is_ok());
    }

    #[test]
    fn driver_a_first_request_fault_does_not_preempt_row_a_with_pre_f() {
        assert_eq!(
            assertion_class_before_f("prefix_before_end", true),
            Class::NeedsAgentOutputAfterF
        );
        assert_eq!(
            assertion_class_before_f("native_session", true),
            Class::NeedsAgentOutputAfterF
        );
        assert_eq!(
            assertion_class_before_f("prefix_before_end", false),
            Class::PreFFact
        );
        assert_eq!(
            assertion_class_before_f("frame_identity", true),
            Class::PreFFact
        );
    }

    #[test]
    fn driver_cancel_turn_is_judged_by_verdict_not_its_json() {
        let blocked = CancelFacts {
            pid: None,
            probe_missing: true,
            login_refused: true,
            latch_auth: false,
            product_failed: false,
            product_why: String::new(),
        };
        assert_eq!(
            cancel_verdict(&blocked),
            (Status::Blocked, verdict::Row::D),
            "a login refusal with no pid is row (d), not a JSON PASS"
        );
        let acted = CancelFacts {
            pid: Some(7),
            probe_missing: false,
            login_refused: false,
            latch_auth: false,
            product_failed: true,
            product_why: "the open tool part has no public.gap".to_owned(),
        };
        let (status, row) = cancel_verdict(&acted);
        assert_eq!(status, Status::Fail);
        assert_eq!(
            row,
            verdict::Row::A,
            "a product action with a pid is row (a)"
        );
    }
}
