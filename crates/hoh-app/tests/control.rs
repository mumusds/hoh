//! Pause and cancel apart from the scheduler, on an in-process host with real agent processes (REQ-043,
//! docs/adr/ADR-021.md decisions 7-9): TEST-043-01 (a pause waits for its safe point, a resume reconciles first),
//! TEST-043-02 (a cancel escalates, records the workspace and only then is CANCELLED) and TEST-043-04 (both with the
//! Commander down).

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;
mod pty;
mod world;
use common::{IN_SCOPE, in_delegated_scope};

use hoh_app::host::{Host, HostConfig};
use hoh_core::decision::Context;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

fn config(project: &Path) -> HostConfig {
    let mut config = HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(probe());
    config.jitter_seed = Some(0x0043_0001);
    // The /proc mode's tests stay in it whatever cgroup they run in; the cgroup mode's run in a delegated scope
    // (M2T06R-452).
    if std::env::var_os(IN_SCOPE).is_none() {
        config.hooks = Arc::new(ProcOnly);
    }
    config
}

/// A host that does not use a delegated cgroup even if it is in one (CR-006: a test's hook): its attempts are tracked by
/// the /proc scan.
#[derive(Debug)]
struct ProcOnly;

impl hoh_app::host::HostHooks for ProcOnly {
    fn cgroups_allowed(&self) -> bool {
        false
    }
}

/// Start a host in a project another host of this process just let go. A process that spawns children (a parallel
/// test's agents, or the WAL self-test's probe) shares every open file with each child until it execs, so a lock just
/// released can still be held for that instant: a refusal (69) is tried again for a moment (as tests/host.rs does).
async fn start_when_free(
    config: hoh_app::host::HostConfig,
) -> Result<hoh_app::host::Host, hoh_app::host::StartError> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match hoh_app::host::Host::start(config.clone()).await {
            Err(e) if e.exit_code == 69 && std::time::Instant::now() < end => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

fn python(db: &Path, script: &str, stdin: &str) -> R<String> {
    use std::io::Write as _;
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(db)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(stdin.as_bytes())?;
    // A bound of its own (CIR-502): a query that hangs fails here, not at the suite's bound.
    let out = common::output_within(child, Duration::from_secs(60))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn db(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

fn seed(project: &Path, sql: &str) -> R {
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); \
                  p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
                  c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()";
    python(&db(project), script, sql).map(drop)
}

fn query(project: &Path, sql: &str) -> R<String> {
    Ok(python(
        &db(project),
        "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print('' if r is None or r[0] is None else r[0])",
        sql,
    )?
    .trim()
    .to_owned())
}

/// Wait until `sql` gives `want`, or fail after `limit`.
async fn until(project: &Path, sql: &str, want: &str, limit: Duration) -> R {
    let end = Instant::now() + limit;
    loop {
        let got = query(project, sql)?;
        if got == want {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("{sql}: {got:?}, not {want:?} after {limit:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// POST a command to the host over its TCP port; the status and the JSON body.
async fn command(host: &Host, body: &Value) -> R<(u16, Value)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let body = body.to_string();
    let request = format!(
        "POST /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
        port = host.port,
        token = host.token,
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok((status, serde_json::from_str(body)?))
}

/// GET `path` of the host over its TCP port; the status and the JSON body.
async fn get(host: &Host, path: &str) -> R<(u16, Value)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n\r\n",
        port = host.port,
        token = host.token,
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok((status, serde_json::from_str(body)?))
}

/// A control command `kind` (its id and key `key`) for run R at its current revision, and again at the revision the
/// host names while it answers STALE_REVISION (its runner moves R on meanwhile: a round's dispatch, the pace;
/// [`common::fresh`]): the last answer.
async fn control(host: &Host, project: &Path, kind: &str, key: &str) -> R<(u16, Value)> {
    let revision: i64 = query(project, "SELECT revision FROM runs WHERE run_id = 'R'")?.parse()?;
    common::fresh(json!(revision), |revision| {
        let body = json!({
            "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": key,
            "expected_revision": revision, "kind": kind, "run_id": "R", "payload": {"reason": key},
        });
        async move { command(host, &body).await }
    })
    .await
}

fn context() -> Context {
    let caps = ["structured_events", "command_exec"].map(str::to_owned);
    Context {
        required_capabilities: [("developer".to_owned(), caps.iter().cloned().collect())].into(),
        ..Context::default()
    }
}

/// Run R RUNNING with writer tasks T1, T2, T3 READY (one writer slot: T1 runs first, the others wait), a developer
/// bound to a session with the developer's capabilities, and candidate C1 VERIFYING.
const WORLD: &str = "
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', :p, printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', :p, 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{\"structured_events\": true, \"command_exec\": true}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
  ('T1', 'R', 's1', 'READY', 1, 'developer', 1, 1, 1),
  ('T2', 'R', 's1', 'READY', 1, 'developer', 1, 2, 1),
  ('T3', 'R', 's1', 'READY', 1, 'developer', 1, 3, 1);
INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256,
  source_path, state, created_at) VALUES
  ('C1', 'R', printf('%040d', 1), printf('%040d', 2), printf('%064d', 3), printf('%064d', 4), printf('%064d', 5),
   '/repo', 'VERIFYING', '2026-11-07T00:00:00Z');
";

/// Runs each task's script as an agent, the leader of its own process group held at its start gate (as the
/// substrate starts agents). It records each native cancel and each call for the Commander, which is down: a
/// delivery or a start for role `commander` fails.
#[derive(Debug)]
struct Agents {
    scripts: BTreeMap<String, String>,
    leaders: Arc<Mutex<Vec<(u32, String)>>>,
    native: Arc<Mutex<Vec<String>>>,
    commander: Arc<AtomicUsize>,
}

impl Agents {
    fn new(scripts: &[(&str, &str)]) -> Agents {
        Agents {
            scripts: scripts
                .iter()
                .map(|(t, s)| ((*t).to_owned(), (*s).to_owned()))
                .collect(),
            leaders: Arc::new(Mutex::new(Vec::new())),
            native: Arc::new(Mutex::new(Vec::new())),
            commander: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl hoh_app::host::Executor for Agents {
    fn deliver(
        &self,
        work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (answer, ack) = tokio::sync::oneshot::channel();
        if work.role == "commander" {
            self.commander.fetch_add(1, Ordering::SeqCst);
            let _ = answer.send(Err("the Commander is down".to_owned()));
        } else {
            let _ = answer.send(Ok(()));
        }
        ack
    }

    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        if work.role == "commander" {
            self.commander.fetch_add(1, Ordering::SeqCst);
            return Err("the Commander is down".to_owned().into());
        }
        let script = self
            .scripts
            .get(&work.task_id)
            .cloned()
            .unwrap_or_else(|| "sleep 60".to_owned());
        let mut child = Command::new("sh")
            .args([
                "-c",
                &format!("read -r go; [ \"$go\" = go ] || exit 0; {script}"),
            ])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        // Its own child, not reaped yet: the start time read now is its own (ADR-022 decision 10).
        let Some(start) = hoh_agents::identity::start_id(pid).ok().flatten() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("no start time for {pid}").into());
        };
        if let Ok(mut leaders) = self.leaders.lock() {
            leaders.push((pid, start));
        }
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended: reaping(child),
            prompt: None,
            ran: None,
        })
    }

    fn cancel(&self, work: &hoh_app::host::Work) -> bool {
        // The agent's native interrupt: these agents ignore it.
        if let Ok(mut native) = self.native.lock() {
            native.push(work.attempt_id.clone());
        }
        true
    }
}

/// The executor's end of an agent's process, in the substrate's order: the leader's exit seen without reaping it, a
/// SIGKILL to its group while the zombie holds the group's number, the leader reaped, then up to 5 s for the group
/// to be empty.
fn reaping(
    mut child: std::process::Child,
) -> tokio::sync::oneshot::Receiver<hoh_app::host::Outcome> {
    let (end, ended) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let pid = child.id();
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw);
        if let Some(raw) = raw {
            let _ = rustix::process::waitid(
                rustix::process::WaitId::Pid(raw),
                rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
            );
            let _ = rustix::process::kill_process_group(raw, rustix::process::Signal::KILL);
        }
        let status = child.wait();
        let until = Instant::now() + Duration::from_secs(5);
        let mut group_gone = hoh_agents::identity::group_empty(pid);
        while !group_gone && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            group_gone = hoh_agents::identity::group_empty(pid);
        }
        let _ = end.send(hoh_app::host::Outcome {
            success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
            detail: format!("{status:?}"),
            group_gone,
            class: hoh_core::retry::FailureClass::Transient { retry_after: None },
            observed: Default::default(),
            unknown_effect: false,
            retry_at: None,
        });
    });
    ended
}

/// Kills the agents' groups when dropped, however the test ends, each only while its leader is still the process
/// started (its pid and start time, read while it was the executor's unreaped child): identity::find holds it by a
/// pidfd and checks its start time, Found::kill signals the group only right after a look that shows it held. A leader
/// reaped meanwhile, whose number the kernel may have handed out again, gets nothing (ADR-022 decision 10); what its
/// group still holds is ended by the test's own records ([`common::Recorded`]).
struct Leaders(Arc<Mutex<Vec<(u32, String)>>>);

impl Drop for Leaders {
    fn drop(&mut self) {
        end_leaders(&self.0);
    }
}

/// SIGKILL to the group of each leader in `leaders` still the process started ([`Leaders`]), then until each has ended
/// (at most 10 s): a leader creates processes and registers them, so it is ended before the records are read
/// ([`common::Recorded`], declared before it so it is dropped after it; CIRF-02).
fn end_leaders(leaders: &Mutex<Vec<(u32, String)>>) {
    let leaders = leaders.lock().map(|l| l.clone()).unwrap_or_default();
    for (pid, start) in &leaders {
        common::end_group_of(*pid, start);
    }
    common::until_ended(&leaders);
}

/// A project with a host database (made by a first start) and the world seeded; the host started with `agents`.
async fn host(dir: &Path, agents: &Arc<Agents>) -> R<(PathBuf, Host)> {
    host_with(dir, agents, None).await
}

/// [`host`] whose clock is `clock` (the product's when none).
async fn host_with(
    dir: &Path,
    agents: &Arc<Agents>,
    clock: Option<Arc<TestClock>>,
) -> R<(PathBuf, Host)> {
    host_seeded(dir, agents, clock, "").await
}

/// [`host_with`] with `more` seeded after [`WORLD`].
async fn host_seeded(
    dir: &Path,
    agents: &Arc<Agents>,
    clock: Option<Arc<TestClock>>,
    more: &str,
) -> R<(PathBuf, Host)> {
    let project = dir.join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, &format!("{WORLD}{more}"))?;
    let mut config = config(&project);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    if let Some(clock) = clock {
        config.clock = hoh_app::host::HostClock(clock);
    }
    Ok((project.clone(), start_when_free(config).await?))
}

/// A host clock the test moves (CR-006 F2: a clock test code injects; the product uses the system's): the cancel's
/// steps (its native interrupt at once, SIGTERM a grace later, SIGKILL another later) are taken when this clock passes
/// them, so a test can have its scenario established before the step that could end it (ADR-022 decision 10, v2;
/// CIR-602). It stands still between moves.
#[derive(Debug)]
struct TestClock(std::sync::Mutex<(std::time::SystemTime, Option<Instant>)>);

impl TestClock {
    fn new() -> TestClock {
        TestClock(std::sync::Mutex::new((std::time::SystemTime::now(), None)))
    }

    fn advance(&self, by: Duration) {
        if let Ok(mut now) = self.0.lock() {
            now.0 += by;
        }
    }

    /// From now on it runs, an hour ahead: every step still to come is due at once and the passes end, however the
    /// test leaves (a failure included: CIR-703).
    fn release(&self) {
        if let Ok(mut now) = self.0.lock()
            && now.1.is_none()
        {
            now.0 += Duration::from_secs(3600);
            now.1 = Some(Instant::now());
        }
    }
}

impl hoh_core::delivery::Clock for TestClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.lock().map_or_else(
            |_| std::time::SystemTime::now(),
            |now| now.0 + now.1.map_or(Duration::ZERO, |at| at.elapsed()),
        )
    }
}

/// Releases its clock when dropped, whatever ends the test.
struct Released(Arc<TestClock>);

impl Drop for Released {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// A child of the test killed and reaped when dropped (its own unreaped child: no number is signalled).
struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn seq(project: &Path, sql: &str) -> R<i64> {
    let text = query(project, sql)?;
    text.parse()
        .map_err(|e| format!("{sql}: {text:?}: {e}").into())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_043_01_a_pause_waits_for_t1_to_end_dispatches_nothing_and_a_resume_reconciles_before_t2()
-> R {
    // AC-043-01: T1 runs 8 s; PauseRun at 2 s, ResumeRun at 12 s.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[
        ("T1", "sleep 8"),
        ("T2", "sleep 30"),
        ("T3", "sleep 30"),
    ]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (status, _) = control(&host, &project, "PauseRun", "pause").await?;
    assert_eq!(status, 202);
    assert_eq!(
        query(
            &project,
            "SELECT state || ' ' || resume_state FROM runs WHERE run_id = 'R'"
        )?,
        "PAUSE_REQUESTED RUNNING"
    );
    let dispatched = || query(&project, "SELECT count(*) FROM attempts");
    assert_eq!(dispatched()?, "1");
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "PAUSED",
        Duration::from_secs(15),
    )
    .await?;
    // T1 was not interrupted: it ran its 8 s and SETTLED, and only then was the run PAUSED.
    assert_eq!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "SETTLED"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        seq(
            &project,
            "SELECT count(*) FROM events WHERE kind LIKE 'cancel.%'"
        )?,
        0,
        "no signal went"
    );
    // Nor its native interrupt (M2T06R-50: these agents ignore one, so only the record shows it).
    let interrupted = || agents.native.lock().map(|n| n.clone()).unwrap_or_default();
    assert_eq!(interrupted(), Vec::<String>::new(), "T1 was interrupted");
    tokio::time::sleep(Duration::from_secs(12).saturating_sub(started.elapsed())).await;
    assert_eq!(dispatched()?, "1", "no dispatch from 2 s to 12 s");
    assert_eq!(interrupted(), Vec::<String>::new(), "T1 was interrupted");
    let (status, _) = control(&host, &project, "ResumeRun", "resume").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT count(*) FROM attempts WHERE task_id = 'T2'",
        "1",
        Duration::from_secs(10),
    )
    .await?;
    let reconciled = seq(
        &project,
        "SELECT seq FROM events WHERE kind = 'reconcile.run'",
    )?;
    let t2 = seq(
        &project,
        "SELECT event_seq FROM outbox WHERE json_extract(payload_json, '$.kind') = 'dispatch' \
         AND json_extract(payload_json, '$.task_id') = 'T2'",
    )?;
    assert!(
        reconciled < t2,
        "reconcile {reconciled}, T2's dispatch {t2}"
    );
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM attempts WHERE task_id = 'T1'"
        )?,
        "1"
    );
    host.shutdown().await;
    Ok(())
}

/// The agent of TEST-043-02: a child and a grandchild in its group; the leader itself ignores SIGTERM and lives on
/// (its own sleeps, also in the group, die of it) until SIGKILL.
const STUBBORN: &str = "trap '' TERM; sh -c 'sleep 60 & wait' & while :; do sleep 1; done";

fn git(project: &Path, args: &[&str]) -> R<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(project)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_043_02_a_cancel_escalates_records_the_workspace_and_only_then_is_cancelled() -> R {
    // AC-043-02: the agent's child and grandchild share its group and one of them ignores SIGTERM; the workspace has an
    // uncommitted change and an untracked file.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", STUBBORN)]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    git(&project, &["init", "-q"])?;
    std::fs::write(project.join("a.txt"), "one\n")?;
    std::fs::write(project.join(".gitignore"), ".hoh/\n")?;
    git(&project, &["add", "a.txt", ".gitignore"])?;
    git(&project, &["commit", "-q", "-m", "first"])?;
    std::fs::write(project.join("a.txt"), "two\n")?;
    std::fs::write(project.join("untracked.txt"), "new\n")?;
    let (project, host) = host(dir.path(), &agents).await?;
    let before = (
        git(&project, &["status", "--porcelain", "-uall"])?,
        git(&project, &["rev-parse", "HEAD"])?,
        std::fs::read(project.join(".git/index"))?,
    );
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    let asked = Instant::now();
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    assert_eq!(
        query(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
        "CANCEL_REQUESTED"
    );
    // Shown as CANCELLING by getRun and listRuns (REQ-043 behaviour 3, M2T06R-59).
    let (status, run) = get(&host, "/v1/runs/R").await?;
    assert_eq!(
        (
            status,
            run["state"].as_str(),
            run["projection"]["label"].as_str()
        ),
        (200, Some("CANCEL_REQUESTED"), Some("CANCELLING"))
    );
    let (status, page) = get(&host, "/v1/runs").await?;
    assert_eq!(
        (
            status,
            page["items"][0]["run_id"].as_str(),
            page["items"][0]["label"].as_str()
        ),
        (200, Some("R"), Some("CANCELLING"))
    );
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    let took = asked.elapsed();
    assert!(took <= Duration::from_secs(17), "{took:?}");
    // In order: requested, the native interrupt, SIGTERM, SIGKILL, the group reaped, the workspace, CANCELLED.
    let at = |kind: &str| {
        seq(
            &project,
            &format!("SELECT min(seq) FROM events WHERE kind = '{kind}'"),
        )
    };
    let order = [
        "run.cancel_requested",
        "cancel.native_cancel",
        "cancel.sigterm",
        "cancel.sigkill",
        "cancel.reaped",
        "cancel.workspace",
        "run.cancelled",
    ]
    .map(|k| at(k).map(|s| (s, k)));
    let order: Vec<(i64, &str)> = order.into_iter().collect::<Result<_, _>>()?;
    assert!(order.windows(2).all(|w| w[0].0 < w[1].0), "{order:?}");
    // Nothing of the group is left, zombies included, and the agent's own interrupt was asked first.
    assert!(hoh_agents::identity::group_empty(leader));
    assert_eq!(agents.native.lock().map(|n| n.len()).unwrap_or(0), 1);
    // The workspace is as it was: nothing reset, cleaned or removed; its record names it.
    let after = (
        git(&project, &["status", "--porcelain", "-uall"])?,
        git(&project, &["rev-parse", "HEAD"])?,
        std::fs::read(project.join(".git/index"))?,
    );
    assert_eq!(after, before);
    let record: Value = serde_json::from_str(&query(
        &project,
        "SELECT payload_json FROM events WHERE kind = 'cancel.workspace'",
    )?)?;
    assert_eq!(record["head"], json!(before.1.trim()));
    assert!(
        record["diff_sha256"]
            .as_str()
            .is_some_and(|h| h.len() == 64),
        "{record}"
    );
    assert_eq!(
        record["logs"][0]["attempt_id"],
        json!(query(&project, "SELECT attempt_id FROM attempts")?)
    );
    // REQ-019 behaviour 6 (docs/adr/ADR-024.md decision 9): T1's attempt held the writer lease, which went only with its
    // own record, written in its pass's end after the pass's steps (M2T17FR-51); that pass was the step's last, so the
    // run's record is the same.
    let attempt: Value = serde_json::from_str(&query(
        &project,
        "SELECT payload_json FROM events WHERE kind = 'attempt.workspace'",
    )?)?;
    assert_eq!(attempt["to"], json!("CANCELLED"), "{attempt}");
    for field in [
        "head",
        "head_tree",
        "diff_sha256",
        "untracked_sha256",
        "status_sha256",
        "workspace_sha256",
    ] {
        assert_eq!(
            attempt["workspace"][field], record[field],
            "{field}: {attempt} {record}"
        );
    }
    assert!(at("cancel.reaped")? < at("attempt.workspace")?);
    assert!(at("attempt.workspace")? < at("cancel.workspace")?);
    // The unfinished candidate is not marked verified; the tasks are CANCELLED.
    assert_eq!(
        query(
            &project,
            "SELECT state FROM candidates WHERE candidate_id = 'C1'"
        )?,
        "VERIFYING"
    );
    assert_eq!(
        query(&project, "SELECT group_concat(DISTINCT state) FROM tasks")?,
        "CANCELLED"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_043_04_pause_and_cancel_take_effect_with_the_commander_down() -> R {
    // AC-043-04: the Commander fails at its start; a pause and then a cancel are accepted and reach PAUSED and
    // CANCELLED, and the Commander is never called. R is supervised (its Commander bound, docs/adr/ADR-025.md decision
    // 10): its supervisor takes in the pause's and the cancel's events and none of them wakes it.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 3")]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host_seeded(
        dir.path(),
        &agents,
        None,
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc', 'codex', 'commander', '1', '{}');
         INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
           ('R', 'commander', 'codex', 'sc', 1, 1, '2026-11-07T00:00:00Z');",
    )
    .await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let (status, _) = control(&host, &project, "PauseRun", "pause").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "PAUSED",
        Duration::from_secs(15),
    )
    .await?;
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(15),
    )
    .await?;
    assert_eq!(agents.commander.load(Ordering::SeqCst), 0);
    // Its supervisor took in the run's events past the cancel's and woke nothing.
    let cancelled: i64 = query(
        &project,
        "SELECT max(seq) FROM events WHERE run_id = 'R' AND kind = 'run.cancel_requested'",
    )?
    .parse()?;
    until_at_least(
        &project,
        "SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = 'R'",
        cancelled,
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM events WHERE kind = 'supervisor.woken'"
        )?,
        "0"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_whose_supervisor_step_fails_holds_up_no_other_run() -> R {
    // M2T08R-51 (docs/adr/ADR-025.md v13 decision 5): a supervisor step that fails is isolated to its run: run X, older
    // than R, has a trigger its step cannot read, so each of its steps fails; R's task is still dispatched and runs.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 3")]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host_seeded(
        dir.path(),
        &agents,
        None,
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
           ('X', :p, 's1', 'RUNNING', 'AUTO', 1, '2026-11-06T00:00:00Z');
         INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sx', 'codex', 'commander', '1', '{}');
         INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
           ('X', 'commander', 'codex', 'sx', 1, 1, '2026-11-06T00:00:00Z');
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, spec_id, severity, event_seqs_json, first_seq,
           last_seq, due_at, state, created_at) VALUES
           ('X/trigger/1', 'X', 'fp', 's1', 'high', '[\"unreadable\"]', 1, 1, '2000-01-01T00:00:00.000Z', 'PENDING',
            '2000-01-01T00:00:00.000Z');",
    )
    .await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(
        query(
            &project,
            "SELECT state FROM supervisor_triggers WHERE trigger_id = 'X/trigger/1'"
        )?,
        "PENDING"
    );
    // Its failure is in X's events once (M2T08R-152), however many ticks failed meanwhile.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        query(
            &project,
            "SELECT count(*) || ' ' || max(json_extract(payload_json, '$.error') LIKE '%event_seqs_json%') FROM events \
             WHERE run_id = 'X' AND kind = 'supervisor.step_failed'"
        )?,
        "1 1"
    );
    host.shutdown().await;
    Ok(())
}

/// Wait until `sql` gives a number at least `least`, for at most `limit`.
async fn until_at_least(project: &Path, sql: &str, least: i64, limit: Duration) -> R {
    let end = Instant::now() + limit;
    loop {
        let got = query(project, sql)?;
        if got.parse::<i64>().is_ok_and(|n| n >= least) {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("{sql}: {got:?}, not at least {least}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_also_ends_a_descendant_that_left_the_agents_process_group() -> R {
    // REQ-043 decision 3 (docs/adr/ADR-021.md decision 8d), no TEST id: a group signal misses a descendant that took a
    // session of its own (setsid); found under the leader and pinned by a pidfd, it is signalled too, and the run is
    // CANCELLED only once it is gone.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let escaped = dir.path().join("escaped.pid");
    // The descendant writes its own number once it is in its session of its own: `$!` is known before the child has
    // called setsid(), so a test reading its group then could see the leader's (ADR-022 decision 10, convention v2;
    // CI run 42779925036). setsid(1) does not fork here (the child leads no group) and exec keeps the number.
    let script = format!(
        "setsid sh -c 'echo $$ > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; exec sleep 60' _ {} & sleep 60",
        escaped.display()
    );
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(10);
    let pid: u32 = loop {
        if let Ok(text) = std::fs::read_to_string(&escaped)
            && let Ok(pid) = text.trim().parse()
        {
            break pid;
        }
        if Instant::now() > end {
            return Err("the descendant did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // It left the agent's group and session; its start time names it for the end's check.
    let start = hoh_agents::identity::start_id(pid)?.ok_or("the descendant is gone already")?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    let fields: Vec<&str> = stat.rsplit_once(") ").ok_or("stat")?.1.split(' ').collect();
    let (pgrp, session): (u32, u32) = (
        fields.get(2).ok_or("pgrp")?.parse()?,
        fields.get(3).ok_or("session")?.parse()?,
    );
    assert_ne!(pgrp, leader);
    assert_ne!(session, leader);
    // It is stopped however the test ends (M2T06R-62).
    let _marked = Marked(query(
        &project,
        "SELECT p.project_id || '/' || a.attempt_id FROM projects p, attempts a WHERE a.task_id = 'T1'",
    )?);
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    // Gone, or at most a zombie (or one being reaped) its new parent has not reaped yet; a look that cannot tell fails.
    assert!(ended(pid, Some(&start))?, "the escaped descendant lives");
    host.shutdown().await;
    Ok(())
}

/// Whether process `pid` has ended, by `identity::ended` (ADR-022 decision 10, convention v2): a look that cannot tell
/// is an error, never "ended" (M2T07R-1203).
fn ended(pid: u32, start: Option<&str>) -> R<bool> {
    Ok(hoh_agents::identity::ended(pid, start)?)
}

/// The processes whose environment carries the marker `attempt` (`<project id>/<attempt id>`) and that have not ended
/// (zombies and tasks being reaped left out). The listing of /proc failing is an error, never "none" (M2T07R-1150's
/// class); an entry whose environment cannot be read is left out (another user's, or gone); one whose end cannot be
/// told is counted as living, so that "nothing left" fails rather than passes.
fn marked(attempt: &str) -> R<Vec<u32>> {
    let marker = format!("{}={attempt}", hoh_app::host::ATTEMPT_ENV).into_bytes();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let carries = std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|env| env.split(|b| *b == 0).any(|e| e == marker.as_slice()));
        if carries && !hoh_agents::identity::ended(pid, None).unwrap_or(false) {
            found.push(pid);
        }
    }
    Ok(found)
}

/// SIGKILLs every live process of an attempt's marker when dropped, however the test ends.
struct Marked(String);

impl Drop for Marked {
    fn drop(&mut self) {
        for pid in marked(&self.0).unwrap_or_default() {
            if let Some(pid) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
    }
}

/// A writer for `file`: `/usr/bin/python3 <script> <file> <mark>`. It first writes `established <pid> <sid> <ms>
/// <handled|ignored> <start>` to its mark ([`established_mark`]), one write, then `unblocking <ms>` the moment before it
/// unblocks SIGTERM (CIR-802), which the
/// processes of its creation hold blocked when the leader stand-in ([`leader`]) made it (W's writer inherits SIGTERM
/// ignored instead, as do the writers the shell helpers below start with `trap ''`): the product's SIGTERM,
/// sent before or after, reaches it only once its evidence is written. Unless it inherited SIGTERM ignored, it records
/// the SIGTERM it gets (`term <ms>`, by the wall clock, as `<ms>` above) and exits: when and whether the product
/// signalled it is its own record, not a file's time (CIR-601). Then it appends to `file` every 50 ms for 120 s by the
/// clock (longer than any wait of these tests, so only a signal ends it in time) and starts no process of its own (a
/// signal to a child must not hasten its end). No quote, no `$`: it is put inside other scripts' quotes.
fn writer(file: &Path) -> R<String> {
    // The file exists before the writer: one stopped before its first write leaves it empty (M2T06R-150).
    if !file.exists() {
        std::fs::write(file, b"")?;
    }
    let script = file.with_extension("py");
    std::fs::write(
        &script,
        r#"import os, signal, sys, time
target, mark = sys.argv[1:3]
ignored = signal.getsignal(signal.SIGTERM) == signal.SIG_IGN
def on_term(*_):
    with open(mark, 'a') as f:
        f.write('term %d\n' % int(time.time() * 1000))
    os._exit(0)
if not ignored:
    signal.signal(signal.SIGTERM, on_term)
start = open('/proc/self/stat').read().rsplit(') ', 1)[1].split()[19]
with open(mark, 'a') as f:
    f.write('established %d %d %d %s %s\n' % (os.getpid(), os.getsid(0), int(time.time() * 1000),
                                             'ignored' if ignored else 'handled', start))
# The moment before the unblock, the point a promptness bound is measured from: nothing of the writer's own lies
# between this record and its `term` but the unblock (ADR-022 decision 10, the measuring point; CIR-802).
with open(mark, 'a') as f:
    f.write('unblocking %d\n' % int(time.time() * 1000))
signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})
end = time.monotonic() + 120
while time.monotonic() < end:
    with open(target, 'a') as f:
        f.write('x\n')
    time.sleep(0.05)
"#,
    )?;
    Ok(format!(
        "/usr/bin/python3 {} {} {}",
        script.display(),
        file.display(),
        established_mark(file).display()
    ))
}

/// Where the writer for `file` says it is established: its pid and its session.
fn established_mark(file: &Path) -> PathBuf {
    file.with_extension("established")
}

/// Where the leader stand-in says its SIGTERM is blocked, and where a test tells it to go on.
fn ready_mark(file: &Path) -> PathBuf {
    file.with_extension("ready")
}

fn go_mark(file: &Path) -> PathBuf {
    file.with_extension("go")
}

/// The test's spawner for `file`'s writer: started by the test, outside the attempt and without its marker, it waits
/// for the leader's request (the attempt's marker, written at its SIGTERM), then makes the writer in a session of its
/// own with that marker as its whole environment, SIGTERM blocked until the writer's evidence is written. No parent
/// chain leads from the attempt to that writer: only the marker scan can find it (CIR-701). Only its forked child
/// blocks SIGTERM, before its setsid and execve; the spawner itself takes SIGTERM as it comes. Its parent is the test
/// process, named by pid and start time on its command line: once its parent is not that one (the test ended, even
/// before the spawner first looked), it leaves, ending and reaping its own child first, whether it waits for the
/// request or for the child (CIR-851, CIRF-03). It registers the child (`proc <pid> <start>`, read while the child is
/// its own) before it lets the child go on, and a child never registered ends without doing anything, so the test's
/// [`common::Recorded`] names whatever the spawner made (CIR-800, CIRF-02).
fn spawner(file: &Path) -> R<Killed> {
    let script = file.with_extension("spawner.py");
    std::fs::write(
        &script,
        r#"import os, signal, sys, time
request, marker, parent, parent_start = sys.argv[1:5]
writer = sys.argv[5:]
def start_of(pid):
    return open('/proc/%d/stat' % pid).read().rsplit(') ', 1)[1].split()[19]
def parent_here():
    if os.getppid() != int(parent):
        return False
    try:
        return start_of(int(parent)) == parent_start
    except OSError:
        return False
while not os.path.exists(request):
    if not parent_here():
        sys.exit(0)
    time.sleep(0.01)
value = open(request).read()
held, release = os.pipe()
pid = os.fork()
if pid == 0:
    os.close(release)
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
    if os.read(held, 1) != b'x':
        os._exit(0)
    os.setsid()
    os.execve(writer[0], writer, {marker: value})
os.close(held)
with open(writer[-1], 'a') as f:
    f.write('proc %d %s\n' % (pid, start_of(pid)))
os.write(release, b'x')
os.close(release)
while os.waitpid(pid, os.WNOHANG) == (0, 0):
    if not parent_here():
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
        break
    time.sleep(0.01)
"#,
    )?;
    let request = PathBuf::from(format!("{}.spawn", go_mark(file).display()));
    let me = std::process::id();
    Ok(Killed(
        Command::new("/usr/bin/python3")
            .arg(&script)
            .arg(&request)
            .arg(hoh_app::host::ATTEMPT_ENV)
            .arg(me.to_string())
            .arg(common::start_of(me)?)
            .args(writer(file)?.split(' '))
            .spawn()?,
    ))
}

/// What the leader stand-in does with the writer (each one's scenario is its test's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leader {
    /// Orphans the writer in a session of its own at once (forked by a child that leads a new session and exits at
    /// once), then dies at SIGTERM.
    OrphansAtOnce,
    /// At SIGTERM has the test's spawner make the writer (the attempt's marker its only tie), then waits for SIGKILL
    /// (its SIGTERM held blocked).
    OrphansOnTermThenWaits,
    /// At SIGTERM has the test's spawner make the writer, then exits once the writer is established (20 ms after), so
    /// its group is empty while the writer lives.
    OrphansOnTermThenExits,
    /// Once told to go (the cancel accepted), starts the writer with an emptied environment in a session of its own as
    /// its own child (its pid in the pid file), then dies at SIGTERM: only the parent chain ties it to the attempt.
    StartsUnmarkedOnGo,
    /// Starts W with an emptied environment in a session of its own (W's pid in the pid file), W ignoring SIGTERM, then
    /// dies at SIGTERM; W starts the writer (ignoring SIGTERM too) once the leader is gone (its pipe's end of file):
    /// only the parent chain from W, pinned while the leader lived, finds it.
    StartsPinnedW,
}

/// The attempt's leader for `file`'s writer: the agent's shell execs a python stand-in in its place (the same process)
/// that blocks SIGTERM, writes its ready mark, then plays `what`; its pid file `pid_file` (for the scenarios that name
/// one). Its SIGTERM is taken with `sigwait` when its scenario acts on it, else unblocked when it should die at it; what
/// it creates inherits the blocked SIGTERM until the writer's evidence is written. The order of each scenario is made
/// by events (the go mark, the leader's end), never by a sleep measured against the product's steps (CIR-501).
fn leader(file: &Path, what: Leader, pid_file: Option<&Path>) -> R<String> {
    let writer = writer(file)?;
    let script = file.with_extension("leader.py");
    std::fs::write(
        &script,
        r#"import os, shlex, signal, sys, time
what, ready, go, pid_file = sys.argv[1:5]
writer = shlex.split(sys.argv[5])
marker = sys.argv[6]
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
# A scenario whose processes have no marker: the leader drops its own first (an exec, the same process, the blocked
# SIGTERM kept), so nothing it creates carries the marker for any instant, even before its own exec (CIR-600).
if what in ('StartsUnmarkedOnGo', 'StartsPinnedW') and marker in os.environ:
    env = {k: v for k, v in os.environ.items() if k != marker}
    os.execve(sys.executable, [sys.executable] + sys.argv, env)
def fork_registered():
    # A child registered by its parent (its pid and start time, read while it is the parent's own child, for the
    # test's Recorded guard) before it goes on; one its parent never registered ends without doing anything (CIR-800,
    # -801, -850; CIRF-02). 0 in the child, the child's pid in the parent.
    held, release = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(release)
        if os.read(held, 1) != b'x':
            os._exit(0)
        os.close(held)
        return 0
    os.close(held)
    start = open('/proc/%d/stat' % pid).read().rsplit(') ', 1)[1].split()[19]
    with open(writer[-1], 'a') as f:
        f.write('proc %d %s\n' % (pid, start))
    os.write(release, b'x')
    os.close(release)
    return pid
def recorded(kind):
    mark = writer[-1]
    while not (os.path.exists(mark) and any(l.startswith(kind + ' ') for l in open(mark))):
        time.sleep(0.02)
def established():
    recorded('established')
# Every process of a creation is forked here and execs nothing but the writer (or W): the blocked SIGTERM is never
# reset on the way, whatever the PATH holds (dash gives its foreground commands an empty mask: evidence
# ci-reliability-r7-dash).
def orphan():
    pid = fork_registered()
    if pid == 0:
        os.setsid()
        if fork_registered() == 0:
            os.execv(writer[0], writer)
        os._exit(0)
    os.waitpid(pid, 0)
def forever():
    while True:
        time.sleep(1)
if what == 'OrphansAtOnce':
    orphan()
if what == 'StartsPinnedW':
    r, w = os.pipe()
    os.set_inheritable(r, True)
    w_script = ("import os, signal, sys\n"
                "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
                "signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})\n"
                "start = open('/proc/self/stat').read().rsplit(') ', 1)[1].split()[19]\n"
                "open(sys.argv[-1], 'a').write('w %d %d %s\\n' % (os.getpid(), os.getsid(0), start))\n"
                "os.read(int(sys.argv[1]), 1)\n"
                "held, release = os.pipe()\n"
                "c = os.fork()\n"
                "if c == 0:\n"
                "    os.close(release)\n"
                "    if os.read(held, 1) != b'x':\n"
                "        os._exit(0)\n"
                "    os.execve(sys.argv[2], sys.argv[2:], {})\n"
                "os.close(held)\n"
                "s = open('/proc/%d/stat' % c).read().rsplit(') ', 1)[1].split()[19]\n"
                "open(sys.argv[-1], 'a').write('proc %d %s\\n' % (c, s))\n"
                "os.write(release, b'x')\n"
                "os.close(release)\n"
                "os.waitpid(c, 0)\n")
    pid = fork_registered()
    if pid == 0:
        os.close(w)
        os.setsid()
        os.execve(sys.executable, [sys.executable, '-c', w_script, str(r)] + writer, {})
    os.close(r)
    open(pid_file, 'w').write(str(pid))
    # W's own record, after its setsid and its SIGTERM ignored: only then may the leader be ended (CIR-702).
    recorded('w')
open(ready, 'w').close()
if what in ('OrphansOnTermThenWaits', 'OrphansOnTermThenExits'):
    signal.sigwait({signal.SIGTERM})
    # The writer comes from the test's spawner, outside the attempt (no parent chain to it ever): the leader hands it
    # the attempt's marker, the writer's only tie to the attempt, so only the marker scan finds it (CIR-701).
    with open(go + '.spawn.tmp', 'w') as f:
        f.write(os.environ[marker])
    os.rename(go + '.spawn.tmp', go + '.spawn')
    if what == 'OrphansOnTermThenExits':
        # Gone once the writer is: never before it, or the executor's group kill at the leader's end could end a
        # creation not yet out of the group (CIR-602).
        established()
        time.sleep(0.02)
        sys.exit(0)
    forever()
if what == 'StartsUnmarkedOnGo':
    while not os.path.exists(go):
        time.sleep(0.02)
    pid = fork_registered()
    if pid == 0:
        os.setsid()
        os.execve(writer[0], writer, {})
    open(pid_file, 'w').write(str(pid))
    # It dies at SIGTERM only once its writer is out of the group and established (CIR-602).
    established()
signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})
forever()
"#,
    )?;
    Ok(format!(
        "exec /usr/bin/python3 {} {what:?} {} {} {} '{writer}' {}",
        script.display(),
        ready_mark(file).display(),
        go_mark(file).display(),
        pid_file.map_or_else(|| "-".to_owned(), |p| p.display().to_string()),
        hoh_app::host::ATTEMPT_ENV,
    ))
}

/// The writer ignoring SIGTERM (only the SIGKILL step ends it, a grace later), orphaned in a session of its own: an
/// attempt that ended before it was gone is seen while it still writes (M2T06R-250).
fn stubborn_orphan_writer(file: &Path) -> R<String> {
    Ok(format!("(trap '' TERM; setsid {} &)", writer(file)?))
}

/// The runner's /proc for the termination proof replaced by a tree with a process it cannot read (CR-006: a test's
/// fault hook): no proof can be had.
#[derive(Debug)]
struct UnreadableProc(PathBuf);

impl hoh_app::host::HostHooks for UnreadableProc {
    fn proc_root(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }

    fn cgroups_allowed(&self) -> bool {
        false
    }
}

/// When a test's writer exists: before the cancel (the test's premise, so the cancel waits for the writer's evidence:
/// nothing of the product acts before the cancel), or once the cancel began (made by the test's spawner at the
/// leader's request at its SIGTERM, or by the leader once told to go after the cancel is accepted, or by W once the
/// leader is gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Created {
    BeforeTheCancel,
    /// Told to go once the cancel is accepted, and established before the SIGTERM step (the leader lives until it).
    OnceTheCancelIsAccepted,
    /// Made at the SIGTERM step or after it (by the test's spawner at the leader's request, or by W once the leader is
    /// gone).
    AtOrAfterTheSigterm,
}

/// How long a scenario's processes overlap a living group before the SIGTERM step: the product finds a process that
/// left the group by a scan of the group's parent chains, made every 100 ms while the group lives (RESCAN, host
/// processes.rs; ADR-021 decision 8d), so what exists by then was looked at ten times. A bound of the product's scan
/// period, stated, not a sleep measured against the cancel's steps (those come by the clock: CIR-650).
const SCANS: Duration = Duration::from_secs(1);

/// The lines of `file`'s writer record ([`established_mark`]): each kind with its numbers.
fn records(file: &Path) -> Vec<(String, Vec<u64>)> {
    std::fs::read_to_string(established_mark(file))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut words = l.split(' ');
            let kind = words.next()?.to_owned();
            Some((kind, words.filter_map(|w| w.parse().ok()).collect()))
        })
        .collect()
}

/// Wait (by the wall clock, at most 30 s) until `file`'s writer record has a `kind` line; else fail with `what`.
async fn recorded(file: &Path, kind: &str, what: &str) -> R {
    let end = Instant::now() + Duration::from_secs(30);
    while !records(file).iter().any(|(k, _)| k == kind) {
        if Instant::now() > end {
            return Err(format!("{what}: {:?}", records(file)).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// What a writer's own record says ([`writer`]): when it unblocked SIGTERM and, if it handles SIGTERM, when it got it
/// (wall-clock milliseconds, both its own records).
#[derive(Debug, Clone, Copy)]
struct WriterRecord {
    unblocking: u64,
    term: Option<u64>,
}

/// Cancel R with T1 running `script` (a [`leader`] stand-in for `file`'s writer, which leaves its own record) and check that the run is CANCELLED
/// only once nothing of T1's attempt lives, that the writer was established in a session of its own and, if it handles
/// SIGTERM, got it before the SIGKILL step, and that `file` no longer grows then; the writer's record. The cancel's
/// steps come by a [`TestClock`]: SIGTERM is taken, then the scenario is awaited (by the wall clock, the product held
/// before its next step), then SIGKILL: no creation is pre-empted by a step (CIR-602; each creating step leaves the
/// group and its evidence before the step that could end it: CIR-702, -751).
async fn cancel_with_a_writer_outside(
    dir: &Path,
    script: &str,
    file: &Path,
    when: Created,
) -> R<WriterRecord> {
    // Declared first, so it is dropped last: the creators (the spawner, the leaders) are ended and confirmed ended
    // first, then everything they registered (CIR-800, -801, -850; CIRF-02).
    let _recorded = common::Recorded(established_mark(file));
    let agents = Arc::new(Agents::new(&[("T1", script)]));
    let _leaders = Leaders(agents.leaders.clone());
    let clock = Arc::new(TestClock::new());
    let _released = Released(clock.clone());
    let _spawner = spawner(file)?;
    let (project, host) = host_with(dir, &agents, Some(clock.clone())).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    // This attempt's marker, and another project's attempt of the same id (that project's id unique to this test),
    // both as the product makes them: the bystander is not this cancel's.
    let marker = |project_id: String| {
        hoh_app::host::Work {
            project_id,
            run_id: "R".to_owned(),
            task_id: "T1".to_owned(),
            attempt_id: "T1/attempt-1".to_owned(),
            role: "developer".to_owned(),
            effect_key: String::new(),
            assignment: Default::default(),
            run_dir: None,
            helpers: None,
        }
        .marker()
    };
    assert_eq!(
        query(
            &project,
            "SELECT attempt_id FROM attempts WHERE task_id = 'T1'"
        )?,
        "T1/attempt-1"
    );
    let project_id = query(&project, "SELECT project_id FROM projects")?;
    let attempt = marker(project_id.clone());
    let other = marker(format!("{project_id}-other"));
    let _marked = Marked(attempt.clone());
    let _bystander = Marked(other.clone());
    // Lives longer than any bound of this test (CIR-704), and is ended by the test however it leaves.
    let mut bystander = Killed(
        Command::new("sleep")
            .arg("600")
            .env(hoh_app::host::ATTEMPT_ENV, &other)
            .spawn()?,
    );
    // The leader's SIGTERM is blocked before the cancel can send it (its ready mark); a writer the test's premise has
    // before the cancel has written its evidence.
    let ready = |mark: PathBuf, what: &'static str| async move {
        let end = Instant::now() + Duration::from_secs(10);
        while !mark.exists() {
            assert!(Instant::now() < end, "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    ready(ready_mark(file), "the leader stand-in did not get ready").await;
    if when == Created::BeforeTheCancel {
        ready(
            established_mark(file),
            "the writer was not established before the cancel",
        )
        .await;
    }
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    // The scenarios that start their writer once the cancel is accepted are told so.
    std::fs::write(go_mark(file), b"")?;
    let record = || records(file);
    // The native interrupt is the pass's first step, taken at the clock's time (the executor records it); then the
    // SIGTERM step, the clock past its grace. (A pass's events are written when it ends, so the steps are seen here
    // by what they reach: the executor's record, and the scenario's own evidence below.)
    let end = Instant::now() + Duration::from_secs(30);
    while !agents
        .native
        .lock()
        .is_ok_and(|n| n.iter().any(|a| a == "T1/attempt-1"))
    {
        assert!(Instant::now() < end, "the native interrupt was never sent");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if when == Created::OnceTheCancelIsAccepted {
        recorded(
            file,
            "established",
            "the writer was not established before the SIGTERM step",
        )
        .await?;
    }
    tokio::time::sleep(SCANS).await;
    clock.advance(hoh_core::cancel::GRACES.native + Duration::from_millis(100));
    // The scenario established (the product holds its SIGKILL step meanwhile): the writer in a session other than the
    // test's (its own evidence, written before the product could end it): a leader that missed its trap, a cancel that
    // skipped the step starting it, or a writer that never started (a setsid that failed, CIR-500) leaves none, where
    // it would otherwise pass with nothing to find (CIR-252).
    recorded(file, "established", "the writer was never established").await?;
    let established = record()
        .into_iter()
        .find(|(k, _)| k == "established")
        .ok_or("no established record")?;
    let own = rustix::process::getsid(None)?
        .as_raw_nonzero()
        .get()
        .unsigned_abs();
    let sid = established.1.get(1).copied();
    assert!(
        sid.is_some_and(|s| u64::from(own) != s),
        "the writer was not established in a session of its own: {:?}",
        record()
    );
    let handled = std::fs::read_to_string(established_mark(file))?.contains(" handled");
    // A writer that handles SIGTERM gets it from the product before the SIGKILL step (it is found and signalled with
    // the strongest signal sent so far): its own record of it.
    if handled {
        recorded(file, "term", "the writer was never sent SIGTERM").await?;
    }
    let term = record()
        .into_iter()
        .find(|(k, _)| k == "term")
        .and_then(|(_, v)| v.first().copied());
    // The SIGKILL step, then the run CANCELLED once nothing of the attempt lives.
    clock.advance(hoh_core::cancel::GRACES.term + Duration::from_millis(100));
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(40),
    )
    .await?;
    assert_eq!(
        marked(&attempt)?,
        Vec::<u32>::new(),
        "a process of the attempt lives on"
    );
    // The writer, and W where there is one, have ended, by their own records' identities (pid and start time): the
    // writers without the marker are not among the marked, and a file that stopped growing is no proof of an end, so a
    // product that never found one or ended its proof early fails here (CIR-700).
    let text = std::fs::read_to_string(established_mark(file))?;
    for line in text.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let (pid, start) = match words.as_slice() {
            ["established", pid, _, _, _, start] | ["w", pid, _, start] => {
                (pid.parse::<u32>()?, *start)
            }
            _ => continue,
        };
        assert!(
            ended(pid, Some(start))?,
            "{} lives on after the cancel: {text:?}",
            words[0]
        );
    }
    let size = || -> R<u64> { Ok(std::fs::metadata(file)?.len()) };
    let before = size()?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size()?, before, "the workspace is still written");
    assert!(
        bystander.0.try_wait()?.is_none(),
        "another project's process was signalled"
    );
    host.shutdown().await;
    let unblocking = record()
        .into_iter()
        .find(|(k, _)| k == "unblocking")
        .and_then(|(_, v)| v.first().copied())
        .ok_or("no unblocking record")?;
    Ok(WriterRecord { unblocking, term })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_a_writer_made_at_the_sigterm_with_only_the_attempts_marker() -> R {
    // M2T06R-01 (REQ-043 behaviours 4, 5, decision 3; docs/adr/ADR-021.md decision 8d): at SIGTERM the leader has the
    // test's spawner (outside the attempt, no parent chain to it) make a writer in a session of its own with the
    // attempt's marker as its whole environment, then waits for SIGKILL. The writer is found by the marker,
    // signalled, and the run is CANCELLED only after it is gone (CIR-853: the name and this comment said the leader
    // made it and its parent exited at once).
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = leader(&file, Leader::OrphansOnTermThenWaits, None)?;
    let record =
        cancel_with_a_writer_outside(dir.path(), &script, &file, Created::AtOrAfterTheSigterm)
            .await?;
    // Found after the SIGTERM step, it was sent that signal at once (the strongest sent so far), not left for SIGKILL:
    // its own record of the SIGTERM within 2 s of its record made the moment before it unblocked SIGTERM, however long
    // its creation took. Both are the writer's records with nothing of its own between them (ADR-022 decision 10, the
    // measuring point; CIR-802: measured from `established`, a pause before the unblock counted); its record, not a
    // file's time (CIR-601).
    let term = record.term.ok_or("the writer was never sent SIGTERM")?;
    let after = term
        .checked_sub(record.unblocking)
        .ok_or("the writer recorded its SIGTERM before it unblocked it")?;
    assert!(
        after < 2000,
        "the writer got SIGTERM {after} ms after it unblocked it"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_a_writer_orphaned_before_the_cancel() -> R {
    // M2T06R-01 (docs/adr/ADR-021.md decision 8d): the writer was orphaned in a session of its own long before the
    // cancel, so no parent chain leads to it; its marker does.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = leader(&file, Leader::OrphansAtOnce, None)?;
    cancel_with_a_writer_outside(dir.path(), &script, &file, Created::BeforeTheCancel)
        .await
        .map(drop)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_a_descendant_without_the_marker_that_left_the_group_while_the_leader_lived()
-> R {
    // M2T06R-01 (docs/adr/ADR-021.md decision 8d): once the cancel is accepted (told so, not 2 s by the clock:
    // CIR-501) the leader starts a writer with an emptied environment in a session of its own, then dies at SIGTERM.
    // Only the parent chain, rescanned while the group lives, ties the writer to the attempt before it is orphaned.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let pid_file = dir.path().join("writer.pid");
    let script = leader(&file, Leader::StartsUnmarkedOnGo, Some(&pid_file))?;
    let guard = common::Recorded(established_mark(&file));
    cancel_with_a_writer_outside(dir.path(), &script, &file, Created::OnceTheCancelIsAccepted)
        .await?;
    assert!(gone(&pid_file)?, "the writer lives");
    drop(guard);
    Ok(())
}

/// A clock the test moves ahead.
#[derive(Debug, Default)]
struct FakeClock(Mutex<Duration>);

impl FakeClock {
    fn advance(&self, by: Duration) {
        if let Ok(mut ahead) = self.0.lock() {
            *ahead += by;
        }
    }
}

impl hoh_core::delivery::Clock for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::now() + self.0.lock().map(|d| *d).unwrap_or_default()
    }
}

/// The marker of T1's attempt (its first) in `project`, as the product makes it.
fn t1_marker(project: &Path) -> R<String> {
    Ok(hoh_app::host::Work {
        project_id: query(project, "SELECT project_id FROM projects")?,
        run_id: "R".to_owned(),
        task_id: "T1".to_owned(),
        attempt_id: "T1/attempt-1".to_owned(),
        role: "developer".to_owned(),
        effect_key: String::new(),
        assignment: Default::default(),
        run_dir: None,
        helpers: None,
    }
    .marker())
}

/// None of `marker`'s processes lives and `file` no longer grows.
async fn nothing_of_it_left(marker: &str, file: &Path) -> R {
    assert_eq!(
        marked(marker)?,
        Vec::<u32>::new(),
        "a process of the attempt lives on"
    );
    let size = || std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let before = size();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size(), before, "the workspace is still written");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_whose_agent_ended_settles_only_once_its_processes_outside_the_group_are_gone()
-> R {
    // M2T06R-100 (docs/adr/ADR-021.md decision 8d v3, path 2): T1's agent orphans a writer and exits 0; the executor
    // empties its group. The runner stops the writer before it ends the attempt and gives up its slot.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = format!("{}; sleep 0.3; exit 0", stubborn_orphan_writer(&file)?);
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    let marker = t1_marker(&project)?;
    let _marked = Marked(marker.clone());
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "SETTLED",
        Duration::from_secs(20),
    )
    .await?;
    nothing_of_it_left(&marker, &file).await?;
    // The writer ignored SIGTERM: it was gone only at the SIGKILL step, and the attempt settled after that.
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.steps') FROM events WHERE kind = 'runner.outside'"
        )?,
        r#"["outside_sigterm","outside_sigkill","outside_reaped"]"#
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_lease_is_given_up_only_once_its_holders_processes_outside_the_group_are_gone()
-> R {
    // M2T06R-100 (decision 8d v3, path 3): T1 holds the writer lease and its agent orphaned a writer; the clock moves
    // past the lease. The settle stops the group and then the writer; T2 gets the lease only after.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        stubborn_orphan_writer(&file)?
    );
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let clock = Arc::new(FakeClock::default());
    let mut config = config(&project);
    config.clock = hoh_app::host::HostClock(clock.clone());
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    let host = start_when_free(config).await?;
    let marker = t1_marker(&project)?;
    let _marked = Marked(marker.clone());
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    clock.advance(Duration::from_secs(300));
    until(
        &project,
        "SELECT count(*) FROM attempts WHERE task_id = 'T2'",
        "1",
        Duration::from_secs(40),
    )
    .await?;
    nothing_of_it_left(&marker, &file).await?;
    assert_eq!(
        seq(
            &project,
            "SELECT count(*) FROM events WHERE kind IN ('lease.outside_sigterm', 'lease.outside_sigkill')"
        )?,
        2
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hosts_start_reconcile_ends_an_attempt_only_once_its_processes_outside_the_group_are_gone()
-> R {
    // M2T06R-100 (decision 8d v3, path 4): the host stops with T1 running and a writer its agent orphaned; the next
    // host's start reconcile stops the group and the writer before it ends T1's attempt.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        stubborn_orphan_writer(&file)?
    );
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, first) = host(dir.path(), &agents).await?;
    let marker = t1_marker(&project)?;
    let _marked = Marked(marker.clone());
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(10);
    while marked(&marker)?.len() < 2 {
        if Instant::now() > end {
            return Err("the writer did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    first.shutdown().await;
    assert!(
        marked(&marker)?.len() >= 2,
        "the leader and the writer outlive their host"
    );
    // The next host, with no executor: its start reconcile alone.
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    assert_ne!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING"
    );
    nothing_of_it_left(&marker, &file).await?;
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.process.steps') FROM events WHERE kind = 'reconcile.attempt' \
             AND json_extract(payload_json, '$.attempt_id') = 'T1/attempt-1' ORDER BY seq DESC LIMIT 1"
        )?,
        r#"["sigterm","reaped","outside_sigterm","outside_sigkill","outside_reaped"]"#
    );
    second.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hosts_start_reconcile_pins_through_the_leader_a_descendant_without_the_marker_before_it_stops_the_group()
-> R {
    // M2T06R-251 (decision 8d, path 4): T1's leader starts a writer with an emptied environment in a session of its own,
    // ignoring SIGTERM. The next host's start reconcile pins it through the living leader before it stops the group;
    // after the group's stop it is an unmarked orphan that only that pin ties to the attempt.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let pid_file = dir.path().join("w.pid");
    let script = format!(
        "(trap '' TERM; exec env -i /usr/bin/setsid {}) & echo $! > {}; while :; do sleep 0.1; done",
        writer(&file)?,
        pid_file.display()
    );
    let guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, first) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0) == 0 {
        if Instant::now() > end {
            return Err("the writer did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    first.shutdown().await;
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    let size = || std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    let before = size();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size(), before, "the workspace is still written");
    assert!(gone(&pid_file)?, "the writer lives");
    drop(guard);
    second.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_whose_agent_ended_stays_with_its_slot_when_its_termination_cannot_be_proved()
-> R {
    // M2T06R-251 (decision 8d, path 2): the agent exits 0 and its group is emptied, but the runner's /proc (a test's
    // tree) has a process it cannot read: no proof, so the attempt stays RUNNING with its slot and says why.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let fake = dir.path().join("proc");
    std::fs::create_dir_all(fake.join("sys/kernel"))?;
    std::fs::write(fake.join("sys/kernel/ns_last_pid"), b"10\n")?;
    std::fs::create_dir_all(fake.join("7"))?;
    std::fs::write(fake.join("7/stat"), b"garbage")?;
    let agents = Arc::new(Agents::new(&[("T1", "exit 0")]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let mut config = config(&project);
    config.hooks = Arc::new(UnreadableProc(fake));
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'runner.unreaped'",
        "1",
        Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING"
    );
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.steps') FROM events WHERE kind = 'runner.unreaped'"
        )?,
        r#"["outside_unreadable"]"#
    );
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM attempts WHERE task_id = 'T2'"
        )?,
        "0",
        "the slot was not given up"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_a_writer_the_leader_released_on_sigterm_just_before_it_exited() -> R {
    // M2T06R-152 (docs/adr/ADR-021.md decision 8d v3): on SIGTERM the leader has a writer made outside the attempt
    // (the marker its only tie) and exits once the writer is established, so its group is empty while the writer
    // lives; the writer is found by the marker scans, made while the group lives and at every look once it is empty
    // (that the scans go on once the group is empty is the unit test M2T06R-253's to show for certain).
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let script = leader(&file, Leader::OrphansOnTermThenExits, None)?;
    cancel_with_a_writer_outside(dir.path(), &script, &file, Created::AtOrAfterTheSigterm)
        .await
        .map(drop)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_what_a_pinned_process_without_the_marker_starts_after_the_leader_died() -> R
{
    // M2T06R-152 (decision 8d v3): the leader starts W with an emptied environment in a session of its own; W ignores
    // SIGTERM. The leader dies at the SIGTERM step; once it is gone (W's pipe from it at its end: CIR-501) W starts
    // the writer C, which ignores SIGTERM too. Only the parent chain from W, pinned while the leader lived, finds C;
    // both end at the SIGKILL step (the steps come by the test's clock).
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let file = dir.path().join("written.txt");
    let pid_file = dir.path().join("w.pid");
    let script = leader(&file, Leader::StartsPinnedW, Some(&pid_file))?;
    let guard = common::Recorded(established_mark(&file));
    cancel_with_a_writer_outside(dir.path(), &script, &file, Created::AtOrAfterTheSigterm).await?;
    drop(guard);
    Ok(())
}

/// An orphaned writer without the marker (an emptied environment) that ignores SIGTERM, its pid in `pid_file`: the
/// /proc scan cannot find it once its parent subshell is gone; only its cgroup holds it.
fn hidden_writer(file: &Path, pid_file: &Path) -> R<String> {
    Ok(format!(
        "(trap '' TERM; env -i /usr/bin/setsid {} & echo $! > {})",
        writer(file)?,
        pid_file.display()
    ))
}

/// Whether the process `pid_file` names has ended (gone, a zombie, or being reaped), by `identity::ended`; a look that
/// cannot tell is an error (M2T07R-1203). Its start time is not known here: a number taken again reads as living, which
/// can only fail a test, never pass it.
fn gone(pid_file: &Path) -> R<bool> {
    let pid: u32 = std::fs::read_to_string(pid_file)?.trim().parse()?;
    ended(pid, None)
}

/// Its attempt's tracking as its start recorded it, and the cgroup's path.
fn tracking(project: &Path) -> R<(String, String)> {
    Ok((
        query(
            project,
            "SELECT json_extract(payload_json, '$.tracking') FROM events WHERE kind = 'attempt.tracking' \
             AND json_extract(payload_json, '$.attempt_id') = 'T1/attempt-1'",
        )?,
        query(
            project,
            "SELECT json_extract(payload_json, '$.cgroup') FROM events WHERE kind = 'attempt.tracking' \
             AND json_extract(payload_json, '$.attempt_id') = 'T1/attempt-1'",
        )?,
    ))
}

#[test]
fn in_a_delegated_cgroup_a_cancel_ends_a_hidden_writer_by_the_attempts_cgroup() -> R {
    in_delegated_scope("cgroup_cancel_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_cancel_ends_a_hidden_writer_by_the_attempts_cgroup"]
async fn cgroup_cancel_inside() -> R {
    // CR-011 (decision 8d v5, path 1): T1's agent leaves an orphaned writer with no marker that ignores SIGTERM. The
    // attempt's cgroup holds it: SIGTERM goes to its members, SIGKILL to all at once (cgroup.kill), and the run is
    // CANCELLED only once the cgroup is empty.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        hidden_writer(&file, &pid_file)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let (mode, cgroup) = tracking(&project)?;
    assert_eq!(mode, "cgroup", "{cgroup}");
    let end = Instant::now() + Duration::from_secs(10);
    while !pid_file.exists() {
        if Instant::now() > end {
            return Err("the writer did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let asked = Instant::now();
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(40),
    )
    .await?;
    assert!(
        asked.elapsed() <= Duration::from_secs(20),
        "{:?}",
        asked.elapsed()
    );
    assert!(gone(&pid_file)?, "the hidden writer lives on");
    assert!(
        !Path::new(&cgroup).exists(),
        "the attempt's cgroup was removed once empty"
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_an_attempt_whose_agent_ended_settles_once_its_cgroup_is_empty() -> R {
    in_delegated_scope("cgroup_runner_end_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_an_attempt_whose_agent_ended_settles_once_its_cgroup_is_empty"]
async fn cgroup_runner_end_inside() -> R {
    // CR-011 (decision 8d v5, path 2): T1's agent leaves the hidden writer and exits 0; the runner stops what is left in
    // the attempt's cgroup (SIGTERM, ignored; cgroup.kill) before the attempt settles.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!("{}; sleep 0.3; exit 0", hidden_writer(&file, &pid_file)?);
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "SETTLED",
        Duration::from_secs(20),
    )
    .await?;
    assert!(
        gone(&pid_file)?,
        "the attempt settled while its hidden writer lived"
    );
    assert_eq!(tracking(&project)?.0, "cgroup");
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.steps') FROM events WHERE kind = 'runner.outside'"
        )?,
        r#"["cgroup_sigterm","cgroup_kill","cgroup_reaped"]"#
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_an_expired_lease_is_given_up_once_its_holders_cgroup_is_empty() -> R {
    in_delegated_scope("cgroup_settle_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_an_expired_lease_is_given_up_once_its_holders_cgroup_is_empty"]
async fn cgroup_settle_inside() -> R {
    // CR-011 (decision 8d v5, path 3): T1 holds the writer lease and its agent left the hidden writer; the clock moves
    // past the lease. The settle stops the group and then the attempt's cgroup; T2 gets the lease only after.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        hidden_writer(&file, &pid_file)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let clock = Arc::new(FakeClock::default());
    let mut config = config(&project);
    config.clock = hoh_app::host::HostClock(clock.clone());
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(10);
    while !pid_file.exists() {
        if Instant::now() > end {
            return Err("the writer did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    clock.advance(Duration::from_secs(300));
    until(
        &project,
        "SELECT count(*) FROM attempts WHERE task_id = 'T2'",
        "1",
        Duration::from_secs(40),
    )
    .await?;
    assert!(
        gone(&pid_file)?,
        "T2 got the lease while T1's hidden writer lived"
    );
    assert_eq!(tracking(&project)?.0, "cgroup");
    assert_eq!(
        seq(
            &project,
            "SELECT count(*) FROM events WHERE kind IN ('lease.cgroup_sigterm', 'lease.cgroup_kill')"
        )?,
        2
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_hosts_start_reconcile_ends_an_attempt_once_its_cgroup_is_empty() -> R {
    in_delegated_scope("cgroup_start_reconcile_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_hosts_start_reconcile_ends_an_attempt_once_its_cgroup_is_empty"]
async fn cgroup_start_reconcile_inside() -> R {
    // CR-011 (decision 8d v5, path 4): the host stops with T1 running and its hidden writer; the next host finds T1's
    // cgroup by the path its start recorded and stops it before it ends the attempt.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        hidden_writer(&file, &pid_file)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, first) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(10);
    while !pid_file.exists() {
        if Instant::now() > end {
            return Err("the writer did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    first.shutdown().await;
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    assert_ne!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING"
    );
    assert!(
        gone(&pid_file)?,
        "the attempt ended while its hidden writer lived"
    );
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.process.steps') FROM events WHERE kind = 'reconcile.attempt' \
             AND json_extract(payload_json, '$.attempt_id') = 'T1/attempt-1' ORDER BY seq DESC LIMIT 1"
        )?,
        r#"["sigterm","reaped","cgroup_sigterm","cgroup_kill","cgroup_reaped"]"#
    );
    second.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_attempt_records_how_its_processes_are_tracked_and_why_it_is_degraded() -> R {
    // CR-011 (decision 8d v5): an attempt records its tracking before its gate opens; outside a delegated cgroup (this
    // test run from a login session or CI) it is the degraded proc scan, with why; inside one, its cgroup.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 60")]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    // Outside a delegated scope, or kept out of its cgroup (M2T06R-452): the degraded proc scan, with why.
    let (mode, _) = tracking(&project)?;
    assert_eq!(mode, "proc");
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.reason') FROM events WHERE kind = 'attempt.tracking'"
        )?,
        "the host has no delegated cgroup"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_runs_status_lists_each_attempt_whose_tracking_is_degraded_and_why() -> R {
    // M2T06R-560 (decision 8d, REQ-043 decision 3): an attempt tracked by the degraded /proc scan is shown in its run's
    // status, not only in its event: getRun's projection lists it with why (outside a delegated cgroup here).
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 60")]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "proc");
    let (status, run) = get(&host, "/v1/runs/R").await?;
    assert_eq!(status, 200, "{run}");
    assert_eq!(
        run["projection"]["degraded_tracking"],
        json!([{"attempt_id": "T1/attempt-1", "reason": "the host has no delegated cgroup"}]),
        "{run}"
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_the_runs_status_lists_no_attempt_its_cgroup_tracks() -> R {
    in_delegated_scope("cgroup_status_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_the_runs_status_lists_no_attempt_its_cgroup_tracks"]
async fn cgroup_status_inside() -> R {
    // M2T06R-560: an attempt tracked by its cgroup is not degraded, and its run's status lists none.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 60")]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    let (status, run) = get(&host, "/v1/runs/R").await?;
    assert_eq!(status, 200, "{run}");
    assert_eq!(run["projection"]["degraded_tracking"], json!([]), "{run}");
    host.shutdown().await;
    Ok(())
}

/// This process's own cgroup directory (the delegated scope's, inside one).
fn own_cgroup() -> R<PathBuf> {
    let text = std::fs::read_to_string("/proc/self/cgroup")?;
    let path = text
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .ok_or("no cgroup v2 line")?;
    Ok(Path::new("/sys/fs/cgroup").join(path.trim().trim_start_matches('/')))
}

/// A writer that ignores SIGTERM, orphaned in a session of its own, which first moves itself out of the attempt's cgroup
/// into `base` (the delegated scope's own) by writing its pid there: a same-user process can; it keeps its marker.
fn migrating_writer(file: &Path, pid_file: &Path, base: &Path) -> R<String> {
    Ok(format!(
        "(trap '' TERM; setsid sh -c 'echo $$ > {}/cgroup.procs && exec {}' & echo $! > {})",
        base.display(),
        writer(file)?,
        pid_file.display()
    ))
}

/// Wait until the writer `pid_file` names runs in `base`, out of the attempt's cgroup.
async fn moved_out(pid_file: &Path, base: &Path) -> R {
    let wanted = format!("0::/{}", base.strip_prefix("/sys/fs/cgroup")?.display());
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(pid) = std::fs::read_to_string(pid_file).map(|t| t.trim().to_owned())
            && std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
                .is_ok_and(|c| c.trim() == wanted)
        {
            return Ok(());
        }
        if Instant::now() > end {
            return Err("the writer did not move out of the attempt's cgroup".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn in_a_delegated_cgroup_a_cancel_ends_a_process_that_moved_out_of_the_attempts_cgroup() -> R {
    in_delegated_scope("cgroup_moved_out_cancel_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_cancel_ends_a_process_that_moved_out_of_the_attempts_cgroup"]
async fn cgroup_moved_out_cancel_inside() -> R {
    // M2T06R-400 (decision 8d v6): T1's agent leaves a writer that moved itself out of the attempt's cgroup, keeping its
    // marker. The cgroup is empty soon; the marker scan, part of the proof, finds the writer: it gets the ladder's
    // signals (SIGTERM ignored, SIGKILL) and the run is CANCELLED only once it is gone.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        migrating_writer(&file, &pid_file, &base)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    moved_out(&pid_file, &base).await?;
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(40),
    )
    .await?;
    assert!(gone(&pid_file)?, "the writer that left the cgroup lives on");
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_an_attempt_whose_agent_ended_settles_only_once_a_process_that_moved_out_is_gone()
-> R {
    in_delegated_scope("cgroup_moved_out_runner_end_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_an_attempt_whose_agent_ended_settles_only_once_a_process_that_moved_out_is_gone"]
async fn cgroup_moved_out_runner_end_inside() -> R {
    // M2T06R-400 (decision 8d v6, path 2): the agent leaves the writer that moved out of its cgroup and exits 0; the
    // runner's proof includes the marker scan, which stops the writer before the attempt settles.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; sleep 1; exit 0",
        migrating_writer(&file, &pid_file, &base)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "SETTLED",
        Duration::from_secs(30),
    )
    .await?;
    assert!(
        gone(&pid_file)?,
        "the attempt settled while the writer that left its cgroup lived"
    );
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.steps') FROM events WHERE kind = 'runner.outside'"
        )?,
        r#"["outside_sigterm","outside_sigkill","outside_reaped"]"#
    );
    host.shutdown().await;
    Ok(())
}

/// Starts each task's script as the leader of its own process group and, when the leader ends, reaps it without
/// emptying its group: a member it left behind keeps the group without its leader.
#[derive(Debug)]
/// Its members' records ([`common::Recorded`]) at `.2`: each member's pid and start time, read as soon as it started.
struct LeavesItsGroup(Arc<Mutex<Vec<(u32, String)>>>, &'static str, PathBuf);

impl hoh_app::host::Executor for LeavesItsGroup {
    fn deliver(
        &self,
        _work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (answer, ack) = tokio::sync::oneshot::channel();
        let _ = answer.send(Ok(()));
        ack
    }

    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        let mut child = Command::new("sh")
            .args([
                "-c",
                &format!(
                    "read -r go; [ \"$go\" = go ] || exit 0; {} & read -r s < /proc/$!/stat; \
                     set -- ${{s##*) }}; eval \"start=\\${{20}}\"; echo \"proc $! $start\" >> {}; exit 0",
                    self.1,
                    self.2.display()
                ),
            ])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        // Its own child, not reaped yet: the start time read now is its own (ADR-022 decision 10).
        let Some(start) = hoh_agents::identity::start_id(pid).ok().flatten() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("no start time for {pid}").into());
        };
        if let Ok(mut leaders) = self.0.lock() {
            leaders.push((pid, start));
        }
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            let _ = end.send(hoh_app::host::Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: format!("{status:?}"),
                group_gone: false,
                class: hoh_core::retry::FailureClass::Transient { retry_after: None },
                observed: Default::default(),
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

#[test]
fn in_a_delegated_cgroup_a_cancel_stops_a_group_left_without_its_leader_through_the_cgroup() -> R {
    in_delegated_scope("cgroup_leaderless_cancel_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_cancel_stops_a_group_left_without_its_leader_through_the_cgroup"]
async fn cgroup_leaderless_cancel_inside() -> R {
    // M2T06R-401 (decision 8d v6): T1's leader ends and is reaped, its member lives on in its group (no signal may go to
    // a group without its leader, ADR-019 decision 8). The attempt's cgroup holds the member by membership: the cancel
    // stops it through the cgroup, sees the group gone, and the run is CANCELLED.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    // The members' guard first, so it is dropped after the leaders' (CIRF-02).
    let members = dir.path().join("members");
    let _members = common::Recorded(members.clone());
    let leaders = Arc::new(Mutex::new(Vec::new()));
    let _leaders = Leaders(leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let mut config = config(&project);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(LeavesItsGroup(leaders.clone(), "sleep 60", members.clone())),
        context: context(),
    });
    let host = start_when_free(config).await?;
    // The leader ended with its group not emptied: the attempt and its slot stay.
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'runner.unreaped'",
        "1",
        Duration::from_secs(20),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    let group_lives = || {
        i32::try_from(leader)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|g| rustix::process::test_kill_process_group(g).is_ok())
    };
    assert!(
        group_lives(),
        "the precondition: a group without its leader"
    );
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    assert!(!group_lives(), "the group's member lives on");
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_host_told_not_to_use_it_tracks_by_the_proc_scan() -> R {
    in_delegated_scope("cgroup_refused_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_host_told_not_to_use_it_tracks_by_the_proc_scan"]
async fn cgroup_refused_inside() -> R {
    // M2T06R-452: in a delegated scope, a host whose hooks refuse cgroups (the proc mode's tests) records the proc scan.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 60")]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let mut config = config(&project);
    config.hooks = Arc::new(ProcOnly);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "proc");
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_group_left_without_its_leader_and_out_of_the_cgroup_keeps_the_run_cancelling()
-> R {
    in_delegated_scope("cgroup_leaderless_outside_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_group_left_without_its_leader_and_out_of_the_cgroup_keeps_the_run_cancelling"]
async fn cgroup_leaderless_outside_inside() -> R {
    // M2T06R-401 (decision 8d v6): the leader is reaped and its member moved itself out of the attempt's cgroup with an
    // emptied environment, staying in the leader's group. The cgroup is empty and the marker scan finds nothing, but the
    // group without its leader still lives and may not be signalled: the run stays cancelling.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    // The members' guard first, so it is dropped after the leaders' (CIRF-02).
    let members = dir.path().join("members");
    let _members = common::Recorded(members.clone());
    let leaders = Arc::new(Mutex::new(Vec::new()));
    let _leaders = Leaders(leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let member: &'static str = Box::leak(
        format!(
            "sh -c 'echo $$ > {}/cgroup.procs && exec env -i /bin/sleep 60'",
            base.display()
        )
        .into_boxed_str(),
    );
    let mut config = config(&project);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(LeavesItsGroup(leaders.clone(), member, members.clone())),
        context: context(),
    });
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'runner.unreaped'",
        "1",
        Duration::from_secs(20),
    )
    .await?;
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    let group = i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or("no group")?;
    assert!(
        rustix::process::test_kill_process_group(group).is_ok(),
        "the precondition: a group without its leader"
    );
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    tokio::time::sleep(Duration::from_secs(6)).await;
    let state = query(&project, "SELECT state FROM runs WHERE run_id = 'R'")?;
    // Stop the member by hand (the test's own), by its recorded pid and start time (ADR-022 decision 10: the group's
    // leader is reaped, so its number is held only while a member lives), then let the cancel finish.
    common::end_recorded(&members);
    assert_eq!(
        state, "CANCEL_REQUESTED",
        "cancelled while its leaderless group lived"
    );
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_cancel_ends_a_leader_whose_command_name_is_not_utf8() -> R {
    in_delegated_scope("cgroup_non_utf8_leader_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_cancel_ends_a_leader_whose_command_name_is_not_utf8"]
async fn cgroup_non_utf8_leader_inside() -> R {
    // M2T06R-500 (decision 8d v7): T1's leader moves itself out of the attempt's cgroup, empties its environment and
    // runs under a command name that is not UTF-8, staying in its own group. Its identity is read all the same, so the
    // cancel stops its group: the run is CANCELLED only once the leader is gone (it was CANCELLED, and the writer lease
    // released, with the leader alive).
    use std::os::unix::ffi::OsStrExt as _;
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let link = dir.path().join(std::ffi::OsStr::from_bytes(b"w\xffr"));
    // dash, not sleep: this platform's sleep is a multi-call program that picks its tool by its name.
    std::os::unix::fs::symlink("/usr/bin/dash", &link)?;
    let script = format!(
        "echo $$ > {}/cgroup.procs && exec env -i \"$(printf '{}/w\\377r')\" -c 'while :; do /bin/sleep 1; done'",
        base.display(),
        dir.path().display()
    );
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    // The precondition: the leader runs under that name, its group alive.
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read(format!("/proc/{leader}/comm"))? != b"w\xffr\n" {
        if Instant::now() > end {
            return Err("the leader did not take its name".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    // Empty only by the kernel's ESRCH (identity::group_empty), not by any failed look, EPERM included (CIR-303).
    assert!(
        hoh_agents::identity::group_empty(leader),
        "CANCELLED while the leader's group lived"
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_leader_whose_record_cannot_confirm_it_keeps_the_run_cancelling_while_its_group_lives()
-> R {
    in_delegated_scope("cgroup_unverifiable_leader_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_leader_whose_record_cannot_confirm_it_keeps_the_run_cancelling_while_its_group_lives"]
async fn cgroup_unverifiable_leader_inside() -> R {
    // M2T06R-500 (decision 8d v7): T1's leader moved itself out of the attempt's cgroup with an emptied environment and
    // lives on in its own group; its record lacks the start time (an incomplete record: nothing can confirm the process
    // is the attempt's, so it gets no signal, ADR-019 decision 8). The cgroup is empty and the marker scan finds
    // nothing, but the group, checked by the recorded pid, still lives: the run stays cancelling (an inspection that
    // could not confirm the leader counted as an empty group, and the run was CANCELLED).
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let script = format!(
        "echo $$ > {}/cgroup.procs && exec env -i /bin/sleep 60",
        base.display()
    );
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, first) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    first.shutdown().await;
    seed(
        &project,
        "UPDATE attempts SET process_start_id = NULL WHERE task_id = 'T1';",
    )?;
    let host = start_when_free(config(&project)).await?;
    let group = i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or("no group")?;
    assert!(
        rustix::process::test_kill_process_group(group).is_ok(),
        "the precondition: the leader's group lives"
    );
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    tokio::time::sleep(Duration::from_secs(6)).await;
    let state = query(&project, "SELECT state FROM runs WHERE run_id = 'R'")?;
    // Stop the leader by hand (the test's own), only while it is still the process started (ADR-022 decision 10), then
    // let the cancel finish.
    end_leaders(&agents.leaders);
    assert_eq!(
        state, "CANCEL_REQUESTED",
        "cancelled while the leader's group lived"
    );
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_cancels_sigterm_reaches_a_member_of_a_nested_cgroup() -> R {
    in_delegated_scope("cgroup_nested_member_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_cancels_sigterm_reaches_a_member_of_a_nested_cgroup"]
async fn cgroup_nested_member_inside() -> R {
    // M2T06R-501 (decision 8d v7): an orphaned member of T1, in a session of its own with an emptied environment, moves
    // itself into a cgroup nested in the attempt's and ends at SIGTERM, recording it. The cancel's SIGTERM step
    // reaches it (it went to the attempt cgroup's direct members only, so the member met cgroup.kill), and the nested
    // cgroup is removed with the attempt's once both are proved empty.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (term, pid_file) = (dir.path().join("term.txt"), dir.path().join("m.pid"));
    let records = dir.path().join("member.records");
    let member = dir.path().join("member.sh");
    // Read by sh, not executed: nothing is written and then executed (M2T06R-354). It records its pid and start time
    // first, for the test's guard (ADR-022 decision 10).
    std::fs::write(
        &member,
        format!(
            "read -r s < /proc/$$/stat; set -- ${{s##*) }}; echo \"proc $$ ${{20}}\" >> {}\n\
             trap 'echo term > {}; exit 0' TERM\n\
             cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)\n\
             mkdir \"$cg/nested\" && echo $$ > \"$cg/nested/cgroup.procs\" && echo $$ > {}\n\
             while :; do sleep 0.1; done\n",
            records.display(),
            term.display(),
            pid_file.display()
        ),
    )?;
    let script = format!(
        "(env -i PATH=/usr/bin:/bin /usr/bin/setsid /bin/sh {} &); while :; do sleep 0.1; done",
        member.display()
    );
    let _guard = common::Recorded(records.clone());
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let (mode, path) = tracking(&project)?;
    assert_eq!(mode, "cgroup");
    let end = Instant::now() + Duration::from_secs(10);
    while !pid_file.exists() {
        if Instant::now() > end {
            return Err("the member did not move into its nested cgroup".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
    assert_eq!(status, 202);
    until(
        &project,
        "SELECT state FROM runs WHERE run_id = 'R'",
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        std::fs::read_to_string(&term).unwrap_or_default().trim(),
        "term",
        "the nested member got no SIGTERM"
    );
    assert!(
        !Path::new(&path).exists(),
        "the attempt's cgroup was left with its nested one"
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_an_expired_lease_is_given_up_only_once_a_process_that_moved_out_is_gone()
-> R {
    in_delegated_scope("cgroup_moved_out_settle_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_an_expired_lease_is_given_up_only_once_a_process_that_moved_out_is_gone"]
async fn cgroup_moved_out_settle_inside() -> R {
    // M2T06R-550 (decision 8d v6, path 3): T1 holds the writer lease and its agent left a writer that moved itself out
    // of the attempt's cgroup, keeping its marker; the clock moves past the lease. The settle's proof includes the
    // marker scan: the writer gets SIGTERM (ignored) and SIGKILL, and T2 gets the lease only after it is gone.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        migrating_writer(&file, &pid_file, &base)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let clock = Arc::new(FakeClock::default());
    let mut config = config(&project);
    config.clock = hoh_app::host::HostClock(clock.clone());
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    moved_out(&pid_file, &base).await?;
    clock.advance(Duration::from_secs(300));
    until(
        &project,
        "SELECT count(*) FROM attempts WHERE task_id = 'T2'",
        "1",
        Duration::from_secs(40),
    )
    .await?;
    assert!(
        gone(&pid_file)?,
        "T2 got the lease while the writer that left T1's cgroup lived"
    );
    assert_eq!(
        seq(
            &project,
            "SELECT count(*) FROM events WHERE kind IN ('lease.outside_sigterm', 'lease.outside_sigkill')"
        )?,
        2
    );
    host.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_hosts_start_reconcile_ends_an_attempt_only_once_a_process_that_moved_out_is_gone()
-> R {
    in_delegated_scope("cgroup_moved_out_start_reconcile_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_hosts_start_reconcile_ends_an_attempt_only_once_a_process_that_moved_out_is_gone"]
async fn cgroup_moved_out_start_reconcile_inside() -> R {
    // M2T06R-550 (decision 8d v6, path 4): the host stops with T1 running and its writer that moved itself out of the
    // attempt's cgroup, keeping its marker. The next host's reconcile empties the cgroup and, by the marker scan, stops
    // the writer before it ends the attempt.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let (file, pid_file) = (dir.path().join("written.txt"), dir.path().join("w.pid"));
    let script = format!(
        "{}; while :; do sleep 0.1; done",
        migrating_writer(&file, &pid_file, &base)?
    );
    let _guard = common::Recorded(established_mark(&file));
    let agents = Arc::new(Agents::new(&[("T1", script.as_str())]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, first) = host(dir.path(), &agents).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    moved_out(&pid_file, &base).await?;
    first.shutdown().await;
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    assert_ne!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING"
    );
    assert!(
        gone(&pid_file)?,
        "the attempt ended while the writer that left its cgroup lived"
    );
    let steps = query(
        &project,
        "SELECT json_extract(payload_json, '$.process.steps') FROM events WHERE kind = 'reconcile.attempt' \
         AND json_extract(payload_json, '$.attempt_id') = 'T1/attempt-1' ORDER BY seq DESC LIMIT 1",
    )?;
    assert!(
        steps.contains("outside_sigterm") && steps.contains("outside_sigkill"),
        "{steps}"
    );
    second.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_hosts_start_reconcile_stops_a_group_left_without_its_leader_through_the_cgroup()
-> R {
    in_delegated_scope("cgroup_leaderless_start_reconcile_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_hosts_start_reconcile_stops_a_group_left_without_its_leader_through_the_cgroup"]
async fn cgroup_leaderless_start_reconcile_inside() -> R {
    // M2T06R-551 (decision 8d v6, M2T06R-401, path 4): T1's leader ended and was reaped, its member lives on in its group
    // and in the attempt's cgroup; the host stops. The next host's reconcile cannot tell the group apart (no signal
    // to it) but stops the cgroup by membership, looks at the group again, sees it gone and ends the attempt.
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    // The members' guard first, so it is dropped after the leaders' (CIRF-02).
    let members = dir.path().join("members");
    let _members = common::Recorded(members.clone());
    let leaders = Arc::new(Mutex::new(Vec::new()));
    let _leaders = Leaders(leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let mut with_runner = config(&project);
    with_runner.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(LeavesItsGroup(leaders.clone(), "sleep 60", members.clone())),
        context: context(),
    });
    let first = start_when_free(with_runner).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'runner.unreaped'",
        "1",
        Duration::from_secs(20),
    )
    .await?;
    assert_eq!(tracking(&project)?.0, "cgroup");
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    first.shutdown().await;
    let group = i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or("no group")?;
    assert!(
        rustix::process::test_kill_process_group(group).is_ok(),
        "the precondition: a group without its leader"
    );
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    assert_ne!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING",
        "the attempt was left though its cgroup and group were stopped"
    );
    assert!(
        hoh_agents::identity::group_empty(leader),
        "the group's member lives on"
    );
    second.shutdown().await;
    Ok(())
}

#[test]
fn in_a_delegated_cgroup_a_hosts_start_reconcile_keeps_an_attempt_whose_leaderless_group_lives_out_of_the_cgroup()
-> R {
    in_delegated_scope("cgroup_leaderless_outside_start_reconcile_inside")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs inside a delegated scope, started by in_a_delegated_cgroup_a_hosts_start_reconcile_keeps_an_attempt_whose_leaderless_group_lives_out_of_the_cgroup"]
async fn cgroup_leaderless_outside_start_reconcile_inside() -> R {
    // M2T06R-551 (decision 8d v6, path 4): T1's leader was reaped and its member moved itself out of the attempt's
    // cgroup with an emptied environment, staying in the leader's group; the host stops. The next host's reconcile
    // finds the cgroup empty and the marker scan quiet, but the group without its leader still lives: the attempt and
    // its slot stay (it ended, and the lease would go, when the group was not looked at again).
    if std::env::var_os(IN_SCOPE).is_none() {
        return Ok(());
    }
    let base = own_cgroup()?;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    // The members' guard first, so it is dropped after the leaders' (CIRF-02).
    let members = dir.path().join("members");
    let _members = common::Recorded(members.clone());
    let leaders = Arc::new(Mutex::new(Vec::new()));
    let _leaders = Leaders(leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(&project, WORLD)?;
    let member: &'static str = Box::leak(
        format!(
            "sh -c 'echo $$ > {}/cgroup.procs && exec env -i /bin/sleep 60'",
            base.display()
        )
        .into_boxed_str(),
    );
    let mut with_runner = config(&project);
    with_runner.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(LeavesItsGroup(leaders.clone(), member, members.clone())),
        context: context(),
    });
    let first = start_when_free(with_runner).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'runner.unreaped'",
        "1",
        Duration::from_secs(20),
    )
    .await?;
    let leader: u32 = query(&project, "SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    first.shutdown().await;
    let group = i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or("no group")?;
    assert!(
        rustix::process::test_kill_process_group(group).is_ok(),
        "the precondition: a group without its leader"
    );
    let reconciled = seq(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
    )?;
    let second = start_when_free(config(&project)).await?;
    until(
        &project,
        "SELECT count(*) FROM events WHERE kind = 'reconcile.completed'",
        &(reconciled + 1).to_string(),
        Duration::from_secs(40),
    )
    .await?;
    let state = query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?;
    // Stop the member by hand (the test's own), by its recorded pid and start time (ADR-022 decision 10).
    common::end_recorded(&members);
    assert_eq!(
        state, "RUNNING",
        "the attempt ended while its leaderless group lived"
    );
    second.shutdown().await;
    Ok(())
}

/// The runner's ticks (counted after each tick's staffing) and every Held answer of the store's writer with the tick
/// it fell in (docs/adr/ADR-031.md correction D's property: a run is Held only in the tick of its stop).
#[derive(Debug, Default)]
struct HeldTicks {
    tick: Arc<std::sync::atomic::AtomicU64>,
    held: Mutex<Vec<(u64, &'static str, String)>>,
}

impl hoh_core::persistence::FaultHooks for HeldTicks {
    fn held(&self, job: &'static str, run: &str) {
        let tick = self.tick.load(Ordering::SeqCst);
        if let Ok(mut held) = self.held.lock() {
            held.push((tick, job, run.to_owned()));
        }
    }
}

#[derive(Debug)]
struct CountTicks(Arc<std::sync::atomic::AtomicU64>);

impl hoh_app::host::HostHooks for CountTicks {
    fn runner(&self, point: hoh_app::host::RunnerPoint) {
        if point == hoh_app::host::RunnerPoint::AfterStaffing {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// [`host_seeded`]'s host of an already seeded `project`, its store's and its runner's hooks `held`.
async fn host_held(project: &Path, agents: &Arc<Agents>, held: &Arc<HeldTicks>) -> R<Host> {
    let mut config = config(project);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    config.store.faults = held.clone();
    config.hooks = Arc::new(CountTicks(held.tick.clone()));
    Ok(start_when_free(config).await?)
}

/// Wait until the runner has ticked `n` more times.
async fn ticked(held: &HeldTicks, n: u64) -> R {
    let until = held.tick.load(Ordering::SeqCst) + n;
    let end = Instant::now() + Duration::from_secs(30);
    while held.tick.load(Ordering::SeqCst) < until {
        if Instant::now() > end {
            return Err(format!("the runner did not tick {n} times").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_the_cancel_world_a_run_is_held_only_in_the_tick_of_its_stop() -> R {
    // docs/adr/ADR-031.md test plan, 停住之后的写入口 (2), over this file's world (T1 running, its Commander bound): the
    // run is cancelled; every Held the store's hook records for it falls in one tick; after five more ticks and a
    // restart with five more, none, and the run has no event after its run.result.
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let agents = Arc::new(Agents::new(&[("T1", "sleep 3")]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(
        &project,
        &format!(
            "{WORLD}
             INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
               ('sc', 'codex', 'commander', '1', '{{}}');
             INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
               ('R', 'commander', 'codex', 'sc', 1, 1, '2026-11-07T00:00:00Z');"
        ),
    )?;
    let held = Arc::new(HeldTicks::default());
    let host = host_held(&project, &agents, &held).await?;
    let outcome = async {
        until(
            &project,
            "SELECT state FROM attempts WHERE task_id = 'T1'",
            "RUNNING",
            Duration::from_secs(10),
        )
        .await?;
        let (status, _) = control(&host, &project, "CancelRun", "cancel").await?;
        assert_eq!(status, 202);
        until(
            &project,
            "SELECT state FROM runs WHERE run_id = 'R'",
            "CANCELLED",
            Duration::from_secs(15),
        )
        .await?;
        ticked(&held, 5).await
    }
    .await;
    host.shutdown().await;
    outcome?;
    let first: Vec<(u64, &'static str, String)> =
        held.held.lock().map(|h| h.clone()).unwrap_or_default();
    let ticks: std::collections::BTreeSet<u64> = first.iter().map(|(t, ..)| *t).collect();
    assert!(ticks.len() <= 1, "{first:?}");
    let last = query(&project, "SELECT max(seq) FROM events WHERE run_id = 'R'")?;
    assert_eq!(
        query(
            &project,
            "SELECT kind FROM events WHERE run_id = 'R' ORDER BY seq DESC LIMIT 1"
        )?,
        "run.result"
    );
    let restarted = Arc::new(HeldTicks::default());
    let host = host_held(&project, &agents, &restarted).await?;
    let outcome = ticked(&restarted, 5).await;
    host.shutdown().await;
    outcome?;
    assert_eq!(restarted.held.lock().map(|h| h.len()).unwrap_or(1), 0);
    assert_eq!(
        query(&project, "SELECT max(seq) FROM events WHERE run_id = 'R'")?,
        last
    );
    Ok(())
}

/// AC-007-02: the host owns the safe point, with a real process standing in for the writer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_007_02_mode_change_waits_for_the_safe_point() -> R {
    let dir = tempfile::Builder::new().prefix("m3t09-mode-").tempdir()?;
    let release = dir.path().join("release");
    let script = format!(
        "while [ ! -f '{}' ]; do sleep 0.02; done",
        release.display()
    );
    let agents = Arc::new(Agents::new(&[("T1", &script)]));
    let _leaders = Leaders(agents.leaders.clone());
    let (project, host) = host_seeded(
        dir.path(),
        &agents,
        None,
        "UPDATE runs SET mode = 'BUILD' WHERE run_id = 'R';",
    )
    .await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    let set = |key: &str, revision: i64, mode: &str| {
        json!({
            "schema_version": "1.0", "command_id": key, "idempotency_key": key,
            "expected_revision": revision, "kind": "SetMode", "run_id": "R", "payload": {"mode": mode}
        })
    };
    let revision = seq(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?;
    let request = set("plan", revision, "PLAN");
    let (status, accepted) = command(&host, &request).await?;
    assert_eq!(status, 202, "SetMode must be accepted: {accepted}");
    assert_eq!(
        command(&host, &request).await?,
        (202, accepted.clone()),
        "idempotent replay"
    );
    assert_eq!(
        query(&project, "SELECT mode FROM runs WHERE run_id = 'R'")?,
        "BUILD"
    );
    assert_eq!(
        query(
            &project,
            "SELECT json_extract(payload_json, '$.from') || '>' || json_extract(payload_json, '$.to') FROM events WHERE kind = 'run.mode_change_pending'"
        )?,
        "BUILD>PLAN"
    );
    let stale = command(&host, &set("stale", revision, "AUTO")).await?;
    assert_eq!(stale.0, 409);
    assert_eq!(stale.1["code"], "STALE_REVISION");
    assert_eq!(query(&project, "SELECT count(*) FROM attempts")?, "1");
    assert_eq!(
        query(&project, "SELECT state FROM tasks WHERE task_id = 'T2'")?,
        "READY"
    );
    std::fs::write(&release, "go")?;
    until(
        &project,
        "SELECT mode FROM runs WHERE run_id = 'R'",
        "PLAN",
        Duration::from_secs(15),
    )
    .await?;
    assert_eq!(
        query(
            &project,
            "SELECT state FROM attempts WHERE task_id = 'T1' ORDER BY started_at LIMIT 1"
        )?,
        "SETTLED"
    );
    let changed = seq(
        &project,
        "SELECT seq FROM events WHERE kind = 'run.mode_changed'",
    )?;
    let ended = seq(
        &project,
        "SELECT seq FROM events WHERE kind = 'attempt.moved' AND json_extract(payload_json, '$.to') = 'SETTLED' ORDER BY seq LIMIT 1",
    )?;
    assert!(
        changed > ended,
        "mode must change after the active writer ends"
    );
    assert_eq!(
        query(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind = 'schedule.round' AND seq > (SELECT seq FROM events WHERE kind = 'run.mode_change_pending') AND seq < {changed}"
            )
        )?,
        "0"
    );
    assert!(
        seq(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?
            > accepted["revision"].as_i64().ok_or("revision")?
    );
    assert!(
        agents
            .native
            .lock()
            .map(|calls| calls.is_empty())
            .unwrap_or(false),
        "mode switching must not interrupt the writer"
    );
    host.shutdown().await;
    Ok(())
}

/// The writer's `Mode` requests (each one a transaction of SetMode's safe point), counted before each begins, and the
/// runner's ticks (after their staffing).
#[derive(Debug, Default)]
struct ModeJobs {
    mode: std::sync::atomic::AtomicU64,
    tick: Arc<std::sync::atomic::AtomicU64>,
}

impl hoh_core::persistence::FaultHooks for ModeJobs {
    fn before_job(&self, job: &'static str) {
        if job == "Mode" {
            self.mode.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paced_run_with_no_pending_mode_change_takes_no_mode_step() -> R {
    // M3F-03 (b): the runner's tick takes SetMode's safe-point step only for a run with a pending mode change
    // (`waiting.mode_changes`), not for every paced run; a pending change is still applied once its writer ends.
    let dir = tempfile::Builder::new().prefix("m3f03-mode-").tempdir()?;
    let release = dir.path().join("release");
    let script = format!(
        "while [ ! -f '{}' ]; do sleep 0.02; done",
        release.display()
    );
    let agents = Arc::new(Agents::new(&[("T1", &script)]));
    let _leaders = Leaders(agents.leaders.clone());
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(
        &project,
        &format!("{WORLD}UPDATE runs SET mode = 'BUILD' WHERE run_id = 'R';"),
    )?;
    let jobs = Arc::new(ModeJobs::default());
    let mut config = config(&project);
    config.runner = Some(hoh_app::host::RunnerConfig {
        executor: agents.clone(),
        context: context(),
    });
    config.store.faults = jobs.clone();
    config.hooks = Arc::new(CountTicks(jobs.tick.clone()));
    let host = start_when_free(config).await?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "RUNNING",
        Duration::from_secs(10),
    )
    .await?;
    // Five whole ticks with R paced and no mode change pending.
    let from = jobs.tick.load(Ordering::SeqCst) + 1;
    let end = Instant::now() + Duration::from_secs(30);
    while jobs.tick.load(Ordering::SeqCst) < from + 5 {
        if Instant::now() > end {
            return Err("the runner did not tick five times".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        jobs.mode.load(Ordering::SeqCst),
        0,
        "a Mode request for a run with no pending mode change"
    );
    let revision = seq(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?;
    let request = json!({
        "schema_version": "1.0", "command_id": "plan", "idempotency_key": "plan",
        "expected_revision": revision, "kind": "SetMode", "run_id": "R", "payload": {"mode": "PLAN"}
    });
    let (status, accepted) = command(&host, &request).await?;
    assert_eq!(status, 202, "SetMode must be accepted: {accepted}");
    std::fs::write(&release, "go")?;
    until(
        &project,
        "SELECT mode FROM runs WHERE run_id = 'R'",
        "PLAN",
        Duration::from_secs(15),
    )
    .await?;
    assert!(jobs.mode.load(Ordering::SeqCst) > 0);
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_007_02_latest_pending_target_survives_host_restart() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m3t09-pending-")
        .tempdir()?;
    let project = dir.path();
    let host = Host::start(config(project)).await?;
    seed(
        project,
        &format!(
            "{WORLD}
        UPDATE runs SET mode = 'BUILD' WHERE run_id = 'R';
        INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision)
        VALUES ('held', 'T1', 'PREPARED', 1, 1, 1);"
        ),
    )?;
    for (id, mode) in [("first", "PLAN"), ("last", "AUTO")] {
        let revision = seq(project, "SELECT revision FROM runs WHERE run_id = 'R'")?;
        let response = command(&host, &json!({"schema_version":"1.0", "command_id":id,
            "idempotency_key":id, "expected_revision":revision, "kind":"SetMode", "run_id":"R", "payload":{"mode":mode}})).await?;
        assert_eq!(response.0, 202, "{response:?}");
    }
    assert_eq!(
        query(project, "SELECT mode FROM runs WHERE run_id = 'R'")?,
        "BUILD"
    );
    host.shutdown().await;
    seed(
        project,
        "UPDATE attempts SET state = 'SETTLED' WHERE attempt_id = 'held';",
    )?;
    let host = start_when_free(config(project)).await?;
    until(
        project,
        "SELECT mode FROM runs WHERE run_id = 'R'",
        "AUTO",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(
        query(
            project,
            "SELECT count(*) FROM events WHERE kind = 'run.mode_changed'"
        )?,
        "1"
    );
    assert_eq!(
        query(
            project,
            "SELECT json_extract(payload_json, '$.command_id') FROM events WHERE kind = 'run.mode_changed'"
        )?,
        "last"
    );
    let revision = seq(project, "SELECT revision FROM runs WHERE run_id = 'R'")?;
    let response = command(&host, &json!({"schema_version":"1.0", "command_id":"immediate",
        "idempotency_key":"immediate", "expected_revision":revision, "kind":"SetMode", "run_id":"R", "payload":{"mode":"PLAN"}})).await?;
    assert_eq!(response.0, 202);
    assert_eq!(
        query(project, "SELECT mode FROM runs WHERE run_id = 'R'")?,
        "PLAN"
    );
    assert_eq!(
        query(
            project,
            "SELECT count(*) FROM events WHERE kind = 'run.mode_changed'"
        )?,
        "2"
    );
    host.shutdown().await;
    Ok(())
}

/// Work keeps running while a scripted Commander answers a user query.
#[derive(Debug)]
struct InputTeam {
    worker: Arc<Agents>,
    commander: Arc<world::Team>,
}
impl hoh_app::host::Executor for InputTeam {
    fn deliver(
        &self,
        work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        if work.role == "commander" {
            self.commander.deliver(work)
        } else {
            self.worker.deliver(work)
        }
    }
    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        if work.role == "commander" {
            self.commander.start(work)
        } else {
            self.worker.start(work)
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_017_01_ask_uses_outbox_and_a_read_only_commander_turn_while_writer_runs() -> R {
    let dir = tempfile::Builder::new().prefix("m3t09-ask-").tempdir()?;
    let release = dir.path().join("release");
    let script = format!(
        "while [ ! -f '{}' ]; do sleep 0.05; done",
        release.display()
    );
    let worker = Arc::new(Agents::new(&[("T1", &script)]));
    let commander = world::Team::answering(
        |turn| {
            if turn.summary["user_input"]["kind"] == "ASK" {
                vec![world::transition("VERIFYING")]
            } else {
                Vec::new()
            }
        },
        |turn| {
            if turn.summary["user_input"]["text"] == "empty" {
                return None;
            }
            Some(format!(
                "T1 正在运行：{}",
                turn.summary["user_input"]["text"]
                    .as_str()
                    .unwrap_or("missing question")
            ))
        },
    );
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    // The adopted spec has its CURRENT PASS review: without one, the project (no committed spec) waits for its review
    // commit and `spec_review.waiting` wakes the bound Commander as well (docs/adr/ADR-035.md decision 5).
    seed(&project, &format!("{WORLD}
        DELETE FROM tasks WHERE task_id IN ('T2','T3');
        INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES (:p, 'reviewed-s1', NULL,
          'spec_review.reported', json_object('review_id', 'rv-s1', 'spec_id', 's1', 'spec_revision', 1, 'status', 'PASS',
          'state', 'CURRENT', 'reasons', json_array(), 'session_id', 'sv', 'findings', json_array()), '2026-11-07T00:00:00Z');
        INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES ('sc','codex','commander','1','{{}}');
        INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at)
          VALUES ('R','commander','codex','sc',1,1,'2026-11-21T00:00:00Z');"))?;
    let mut settings = config(&project);
    let mut context = context();
    context
        .required_capabilities
        .insert("commander".to_owned(), Default::default());
    context.commander_dir = Some(dir.path().join("commander"));
    settings.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(InputTeam {
            worker: worker.clone(),
            commander: commander.clone(),
        }),
        context,
    });
    let host = start_when_free(settings).await?;
    until(
        &project,
        "SELECT count(*) FROM attempts WHERE task_id = 'T1' AND state = 'RUNNING'",
        "1",
        Duration::from_secs(20),
    )
    .await?;
    let run_revision = query(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?;
    let task_revision = query(&project, "SELECT revision FROM tasks WHERE task_id = 'T1'")?;
    let body = json!({"schema_version":"1.0","command_id":"ask-1","idempotency_key":"ask-1",
        "kind":"SendInput","run_id":"R","expected_revision":run_revision.parse::<i64>()?,
        "payload":{"text":"现在进展如何？","target_role":null,"input_kind":"ASK"}});
    let (status, accepted) = command(&host, &body).await?;
    assert_eq!(status, 202, "{accepted}");
    assert_eq!(
        query(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?,
        run_revision,
        "ASK must not touch the run revision"
    );
    assert_eq!(
        command(&host, &body).await?,
        (status, accepted),
        "command replay"
    );
    until(
        &project,
        "SELECT state FROM input_queue",
        "APPLIED",
        Duration::from_secs(20),
    )
    .await?;
    let inputs = input_rows(&db(&project), "SELECT * FROM input_queue")?;
    let id = inputs[0]["input_id"].as_str().ok_or("input id")?;
    assert_eq!(
        query(&project, "SELECT revision FROM runs WHERE run_id = 'R'")?,
        run_revision
    );
    assert_eq!(
        query(&project, "SELECT revision FROM tasks WHERE task_id = 'T1'")?,
        task_revision
    );
    assert_eq!(
        query(&project, "SELECT state FROM attempts WHERE task_id = 'T1'")?,
        "RUNNING"
    );
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM attempts a JOIN tasks t USING(task_id) WHERE t.role <> 'commander'"
        )?,
        "1"
    );
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM decisions WHERE state = 'APPLIED'"
        )?,
        "0",
        "ASK cannot apply model decisions"
    );
    assert_eq!(
        query(
            &project,
            &format!("SELECT state FROM outbox WHERE message_id = '{id}'")
        )?,
        "ACKED"
    );
    assert_eq!(
        query(
            &project,
            &format!("SELECT count(*) FROM receipts WHERE message_id = '{id}'")
        )?,
        "1"
    );
    let events = input_rows(
        &db(&project),
        "SELECT kind,payload_json FROM events WHERE kind IN ('input.queued','input.delivered','input.applied') ORDER BY seq",
    )?;
    assert_eq!(
        events
            .as_array()
            .ok_or("events")?
            .iter()
            .map(|v| v["kind"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        ["input.queued", "input.delivered", "input.applied"]
    );
    let applied: Value =
        serde_json::from_str(events[2]["payload_json"].as_str().ok_or("payload")?)?;
    assert_eq!(applied["answer"], "T1 正在运行：现在进展如何？");
    let turns = commander.turns();
    assert_eq!(turns.len(), 1);
    assert!(
        turns[0].0.summary["wake"]["fingerprint"]
            .as_str()
            .unwrap_or("")
            .contains("user_input")
    );
    assert_eq!(turns[0].0.summary["user_input"]["input_id"], id);
    for (key, kind, text, applied) in [
        ("plain", "REPLY", "普通输入", true),
        ("empty", "ASK", "empty", false),
    ] {
        let revision: i64 =
            query(&project, "SELECT revision FROM runs WHERE run_id='R'")?.parse()?;
        let body = json!({"schema_version":"1.0","command_id":key,"idempotency_key":key,"kind":"SendInput","run_id":"R","expected_revision":revision,
            "payload":{"text":text,"target_role":null,"input_kind":kind}});
        let (status, reply) = command(&host, &body).await?;
        assert_eq!(status, 202, "{reply}");
        let input = hoh_core::ids::child_id(key, "input");
        until(
            &project,
            &format!("SELECT state FROM input_queue WHERE input_id='{input}'"),
            if applied { "APPLIED" } else { "REJECTED" },
            Duration::from_secs(20),
        )
        .await?;
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT json_extract(payload_json,'$.{}') FROM input_queue WHERE input_id='{input}'",
                    if applied { "answer" } else { "reason" }
                )
            )?,
            if applied {
                "T1 正在运行：普通输入"
            } else {
                "empty_answer"
            }
        );
    }
    assert_eq!(
        query(&project, "SELECT revision FROM tasks WHERE task_id='T1'")?,
        task_revision
    );
    assert_eq!(commander.turns().len(), 3);
    std::fs::write(&release, b"done")?;
    until(
        &project,
        "SELECT state FROM attempts WHERE task_id = 'T1'",
        "SETTLED",
        Duration::from_secs(20),
    )
    .await?;
    host.shutdown().await;
    Ok(())
}

fn input_rows(path: &Path, sql: &str) -> R<Value> {
    Ok(serde_json::from_str(&python(
        path,
        "import sqlite3,sys,json; c=sqlite3.connect(sys.argv[1],timeout=10); c.row_factory=sqlite3.Row; print(json.dumps([dict(r) for r in c.execute(sys.stdin.read())]))",
        sql,
    )?)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_017_01_ask_on_a_stopped_run_publishes_a_new_result() -> R {
    for state in ["INCOMPLETE", "BLOCKED", "PAUSED"] {
        let dir = tempfile::Builder::new()
            .prefix("m3t09-stopped-ask-")
            .tempdir()?;
        let host = Host::start(config(dir.path())).await?;
        let start = json!({"schema_version":"1.0","command_id":"start-ask","idempotency_key":"start-ask",
            "kind":"StartRun","run_id":null,"expected_revision":0,"payload":{"goal":"ask","mode":"AUTO","interactive":true}});
        let (status, started) = command(&host, &start).await?;
        assert_eq!(status, 202, "{started}");
        // No executor: isolate each stopped-state command boundary from scheduling.
        seed(dir.path(), &format!("UPDATE runs SET state='{state}'"))?;
        let revision = started["revision"].as_i64().ok_or("revision")?;
        let ask = json!({"schema_version":"1.0","command_id":"stopped-ask","idempotency_key":"stopped-ask",
            "kind":"SendInput","run_id":started["run_id"],"expected_revision":revision,
            "payload":{"text":"why stopped?","target_role":null,"input_kind":"ASK"}});
        let (status, accepted) = command(&host, &ask).await?;
        assert_eq!(status, 202, "{state}: {accepted}");
        assert_eq!(accepted["revision"], revision + 1);
        assert_eq!(query(dir.path(), "SELECT state FROM runs")?, state);
        assert_eq!(
            query(dir.path(), "SELECT revision FROM runs")?,
            (revision + 1).to_string()
        );
        let result = input_rows(
            &db(dir.path()),
            "SELECT seq,kind,payload_json FROM events WHERE run_id IS NOT NULL ORDER BY seq DESC LIMIT 1",
        )?;
        assert_eq!(result[0]["kind"], "run.result", "{state}: {result}");
        let payload: Value =
            serde_json::from_str(result[0]["payload_json"].as_str().ok_or("result payload")?)?;
        assert_eq!(payload["state"], state);
        assert_eq!(payload["last_event_seq"], result[0]["seq"]);
        assert_eq!(
            query(
                dir.path(),
                "SELECT count(*) FROM events WHERE kind='run.result'"
            )?,
            "2"
        );
        assert_eq!(query(dir.path(), "SELECT count(*) FROM tasks")?, "0");
        assert_eq!(query(dir.path(), "SELECT count(*) FROM attempts")?, "0");
        // An idempotent replay returns the same acceptance and does not publish again.
        assert_eq!(command(&host, &ask).await?, (202, accepted));
        assert_eq!(
            query(
                dir.path(),
                "SELECT count(*) FROM events WHERE kind='run.result'"
            )?,
            "2"
        );
        host.shutdown().await;
    }
    Ok(())
}

#[derive(Debug)]
struct RoutingAgent {
    started: tokio::sync::mpsc::UnboundedSender<(hoh_app::host::Work, std::process::ChildStdin)>,
    steers: tokio::sync::mpsc::UnboundedSender<(
        String,
        tokio::sync::oneshot::Sender<hoh_agents::codex::SteerReceipt>,
    )>,
    leaders: Arc<Mutex<Vec<(u32, String)>>>,
}
impl hoh_app::host::Executor for RoutingAgent {
    fn deliver(
        &self,
        _: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ok(()));
        rx
    }
    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        let mut child = Command::new("sh")
            .args([
                "-c",
                "read -r go; [ \"$go\" = go ] || exit 1; read -r done; exit 0",
            ])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        let start = hoh_agents::identity::start_id(pid)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "start id".to_owned())?;
        self.leaders
            .lock()
            .map_err(|e| e.to_string())?
            .push((pid, start));
        let mut stdin = child.stdin.take().ok_or_else(|| "stdin".to_owned())?;
        let (tx, work) = (self.started.clone(), work.clone());
        Ok(hoh_app::host::Started {
            pid,
            gate: hoh_app::host::Gate::new(move || {
                use std::io::Write as _;
                stdin.write_all(b"go\n").map_err(|e| e.to_string())?;
                tx.send((work, stdin)).map_err(|e| e.to_string())
            }),
            ended: reaping(child),
            prompt: None,
            ran: None,
        })
    }
    fn steer(
        &self,
        work: &hoh_app::host::Work,
        _: &hoh_core::persistence::InputRow,
    ) -> tokio::sync::oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.steers.send((work.attempt_id.clone(), tx));
        rx
    }
}
#[derive(Debug)]
struct InputBarrier(tokio::sync::mpsc::UnboundedSender<String>);
impl hoh_app::host::HostHooks for InputBarrier {
    fn input_delivered(&self, id: &str) {
        let _ = self.0.send(id.to_owned());
    }
    fn cgroups_allowed(&self) -> bool {
        false
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_017_05_delivery_keeps_start_settings_and_uses_durable_roles() -> R {
    let dir = tempfile::tempdir()?;
    let project = dir.path();
    Host::start(config(project)).await?.shutdown().await;
    seed(
        project,
        &format!("{WORLD} UPDATE role_bindings SET role='custom_role',session_id=NULL;"),
    )?;
    let (notified, mut delivered) = tokio::sync::mpsc::unbounded_channel();
    let mut settings = config(project);
    settings.config.delivery.max_delivery_attempts = 1;
    settings.hooks = Arc::new(InputBarrier(notified));
    let host = start_when_free(settings).await?;
    // A broken file after start must not disable existing-run delivery or change its retry cap.
    std::fs::write(project.join(hoh_core::config::FILE), "invalid = [")?;
    for id in ["routed", "exhausted"] {
        host.store()
            .enqueue_input(hoh_core::persistence::NewInput {
                input_id: id.into(),
                run_id: "R".into(),
                kind: "ASK".into(),
                target_role: Some("custom_role".into()),
                payload: json!({"text":"pending input"}),
            })
            .await?;
    }
    // A persisted failed delivery has spent the startup cap, irrespective of later disk configuration.
    seed(
        project,
        "UPDATE outbox SET attempt_count=1 WHERE message_id='exhausted'; UPDATE role_bindings SET session_id='sd' WHERE role='custom_role';",
    )?;
    let observed = tokio::time::timeout(Duration::from_secs(3), delivered.recv()).await;
    assert!(
        matches!(observed, Ok(Some(ref id)) if id == "routed"),
        "custom role input must route despite an invalid configuration file: {observed:?}"
    );
    input_state_barrier(project, "exhausted", "REJECTED").await?;
    assert_eq!(
        query(
            project,
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='routed'"
        )?,
        "ACKED:1"
    );
    assert_eq!(
        query(
            project,
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='exhausted'"
        )?,
        "DEAD_LETTER:1"
    );
    assert_eq!(
        host.store()
            .reader()?
            .input("exhausted")?
            .ok_or("input")?
            .payload["reason"],
        "delivery_exhausted"
    );
    host.shutdown().await;
    Ok(())
}
async fn input_state_barrier(project: &Path, id: &str, state: &str) -> R {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if query(
                project,
                &format!("SELECT state FROM input_queue WHERE input_id='{id}'"),
            )? == state
            {
                return R::Ok(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

/// The directory TEST-017-02's companion makes its project `p` in, under `base` (adapter-live runs it with the check's
/// own TMPDIR, S2D-RCA-009). As attach.rs's `Env::new_in` (M3C-01): the project host's socket `p/.hoh/host.sock` is
/// checked to fit as the directory is made, so a TMPDIR too long for it is refused at once, with the host's own words
/// and the cause, not by the host's start after the project and its database are made.
fn host_base_in(base: &Path) -> R<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix("m3t09-host-")
        .tempdir_in(base)?;
    pty::socket_fits(&dir.path().join("p"))?;
    Ok(dir)
}

#[test]
fn test_017_02_a_companion_base_whose_host_socket_would_not_fit_is_refused_at_once() -> R {
    // S2D-RCA-009 (the attach.rs pattern, M3C-01): a base so long that `<base>/m3t09-host-XXXXXX/p/.hoh/host.sock`
    // passes 107 bytes is refused when the companion makes its directory, with the host's own words and the cause
    // (TMPDIR), not by the host's start after its project and database are made.
    let base = tempfile::tempdir()?;
    let long = base.path().join("b".repeat(100));
    std::fs::create_dir_all(&long)?;
    let Err(e) = host_base_in(&long) else {
        return Err("a companion base was made whose host socket path does not fit".into());
    };
    let e = e.to_string();
    assert!(e.contains("longer than 107 bytes"), "{e}");
    assert!(e.contains("a shorter TMPDIR is needed"), "{e}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_017_02_host_selects_turn_or_next_attempt_with_explicit_barriers() -> R {
    for outcome in ["delivered", "unsupported", "unknown", "not_now"] {
        let supported = outcome != "unsupported";
        let carries = matches!(outcome, "unsupported" | "not_now");
        let dir = host_base_in(&std::env::temp_dir())?;
        let project = dir.path().join("p");
        std::fs::create_dir(&project)?;
        Host::start(config(&project)).await?.shutdown().await;
        seed(
            &project,
            &format!(
                "{WORLD} DELETE FROM tasks WHERE task_id='T3'; UPDATE tasks SET writer=0; UPDATE sessions SET capabilities_json=json_set(capabilities_json,'$.mid_turn_steer',json('{}'));",
                if supported { "true" } else { "false" }
            ),
        )?;
        let (started, mut turns) = tokio::sync::mpsc::unbounded_channel();
        let (steers, mut steering) = tokio::sync::mpsc::unbounded_channel();
        let (notified, mut delivered) = tokio::sync::mpsc::unbounded_channel();
        let leaders = Arc::default();
        let _cleanup = Leaders(Arc::clone(&leaders));
        let agent = Arc::new(RoutingAgent {
            started,
            steers,
            leaders,
        });
        let mut settings = config(&project);
        let mut ctx = context();
        ctx.reader_slots = Some(1);
        settings.hooks = Arc::new(InputBarrier(notified));
        settings.runner = Some(hoh_app::host::RunnerConfig {
            executor: agent,
            context: ctx,
        });
        let host = start_when_free(settings).await?;
        let (first, mut release) = tokio::time::timeout(Duration::from_secs(20), turns.recv())
            .await?
            .ok_or("first turn")?;
        assert_eq!(first.task_id, "T1");
        let rev = query(&project, "SELECT revision FROM runs WHERE run_id='R'")?.parse::<i64>()?;
        let body = json!({"schema_version":"1.0","command_id":"steer","idempotency_key":"steer","kind":"SendInput","run_id":"R","expected_revision":rev,"payload":{"input_kind":"STEER","target_role":"developer","text":"ordered input"}});
        assert_eq!(command(&host, &body).await?.0, 202);
        let id = hoh_core::ids::child_id("steer", "input");
        if supported {
            let (attempt, ack) = tokio::time::timeout(Duration::from_secs(20), steering.recv())
                .await?
                .ok_or("steer")?;
            assert_eq!(attempt, first.attempt_id);
            ack.send(match outcome {
                "unknown" => hoh_agents::codex::SteerReceipt::Rejected {
                    reason: "UNKNOWN_DELIVERY".into(),
                },
                "not_now" => hoh_agents::codex::SteerReceipt::NotNow,
                _ => hoh_agents::codex::SteerReceipt::Delivered {
                    turn_id: "native-turn".into(),
                },
            })
            .map_err(|_| "lost reply")?;
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(20), delivered.recv())
                .await?
                .as_deref(),
            Some(id.as_str())
        );
        assert_eq!(
            query(
                &project,
                &format!("SELECT state FROM input_queue WHERE input_id='{id}'")
            )?,
            if carries {
                "QUEUED"
            } else if outcome == "unknown" {
                "REJECTED"
            } else {
                "DELIVERED"
            }
        );
        use std::io::Write as _;
        release.write_all(b"done\n")?;
        drop(release);
        let (second, mut release) = tokio::time::timeout(Duration::from_secs(20), turns.recv())
            .await?
            .ok_or("second turn")?;
        assert_eq!(second.task_id, "T2");
        assert_eq!(second.assignment.inputs.len(), usize::from(carries));
        if carries {
            assert_eq!(second.assignment.inputs[0]["text"], "ordered input");
        }
        release.write_all(b"done\n")?;
        drop(release);
        input_state_barrier(
            &project,
            &id,
            if outcome == "unknown" {
                "REJECTED"
            } else {
                "APPLIED"
            },
        )
        .await?;
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE kind='input.delivered' AND json_extract(payload_json,'$.input_id')='{id}'"
                )
            )?,
            if outcome == "unknown" { "0" } else { "1" }
        );
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT json_extract(payload_json,'$.boundary') FROM events WHERE kind='input.delivered' AND json_extract(payload_json,'$.input_id')='{id}'"
                )
            )?,
            if carries {
                "next_attempt"
            } else if outcome == "unknown" {
                ""
            } else {
                "turn"
            }
        );
        if outcome == "unknown" {
            assert_eq!(
                host.store().reader()?.input(&id)?.ok_or("input")?.payload["reason"],
                "UNKNOWN_DELIVERY"
            );
        }
        assert!(steering.try_recv().is_err());
        host.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_017_02_cancel_completes_while_steer_ack_is_held() -> R {
    let dir = tempfile::Builder::new().prefix("m3t09-cancel-").tempdir()?;
    let project = dir.path().join("p");
    std::fs::create_dir(&project)?;
    Host::start(config(&project)).await?.shutdown().await;
    seed(
        &project,
        &format!(
            "{WORLD} DELETE FROM tasks WHERE task_id<>'T1'; UPDATE tasks SET writer=0; UPDATE sessions SET capabilities_json=json_set(capabilities_json,'$.mid_turn_steer',json('true'));"
        ),
    )?;
    let (started, mut turns) = tokio::sync::mpsc::unbounded_channel();
    let (steers, mut steering) = tokio::sync::mpsc::unbounded_channel();
    let leaders = Arc::default();
    let _cleanup = Leaders(Arc::clone(&leaders));
    let mut settings = config(&project);
    settings.cancel = hoh_core::cancel::Graces {
        native: Duration::ZERO,
        term: Duration::ZERO,
        kill_every: Duration::from_millis(1),
    };
    settings.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(RoutingAgent {
            started,
            steers,
            leaders,
        }),
        context: context(),
    });
    let host = start_when_free(settings).await?;
    let (_work, _release) = tokio::time::timeout(Duration::from_secs(20), turns.recv())
        .await
        .map_err(|e| format!("stage=work-start: {e}"))?
        .ok_or("stage=work-start: channel closed")?;
    let rev = query(&project, "SELECT revision FROM runs WHERE run_id='R'")?.parse::<i64>()?;
    let body = json!({"schema_version":"1.0","command_id":"late","idempotency_key":"late","kind":"SendInput","run_id":"R","expected_revision":rev,"payload":{"input_kind":"STEER","target_role":"developer","text":"late reply"}});
    assert_eq!(command(&host, &body).await?.0, 202);
    let (_, ack) = tokio::time::timeout(Duration::from_secs(20), steering.recv())
        .await
        .map_err(|e| format!("stage=steer-request: {e}"))?
        .ok_or("stage=steer-request: channel closed")?;
    assert_eq!(
        control(&host, &project, "CancelRun", "cancel-steer")
            .await?
            .0,
        202
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            // Observe the product asynchronously. Spawning and synchronously waiting
            // for a Python process on every poll blocks this runtime and adds more
            // processes to the canceller's /proc scans under parallel suite load.
            let (status, run) = get(&host, "/v1/runs/R").await?;
            assert_eq!(status, 200, "stage=cancelled-with-ack-held: {run}");
            if run["state"] == "CANCELLED" {
                return R::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|e| format!("stage=cancelled-with-ack-held: {e}"))??;
    ack.send(hoh_agents::codex::SteerReceipt::Delivered {
        turn_id: "late".into(),
    })
    .map_err(|_| "ack must still be held, not timed out")?;
    let id = hoh_core::ids::child_id("late", "input");
    input_state_barrier(&project, &id, "REJECTED")
        .await
        .map_err(|e| format!("stage=late-ack-rejected: {e}"))?;
    assert_eq!(
        query(
            &project,
            "SELECT count(*) FROM events WHERE kind='input.applied'"
        )?,
        "0"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_017_02_held_steer_does_not_hold_other_roles_or_sweep() -> R {
    let dir = tempfile::tempdir()?;
    let project = dir.path();
    Host::start(config(project)).await?.shutdown().await;
    seed(project, &format!("{WORLD} DELETE FROM tasks WHERE task_id<>'T1'; UPDATE tasks SET writer=0;
        UPDATE sessions SET capabilities_json=json_set(capabilities_json,'$.mid_turn_steer',json('true'));
        INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at)
        VALUES ('R','qa','pi','sd',1,1,'2026-11-24T00:00:00Z'),('R','commander','codex','sd',1,1,'2026-11-24T00:00:00Z');"))?;
    let (started, mut turns) = tokio::sync::mpsc::unbounded_channel();
    let (steers, mut steering) = tokio::sync::mpsc::unbounded_channel();
    let leaders = Arc::default();
    let _cleanup = Leaders(Arc::clone(&leaders));
    let mut settings = config(project);
    settings.runner = Some(hoh_app::host::RunnerConfig {
        executor: Arc::new(RoutingAgent {
            started,
            steers,
            leaders,
        }),
        context: context(),
    });
    let host = start_when_free(settings).await?;
    let (_, _release) = tokio::time::timeout(Duration::from_secs(20), turns.recv())
        .await?
        .ok_or("work")?;
    host.store()
        .enqueue_input(hoh_core::persistence::NewInput {
            input_id: "held".into(),
            run_id: "R".into(),
            kind: "STEER".into(),
            target_role: Some("developer".into()),
            payload: json!({"text":"held"}),
        })
        .await?;
    let (_, ack) = tokio::time::timeout(Duration::from_secs(20), steering.recv())
        .await?
        .ok_or("steer")?;
    for (id, role) in [
        ("same-role", "developer"),
        ("other-role", "qa"),
        ("ask", "commander"),
        ("stale", "qa"),
    ] {
        host.store()
            .enqueue_input(hoh_core::persistence::NewInput {
                input_id: id.into(),
                run_id: "R".into(),
                kind: "ASK".into(),
                target_role: Some(role.into()),
                payload: json!({"text":id}),
            })
            .await?;
    }
    // Make only this input obsolete, after its acceptance; the sweep must run while the steer is held.
    seed(
        project,
        "UPDATE input_queue SET payload_json=json_set(payload_json,'$.role_epoch',0) WHERE input_id='stale'",
    )?;
    let ready = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let reader = host.store().reader()?;
            if reader
                .input("other-role")?
                .is_some_and(|i| i.payload["boundary"] == "next_attempt")
                && reader
                    .input("ask")?
                    .is_some_and(|i| i.state != hoh_core::lifecycle::InputState::Queued)
                && reader
                    .input("stale")?
                    .is_some_and(|i| i.state == hoh_core::lifecycle::InputState::Rejected)
            {
                return R::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        matches!(ready, Ok(Ok(()))),
        "other-role delivery and sweep waited on the held steer: {ready:?}"
    );
    assert_eq!(
        query(
            project,
            "SELECT state||':'||attempt_count FROM outbox WHERE message_id='same-role'"
        )?,
        "PENDING:0"
    );
    assert!(
        steering.try_recv().is_err(),
        "same-role deliveries must remain serial"
    );
    // Dropping the loop on shutdown leaves the durable reservation to recovery, with no detached delivery task.
    tokio::time::timeout(Duration::from_secs(3), host.shutdown()).await?;
    assert!(ack.is_closed());
    Ok(())
}
