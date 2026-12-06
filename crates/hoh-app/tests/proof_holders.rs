//! What holds an attempt's termination proof, and what no longer does (DC-FLAKE35, docs/adr/ADR-021.md decision 8d;
//! REQ-043): the product host as a subreaper that reaps the members of its attempts' groups it adopted, and the
//! decoys, unreadable processes of this user started after an attempt's lower bound, that a cancel, a settle or a
//! reconcile no longer waits for when their verified chain shows them not the attempt's.
//!
//! Every test holds one binary-wide lock from its start to its end (DCF35R-403): while a decoy lives no other test of
//! this process has an attempt it could hold. A test that panics does not poison it for the others (DCF35R-606).

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;
mod pty;
mod world;

use serde_json::json;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use world::product_host::{ProductHost, wait_for_adoption};
use world::{R, World};

/// One test of this binary at a time: taken while it is free, given back when its [`One`] is dropped, a panic's unwind
/// included (no guard is held across a test's awaits, and a panic poisons nothing: DCF35R-606).
static TAKEN: Mutex<bool> = Mutex::new(false);
static FREED: std::sync::Condvar = std::sync::Condvar::new();

/// This test's turn.
struct One;

fn one() -> One {
    let mut taken = TAKEN.lock().unwrap_or_else(PoisonError::into_inner);
    while *taken {
        taken = FREED.wait(taken).unwrap_or_else(PoisonError::into_inner);
    }
    *taken = true;
    One
}

impl Drop for One {
    fn drop(&mut self) {
        *TAKEN.lock().unwrap_or_else(PoisonError::into_inner) = false;
        FREED.notify_all();
    }
}

/// How long a test waits for the product to get where it looks.
const WAIT: Duration = Duration::from_secs(120);

/// `pid`'s parent as its `stat` says.
fn parent_of(pid: u32) -> R<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.split(' ').nth(1))
        .ok_or("no parent")?
        .parse()?)
}

/// The pid a file names once it is written whole (60 s at most).
fn written_pid(file: &std::path::Path) -> R<u32> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(pid) = text.trim().parse()
        {
            return Ok(pid);
        }
        if Instant::now() > end {
            return Err(format!("{} never named a process", file.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A shell command that leaves a process (a `sleep` of 600 s) in its process group behind a subshell that exits,
/// writing its pid to `file`: its parent gone, it is adopted by the nearest subreaper. FLAKE-19: keep the original
/// parent alive for 2 s after publishing the pid, so the file alone cannot establish the adoption premise.
fn leave_member(file: &std::path::Path) -> String {
    let file = file.display();
    format!(
        "(sleep 600 </dev/null >/dev/null 2>&1 & echo $! > '{file}.tmp'; mv '{file}.tmp' '{file}'; sleep 2)"
    )
}

/// The world's project committed with the fixture specification, its agents registered, the fake developer working
/// `seconds` after it ran `shell`; the product host started and a run started on it, its developer attempt RUNNING:
/// the host, the run, the developer's attempt.
fn developing(world: &World, seconds: f64, shell: &str) -> R<(ProductHost, String, String)> {
    world.configure(&world::TEAM, "")?;
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    world.developer(&world::Developer {
        seconds,
        commit: false,
        ..world::Developer::default()
    })?;
    world.developer_shell(shell)?;
    let host = ProductHost::start(world)?;
    world.seed_spec()?;
    let (status, accepted) = host.call(
        "POST",
        "/v1/commands",
        Some(&json!({
            "schema_version": "1.0", "command_id": "c-start", "idempotency_key": "start",
            "expected_revision": 0, "kind": "StartRun", "run_id": null,
            "payload": {"goal": "完成fixture目标", "mode": "AUTO", "interactive": false},
        })),
    )?;
    if status != 202 {
        return Err(format!("StartRun: {status} {accepted}").into());
    }
    let run = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    let developer = format!(
        "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = '{run}' \
         AND t.role = 'developer' AND a.state = 'RUNNING' ORDER BY a.attempt_id LIMIT 1"
    );
    let end = Instant::now() + WAIT;
    let attempt = loop {
        let found = world.query(&developer)?;
        if !found.is_empty() {
            break found;
        }
        if Instant::now() > end {
            return Err(format!("run {run} never ran its developer").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok((host, run, attempt))
}

#[test]
fn a_cancel_reaps_an_orphan_of_its_group_adopted_by_the_host() -> R {
    // DC-FLAKE35 ("回收", DCF35R-204): the developer's agent leaves a member of its group behind a subshell that
    // exits; the product host adopts it. CancelRun's ladder kills the group; the member's zombie is the host's own and
    // holds the group's number until the host reaps it: the run is CANCELLED once it has.
    let _one = one();
    let world = World::new()?;
    let member = world.root().join("member");
    let (host, run, _) = developing(&world, 600.0, &leave_member(&member))?;
    let pid = written_pid(&member)?;
    wait_for_adoption(pid, host.pid, Duration::from_secs(60))?;
    host.command(&run, "cancel", "CancelRun", json!({"reason": "cancel"}))?;
    world.wait(
        &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
        "CANCELLED",
        Duration::from_secs(60),
    )?;
    Ok(())
}

#[test]
fn the_runners_first_path_ends_when_a_group_member_was_adopted_by_the_host() -> R {
    // DC-FLAKE35 ("回收", DCF35R-204): the developer's agent leaves a member of its group behind a subshell that exits
    // (the product host adopts it) and ends; its supervisor kills the group as the agent ends. The member's zombie is
    // the host's own: reaped, the group is gone within the executor's grace, and the attempt ends without
    // `runner.unreaped`.
    let _one = one();
    let world = World::new()?;
    let member = world.root().join("member");
    let (host, run, attempt) = developing(&world, 3.0, &leave_member(&member))?;
    let pid = written_pid(&member)?;
    wait_for_adoption(pid, host.pid, Duration::from_secs(60))?;
    let end = Instant::now() + WAIT;
    loop {
        let state = world.query(&format!(
            "SELECT state FROM attempts WHERE attempt_id = '{attempt}'"
        ))?;
        let unreaped = world.query(&format!(
            "SELECT count(*) FROM events WHERE kind = 'runner.unreaped' \
             AND json_extract(payload_json, '$.attempt_id') = '{attempt}'"
        ))?;
        assert_eq!(
            unreaped, "0",
            "attempt {attempt} of run {run}: runner.unreaped"
        );
        if state != "RUNNING" && state != "STARTING" {
            break;
        }
        assert!(
            Instant::now() < end,
            "attempt {attempt} of run {run} is still {state}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------------
// The decoys (DC-FLAKE35, "测试计划", 诱饵的做法): an unrelated non-dumpable process D forked, when told, by a holding
// process K, a short-lived service of the user's systemd manager (forked by systemd --user, in no test process's
// subtree). K starts before the attempt's lower bound; D only once the attempt's leader runs.

/// The holding process: waits for its trigger (at most `sys.argv[3]` seconds, then exits without forking), forks D
/// (which makes itself non-dumpable and sleeps), writes D's pid, and waits for it.
const HOLDER_PY: &str = "import ctypes, os, sys, time
trigger, out, deadline = sys.argv[1], sys.argv[2], time.monotonic() + float(sys.argv[3])
while not os.path.exists(trigger):
    if time.monotonic() > deadline:
        sys.exit(0)
    time.sleep(0.01)
pid = os.fork()
if pid == 0:
    ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)
    time.sleep(600)
    os._exit(0)
with open(out + '.tmp', 'w') as f:
    f.write(str(pid))
os.rename(out + '.tmp', out)
os.waitpid(pid, 0)
";

static DECOYS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How long K waits for its trigger at most, in seconds: well past any test's waits (DCF35I-101).
const TRIGGER_WAIT: u32 = 600;

/// A process as this test holds it: its pid and its start time.
type Held = (u32, String);

/// `name`'s path on this process's PATH.
fn on_path(name: &str) -> R<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| format!("no {name} on PATH").into())
}

/// `pid`'s `stat` field `n` after the name (0: the state).
fn stat_field(pid: u32, n: usize) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(") ")?;
    rest.split(' ').nth(n).map(str::to_owned)
}

/// Whether `held` is still that process, running (not a zombie).
fn runs(held: &Held) -> bool {
    stat_field(held.0, 19).as_deref() == Some(held.1.as_str())
        && stat_field(held.0, 0).is_some_and(|state| state != "Z" && state != "X")
}

/// SIGKILL to `held` through a pidfd, only while it is that process.
fn kill_held(held: &Held) {
    let Some(raw) = i32::try_from(held.0)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    let Ok(pidfd) = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty()) else {
        return;
    };
    if stat_field(held.0, 19).as_deref() == Some(held.1.as_str()) {
        let _ = rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL);
    }
}

/// A decoy: K running as a user service, D once forked.
struct Decoy {
    unit: String,
    trigger: std::path::PathBuf,
    out: std::path::PathBuf,
    k: Held,
    d: Option<Held>,
}

impl Decoy {
    /// K started as a short-lived user service (the user's manager must be there: else the test fails), in `dir`. Its
    /// unit lives [`world::product_host::UNIT_LIVES_AT_MOST`] at most, so a test killed before its drop leaves none
    /// running (DCF35I-101).
    fn start(dir: &std::path::Path) -> R<Decoy> {
        let n = DECOYS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let unit = format!("hoh-test-{}-k{n}", std::process::id());
        let (trigger, out) = (dir.join(format!("k{n}.go")), dir.join(format!("k{n}.d")));
        // Under an M4 measurement the unit carries its mark (docs/adr/ADR-042.md decision 4b), so its guardian
        // registers the decoy and its cleanup ends it.
        let mark = std::env::var_os("HOH_M4_ORIGIN").map(|m| {
            let mut set = std::ffi::OsString::from("--setenv=HOH_M4_ORIGIN=");
            set.push(m);
            set
        });
        let started = std::process::Command::new("systemd-run")
            .args([
                "--user",
                "--quiet",
                "--collect",
                &format!("--unit={unit}"),
                &format!(
                    "--property=RuntimeMaxSec={}",
                    world::product_host::UNIT_LIVES_AT_MOST
                ),
            ])
            .args(mark)
            .arg("--")
            .arg(on_path("python3")?)
            .args(["-c", HOLDER_PY])
            .arg(&trigger)
            .arg(&out)
            .arg(TRIGGER_WAIT.to_string())
            .stdin(std::process::Stdio::null())
            .output()?;
        if !started.status.success() {
            return Err(format!(
                "systemd-run --user: {}",
                String::from_utf8_lossy(&started.stderr)
            )
            .into());
        }
        let mut decoy = Decoy {
            unit,
            trigger,
            out,
            k: (0, String::new()),
            d: None,
        };
        let shown = std::process::Command::new("systemctl")
            .args(["--user", "show", "-p", "MainPID", "--value", &decoy.unit])
            .output()?;
        let pid: u32 = String::from_utf8(shown.stdout)?.trim().parse()?;
        let start = stat_field(pid, 19).ok_or("K is not running")?;
        decoy.k = (pid, start);
        // The boot clock's tick moves past K's start before anything reads a lower bound.
        std::thread::sleep(Duration::from_millis(50));
        Ok(decoy)
    }

    /// K forks D now: D, once it is non-dumpable.
    fn fork(&mut self) -> R<Held> {
        std::fs::write(&self.trigger, "")?;
        let pid = written_pid(&self.out)?;
        let start = stat_field(pid, 19).ok_or("D is not running")?;
        let end = Instant::now() + Duration::from_secs(10);
        while std::fs::read(format!("/proc/{pid}/environ"))
            .map_err(|e| e.kind())
            .err()
            != Some(std::io::ErrorKind::PermissionDenied)
        {
            assert!(
                Instant::now() < end,
                "premise: D's environment is refused (non-dumpable)"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        self.d = Some((pid, start.clone()));
        Ok((pid, start))
    }
}

impl Drop for Decoy {
    fn drop(&mut self) {
        if let Some(d) = &self.d {
            kill_held(d);
        }
        kill_held(&self.k);
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "stop", &self.unit])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// The links of `pid`'s parent chain (pid, start), itself first, as `stat` shows them now.
fn chain_of(pid: u32) -> Vec<(u32, u64)> {
    let mut chain = Vec::new();
    let mut at = pid;
    while at != 0 && chain.len() < 4096 {
        let (Some(parent), Some(start)) = (stat_field(at, 1), stat_field(at, 19)) else {
            break;
        };
        chain.push((at, start.parse().unwrap_or(0)));
        at = parent.parse().unwrap_or(0);
    }
    chain
}

/// An attempt's launcher record, as its `attempt.tracking` event has it.
fn launcher_of(world_db: &dyn Fn(&str) -> R<String>, attempt: &str) -> R<serde_json::Value> {
    let text = world_db(&format!(
        "SELECT json_extract(payload_json, '$.launcher') FROM events WHERE kind = 'attempt.tracking' \
         AND json_extract(payload_json, '$.attempt_id') = '{attempt}' ORDER BY seq LIMIT 1"
    ))?;
    Ok(serde_json::from_str(&text)?)
}

/// The premises a decoy test rests on (DC-FLAKE35, "每个测试先断言它依赖的前提"): D's environment is refused, D started no
/// earlier than the leader (M2R-500 counts it), K before the attempt's `floor` and not among the launcher's recorded
/// ancestors, the launcher no subreaper (an in-process host), and D's chain not through this test process.
fn decoy_premises(decoy: &Decoy, d: &Held, leader_start: u64, launcher: &serde_json::Value) -> R {
    let d_start: u64 = d.1.parse()?;
    assert!(
        d_start >= leader_start,
        "premise: D started no earlier than the leader"
    );
    let floor = launcher["floor"].as_u64().ok_or("premise: a floor")?;
    let k_start: u64 = decoy.k.1.parse()?;
    assert!(
        k_start < floor,
        "premise: K started before the floor ({k_start} < {floor})"
    );
    let ancestors = launcher["ancestors"]
        .as_array()
        .ok_or("premise: recorded ancestors")?;
    assert!(
        !ancestors
            .iter()
            .any(|a| a[0].as_u64() == Some(u64::from(decoy.k.0)) && a[1].as_u64() == Some(k_start)),
        "premise: K is not among the launcher's ancestors"
    );
    assert_eq!(launcher["subreaper"], json!(false), "premise: no subreaper");
    let me = std::process::id();
    assert!(
        chain_of(d.0).iter().all(|(pid, _)| *pid != me),
        "premise: D's chain does not pass through the test process"
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------------
// The in-process host of tests/control.rs (`HostConfig::new` with the ProcOnly hook) and its executor, whose leaders
// start through hoh-core's spawn ledger (registered, owned by their marker).

mod inproc {
    use super::*;
    use hoh_app::host::{Host, HostConfig};
    use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    fn probe() -> ProbeCommand {
        ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: Duration::from_secs(10),
        }
    }

    /// A host that does not use a delegated cgroup even if it is in one: its attempts are tracked by the /proc scan.
    #[derive(Debug)]
    pub struct ProcOnly;

    impl hoh_app::host::HostHooks for ProcOnly {
        fn cgroups_allowed(&self) -> bool {
            false
        }
    }

    fn config(project: &Path) -> HostConfig {
        let mut config = HostConfig::new(project);
        config.port = 0;
        config.store.wal_probe = Some(probe());
        config.jitter_seed = Some(0x0035_0001);
        config.hooks = Arc::new(ProcOnly);
        config
    }

    fn python(db: &Path, script: &str, stdin: &str) -> R<String> {
        use std::io::Write as _;
        let mut child = std::process::Command::new("python3")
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
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    pub fn query(project: &Path, sql: &str) -> R<String> {
        Ok(python(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; r=sqlite3.connect(sys.argv[1], timeout=10).execute(sys.stdin.read()).fetchone(); \
             print('' if r is None or r[0] is None else r[0])",
            sql,
        )?
        .trim()
        .to_owned())
    }

    /// Wait until `sql` gives `want`, or fail after `limit`.
    pub fn until(project: &Path, sql: &str, want: &str, limit: Duration) -> R {
        let end = Instant::now() + limit;
        loop {
            let got = query(project, sql)?;
            if got == want {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!("{sql}: {got:?}, not {want:?} after {limit:?}").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Runs RUNNING with writer tasks `tasks` READY (one writer slot, so one runs at a time), a developer bound to each.
    /// `<id>@reader` is a task of a reader slot (writer 0), which runs beside the writer; `<id>[@reader]/<run>` a task
    /// of run `<run>`, else of run R.
    fn world(tasks: &[&str]) -> String {
        let mut runs: Vec<&str> = vec!["R"];
        let rows: Vec<String> = tasks
            .iter()
            .enumerate()
            .map(|(n, t)| {
                let (t, run) = t.split_once('/').unwrap_or((t, "R"));
                if !runs.contains(&run) {
                    runs.push(run);
                }
                let (t, writer) = t.split_once('@').map_or((t, 1), |(t, _)| (t, 0));
                format!(
                    "('{t}', '{run}', 's1', 'READY', 1, 'developer', {writer}, {}, 1)",
                    n + 1
                )
            })
            .collect();
        let run_rows: Vec<String> = runs
            .iter()
            .map(|r| format!("('{r}', :p, 's1', 'RUNNING', 'AUTO', 1, '2026-12-02T00:00:00Z')"))
            .collect();
        let bindings: Vec<String> = runs
            .iter()
            .map(|r| format!("('{r}', 'developer', 'claude', 'sd', 1, 1, '2026-12-02T00:00:00Z')"))
            .collect();
        format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', :p, printf('%064d', 1), 1);
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES {};
             INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
               ('sd', 'claude', 'developer', '1', '{{\"structured_events\": true, \"command_exec\": true}}');
             INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
               {};
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
               VALUES {};",
            run_rows.join(", "),
            bindings.join(", "),
            rows.join(", ")
        )
    }

    /// Runs each task's script as its agent: the leader of its own process group, held at its start gate, started
    /// through hoh-core's spawn ledger (`Direct::child`: registered, its owner the marker it starts with).
    #[derive(Debug)]
    pub struct Agents {
        scripts: BTreeMap<String, String>,
        pub leaders: Arc<Mutex<Vec<Held>>>,
        /// Tasks whose leader starts with std's spawn, outside the ledger (as a test's executor may).
        pub unregistered: Vec<String>,
        /// Tasks whose delivery is taken only once a file is there (its path): until then the attempt has no process.
        pub held: BTreeMap<String, PathBuf>,
    }

    impl Agents {
        pub fn new(scripts: &[(&str, &str)]) -> Arc<Agents> {
            Agents::with(scripts, &[], &[])
        }

        /// [`Agents::new`] whose `unregistered` tasks start their leader with std's spawn.
        pub fn with_unregistered(scripts: &[(&str, &str)], unregistered: &[&str]) -> Arc<Agents> {
            Agents::with(scripts, unregistered, &[])
        }

        /// [`Agents::with_unregistered`] whose `held` tasks' delivery is taken once their file is there.
        pub fn with(
            scripts: &[(&str, &str)],
            unregistered: &[&str],
            held: &[(&str, &Path)],
        ) -> Arc<Agents> {
            Arc::new(Agents {
                scripts: scripts
                    .iter()
                    .map(|(t, s)| ((*t).to_owned(), (*s).to_owned()))
                    .collect(),
                leaders: Arc::new(Mutex::new(Vec::new())),
                unregistered: unregistered.iter().map(|t| (*t).to_owned()).collect(),
                held: held
                    .iter()
                    .map(|(t, f)| ((*t).to_owned(), f.to_path_buf()))
                    .collect(),
            })
        }
    }

    impl hoh_app::host::Executor for Agents {
        fn deliver(
            &self,
            work: &hoh_app::host::Work,
        ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
            let (answer, ack) = tokio::sync::oneshot::channel();
            match self.held.get(&work.task_id).cloned() {
                Some(file) => {
                    std::thread::spawn(move || {
                        let end = Instant::now() + Duration::from_secs(120);
                        while !file.exists() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        let _ = answer.send(Ok(()));
                    });
                }
                None => {
                    let _ = answer.send(Ok(()));
                }
            }
            ack
        }

        fn start(
            &self,
            work: &hoh_app::host::Work,
        ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
            use std::os::unix::process::CommandExt as _;
            let script = self
                .scripts
                .get(&work.task_id)
                .cloned()
                .unwrap_or_else(|| "sleep 60".to_owned());
            let mut command = std::process::Command::new("sh");
            command
                .args([
                    "-c",
                    &format!("read -r go; [ \"$go\" = go ] || exit 0; {script}"),
                ])
                .process_group(0)
                .env(hoh_app::host::ATTEMPT_ENV, work.marker())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let mut child = if self.unregistered.contains(&work.task_id) {
                Leader::Std(command.spawn().map_err(|e| e.to_string())?)
            } else {
                Leader::Ledger(
                    hoh_core::spawn::Direct::plain()
                        .child(&mut command)
                        .map_err(|e| e.to_string())?,
                )
            };
            let pid = child.id();
            let Some(start) = hoh_agents::identity::start_id(pid).ok().flatten() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no start time for {pid}").into());
            };
            if let Ok(mut leaders) = self.leaders.lock() {
                leaders.push((pid, start));
            }
            let stdin = child.stdin();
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

        fn cancel(&self, _work: &hoh_app::host::Work) -> bool {
            true
        }
    }

    /// A leader, started through the ledger or not.
    enum Leader {
        Ledger(hoh_core::spawn::Owned),
        Std(std::process::Child),
    }

    impl Leader {
        fn id(&self) -> u32 {
            match self {
                Leader::Ledger(c) => c.id(),
                Leader::Std(c) => c.id(),
            }
        }

        fn kill(&mut self) -> std::io::Result<()> {
            match self {
                Leader::Ledger(c) => c.kill(),
                Leader::Std(c) => c.kill(),
            }
        }

        fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
            match self {
                Leader::Ledger(c) => c.wait(),
                Leader::Std(c) => c.wait(),
            }
        }

        fn stdin(&mut self) -> Option<std::process::ChildStdin> {
            match self {
                Leader::Ledger(c) => c.stdin.take(),
                Leader::Std(c) => c.stdin.take(),
            }
        }
    }

    /// The executor's end of an agent's process, in the substrate's order: the leader's exit seen without reaping it,
    /// a SIGKILL to its group while the zombie holds the group's number, the leader reaped, then up to 5 s for the
    /// group to be empty.
    fn reaping(mut child: Leader) -> tokio::sync::oneshot::Receiver<hoh_app::host::Outcome> {
        let (end, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let pid = child.id();
            if let Some(raw) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::waitid(
                    rustix::process::WaitId::Pid(raw),
                    rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
                );
                let _ = rustix::process::kill_process_group(raw, rustix::process::Signal::KILL);
            }
            let status = child.wait();
            let group_gone = world::group_exit::group_gone_after_reap(pid);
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

    /// SIGKILL to each leader's group while the leader is still the process started, however the test ends.
    pub struct Leaders(pub Arc<Mutex<Vec<Held>>>);

    impl Drop for Leaders {
        fn drop(&mut self) {
            let leaders = self.0.lock().map(|l| l.clone()).unwrap_or_default();
            for (pid, start) in &leaders {
                crate::common::end_group_of(*pid, start);
            }
        }
    }

    /// A project whose host database was made by a first start, seeded with run R and `tasks`; its host started with
    /// `agents`.
    pub async fn host(dir: &Path, agents: &Arc<Agents>, tasks: &[&str]) -> R<(PathBuf, Host)> {
        host_with(dir, agents, tasks, |_| {}).await
    }

    /// The configuration of a host of `project` with no runner (a reconcile's at its start, and nothing else).
    pub fn bare(project: &Path) -> HostConfig {
        config(project)
    }

    /// [`host`], its configuration changed by `change` first (its clock, its graces).
    pub async fn host_with(
        dir: &Path,
        agents: &Arc<Agents>,
        tasks: &[&str],
        change: impl FnOnce(&mut HostConfig),
    ) -> R<(PathBuf, Host)> {
        let project = dir.join("p");
        std::fs::create_dir_all(&project)?;
        Host::start(config(&project)).await?.shutdown().await;
        python(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); \
             p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()",
            &world(tasks),
        )?;
        let mut config = config(&project);
        config.runner = Some(hoh_app::host::RunnerConfig {
            executor: agents.clone(),
            context: hoh_core::decision::Context {
                required_capabilities: [(
                    "developer".to_owned(),
                    ["structured_events", "command_exec"]
                        .map(str::to_owned)
                        .into_iter()
                        .collect(),
                )]
                .into(),
                ..hoh_core::decision::Context::default()
            },
        });
        change(&mut config);
        let end = Instant::now() + Duration::from_secs(5);
        let host = loop {
            match Host::start(config.clone()).await {
                Err(e) if e.exit_code == 69 && Instant::now() < end => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                other => break other?,
            }
        };
        Ok((project, host))
    }

    /// CancelRun for run R at its current revision, accepted.
    pub async fn cancel(host: &Host, project: &Path) -> R {
        let revision: i64 =
            query(project, "SELECT revision FROM runs WHERE run_id = 'R'")?.parse()?;
        let (status, answer) = crate::common_fresh(host, revision).await?;
        if status != 202 {
            return Err(format!("CancelRun: {status} {answer}").into());
        }
        Ok(())
    }

    /// The RUNNING attempt of task `task` once its leader runs (60 s at most): its id and its leader's start.
    pub fn running(project: &Path, task: &str) -> R<(String, u64)> {
        let sql = format!(
            "SELECT attempt_id || ' ' || process_start_id FROM attempts WHERE task_id = '{task}' \
             AND state = 'RUNNING' AND process_start_id IS NOT NULL"
        );
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let got = query(project, &sql)?;
            if let Some((id, start)) = got.split_once(' ') {
                return Ok((id.to_owned(), start.parse()?));
            }
            if Instant::now() > end {
                return Err(format!("task {task} never ran").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// CancelRun for run R at `revision`, again at the revision a 409 names (the runner moves R on meanwhile).
async fn common_fresh(host: &hoh_app::host::Host, revision: i64) -> R<(u16, serde_json::Value)> {
    let mut revision = json!(revision);
    for _ in 0..20 {
        let body = json!({
            "schema_version": "1.0", "command_id": "c-cancel", "idempotency_key": "cancel",
            "expected_revision": revision, "kind": "CancelRun", "run_id": "R", "payload": {"reason": "cancel"},
        });
        let (status, answer) = world::exchange(host, "POST", "/v1/commands", Some(&body)).await?;
        if status == 409 && answer["code"] == "STALE_REVISION" {
            revision = answer["current_revision"].clone();
            continue;
        }
        return Ok((status, answer));
    }
    Err("CancelRun stayed stale".into())
}

/// The bound a cancel has to end in once nothing of its attempt is left (test_043_02's).
const CANCEL_BOUND: Duration = Duration::from_secs(30);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_while_a_later_non_dumpable_process_outside_the_test_process_runs() -> R {
    // FLAKE-5 (DC-FLAKE35, rule (c)): an in-process ProcOnly host's attempt is cancelled while D, a non-dumpable
    // process of this user started after its leader, runs. D's chain passes K, a user service started before the
    // attempt's floor and not among the test process's ancestors: not the attempt's, it no longer holds the proof.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let mut decoy = Decoy::start(dir.path())?;
    let agents = inproc::Agents::new(&[("T1", "sleep 60")]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1"]).await?;
    let outcome = async {
        let (attempt, leader_start) = inproc::running(&project, "T1")?;
        let d = decoy.fork()?;
        let launcher = launcher_of(&|sql| inproc::query(&project, sql), &attempt)?;
        decoy_premises(&decoy, &d, leader_start, &launcher)?;
        inproc::cancel(&host, &project).await?;
        inproc::until(
            &project,
            "SELECT state FROM runs WHERE run_id = 'R'",
            "CANCELLED",
            CANCEL_BOUND,
        )?;
        assert!(
            runs(&d),
            "D still runs: it was never waited for, nor signalled"
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draft_cancel_ends_while_a_later_non_dumpable_process_outside_the_test_process_runs() -> R
{
    // FLAKE-3 (DC-FLAKE35, rule (c)): a drafting run's cancel on an in-process ProcOnly host (drafting.rs's way) ends
    // while D, started after the draft's leader from K (a user service older than the floor), runs.
    let _one = one();
    let world = World::named("dcf35-draft")?;
    world.configure(&[], "")?;
    let mut decoy = Decoy::start(world.root())?;
    let team = world::Team::working(|_| Vec::new(), Duration::from_secs(60));
    let host = world
        .team_host_hooked(team, std::sync::Arc::new(inproc::ProcOnly))
        .await?;
    let outcome = async {
        let run = world::start_run(&host, "draft-start", "起草规格").await?;
        world.staff(&run)?;
        let revision: i64 = world.query("SELECT revision FROM runs")?.parse()?;
        let body = json!({"schema_version":"1.0","command_id":"draft","idempotency_key":"draft",
            "expected_revision":revision,"kind":"SendInput","run_id":run,
            "payload":{"text":"draft","target_role":null,"input_kind":"REPLY"}});
        let (status, result) = world::exchange(&host, "POST", "/v1/commands", Some(&body)).await?;
        assert_eq!(status, 202, "{result}");
        let draft = "SELECT a.attempt_id || ' ' || a.process_start_id FROM attempts a JOIN tasks t \
                     ON t.task_id = a.task_id WHERE t.kind = 'spec_draft' AND a.state = 'RUNNING' \
                     AND a.process_start_id IS NOT NULL";
        let end = Instant::now() + Duration::from_secs(30);
        let (attempt, leader_start) = loop {
            let got = world.query(draft)?;
            if let Some((id, start)) = got.split_once(' ') {
                break (id.to_owned(), start.parse::<u64>()?);
            }
            assert!(Instant::now() < end, "the draft never ran");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let d = decoy.fork()?;
        let launcher = launcher_of(&|sql| world.query(sql), &attempt)?;
        decoy_premises(&decoy, &d, leader_start, &launcher)?;
        let revision: i64 = world
            .query(&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
            .parse()?;
        let cancel = json!({"schema_version":"1.0","command_id":"cancel","idempotency_key":"cancel",
            "expected_revision":revision,"kind":"CancelRun","run_id":run,"payload":{"reason":"test"}});
        assert_eq!(
            world::exchange(&host, "POST", "/v1/commands", Some(&cancel)).await?.0,
            202
        );
        world
            .until(
                &format!("SELECT state FROM runs WHERE run_id='{run}'"),
                "CANCELLED",
                Duration::from_secs(15),
            )
            .await?;
        assert!(runs(&d), "D still runs");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// A non-dumpable, marked, setsid orphan of the attempt (its double fork's middle process gone): it writes its pid to
/// `$1` and lives `$2` seconds. With a third argument it first leaves the attempt's cgroup, when it is in one, for a
/// cgroup of its own beside it: the product host here tracks attempts by cgroup (a transient user service can make
/// cgroups below its own), and only the marker scan is to see the orphan, as it sees one that left its cgroup.
const ORPHAN_PY: &str = "import ctypes, os, sys, time
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        if len(sys.argv) > 3:
            own = open('/proc/self/cgroup').read().split('::', 1)[1].strip()
            if os.path.basename(own).startswith('attempt-'):
                away = '/sys/fs/cgroup' + os.path.dirname(own) + '/hoh-test-away-' + str(os.getpid())
                os.mkdir(away)
                with open(away + '/cgroup.procs', 'w') as f:
                    f.write(str(os.getpid()))
        ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)
        with open(sys.argv[1] + '.tmp', 'w') as f:
            f.write(str(os.getpid()))
        os.rename(sys.argv[1] + '.tmp', sys.argv[1])
        time.sleep(float(sys.argv[2]))
    os._exit(0)
os.wait()
";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_waits_for_a_non_dumpable_orphan_of_its_own_attempt_and_names_it() -> R {
    // DC-FLAKE35's soundness, in process (no rule may exclude the attempt's own process): the agent double-forks a
    // setsid, non-dumpable orphan O carrying its marker; the middle process has exited before the cancel. O's chain
    // reaches whatever adopted it (a subreaper ancestor of this test process, or init), all among the recorded
    // ancestors, and O starts after the floor: once the ladder has emptied the leader's group it still holds the proof,
    // and the cancel's PROOF_HELD and getRun's proof_held name it (pid, python3, its start, unreadable_not_excluded);
    // killed, the run is CANCELLED and getRun names nothing.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("orphan");
    let python = on_path("python3")?;
    let script = format!(
        "'{}' -c \"$ORPHAN\" '{}' 120; sleep 60",
        python.display(),
        file.display()
    );
    // SAFETY of quoting: ORPHAN_PY goes through the environment, not the command line.
    let agents = inproc::Agents::new(&[(
        "T1",
        &format!(
            "ORPHAN='{}'; export ORPHAN; {script}",
            ORPHAN_PY.replace('\'', "'\\''")
        ),
    )]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1"]).await?;
    let outcome = async {
        let (attempt, _) = inproc::running(&project, "T1")?;
        let o = written_pid(&file)?;
        let o: Held = (o, stat_field(o, 19).ok_or("O is not running")?);
        let held = OrphanGuard(o.clone());
        assert_ne!(
            stat_field(o.0, 3),
            stat_field(std::process::id(), 3),
            "premise: O is in a session of its own"
        );
        let leader = agents
            .leaders
            .lock()
            .map_err(|_| "the leaders' list")?
            .first()
            .cloned()
            .ok_or("no leader")?;
        inproc::cancel(&host, &project).await?;
        // The ladder (native grace, SIGTERM, SIGKILL) empties the leader's group; then only O is left.
        let end = Instant::now() + CANCEL_BOUND;
        while !hoh_agents::identity::group_empty(leader.0) {
            assert!(
                Instant::now() < end,
                "premise: the leader's group is emptied by the ladder"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(runs(&o), "premise: O still runs");
        assert_eq!(
            inproc::query(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
            "CANCEL_REQUESTED",
            "the cancel ended while the attempt's own orphan ran"
        );
        names(
            &proof_held_event(&|sql| inproc::query(&project, sql), &attempt, &o)?,
            &o,
        )?;
        let (status, run) = world::exchange(&host, "GET", "/v1/runs/R", None).await?;
        assert_eq!(status, 200, "{run}");
        let entry = proof_held_of(&run, &attempt).ok_or_else(|| format!("getRun: {run}"))?;
        names(&naming(&entry["holders"], &o).ok_or("getRun names O")?, &o)?;
        assert!(
            entry["since"].is_string() && entry["observed_at"].is_string(),
            "{entry}"
        );
        drop(held);
        inproc::until(
            &project,
            "SELECT state FROM runs WHERE run_id = 'R'",
            "CANCELLED",
            CANCEL_BOUND,
        )?;
        let (_, run) = world::exchange(&host, "GET", "/v1/runs/R", None).await?;
        assert_eq!(run["projection"]["proof_held"], json!([]), "{run}");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// SIGKILL to an orphan the test started, by pid and start time, however the test ends.
struct OrphanGuard(Held);

impl Drop for OrphanGuard {
    fn drop(&mut self) {
        kill_held(&self.0);
    }
}

/// The holder naming `held` in `holders` (an event's or getRun's list), if one does.
fn naming(holders: &serde_json::Value, held: &Held) -> Option<serde_json::Value> {
    holders
        .as_array()?
        .iter()
        .find(|h| h["pid"].as_u64() == Some(u64::from(held.0)))
        .cloned()
}

/// That `holder` names `held`, an unreadable python3 the rules do not exclude (DC-FLAKE35, "用户看到什么").
fn names(holder: &serde_json::Value, held: &Held) -> R {
    assert_eq!(holder["comm"], json!("python3"), "{holder}");
    assert_eq!(
        holder["reason"],
        json!("unreadable_not_excluded"),
        "{holder}"
    );
    assert_eq!(
        holder["start_ticks"].as_u64(),
        Some(held.1.parse::<u64>()?),
        "{holder}"
    );
    assert!(holder["started_at"].is_string(), "{holder}");
    Ok(())
}

/// The latest `cancel.diagnostic` PROOF_HELD of `attempt` once one names `held` (at most [`CANCEL_BOUND`]): its holder.
fn proof_held_event(
    query: &dyn Fn(&str) -> R<String>,
    attempt: &str,
    held: &Held,
) -> R<serde_json::Value> {
    let end = Instant::now() + CANCEL_BOUND;
    loop {
        let text = query(&format!(
            "SELECT json_extract(payload_json, '$.holders') FROM events WHERE kind = 'cancel.diagnostic' \
             AND json_extract(payload_json, '$.code') = 'PROOF_HELD' \
             AND json_extract(payload_json, '$.attempt_id') = '{attempt}' ORDER BY seq DESC LIMIT 1"
        ))?;
        if let Ok(holders) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(holder) = naming(&holders, held)
        {
            return Ok(holder);
        }
        if Instant::now() > end {
            return Err(format!("no PROOF_HELD of {attempt} named {held:?}: {text:?}").into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// getRun's `projection.proof_held` entry of `attempt` in `run` (a getRun answer), if any.
fn proof_held_of(run: &serde_json::Value, attempt: &str) -> Option<serde_json::Value> {
    run["projection"]["proof_held"]
        .as_array()?
        .iter()
        .find(|e| e["attempt_id"] == json!(attempt))
        .cloned()
}

#[test]
fn the_product_host_ends_a_cancel_while_a_non_dumpable_user_service_started_after_the_leader_runs()
-> R {
    // DC-FLAKE35 rule (a): the product host (a user service, a subreaper since before its first start) runs the
    // developer's agent; only then K', a new user service, starts and forks the non-dumpable D. D's chain (D, K', the
    // user's manager, init) never meets the host, every link but D and K' is among the host's recorded ancestors and K'
    // is no older than the floor: neither (b) nor (c) can hold, only (a). The cancel ends; D runs on.
    let _one = one();
    let world = World::new()?;
    let (host, run, attempt) = developing(&world, 600.0, "true")?;
    let leader_start: u64 = world
        .query(&format!(
            "SELECT process_start_id FROM attempts WHERE attempt_id = '{attempt}'"
        ))?
        .parse()?;
    let mut decoy = Decoy::start(world.root())?;
    let d = decoy.fork()?;
    let launcher = launcher_of(&|sql| world.query(sql), &attempt)?;
    assert_eq!(launcher["subreaper"], json!(true), "premise: a subreaper");
    assert_eq!(
        launcher["pid"],
        json!(host.pid),
        "premise: launched by the product host"
    );
    assert!(
        d.1.parse::<u64>()? >= leader_start,
        "premise: D after the leader"
    );
    let floor = launcher["floor"].as_u64().ok_or("premise: a floor")?;
    assert!(
        decoy.k.1.parse::<u64>()? >= floor,
        "premise: K' no older than the floor"
    );
    let ancestors: Vec<(u64, u64)> = launcher["ancestors"]
        .as_array()
        .ok_or("premise: recorded ancestors")?
        .iter()
        .filter_map(|a| Some((a[0].as_u64()?, a[1].as_u64()?)))
        .collect();
    let chain = chain_of(d.0);
    assert_eq!(
        chain.get(1).map(|l| l.0),
        Some(decoy.k.0),
        "premise: D's parent is K'"
    );
    assert!(
        chain[2..]
            .iter()
            .all(|(pid, start)| ancestors.contains(&(u64::from(*pid), *start))),
        "premise: D's chain past K' is the host's recorded ancestors: {chain:?} {ancestors:?}"
    );
    host.command(&run, "cancel", "CancelRun", json!({"reason": "cancel"}))?;
    world.wait(
        &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
        "CANCELLED",
        CANCEL_BOUND,
    )?;
    assert!(runs(&d), "D still runs");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_runners_second_path_ends_while_an_unrelated_non_dumpable_process_runs() -> R {
    // DC-FLAKE35 rule (c) on the runner's second path (its leader ended, its group emptied, then `Outside::stop`): D,
    // forked from K (older than the floor) after the leader started, does not keep the attempt RUNNING.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let mut decoy = Decoy::start(dir.path())?;
    let release = dir.path().join("release");
    let agents = inproc::Agents::new(&[(
        "T1",
        &format!(
            "while [ ! -e '{}' ]; do sleep 0.05; done",
            release.display()
        ),
    )]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1"]).await?;
    let outcome = async {
        let (attempt, leader_start) = inproc::running(&project, "T1")?;
        let d = decoy.fork()?;
        let launcher = launcher_of(&|sql| inproc::query(&project, sql), &attempt)?;
        decoy_premises(&decoy, &d, leader_start, &launcher)?;
        std::fs::write(&release, "")?;
        let end = Instant::now() + CANCEL_BOUND;
        loop {
            let state = inproc::query(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id = '{attempt}'"),
            )?;
            if state != "RUNNING" && state != "STARTING" {
                break;
            }
            assert!(
                Instant::now() < end,
                "attempt {attempt} is still {state}: {}",
                inproc::query(
                    &project,
                    "SELECT group_concat(kind) FROM events WHERE kind LIKE 'runner.%'"
                )?
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            inproc::query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE kind = 'runner.unreaped' \
                     AND json_extract(payload_json, '$.attempt_id') = '{attempt}'"
                )
            )?,
            "0"
        );
        assert!(runs(&d), "D still runs");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_reconcile_ends_while_an_unrelated_non_dumpable_process_runs() -> R {
    // DC-FLAKE35 rule (c) at a host's start reconcile (DCF35R-205, -607): the product host that launched the developer's
    // attempt crashes (SIGKILL, its unit's other processes left); the attempt's group is ended; a new host's reconcile
    // finds the attempt with its leader gone while D, forked after the leader from K (a user service older than the
    // floor, not among the dead launcher's recorded ancestors), runs: the reconcile is not held by it.
    let _one = one();
    let world = World::new()?;
    let mut decoy = Decoy::start(world.root())?;
    world.configure(&world::TEAM, "")?;
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    world.developer(&world::Developer {
        seconds: 600.0,
        commit: false,
        ..world::Developer::default()
    })?;
    let mut host = ProductHost::start_with(&world, &["KillMode=process"])?;
    world.seed_spec()?;
    let (status, accepted) = host.call(
        "POST",
        "/v1/commands",
        Some(&json!({
            "schema_version": "1.0", "command_id": "c-start", "idempotency_key": "start",
            "expected_revision": 0, "kind": "StartRun", "run_id": null,
            "payload": {"goal": "完成fixture目标", "mode": "AUTO", "interactive": false},
        })),
    )?;
    assert_eq!(status, 202, "{accepted}");
    let run = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    let developer = format!(
        "SELECT a.attempt_id || ' ' || a.pid || ' ' || a.process_start_id FROM attempts a JOIN tasks t \
         ON t.task_id = a.task_id WHERE t.run_id = '{run}' AND t.role = 'developer' AND a.state = 'RUNNING' \
         AND a.process_start_id IS NOT NULL LIMIT 1"
    );
    let end = Instant::now() + WAIT;
    let (attempt, leader, leader_start) = loop {
        let got = world.query(&developer)?;
        let parts: Vec<&str> = got.split(' ').collect();
        if let [attempt, pid, start] = parts[..] {
            break (attempt.to_owned(), pid.parse::<u32>()?, start.to_owned());
        }
        assert!(Instant::now() < end, "the developer never ran");
        std::thread::sleep(Duration::from_millis(50));
    };
    let d = decoy.fork()?;
    let launcher = launcher_of(&|sql| world.query(sql), &attempt)?;
    assert_eq!(
        launcher["pid"],
        json!(host.pid),
        "premise: launched by the product host"
    );
    let floor = launcher["floor"].as_u64().ok_or("premise: a floor")?;
    let k_start: u64 = decoy.k.1.parse()?;
    assert!(k_start < floor, "premise: K before the floor");
    assert!(
        !launcher["ancestors"]
            .as_array()
            .ok_or("premise: recorded ancestors")?
            .iter()
            .any(|a| a[0].as_u64() == Some(u64::from(decoy.k.0))),
        "premise: K is not among the dead launcher's ancestors"
    );
    assert!(
        d.1.parse::<u64>()? >= leader_start.parse::<u64>()?,
        "premise: D after the leader"
    );
    host.crash()?;
    common::end_group_of(leader, &leader_start);
    common::until_ended(&[(leader, leader_start.clone())]);
    // A new host of the project: its start reconcile settles the attempt before it serves.
    let mut config = hoh_app::host::HostConfig::new(&world.project());
    config.port = 0;
    config.store.wal_probe = Some(world::probe());
    config.hooks = std::sync::Arc::new(inproc::ProcOnly);
    let next = hoh_app::host::Host::start(config).await?;
    let state = world.query(&format!(
        "SELECT state FROM attempts WHERE attempt_id = '{attempt}'"
    ));
    let disposition = world.query(&format!(
        "SELECT group_concat(json_extract(payload_json, '$.disposition')) FROM events \
         WHERE kind = 'reconcile.attempt' AND json_extract(payload_json, '$.attempt_id') = '{attempt}'"
    ));
    next.shutdown().await;
    let (state, disposition) = (state?, disposition?);
    assert!(
        state != "RUNNING" && state != "STARTING",
        "attempt {attempt} is still {state} after the start reconcile ({disposition})"
    );
    assert!(runs(&d), "D still runs");
    Ok(())
}

/// A Python agent that forks a child, makes the child non-dumpable (it sleeps), writes the child's pid to `$1` and waits
/// for it: the child stays its child. With `$2` = `leader`, the agent itself becomes non-dumpable instead and sleeps.
const KEEPER_PY: &str = "import ctypes, os, sys, time
if sys.argv[2] == 'leader':
    ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)
    with open(sys.argv[1] + '.tmp', 'w') as f:
        f.write(str(os.getpid()))
    os.rename(sys.argv[1] + '.tmp', sys.argv[1])
    time.sleep(600)
    sys.exit(0)
pid = os.fork()
if pid == 0:
    ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)
    time.sleep(600)
    os._exit(0)
with open(sys.argv[1] + '.tmp', 'w') as f:
    f.write(str(pid))
os.rename(sys.argv[1] + '.tmp', sys.argv[1])
os.waitpid(pid, 0)
";

/// Attempt A (T1) ends by itself while attempt B (T2, a reader slot's) keeps a non-dumpable process `kept` describes:
/// A ends without `runner.unreaped`; then the run's cancel waits for B's own process until it is killed.
async fn another_attempts_process(kept: &str, unregistered: bool) -> R {
    let _one = one();
    let dir = tempfile::tempdir()?;
    let (release, file) = (dir.path().join("release"), dir.path().join("kept"));
    let python = on_path("python3")?;
    let keeper = format!(
        "KEEPER='{}'; export KEEPER; exec '{}' -c \"$KEEPER\" '{}' {kept}",
        KEEPER_PY.replace('\'', "'\\''"),
        python.display(),
        file.display()
    );
    let scripts = [
        (
            "T1",
            format!(
                "while [ ! -e '{}' ]; do sleep 0.05; done",
                release.display()
            ),
        ),
        ("T2", keeper),
    ];
    let scripts: Vec<(&str, &str)> = scripts.iter().map(|(t, s)| (*t, s.as_str())).collect();
    let agents = if unregistered {
        inproc::Agents::with_unregistered(&scripts, &["T2"])
    } else {
        inproc::Agents::new(&scripts)
    };
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1", "T2@reader"]).await?;
    let outcome = async {
        let (a, _) = inproc::running(&project, "T1")?;
        let (b, b_start) = inproc::running(&project, "T2")?;
        let kept = written_pid(&file)?;
        let kept: Held = (
            kept,
            stat_field(kept, 19).ok_or("the kept process is not running")?,
        );
        let _guard = OrphanGuard(kept.clone());
        let end = Instant::now() + Duration::from_secs(10);
        while std::fs::read(format!("/proc/{}/environ", kept.0))
            .map_err(|e| e.kind())
            .err()
            != Some(std::io::ErrorKind::PermissionDenied)
        {
            assert!(
                Instant::now() < end,
                "premise: the kept process is non-dumpable"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            kept.1.parse::<u64>()? >= b_start,
            "premise: started no earlier than B's leader"
        );
        std::fs::write(&release, "")?;
        let end = Instant::now() + CANCEL_BOUND;
        loop {
            let state = inproc::query(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id = '{a}'"),
            )?;
            if state != "RUNNING" && state != "STARTING" {
                break;
            }
            assert!(Instant::now() < end, "attempt A ({a}) is still {state}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            inproc::query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE kind = 'runner.unreaped' \
                     AND json_extract(payload_json, '$.attempt_id') = '{a}'"
                )
            )?,
            "0",
            "A was held by B's process"
        );
        // B's own process holds B's proof.
        inproc::cancel(&host, &project).await?;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(runs(&kept), "premise: B's process still runs");
        assert_ne!(
            inproc::query(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id = '{b}'")
            )?,
            "CANCELLED",
            "B's cancel ended while its own process ran"
        );
        kill_held(&kept);
        inproc::until(
            &project,
            "SELECT state FROM runs WHERE run_id = 'R'",
            "CANCELLED",
            CANCEL_BOUND,
        )?;
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_ends_while_another_attempts_agent_keeps_a_non_dumpable_child() -> R {
    // DC-FLAKE35 rule (b1): B's leader started through the ledger, owned by B; its agent keeps a non-dumpable child.
    another_attempts_process("child", false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_ends_while_another_attempts_std_started_agent_keeps_a_non_dumpable_child() -> R
{
    // DC-FLAKE35 rule (b2): B's leader started with std's spawn (not in the ledger); B's recorded leader, launched by
    // the same process, still names the root.
    another_attempts_process("child", true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_non_dumpable_leader_holds_only_its_own_attempt() -> R {
    // DC-FLAKE35 (DCF35R-107): B's leader itself becomes non-dumpable (P == L_B).
    another_attempts_process("leader", false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_ends_while_an_attempt_started_during_it_keeps_a_non_dumpable_child() -> R {
    // DC-FLAKE35's live source (DCF35R-300, -502; mutant M4 end to end): attempt A's cancel is first held by A's own
    // non-dumpable orphan O. Meanwhile the same in-process host starts attempt B of another run of the project: its
    // delivery is taken only now, so its leader is registered (owner B) and recorded after A's cancel built A's
    // Outside. B's agent keeps a non-dumpable child C. Once O is gone, A's cancel ends while C runs: the registration
    // and the leader record are read by the next pass. With the source copied when the Outside was built (M4), C
    // holds A's proof.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let (orphan, kept, go) = (
        dir.path().join("orphan"),
        dir.path().join("kept"),
        dir.path().join("go"),
    );
    let python = on_path("python3")?;
    let a = format!(
        "ORPHAN='{}'; export ORPHAN; '{}' -c \"$ORPHAN\" '{}' 600; sleep 600",
        ORPHAN_PY.replace('\'', "'\\''"),
        python.display(),
        orphan.display()
    );
    let b = format!(
        "KEEPER='{}'; export KEEPER; exec '{}' -c \"$KEEPER\" '{}' child",
        KEEPER_PY.replace('\'', "'\\''"),
        python.display(),
        kept.display()
    );
    let agents = inproc::Agents::with(&[("T1", &a), ("T2", &b)], &[], &[("T2", &go)]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1", "T2@reader/R2"]).await?;
    let outcome = async {
        let _ = inproc::running(&project, "T1")?;
        let o = written_pid(&orphan)?;
        let o: Held = (o, stat_field(o, 19).ok_or("O is not running")?);
        let held = OrphanGuard(o.clone());
        let leader = agents
            .leaders
            .lock()
            .map_err(|_| "the leaders' list")?
            .first()
            .cloned()
            .ok_or("no leader")?;
        inproc::cancel(&host, &project).await?;
        let b_process = "SELECT count(*) FROM attempts WHERE task_id = 'T2' AND pid IS NOT NULL";
        assert_eq!(
            inproc::query(&project, b_process)?,
            "0",
            "premise: B has no process when A's cancel is accepted"
        );
        // The ladder empties A's leader's group; then only O holds A.
        let end = Instant::now() + CANCEL_BOUND;
        while !hoh_agents::identity::group_empty(leader.0) {
            assert!(
                Instant::now() < end,
                "premise: A's group is emptied by the ladder"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(runs(&o), "premise: O still runs");
        assert_eq!(
            inproc::query(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
            "CANCEL_REQUESTED",
            "premise: A's own orphan holds its cancel"
        );
        assert_eq!(
            inproc::query(&project, b_process)?,
            "0",
            "premise: B has no process yet: A's Outside was built before B's leader was registered"
        );
        std::fs::write(&go, "")?;
        let (_, b_start) = inproc::running(&project, "T2")?;
        let c = written_pid(&kept)?;
        let c: Held = (c, stat_field(c, 19).ok_or("C is not running")?);
        let _c = OrphanGuard(c.clone());
        let end = Instant::now() + Duration::from_secs(10);
        while std::fs::read(format!("/proc/{}/environ", c.0))
            .map_err(|e| e.kind())
            .err()
            != Some(std::io::ErrorKind::PermissionDenied)
        {
            assert!(Instant::now() < end, "premise: C is non-dumpable");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            c.1.parse::<u64>()? >= b_start,
            "premise: C started no earlier than B's leader"
        );
        drop(held);
        inproc::until(
            &project,
            "SELECT state FROM runs WHERE run_id = 'R'",
            "CANCELLED",
            CANCEL_BOUND,
        )?;
        assert!(runs(&c), "C still runs");
        assert_eq!(
            inproc::query(&project, "SELECT state FROM runs WHERE run_id = 'R2'")?,
            "RUNNING",
            "B's run is not A's cancel's"
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// The checks of [`a_checks_exit_status_is_never_taken_by_the_reaper`] and the exit code each ends with.
const CODES: [(&str, i64); 4] = [("exit-0", 0), ("exit-3", 3), ("exit-5", 5), ("exit-7", 7)];

/// Each `execution.json` under `dir`: its check id and exit code.
fn executions(dir: &std::path::Path, into: &mut Vec<(String, i64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            executions(&path, into);
        } else if path.file_name().is_some_and(|n| n == "execution.json")
            && let Ok(bytes) = std::fs::read(&path)
            && let Ok(record) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let (Some(check), Some(code)) =
                (record["check_id"].as_str(), record["exit_code"].as_i64())
        {
            into.push((check.to_owned(), code));
        }
    }
}

#[test]
fn a_checks_exit_status_is_never_taken_by_the_reaper() -> R {
    // DC-FLAKE35 ("测试计划"; a regression guard, not red first, DCF35R-402): on the product host, a subreaper that
    // reaps what it adopts, QA runs four planned checks, each ending with an exit code of its own while two orphans of
    // it, adopted by the host, die around it. Each execution record has its own command's exit code: the reaper never
    // took a check's status.
    let _one = one();
    let world = World::new()?;
    world.configure(&world::TEAM, "")?;
    world.commit_project(&world::fixture_spec())?;
    let plan = world.project().join("tests/check-plan.json");
    let mut checks: serde_json::Value = serde_json::from_slice(&std::fs::read(&plan)?)?;
    for (id, code) in CODES {
        checks["checks"][id] = json!({"mode": "product", "timeout_seconds": 60,
            "argv": ["sh", "-c", format!("(sleep 0.2 &); (sleep 0.4 &); sleep 0.6; exit {code}")]});
    }
    std::fs::write(
        &plan,
        format!("{}\n", serde_json::to_string_pretty(&checks)?),
    )?;
    world.git(&["commit", "-qam", "checks with exit codes of their own"])?;
    world.verifier(
        "qa",
        &world::Verifier {
            checks: CODES.iter().map(|(id, _)| (*id).to_owned()).collect(),
            ..world::Verifier::default()
        },
    )?;
    world.register()?;
    let host = ProductHost::start(&world)?;
    world.seed_spec()?;
    let (status, accepted) = host.call(
        "POST",
        "/v1/commands",
        Some(&json!({
            "schema_version": "1.0", "command_id": "c-start", "idempotency_key": "start",
            "expected_revision": 0, "kind": "StartRun", "run_id": null,
            "payload": {"goal": "完成fixture目标", "mode": "AUTO", "interactive": false},
        })),
    )?;
    assert_eq!(status, 202, "{accepted}");
    let evidence = world.project().join(".hoh/evidence");
    let end = Instant::now() + WAIT;
    let found = loop {
        let mut found = Vec::new();
        executions(&evidence, &mut found);
        found.retain(|(check, _)| CODES.iter().any(|(id, _)| id == check));
        if found.len() >= CODES.len() {
            break found;
        }
        assert!(
            Instant::now() < end,
            "QA's checks were not all recorded: {found:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    for (id, code) in CODES {
        let got: Vec<i64> = found
            .iter()
            .filter(|(check, _)| check == id)
            .map(|(_, c)| *c)
            .collect();
        assert_eq!(got, vec![code], "check {id}'s records");
    }
    drop(host);
    Ok(())
}

#[test]
fn the_product_hosts_cancel_waits_for_a_non_dumpable_orphan_of_its_own_attempt_and_names_it() -> R {
    // DC-FLAKE35's soundness on the product host (no rule may exclude the attempt's own process): the developer's
    // agent double-forks a setsid, non-dumpable orphan O carrying its marker that leaves the attempt's cgroup (the
    // host tracks by cgroup here); the middle process has exited before the cancel, and the host, a subreaper, adopted
    // O. O's chain meets the launcher, so rule (a) does not hold, and O
    // starts after the floor: once the ladder has emptied the leader's group it still holds the proof, and the cancel's
    // PROOF_HELD and getRun's proof_held name it; killed, the run is CANCELLED.
    let _one = one();
    let world = World::new()?;
    let file = world.root().join("orphan");
    let python = on_path("python3")?;
    let shell = format!(
        "ORPHAN='{}'; export ORPHAN; '{}' -c \"$ORPHAN\" '{}' 600 away",
        ORPHAN_PY.replace('\'', "'\\''"),
        python.display(),
        file.display()
    );
    let (host, run, attempt) = developing(&world, 600.0, &shell)?;
    let o = written_pid(&file)?;
    let o: Held = (o, stat_field(o, 19).ok_or("O is not running")?);
    let held = OrphanGuard(o.clone());
    let end = Instant::now() + Duration::from_secs(10);
    while parent_of(o.0)? != host.pid {
        assert!(
            Instant::now() < end,
            "premise: O was adopted by the product host"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read(format!("/proc/{}/environ", o.0))
            .map_err(|e| e.kind())
            .err(),
        Some(std::io::ErrorKind::PermissionDenied),
        "premise: O's environment is refused (non-dumpable)"
    );
    let leader: u32 = world
        .query(&format!(
            "SELECT pid FROM attempts WHERE attempt_id = '{attempt}'"
        ))?
        .parse()?;
    let launcher = launcher_of(&|sql| world.query(sql), &attempt)?;
    assert_eq!(launcher["subreaper"], json!(true), "premise: a subreaper");
    assert!(
        o.1.parse::<u64>()? >= launcher["floor"].as_u64().ok_or("premise: a floor")?,
        "premise: O no older than the floor"
    );
    let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", o.0))?;
    assert!(
        !cgroup.contains("/attempt-"),
        "premise: O is in no attempt's cgroup, so only the marker scan can see it: {cgroup}"
    );
    host.command(&run, "cancel", "CancelRun", json!({"reason": "cancel"}))?;
    let end = Instant::now() + CANCEL_BOUND;
    while !hoh_agents::identity::group_empty(leader) {
        assert!(
            Instant::now() < end,
            "premise: the leader's group is emptied by the ladder"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(3));
    assert!(runs(&o), "premise: O still runs");
    assert_eq!(
        world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?,
        "CANCEL_REQUESTED",
        "the cancel ended while the attempt's own orphan ran"
    );
    names(
        &proof_held_event(&|sql| world.query(sql), &attempt, &o)?,
        &o,
    )?;
    let (status, got) = host.call("GET", &format!("/v1/runs/{run}"), None)?;
    assert_eq!(status, 200, "{got}");
    let entry = proof_held_of(&got, &attempt).ok_or_else(|| format!("getRun: {got}"))?;
    names(&naming(&entry["holders"], &o).ok_or("getRun names O")?, &o)?;
    drop(held);
    world.wait(
        &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
        "CANCELLED",
        CANCEL_BOUND,
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_settle_at_a_lease_expiry_ends_while_an_unrelated_non_dumpable_process_runs() -> R {
    // DC-FLAKE35 rule (c) on the settle of an expired lease (runner.rs `settle`, through `reconcile::end`): the host's
    // clock jumps past the attempt's lease while its agent runs; the settle stops its group, then looks outside it. D,
    // forked from K (older than the floor, not among the test process's ancestors) after the leader started, does not
    // keep the attempt RUNNING.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let mut decoy = Decoy::start(dir.path())?;
    let agents = inproc::Agents::new(&[("T1", "sleep 600")]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let clock = std::sync::Arc::new(world::FakeClock::default());
    let (project, host) = inproc::host_with(dir.path(), &agents, &["T1"], |config| {
        config.clock = hoh_app::host::HostClock(clock.clone());
        config.reconcile.native_grace = Duration::from_millis(300);
        config.reconcile.term_grace = Duration::from_secs(1);
        config.reconcile.kill_grace = Duration::from_secs(5);
    })
    .await?;
    let outcome = async {
        let (attempt, leader_start) = inproc::running(&project, "T1")?;
        let d = decoy.fork()?;
        let launcher = launcher_of(&|sql| inproc::query(&project, sql), &attempt)?;
        decoy_premises(&decoy, &d, leader_start, &launcher)?;
        clock.advance(Duration::from_secs(600));
        let settled = format!(
            "SELECT count(*) > 0 FROM events WHERE kind = 'reconcile.attempt' \
             AND json_extract(payload_json, '$.attempt_id') = '{attempt}' \
             AND json_extract(payload_json, '$.cause') = 'lease_expired'"
        );
        inproc::until(&project, &settled, "1", CANCEL_BOUND)?;
        let (state, disposition) = (
            inproc::query(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id = '{attempt}'"),
            )?,
            inproc::query(
                &project,
                &format!(
                    "SELECT group_concat(json_extract(payload_json, '$.disposition')) FROM events \
                     WHERE kind = 'reconcile.attempt' AND json_extract(payload_json, '$.attempt_id') = '{attempt}'"
                ),
            )?,
        );
        assert!(
            state != "RUNNING" && state != "STARTING",
            "attempt {attempt} is still {state} after its lease's settle ({disposition})"
        );
        assert!(runs(&d), "D still runs");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_reconcile_ends_while_another_attempts_std_started_agent_keeps_a_non_dumpable_child()
-> R {
    // DC-FLAKE35 rule (b2) at a host's start reconcile (DCF35R-607: the live source read through a reader of its own):
    // an in-process host runs A (T1) and B (T2, a reader slot's), B's leader started with std's spawn (not in the
    // ledger), its agent keeping a non-dumpable child C; the host stops, leaving both RUNNING with their processes. The
    // next host's reconcile at its start takes A first: its group stopped, C is under B's recorded leader, launched by
    // the same process, B still RUNNING. Only (b2) holds ((b1): nothing on C's chain is registered; (c): every link
    // before the launcher is no older than the floor): A ends.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("kept");
    let python = on_path("python3")?;
    let keeper = format!(
        "KEEPER='{}'; export KEEPER; exec '{}' -c \"$KEEPER\" '{}' child",
        KEEPER_PY.replace('\'', "'\\''"),
        python.display(),
        file.display()
    );
    let agents =
        inproc::Agents::with_unregistered(&[("T1", "sleep 600"), ("T2", &keeper)], &["T2"]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let (project, host) = inproc::host(dir.path(), &agents, &["T1", "T2@reader"]).await?;
    let started = async {
        let (a, _) = inproc::running(&project, "T1")?;
        let (b, b_start) = inproc::running(&project, "T2")?;
        let c = written_pid(&file)?;
        let c: Held = (c, stat_field(c, 19).ok_or("C is not running")?);
        let end = Instant::now() + Duration::from_secs(10);
        while std::fs::read(format!("/proc/{}/environ", c.0))
            .map_err(|e| e.kind())
            .err()
            != Some(std::io::ErrorKind::PermissionDenied)
        {
            assert!(Instant::now() < end, "premise: C is non-dumpable");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            c.1.parse::<u64>()? >= b_start,
            "premise: C started no earlier than B's leader"
        );
        R::Ok((a, b, c))
    }
    .await;
    host.shutdown().await;
    let (a, b, c) = started?;
    let _c = OrphanGuard(c.clone());
    let leaders = agents.leaders.lock().map(|l| l.clone()).unwrap_or_default();
    assert!(
        leaders.len() == 2 && leaders.iter().all(runs),
        "premise: both leaders outlive their host's stop"
    );
    assert!(runs(&c), "premise: C outlives its host's stop");
    let order = inproc::query(
        &project,
        &format!(
            "SELECT (SELECT rowid FROM attempts WHERE attempt_id = '{a}') < \
             (SELECT rowid FROM attempts WHERE attempt_id = '{b}')"
        ),
    )?;
    assert_eq!(order, "1", "premise: the reconcile takes A before B");
    let launcher_a = launcher_of(&|sql| inproc::query(&project, sql), &a)?;
    let launcher_b = launcher_of(&|sql| inproc::query(&project, sql), &b)?;
    assert_eq!(
        (&launcher_a["pid"], &launcher_a["start"]),
        (&launcher_b["pid"], &launcher_b["start"]),
        "premise: A and B have the same launcher"
    );
    let next = hoh_app::host::Host::start(inproc::bare(&project)).await?;
    next.shutdown().await;
    let (state, disposition, order) = (
        inproc::query(
            &project,
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a}'"),
        )?,
        inproc::query(
            &project,
            &format!(
                "SELECT group_concat(json_extract(payload_json, '$.disposition')) FROM events \
                 WHERE kind = 'reconcile.attempt' AND json_extract(payload_json, '$.attempt_id') = '{a}'"
            ),
        )?,
        inproc::query(
            &project,
            "SELECT group_concat(attempt) FROM (SELECT json_extract(payload_json, '$.attempt_id') AS attempt \
             FROM events WHERE kind = 'reconcile.attempt' ORDER BY seq)",
        )?,
    );
    assert!(
        order.starts_with(&a),
        "premise: A was reconciled before B ({order})"
    );
    assert!(
        state != "RUNNING" && state != "STARTING",
        "attempt {a} is still {state} after the start reconcile ({disposition})"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_runners_second_path_and_a_lease_settle_name_what_holds_the_attempt() -> R {
    // DC-FLAKE35 option 3 on the runner's paths: the agent leaves its own non-dumpable setsid orphan O and ends. Its
    // second path cannot complete the proof: runner.unreaped names O, and so does getRun's proof_held. The host's
    // clock then jumps past its lease: the settle's unreaped reconcile.attempt names O too. O killed, a later settle
    // ends the attempt with a reconcile.attempt that names nothing, and getRun names nothing.
    let _one = one();
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("orphan");
    let python = on_path("python3")?;
    let script = format!(
        "ORPHAN='{}'; export ORPHAN; '{}' -c \"$ORPHAN\" '{}' 600",
        ORPHAN_PY.replace('\'', "'\\''"),
        python.display(),
        file.display()
    );
    let agents = inproc::Agents::new(&[("T1", &script)]);
    let _leaders = inproc::Leaders(agents.leaders.clone());
    let clock = std::sync::Arc::new(world::FakeClock::default());
    let (project, host) = inproc::host_with(dir.path(), &agents, &["T1"], |config| {
        config.clock = hoh_app::host::HostClock(clock.clone());
        config.reconcile.native_grace = Duration::from_millis(300);
        config.reconcile.term_grace = Duration::from_millis(300);
        config.reconcile.kill_grace = Duration::from_millis(300);
        config.reconcile.retry = Duration::from_millis(500);
    })
    .await?;
    let outcome = async {
        let (attempt, _) = inproc::running(&project, "T1")?;
        let o = written_pid(&file)?;
        let o: Held = (o, stat_field(o, 19).ok_or("O is not running")?);
        let held = OrphanGuard(o.clone());
        let event = |kind: &str, more: &str| {
            format!(
                "SELECT json_extract(payload_json, '$.holders') FROM events WHERE kind = '{kind}' \
                 AND json_extract(payload_json, '$.attempt_id') = '{attempt}' {more} ORDER BY seq DESC LIMIT 1"
            )
        };
        let unreaped = event("runner.unreaped", "");
        inproc::until(
            &project,
            &format!("SELECT count(*) > 0 FROM ({unreaped})"),
            "1",
            CANCEL_BOUND,
        )?;
        let holders: serde_json::Value =
            serde_json::from_str(&inproc::query(&project, &unreaped)?).unwrap_or_default();
        names(
            &naming(&holders, &o).ok_or_else(|| format!("runner.unreaped: {holders}"))?,
            &o,
        )?;
        let (_, run) = world::exchange(&host, "GET", "/v1/runs/R", None).await?;
        let entry = proof_held_of(&run, &attempt).ok_or_else(|| format!("getRun: {run}"))?;
        names(&naming(&entry["holders"], &o).ok_or("getRun names O")?, &o)?;
        clock.advance(Duration::from_secs(600));
        let settled = event(
            "reconcile.attempt",
            "AND json_extract(payload_json, '$.cause') = 'lease_expired' \
             AND json_extract(payload_json, '$.disposition') = 'unreaped'",
        );
        inproc::until(
            &project,
            &format!("SELECT count(*) > 0 FROM ({settled})"),
            "1",
            CANCEL_BOUND,
        )?;
        let holders: serde_json::Value =
            serde_json::from_str(&inproc::query(&project, &settled)?).unwrap_or_default();
        names(
            &naming(&holders, &o).ok_or_else(|| format!("reconcile.attempt: {holders}"))?,
            &o,
        )?;
        drop(held);
        let end = Instant::now() + CANCEL_BOUND;
        loop {
            let state = inproc::query(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id = '{attempt}'"),
            )?;
            if state != "RUNNING" && state != "STARTING" {
                break;
            }
            assert!(Instant::now() < end, "attempt {attempt} is still {state}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            inproc::query(
                &project,
                &format!(
                    "SELECT json_type(payload_json, '$.holders') FROM events WHERE kind = 'reconcile.attempt' \
                     AND json_extract(payload_json, '$.attempt_id') = '{attempt}' ORDER BY seq DESC LIMIT 1"
                )
            )?,
            "",
            "the settle that ended it names nothing"
        );
        let (_, run) = world::exchange(&host, "GET", "/v1/runs/R", None).await?;
        assert_eq!(proof_held_of(&run, &attempt), None, "{run}");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}
