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
use super::turn;
use super::verdict::{self, Assertion, Cancel, Class, Fault, Probe, Seen};
use crate::live_executor::Live;
use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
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
pub const CANCEL_TASK: &str = "T-T01405-CANCEL";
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
pub fn approve(project: &Path, spec_sha: &str, criterion: &str) -> R {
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
pub fn seed(project: &Path, run_id: &str, task: &str, title: &str) -> R {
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

/// An attempt's raw log files by family: in the product's own attempt directory (hoh_core::layout::attempt_logs, which
/// escapes `%` and `/` in the attempt id) under the adapters' names.
pub fn raw_logs(project: &Path, attempt: &str, agent: &str) -> Vec<(Family, PathBuf)> {
    let dir = hoh_core::layout::attempt_logs(project, attempt);
    let names: &[&str] = match agent {
        "codex" => &["app-server.stdout.jsonl", "exec.stdout.jsonl"],
        _ => &["stdout.jsonl"],
    };
    names
        .iter()
        .filter_map(|n| Family::of_log(agent, n).map(|f| (f, dir.join(n))))
        .collect()
}

/// What the driver followed of one attempt (S2C-R-400: one per attempt row, never one slot per role).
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
    /// The attempt's watcher while it runs (S2D2-RCA-001, -008); `watched` once one was started.
    pub watcher: Option<observe::Watcher>,
    pub watched: bool,
    /// Fault frames read before any stop, and the ones read after it (`after_stop`, never evidence).
    pub faults: Vec<Fault>,
    pub after_stop: Vec<Value>,
    /// Counted before-reads: `(H_before, run snapshot, timeline items)`.
    pub before: Vec<(i64, Value, Vec<Value>)>,
    pub reconnect: Option<Value>,
    /// Fault-cancelled turns: whether the group was gone within 16 s (S2C-R-101). `None` when no fault cancel.
    pub cleanup: Option<turn::Cleanup>,
    /// The problems of the cleanup's looks that failed (DC-S2D1-PROCREAD P1): each one a FAIL of the attempt.
    pub cleanup_problems: Vec<String>,
}

/// The first frames of `path` not yet read (complete lines only), with their byte offsets.
pub fn tail(path: &Path, from: &mut u64) -> Vec<(u64, Value)> {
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

/// The run's attempts of the normal roles (not the Commander's), in [`in_attempt_order`].
pub fn attempts(project: &Path, run_id: &str) -> R<Vec<Value>> {
    let found = rows(
        project,
        &format!(
            "SELECT a.attempt_id, a.state, a.pid, a.failure_reason, a.cancel_requested, a.agent, t.role, t.task_id \
             FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = {} AND t.role != 'commander' \
             ORDER BY a.attempt_id",
            quoted(run_id)
        ),
    )?;
    let mut found = found.as_array().cloned().unwrap_or_default();
    in_attempt_order(&mut found);
    Ok(found)
}

/// Attempt rows (`task_id`, `attempt_id`) in the order the product made them (S2C-R-504): by task, then by the number
/// of the id's last `attempt-<n>` (hoh-core ids.rs `child_id`, rounds.rs: no zero padding, so the ids' string order
/// puts attempt-10 before attempt-2), then by the id.
pub fn in_attempt_order(rows: &mut [Value]) {
    rows.sort_by_cached_key(|r| {
        let id = r["attempt_id"].as_str().unwrap_or_default();
        let n = id
            .rsplit_once("attempt-")
            .and_then(|(_, n)| n.parse::<u64>().ok());
        (
            r["task_id"].as_str().unwrap_or_default().to_owned(),
            n,
            id.to_owned(),
        )
    });
}

/// The committed public events of `attempt` (seq, kind, payload) and their body texts: the payload's inline `text`,
/// else its `refs` segments read from the project's objects (persistence/public.rs `body`); test code, read after the
/// stop as product_public_streams/mod.rs:195 does.
pub fn public_parts(project: &Path, attempt: &str) -> R<Vec<Part>> {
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
        let text = public_text(project, &payload)?;
        parts.push(Part::of(
            r["seq"].as_u64().unwrap_or_default(),
            r["kind"].as_str().unwrap_or_default(),
            &payload,
            text,
        ));
    }
    Ok(parts)
}

/// A committed public payload's body text ([`public_parts`]): its inline `text`, else its `refs` segments read from
/// the project's objects (persistence/public.rs `body`: a body over 16 KiB), else none (a part with no body: a gap, a
/// tool's start). Every body is checked against the payload's `sha256`, which the product writes beside each one
/// (S2C3-R-104): the inline text too, an empty one included; a payload naming a digest but no body holds only the empty
/// body's. A segment's object is read as a regular file only (hoh_core::objects::read_regular: a FIFO or a device is
/// refused at once, never read).
pub fn public_text(project: &Path, payload: &Value) -> R<String> {
    let text = if let Some(text) = payload["text"].as_str() {
        text.to_owned()
    } else if let Some(refs) = payload["refs"].as_array() {
        let mut joined = Vec::new();
        for seg in refs {
            let (rel, sha) = (seg["path"].as_str(), seg["sha256"].as_str());
            let (Some(rel), Some(sha)) = (rel, sha) else {
                return Err(format!("a public segment without its path or sha256: {seg}").into());
            };
            // Only the object store's own file of the segment's digest (objects.rs `relative_path`, what public.rs
            // `body` writes): no path outside it, no file whose bytes are not the ones the segment names.
            if rel != hoh_core::objects::relative_path(sha) {
                return Err(
                    format!("a public segment's path {rel} is not its object's ({sha})").into(),
                );
            }
            let bytes =
                hoh_core::objects::read_regular(&hoh_core::objects::object_path(project, sha)?)?;
            if hoh_core::specindex::digest(&bytes) != sha
                || seg["bytes"].as_u64() != Some(bytes.len() as u64)
            {
                return Err(format!(
                    "a public segment's object {rel} is not the {} bytes of {sha}",
                    seg["bytes"]
                )
                .into());
            }
            joined.extend(bytes);
        }
        String::from_utf8(joined)
            .map_err(|e| format!("a public body's segments are not UTF-8: {e}"))?
    } else if payload.get("sha256").is_none_or(Value::is_null) {
        // No body and no digest: a part that has none (a gap, a tool's start).
        return Ok(String::new());
    } else {
        String::new()
    };
    if payload["sha256"].as_str() != Some(hoh_core::specindex::digest(text.as_bytes()).as_str()) {
        return Err(format!(
            "a public body of {} bytes is not its digest {}",
            text.len(),
            payload["sha256"]
        )
        .into());
    }
    Ok(text)
}

/// Everything the check observed, for the verdict file.
#[derive(Debug, Default)]
pub struct Watch {
    /// By attempt id.
    pub followed: BTreeMap<String, Followed>,
    pub fault_cancel: Option<Fault>,
    pub other_cancel: Option<String>,
    pub cancel_answers: Vec<Value>,
    pub run_state: String,
    pub timed_out: bool,
    pub cancel_at: Option<Instant>,
    pub cancel_accepted: Option<bool>,
    pub bindings: BTreeMap<String, Value>,
}

/// The driver's run: everything up to the verdict file, in the K0 directory `world`.
/// Record the shutdown before saving evidence, so a write failure cannot change its result.
pub async fn run(
    out: &Path,
    path: &std::ffi::OsString,
    snap: &Snapshot,
    world: &Path,
    shutdown: &mut Option<bool>,
    start: impl AsyncFnOnce(HostConfig) -> R<Host>,
) -> R<(Value, bool)> {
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
        extensions: judge::extension_roots(&home),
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
    let host = start(config).await?;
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
        // P4 (S2D1-R-301): the product ends the fault-cancelled run on its own step after the drain, and the judge reads
        // the store only after the host's shutdown, when nothing moves it any more: wait here, while the host runs, for
        // the run's terminal state within the bound. The judge's run_terminal reads it again and requires CANCELLED.
        if watch.fault_cancel.is_some() {
            let _ = run_cancelled(&project, &run_id, CLEANUP, "fault-cancelled run").await?;
        }
        // After reads: the turns ended and their pids gone.
        let mut after = BTreeMap::new();
        for (attempt, f) in &watch.followed {
            after.insert(attempt.clone(), after_read(&host, &run_id, f).await?);
        }
        let (cancel_turn, cancel_observation) = cancel_turn_observed(
            &host,
            &info,
            &project,
            snap,
            &classes,
            &gate,
            login_probe(&logins, "claude"),
            watch
                .followed
                .values()
                .flat_map(|f| f.faults.clone())
                .collect(),
            None,
        )
        .await;
        Ok::<_, Box<dyn std::error::Error>>((
            run_id,
            watch,
            drained,
            after,
            cancel_turn,
            cancel_observation,
        ))
    }
    .await;
    let sessions = host_io::native_sessions(&project).unwrap_or_default();
    let project_id = project_id(&project);
    let manifest = read_manifest(&project);
    *shutdown = Some(host.shutdown().await);
    let killed = project_id
        .as_deref()
        .map(host_io::kill_marked)
        .unwrap_or_default();
    // Every turn's process gone: none carries the project's marker any more, and the scan that shows it read every
    // process that may be a turn's (an unreadable one is a problem, so not cleared; DC-S2D1-PROCREAD audit row 23).
    let mut cleared_problems = Vec::new();
    let cleared = project_id.as_deref().is_some_and(|id| {
        let until = Instant::now() + GONE;
        loop {
            let (left, problems) = marked(id);
            if left.is_empty() && problems.is_empty() {
                break true;
            }
            cleared_problems = problems;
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
    observations["cleared_problems"] = json!(cleared_problems);
    observations["raw_logs"] = kept;
    observations["snapshot"] =
        json!({"root": snap.root.to_string_lossy(), "snapshot_id": snap.id()});
    let verdict = match outcome {
        Ok((run_id, watch, drained, after, cancel_turn, cancel_observation)) => {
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
                cancel_observation,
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
    Ok((verdict, cleared))
}

fn pid_gone(f: &Followed) -> R<bool> {
    Ok(match (f.pid, f.start) {
        (Some(pid), Some(start)) => !observe::alive_read(pid, start)?,
        // A short turn may already have ended at the first poll. Without its start
        // only a fresh absence proves exit. A present or unreadable pid proves nothing.
        (Some(pid), None) => observe::stat_read(pid)?.is_none(),
        (None, _) => false,
    })
}

/// An after-read of a followed attempt (decision 6, "结束前后读"): whether its pid is gone, the run's watermark H by
/// getRun, the getRun body and the run's timeline items in (0, H].
pub async fn after_read(
    host: &Host,
    run_id: &str,
    f: &Followed,
) -> R<(bool, i64, Value, Vec<Value>)> {
    let gone = pid_gone(f)?;
    let (_, run) = exchange(host, "GET", &format!("/v1/runs/{run_id}"), None).await?;
    let h = run["watermark"].as_i64().unwrap_or(0);
    let items = {
        let (port, token, run_id) = (host.port, host.token.clone(), run_id.to_owned());
        tokio::task::spawn_blocking(move || {
            host_io::timeline_blocking(port, &token, &run_id, 0, h).map_err(|e| e.to_string())
        })
        .await??
    };
    Ok((gone, h, run, items))
}

/// The project's id (its `projects` row), the prefix of its turns' attempt marker.
pub fn project_id(project: &Path) -> Option<String> {
    rows(project, "SELECT project_id FROM projects")
        .ok()
        .and_then(|r| r[0]["project_id"].as_str().map(str::to_owned))
}

/// The compat manifest the product wrote in the project (`.hoh/compat-manifest.json`), its bytes.
pub fn read_manifest(project: &Path) -> Option<Vec<u8>> {
    std::fs::read(project.join(".hoh/compat-manifest.json")).ok()
}

/// The manifest's bytes as the judge reads them: JSON, else `null`.
pub fn manifest_value(manifest: Option<&[u8]>) -> Value {
    manifest
        .and_then(|m| serde_json::from_slice(m).ok())
        .unwrap_or(Value::Null)
}

/// Processes carrying the project's attempt marker (name and project id compared only), and the problems of the scan:
/// [`marked_scan`] as one look ([`observe::look`]).
pub fn marked(project_id: &str) -> (Vec<u32>, Vec<String>) {
    let _look = observe::look();
    marked_scan(project_id)
}

/// [`marked`]'s scan, unlocked (a test that holds `LOOKS` itself). Every read through the classifier (P1): a listing
/// or a stat that fails is a problem; an environment that cannot be read is a problem unless the process provably is
/// not a turn's ([`observe::may_be_ours`]); a process gone is not left.
pub fn marked_scan(project_id: &str) -> (Vec<u32>, Vec<String>) {
    marked_scan_by(&observe::Procfs, project_id)
}

/// [`marked_scan`] through `reads`, so a test can show an empty environ before exec finishes.
pub fn marked_scan_by(reads: &impl observe::Reads, project_id: &str) -> (Vec<u32>, Vec<String>) {
    let marker = format!("{}={project_id}/", hoh_app::host::ATTEMPT_ENV);
    let (mut left, mut problems) = (Vec::new(), Vec::new());
    let pids = match reads.pids() {
        Ok(pids) => pids,
        Err(problem) => return (left, vec![problem]),
    };
    for pid in pids.into_iter().filter(|pid| *pid != std::process::id()) {
        let start = match observe::stat_by(reads, pid) {
            Ok(Some(stat)) => stat.start,
            Ok(None) => continue,
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };
        let environ = reads.read(pid, "environ");
        match observe::proc_read(reads, pid, start, "environ", environ) {
            Ok(Some(env)) => {
                if env
                    .split(|b| *b == 0)
                    .any(|v| v.starts_with(marker.as_bytes()))
                {
                    left.push(pid);
                }
            }
            Ok(None) => {}
            Err(problem) => match observe::may_be_ours(pid, start) {
                Ok(false) => {}
                Ok(true) => problems.push(problem),
                Err(why) => problems.push(format!("{problem}; {why}")),
            },
        }
    }
    (left, problems)
}

/// The turns' raw logs copied into `into/<attempt>/`: each one's name, size and sha256.
pub fn keep_logs(project: &Path, into: &Path) -> R<Value> {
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
pub async fn drained(project: &Path) -> Value {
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

/// The run's state once it is terminal (the product's run lifecycle: a state with no successor), read every [`POLL`]
/// for at most `bound` (S2D1-R-100: [`drained`] waits for the attempts only, and the product ends a cancel on its next
/// step after them): `Ok(())` when CANCELLED; another terminal state at once, or a state still not terminal at the
/// bound, `Err` naming it.
pub async fn run_cancelled(
    project: &Path,
    run_id: &str,
    bound: Duration,
    what: &str,
) -> R<Result<(), String>> {
    let until = Instant::now() + bound;
    loop {
        if let Some(verdict) = run_cancelled_read(project, run_id, until, bound, what)? {
            return Ok(verdict);
        }
        tokio::time::sleep(POLL).await;
    }
}

/// [`run_cancelled`] for a caller with no runtime (the judge, DC-S2D1-PROCREAD P4: `judge_attempt`'s fault-cancel
/// read, S2D1-R-301): the same reads every [`POLL`], the thread sleeping between them.
pub fn run_cancelled_blocking(
    project: &Path,
    run_id: &str,
    bound: Duration,
    what: &str,
) -> R<Result<(), String>> {
    let until = Instant::now() + bound;
    loop {
        if let Some(verdict) = run_cancelled_read(project, run_id, until, bound, what)? {
            return Ok(verdict);
        }
        std::thread::sleep(POLL);
    }
}

/// One read of [`run_cancelled`]'s poll: its verdict once the run's state is terminal or `until` passed, else `None`.
fn run_cancelled_read(
    project: &Path,
    run_id: &str,
    until: Instant,
    bound: Duration,
    what: &str,
) -> R<Option<Result<(), String>>> {
    use hoh_core::lifecycle::Lifecycle as _;
    let state = rows(
        project,
        &format!("SELECT state FROM runs WHERE run_id = {}", quoted(run_id)),
    )?[0]["state"]
        .clone();
    let terminal = state
        .as_str()
        .and_then(hoh_core::protocol::RunState::parse)
        .is_some_and(hoh_core::protocol::RunState::is_terminal);
    if terminal || Instant::now() >= until {
        return Ok(Some(if state == "CANCELLED" {
            Ok(())
        } else if terminal {
            Err(format!("{what} terminal is {state}"))
        } else {
            Err(format!(
                "{what} terminal is {state}: not terminal within {bound:?}"
            ))
        }));
    }
    Ok(None)
}

pub fn staffing_binding(project: &Path, run: &str, role: &str) -> R<Option<Value>> {
    Ok(rows(project, &format!("SELECT state, blocked_reason, missing_json FROM role_bindings WHERE run_id = {} AND role = {}", quoted(run), quoted(role)))?
        .as_array().and_then(|rows| rows.first().cloned()))
}
pub fn native_cancel_seen(project: &Path, attempt: &str) -> R<bool> {
    Ok(rows(project, &format!("SELECT count(*) AS n FROM events WHERE kind = 'cancel.native_cancel' AND json_extract(payload_json, '$.attempt_id') = {}", quoted(attempt)))?[0]["n"].as_u64().unwrap_or(0) > 0)
}
/// A fault frame's place as [`Fault::at`] cites it: `<file>:<line>@<byte offset>`, `<line>` the frame's number among
/// the log's complete lines counted from 1 ([`tail`]'s index plus one, the product's received offset plus one).
pub fn fault_at(log: &Path, index: usize, offset: u64) -> String {
    format!(
        "{}:{}@{offset}",
        log.file_name().unwrap_or_default().to_string_lossy(),
        index + 1
    )
}

pub fn observed_faults(
    project: &Path,
    attempt: &str,
    agent: &str,
    offsets: &mut BTreeMap<PathBuf, u64>,
    frames: &mut BTreeMap<PathBuf, Vec<Value>>,
) -> Vec<Fault> {
    let mut found = Vec::new();
    for (family, log) in raw_logs(project, attempt, agent) {
        let all = frames.entry(log.clone()).or_default();
        for (offset, frame) in tail(&log, offsets.entry(log.clone()).or_default()) {
            all.push(frame);
            let i = all.len() - 1;
            if let Some(rule) = faults::rule_of(family, all, i) {
                found.push(Fault {
                    family,
                    rule,
                    attempt: attempt.into(),
                    at: fault_at(&log, i, offset),
                });
            }
        }
    }
    found
}

/// A counted before-read: `(H_before, run snapshot, timeline items)` ([`Followed::before`]).
pub type CountedRead = (i64, Value, Vec<Value>);

/// A counted before-read (decision 6, "结束前后读") of `attempt`, running as `pid` (started at `start`): getRun's
/// watermark H_before, then the run's timeline up to it; counted only when the attempt is still RUNNING as that live
/// process after both reads.
pub async fn counted_read(
    host: &Host,
    project: &Path,
    run_id: &str,
    attempt: &str,
    pid: u32,
    start: u64,
) -> R<Option<CountedRead>> {
    let (_, run) = exchange(host, "GET", &format!("/v1/runs/{run_id}"), None).await?;
    let h = run["watermark"].as_i64().unwrap_or(0);
    let items = {
        let (port, token, run_id) = (host.port, host.token.clone(), run_id.to_owned());
        tokio::task::spawn_blocking(move || {
            host_io::timeline_blocking(port, &token, &run_id, 0, h).map_err(|e| e.to_string())
        })
        .await??
    };
    let still = rows(
        project,
        &format!(
            "SELECT state, pid FROM attempts WHERE attempt_id = {}",
            quoted(attempt)
        ),
    )?;
    Ok((still[0]["state"] == "RUNNING"
        && still[0]["pid"].as_u64() == Some(u64::from(pid))
        && observe::alive_read(pid, start)?)
    .then_some((h, run, items)))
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
        for (role, _) in ROLES {
            if let Some(binding) = staffing_binding(project, run_id, role)? {
                watch.bindings.insert(role.into(), binding);
            }
        }
        let mut states = BTreeMap::new();
        for a in &found {
            let attempt = a["attempt_id"].as_str().unwrap_or_default().to_owned();
            let role = a["role"].as_str().unwrap_or_default().to_owned();
            let agent = a["agent"].as_str().unwrap_or_default().to_owned();
            // Each attempt row is followed on its own (S2C-R-400); a retry is an input of the table, not a stop.
            let f = watch.followed.entry(attempt.clone()).or_default();
            f.attempt.clone_from(&attempt);
            f.role.clone_from(&role);
            f.agent.clone_from(&agent);
            f.state = a["state"].as_str().unwrap_or_default().to_owned();
            f.failure = a["failure_reason"].as_str().map(str::to_owned);
            f.cancel_requested = a["cancel_requested"].as_i64() == Some(1);
            if let Some(pid) = a["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) {
                if f.pid != Some(pid) {
                    f.pid = Some(pid);
                    f.start = observe::stat_read(pid)?.map(|s| s.start);
                }
                if f.state == "RUNNING"
                    && !f.watched
                    && let Some(start) = f.start
                {
                    let area =
                        observe::argument_area(&agent, &snap.node(), &snap.implementation(&agent));
                    f.watcher = Some(observe::Watcher::start(
                        pid, start, &agent, classes, gate, area,
                    ));
                    f.watched = true;
                }
            }
            if f.state != "RUNNING"
                && let Some(watcher) = f.watcher.take()
            {
                f.observation = watcher.join();
            }
            // A role's state for the cancel trigger: a FAILED or BLOCKED attempt stays its state, else its latest.
            let state = states.entry(role.clone()).or_insert_with(String::new);
            if !matches!(state.as_str(), "FAILED" | "BLOCKED") {
                state.clone_from(&f.state);
            }
            let native_cancel = native_cancel_seen(project, &attempt)?;
            for fault in observed_faults(project, &attempt, &agent, &mut offsets, &mut frames) {
                if take_fault(
                    &mut watch.fault_cancel,
                    watch.other_cancel.as_deref(),
                    f,
                    fault,
                    native_cancel,
                ) {
                    watch.cancel_at = Some(Instant::now());
                    let (accepted, answers) = host_io::cancel(
                        host,
                        project,
                        run_id,
                        "t01405-fault",
                        "TEST-014-05: a fault frame",
                    )
                    .await;
                    watch.cancel_accepted = Some(accepted);
                    watch.cancel_answers.push(answers);
                }
            }
            // A counted before-read (decision 6, "结束前后读").
            if f.state == "RUNNING"
                && let (Some(pid), Some(start)) = (f.pid, f.start)
                && observe::alive_read(pid, start)?
            {
                if let Some(read) =
                    counted_read(host, project, run_id, &attempt, pid, start).await?
                {
                    f.before.push(read);
                }
                // The reconnect, once per attempt, when the attempt has a committed public part.
                if !reconnects.contains_key(&attempt)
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
                        attempt.clone(),
                        std::thread::spawn(move || reconnect(&info, port, &run_id, &attempt)),
                    );
                }
            }
        }
        if watch.fault_cancel.is_none()
            && watch
                .bindings
                .values()
                .any(|b| turn::staffing_refusal(Some(b)).is_some())
        {
            watch.cancel_at = Some(Instant::now());
            let (accepted, answers) = host_io::cancel(
                host,
                project,
                run_id,
                "t01405-staffing",
                "TEST-014-05: staffing refusal",
            )
            .await;
            watch.cancel_accepted = Some(accepted);
            watch.cancel_answers.push(answers);
            watch.other_cancel = Some("staffing refusal before wait".into());
            break;
        }
        let (run_state, closed) = run_state(project, run_id)?;
        watch.run_state = run_state;
        if watch.fault_cancel.is_some() {
            break;
        }
        if let Some(why) = cancel_trigger(&states, &watch.run_state, closed) {
            watch.cancel_at = Some(Instant::now());
            let (accepted, answers) = host_io::cancel(
                host,
                project,
                run_id,
                "t01405-done",
                &format!("TEST-014-05: {why}"),
            )
            .await;
            watch.cancel_accepted = Some(accepted);
            watch.cancel_answers.push(answers);
            watch.other_cancel = Some(why);
            break;
        }
        if Instant::now() > until {
            watch.cancel_at = Some(Instant::now());
            let (accepted, answers) = host_io::cancel(
                host,
                project,
                run_id,
                "t01405-late",
                "TEST-014-05: out of time",
            )
            .await;
            watch.cancel_accepted = Some(accepted);
            watch.cancel_answers.push(answers);
            watch.other_cancel = Some(format!("no cancel trigger within {} s", LOOP.as_secs()));
            watch.timed_out = true;
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    // All groups are sampled together against ONE CancelRun Instant, before joining any reconnect thread.
    let world = std::fs::canonicalize(world_of(project)).unwrap_or_else(|_| world_of(project));
    observe_cleanup(&mut watch, |pid| {
        super::procs::left_after(pid, &[], &world)
            .map(|left| left.is_empty())
            .map_err(|e| e.to_string())
    })
    .await;
    // The watchers of the attempts still RUNNING when the loop ended.
    for f in watch.followed.values_mut() {
        if let Some(watcher) = f.watcher.take() {
            f.observation = watcher.join();
        }
    }
    for (attempt, handle) in reconnects {
        let seen = handle.join().unwrap_or_else(
            |_| json!({"error": "the reconnect thread panicked", "not_observed": true}),
        );
        if let Some(f) = watch.followed.get_mut(&attempt) {
            f.reconnect = Some(seen);
        }
    }
    Ok(watch)
}

/// The run's state and whether its first verification round closed (a `verification.round_closed` event of the run):
/// the cancel trigger's inputs.
pub fn run_state(project: &Path, run_id: &str) -> R<(String, bool)> {
    let run_now = rows(
        project,
        &format!(
            "SELECT state, (SELECT count(*) FROM events WHERE run_id = {r} AND kind = 'verification.round_closed') \
             AS closed FROM runs WHERE run_id = {r}",
            r = quoted(run_id)
        ),
    )?;
    Ok((
        run_now[0]["state"].as_str().unwrap_or_default().to_owned(),
        run_now[0]["closed"].as_i64().unwrap_or(0) > 0,
    ))
}

/// An attempt's cancel ladder: its escalation steps and its end (persistence/control.rs).
const CANCEL_STEPS: [&str; 6] = [
    "cancel.native_cancel",
    "cancel.sigterm",
    "cancel.sigkill",
    "cancel.reaped",
    "cancel.lost",
    "cancel.unreaped",
];

#[derive(Debug)]
pub struct CancelObserved {
    /// One TurnFacts per attempt row of the cancel task ([`turn::turn_attempts`]).
    pub facts: Vec<turn::TurnFacts>,
    pub record: Value,
    /// What the loop's judging read of the product's rows after its cancel ([`cancel_raw_usage`], [`cancel_ladder`]).
    pub rows: CancelRows,
}

/// The product's rows of the cancel turn's followed attempt as the loop read them after its cancel (S2C3-R-100, R-101):
/// the rules [`cancel_raw_usage`] and [`cancel_ladder`] judge them, pure functions over these rows (the E2E applies its
/// forgeries to them).
#[derive(Debug, Clone, Default)]
pub struct CancelRows {
    /// The attempt the loop followed.
    pub attempt: String,
    /// Its raw log's family (`None`: it wrote none) and bytes.
    pub family: Option<Family>,
    pub raw: Vec<u8>,
    /// The bytes of the raw log the loop's tail had read when it cancelled (its position in that file).
    pub read: usize,
    /// The attempt's public parts as committed ([`public_parts`]).
    pub parts: Vec<Part>,
    /// The seq of the run's `run.cancel_requested` event the driver's CancelRun committed ([`cancel_requested_seq`]);
    /// none when the turn ended on its own before it (`Cancel::AfterEnd`, S2C-R-403).
    pub cancel_seq: Option<u64>,
    /// The cancel events of the attempt and of the run, by seq (`seq`, `kind`, `created_at`, `attempt_id`).
    pub ladder: Vec<Value>,
    /// Whether the driver's CancelRun was accepted.
    pub accepted: bool,
}

/// The seq of the run's first `run.cancel_requested` event committed by the cancel turn's CancelRun (host_io::cancel's
/// command ids `c-t01405-cancel-<reason>-<n>`, named in the event's payload), if any.
pub fn cancel_requested_seq(project: &Path, run_id: &str) -> R<Option<u64>> {
    Ok(rows(
        project,
        &format!(
            "SELECT min(seq) AS s FROM events WHERE run_id = {} AND kind = 'run.cancel_requested' \
        AND json_extract(payload_json, '$.command_id') LIKE 'c-t01405-cancel-%'",
            quoted(run_id)
        ),
    )?[0]["s"]
        .as_u64())
}

/// The cancel turn's raw_usage on its rows (S2C3-R-100, ADR-045's cancel turn): the two directions apart, at the cancel
/// itself. Parts -> frames: every activity or usage part the attempt committed (before the cancel or after it, a product
/// action after F judged as usual, DC-S2-EVIDENCE (4')) names its frame in the WHOLE raw log, as the product's frame
/// reader gives it (DC-S2C-FRAMES), and carries its values. Frames -> parts: only the frames before the greatest
/// received offset among the parts committed before the cancel (seq below `cancel_seq`, the run's
/// `run.cancel_requested`) need their parts among those: the drain settles in queue order (one publisher,
/// M4T09R-504) and the normaliser gives a frame's activity and usage when it reads the frame, so every frame before a
/// committed part's was read and settled before it; that frame itself is not required (the cancel's abort may fall
/// between two of its parts). Without a committed cancel (the turn ended on its own) both directions cover the whole
/// log. The loop's tail position (`read`) is an observation only, never the boundary.
pub fn cancel_raw_usage(rows: &CancelRows) -> Result<(), String> {
    let Some(family) = rows.family else {
        return Err("no raw log".into());
    };
    usage_at_cancel(family_id(family), &rows.raw, &rows.parts, rows.cancel_seq)
}

fn usage_at_cancel(
    family: &str,
    raw: &[u8],
    parts: &[Part],
    cancel_seq: Option<u64>,
) -> Result<(), String> {
    let before: Vec<Part> = parts
        .iter()
        .filter(|p| cancel_seq.is_none_or(|c| p.seq < c))
        .cloned()
        .collect();
    let below = match cancel_seq {
        Some(_) => before
            .iter()
            .filter_map(|p| p.received_offset)
            .max()
            .unwrap_or_default(),
        None => u64::MAX,
    };
    judge::raw_usage_split(family, raw, parts, &before, below)
}

/// The cancel turn's ladder on its rows (S2C3-R-101, a product action): the CancelRun accepted, and the attempt's own
/// escalation steps and end (persistence/control.rs: native_cancel, sigterm, sigkill, then reaped, lost or unreaped)
/// start with its native cancel and end in reaped; its diagnostics, the run's cancel.workspace and another attempt's
/// steps are no step of its ladder.
pub fn cancel_ladder(rows: &CancelRows) -> Result<(), String> {
    let (attempt, accepted) = (&rows.attempt, rows.accepted);
    let kinds: Vec<_> = rows
        .ladder
        .iter()
        .filter(|e| e["attempt_id"] == attempt.as_str())
        .filter_map(|e| e["kind"].as_str())
        .filter(|k| CANCEL_STEPS.contains(k))
        .collect();
    if accepted
        && kinds.first() == Some(&"cancel.native_cancel")
        && kinds.last() == Some(&"cancel.reaped")
    {
        Ok(())
    } else {
        Err(format!("accepted={accepted}; cancel ladder {kinds:?}"))
    }
}

/// A step the cancel turn runs on its controlled cancel between its last tail and its CancelRun, given the project and
/// the followed attempt (DC-S2C4-WINDOW: the E2E's (b') opens its stand-in's gate there and waits for the product's
/// parts of the frames behind it); an error stops the cancel turn before its CancelRun. Every formal and live path
/// passes `None`: nothing runs, the CancelRun follows the detach/reconnect as it always did.
pub type BeforeCancel<'a> = Box<
    dyn FnOnce(PathBuf, String) -> std::pin::Pin<Box<dyn std::future::Future<Output = R> + 'a>>
        + 'a,
>;

/// The controlled run uses the same TurnFacts and assertion composition as normal and faulted turns.
/// Refusal is read before every wait; a fault is cancelled at the frame, with its actual family and offset.
#[allow(clippy::too_many_arguments)]
pub async fn cancel_turn(
    host: &Host,
    info: &hoh_client::HostInfo,
    project: &Path,
    snap: &Snapshot,
    classes: &Classes,
    gate: &Path,
    probe: Probe,
    prior_frames: Vec<Fault>,
    before_cancel: Option<BeforeCancel<'_>>,
) -> CancelObserved {
    cancel_turn_observed(
        host,
        info,
        project,
        snap,
        classes,
        gate,
        probe,
        prior_frames,
        before_cancel,
    )
    .await
    .0
}

/// [`cancel_turn`] along with the raw `(attempt, Observation)` so [`judge_check`] merges row ④ K4a records on raw OS
/// path bytes rather than reading lossily rendered paths back out of `cancel_turn.record` (LOW22-R-100).
#[allow(clippy::too_many_arguments)]
async fn cancel_turn_observed(
    host: &Host,
    info: &hoh_client::HostInfo,
    project: &Path,
    snap: &Snapshot,
    classes: &Classes,
    gate: &Path,
    probe: Probe,
    prior_frames: Vec<Fault>,
    mut before_cancel: Option<BeforeCancel<'_>>,
) -> (CancelObserved, Option<(String, Observation)>) {
    let mut facts = turn::TurnFacts::new("cancel", "claude", Family::Claude, probe);
    facts.prior_frames = prior_frames;
    let mut checks = Vec::new();
    // The cancel task's attempt rows, and the one the loop followed (its observations are `facts`').
    let mut attempt_rows: Vec<Value> = Vec::new();
    let mut followed = String::new();
    let mut judged = CancelRows::default();
    let result = async {
        let run_id = host_io::started(host, "t01405-cancel", "TEST-014-05 cancel").await?;
        seed(project, &run_id, CANCEL_TASK, CANCEL_PROMPT)?;
        let until = Instant::now() + CANCEL_TOOL;
        let mut observation = Observation::default();
        let mut watcher: Option<observe::Watcher> = None;
        let mut offsets = BTreeMap::new();
        let mut frames = BTreeMap::new();
        let mut sleeps = Vec::new();
        let mut reconnected = None;
        // The cancel turn's CancelRun Instant and, after the loop, its followed attempt: what cleanup_round samples.
        let mut own = Watch::default();
        let mut answers = Value::Null;
        let mut accepted = false;
        let mut before = Vec::new();
        let mut attempt = String::new();
        let mut pid = None;
        let mut start = None;
        loop {
            facts.staffing = staffing_binding(project, &run_id, "developer")?;
            attempt_rows = attempts(project, &run_id)?.into_iter().filter(|a| a["task_id"] == CANCEL_TASK).collect();
            if refused_before_wait(facts.staffing.as_ref(), &attempt_rows) {
                return Ok::<(Value, Option<(String, Observation)>), Box<dyn std::error::Error>>((
                    json!({"run_id":run_id,"role_binding":facts.staffing,
                        "attempt_rows":attempt_rows,"stopped_before_wait":"staffing refusal"}),
                    None,
                ));
            }
            // The loop follows the first attempt row it sees; any other row is judged by its row, not followed (S2C-R-400).
            if let Some(a) = attempt_rows
                .iter()
                .find(|r| followed.is_empty() || r["attempt_id"] == followed.as_str())
                .cloned()
            {
                attempt = a["attempt_id"].as_str().unwrap_or_default().to_owned();
                followed.clone_from(&attempt);
                pid = a["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
                if let Some(p) = pid {
                    if start.is_none() {
                        start = observe::stat_read(p)?.map(|s| s.start);
                    }
                    if a["state"] == "RUNNING" && watcher.is_none() && let Some(s) = start {
                        let area = observe::argument_area("claude", &snap.node(), &snap.implementation("claude"));
                        watcher = Some(observe::Watcher::start(p, s, "claude", classes, gate, area));
                    }
                }
                let native_cancel = native_cancel_seen(project, &attempt)?;
                for fault in observed_faults(project, &attempt, "claude", &mut offsets, &mut frames) {
                    if turn::fault_action(facts.cancel.as_ref(), a["cancel_requested"].as_i64() == Some(1), a["failure_reason"].as_str(), native_cancel) {
                        facts.frames.push(fault.clone());
                        facts.cancel = Some(Cancel::Fault(fault));
                        own.cancel_at = Some(Instant::now());
                        (accepted, answers) = host_io::cancel(host, project, &run_id, "t01405-cancel-fault", "TEST-014-05: cancel turn fault frame").await;
                        break;
                    }
                }
                if own.cancel_at.is_some() { break; }
                if let Some(p) = pid.filter(|_| a["state"] == "RUNNING") {
                    before = public_parts(project, &attempt)?;
                    sleeps = super::procs::tool_sleeps(&std::fs::canonicalize(world_of(project))?, p);
                    if before.iter().any(|p| p.kind == "public.tool_started") && !sleeps.is_empty() {
                        let (i, port, r, a) = (info.clone(), host.port, run_id.clone(), attempt.clone());
                        reconnected = Some(tokio::task::spawn_blocking(move || reconnect(&i, port, &r, &a)).await?);
                        before = public_parts(project, &attempt)?;
                        facts.cancel = Some(Cancel::Controlled("tool and sleep observed; detach/reconnect completed".into()));
                        // DC-S2C4-WINDOW: no tail after this point; `None` on every formal and live path.
                        if let Some(step) = before_cancel.take() {
                            step(project.to_path_buf(), attempt.clone()).await?;
                        }
                        own.cancel_at = Some(Instant::now());
                        (accepted, answers) = host_io::cancel(host, project, &run_id, "t01405-cancel-turn", "TEST-014-05: the controlled cancel").await;
                        break;
                    }
                }
                if matches!(a["state"].as_str(), Some("SETTLED" | "FAILED" | "CANCELLED")) {
                    checks.push(("tool_running", Class::NeedsAgentOutputAfterF, Err("the turn ended before its tool and sleep were observed".into())));
                    // S2C-R-403: the run is cancelled all the same (its other turns would run on, unobserved, until the
                    // host stops): a CancelRun after the attempt's observed end, a record of it as the normal run's.
                    facts.cancel = Some(Cancel::AfterEnd("the cancel turn ended before its tool and sleep were observed".into()));
                    own.cancel_at = Some(Instant::now());
                    (accepted, answers) = host_io::cancel(host, project, &run_id, "t01405-cancel-ended", "TEST-014-05: the cancel turn ended before its tool").await;
                    break;
                }
            }
            if Instant::now() > until {
                checks.push(("tool_running", Class::NeedsAgentOutputAfterF, Err("no Bash tool and sleep within the bound".into())));
                facts.cancel = Some(Cancel::Other("cancel tool deadline".into()));
                own.cancel_at = Some(Instant::now());
                (accepted, answers) = host_io::cancel(host, project, &run_id, "t01405-cancel-late", "TEST-014-05: cancel tool deadline").await;
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        facts.cancel_accepted = own.cancel_at.map(|_| accepted);
        // The followed attempt's group against the cancel turn's own CancelRun Instant, as follow() samples the run's.
        if pid.is_some() {
            own.followed.insert(attempt.clone(), Followed { pid, ..Followed::default() });
        }
        observe_cleanup(&mut own, |p| super::procs::left_after(p, &sleeps, &world_of(project)).map(|left| left.is_empty()).map_err(|e| e.to_string())).await;
        if let Some(w) = watcher.take() { observation = w.join(); }
        let cleanup = own.followed.get(&attempt).and_then(|f| f.cleanup);
        // A cleanup look that failed proved nothing (audit row 28): without a later look that proved the group gone within
        // the bound, its problems are the turn's (FAIL); with one, they are recorded (`cleanup_look_problems`).
        let looks = own.followed.get(&attempt).map(|f| f.cleanup_problems.clone()).unwrap_or_default();
        if !looks.is_empty() && !cleanup.is_some_and(turn::Cleanup::holds) {
            checks.push(("left_after_look", Class::ProductAction, Err(looks.join("; "))));
        }
        let _ = drained(project).await;
        attempt_rows = attempts(project, &run_id)?.into_iter().filter(|a| a["task_id"] == CANCEL_TASK).collect();
        let after = public_parts(project, &attempt)?;
        let logs = raw_logs(project, &attempt, "claude");
        // A CancelRun after the attempt's own end is no boundary of its raw usage: its whole log is judged (S2C-R-403).
        let ended_first = matches!(facts.cancel, Some(Cancel::AfterEnd(_)));
        judged = CancelRows { attempt: attempt.clone(), parts: after.clone(), accepted,
            cancel_seq: if ended_first { None } else { cancel_requested_seq(project, &run_id)? }, ..CancelRows::default() };
        if let Some((family, path)) = logs.iter().find(|(_, p)| p.is_file()) {
            facts.family = *family;
            facts.raw_file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let bytes = std::fs::read(path)?;
            facts.raw_log = !bytes.is_empty();
            checks.push(("frame_identity", Class::PreFFact, judge::parts_locate_frames(&after, &bytes)));
            checks.push(("complete_with_native_end", Class::ProductAction,
                judge::no_invented_complete(&after, |p| judge::native_end_after(&after, p, &bytes))));
            judged.read = offsets.get(path).map_or(0, |o| usize::try_from(*o).unwrap_or(usize::MAX)).min(bytes.len());
            judged.family = Some(*family);
            judged.raw = bytes;
            checks.push(("raw_usage", Class::PreFFact, cancel_raw_usage(&judged)));
        }
        let ladder = rows(project, &format!("SELECT seq, kind, created_at, json_extract(payload_json, '$.attempt_id') AS attempt_id \
            FROM events WHERE kind LIKE 'cancel.%' AND (json_extract(payload_json, '$.attempt_id') = {a} OR run_id = {r}) ORDER BY seq",
            a=quoted(&attempt), r=quoted(&run_id)))?;
        judged.ladder = ladder.as_array().cloned().unwrap_or_default();
        // An attempt that ended before the CancelRun has no ladder of it (S2C-R-403).
        if facts.cancel.is_some() && !ended_first && pid.is_some() {
            checks.push(("cancel_ladder", Class::ProductAction, cancel_ladder(&judged)));
        }
        let prefix:Vec<_> = before.iter().map(|p| (p.seq,json!(p.text))).collect();
        let whole:Vec<_> = after.iter().map(|p| (p.seq,json!(p.text))).collect();
        checks.push(("before_prefix_of_after", Class::ProductAction, judge::before_is_prefix(&prefix,&whole)));
        let open_tool = after.iter().any(|p| p.kind == "public.tool_started") && !after.iter().any(|p| p.kind == "public.tool_completed");
        let gap = after.iter().any(|p| p.kind == "public.gap");
        checks.push(("open_tool_gap", Class::ProductAction, if !open_tool || gap {Ok(())} else {Err("the open tool part has no public.gap".into())}));
        if matches!(facts.cancel, Some(Cancel::Fault(_))) {
            checks.push(("controlled_cancel_observation", Class::NeedsAgentOutputAfterF, Err("fault arrived before controlled tool/reconnect observation".into())));
        }
        let gate_facts = observe::GateFacts::read(&observe::gate_record(project, &attempt), &snap.implementation("claude"));
        let problems = observation.problems("claude", &snap.root, &snap.implementation("claude"), &snap.node(), &gate_facts);
        checks.push(("closure", Class::ProductAction, if problems.is_empty() {Ok(())} else {Err(problems.join("; "))}));
        if facts.cancel.is_some() {
            // The product ends the cancel on its next step after the drain: its terminal state within CLEANUP (S2D1-R-100).
            checks.push(("run_terminal",Class::ProductAction,run_cancelled(project, &run_id, CLEANUP, "cancel run").await?));
        }
        facts.assertions = turn::turn_assertions(turn::started(pid, facts.raw_log), facts.cancel.as_ref(), std::mem::take(&mut checks), reconnected.as_ref(), cleanup);
        let record = json!({"run_id":run_id,"attempt":attempt,"attempt_rows":attempt_rows,"role_binding":facts.staffing,
            "pid":pid,"start":start,"accepted":accepted,"answers":answers,"cancel":format!("{:?}",facts.cancel),
            "cancel_seq":judged.cancel_seq,"read_at_cancel":judged.read,
            "raw_file":facts.raw_file,"raw_log":facts.raw_log,"gone_after_ms":cleanup.and_then(|c| c.gone_after).map(|d|d.as_millis()),
            "cleanup_look_problems":looks,
            "ladder":ladder,"reconnect":reconnected,"open_tool_had_gap":open_tool && gap,"observation":observation.json(),
            "identity":observation.identity_json("claude", &snap.implementation("claude"), &snap.node(), &gate_facts),
            "user_config_derived":observation.user_config_derived("claude")});
        Ok((record, Some((attempt, observation))))
    }.await;
    let (record, cancel_observation) = result.unwrap_or_else(|e| {
        facts.cause = format!("the cancel turn stopped: {e}");
        if attempt_rows.iter().any(|a| a["pid"].is_u64()) {
            facts.assertions.push(Assertion::new(
                "driver",
                Class::ProductAction,
                Seen::Fails(facts.cause.clone()),
            ));
        }
        (
            json!({"detail":facts.cause,"attempt_rows":attempt_rows,"role_binding":facts.staffing}),
            None,
        )
    });
    // S2C-R-400: one TurnFacts per attempt row; only the followed one carries the loop's observations.
    let mut template = facts.clone();
    template.attempt = None;
    let per_row = attempt_rows
        .iter()
        .map(|row| {
            if !followed.is_empty() && row["attempt_id"] == followed.as_str() {
                let mut own = facts.clone();
                own.attempt = Some(row.clone());
                own
            } else {
                let id = row["attempt_id"].as_str().unwrap_or_default();
                let (raw_file, raw_log) = own_raw_log(project, id, "claude");
                turn::unfollowed(&template, row.clone(), &raw_file, raw_log)
            }
        })
        .collect();
    (
        CancelObserved {
            facts: turn::turn_attempts(template, per_row),
            record,
            rows: judged,
        },
        cancel_observation,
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
    mut cancel_turn: CancelObserved,
    cancel_observation: Option<(String, Observation)>,
    manifest: Option<&[u8]>,
    sessions: &[Value],
    mut observations: Value,
) -> R<Value> {
    let manifest = manifest_value(manifest);
    let final_attempts = attempts(project, run_id)?;
    // The run's activity facts as the projection counts them (ui/baseline.rs:133-138), for the 455 rule.
    let activities = run_activities(project, run_id)?;
    let mut turns = Vec::new();
    let mut turn_obs = serde_json::Map::new();
    // DC-S2-EVIDENCE (6): F covers the attempts its CancelRun cancelled, ordered by the product's own events; without F
    // the driver's other-reason CancelRun is ordered the same way (S2D2-RCA-006).
    let cancel_seq = if watch.fault_cancel.is_some() {
        fault_cancel_seq(project, run_id)?
    } else if watch.other_cancel.is_some() {
        other_cancel_seq(project, run_id)?
    } else {
        None
    };
    let mut scope_notes = Vec::new();
    for (role, agent) in ROLES {
        let probe = login_probe(logins, agent);
        let template = turn_template(project, run_id, role, agent, probe, watch)?;
        // S2C-R-400: one TurnFacts per attempt row of the role, each with its own parts, raw file, frames, terminal.
        let mut attempts = Vec::new();
        let mut observed = Vec::new();
        for (k, row) in final_attempts
            .iter()
            .filter(|a| a["role"] == role)
            .enumerate()
        {
            let id = row["attempt_id"].as_str().unwrap_or_default().to_owned();
            let order = CancelOrder {
                terminal_seq: terminal_seq(project, &id)?,
                cancel_seq,
            };
            let (cancel, note) = attempt_cancel(
                watch.fault_cancel.as_ref(),
                watch.other_cancel.as_deref(),
                row,
                order,
            );
            let scope = json!({"cancel": format!("{cancel:?}"), "terminal_seq": order.terminal_seq,
                "cancel_seq": order.cancel_seq, "note": note});
            if let Some(why) = &note {
                scope_notes.push(format!("{id}: {why}"));
            }
            let Some(f) = watch.followed.get(&id) else {
                let (raw_file, raw_log) = own_raw_log(project, &id, agent);
                let mut facts = turn::unfollowed(&template, row.clone(), &raw_file, raw_log);
                facts.cancel = cancel;
                attempts.push(facts);
                observed.push(
                    json!({"attempt": id, "role": role, "followed": false, "row": row,
                    "raw_log": raw_log, "raw_file": raw_file, "fault_scope": scope}),
                );
                continue;
            };
            let suffix = if k == 0 {
                String::new()
            } else {
                format!("-{}", k + 1)
            };
            let default_family = template.family;
            let result_file = (role == "developer").then(|| {
                let [(_, ma), (_, mb)] = &markers.files["developer"];
                let shown = git(project, &["log", "--all", "-p", "--", "t014-05-result.md"])
                    .unwrap_or_default();
                result_file_holds(&shown, (ma, mb))
            });
            let files: Vec<(&str, &str)> = markers.files[role]
                .iter()
                .map(|(n, m)| (n.as_str(), m.as_str()))
                .collect();
            let AttemptJudged {
                parts,
                sources,
                family,
                log,
                checks,
            } = attempt_checks(
                project,
                &manifest,
                snap,
                &activities,
                f,
                after.get(&id),
                &AttemptScope {
                    run_id,
                    agent,
                    default_family,
                    reply: &markers.reply[role],
                    files: &files,
                    result_file,
                    cancel: cancel.as_ref(),
                    order,
                    fault_cancel: watch.fault_cancel.as_ref(),
                },
            )?;
            let facts = followed_facts(
                &template,
                row,
                f,
                (family, &log, &sources, checks),
                cancel,
                watch.cancel_accepted,
            );
            let wrote = facts.raw_log;
            attempts.push(facts);
            observed.push(json!({"attempt": f.attempt, "role": role, "state": f.state, "failure": f.failure,
                "fault_scope": scope, "raw_log": wrote,
                "pid": f.pid, "start": f.start, "before_reads": f.before.len(), "faults": f.faults.iter().map(|x| json!({"rule": x.rule.id,
                "tag": x.rule.tag.as_str(), "at": x.at})).collect::<Vec<_>>(), "after_stop": f.after_stop, "reconnect": f.reconnect,
                "cleanup_look_problems": f.cleanup_problems,
                "observation": f.observation.json(), "identity": f.observation.identity_json(agent, &snap.implementation(agent),
                &snap.node(), &observe::GateFacts::read(&observe::gate_record(project, &f.attempt), &snap.implementation(agent))),
                "parts": parts.len(), "log": log.file_name().map(|n| n.to_string_lossy().into_owned())}));
            // Raw evidence: the reads.
            let reads = raw.join("reads");
            std::fs::create_dir_all(&reads)?;
            std::fs::write(
                reads.join(format!("{role}{suffix}-before.json")),
                serde_json::to_vec_pretty(
                    &f.before
                        .iter()
                        .map(|(h, run, items)| json!({"h": h, "run": run, "items": items}))
                        .collect::<Vec<_>>(),
                )?,
            )?;
            if let Some((gone, h, run, items)) = after.get(&id) {
                std::fs::write(
                    reads.join(format!("{role}{suffix}-after.json")),
                    serde_json::to_vec_pretty(
                        &json!({"pid_gone": gone, "h": h, "run": run, "items": items}),
                    )?,
                )?;
            }
        }
        if let Some((first, retries)) = observed.split_first() {
            let mut first = first.clone();
            if !retries.is_empty() {
                first["retries"] = json!(retries);
            }
            turn_obs.insert(agent.to_owned(), first);
        }
        turns.push(turn::turn_attempts(template, attempts));
    }
    let verdicts = check_verdicts(&mut turns, &cancel_turn.facts);
    let names: Vec<(String, String)> = turns
        .iter()
        .filter_map(|t| t.first().map(|f| (f.name.clone(), f.agent.clone())))
        .collect();
    let (status, detail, fields) = fields_json(&names, &verdicts, logins);
    if let Some(v) = verdicts.last() {
        cancel_turn.record["verdict"] = field_json(v, None);
    }
    std::fs::write(
        raw.join("cancel.json"),
        serde_json::to_vec_pretty(&cancel_turn.record)?,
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
    // Row ④'s records, one per (family, raw path bytes, sha256) across the attempts, the cancel turn's included
    // (S2D2-RCA-007, LOW22-R-100). Never read lossily rendered paths back out of `cancel_turn.record`.
    if let Some(record) = cancel_turn.record.as_object_mut() {
        record.remove("user_config_derived");
    }
    let cancel_k4a = cancel_observation
        .as_ref()
        .map(|(attempt, observation)| (attempt.as_str(), observation));
    observations["processes"] =
        json!({"user_config_derived": merge_check_user_config_derived(watch, cancel_k4a)});
    observations["cancel"] = cancel_turn.record;
    observations["run_id"] = json!(run_id);
    observations["drained"] = drained;
    observations["other_cancel"] = json!(watch.other_cancel);
    // Attempts whose order against F's CancelRun the product facts left open: covered, fail closed (S2C-R-501).
    observations["fault_scope_unproven"] = json!(scope_notes);
    let sessions: Vec<Value> = sessions
        .iter()
        .map(|s| {
            json!({"agent": s["agent"], "cli_version": s["cli_version"],
        "session_id": s["session_id"], "resolved_model": s["resolved_model"]})
        })
        .collect();
    Ok(verdict_value(
        (status, detail, fields),
        sessions,
        observations,
    ))
}

/// Row ④'s records merged across all followed attempts and the cancel turn on raw OS path bytes (CR-061,
/// LOW22-R-100, DC-LOW21-OWN-FRAME O1), rendering paths lossily only when writing the output JSON.
pub fn merge_check_user_config_derived(
    watch: &Watch,
    cancel: Option<(&str, &Observation)>,
) -> Value {
    let mut observed: Vec<(&str, &str, &Observation)> = watch
        .followed
        .values()
        .map(|f| (f.attempt.as_str(), f.agent.as_str(), &f.observation))
        .collect();
    if let Some((attempt, observation)) = cancel {
        observed.push((attempt, "claude", observation));
    }
    observe::user_config_derived_by_family(&observed)
}

/// The family a turn of `agent` is judged by when it wrote no part (its first transport's).
pub fn family_of(agent: &str) -> Family {
    match agent {
        "codex" => Family::CodexAppServer,
        "pi" => Family::Pi,
        _ => Family::Claude,
    }
}

/// The turn template of `role` on `agent` (judge_check's): its family by agent, the login probe, the role's binding
/// (the store's row, else the one followed), its upstream agent, the cause of a turn with no attempt, and the run's
/// cancel.
pub fn turn_template(
    project: &Path,
    run_id: &str,
    role: &str,
    agent: &str,
    probe: Probe,
    watch: &Watch,
) -> R<turn::TurnFacts> {
    let mut template = turn::TurnFacts::new(agent, agent, family_of(agent), probe);
    template.staffing = role_binding(
        staffing_binding(project, run_id, role)?,
        watch.bindings.get(role),
    );
    template.upstream = upstream_agent(role).into();
    template.cause = format!("no {role} attempt; run {}", watch.run_state);
    template.cancel = template_cancel(watch.fault_cancel.as_ref(), watch.other_cancel.as_deref());
    Ok(template)
}

/// A followed attempt's facts for the verdict table (judge_check's): the template with the attempt's row, its cancel,
/// the family and raw log [`attempt_checks`] judged it by (`(family, log, sources, checks)`), whether any own raw log
/// has content (S2C-R-500, as for an unfollowed row), its fault frames and its assertions.
pub fn followed_facts(
    template: &turn::TurnFacts,
    row: &Value,
    f: &Followed,
    (family, log, sources, checks): (Family, &Path, &[Source], Checks),
    cancel: Option<Cancel>,
    cancel_accepted: Option<bool>,
) -> turn::TurnFacts {
    let mut facts = template.clone();
    facts.attempt = Some(row.clone());
    facts.cancel = cancel;
    facts.cancel_accepted = cancel_accepted;
    facts.family = family;
    facts.raw_file = log
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    facts.raw_log = sources.iter().any(|(_, _, bytes)| !bytes.is_empty());
    facts.frames = f.faults.clone();
    facts.assertions = turn::turn_assertions(
        turn::started(f.pid, facts.raw_log),
        facts.cancel.as_ref(),
        checks,
        f.reconnect.as_ref(),
        f.cleanup,
    );
    facts
}

/// The login probe of `agent` the verdict reads: its record's, UNKNOWN when there is none (never LOGGED_IN).
pub fn login_probe(logins: &BTreeMap<String, login::Record>, agent: &str) -> Probe {
    logins.get(agent).map_or(Probe::Unknown, |r| r.probe)
}

/// A role's binding: the store's row, else the one the loop followed.
pub fn role_binding(stored: Option<Value>, followed: Option<&Value>) -> Option<Value> {
    stored.or_else(|| followed.cloned())
}

/// The cancel turn stops before its wait when its role's binding is a staffing refusal and none of its attempts has
/// a pid yet.
pub fn refused_before_wait(staffing: Option<&Value>, attempts: &[Value]) -> bool {
    turn::staffing_refusal(staffing).is_some() && attempts.iter().all(|a| a["pid"].is_null())
}

/// A fault frame `fault` read in followed attempt `f` (follow()'s intake): the run's first fault, when
/// [`turn::fault_action`] says it may cancel, becomes the run's fault cancel and the attempt's own frame, and true
/// says the caller sends its CancelRun now; any other one is recorded as read after a stop, never evidence.
pub fn take_fault(
    fault_cancel: &mut Option<Fault>,
    other_cancel: Option<&str>,
    f: &mut Followed,
    fault: Fault,
    native_cancel: bool,
) -> bool {
    let existing = fault_cancel
        .clone()
        .map(Cancel::Fault)
        .or_else(|| other_cancel.map(|o| Cancel::Other(o.to_owned())));
    if turn::fault_action(
        existing.as_ref(),
        f.cancel_requested,
        f.failure.as_deref(),
        native_cancel,
    ) {
        *fault_cancel = Some(fault.clone());
        f.faults.push(fault);
        true
    } else {
        f.after_stop.push(json!({"rule":fault.rule.id,"tag":fault.rule.tag.as_str(),"at":fault.at,"family":family_id(fault.family)}));
        false
    }
}

/// The check's verdicts: the three roles' turns, then the cancel turn's attempts exactly as cancel_turn observed
/// them, through one [`turn::judge_turns`] (nothing between the observation and the table drops an assertion or a
/// frame).
pub fn check_verdicts(
    turns: &mut Vec<Vec<turn::TurnFacts>>,
    cancel: &[turn::TurnFacts],
) -> Vec<verdict::Verdict> {
    turns.push(cancel.to_vec());
    turn::judge_turns(turns)
}

/// The run's activity facts as the projection counts them (ui/baseline.rs:133-138), for the 455 rule: its
/// `public.activity` and `public.usage` payloads in seq order.
pub fn run_activities(project: &Path, run_id: &str) -> R<Vec<judge::Activity>> {
    Ok(rows(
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
    .collect())
}

/// What [`attempt_checks`] judges one followed attempt by, beside the store: its run and agent, the family its turn
/// falls back to, the role's markers, the developer's result-file check (`None` for another role), the attempt's cancel
/// and its order against the run's CancelRun (DC-S2-EVIDENCE (6), S2D2-RCA-006) and F itself.
pub struct AttemptScope<'a> {
    pub run_id: &'a str,
    pub agent: &'a str,
    pub default_family: Family,
    pub reply: &'a str,
    pub files: &'a [(&'a str, &'a str)],
    pub result_file: Option<Result<(), String>>,
    pub cancel: Option<&'a Cancel>,
    pub order: CancelOrder,
    pub fault_cancel: Option<&'a Fault>,
}

/// One followed attempt as [`attempt_checks`] read and judged it: its committed public parts, its raw logs (family,
/// path, bytes), the family and raw log its turn is judged by, and its assertions (items 1-7) with their classes.
pub struct AttemptJudged {
    pub parts: Vec<Part>,
    pub sources: Vec<Source>,
    pub family: Family,
    pub log: PathBuf,
    pub checks: Checks,
}

/// One raw log of an attempt: its family, path and bytes.
pub type Source = (Family, PathBuf, Vec<u8>);
/// A turn's assertions as judged: name, class, result.
pub type Checks = Vec<(&'static str, Class, Result<(), String>)>;

/// Decision 6 items 1-7 of one followed attempt `f` from the store, the raw logs and the compat manifest the product
/// wrote (judge_check's reads, the ones DC-S2C-E2E's end-to-end test makes on a product-written instance): `after` is
/// its after-read (pid gone, H, getRun, timeline items), `activities` the run's ([`run_activities`]).
pub fn attempt_checks(
    project: &Path,
    manifest: &Value,
    snap: &Snapshot,
    activities: &[judge::Activity],
    f: &Followed,
    after: Option<&(bool, i64, Value, Vec<Value>)>,
    scope: &AttemptScope,
) -> R<AttemptJudged> {
    let parts = public_parts(project, &f.attempt)?;
    let sources = raw_sources(project, &f.attempt, scope.agent);
    judge_attempt(
        project,
        manifest,
        snap,
        activities,
        f,
        after,
        scope,
        (parts, sources),
    )
}

/// An attempt's raw logs that exist, with their bytes: `(family, path, bytes)` ([`raw_logs`]).
pub fn raw_sources(project: &Path, attempt: &str, agent: &str) -> Vec<Source> {
    raw_logs(project, attempt, agent)
        .into_iter()
        .filter_map(|(family, path)| std::fs::read(&path).ok().map(|bytes| (family, path, bytes)))
        .collect()
}

/// [`attempt_checks`]' judgement of the parts and raw logs it read (`(parts, sources)`): the same assertions on any
/// such pair, the product's or one forged from it (DC-S2C-E2E: a forgery on the product-written instance is refused).
#[allow(clippy::too_many_arguments)]
pub fn judge_attempt(
    project: &Path,
    manifest: &Value,
    snap: &Snapshot,
    activities: &[judge::Activity],
    f: &Followed,
    after: Option<&(bool, i64, Value, Vec<Value>)>,
    scope: &AttemptScope,
    (parts, sources): (Vec<Part>, Vec<Source>),
) -> R<AttemptJudged> {
    let agent = scope.agent;
    let raw_for = |p: &Part| {
        sources
            .iter()
            .find(|(family, _, _)| native_stream(*family) == p.native_stream)
            .map_or(&[][..], |(_, _, bytes)| bytes.as_slice())
    };
    let (family, log, raw_bytes) = sources
        .iter()
        .find(|(family, _, _)| {
            parts.iter().any(|p| {
                p.speaker.as_deref() == Some("assistant")
                    && p.native_stream == native_stream(*family)
            })
        })
        .or_else(|| sources.first())
        .cloned()
        .unwrap_or((scope.default_family, PathBuf::new(), Vec::new()));
    // DC-S2C-HELD: each native stream is judged under the family the product's manifest selected for it.
    let selected = selected_families(manifest, agent);
    let granted: Vec<&str> = selected.iter().map(String::as_str).collect();
    let mut checks = Vec::new();
    // Judged under F only when F's CancelRun covers this attempt (DC-S2-EVIDENCE (6)).
    let fault = matches!(scope.cancel, Some(Cancel::Fault(_)));
    let no_part_before_f = turn::no_part_before_fault(
        &f.attempt,
        &log,
        &parts,
        scope.fault_cancel.filter(|_| fault),
    );
    let output = agent_output_class(scope.cancel);
    let mut push = |name: &'static str, class: Class, result: Result<(), String>| {
        checks.push((name, class, result));
    };
    // 1. The native session id from the family's identity frame equals the sessions row (ADR-045:183, LOW25-R-100).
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
    // ADR-045 note (iii): require a committed, ordered cancel to distinguish a
    // stopped sibling from an attempt that already ended or whose order is unknown.
    let sibling_cancel = match (
        scope.cancel,
        scope.order.cancel_seq,
        scope.order.terminal_seq,
    ) {
        (Some(Cancel::Other(_)), Some(c), Some(t)) if c > 0 && c < t => u64::try_from(c).ok(),
        _ => None,
    };
    push(
        "native_session",
        if sibling_cancel.is_some() && native_id.is_empty() {
            Class::NeedsAgentOutputAfterF
        } else {
            assertion_class_before_f("native_session", no_part_before_f)
        },
        native_session_holds(family, &log, &raw_bytes, &native_id),
    );
    // 2. Tool pairs with both files, and each part's identity at its frame.
    let files = scope.files;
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
        judge::parts_locate_frames_by(&parts, &granted, raw_for),
    );
    // 3. Markers on the persisted side, and every public part's seq against its raw offset (S2D-F-203, F-204).
    push(
        "marker_origins",
        Class::PreFFact,
        judge::marker_origins_hold_by(&parts, &granted, raw_for, scope.reply, files),
    );
    push(
        "markers",
        output,
        judge::markers_hold_by(&parts, &granted, raw_for, scope.reply, files),
    );
    push(
        "seq_order",
        Class::PreFFact,
        judge::seq_follows_raw_order_by(&parts, &granted, raw_for),
    );
    push(
        "complete_with_native_end",
        Class::ProductAction,
        judge::no_invented_complete(&parts, |p| {
            judge::native_end_by(&parts, &granted, p, raw_for(p))
        }),
    );
    if let Some(result) = scope.result_file.clone() {
        push("result_file", output, result);
    }
    // 4. The counted before-reads (H_before below the attempt's terminal `attempt.moved`), the usage oracle and
    // the 455 rule at each, claude's usage only from its `result`; the prefix before the end.
    let counted: Vec<&(i64, Value, Vec<Value>)> = f
        .before
        .iter()
        .filter(|(h, _, _)| scope.order.terminal_seq.is_none_or(|t| *h < t))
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
                .and_then(|offset| judge::frame_at(family_id(family), &raw_bytes, offset))
                .and_then(|f| serde_json::from_slice::<Value>(&f).ok())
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
        if let Err(e) =
            judge::last_activity_holds(activities, h, &run["projection"]["ui"]["last_activity"])
        {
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
    if let Some((gone, _, _, items)) = after {
        let befores: Vec<Vec<Value>> = f.before.iter().map(|(_, _, items)| items.clone()).collect();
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
            } else if f.pid.zip(f.start).is_none() {
                Err("the attempt's pid or start time was not recorded".to_owned())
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
        compat_holds(manifest, snap, agent),
    );
    // 7. Neutralisation and closure.
    let implementation = snap.implementation(agent);
    let gate_facts =
        observe::GateFacts::read(&observe::gate_record(project, &f.attempt), &implementation);
    let problems = f.observation.problems(
        agent,
        &snap.root,
        &implementation,
        &snap.node(),
        &gate_facts,
    );
    push(
        "closure",
        Class::ProductAction,
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        },
    );
    push(
        "raw_usage",
        Class::PreFFact,
        sources.iter().try_for_each(|(family, _, bytes)| {
            let own: Vec<_> = parts
                .iter()
                .filter(|p| p.native_stream == native_stream(*family))
                .cloned()
                .collect();
            let granted_family = judge::judged_family(family_id(*family), &granted);
            if sibling_cancel.is_some() {
                usage_at_cancel(granted_family, bytes, &own, sibling_cancel)
            } else {
                judge::raw_usage_holds(granted_family, bytes, &own)
            }
        }),
    );
    // A cleanup look that failed proved nothing (audit row 28): without a later look that proved the group gone within
    // the bound, its problems are the attempt's (FAIL); with one, they are recorded (`cleanup_look_problems`).
    if !f.cleanup_problems.is_empty() && !f.cleanup.is_some_and(turn::Cleanup::holds) {
        push(
            "left_after_look",
            Class::ProductAction,
            Err(f.cleanup_problems.join("; ")),
        );
    }
    // P4 (S2D1-R-301): the product ends the fault-cancelled run on its own step after the drain: polled until terminal
    // within the bound, then CANCELLED required.
    if scope.fault_cancel.is_some() {
        push(
            "run_terminal",
            Class::ProductAction,
            run_cancelled_blocking(project, scope.run_id, CLEANUP, "fault-cancelled run")?,
        );
    }
    drop(push);
    Ok(AttemptJudged {
        parts,
        sources,
        family,
        log,
        checks,
    })
}

/// The verdict file (publicstreams-live-verdict.json) from [`fields_json`]'s triple: what adapter_live.py reads.
pub fn verdict_value(
    (status, detail, fields): (verdict::Status, String, Value),
    sessions: Vec<Value>,
    observations: Value,
) -> Value {
    json!({"status": status.as_str(), "detail": detail, "sessions": sessions, "fields": fields,
        "observations": observations})
}

/// One field of the verdict file (DC-S2C-ROWS rev 2 (2)): `cause` from the typed value only (adapter_live.py reads
/// nothing else of a BLOCKED field's conclusion); `reasons` are for humans.
pub fn field_json(v: &verdict::Verdict, login: Option<Value>) -> Value {
    json!({"status": v.status().as_str(), "row": format!("{:?}", v.row()), "reasons": v.reasons(),
        "cause": v.cause().map(cause_json), "login": login})
}

/// `{"origin", "upstream"? (a cascade's), "tag", "agent", "auth_subject"}`.
pub fn cause_json(c: &verdict::Cause) -> Value {
    let mut out = json!({"origin": c.origin.as_str(), "tag": c.tag.as_str(), "agent": c.agent,
        "auth_subject": c.auth_subject});
    if let verdict::Origin::Cascade { upstream } = &c.origin {
        out["upstream"] = json!(upstream);
    }
    out
}

/// The verdict file's status, detail and fields from the judged turns (`(name, agent)` of each): the one serialisation
/// judge_check writes and the parity table feeds to adapter_live.py (DC-S2C-ROWS rev 2 (4)).
pub fn fields_json(
    turns: &[(String, String)],
    verdicts: &[verdict::Verdict],
    logins: &BTreeMap<String, login::Record>,
) -> (verdict::Status, String, Value) {
    let status = verdict::row(&verdicts.iter().map(|v| v.status()).collect::<Vec<_>>());
    let mut detail = Vec::new();
    let mut fields = serde_json::Map::new();
    for ((name, agent), v) in turns.iter().zip(verdicts) {
        detail.push(format!(
            "{name}={}{}",
            v.status().as_str(),
            if v.reasons().is_empty() {
                String::new()
            } else {
                format!(" ({})", v.reasons().join("; "))
            }
        ));
        let login = logins.get(agent).map(|l| {
            json!({"record": format!("login-status/{agent}.json"), "probe": format!("{:?}", l.probe)})
        });
        fields.insert(name.clone(), field_json(v, login));
    }
    (status, detail.join("; "), Value::Object(fields))
}

/// Decision 6 item 5: the turn's public channel was supported. A `public_stream_unsupported` diagnostic (codex's App
/// Server before S2-b' admits its version, an exec turn of an App Server entry whose exec supplemental group is not
/// all PASS: ADR-043 decision 1) is the candidate's gap, a FAIL whose detail names the diagnostic and carries the
/// product's own reason, its first entry's body (hoh_agents::compat::admission `Unverified::text`: the version, the
/// transport, the core verdict and the FAIL, NOT_RUN and missing cases); a channel whose final answer is held until
/// `item/completed` (S2-b') is supported like any other.
pub fn channel_holds(parts: &[Part]) -> Result<(), String> {
    let unsupported: Vec<&Part> = parts
        .iter()
        .filter(|p| {
            p.kind == "public.diagnostic"
                && p.activity.as_deref() == Some("public_stream_unsupported")
        })
        .collect();
    if unsupported.is_empty() {
        return Ok(());
    }
    let seqs: Vec<u64> = unsupported.iter().map(|p| p.seq).collect();
    // Each frame kind's first entry carries the reason (public_stream.rs `record_unmapped`): each text once.
    let mut reasons: Vec<&str> = Vec::new();
    for text in unsupported.iter().map(|p| p.text.as_str()) {
        if !text.is_empty() && !reasons.contains(&text) {
            reasons.push(text);
        }
    }
    Err(format!(
        "public_stream_unsupported: diagnostic(s) at seq {seqs:?}: {}",
        reasons.join(" | ")
    ))
}

/// DC-S2C-HELD: the public-stream families the product's compat manifest selected for `agent`, by transport (its
/// `public_stream/<transport>/<family>/family_selection` case PASS; compat::public::case_name), the families its
/// streams are judged under; none named, each stream is judged under its own (first) family.
pub(super) fn selected_families(manifest: &Value, agent: &str) -> Vec<String> {
    use hoh_agents::compat::public::{FAMILY_SELECTION, PREFIX, SENTINEL};
    manifest["agents"][agent]["suite"]["cases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|case| case["status"] == "PASS")
        .filter_map(|case| {
            let (_, family) = case["case"]
                .as_str()?
                .strip_prefix(PREFIX)?
                .strip_suffix(FAMILY_SELECTION)?
                .strip_suffix('/')?
                .split_once('/')?;
            (family != SENTINEL && !family.contains('/')).then(|| family.to_owned())
        })
        .collect()
}

/// Decision 4 (S2C2-F-COMPAT): the snapshot agent's manifest entry carries the snapshot's identity and the product
/// calls it Verified. The manifest is read as the product's own type (`hoh_agents::compat::CompatManifest`: the
/// `{schema_version, generated_at, agents: {<agent>: AgentEntry}}` that hoh-core `compat_manifest::replaced` writes and
/// contracts/compat-manifest.schema.json locks). The identity: launcher and implementation at the snapshot's paths
/// with its hashes, `cli_version` its version line. Verified is the product's own predicate `compat::verdict` asked of
/// that recorded entry (compat.rs: under this build's suite set `SUITE_SET_SHA256`, `(SuiteStatus::Pass, _) =>
/// Compat::Verified`; FAIL is Failed, a NOT_RUN that ran Undecided, one never run Pending).
pub fn compat_holds(manifest: &Value, snap: &Snapshot, agent: &str) -> Result<(), String> {
    use hoh_agents::compat::{self, Agent, CompatManifest};
    use hoh_core::staffing::Compat;
    let pending = |why: String| Err(format!("compat_pending: {why}"));
    let parsed = match serde_json::from_value::<CompatManifest>(manifest.clone()) {
        Ok(parsed) => parsed,
        Err(e) => return pending(format!("the manifest is no CompatManifest: {e}")),
    };
    let Some(entry) = Agent::named(agent).and_then(|a| parsed.agents.get(&a)) else {
        return pending(format!("the manifest has no entry of {agent}"));
    };
    use std::os::unix::ffi::OsStrExt as _;
    let reg = snap.agent(agent);
    let inside = |path: &str, rel: &str| {
        path.as_bytes()
            == snap
                .root
                .join(reg[rel].as_str().unwrap_or_default())
                .as_os_str()
                .as_bytes()
    };
    let identity = inside(&entry.launcher_path, "launcher_relpath")
        && inside(&entry.implementation_path, "implementation_relpath")
        && reg["launcher_sha256"] == entry.launcher_sha256.as_str()
        && reg["implementation_sha256"] == entry.implementation_sha256.as_str()
        && reg["version_line"] == entry.cli_version.as_str();
    if !identity {
        return pending(format!(
            "the manifest entry of {agent} does not carry the snapshot's identity"
        ));
    }
    match compat::verdict(
        Some(&parsed),
        agent,
        entry,
        compat::SUITE_SET_SHA256.as_str(),
    ) {
        Compat::Verified => Ok(()),
        other => pending(format!(
            "the product's verdict on the entry of {agent} is {other:?}, not Verified"
        )),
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
    let (mut verdict, cleared, stopped) = drive(&out, &path, &snap, &world, async |config| {
        Ok(Host::start(config).await?)
    })
    .await;
    let (finalized, fate) = turn::finalize_check(verdict, stopped, cleared);
    verdict = finalized;
    verdict["observations"]["world"] = json!(world.to_string_lossy());
    if matches!(fate, WorldFate::Remove) {
        let removed = std::fs::remove_dir_all(&world);
        verdict["observations"]["world_removed"] = json!(removed.is_ok());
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

async fn drive(
    out: &Path,
    path: &std::ffi::OsString,
    snap: &Snapshot,
    world: &Path,
    start: impl AsyncFnOnce(HostConfig) -> R<Host>,
) -> (Value, bool, Option<bool>) {
    let mut shutdown = None;
    let result = run(out, path, snap, world, &mut shutdown, start).await;
    driver_result(result, shutdown)
}

/// With no host there is no shutdown. Any error keeps K0, including one after a successful shutdown.
fn driver_result(result: R<(Value, bool)>, shutdown: Option<bool>) -> (Value, bool, Option<bool>) {
    let (verdict, cleared) = result.unwrap_or_else(|error| (
        json!({"status": "FAIL", "detail": format!("the driver stopped: {error}"), "sessions": [], "fields": {}}),
        false,
    ));
    (verdict, cleared, shutdown)
}

/// K0 removal. A failed shutdown keeps the directory even when the turns are gone (S2C-R-102); so does a driver that
/// stopped before its host started, under that name (S2C-R-305: no host was started).
pub enum WorldFate {
    Remove,
    Keep { because: &'static str },
}

pub fn world_fate(shutdown_stopped: Option<bool>, cleared: bool) -> WorldFate {
    if shutdown_stopped.is_none() {
        WorldFate::Keep {
            because: "the driver stopped before its host started",
        }
    } else if shutdown_stopped == Some(false) {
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

/// ADR-045 decision 6 item 3: the developer's committed `t014-05-result.md` (`shown`, its `git log --all -p`) carries
/// both seed-file markers `(a, b)`, in that order (S2C-R-206(a): "含两个标记且顺序一致").
pub fn result_file_holds(shown: &str, (a, b): (&str, &str)) -> Result<(), String> {
    match (shown.find(a), shown.find(b)) {
        (Some(ia), Some(ib)) if ia < ib => Ok(()),
        (Some(_), Some(_)) => Err(format!(
            "t014-05-result.md has its markers out of order: {b} before {a}"
        )),
        _ => Err("t014-05-result.md lacks a marker".to_owned()),
    }
}

/// Upstream name of a turn that never started. qa and reviewer wait on the developer agent (`claude`).
/// A developer turn names no upstream, so it does not cascade onto itself.
pub fn upstream_agent(role: &str) -> &'static str {
    match role {
        "qa" | "reviewer" => "claude",
        _ => "",
    }
}

/// Product facts of one attempt row against F's CancelRun (DC-S2-EVIDENCE (6)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CancelOrder {
    /// The seq of the attempt's terminal `attempt.moved` (to SETTLED, FAILED or CANCELLED), if any.
    pub terminal_seq: Option<i64>,
    /// The seq of the run's `run.cancel_requested` event F's CancelRun committed (the transaction that marks the run's
    /// attempts not yet ended, hoh-core persistence/commands.rs), if any.
    pub cancel_seq: Option<i64>,
}

/// The cancel a turn with no attempt row carries: the run's cancel (F, else the other-reason CancelRun).
pub fn template_cancel(fault: Option<&Fault>, other: Option<&str>) -> Option<Cancel> {
    fault
        .cloned()
        .map(Cancel::Fault)
        .or_else(|| other.map(|why| Cancel::Other(why.to_owned())))
}

/// The cancel one attempt row of the normal run carries in its facts: judge_check's one mapping, for followed and
/// unfollowed rows alike. The second value notes an attempt whose order against the run's CancelRun the facts left
/// open.
///
/// From product facts only, never from the driver's last observed state (S2C-R-501; S2D2-RCA-006: that state may be
/// stale). With F, DC-S2-EVIDENCE (6) "F 的作用域": F covers an attempt exactly when F's CancelRun cancelled it; the
/// attempt whose raw log holds F is F's own and covered. Without F, the driver's other-reason CancelRun (the cancel
/// trigger, a staffing refusal or the deadline) is ordered the same way. An attempt whose terminal `attempt.moved`
/// committed before the CancelRun's `run.cancel_requested` event, and which that command therefore did not mark
/// (`cancel_requested` 0; hoh-core persistence/commands.rs marks the run's attempts not yet ended in the same
/// transaction), had ended: `Cancel::AfterEnd` with the CancelRun as its record, judged by the table like any turn
/// (the PASS precondition, rows (a)-(g)). Otherwise the CancelRun covers it (F, else the turn's own cancel
/// `Cancel::Other`); when the facts cannot establish the order it stays covered (fail closed) and the note says why.
pub fn attempt_cancel(
    fault: Option<&Fault>,
    other: Option<&str>,
    row: &Value,
    order: CancelOrder,
) -> (Option<Cancel>, Option<String>) {
    let (covered, which, record) = match (fault, other) {
        (Some(f), _) if row["attempt_id"] == f.attempt.as_str() => {
            return (Some(Cancel::Fault(f.clone())), None);
        }
        (Some(f), _) => (
            Cancel::Fault(f.clone()),
            "the fault CancelRun",
            format!("after {}", f.cite()),
        ),
        (None, Some(why)) => (
            Cancel::Other(why.to_owned()),
            "the driver's CancelRun",
            format!("({why})"),
        ),
        (None, None) => return (None, None),
    };
    let covered = Some(covered);
    let ended = matches!(
        row["state"].as_str(),
        Some("SETTLED" | "FAILED" | "CANCELLED")
    );
    match (order.terminal_seq, order.cancel_seq) {
        (Some(terminal), Some(cancel)) if terminal < cancel => {
            if row["cancel_requested"].as_i64() == Some(0) {
                (
                    Some(Cancel::AfterEnd(format!(
                        "ended at seq {terminal}, before {which} at seq {cancel} {record}"
                    ))),
                    None,
                )
            } else {
                (
                    covered,
                    Some(format!(
                        "ended at seq {terminal} before {which} at seq {cancel}, but cancel_requested is {}: order \
                         not established, covered",
                        row["cancel_requested"]
                    )),
                )
            }
        }
        (Some(_), Some(_)) => (covered, None),
        (None, Some(_)) if !ended => (covered, None),
        (None, Some(_)) => (
            covered,
            Some(format!(
                "state {} without its terminal attempt.moved: order not established, covered",
                row["state"]
            )),
        ),
        // No event of the driver's CancelRun (refused: the run was already terminal, or the request failed): it cancelled
        // nothing, so an attempt that had ended and that nothing marked is judged after its end (S2D1-R-102).
        (_, None) if fault.is_none() && ended && row["cancel_requested"].as_i64() == Some(0) => (
            Some(Cancel::AfterEnd(format!(
                "ended ({}) and not marked; {which} {record} committed no run.cancel_requested event",
                row["state"]
            ))),
            Some(format!(
                "no run.cancel_requested event of {which}: the attempt had ended and was not marked, judged after its end"
            )),
        ),
        (_, None) => (
            covered,
            Some(format!(
                "no run.cancel_requested event of {which}: order not established, covered"
            )),
        ),
    }
}

/// The class of an attempt's assertions that need the agent's output (markers, tool pairs, the result file): after F
/// when the run's CancelRun covers the attempt ([`attempt_cancel`]: F's, or the driver's other-reason one that stopped
/// it before its end), else a fact before it. The product's order decides, never the driver's last observed state
/// (S2D2-RCA-006).
pub fn agent_output_class(cancel: Option<&Cancel>) -> Class {
    if matches!(cancel, Some(Cancel::Fault(_) | Cancel::Other(_))) {
        Class::NeedsAgentOutputAfterF
    } else {
        Class::PreFFact
    }
}

/// The seq of an attempt's terminal `attempt.moved` (to SETTLED, FAILED or CANCELLED), if any.
pub fn terminal_seq(project: &Path, attempt: &str) -> R<Option<i64>> {
    Ok(rows(
        project,
        &format!(
            "SELECT min(seq) AS s FROM events WHERE kind = 'attempt.moved' AND \
        json_extract(payload_json, '$.attempt_id') = {} AND json_extract(payload_json, '$.to') IN \
        ('SETTLED', 'FAILED', 'CANCELLED')",
            quoted(attempt)
        ),
    )?[0]["s"]
        .as_i64())
}

/// The seq of the run's first `run.cancel_requested` event committed by a CancelRun of the driver tagged one of `tags`
/// (host_io::cancel's command ids `c-<tag>-<n>`, named in the event's payload), if any.
pub fn driver_cancel_seq(project: &Path, run_id: &str, tags: &[&str]) -> R<Option<i64>> {
    let named = tags
        .iter()
        .map(|tag| {
            format!(
                "json_extract(payload_json, '$.command_id') LIKE {}",
                quoted(&format!("c-{tag}-%"))
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    Ok(rows(
        project,
        &format!(
            "SELECT min(seq) AS s FROM events WHERE run_id = {} AND kind = 'run.cancel_requested' AND ({named})",
            quoted(run_id)
        ),
    )?[0]["s"]
        .as_i64())
}

/// The seq of the run's `run.cancel_requested` event committed by the driver's fault CancelRun (tag `t01405-fault`).
pub fn fault_cancel_seq(project: &Path, run_id: &str) -> R<Option<i64>> {
    driver_cancel_seq(project, run_id, &["t01405-fault"])
}

/// The seq of the run's `run.cancel_requested` event committed by the driver's other-reason CancelRun of the normal run
/// ([`follow`]'s tags: the cancel trigger `t01405-done`, a staffing refusal `t01405-staffing`, the deadline
/// `t01405-late`).
pub fn other_cancel_seq(project: &Path, run_id: &str) -> R<Option<i64>> {
    driver_cancel_seq(
        project,
        run_id,
        &["t01405-done", "t01405-staffing", "t01405-late"],
    )
}

/// Whether an attempt's own raw log has content, and the name of the first file that has (the facts
/// [`turn::started`] decides by, read for rows the driver never followed as for followed ones; S2C-R-500).
pub fn own_raw_log(project: &Path, attempt: &str, agent: &str) -> (String, bool) {
    raw_logs(project, attempt, agent)
        .into_iter()
        .find(|(_, path)| std::fs::metadata(path).is_ok_and(|m| m.len() > 0))
        .map_or((String::new(), false), |(_, path)| {
            (
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                true,
            )
        })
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

/// Samples the process groups of `watch`'s followed attempts (`clear(pid)`: the group is gone) every 100 ms until
/// [`cleanup_round`] says the sampling ended.
pub async fn observe_cleanup(
    watch: &mut Watch,
    mut clear: impl FnMut(u32) -> Result<bool, String>,
) {
    while !cleanup_round(watch, Instant::now(), &mut clear) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One sampling round at `now` (S2C-R-401: the IO loop passes the clock and the probe, nothing else). Every attempt
/// with a pid and no proof yet is sampled against ONE CancelRun Instant, `watch.cancel_at`, never a later one
/// (S2C-R-304): gone within 16 s of it is proven with its delay, a group still there after 16 s is not gone, and one
/// still there before then is sampled again. The sampling ends when every group has its proof or the 16 s passed (a
/// group with none then is not gone), and at once without a CancelRun. Whether it ended. A look that failed is "not
/// clear" at that sample (it proves nothing; the next sample looks again) and its problem is kept in `cleanup_problems`
/// (once): the judge fails it unless a later look proved the group gone within the bound (audit row 28).
pub fn cleanup_round(
    watch: &mut Watch,
    now: Instant,
    mut clear: impl FnMut(u32) -> Result<bool, String>,
) -> bool {
    let Some(at) = watch.cancel_at else {
        return true;
    };
    let elapsed = now.saturating_duration_since(at);
    let open = |f: &Followed| f.pid.is_some() && f.cleanup.is_none();
    for f in watch.followed.values_mut().filter(|f| open(f)) {
        let clear = clear(f.pid.unwrap_or_default()).unwrap_or_else(|problem| {
            if !f.cleanup_problems.contains(&problem) {
                f.cleanup_problems.push(problem);
            }
            false
        });
        f.cleanup = turn::cleanup_sample(elapsed, clear);
    }
    let ended = elapsed > GONE || !watch.followed.values().any(open);
    if ended {
        for f in watch.followed.values_mut().filter(|f| open(f)) {
            f.cleanup = Some(turn::Cleanup { gone_after: None });
        }
    }
    ended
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
    attempt: &str,
    log: &Path,
    parts: &[Part],
    fault: Option<&Fault>,
) -> bool {
    turn::no_part_before_fault(attempt, log, parts, fault)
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

pub(super) fn native_stream(family: Family) -> &'static str {
    match family {
        Family::Claude => "claude",
        Family::CodexAppServer => "codex-app-server",
        Family::CodexExec => "codex-exec",
        Family::Pi => "pi",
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

/// Poll an in-memory `FrameReader` future to completion synchronously without blocking a tokio runtime
/// (same pattern as `judge/native.rs::ready`).
fn poll_ready<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// Read complete raw JSON frames of `family` through the product's `FrameReader` (DC-S2C-FRAMES: no hand-rolled line
/// splitter), configured identically to the live host for that transport.
fn raw_frame_lines(family: Family, raw: &[u8]) -> Vec<Vec<u8>> {
    use hoh_agents::codex::app_server;
    use hoh_agents::frame::{FRAME_LIMIT, Frame, FrameReader, READ_CHUNK};
    let reader = FrameReader::new(raw, FRAME_LIMIT, READ_CHUNK);
    let mut reader = match family {
        Family::Claude => reader.skipping(hoh_agents::claude::SKIP),
        Family::Pi => reader.skipping(hoh_agents::pi::SKIP),
        Family::CodexAppServer => reader
            .reducing(app_server::REDUCE)
            .skipping(app_server::SKIP),
        Family::CodexExec => reader.reducing(hoh_agents::codex::EXEC_REDUCE),
    };
    let mut out = Vec::new();
    while let Ok(Some(frame)) = poll_ready(reader.next()) {
        match frame {
            Frame::Line(line) | Frame::Reduced { line, .. } => out.push(line),
            Frame::Partial(_) | Frame::Skipped(_) | Frame::TooLarge(_) => {}
        }
    }
    out
}

/// Strict JSON key uniqueness check for identity frames: every object at any depth has pairwise distinct decoded keys.
fn json_unique_keys(line: &[u8]) -> bool {
    use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
    struct Strict;
    impl<'de> DeserializeSeed<'de> for Strict {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Strict {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON whose objects have distinct keys")
        }
        fn visit_bool<E>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_str<E>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while seq.next_element_seed(Strict)?.is_some() {}
            Ok(())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            let mut keys = std::collections::BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !keys.insert(key) {
                    return Err(A::Error::custom("duplicate key"));
                }
                map.next_value_seed(Strict)?;
            }
            Ok(())
        }
    }
    let mut de = serde_json::Deserializer::from_slice(line);
    Strict.deserialize(&mut de).and_then(|()| de.end()).is_ok()
}

/// Extract the decoded native session id when `frame` is `family`'s ADR-045:183 identity frame:
/// - Claude: `type == "system"` and `subtype == "init"` -> `session_id`
/// - Codex App Server: JSON-RPC success response (`id`, no `method`, no `error`, `result.thread` object) -> `result.thread.id`
/// - Codex Exec: `type == "thread.started"` -> `thread_id`
/// - Pi: `type == "response"`, `success == true`, `command` in `{"get_state", "new_session"}` -> `data.sessionId`
///
/// Returns `None` for non-identity frames, `Some(None)` for an identity frame with missing/non-string/empty id, and
/// `Some(Some(id))` for a non-empty decoded id.
fn identity_frame_session_id<'a>(family: Family, frame: &'a Value) -> Option<Option<&'a str>> {
    if !frame.is_object() {
        return None;
    }
    let non_empty = |v: Option<&'a str>| v.filter(|s| !s.is_empty());
    match family {
        Family::Claude => {
            if frame.get("type").and_then(Value::as_str) == Some("system")
                && frame.get("subtype").and_then(Value::as_str) == Some("init")
            {
                Some(non_empty(frame.get("session_id").and_then(Value::as_str)))
            } else {
                None
            }
        }
        Family::CodexAppServer => {
            let is_thread_response = frame.get("id").is_some_and(|id| !id.is_null())
                && frame.get("method").is_none()
                && frame.get("error").is_none_or(Value::is_null)
                && frame
                    .get("result")
                    .and_then(Value::as_object)
                    .and_then(|r| r.get("thread"))
                    .is_some_and(Value::is_object);
            if is_thread_response {
                Some(non_empty(
                    frame["result"]["thread"].get("id").and_then(Value::as_str),
                ))
            } else {
                None
            }
        }
        Family::CodexExec => {
            if frame.get("type").and_then(Value::as_str) == Some("thread.started") {
                Some(non_empty(frame.get("thread_id").and_then(Value::as_str)))
            } else {
                None
            }
        }
        Family::Pi => {
            let is_session_response = frame.get("type").and_then(Value::as_str) == Some("response")
                && frame.get("success") == Some(&Value::Bool(true))
                && matches!(
                    frame.get("command").and_then(Value::as_str),
                    Some("get_state" | "new_session")
                );
            if is_session_response {
                Some(non_empty(
                    frame
                        .get("data")
                        .and_then(Value::as_object)
                        .and_then(|d| d.get("sessionId"))
                        .and_then(Value::as_str),
                ))
            } else {
                None
            }
        }
    }
}

/// ADR-045:183 (LOW25-R-100): parse `family`'s identity frame(s) from the recorded raw frames, JSON-decode the id
/// field, and require it to be non-empty, unambiguous across identity frames, and whole-value equal to `native_id`.
fn native_session_holds(
    family: Family,
    log: &Path,
    raw_bytes: &[u8],
    native_id: &str,
) -> Result<(), String> {
    let fam = family_id(family);
    let expected = match family {
        Family::Claude => "system/init frame with session_id",
        Family::CodexAppServer => "thread/start or thread/resume response with result.thread.id",
        Family::CodexExec => "thread.started frame with thread_id",
        Family::Pi => "get_state or new_session response with data.sessionId",
    };
    if native_id.is_empty() {
        return Err(format!(
            "{fam} ({}): product sessions.native_id is empty (expected {expected})",
            log.display()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for line in raw_frame_lines(family, raw_bytes) {
        let Ok(frame) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(extracted) = identity_frame_session_id(family, &frame) else {
            continue;
        };
        if !json_unique_keys(&line) {
            return Err(format!(
                "{fam} ({}): duplicate JSON key in {expected}",
                log.display()
            ));
        }
        let Some(id) = extracted else {
            return Err(format!(
                "{fam} ({}): {expected} has missing or empty id",
                log.display()
            ));
        };
        seen.insert(id.to_owned());
    }
    if seen.len() > 1 {
        return Err(format!(
            "{fam} ({}): conflicting {expected} ids: {seen:?}",
            log.display()
        ));
    }
    let Some(frame_id) = seen.into_iter().next() else {
        return Err(format!(
            "{fam} ({}): no {expected} found (product native_id {native_id:?})",
            log.display()
        ));
    };
    if frame_id != native_id {
        return Err(format!(
            "{fam} ({}): {expected} id {frame_id:?} does not equal product native_id {native_id:?}",
            log.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pk4b_only_a_known_process_can_be_proven_gone() {
        let pid = std::process::id();
        let start = observe::stat_read(pid).unwrap().unwrap().start;
        let mut f = Followed {
            pid: Some(pid),
            start: Some(start),
            ..Default::default()
        };
        assert!(!pid_gone(&f).unwrap());
        f.start = Some(start + 1);
        assert!(pid_gone(&f).unwrap());
        f.start = None;
        assert!(!pid_gone(&f).unwrap(), "no start time is not proof of exit");
        f.pid = Some(u32::MAX);
        assert!(pid_gone(&f).unwrap(), "the kernel reports the pid absent");
        f.pid = None;
        assert!(!pid_gone(&f).unwrap());
    }

    #[tokio::test]
    async fn pk4b_start_failure_reaches_the_driver_without_a_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let snap = Snapshot {
            root: dir.path().join("standin"),
            registration: Value::Null,
        };
        let (v, cleared, stopped) = drive(
            &dir.path().join("out"),
            &std::ffi::OsString::new(),
            &snap,
            dir.path(),
            async |_| Err("start refused".into()),
        )
        .await;
        assert_eq!(v["detail"], "the driver stopped: start refused");
        assert_eq!((cleared, stopped), (false, None));
    }

    #[test]
    fn pk4b_log_failure_after_shutdown_keeps_the_shutdown_result() {
        for shutdown in [None, Some(false), Some(true)] {
            let (v, cleared, stopped) =
                driver_result(Err("evidence write failed".into()), shutdown);
            assert_eq!(v["status"], "FAIL");
            assert!(!cleared);
            assert!(matches!(
                world_fate(stopped, cleared),
                WorldFate::Keep { .. }
            ));
            assert_eq!(stopped, shutdown);
        }
    }

    /// S2C-R-501, DC-S2-EVIDENCE (6) "F 的作用域" from product facts only: F covers an attempt of its run exactly when
    /// F's CancelRun cancelled it. F's own attempt is covered; one that ended before the CancelRun committed and was not
    /// marked by it is a record after its end; one the facts cannot order stays covered, with a note. Without F, the
    /// other-reason CancelRun keeps its old mapping.
    #[test]
    fn fix4_fault_scope_is_the_attempts_cancel_by_product_facts_r501() {
        let f = Fault {
            family: Family::CodexAppServer,
            rule: faults::Rule {
                id: "codex.app.usageLimitExceeded",
                tag: faults::Tag::Quota,
            },
            attempt: "A-rv-1".into(),
            at: "app-server.stdout.jsonl:9@900".into(),
        };
        let order = |t: Option<i64>, s: Option<i64>| CancelOrder {
            terminal_seq: t,
            cancel_seq: s,
        };
        let row = |id: &str, state: &str, marked: i64| json!({"attempt_id": id, "pid": 7, "state": state, "cancel_requested": marked});
        let map = |r: &Value, o: CancelOrder| attempt_cancel(Some(&f), None, r, o);
        let fault = Some(Cancel::Fault(f.clone()));
        // F's own attempt, whenever it ended.
        for o in [
            order(Some(10), Some(50)),
            order(Some(60), Some(50)),
            order(None, None),
        ] {
            assert_eq!(map(&row("A-rv-1", "FAILED", 0), o), (fault.clone(), None));
        }
        // Ended before the CancelRun committed and not marked by it: judged normally, F kept as the record.
        for state in ["SETTLED", "FAILED", "CANCELLED"] {
            let (cancel, note) = map(&row("A-dev-1", state, 0), order(Some(10), Some(50)));
            assert_eq!(note, None);
            match cancel {
                Some(Cancel::AfterEnd(record)) => assert!(
                    record.contains("seq 10")
                        && record.contains("seq 50")
                        && record.contains("codex.app.usageLimitExceeded"),
                    "{record}"
                ),
                other => panic!("{state}: {other:?}"),
            }
        }
        // Cancelled by it: marked, ended after it, or not ended at all.
        assert_eq!(
            map(&row("A-qa-1", "CANCELLED", 1), order(Some(60), Some(50))),
            (fault.clone(), None)
        );
        assert_eq!(
            map(&row("A-qa-1", "RUNNING", 1), order(None, Some(50))),
            (fault.clone(), None)
        );
        // Order not established from the facts: covered (fail closed), and the note says why.
        for (r, o, why) in [
            (
                row("A-qa-1", "SETTLED", 1),
                order(Some(10), Some(50)),
                "cancel_requested",
            ),
            (
                row("A-qa-1", "SETTLED", 0),
                order(None, Some(50)),
                "attempt.moved",
            ),
            (
                row("A-qa-1", "SETTLED", 0),
                order(Some(10), None),
                "run.cancel_requested",
            ),
        ] {
            let (cancel, note) = map(&r, o);
            assert_eq!(cancel, fault.clone(), "{r}");
            assert!(
                note.as_deref().is_some_and(|n| n.contains(why)),
                "{r}: {note:?}"
            );
        }
        // Without F the other-reason CancelRun is ordered by the same product facts (S2D2-RCA-006, its own test).
        let other =
            |r: &Value, o: CancelOrder| attempt_cancel(None, Some("the three turns SETTLED"), r, o);
        assert!(matches!(
            other(&row("A-dev-1", "SETTLED", 0), order(Some(10), Some(50))),
            (Some(Cancel::AfterEnd(_)), None)
        ));
        assert_eq!(
            other(&row("A-dev-1", "CANCELLED", 1), order(Some(60), Some(50))),
            (Some(Cancel::Other("the three turns SETTLED".into())), None)
        );
        assert_eq!(template_cancel(Some(&f), Some("x")), fault);
    }

    /// S2D2-RCA-006: without F, the other-reason CancelRun's scope comes from the product's own events as F's does, never
    /// from the driver's last observed state (stale: run 2's Pi QA attempt reached its terminal at seq 596, the round
    /// closed at 829 and the driver's CancelRun committed at 838, while the driver had last seen it RUNNING; the observed
    /// state is no input of the mapping any more).
    #[test]
    fn s2d1_006_without_a_fault_the_cancel_scope_is_the_products_order_not_the_observed_state() {
        let why = "the first verification round closed";
        let row = |state: &str, marked: i64| json!({"attempt_id": "A-qa-1", "pid": 7, "state": state, "cancel_requested": marked});
        let order = |t: Option<i64>, c: Option<i64>| CancelOrder {
            terminal_seq: t,
            cancel_seq: c,
        };
        // The RCA's case: ended at 596, the driver's CancelRun at 838.
        let (cancel, note) = attempt_cancel(
            None,
            Some(why),
            &row("SETTLED", 0),
            order(Some(596), Some(838)),
        );
        assert_eq!(note, None);
        match cancel {
            Some(Cancel::AfterEnd(record)) => assert!(
                record.contains("seq 596") && record.contains("seq 838") && record.contains(why),
                "{record}"
            ),
            other => panic!("the RCA's case: {other:?}"),
        }
        // Cancelled by it: ended after it, or not ended at all.
        assert_eq!(
            attempt_cancel(
                None,
                Some(why),
                &row("CANCELLED", 1),
                order(Some(900), Some(838))
            ),
            (Some(Cancel::Other(why.into())), None)
        );
        assert_eq!(
            attempt_cancel(None, Some(why), &row("RUNNING", 1), order(None, Some(838))),
            (Some(Cancel::Other(why.into())), None)
        );
        // Order not established from the facts: the turn's cancel (fail closed), and the note says why.
        for (r, o, needle) in [
            (
                row("SETTLED", 1),
                order(Some(596), Some(838)),
                "cancel_requested",
            ),
            (row("SETTLED", 0), order(None, Some(838)), "attempt.moved"),
            (
                row("SETTLED", 1),
                order(Some(596), None),
                "run.cancel_requested",
            ),
        ] {
            let (cancel, note) = attempt_cancel(None, Some(why), &r, o);
            assert_eq!(cancel, Some(Cancel::Other(why.into())), "{r}");
            assert!(
                note.as_deref().is_some_and(|n| n.contains(needle)),
                "{r}: {note:?}"
            );
        }
        // No cancel at all: none.
        assert_eq!(
            attempt_cancel(None, None, &row("SETTLED", 0), order(Some(596), None)),
            (None, None)
        );
    }

    /// S2D1-R-102: a driver CancelRun that left no run.cancel_requested event (refused: the run was already terminal, or
    /// the request failed) cancelled nothing: an attempt that had ended and that nothing marked is judged after its end,
    /// with the note; an unended or a marked one stays the turn's cancel (fail closed), with the note.
    #[test]
    fn s2d1_fix1_102_without_a_cancel_event_an_ended_unmarked_attempt_is_after_end_with_the_note() {
        let why = "the run is COMPLETED";
        let row = |state: &str, marked: i64| json!({"attempt_id": "A-qa-1", "pid": 7, "state": state, "cancel_requested": marked});
        let order = |t: Option<i64>| CancelOrder {
            terminal_seq: t,
            cancel_seq: None,
        };
        for state in ["SETTLED", "FAILED", "CANCELLED"] {
            for t in [Some(596), None] {
                let (cancel, note) = attempt_cancel(None, Some(why), &row(state, 0), order(t));
                assert!(
                    matches!(&cancel, Some(Cancel::AfterEnd(record)) if record.contains(why)),
                    "{state} {t:?}: {cancel:?}"
                );
                assert!(
                    note.as_deref()
                        .is_some_and(|n| n.contains("run.cancel_requested")),
                    "{state} {t:?}: {note:?}"
                );
            }
        }
        for (r, t) in [
            (row("RUNNING", 0), None),
            (row("PREPARED", 0), None),
            (row("SETTLED", 1), Some(596)),
            (row("FAILED", 1), None),
        ] {
            let (cancel, note) = attempt_cancel(None, Some(why), &r, order(t));
            assert_eq!(cancel, Some(Cancel::Other(why.into())), "{r}");
            assert!(
                note.as_deref()
                    .is_some_and(|n| n.contains("run.cancel_requested")),
                "{r}: {note:?}"
            );
        }
    }

    /// S2D1-R-100: `drained` waits for the attempts only, and the product ends a cancel on its next step after them, so
    /// the run may still be CANCEL_REQUESTED then; the cancel turn reads the run's state every POLL until it is terminal
    /// or the bound has passed, then requires CANCELLED: another terminal state fails at once, a state still not
    /// terminal at the bound fails naming it.
    #[tokio::test]
    async fn s2d1_fix1_100_the_cancel_turn_waits_for_the_runs_terminal_state_within_the_bound() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_path_buf();
        std::fs::create_dir_all(project.join(".hoh")).unwrap();
        host_io::exec(
            &project,
            "CREATE TABLE runs (run_id TEXT PRIMARY KEY, state TEXT NOT NULL); INSERT INTO runs VALUES \
             ('R-late', 'CANCEL_REQUESTED'), ('R-failed', 'FAILED'), ('R-stuck', 'CANCEL_REQUESTED');",
        )
        .unwrap();
        // The product's next step, 1.5 s after the drain: CANCEL_REQUESTED -> CANCELLED.
        let late = {
            let project = project.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                host_io::exec(
                    &project,
                    "UPDATE runs SET state = 'CANCELLED' WHERE run_id = 'R-late';",
                )
                .map_err(|e| e.to_string())
            })
        };
        let began = Instant::now();
        let held = run_cancelled(&project, "R-late", Duration::from_secs(60), "cancel run")
            .await
            .unwrap();
        let waited = began.elapsed();
        late.join().unwrap().unwrap();
        assert_eq!(held, Ok(()), "after {waited:?}");
        // Another terminal state: at once.
        let began = Instant::now();
        let failed = run_cancelled(&project, "R-failed", Duration::from_secs(60), "cancel run")
            .await
            .unwrap();
        let at_once = began.elapsed();
        assert!(
            failed
                .as_ref()
                .is_err_and(|e| e.contains("cancel run") && e.contains("\"FAILED\"")),
            "{failed:?}"
        );
        assert!(at_once < Duration::from_secs(10), "{at_once:?}");
        // Not terminal at the bound: the state named, after the bound.
        let began = Instant::now();
        let stuck = run_cancelled(&project, "R-stuck", Duration::from_secs(1), "cancel run")
            .await
            .unwrap();
        let bounded = began.elapsed();
        assert!(
            stuck
                .as_ref()
                .is_err_and(|e| e.contains("\"CANCEL_REQUESTED\"")),
            "{stuck:?}"
        );
        assert!(bounded >= Duration::from_secs(1), "{bounded:?}");
    }

    /// S2D2-RCA-006: the class of the assertions that need the agent's output follows the attempt's cancel scope (the
    /// product's order), not the driver's last observed state: an attempt that ended before the driver's CancelRun is
    /// judged on its facts before it (pre-F), one the CancelRun stopped needs output after it.
    #[test]
    fn s2d1_006_the_output_class_follows_the_cancel_scope_not_the_observed_state() {
        let after_end =
            Cancel::AfterEnd("ended at seq 596, before the driver's CancelRun at seq 838".into());
        let other = Cancel::Other("the first verification round closed".into());
        assert_eq!(agent_output_class(Some(&after_end)), Class::PreFFact);
        assert_eq!(
            agent_output_class(Some(&other)),
            Class::NeedsAgentOutputAfterF
        );
        assert_eq!(agent_output_class(None), Class::PreFFact);
    }

    #[tokio::test]
    async fn fix2_cleanup_deadline_is_anchored_at_cancel_r304() {
        let mut watch = Watch {
            cancel_at: Some(Instant::now() - GONE - Duration::from_secs(1)),
            ..Watch::default()
        };
        watch.followed.insert(
            "A1".into(),
            Followed {
                pid: Some(1),
                ..Followed::default()
            },
        );
        observe_cleanup(&mut watch, |_| Ok(true)).await;
        assert_eq!(
            watch.followed["A1"].cleanup.map(|c| c.gone_after),
            Some(None),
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
            &json!({"received_offset":100,"native_stream":"codex-app-server"}),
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
            std::slice::from_ref(&part),
            Some(&fault)
        ));
        let mut other = part.clone();
        other.native_stream = "codex-exec".into();
        other.received_offset = Some(1);
        assert!(
            !no_part_before_fault(
                "A1",
                Path::new("app-server.stdout.jsonl"),
                &[part, other],
                Some(&fault)
            ),
            "a second transport has no offset ordering relative to F"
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

    /// DC-S2C-HELD: the families the judge reads an attempt's streams under are the ones the product's own manifest
    /// selected (a real `CompatManifest`, serialised as the host writes `.hoh/compat-manifest.json`): codex 0.174.0's
    /// App Server under `codex-app-server-v2`; a failed or not-run selection, the sentinel or another agent's names none.
    #[test]
    fn s2c2_driver_reads_the_selected_families_from_the_products_manifest() {
        use hoh_agents::compat::{
            self, Agent, AgentEntry, Suite, SuiteCase, SuiteStatus, Transport,
        };
        let case = |name: String, status| SuiteCase { case: name, status };
        let entry = |cases: Vec<SuiteCase>| AgentEntry {
            cli_version: "codex-cli 0.174.0".into(),
            launcher_path: "/s/bin/codex".into(),
            launcher_sha256: "1".repeat(64),
            implementation_path: "/s/codex/bin/codex".into(),
            implementation_sha256: "2".repeat(64),
            transport: Transport::AppServer,
            help_sha256: "3".repeat(64),
            schema_sha256: Some("4".repeat(64)),
            capabilities: BTreeMap::new(),
            suite: Suite {
                status: SuiteStatus::Pass,
                fixture_set_sha256: compat::SUITE_SET_SHA256.clone(),
                run_at: Some(Some("2026-12-07T00:00:00Z".into())),
                cases: Some(cases),
            },
        };
        let selection = |transport, family: &str| {
            compat::public::case_name(transport, family, compat::public::FAMILY_SELECTION)
        };
        let manifest = |cases: Vec<SuiteCase>| written(Agent::Codex, &entry(cases));
        let held = manifest(vec![
            case("probe".into(), SuiteStatus::Pass),
            case(
                selection(Transport::AppServer, "codex-app-server-v2"),
                SuiteStatus::Pass,
            ),
            case(
                compat::public::case_name(Transport::AppServer, "codex-app-server-v2", "hold_show"),
                SuiteStatus::Pass,
            ),
            case(
                selection(Transport::Exec, "codex-exec-v1"),
                SuiteStatus::Fail,
            ),
        ]);
        assert_eq!(
            selected_families(&held, "codex"),
            ["codex-app-server-v2"],
            "{held}"
        );
        assert!(selected_families(&held, "claude").is_empty());
        for status in [SuiteStatus::Fail, SuiteStatus::NotRun] {
            let unselected = manifest(vec![case(
                selection(Transport::AppServer, "codex-app-server-v2"),
                status,
            )]);
            assert!(
                selected_families(&unselected, "codex").is_empty(),
                "{status:?}"
            );
        }
        let sentinel = manifest(vec![case(
            selection(Transport::AppServer, compat::public::SENTINEL),
            SuiteStatus::Pass,
        )]);
        assert!(selected_families(&sentinel, "codex").is_empty());
        assert!(selected_families(&Value::Null, "codex").is_empty());
    }

    /// The manifest the product writes for `agent`'s `entry`, as `.hoh/compat-manifest.json` holds it: hoh-core
    /// `compat_manifest::replaced` (the host's register and suite publication, hoh-app compat.rs:58-64) over the entry
    /// serialised by its own type, written by `serde_json::to_vec_pretty` and read back as the driver reads the file.
    fn written(agent: hoh_agents::compat::Agent, entry: &hoh_agents::compat::AgentEntry) -> Value {
        let manifest = hoh_core::compat_manifest::replaced(
            None,
            agent.as_str(),
            &serde_json::to_value(entry).expect("entry"),
            "2026-12-08T00:00:00Z",
        )
        .expect("the product writes a schema-valid manifest");
        serde_json::from_slice(&serde_json::to_vec_pretty(&manifest).expect("bytes")).expect("json")
    }

    /// S2C2-F-COMPAT: decision 4 reads the manifest the PRODUCT writes (`agents.<agent>`, not a hand-made `entries`
    /// list): an entry at the snapshot's paths with its hashes and version line whose suite the product calls Verified
    /// holds; a moved implementation, another hash or version, a suite the product calls Failed, Undecided or Pending
    /// (FAIL, NOT_RUN that ran, NOT_RUN never run) or recorded under another suite set, no entry for the agent, the
    /// old hand-made shape and no manifest are `compat_pending`.
    #[test]
    fn s2c2_fix1_driver_compat_reads_the_manifest_the_product_writes() {
        use hoh_agents::compat::{self, Agent, AgentEntry, Suite, SuiteStatus, Transport};
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: json!({"agents": {"pi": {"launcher_relpath": "bin/pi",
                "implementation_relpath": "pi/cli.js", "launcher_sha256": "a".repeat(64),
                "implementation_sha256": "b".repeat(64), "version_line": "1.8.0"}}}),
        };
        let entry = AgentEntry {
            cli_version: "1.8.0".into(),
            launcher_path: "/s/snap-1/bin/pi".into(),
            launcher_sha256: "a".repeat(64),
            implementation_path: "/s/snap-1/pi/cli.js".into(),
            implementation_sha256: "b".repeat(64),
            transport: Transport::Rpc,
            help_sha256: "c".repeat(64),
            schema_sha256: None,
            capabilities: BTreeMap::new(),
            suite: Suite {
                status: SuiteStatus::Pass,
                fixture_set_sha256: compat::SUITE_SET_SHA256.clone(),
                run_at: Some(Some("2026-12-08T00:00:00Z".into())),
                cases: Some(Vec::new()),
            },
        };
        let holds = |e: &AgentEntry| compat_holds(&written(Agent::Pi, e), &snap, "pi");
        assert_eq!(holds(&entry), Ok(()), "{}", written(Agent::Pi, &entry));
        let pending = |label: &str, e: AgentEntry| {
            let got = holds(&e);
            assert!(
                got.as_ref()
                    .is_err_and(|why| why.starts_with("compat_pending")),
                "{label}: {got:?}"
            );
        };
        let with = |change: &dyn Fn(&mut AgentEntry)| {
            let mut e = entry.clone();
            change(&mut e);
            e
        };
        pending(
            "moved",
            with(&|e| e.implementation_path = "/u/.pi/agent/install/cli.js".into()),
        );
        pending(
            "launcher hash",
            with(&|e| e.launcher_sha256 = "d".repeat(64)),
        );
        pending("version", with(&|e| e.cli_version = "1.8.1".into()));
        pending("suite FAIL", with(&|e| e.suite.status = SuiteStatus::Fail));
        pending(
            "suite NOT_RUN that ran",
            with(&|e| e.suite.status = SuiteStatus::NotRun),
        );
        pending(
            "suite NOT_RUN never run",
            with(&|e| {
                e.suite.status = SuiteStatus::NotRun;
                e.suite.run_at = None;
            }),
        );
        pending(
            "another suite set",
            with(&|e| e.suite.fixture_set_sha256 = "e".repeat(64)),
        );
        assert!(
            compat_holds(&written(Agent::Codex, &entry), &snap, "pi")
                .is_err_and(|why| why.starts_with("compat_pending")),
            "no entry for pi"
        );
        let hand = json!({"entries": [{"agent": "pi", "launcher_path": "/s/snap-1/bin/pi",
            "implementation_path": "/s/snap-1/pi/cli.js", "launcher_sha256": "a".repeat(64),
            "implementation_sha256": "b".repeat(64), "cli_version": "1.8.0"}]});
        assert!(
            compat_holds(&hand, &snap, "pi").is_err(),
            "the hand-made shape"
        );
        assert!(compat_holds(&Value::Null, &snap, "pi").is_err());
    }

    #[test]
    fn driver_world_fate_keeps_k0_when_shutdown_fails_ra_m1() {
        match world_fate(Some(false), true) {
            WorldFate::Keep { because } => {
                assert_eq!(because, "host.shutdown returned false");
            }
            WorldFate::Remove => panic!("a failed shutdown must keep the K0 directory"),
        }
        match world_fate(Some(true), false) {
            WorldFate::Keep { because } => {
                assert_eq!(because, "the turns' processes were not proven gone");
            }
            WorldFate::Remove => panic!("uncleared processes must keep the K0 directory"),
        }
        assert!(matches!(world_fate(Some(true), true), WorldFate::Remove));
    }

    /// S2C-R-305: a driver that stopped before its host started keeps K0 under its own name, never "host.shutdown
    /// returned false" (no host was started); one that stopped after its host's shutdown keeps that reading.
    #[test]
    fn low11_r305_a_driver_stopped_before_its_host_started_keeps_k0_under_its_own_name() {
        let (value, cleared, stopped) = driver_result(Err("no fixture".into()), None);
        assert_eq!((cleared, stopped), (false, None));
        let (value, fate) = turn::finalize_check(value, stopped, cleared);
        match fate {
            WorldFate::Keep { because } => {
                assert_eq!(because, "the driver stopped before its host started");
            }
            WorldFate::Remove => panic!("a driver stopped before its host started must keep K0"),
        }
        assert_eq!(value["status"], "FAIL");
        assert_eq!(
            value["detail"],
            "the driver stopped: no fixture; the driver stopped before its host started"
        );
        assert_eq!(
            value["observations"]["world_kept_because"],
            "the driver stopped before its host started"
        );
        let (_, cleared, stopped) = driver_result(Err("no kept logs".into()), Some(false));
        assert_eq!((cleared, stopped), (false, Some(false)));
        assert!(matches!(
            world_fate(stopped, cleared),
            WorldFate::Keep {
                because: "host.shutdown returned false"
            }
        ));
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

    /// S2C-R-504: a task's attempts in the order the product made them (`<task>/attempt-<n>`, hoh-core ids.rs
    /// `child_id`: no zero padding), attempt-10 after attempt-9, never the ids' string order.
    #[test]
    fn low11_r504_attempts_are_ordered_by_their_number_not_their_ids_string_order() {
        let row = |task: &str, n: u32| json!({"task_id": task, "attempt_id": format!("{task}/attempt-{n}")});
        let mut rows = vec![
            row("T-B", 2),
            row("T-A", 10),
            row("T-A", 2),
            row("T-A", 1),
            row("T-B", 11),
            row("T-A", 9),
        ];
        in_attempt_order(&mut rows);
        let ids: Vec<&str> = rows
            .iter()
            .map(|r| r["attempt_id"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            ids,
            [
                "T-A/attempt-1",
                "T-A/attempt-2",
                "T-A/attempt-9",
                "T-A/attempt-10",
                "T-B/attempt-2",
                "T-B/attempt-11"
            ]
        );
    }

    /// S2C-R-206(a), ADR-045 decision 6 item 3: the developer's result file carries both seed-file markers in their
    /// order (the task asks for the two lines in this order); one missing, or the two reversed, fails.
    #[test]
    fn low11_r206_the_result_file_needs_both_markers_in_their_order() {
        let (a, b) = ("HOH-T01405-developer-a-01", "HOH-T01405-developer-b-02");
        assert_eq!(result_file_holds(&format!("+{a}\n+{b}\n"), (a, b)), Ok(()));
        assert!(result_file_holds(&format!("+{a}\n"), (a, b)).is_err());
        assert!(result_file_holds(&format!("+{b}\n"), (a, b)).is_err());
        assert!(
            result_file_holds(&format!("+{b}\n+{a}\n"), (a, b)).is_err(),
            "the markers reversed were accepted"
        );
    }

    /// S2C3-R-104: public_text checks every body against the payload's digest: the inline text too, an empty one
    /// included; a digest with no body is the empty body's.
    #[test]
    fn low11_s2c3_r104_public_text_checks_every_body_against_its_digest() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let digest = |t: &str| hoh_core::specindex::digest(t.as_bytes());
        let text = |payload: &Value| public_text(project, payload).map_err(|e| e.to_string());
        // Inline bodies.
        assert_eq!(
            text(&json!({"text": "hi", "sha256": digest("hi")})),
            Ok("hi".into())
        );
        assert_eq!(
            text(&json!({"text": "", "sha256": digest("")})),
            Ok(String::new())
        );
        for forged in [
            json!({"text": "hi", "sha256": digest("ho")}),
            json!({"text": "", "sha256": digest("hi")}),
            json!({"text": "hi"}),
        ] {
            assert!(text(&forged).is_err(), "accepted: {forged}");
        }
        // No body (a gap, a tool's start): neither text nor refs; a digest without a body is the empty body's.
        assert_eq!(text(&json!({"reason": "gap"})), Ok(String::new()));
        assert_eq!(text(&json!({"sha256": digest("")})), Ok(String::new()));
        assert!(text(&json!({"sha256": digest("hi")})).is_err());
    }

    /// S2C3-R-104: public_text reads a segment's object as a regular file only: a FIFO at the object's path is refused
    /// at once, never read (an open for reading would wait for a writer).
    #[test]
    fn low11_s2c3_r104_public_text_refuses_a_fifo_segment_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let body = "segment";
        let sha = hoh_core::specindex::digest(body.as_bytes());
        let object = hoh_core::objects::object_path(project, &sha).unwrap();
        std::fs::create_dir_all(object.parent().unwrap()).unwrap();
        assert!(
            Command::new("mkfifo")
                .arg(&object)
                .status()
                .unwrap()
                .success()
        );
        let payload = json!({"sha256": sha, "refs": [{"path": hoh_core::objects::relative_path(&sha),
            "sha256": sha, "bytes": body.len()}]});
        let (tx, rx) = std::sync::mpsc::channel();
        let (root, read) = (project.to_path_buf(), payload.clone());
        let reader = std::thread::spawn(move || {
            let _ = tx.send(public_text(&root, &read).map_err(|e| e.to_string()));
        });
        let got = rx.recv_timeout(Duration::from_secs(5));
        if got.is_err() {
            // The reader waits in the FIFO's open: a writer that opens and closes it ends that wait.
            drop(std::fs::OpenOptions::new().write(true).open(&object));
        }
        reader.join().unwrap();
        assert!(
            matches!(got, Ok(Err(_))),
            "a FIFO segment was not refused at once: {got:?}"
        );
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

    fn r401_fault(attempt: &str) -> Fault {
        Fault {
            family: Family::CodexAppServer,
            rule: faults::Rule {
                id: "codex.app.usageLimitExceeded",
                tag: faults::Tag::Quota,
            },
            attempt: attempt.into(),
            at: "app-server.stdout.jsonl:3@200".into(),
        }
    }

    /// S2C-R-401 (A3-M06-site, A3-M06-cancel): the roles' and the cancel turn's probe come from one function; a role
    /// without a login record is UNKNOWN, never LOGGED_IN.
    #[test]
    fn low11_r401_login_probe_of_an_absent_record_is_unknown() {
        let mut logins = BTreeMap::new();
        assert_eq!(login_probe(&logins, "claude"), Probe::Unknown);
        logins.insert(
            "codex".to_owned(),
            login::Record {
                probe: Probe::Missing,
                record: Value::Null,
                problem: None,
            },
        );
        assert_eq!(login_probe(&logins, "codex"), Probe::Missing);
        assert_eq!(login_probe(&logins, "pi"), Probe::Unknown);
    }

    /// S2C-R-401 (A3-M11-site): a role's binding is the store's row, else the followed one, else none.
    #[test]
    fn low11_r401_a_stored_binding_wins_and_a_followed_one_stands_in() {
        let (stored, followed) = (json!({"state": "BLOCKED"}), json!({"state": "ACTIVE"}));
        assert_eq!(
            role_binding(Some(stored.clone()), Some(&followed)),
            Some(stored)
        );
        assert_eq!(role_binding(None, Some(&followed)), Some(followed));
        assert_eq!(role_binding(None, None), None);
    }

    /// S2C-R-401 (A3-M02-site): a staffing refusal stops the cancel turn before its wait only while no attempt has a
    /// pid.
    #[test]
    fn low11_r401_a_refusal_before_any_pid_stops_the_cancel_turn_before_its_wait() {
        let refused = json!({"state": "BLOCKED", "blocked_reason": "model unavailable", "missing_json": "[]"});
        let active = json!({"state": "ACTIVE", "blocked_reason": null, "missing_json": "[]"});
        let pidless = [json!({"attempt_id": "A1", "pid": null})];
        let started = [json!({"attempt_id": "A1", "pid": 42})];
        assert!(refused_before_wait(Some(&refused), &[]));
        assert!(refused_before_wait(Some(&refused), &pidless));
        assert!(!refused_before_wait(Some(&refused), &started));
        assert!(!refused_before_wait(Some(&active), &pidless));
        assert!(!refused_before_wait(None, &pidless));
    }

    /// S2C-R-401 (RA-M9-site): follow()'s intake of a fault frame. The run's first one cancels it and is the attempt's
    /// own frame; after the run's fault or other cancel, or on an attempt already cancelled, a frame is only recorded
    /// as read after the stop.
    #[test]
    fn low11_r401_a_fault_is_taken_once_and_later_ones_are_after_stop() {
        let mut fault_cancel = None;
        let mut f = Followed::default();
        assert!(take_fault(
            &mut fault_cancel,
            None,
            &mut f,
            r401_fault("A1"),
            false
        ));
        assert_eq!(fault_cancel, Some(r401_fault("A1")));
        assert_eq!(f.faults, vec![r401_fault("A1")]);
        assert!(f.after_stop.is_empty());
        let mut second = Followed::default();
        assert!(!take_fault(
            &mut fault_cancel,
            None,
            &mut second,
            r401_fault("A2"),
            false
        ));
        assert_eq!(
            fault_cancel,
            Some(r401_fault("A1")),
            "the run's fault cancel stays the first"
        );
        assert!(second.faults.is_empty());
        assert_eq!(
            second.after_stop,
            vec![
                json!({"rule": "codex.app.usageLimitExceeded", "tag": "quota", "at": "app-server.stdout.jsonl:3@200",
                "family": family_id(Family::CodexAppServer)})
            ]
        );
        let (mut none, mut after_other) = (None, Followed::default());
        assert!(!take_fault(
            &mut none,
            Some("the three turns SETTLED"),
            &mut after_other,
            r401_fault("A3"),
            false
        ));
        assert_eq!(none, None);
        assert_eq!(after_other.after_stop.len(), 1);
        let mut requested = Followed {
            cancel_requested: true,
            ..Followed::default()
        };
        assert!(!take_fault(
            &mut none,
            None,
            &mut requested,
            r401_fault("A4"),
            false
        ));
        assert_eq!(none, None);
        assert!(requested.faults.is_empty());
    }

    /// S2C-R-401 (A3-M04-site, A3-M04-turn, N2-site): one sampling round of follow()'s and cancel_turn()'s groups. The
    /// 16 s window runs from `watch.cancel_at`, never from the round; a group still there before it ends is sampled
    /// again, never cleared at once.
    #[test]
    fn low11_r401_cleanup_rounds_start_their_window_at_the_cancel_run() {
        let now = Instant::now();
        let watch_at = |ago: Duration, pids: &[Option<u32>]| {
            let mut watch = Watch {
                cancel_at: Some(now - ago),
                ..Watch::default()
            };
            for (i, pid) in pids.iter().enumerate() {
                watch.followed.insert(
                    format!("A{i}"),
                    Followed {
                        pid: *pid,
                        ..Followed::default()
                    },
                );
            }
            watch
        };
        // A group still there 17 s after the CancelRun: the window ended, not gone.
        let mut late = watch_at(Duration::from_secs(17), &[Some(7)]);
        assert!(cleanup_round(&mut late, now, |_| Ok(false)));
        assert_eq!(
            late.followed["A0"].cleanup.map(|c| c.gone_after),
            Some(None)
        );
        // Still there 1 s after it: sampled again, no proof yet.
        let mut early = watch_at(Duration::from_secs(1), &[Some(7), None]);
        assert!(!cleanup_round(&mut early, now, |_| Ok(false)));
        assert!(early.followed["A0"].cleanup.is_none());
        // Gone 2 s after it: proven with that delay; the pid-less attempt is never sampled.
        let mut seen = Vec::new();
        assert!(cleanup_round(
            &mut early,
            now + Duration::from_secs(1),
            |pid| {
                seen.push(pid);
                Ok(true)
            }
        ));
        assert_eq!(seen, vec![7]);
        assert_eq!(
            early.followed["A0"].cleanup.map(|c| c.gone_after),
            Some(Some(Duration::from_secs(2)))
        );
        assert!(early.followed["A1"].cleanup.is_none());
        // No CancelRun: nothing is sampled.
        let mut none = watch_at(Duration::ZERO, &[Some(7)]);
        none.cancel_at = None;
        assert!(cleanup_round(&mut none, now, |_| unreachable!()));
        assert!(none.followed["A0"].cleanup.is_none());
    }

    /// S2C-R-401 (A3-M10-site): a followed attempt's facts carry its fault frames to the verdict.
    #[test]
    fn low11_r401_followed_facts_carry_the_attempts_frames() {
        let template =
            turn::TurnFacts::new("codex", "codex", Family::CodexAppServer, Probe::LoggedIn);
        let f = Followed {
            attempt: "A1".into(),
            pid: Some(42),
            faults: vec![r401_fault("A1")],
            ..Followed::default()
        };
        let log = PathBuf::from("app-server.stdout.jsonl");
        let sources = [(Family::CodexAppServer, log.clone(), b"{}\n".to_vec())];
        let facts = followed_facts(
            &template,
            &json!({"attempt_id": "A1", "pid": 42, "state": "FAILED"}),
            &f,
            (Family::CodexAppServer, &log, &sources, Vec::new()),
            Some(Cancel::Fault(r401_fault("A1"))),
            Some(true),
        );
        assert_eq!(facts.frames, vec![r401_fault("A1")]);
        assert!(facts.raw_log);
        assert_eq!(facts.raw_file, "app-server.stdout.jsonl");
    }

    /// S2C-R-401 (A3-M05-site): the cancel turn reaches the verdict table as cancel_turn() observed it, its failing
    /// assertion and its frames included.
    #[test]
    fn low11_r401_the_cancel_turn_reaches_the_verdict_as_observed() {
        let mut cancel = turn::TurnFacts::new("cancel", "claude", Family::Claude, Probe::LoggedIn);
        cancel.attempt = Some(
            json!({"attempt_id":"A-cancel","pid":42,"state":"CANCELLED","cancel_requested":1}),
        );
        cancel.raw_log = true;
        cancel.raw_file = "stdout.jsonl".into();
        cancel.cancel_accepted = Some(true);
        cancel.cancel = Some(Cancel::Controlled("observed tool, sleep and detach".into()));
        let mut turns = Vec::new();
        assert_eq!(
            check_verdicts(&mut turns, std::slice::from_ref(&cancel))[0].status(),
            verdict::Status::Pass,
            "the controlled cancel alone passes"
        );
        cancel.frames = vec![r401_fault("A-cancel")];
        cancel.assertions = vec![Assertion::new(
            "run_terminal",
            Class::ProductAction,
            Seen::Fails("cancel run terminal is RUNNING".into()),
        )];
        let mut turns = Vec::new();
        let verdicts = check_verdicts(&mut turns, std::slice::from_ref(&cancel));
        assert_eq!(verdicts.len(), 1);
        assert_eq!(
            (verdicts[0].status(), verdicts[0].row()),
            (verdict::Status::Fail, verdict::Row::A)
        );
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0][0].frames, vec![r401_fault("A-cancel")]);
        assert_eq!(turns[0][0].assertions.len(), 1);
    }

    /// A project whose store has the tables the judge reads (runs, sessions, attempts) and the runs `runs`.
    fn s2d1_fix2_judge_project(runs: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".hoh")).unwrap();
        let values = runs
            .iter()
            .map(|(run, state)| format!("({}, {})", quoted(run), quoted(state)))
            .collect::<Vec<_>>()
            .join(", ");
        host_io::exec(
            dir.path(),
            &format!(
                "CREATE TABLE runs (run_id TEXT PRIMARY KEY, state TEXT NOT NULL); \
                 CREATE TABLE sessions (session_id TEXT, native_id TEXT); \
                 CREATE TABLE attempts (attempt_id TEXT, session_id TEXT); INSERT INTO runs VALUES {values};"
            ),
        )
        .unwrap();
        dir
    }

    // A sibling Pi turn. Offsets 0 and 1 committed before CancelRun. Offset 2 arrived on abort.
    fn pk4b_sibling(
        cancel: Option<&Cancel>,
        order: CancelOrder,
        id: &str,
        offsets: &[u64],
    ) -> Checks {
        let dir = s2d1_fix2_judge_project(&[("R", "CANCELLED")]);
        host_io::exec(
            dir.path(),
            &format!(
                "INSERT INTO sessions VALUES ('S', {}); INSERT INTO attempts VALUES ('A','S');",
                quoted(id)
            ),
        )
        .unwrap();
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: Value::Null,
        };
        let f = Followed {
            attempt: "A".into(),
            ..Default::default()
        };
        let raw = b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":2,\"output\":3}}}\n".repeat(3);
        let parts = offsets.iter().map(|at| Part::of(4 + at, "public.activity",
            &json!({"attempt_id":"A", "native_stream":"pi", "native_item_id": format!("usage/receive/{at}"),
                "received_offset":at, "activity":"usage",
                "usage":{"input_tokens":2,"output_tokens":3,"total_tokens":null,"cost_usd":null,"context_used":null,"context_limit":null}}), String::new())).collect();
        judge_attempt(
            dir.path(),
            &Value::Null,
            &snap,
            &[],
            &f,
            None,
            &AttemptScope {
                run_id: "R",
                agent: "pi",
                default_family: Family::Pi,
                reply: "",
                files: &[],
                result_file: None,
                cancel,
                order,
                fault_cancel: None,
            },
            (
                parts,
                vec![(Family::Pi, PathBuf::from("stdout.jsonl"), raw)],
            ),
        )
        .unwrap()
        .checks
    }

    #[test]
    fn pk4b_native_session_missing_on_a_cancelled_sibling_is_unobserved() {
        let other = Cancel::Other("round closed".into());
        let order = CancelOrder {
            terminal_seq: Some(9),
            cancel_seq: Some(6),
        };
        let seen = |cancel, order, id| {
            let checks = pk4b_sibling(cancel, order, id, &[0, 1]);
            turn::turn_assertions(true, cancel, checks, None, None)
                .into_iter()
                .find(|a| a.name == "native_session")
                .unwrap()
                .seen
        };
        assert!(matches!(seen(None, order, ""), Seen::Fails(_)));
        assert!(matches!(
            seen(Some(&other), CancelOrder::default(), ""),
            Seen::Fails(_)
        ));
        assert!(matches!(seen(Some(&other), order, "wrong"), Seen::Fails(_)));
        let missing = seen(Some(&other), order, "");
        assert!(matches!(missing, Seen::NotObserved(_)), "{missing:?}");
    }

    #[test]
    fn pk4b_usage_on_a_cancelled_sibling_keeps_both_directions() {
        let other = Cancel::Other("round closed".into());
        let order = CancelOrder {
            terminal_seq: Some(9),
            cancel_seq: Some(6),
        };
        let usage = |cancel, order, offsets: &[u64]| {
            s2d1_fix2_check(&pk4b_sibling(cancel, order, "", offsets), "raw_usage")
                .unwrap()
                .1
        };
        assert_eq!(usage(None, order, &[0, 1, 2]), Ok(()));
        let late = "mapped usage frame at 2 has no persisted part";
        assert_eq!(usage(None, order, &[0, 1]), Err(late.into()));
        assert_eq!(
            usage(Some(&other), CancelOrder::default(), &[0, 1]),
            Err(late.into())
        );
        assert_eq!(
            usage(
                Some(&other),
                CancelOrder {
                    terminal_seq: Some(5),
                    ..order
                },
                &[0, 1]
            ),
            Err(late.into())
        );
        assert_eq!(
            usage(Some(&other), order, &[1]),
            Err("mapped usage frame at 0 has no persisted part".into())
        );
        assert!(
            usage(Some(&other), order, &[0, 1, 3])
                .unwrap_err()
                .contains("no frame")
        );
        assert_eq!(usage(Some(&other), order, &[0, 1]), Ok(()));
    }

    /// The judge's checks of the followed attempt `f` of the run `run`, F (a fault frame of `f`) its cancel.
    fn s2d1_fix2_judged(project: &Path, run: &str, f: &Followed) -> Checks {
        let fault = Fault {
            family: Family::Claude,
            rule: faults::Rule {
                id: "quota",
                tag: faults::Tag::Quota,
            },
            attempt: f.attempt.clone(),
            at: "stdout.jsonl:1@0".into(),
        };
        let cancel = Cancel::Fault(fault.clone());
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: Value::Null,
        };
        judge_attempt(
            project,
            &Value::Null,
            &snap,
            &[],
            f,
            None,
            &AttemptScope {
                run_id: run,
                agent: "claude",
                default_family: Family::Claude,
                reply: "",
                files: &[],
                result_file: None,
                cancel: Some(&cancel),
                order: CancelOrder::default(),
                fault_cancel: Some(&fault),
            },
            (Vec::new(), Vec::new()),
        )
        .unwrap()
        .checks
    }

    fn s2d1_fix2_check(checks: &Checks, name: &str) -> Option<(Class, Result<(), String>)> {
        checks
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, class, result)| (*class, result.clone()))
    }

    /// S2D1-R-301 (DC-S2D1-PROCREAD test 4, P4): the product ends the fault-cancelled run on its own step after the
    /// drain; the judge polls the run's state until terminal within the bound, so a run that becomes CANCELLED 1.5 s
    /// later holds run_terminal, and another terminal state still fails it.
    #[test]
    fn s2d1_fix2_301_the_judge_waits_for_the_fault_cancelled_runs_terminal_state() {
        let dir =
            s2d1_fix2_judge_project(&[("R-late", "CANCEL_REQUESTED"), ("R-failed", "FAILED")]);
        let project = dir.path().to_path_buf();
        let late = {
            let project = project.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                host_io::exec(
                    &project,
                    "UPDATE runs SET state = 'CANCELLED' WHERE run_id = 'R-late';",
                )
                .map_err(|e| e.to_string())
            })
        };
        let f = Followed {
            attempt: "R-late/T/attempt-1".into(),
            ..Followed::default()
        };
        let began = Instant::now();
        let held = s2d1_fix2_judged(&project, "R-late", &f);
        let waited = began.elapsed();
        late.join().unwrap().unwrap();
        assert_eq!(
            s2d1_fix2_check(&held, "run_terminal"),
            Some((Class::ProductAction, Ok(()))),
            "after {waited:?}"
        );
        let failed = s2d1_fix2_judged(&project, "R-failed", &f);
        let terminal = s2d1_fix2_check(&failed, "run_terminal");
        assert!(
            terminal
                .as_ref()
                .is_some_and(|(_, r)| r.as_ref().is_err_and(|e| e.contains("\"FAILED\""))),
            "{terminal:?}"
        );
    }

    /// DC-S2D1-PROCREAD test 3, audit row 28 (P1 wiring): a cleanup look that fails is "not gone" at that sample and
    /// its problem is kept; the judge fails the attempt on it (`left_after_look`, a product action) unless a later look
    /// proved the group gone within the bound.
    #[test]
    fn s2d1_fix2_p3_a_failed_cleanup_look_is_a_problem_of_the_attempt() {
        let now = Instant::now();
        let mut watch = Watch {
            cancel_at: Some(now - Duration::from_secs(1)),
            ..Watch::default()
        };
        watch.followed.insert(
            "A0".into(),
            Followed {
                pid: Some(7),
                ..Followed::default()
            },
        );
        let problem = "process_observation: /proc/9/cwd unreadable (PermissionDenied)".to_owned();
        assert!(!cleanup_round(&mut watch, now, |_| Err(problem.clone())));
        assert!(!cleanup_round(&mut watch, now, |_| Err(problem.clone())));
        assert!(
            watch.followed["A0"].cleanup.is_none(),
            "not gone, sampled again"
        );
        assert_eq!(watch.followed["A0"].cleanup_problems, vec![problem.clone()]);
        // The judge's verdict input.
        let dir = s2d1_fix2_judge_project(&[("R-1", "CANCELLED")]);
        let f = Followed {
            attempt: "R-1/T/attempt-1".into(),
            cleanup_problems: vec![problem.clone()],
            ..Followed::default()
        };
        let look = s2d1_fix2_check(&s2d1_fix2_judged(dir.path(), "R-1", &f), "left_after_look");
        assert_eq!(look, Some((Class::ProductAction, Err(problem.clone()))));
        let clean = Followed {
            attempt: "R-1/T/attempt-1".into(),
            ..Followed::default()
        };
        assert_eq!(
            s2d1_fix2_check(
                &s2d1_fix2_judged(dir.path(), "R-1", &clean),
                "left_after_look"
            ),
            None
        );
        // A later look proved the group gone within the bound: the failed looks proved nothing, they do not decide.
        let proven = Followed {
            attempt: "R-1/T/attempt-1".into(),
            cleanup: Some(turn::Cleanup {
                gone_after: Some(Duration::from_secs(1)),
            }),
            cleanup_problems: vec![problem.clone()],
            ..Followed::default()
        };
        assert_eq!(
            s2d1_fix2_check(
                &s2d1_fix2_judged(dir.path(), "R-1", &proven),
                "left_after_look"
            ),
            None
        );
        // Sampled past the bound with no proof: the failed looks are why.
        let unproven = Followed {
            attempt: "R-1/T/attempt-1".into(),
            cleanup: Some(turn::Cleanup { gone_after: None }),
            cleanup_problems: vec![problem.clone()],
            ..Followed::default()
        };
        assert_eq!(
            s2d1_fix2_check(
                &s2d1_fix2_judged(dir.path(), "R-1", &unproven),
                "left_after_look"
            ),
            Some((Class::ProductAction, Err(problem.clone())))
        );
    }

    /// DC-S2D1-PROCREAD test 3, audit rows 22-23 (the environ-based leak check): a live process that may be the turns'
    /// (this uid, started after this test) whose environment cannot be read is a problem, not "not marked"; a readable
    /// marked one is left; a process that cannot be the turns' (pid 1: another uid, older than this test) is neither.
    #[test]
    fn s2d1_fix2_p3_an_unreadable_process_in_the_leak_check_is_a_problem() {
        let project_id = format!("s2d1-fix2-leak-{}", std::process::id());
        let marker = format!("{project_id}/attempt-1");
        let dir = tempfile::tempdir().unwrap();
        let hidden =
            observe::tests::nondumpable(&[(hoh_app::host::ATTEMPT_ENV, &marker)], dir.path());
        let mut shown = Command::new("/usr/bin/perl")
            .args(["-e", "$|=1; print \"ready\\n\"; <STDIN>"])
            .env(hoh_app::host::ATTEMPT_ENV, &marker)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // An environ read before exec finishes is Ok(empty), which marked_scan treats as "not marked"
        // (FLAKE-75). The hidden case already waits for `ready` (observe.rs). Do not retry an empty read.
        wait_for_exec(
            &mut shown,
            &std::sync::atomic::AtomicBool::new(false),
            READY_WAIT,
        );
        let (left, problems) = marked_scan(&project_id);
        let (hidden_pid, shown_pid) = (hidden.id(), shown.id());
        drop(hidden);
        drop(shown.stdin.take());
        shown.wait().unwrap();
        assert!(left.contains(&shown_pid), "{left:?}");
        assert!(!left.contains(&hidden_pid), "{left:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains(&format!("/proc/{hidden_pid}/environ"))),
            "{problems:?}"
        );
        assert!(
            !problems.iter().any(|p| p.contains("/proc/1/")),
            "{problems:?}"
        );
    }

    /// How long [`wait_for_exec`] waits for a shown child's `ready` line.
    const READY_WAIT: Duration = Duration::from_secs(30);

    /// FLAKE-75: `/proc/<pid>/environ` read before the child has finished exec is `Ok(empty)`, which `marked_scan`
    /// treats as "not marked". A test that scans a shown child waits for its `ready` line first: the child prints
    /// it after exec. The read ends within `wait` (FLA-R-103): a child that prints nothing fails the test here and
    /// is killed and reaped, instead of hanging the test until the outer timeout. `exec_finished` records the
    /// handshake for the [`EmptyEnvironUntil`] seam.
    fn wait_for_exec(
        child: &mut std::process::Child,
        exec_finished: &std::sync::atomic::AtomicBool,
        wait: Duration,
    ) {
        use std::io::Read as _;
        let mut stdout = child
            .stdout
            .take()
            .expect("the shown child has a piped stdout");
        let deadline = Instant::now() + wait;
        let mut line = Vec::new();
        while !line.contains(&b'\n') {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // This test's own child: kill() addresses the Child handle, never a looked-up pid.
                let _ = child.kill();
                let _ = child.wait();
                panic!("the shown process did not print `ready` within {wait:?}");
            }
            let mut fds = [rustix::event::PollFd::new(
                &stdout,
                rustix::event::PollFlags::IN,
            )];
            match rustix::event::poll(
                &mut fds,
                Some(
                    &rustix::event::Timespec::try_from(left).expect("a wait that fits a Timespec"),
                ),
            ) {
                Ok(0) => continue,
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(why) => panic!("the shown process's stdout cannot be polled: {why}"),
            }
            let mut buffer = [0u8; 64];
            match stdout.read(&mut buffer) {
                Ok(0) => panic!("the shown process ended before it printed `ready`"),
                Ok(n) => line.extend_from_slice(&buffer[..n]),
                Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(why) if why.kind() == std::io::ErrorKind::Interrupted => {}
                Err(why) => panic!("the shown process's stdout cannot be read: {why}"),
            }
        }
        assert_eq!(
            String::from_utf8_lossy(&line),
            "ready\n",
            "the shown process did not finish exec"
        );
        exec_finished.store(true, Ordering::SeqCst);
    }

    /// FLAKE-75: `/proc/<pid>/environ` read before the child has finished exec is `Ok(empty)`.
    /// `marked_scan` treats that as "not marked", so the shown pid is absent from `left`.
    /// `EmptyEnvironUntil` answers that empty read until `ready` is set, and only the handshake
    /// ([`wait_for_exec`]) sets it.
    struct EmptyEnvironUntil {
        pid: u32,
        ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl observe::Reads for EmptyEnvironUntil {
        fn pids(&self) -> Result<Vec<u32>, String> {
            observe::Procfs.pids()
        }

        fn read(&self, pid: u32, file: &str) -> std::io::Result<Vec<u8>> {
            if pid == self.pid
                && file == "environ"
                && !self.ready.load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(Vec::new());
            }
            observe::Procfs.read(pid, file)
        }

        fn link(&self, pid: u32, link: &str) -> std::io::Result<std::path::PathBuf> {
            observe::Procfs.link(pid, link)
        }
    }

    #[test]
    fn flake75_s2d1_fix2_p3_empty_environ_before_exec_is_not_left() {
        let project_id = format!("s2d1-fix2-flake75-{}", std::process::id());
        let marker = format!("{project_id}/attempt-1");
        let mut shown = Command::new("/usr/bin/perl")
            .args(["-e", "$|=1; print \"ready\\n\"; <STDIN>"])
            .env(hoh_app::host::ATTEMPT_ENV, &marker)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = shown.id();
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reads = EmptyEnvironUntil {
            pid,
            ready: ready.clone(),
        };
        let environ = format!("/proc/{pid}/environ");
        // Before the handshake the seam answers the pre-exec empty read (the shape the red test reproduced):
        // the pid is neither left nor a problem, so a leak check that ran now passes over a live turn.
        let (left, problems) = marked_scan_by(&reads, &project_id);
        assert!(
            !left.contains(&pid),
            "an empty environ before exec is left: {left:?}"
        );
        assert!(
            !problems.iter().any(|p| p.contains(&environ)),
            "{problems:?}"
        );
        // The handshake is what turns the seam to the real read.
        wait_for_exec(&mut shown, &ready, READY_WAIT);
        let (left, problems) = marked_scan_by(&reads, &project_id);
        drop(shown.stdin.take());
        let _ = shown.wait();
        assert!(
            left.contains(&pid),
            "empty environ before exec is not left: {left:?} problems={problems:?}"
        );
        assert!(
            !problems.iter().any(|p| p.contains(&environ)),
            "{problems:?}"
        );
    }

    /// FLA-R-103: the `ready` read is bounded. A shown child that prints nothing makes [`wait_for_exec`] fail
    /// within its bound, after ending that child, instead of hanging the test until the outer timeout.
    #[test]
    fn flake75_a_shown_child_that_never_prints_ready_fails_the_handshake_within_its_bound() {
        use std::sync::mpsc;
        let wait = Duration::from_secs(2);
        let slack = Duration::from_secs(20);
        let mut silent = Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Dropped only when the handshake does not return: the child then reads EOF and ends, which frees a
        // read that waited without a bound.
        let held_stdin = silent.stdin.take().unwrap();
        let exec_finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = exec_finished.clone();
        let (tx, rx) = mpsc::channel();
        let began = Instant::now();
        let handshake = std::thread::spawn(move || {
            let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                wait_for_exec(&mut silent, &flag, wait)
            }))
            .is_err();
            tx.send((failed, silent)).unwrap();
        });
        let outcome = rx.recv_timeout(wait + slack);
        if outcome.is_err() {
            drop(held_stdin);
            let _ = handshake.join();
        }
        let (failed, mut silent) =
            outcome.expect("the `ready` read has no bound: the handshake did not return");
        let took = began.elapsed();
        assert!(
            failed,
            "a shown child that printed nothing passed the handshake"
        );
        assert!(
            took >= wait,
            "the handshake returned after {took:?}, before its bound of {wait:?}"
        );
        assert!(
            !exec_finished.load(Ordering::SeqCst),
            "the handshake recorded an exec that did not happen"
        );
        assert!(
            silent.try_wait().unwrap().is_some(),
            "the shown child that printed nothing was left running"
        );
    }

    /// Key audit (LOW22-R-105 sister issue, kills M-Audit-CompatComponents): `compat_holds` compares `launcher_path`
    /// and `implementation_path` byte-exactly against the snapshot's canonical paths, rejecting interior `./`, trailing
    /// `/`, and double `//` on either path while exact bytes pass.
    #[test]
    fn s2d1_low25_audit_compat_holds_compares_paths_byte_exact() {
        use hoh_agents::compat::{self, Agent, AgentEntry, Suite, SuiteStatus, Transport};

        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: json!({
                "agents": {
                    "pi": {
                        "launcher_relpath": "bin/pi",
                        "implementation_relpath": "pi/cli.js",
                        "launcher_sha256": "a".repeat(64),
                        "implementation_sha256": "b".repeat(64),
                        "version_line": "1.8.0"
                    }
                }
            }),
        };
        let exact = AgentEntry {
            cli_version: "1.8.0".into(),
            launcher_path: "/s/snap-1/bin/pi".into(),
            launcher_sha256: "a".repeat(64),
            implementation_path: "/s/snap-1/pi/cli.js".into(),
            implementation_sha256: "b".repeat(64),
            transport: Transport::Rpc,
            help_sha256: "c".repeat(64),
            schema_sha256: None,
            capabilities: BTreeMap::new(),
            suite: Suite {
                status: SuiteStatus::Pass,
                fixture_set_sha256: compat::SUITE_SET_SHA256.clone(),
                run_at: Some(Some("2026-12-08T00:00:00Z".into())),
                cases: Some(Vec::new()),
            },
        };
        assert_eq!(
            compat_holds(&written(Agent::Pi, &exact), &snap, "pi"),
            Ok(())
        );

        let mut wrong = Vec::new();
        for (label, launcher, implementation) in [
            (
                "launcher interior ./",
                "/s/snap-1/./bin/pi",
                "/s/snap-1/pi/cli.js",
            ),
            (
                "launcher trailing /",
                "/s/snap-1/bin/pi/",
                "/s/snap-1/pi/cli.js",
            ),
            (
                "launcher double //",
                "/s/snap-1//bin/pi",
                "/s/snap-1/pi/cli.js",
            ),
            (
                "implementation interior ./",
                "/s/snap-1/bin/pi",
                "/s/snap-1/./pi/cli.js",
            ),
            (
                "implementation trailing /",
                "/s/snap-1/bin/pi",
                "/s/snap-1/pi/cli.js/",
            ),
            (
                "implementation double //",
                "/s/snap-1/bin/pi",
                "/s/snap-1//pi/cli.js",
            ),
        ] {
            let mut e = exact.clone();
            e.launcher_path = launcher.into();
            e.implementation_path = implementation.into();
            let got = compat_holds(&written(Agent::Pi, &e), &snap, "pi");
            if !got
                .as_ref()
                .is_err_and(|why| why.starts_with("compat_pending"))
            {
                wrong.push(format!("{label}: got {got:?}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "non-exact compat manifest paths were not rejected: {wrong:?}"
        );
    }

    /// Key audit O1 fix (kills M-Audit-NativeSessionLossy): `judge_attempt`'s `native_session` matches raw log bytes
    /// without `String::from_utf8_lossy`, so raw `0xFF` in the log never aliases a `U+FFFD` `native_id`, while exact
    /// UTF-8 bytes pass.
    #[test]
    fn s2d1_low25_audit_native_session_matches_raw_bytes() {
        let dir = s2d1_fix2_judge_project(&[("R-ns", "SETTLED")]);
        host_io::exec(
            dir.path(),
            "INSERT INTO sessions(session_id, native_id) VALUES ('S-1', 'sess-\u{FFFD}'); \
             INSERT INTO attempts(attempt_id, session_id) VALUES ('R-ns/T/attempt-1', 'S-1');",
        )
        .unwrap();
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: Value::Null,
        };
        let f = Followed {
            attempt: "R-ns/T/attempt-1".into(),
            ..Followed::default()
        };
        let check_bytes = |bytes: Vec<u8>| {
            let checks = judge_attempt(
                dir.path(),
                &Value::Null,
                &snap,
                &[],
                &f,
                None,
                &AttemptScope {
                    run_id: "R-ns",
                    agent: "claude",
                    default_family: Family::Claude,
                    reply: "",
                    files: &[],
                    result_file: None,
                    cancel: None,
                    order: CancelOrder::default(),
                    fault_cancel: None,
                },
                (
                    Vec::new(),
                    vec![(Family::Claude, PathBuf::from("stdout.jsonl"), bytes)],
                ),
            )
            .unwrap()
            .checks;
            s2d1_fix2_check(&checks, "native_session").unwrap().1
        };

        assert!(
            check_bytes(b"{\"session_id\":\"sess-\xff\"}\n".to_vec()).is_err(),
            "raw 0xFF in stdout log must not match U+FFFD native_id via lossy UTF-8 rendering"
        );
        assert!(
            check_bytes(
                b"{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"sess-\xff\"}\n"
                    .to_vec()
            )
            .is_err(),
            "raw 0xFF in Claude init frame must not match U+FFFD native_id via lossy UTF-8 rendering"
        );
        assert!(
            check_bytes("{\"session_id\":\"sess-\u{FFFD}\"}\n".as_bytes().to_vec()).is_err(),
            "non-init frame must not satisfy Claude native_session even with exact U+FFFD bytes"
        );
        assert_eq!(
            check_bytes(
                "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"sess-\u{FFFD}\"}\n"
                    .as_bytes()
                    .to_vec()
            ),
            Ok(()),
            "exact UTF-8 native_id in Claude init frame must match"
        );
    }

    /// LOW22-R-100 (driver merge path, kills M-R100-DriverCancelLossy): `merge_check_user_config_derived` merges
    /// followed turns and the cancel turn on raw OS path bytes, keeping `0xFF` and `U+FFFD` files with identical
    /// content as two distinct records while merging the same raw `0xFF` path across normal and cancel attempts.
    #[test]
    fn s2d1_low25_r100_driver_merge_keeps_normal_and_cancel_raw_paths_separate() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let raw = root.join(OsStr::from_bytes(b"helper-\xff.so"));
        let utf = root.join("helper-\u{FFFD}.so");
        for path in [&raw, &utf] {
            std::fs::write(path, b"identical helper bytes").unwrap();
        }
        let raw_img = judge::Mapped::new(raw.clone(), false);
        let utf_img = judge::Mapped::new(utf.clone(), false);
        let sha = observe::image_sha256(&raw_img);
        assert_eq!(sha, observe::image_sha256(&utf_img));

        let make_obs = |image: judge::Mapped, pid: u32| {
            let mut obs = Observation::default();
            obs.images.insert(
                (image, "K4a".to_owned()),
                (sha.clone(), Some(root.clone()), vec![pid]),
            );
            obs.procs.insert(
                pid,
                observe::Proc {
                    ppid: 1,
                    chain: vec![pid],
                    argv0: vec![format!("p-{pid}")],
                },
            );
            obs
        };

        let mut watch = Watch::default();
        watch.followed.insert(
            "norm-1".into(),
            Followed {
                attempt: "norm-1".into(),
                role: "developer".into(),
                agent: "claude".into(),
                observation: make_obs(raw_img.clone(), 101),
                ..Followed::default()
            },
        );
        // Cancel turn sees U+FFFD twin -> must stay a second record under "claude".
        let cancel_utf = make_obs(utf_img, 202);
        let split = merge_check_user_config_derived(&watch, Some(("cancel-1", &cancel_utf)));
        let rows = split["claude"].as_array().unwrap();
        assert_eq!(
            rows.len(),
            2,
            "normal raw-0xFF and cancel U+FFFD must remain two records: {split:#}"
        );
        let mut pairs: Vec<Vec<(String, u64)>> = rows
            .iter()
            .map(|r| {
                r["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        (
                            p["attempt"].as_str().unwrap().to_owned(),
                            p["pid"].as_u64().unwrap(),
                        )
                    })
                    .collect()
            })
            .collect();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                vec![("cancel-1".to_owned(), 202)],
                vec![("norm-1".to_owned(), 101)],
            ],
            "{split:#}"
        );

        // Cancel turn sees the exact same raw-0xFF path -> merges into one record with both attempts.
        let cancel_raw = make_obs(raw_img, 203);
        let combined = merge_check_user_config_derived(&watch, Some(("cancel-2", &cancel_raw)));
        let rows = combined["claude"].as_array().unwrap();
        assert_eq!(
            rows.len(),
            1,
            "same raw-0xFF path across normal and cancel must merge: {combined:#}"
        );
        let mut procs: Vec<(String, u64)> = rows[0]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["attempt"].as_str().unwrap().to_owned(),
                    p["pid"].as_u64().unwrap(),
                )
            })
            .collect();
        procs.sort();
        assert_eq!(
            procs,
            vec![("cancel-2".to_owned(), 203), ("norm-1".to_owned(), 101)],
            "{combined:#}"
        );
    }

    fn low25_fix1_native_session_check(
        family: Family,
        agent: &str,
        log_name: &str,
        db_native_id: &str,
        raw_bytes: &[u8],
    ) -> Result<(), String> {
        let dir = s2d1_fix2_judge_project(&[("R-ns", "SETTLED")]);
        host_io::exec(
            dir.path(),
            &format!(
                "INSERT INTO sessions(session_id, native_id) VALUES ('S-1', {}); \
                 INSERT INTO attempts(attempt_id, session_id) VALUES ('R-ns/T/attempt-1', 'S-1');",
                quoted(db_native_id)
            ),
        )
        .unwrap();
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: Value::Null,
        };
        let f = Followed {
            attempt: "R-ns/T/attempt-1".into(),
            ..Followed::default()
        };
        let checks = judge_attempt(
            dir.path(),
            &Value::Null,
            &snap,
            &[],
            &f,
            None,
            &AttemptScope {
                run_id: "R-ns",
                agent,
                default_family: family,
                reply: "",
                files: &[],
                result_file: None,
                cancel: None,
                order: CancelOrder::default(),
                fault_cancel: None,
            },
            (
                Vec::new(),
                vec![(family, PathBuf::from(log_name), raw_bytes.to_vec())],
            ),
        )
        .unwrap()
        .checks;
        s2d1_fix2_check(&checks, "native_session").unwrap().1
    }

    /// LOW25-R-100 (reviewer matrix 1/7): exact identity frame id is accepted for every family
    /// (Claude system/init, Codex App Server thread/start|resume response, Codex Exec thread.started,
    /// Pi get_state / new_session response, including repeated identical get_state responses).
    #[test]
    fn low25_fix1_r100_exact_init_id_accepted() {
        assert_eq!(
            low25_fix1_native_session_check(
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "review-123",
                br#"{"type":"system","subtype":"init","session_id":"review-123","model":"m"}
"#,
            ),
            Ok(())
        );
        assert_eq!(
            low25_fix1_native_session_check(
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "thread-123",
                br#"{"id":0,"result":{"userAgent":"codex"}}
{"id":1,"result":{"thread":{"id":"thread-123"},"model":"m"}}
"#,
            ),
            Ok(())
        );
        assert_eq!(
            low25_fix1_native_session_check(
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "exec-123",
                br#"{"type":"thread.started","thread_id":"exec-123"}
"#,
            ),
            Ok(())
        );
        assert_eq!(
            low25_fix1_native_session_check(
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-123",
                br#"{"id":"s1","type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-123"}}
{"id":"s2","type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-123"}}
"#,
            ),
            Ok(())
        );
        assert_eq!(
            low25_fix1_native_session_check(
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-new-123",
                br#"{"id":"n1","type":"response","command":"new_session","success":true,"data":{"sessionId":"pi-new-123"}}
"#,
            ),
            Ok(())
        );
    }

    /// LOW25-R-100 (reviewer matrix 2/7): an unrelated identity frame id is rejected with a reason
    /// naming the family and the mismatched id.
    #[test]
    fn low25_fix1_r100_unrelated_init_id_rejected() {
        let err = low25_fix1_native_session_check(
            Family::Claude,
            "claude",
            "stdout.jsonl",
            "review-123",
            br#"{"type":"system","subtype":"init","session_id":"another","model":"m"}
"#,
        )
        .unwrap_err();
        assert!(
            err.contains("claude-stream-json-v1") && err.contains("another"),
            "unrelated init rejection must name family and frame id: {err}"
        );
    }

    /// LOW25-R-100 (reviewer matrix 3/7): DB native_id that is only a PREFIX of the real identity
    /// frame id is rejected across all families (kills M-LOW25-R100-Substring).
    #[test]
    fn low25_fix1_r100_prefix_id_rejected() {
        for (family, agent, log, expected_family, db_id, line) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "review-123",
                &br#"{"type":"system","subtype":"init","session_id":"review-1234","model":"m"}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread-123",
                &br#"{"id":1,"result":{"thread":{"id":"thread-1234"},"model":"m"}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "codex-exec-v1",
                "exec-123",
                &br#"{"type":"thread.started","thread_id":"exec-1234"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "pi-123",
                &br#"{"id":"s1","type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-1234"}}
"#[..],
            ),
        ] {
            let err = low25_fix1_native_session_check(family, agent, log, db_id, line)
                .expect_err("DB native_id prefix of longer frame id must be rejected");
            assert!(
                err.contains(expected_family),
                "{expected_family}: prefix rejection must name family: {err}"
            );
        }
    }

    /// LOW25-R-100 (reviewer matrix 4/7): wrong identity field with DB native_id appearing only in
    /// another field (e.g. model) is rejected across all families (kills M-LOW25-R100-Substring).
    #[test]
    fn low25_fix1_r100_wrong_field_id_rejected() {
        for (family, agent, log, expected_family, db_id, line) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "review-123",
                &br#"{"type":"system","subtype":"init","session_id":"another","model":"review-123"}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread-123",
                &br#"{"id":1,"result":{"thread":{"id":"another"},"model":"thread-123"}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "codex-exec-v1",
                "exec-123",
                &br#"{"type":"thread.started","thread_id":"another","extra":"exec-123"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "pi-123",
                &br#"{"id":"s1","type":"response","command":"get_state","success":true,"data":{"sessionId":"another","sessionFile":"/tmp/pi-123.jsonl"}}
"#[..],
            ),
        ] {
            let err = low25_fix1_native_session_check(family, agent, log, db_id, line)
                .expect_err("DB native_id only in a non-identity field must be rejected");
            assert!(
                err.contains(expected_family),
                "{expected_family}: wrong-field rejection must name family: {err}"
            );
        }
    }

    /// LOW25-R-100 (reviewer matrix 5/7): a JSON-escaped id whose decoded value equals the DB
    /// native_id is accepted across all families (kills M-LOW25-R100-Substring).
    #[test]
    fn low25_fix1_r100_json_escaped_id_accepted() {
        for (family, agent, log, db_id, line) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "review-123",
                &br#"{"type":"system","subtype":"init","session_id":"review-\u003123","model":"m"}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "thread-123",
                &br#"{"id":1,"result":{"thread":{"id":"thread-\u003123"},"model":"m"}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "exec-123",
                &br#"{"type":"thread.started","thread_id":"exec-\u003123"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-123",
                &br#"{"id":"s1","type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-\u003123"}}
"#[..],
            ),
        ] {
            assert_eq!(
                low25_fix1_native_session_check(family, agent, log, db_id, line),
                Ok(()),
                "{family:?}: JSON-escaped id decoding to DB native_id must be accepted"
            );
        }
    }

    /// LOW25-R-100 (reviewer matrix 6/7): DB native_id appearing only in a non-identity frame is
    /// rejected across all families (kills M-LOW25-R100-Substring).
    #[test]
    fn low25_fix1_r100_non_identity_frame_rejected() {
        for (family, agent, log, expected_family, db_id, line) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "review-123",
                &br#"{"type":"result","session_id":"review-123"}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread-123",
                &br#"{"method":"turn/started","params":{"threadId":"thread-123"}}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread-123",
                &br#"{"id":1,"error":{"code":-1,"message":"denied"},"result":{"thread":{"id":"thread-123"}}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "codex-exec-v1",
                "exec-123",
                &br#"{"type":"turn.started","thread_id":"exec-123"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "pi-123",
                &br#"{"id":"p1","type":"response","command":"prompt","success":true,"data":{"sessionId":"pi-123"}}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "pi-123",
                &br#"{"id":"s1","type":"response","command":"get_state","success":false,"data":{"sessionId":"pi-123"}}
"#[..],
            ),
        ] {
            let err = low25_fix1_native_session_check(family, agent, log, db_id, line)
                .expect_err("DB native_id only in a non-identity frame must be rejected");
            assert!(
                err.contains(expected_family),
                "{expected_family}: non-identity rejection must name family: {err}"
            );
        }
    }

    /// LOW25-R-100 (reviewer matrix 7/7): zero identity frames (or an identity frame with an empty
    /// or missing id) is rejected with a reason naming the family and what was missing.
    #[test]
    fn low25_fix1_r100_no_identity_frame_rejected() {
        for (family, agent, log, expected_family, missing_hint, line) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "init",
                &br#"{"type":"assistant","message":{"role":"assistant"}}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread",
                &br#"{"id":0,"result":{"userAgent":"codex"}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "codex-exec-v1",
                "thread.started",
                &br#"{"type":"turn.started"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "get_state",
                &br#"{"type":"agent_start"}
"#[..],
            ),
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "session_id",
                &br#"{"type":"system","subtype":"init","session_id":"","model":"m"}
"#[..],
            ),
        ] {
            let err = low25_fix1_native_session_check(family, agent, log, "review-123", line)
                .expect_err("missing or empty identity frame must be rejected");
            assert!(
                err.contains(expected_family) && err.contains(missing_hint),
                "{expected_family}: rejection must name family and {missing_hint:?}: {err}"
            );
        }
    }

    /// LOW25-R-100: conflicting identity frames in the same raw log are rejected across all
    /// families (kills M-LOW25-R100-Substring).
    #[test]
    fn low25_fix1_r100_conflicting_identity_frames_rejected() {
        for (family, agent, log, expected_family, db_id, lines) in [
            (
                Family::Claude,
                "claude",
                "stdout.jsonl",
                "claude-stream-json-v1",
                "review-123",
                &br#"{"type":"system","subtype":"init","session_id":"review-123","model":"m"}
{"type":"system","subtype":"init","session_id":"other-456","model":"m"}
"#[..],
            ),
            (
                Family::CodexAppServer,
                "codex",
                "app-server.stdout.jsonl",
                "codex-app-server-v1",
                "thread-123",
                &br#"{"id":1,"result":{"thread":{"id":"thread-123"}}}
{"id":2,"result":{"thread":{"id":"thread-other"}}}
"#[..],
            ),
            (
                Family::CodexExec,
                "codex",
                "exec.stdout.jsonl",
                "codex-exec-v1",
                "exec-123",
                &br#"{"type":"thread.started","thread_id":"exec-123"}
{"type":"thread.started","thread_id":"exec-other"}
"#[..],
            ),
            (
                Family::Pi,
                "pi",
                "stdout.jsonl",
                "pi-rpc-v1",
                "pi-123",
                &br#"{"id":"s1","type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-123"}}
{"id":"n1","type":"response","command":"new_session","success":true,"data":{"sessionId":"pi-other"}}
"#[..],
            ),
        ] {
            let err = low25_fix1_native_session_check(family, agent, log, db_id, lines)
                .expect_err("conflicting identity frames must be rejected");
            assert!(
                err.contains(expected_family) && err.contains("conflict"),
                "{expected_family}: conflict rejection must name family and conflict: {err}"
            );
        }
    }

    /// LOW25-R-100 (reviewer e2e mismatch, `head-e2e-mismatch.log` recipe through the `s2c2_fix2_e2e`
    /// scripted Claude replay): mutating the product-recorded raw log so the init frame carries a
    /// different session_id while the DB's session_id appears only in a trailing diagnostic field
    /// must FAIL `native_session` (kills M-LOW25-R100-Substring).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn low25_fix1_r100_e2e_claude_mismatched_init_fails_native_session() -> R {
        use super::super::app_common::world::{self, World};

        let world = World::new()?;
        world.claude(None)?;
        let claude = world
            .claude_body(None)?
            .replace("$f/success/stdout.jsonl", "$f/tool-success/stdout.jsonl");
        world.script("claude", &claude)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        world.bind_installed()?;
        let host = world::start_when_free(world.config()).await?;
        let project = world.project();
        world::exec(&project, &world::spec_s1("projects"))?;
        let run = host_io::started(&host, "e2e-low25-r100", "Ship the parser").await?;
        let task = "T%E2E-DEV";
        let attempt = format!("{task}/attempt-1");
        world::ready(&project, &run, &[(task, "developer")])?;
        world::until(
            &project,
            &format!(
                "SELECT count(*) FROM attempts WHERE attempt_id = {} AND state NOT IN ('PREPARED', 'STARTING', 'RUNNING')",
                quoted(&attempt)
            ),
            "1",
            Duration::from_secs(90),
        )
        .await?;
        let sessions = host_io::native_sessions(&project)?;
        let manifest_bytes = read_manifest(&project).ok_or("no compat manifest")?;
        let manifest = manifest_value(Some(&manifest_bytes));
        let activities = run_activities(&project, &run)?;
        let root = world.dir.path().to_path_buf();
        let sha: String =
            <sha2::Sha256 as sha2::Digest>::digest(std::fs::read(root.join("bin/claude"))?)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
        let snap = Snapshot {
            root,
            registration: json!({
                "snapshot_id": "low25-fix1-e2e",
                "agents": {
                    "claude": {
                        "launcher_relpath": "bin/claude",
                        "implementation_relpath": "bin/claude",
                        "launcher_sha256": sha,
                        "implementation_sha256": sha,
                        "version_line": "2.1.318 (Claude Code)"
                    }
                },
                "node": {"relpath": "tools/python3"}
            }),
        };
        let followed = Followed {
            attempt: attempt.clone(),
            role: "developer".into(),
            agent: "claude".into(),
            ..Followed::default()
        };
        let scope = AttemptScope {
            run_id: &run,
            agent: "claude",
            default_family: Family::Claude,
            reply: "HOH_SAMPLE_OK",
            files: &[("echo hoh", "hoh")],
            result_file: None,
            cancel: None,
            order: CancelOrder::default(),
            fault_cancel: None,
        };
        let clean = attempt_checks(
            &project,
            &manifest,
            &snap,
            &activities,
            &followed,
            None,
            &scope,
        )?;
        let clean_native = s2d1_fix2_check(&clean.checks, "native_session").unwrap().1;

        // Apply the reviewer's exact head-e2e-mismatch.log recipe to an in-memory clone of sources.
        let mut sources = clean.sources.clone();
        let bytes = &mut sources[0].2;
        let frames = bytes
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok());
        let init: Vec<Value> = frames
            .filter(|f| f["type"] == "system" && f["subtype"] == "init")
            .collect();
        assert_eq!(init.len(), 1);
        let sid = init[0]["session_id"].as_str().unwrap().as_bytes();
        assert!(sid.len() > 1 && sid.is_ascii());
        assert!(
            sessions
                .iter()
                .any(|s| s["agent"] == "claude" && s["session_id"] == init[0]["session_id"])
        );
        let mut replaced = 0usize;
        for i in 0..=bytes.len() - sid.len() {
            if &bytes[i..i + sid.len()] == sid {
                bytes[i] = if sid[0] == b'a' { b'b' } else { b'a' };
                replaced += 1;
            }
        }
        assert!(replaced > 0);
        assert!(!bytes.windows(sid.len()).any(|s| s == sid));
        let pos = bytes.iter().rposition(|b| *b == b'}').unwrap();
        let suffix = format!(",\"diagnostic\":{}", init[0]["session_id"]);
        bytes.splice(pos..pos, suffix.bytes());
        let rows: Vec<Value> = bytes
            .split(|b| *b == b'\n')
            .filter(|b| !b.is_empty())
            .map(|line| serde_json::from_slice::<Value>(line).unwrap())
            .collect();
        let changed = rows
            .iter()
            .find(|f| f["type"] == "system" && f["subtype"] == "init")
            .unwrap();
        assert_ne!(changed["session_id"], init[0]["session_id"]);
        assert!(
            rows.iter()
                .all(|f| f["session_id"] != init[0]["session_id"])
        );
        assert_eq!(rows.last().unwrap()["diagnostic"], init[0]["session_id"]);

        let forged = judge_attempt(
            &project,
            &manifest,
            &snap,
            &activities,
            &followed,
            None,
            &scope,
            (clean.parts.clone(), sources),
        )?;
        let forged_native = s2d1_fix2_check(&forged.checks, "native_session").unwrap().1;

        host.shutdown().await;
        world.stop_fakes()?;

        assert_eq!(
            clean_native,
            Ok(()),
            "unmodified scripted Claude replay must pass native_session"
        );
        let err = forged_native.expect_err(
            "mismatched init with DB session_id only in diagnostic field must FAIL native_session",
        );
        assert!(
            err.contains("claude-stream-json-v1"),
            "mismatched init rejection must name family: {err}"
        );
        Ok(())
    }

    /// LOW25-R-104 (kills V5-detach-cancel): through the real aggregation entry `judge_check`,
    /// `observations.processes.user_config_derived` carries the cancel turn's attempt and pid and
    /// performs the raw-byte cross-round merge with normal turns (without reading back any lossily
    /// rendered `cancel.user_config_derived`).
    #[test]
    fn low25_fix1_r104_judge_check_merges_cancel_turn_k4a_into_verdict() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let project_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project_dir.path().join(".hoh")).unwrap();
        host_io::exec(
            project_dir.path(),
            "CREATE TABLE tasks (task_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, role TEXT NOT NULL); \
             CREATE TABLE attempts (attempt_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, state TEXT, pid INTEGER, failure_reason TEXT, cancel_requested INTEGER, agent TEXT); \
             CREATE TABLE events (seq INTEGER PRIMARY KEY, run_id TEXT NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL); \
             CREATE TABLE role_bindings (run_id TEXT NOT NULL, role TEXT NOT NULL, state TEXT, blocked_reason TEXT, missing_json TEXT);",
        )
        .unwrap();

        let files_dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(files_dir.path()).unwrap();
        let raw_path = root.join(OsStr::from_bytes(b"helper-\xff.so"));
        let utf_path = root.join("helper-\u{FFFD}.so");
        for path in [&raw_path, &utf_path] {
            std::fs::write(path, b"identical helper bytes").unwrap();
        }
        let raw_img = judge::Mapped::new(raw_path, false);
        let utf_img = judge::Mapped::new(utf_path, false);
        let sha = observe::image_sha256(&raw_img);
        assert_eq!(sha, observe::image_sha256(&utf_img));

        let make_obs = |image: judge::Mapped, pid: u32| {
            let mut obs = Observation::default();
            obs.images.insert(
                (image, "K4a".to_owned()),
                (sha.clone(), Some(root.clone()), vec![pid]),
            );
            obs.procs.insert(
                pid,
                observe::Proc {
                    ppid: 1,
                    chain: vec![pid],
                    argv0: vec![format!("p-{pid}")],
                },
            );
            obs
        };

        let mut watch = Watch {
            run_state: "SETTLED".into(),
            ..Watch::default()
        };
        watch.followed.insert(
            "norm-1".into(),
            Followed {
                attempt: "norm-1".into(),
                role: "developer".into(),
                agent: "claude".into(),
                observation: make_obs(raw_img.clone(), 101),
                ..Followed::default()
            },
        );
        let snap = Snapshot {
            root: PathBuf::from("/s/snap-1"),
            registration: Value::Null,
        };
        let markers = Markers::new().unwrap();
        let blobs = BTreeMap::new();
        let logins = BTreeMap::new();
        let after = BTreeMap::new();

        let run_judge_check = |cancel_attempt: &str, cancel_obs: Observation| {
            let raw_out = tempfile::tempdir().unwrap();
            let cancel_turn = CancelObserved {
                facts: vec![turn::TurnFacts::new(
                    "cancel",
                    "claude",
                    Family::Claude,
                    Probe::LoggedIn,
                )],
                record: json!({"user_config_derived": [{"stale": true}]}),
                rows: CancelRows::default(),
            };
            judge_check(
                project_dir.path(),
                raw_out.path(),
                &snap,
                &markers,
                &blobs,
                &logins,
                "R-k4a",
                &watch,
                json!([]),
                &after,
                cancel_turn,
                Some((cancel_attempt.to_owned(), cancel_obs)),
                None,
                &[],
                json!({}),
            )
            .unwrap()
        };

        // 1. Cancel turn with U+FFFD twin stays a distinct record carrying the cancel turn's attempt and pid.
        let split = run_judge_check("cancel-1", make_obs(utf_img, 202));
        assert!(
            split["observations"]["cancel"]
                .get("user_config_derived")
                .is_none(),
            "judge_check must strip lossy user_config_derived from cancel record: {split:#}"
        );
        let rows = split["observations"]["processes"]["user_config_derived"]["claude"]
            .as_array()
            .unwrap();
        assert_eq!(
            rows.len(),
            2,
            "judge_check must include cancel turn's distinct K4a record: {split:#}"
        );
        let mut pairs: Vec<Vec<(String, u64)>> = rows
            .iter()
            .map(|r| {
                r["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        (
                            p["attempt"].as_str().unwrap().to_owned(),
                            p["pid"].as_u64().unwrap(),
                        )
                    })
                    .collect()
            })
            .collect();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                vec![("cancel-1".to_owned(), 202)],
                vec![("norm-1".to_owned(), 101)],
            ],
            "{split:#}"
        );

        // 2. Cancel turn with the exact same raw-0xFF path merges cross-round with the normal turn.
        let combined = run_judge_check("cancel-2", make_obs(raw_img, 203));
        let rows = combined["observations"]["processes"]["user_config_derived"]["claude"]
            .as_array()
            .unwrap();
        assert_eq!(
            rows.len(),
            1,
            "judge_check must merge same raw-0xFF path across normal and cancel rounds: {combined:#}"
        );
        let mut procs: Vec<(String, u64)> = rows[0]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["attempt"].as_str().unwrap().to_owned(),
                    p["pid"].as_u64().unwrap(),
                )
            })
            .collect();
        procs.sort();
        assert_eq!(
            procs,
            vec![("cancel-2".to_owned(), 203), ("norm-1".to_owned(), 101)],
            "{combined:#}"
        );
    }
}
