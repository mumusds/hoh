//! M4-T10 S1 Q1 gate (debug probe; component, no TEST id, never a release measurement or acceptance): a control Run
//! started, paused and cancelled through the product HTTP API while the product host (`hoh __host`, environment
//! cleared, PATH=/usr/bin:/bin and a private HOME as the release manager gives it: no agent CLI) does the first
//! backfill of a small project that holds an approved specification and the release fixture's team file. Pause and
//! Cancel must answer 202 and persist (each at the revision read after the pause settled, one STALE_REVISION retry
//! allowed and recorded: lead ruling G2, 2026-12-10), and the Run must dispatch nothing: no Attempt, session, lease or
//! task row, and every process of the host from before StartRun until the host ended is one of the cancel workspace
//! records' git reads (argv matched exactly, crates/hoh-app/src/host/control.rs `workspace_within`) and ended before the
//! stop (ruling G1): any other process, an agent's included, fails it. How that is observed and judged is the lead's
//! DC-T10S1-CHILDREN (rules 2-5, the release probe's rules, docs/m4-fixture-verification.md): git's trace2 event stream
//! names every git the host ran (pid, argv, exit), a watcher thread polls the host's task children every millisecond
//! and every pid it saw must be a traced git's. The facts go to `$HOH_T10S1_PROBE_OUT/probe.json` when it is set (the
//! gate's evidence), and to stdout.
use super::*;
use hoh_core::persistence::{Options, Store};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

/// Committed events before the rebuild: a first backfill of several seconds in a debug build.
const FILLER: usize = 60_000;
/// The release fixture's team file (scripts/product/m4measure/fixture/m4_fixture.rs CONFIG_TOML): every working role
/// staffed with codex, which the cleared PATH does not hold.
const CONFIG_TOML: &str = "config_version = \"1.0\"\n[team.developer]\nagent = \"codex\"\n[team.qa]\nagent = \"codex\"\n\
    [team.reviewer]\nagent = \"codex\"\nindependent_session = true\n";
/// The goal of the S1 release probe's control Run (scripts/product/m4measure/scale_probe.py).
const CONTROL_GOAL: &str = "m4 control probe";
/// DC-T10S1-CHILDREN rule 5: the largest gap allowed between two consecutive polls of the host's processes
/// (scripts/product/m4measure/scale_judge.py CHILD_GAP_MAX_S).
const CHILD_GAP_MAX_NS: u64 = 50_000_000;
/// Rule 5: the watcher takes its first poll, and ends once asked, within this.
const WATCH_END: Duration = Duration::from_secs(5);
/// Rule 3: the prefix of every git the host runs (crates/hoh-app/src/host/control.rs `git_run_limited`).
const GIT_PREFIX: [&str; 4] = ["git", "--no-optional-locks", "-c", "core.fsmonitor=false"];
/// git's empty tree: workspace_within's diff base when HEAD is unreadable.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Rule 6, stated with every PASS (scale_judge.CHILD_LIMIT).
const CHILD_LIMIT: &str = "a non-git process that starts and ends inside one poll gap (at most largest_gap_ns) is not \
    seen; an agent process lives for seconds, and the persisted facts (no Attempt, session, lease or task) prove no \
    dispatch independently";

fn repo_parent() -> R<PathBuf> {
    let repo = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    Ok(repo
        .parent()
        .ok_or("the repository has no parent")?
        .to_owned())
}

fn start_of(pid: u32) -> R<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .ok_or("stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("starttime")?
        .to_owned())
}

fn git(project: &Path, home: &Path, args: &[&str]) -> R {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .status()?;
    if !status.success() {
        return Err(format!("git {args:?}: {status}").into());
    }
    Ok(())
}

/// The project as a committed Git repository with one specification (Markdown and its generated index): the index's
/// sha256.
fn project_with_spec(project: &Path, home: &Path) -> R<String> {
    std::fs::create_dir_all(project.join("docs/spec"))?;
    std::fs::create_dir_all(home)?;
    let source = hoh_core::specindex::Source {
        path: "docs/spec/fixture.md".into(),
        bytes: "# 用户\nFixture\n# 范围\nFixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n\
                ## REQ-901 控制探针\n### AC-901-01\ngiven: fixture\nwhen: checked\nthen: fixture result\n\
                check: check-ac-901-01\n"
            .as_bytes()
            .to_vec(),
    };
    let index = hoh_core::specindex::generate_index(std::slice::from_ref(&source))?;
    std::fs::write(project.join(&source.path), &source.bytes)?;
    std::fs::write(project.join(hoh_core::specindex::PATH), index.bytes())?;
    std::fs::write(project.join(".gitignore"), ".hoh/\n")?;
    git(project, home, &["init", "-q"])?;
    git(project, home, &["add", "."])?;
    git(project, home, &["commit", "-q", "-m", "fixture project"])?;
    Ok(index.sha256())
}

/// FILLER committed events through an in-process host's production commit path (no Run exists yet, so nothing of it
/// can dispatch), the host stopped.
fn fill(project: &Path) -> R {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let host = Host::start(config(project)).await?;
        let mut n = 0;
        while n < FILLER {
            let batch: Vec<NewEvent> = (n..FILLER.min(n + 500))
                .map(|i| NewEvent {
                    intent: Intent::Progress,
                    project_id: host.project_id.clone(),
                    event_id: format!("t10s1-fixture/ev-{i}"),
                    run_id: None,
                    kind: ProducedEventKind::CandidateFrozen,
                    payload: json!({"candidate_id": format!("c-{i}")}),
                })
                .collect();
            n += batch.len();
            host.store()
                .commit(Commit {
                    events: batch,
                    ..Commit::default()
                })
                .await?;
        }
        if !host.shutdown().await {
            return Err::<(), Box<dyn std::error::Error + Send + Sync>>(
                "the fill host did not stop".into(),
            );
        }
        Ok(())
    })
}

/// A new UI generation still to build, the serving one deactivated (the first backfill of an upgraded store has no
/// ready generation): the store's debug production rebuild, then the old generation set inactive (test fixture SQL,
/// as s3_projection_ui does).
fn pending_first_backfill(project: &Path) -> R<Value> {
    let db = project.join(".hoh/state.db");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let serving = runtime.block_on(async {
        let store = Store::open(
            &db,
            Options {
                wal_probe: Some(probe()),
                ..Options::new(hoh_core::spawn::Direct::shared())
            },
        )?;
        let serving = store.reader()?.ui_index_status()?.generation;
        let building = store.debug_rebuild_ui_index(false).await?;
        if building.index_ready || building.indexed_through != 0 {
            return Err::<_, Box<dyn std::error::Error + Send + Sync>>(
                format!("the rebuild did not start from 0: {building:?}").into(),
            );
        }
        let ended = store.writer_ended();
        drop(store);
        if !ended.await {
            return Err("the store's writer did not end cleanly".into());
        }
        Ok(serving)
    })?;
    seed_sql(
        &db,
        &format!("UPDATE ui_index_generations SET active=0 WHERE generation={serving};"),
    )?;
    readback(
        &db,
        "SELECT json_object('generations', (SELECT json_group_array(json_array(generation, active, index_ready, \
         indexed_through, target_watermark)) FROM ui_index_generations), 'max_seq', (SELECT max(seq) FROM events))",
    )
}

/// One JSON value a read-only SQL statement of the test returns (python's sqlite3, read only, the host stopped).
fn readback(db: &Path, sql: &str) -> R<Value> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sqlite3, sys\n\
             c = sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True)\n\
             print(c.execute(sys.argv[2]).fetchone()[0])",
        ])
        .arg(db)
        .arg(sql)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// The product host `hoh __host <project>` with the release manager's environment shape: cleared, PATH=/usr/bin:/bin,
/// a private HOME (no agent CLI reachable). With `git_trace`, git's own trace2 event stream of every git the host runs
/// goes to that file (an observation aid: a git child often ends before a poll reads its argv; trace2 names each git's
/// pid and exact argv).
fn spawn_host(
    project: &Path,
    home: &Path,
    stderr: &Path,
    git_trace: Option<&Path>,
) -> R<std::process::Child> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hoh"));
    command
        .arg("__host")
        .arg(project)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8");
    if let Some(trace) = git_trace {
        command.env("GIT_TRACE2_EVENT", trace);
    }
    Ok(command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(stderr)?)
        .spawn()?)
}

/// git's trace2 event stream (DC-T10S1-CHILDREN rule 1a): (events, errors); a missing file or a line that is no
/// trace2 event is an error (rule 5).
fn trace2_events(trace: &Path) -> (Vec<Value>, Vec<String>) {
    let text = match std::fs::read_to_string(trace) {
        Ok(text) => text,
        Err(e) => return (Vec::new(), vec![format!("{}: {e}", trace.display())]),
    };
    let (mut events, mut errors) = (Vec::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        match serde_json::from_str::<Value>(line) {
            Ok(event) if event["event"].is_string() && event["sid"].is_string() => {
                events.push(event)
            }
            Ok(_) => errors.push(format!("line {}: not a trace2 event", n + 1)),
            Err(e) => errors.push(format!("line {}: {e}", n + 1)),
        }
    }
    (events, errors)
}

/// A trace2 event's `time` (UTC, microseconds: "2026-12-10T06:12:00.726023Z") as microseconds since the epoch.
fn trace2_us(time: &str) -> Option<u64> {
    let (day, clock) = time.split_once('T')?;
    let (whole, micro) = clock.strip_suffix('Z')?.split_once('.')?;
    if micro.len() != 6 {
        return None;
    }
    let number = |s: Option<&str>| s?.parse::<i64>().ok();
    let mut date = day.split('-');
    let (y, m, d) = (
        number(date.next())?,
        number(date.next())?,
        number(date.next())?,
    );
    let mut hms = whole.split(':');
    let (h, mi, sec) = (
        number(hms.next())?,
        number(hms.next())?,
        number(hms.next())?,
    );
    if date.next().is_some() || hms.next().is_some() || !(1..=12).contains(&m) {
        return None;
    }
    // Days since 1970-01-01 of the proleptic Gregorian date (H. Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let seconds = u64::try_from(((days * 24 + h) * 60 + mi) * 60 + sec).ok()?;
    seconds
        .checked_mul(1_000_000)?
        .checked_add(micro.parse::<u64>().ok()?)
}

/// Nanoseconds since `zero` (the watcher's and the window's monotonic clock).
fn nanos_since(zero: Instant) -> u64 {
    u64::try_from(zero.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// CLOCK_REALTIME now in microseconds since the epoch (git's trace2 times are on that clock).
fn realtime_us() -> R<u64> {
    Ok(u64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_micros(),
    )?)
}

/// The host's port and token once host.json names `pid` (it announces itself after its ready callback).
fn announced(project: &Path, child: &mut std::process::Child) -> R<(u16, String)> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(format!("the host ended before it announced itself: {status}").into());
        }
        if let Ok(raw) = std::fs::read(project.join(".hoh/host.json"))
            && let Ok(info) = serde_json::from_slice::<Value>(&raw)
            && info["pid"].as_u64() == Some(u64::from(child.id()))
        {
            let port = u16::try_from(info["port"].as_u64().ok_or("host.json port")?)?;
            let token = info["token"].as_str().ok_or("host.json token")?.to_owned();
            return Ok((port, token));
        }
        if Instant::now() >= end {
            return Err("the host did not announce itself within 60 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// SIGTERM to `child` (this test's own host, by its pid), then wait at most 30 s, SIGKILL past that.
fn stop(child: &mut std::process::Child) -> R<std::process::ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("pid")?,
        rustix::process::Signal::TERM,
    )?;
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the host did not stop within 30 s of SIGTERM".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One HTTP exchange with the host (`Connection: close`): status and JSON body (null when empty).
fn call(port: u16, token: &str, method: &str, path: &str, body: Option<&Value>) -> R<(u16, Value)> {
    call_within(port, token, method, path, body, Duration::from_secs(30))
}

/// [`call`] whose reads wait at most `read` each (T10S1-R-206: a settling read within the settle limit).
fn call_within(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    read: Duration,
) -> R<(u16, Value)> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(read.max(Duration::from_millis(1))))?;
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing HTTP header terminator")?;
    let head = std::str::from_utf8(&raw[..split])?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status")?;
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.contains("chunked"));
    let payload = if chunked {
        decode_chunked(&raw[split + 4..])?
    } else {
        raw[split + 4..].to_vec()
    };
    let value = if payload.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&payload)?
    };
    Ok((status, value))
}

/// One HTTP exchange with the same request bytes as [`call`], sent by the approval fixture's python under a
/// root-owned sudo boundary (ADR-038). The host then judges that peer, not this test process's ancestors.
fn call_as_user(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    // The fixture's `R` is `Box<dyn Error>` (pty). This module's `R` also requires Send + Sync.
    let (status, raw) = crate::world::approval::request(false, &port.to_string(), &request)
        .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.to_string().into() })?;
    let value = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&raw)?
    };
    Ok((status, value))
}

/// A run command `kind` at `revision` (one more try at the revision a fresh getRun reads after a STALE_REVISION): every
/// exchange, the last one deciding.
fn command(
    port: u16,
    token: &str,
    run: &str,
    kind: &str,
    key: &str,
    revision: Value,
) -> R<Vec<Value>> {
    let mut revision = revision;
    let mut tries = Vec::new();
    for n in 0..2 {
        let body = json!({"schema_version": "1.0", "command_id": format!("t10s1-{key}-{n}"),
            "idempotency_key": format!("t10s1-{key}-{n}"), "expected_revision": revision, "run_id": run,
            "kind": kind, "payload": {"reason": "m4 control probe"}});
        let (status, answer) = call(port, token, "POST", "/v1/commands", Some(&body))?;
        tries.push(json!({"status": status, "body": answer, "expected_revision": revision}));
        let stale = status == 409 && answer["code"] == "STALE_REVISION";
        if !stale {
            break;
        }
        let (_, again) = call(port, token, "GET", &format!("/v1/runs/{run}"), None)?;
        revision = again["revision"].clone();
    }
    Ok(tries)
}

/// The run's revision read now (getRun 200 required).
fn revision_of(port: u16, token: &str, run: &str) -> R<Value> {
    let (status, got) = call(port, token, "GET", &format!("/v1/runs/{run}"), None)?;
    if status != 200 {
        return Err(format!("getRun {run}: {status}").into());
    }
    Ok(got["revision"].clone())
}

/// After an accepted PauseRun: getRun every 20 ms, at most `limit` (each read's wait clamped to what is left of it,
/// T10S1-R-206), until the run is PAUSED or its revision moved past the first read's (ruling G2: the pause settled);
/// every read listed, the last one deciding.
fn settle_pause(port: u16, token: &str, run: &str, limit: Duration) -> R<Vec<Value>> {
    let end = Instant::now() + limit;
    let mut reads: Vec<Value> = Vec::new();
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let got = get_run_within(port, token, run, left)?;
        let first = reads.first().unwrap_or(&got)["revision"].as_u64();
        let settled = got["state"] == "PAUSED" || got["revision"].as_u64() > first;
        reads.push(got);
        if settled || Instant::now() >= end {
            return Ok(reads);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn start_run(port: u16, token: &str, key: &str, goal: &str) -> R<Value> {
    let body = json!({"schema_version": "1.0", "command_id": format!("t10s1-{key}"),
        "idempotency_key": format!("t10s1-{key}"), "expected_revision": 0, "run_id": null, "kind": "StartRun",
        "payload": {"goal": goal, "mode": "BUILD", "interactive": true}});
    let (status, answer) = call(port, token, "POST", "/v1/commands", Some(&body))?;
    Ok(json!({"status": status, "body": answer}))
}

fn get_run(port: u16, token: &str, run: &str) -> R<Value> {
    get_run_within(port, token, run, Duration::from_secs(30))
}

fn get_run_within(port: u16, token: &str, run: &str, read: Duration) -> R<Value> {
    let (status, got) = call_within(port, token, "GET", &format!("/v1/runs/{run}"), None, read)?;
    Ok(
        json!({"status": status, "state": got["state"], "revision": got["revision"],
        "index_status": got["projection"]["ui"]["index_status"], "watermark": got["watermark"]}),
    )
}

/// A command line as its arguments.
fn split_argv(raw: &[u8]) -> Vec<String> {
    raw.split(|c| *c == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

/// The host's processes now (DC-T10S1-CHILDREN rule 1b, debug: the children of the host's threads): (their pids,
/// whether the host itself, that pid with that start time, was there). A thread or process that ended between its
/// listing and its read is no error; any other failed read goes to `errors`.
fn host_source(pid: u32, start: &str, errors: &mut Vec<String>) -> (BTreeSet<u32>, bool) {
    let gone = |e: &std::io::Error| {
        e.kind() == std::io::ErrorKind::NotFound
            || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
    };
    let mut kids = BTreeSet::new();
    if start_of(pid).ok().as_deref() != Some(start) {
        return (kids, false);
    }
    let tasks = match std::fs::read_dir(format!("/proc/{pid}/task")) {
        Ok(tasks) => tasks,
        Err(e) if gone(&e) => return (kids, false),
        Err(e) => {
            errors.push(format!("task: {e}"));
            return (kids, true);
        }
    };
    for task in tasks {
        let path = match task {
            Ok(task) => task.path().join("children"),
            Err(e) => {
                errors.push(format!("task entry: {e}"));
                continue;
            }
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for child in text.split_whitespace() {
                    match child.parse::<u32>() {
                        Ok(child) => {
                            kids.insert(child);
                        }
                        Err(e) => errors.push(format!("children {child:?}: {e}")),
                    }
                }
            }
            Err(e) if gone(&e) => {}
            Err(e) => errors.push(format!("children: {e}")),
        }
    }
    (kids, true)
}

/// DC-T10S1-CHILDREN rule 1b (debug): a thread of the test (no interpreter lock here) polls the host's processes every
/// millisecond from its start until `on` is cleared, then takes one last poll and sends its facts, the release
/// poller's (scripts/product/m4measure/child_poll.py): polls, the first and last poll and the largest gap between two
/// consecutive ones (nanoseconds since `zero`), whether the host was in the source at the first and the last poll,
/// errors, and every process seen, keyed pid/start time: the argvs read, `own` (the host's argv: between fork and
/// exec), `empty` (an ended, unreaped child), `unreadable`, first and last seen. `first` is set after the first poll.
fn watch_children(
    pid: u32,
    start: String,
    zero: Instant,
    on: Arc<AtomicBool>,
    first: Arc<AtomicBool>,
) -> std::sync::mpsc::Receiver<Value> {
    let (send, facts) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let own = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let mut procs: BTreeMap<String, Value> = BTreeMap::new();
        let mut errors: Vec<String> = Vec::new();
        let (mut polls, mut first_ns, mut last_ns, mut gap) =
            (0_u64, None::<u64>, None::<u64>, 0_u64);
        let mut host_at_first = None;
        let mut host_at_last: Option<bool>;
        loop {
            let last_round = !on.load(Ordering::SeqCst);
            let (kids, host) = host_source(pid, &start, &mut errors);
            let at = nanos_since(zero);
            if let Some(before) = last_ns {
                gap = gap.max(at.saturating_sub(before));
            }
            polls += 1;
            if first_ns.is_none() {
                first_ns = Some(at);
                host_at_first = Some(host);
            }
            last_ns = Some(at);
            host_at_last = Some(host);
            for kid in kids {
                let kid_start = start_of(kid).ok();
                let raw = std::fs::read(format!("/proc/{kid}/cmdline")).ok();
                let key = format!("{kid}/{}", kid_start.as_deref().unwrap_or("-"));
                let entry = procs.entry(key).or_insert_with(|| {
                    json!({"pid": kid, "start_time": kid_start, "first_ns": at, "argvs": [], "own": false,
                           "empty": false, "unreadable": false})
                });
                entry["last_ns"] = json!(at);
                match raw {
                    None => entry["unreadable"] = json!(true),
                    Some(raw) if raw == own => entry["own"] = json!(true),
                    Some(raw) if raw.iter().all(|b| *b == 0) => entry["empty"] = json!(true),
                    Some(raw) => {
                        let argv = json!(split_argv(&raw));
                        if let Some(list) = entry["argvs"].as_array_mut()
                            && !list.contains(&argv)
                        {
                            list.push(argv);
                        }
                    }
                }
            }
            first.store(true, Ordering::SeqCst);
            if last_round {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let error_count = errors.len();
        errors.truncate(50);
        let _ = send.send(json!({"source": "children", "host": {"pid": pid, "start_time": start, "argv": split_argv(&own)}, "polls": polls,
            "first_ns": first_ns, "last_ns": last_ns, "largest_gap_ns": gap, "host_at_first": host_at_first,
            "host_at_last": host_at_last, "errors": errors, "error_count": error_count,
            "procs": procs.into_values().collect::<Vec<_>>()}));
    });
    facts
}

/// The exact argv of every git one cancel workspace record ran (control.rs `workspace_within`), in order: both
/// rev-parses, the diff against the record's head (git's empty tree when it is null), ls-files, status; a record with
/// an error stops at the git its error names ("git <args>: exit status: N"). None when the record cannot be accounted
/// for (no object, a head that is no object id, an error naming no git of the record).
fn workspace_reads(record: &Value) -> Option<Vec<Vec<String>>> {
    let object_id = |s: &str| {
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    record.as_object()?;
    let base = match &record["head"] {
        Value::Null => EMPTY_TREE.to_owned(),
        Value::String(head) if object_id(head) => head.clone(),
        _ => return None,
    };
    let tails: [Vec<&str>; 5] = [
        vec!["rev-parse", "--verify", "HEAD"],
        vec!["rev-parse", "--verify", "HEAD^{tree}"],
        vec!["diff", "--binary", "--no-ext-diff", "--no-textconv", &base],
        vec!["ls-files", "-z", "--others", "--exclude-standard"],
        vec!["status", "--porcelain", "-z"],
    ];
    let reads: Vec<Vec<String>> = tails
        .iter()
        .map(|tail| {
            GIT_PREFIX
                .iter()
                .chain(tail)
                .map(|a| (*a).to_owned())
                .collect()
        })
        .collect();
    match &record["error"] {
        Value::Null => Some(reads),
        Value::String(error) => {
            let (args, code) = error.strip_prefix("git ")?.rsplit_once(": exit status: ")?;
            let digits = code.strip_prefix('-').unwrap_or(code);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let named = tails.iter().position(|tail| tail.join(" ") == args)?;
            (named >= 2).then(|| reads[..=named].to_vec())
        }
        _ => None,
    }
}

/// DC-T10S1-CHILDREN rules 2-5 on the gate's facts (the release probe's scale_judge.children_clause; one rule text in
/// docs/m4-fixture-verification.md): {status PASS, gits, apart, seen, polls, largest_gap_ns, limit} or {status FAIL,
/// reason OBSERVATION_INVALID | CONTROL_CHILD, why, detail}. `window`: {realtime_us, mono_ns} read right before
/// StartRun was sent; `host_ended_ns`: read once the host was reaped; `poll`: the watcher's facts, None when it did not
/// end within WATCH_END; `prestop`: the read right before the stop ({host_present, alive, errors}); `trace2`: (events,
/// errors) of git's stream; `records`: the control Run's persisted cancel.workspace payloads.
fn children_verdict(
    window: &Value,
    host_ended_ns: u64,
    poll: Option<&Value>,
    prestop: &Value,
    trace2: &(Vec<Value>, Vec<String>),
    records: &[Value],
) -> Value {
    let fail = |reason: &str, why: &str, detail: Value| json!({"status": "FAIL", "reason": reason, "why": why, "detail": detail});
    let invalid = |why: &str, detail: Value| fail("OBSERVATION_INVALID", why, detail);
    let empty = |v: &Value| v.as_array().is_some_and(Vec::is_empty);
    // Rule 5: the observation itself.
    let Some(poll) = poll else {
        return invalid("the watcher did not end within its bound", Value::Null);
    };
    if !empty(&poll["errors"]) || poll["error_count"].as_u64().is_some_and(|n| n != 0) {
        return invalid("the poll reported errors", poll["errors"].clone());
    }
    if poll["host_at_first"] != true
        || prestop["host_present"] != true
        || !empty(&prestop["errors"])
    {
        return invalid(
            "the host was not in the polled source",
            json!({"host_at_first": poll["host_at_first"], "prestop": prestop}),
        );
    }
    let (Some(first), Some(last), Some(gap), Some(polls)) = (
        poll["first_ns"].as_u64(),
        poll["last_ns"].as_u64(),
        poll["largest_gap_ns"].as_u64(),
        poll["polls"].as_u64(),
    ) else {
        return invalid("the poll timestamps were not recorded", poll.clone());
    };
    let (Some(window_ns), Some(window_us)) =
        (window["mono_ns"].as_u64(), window["realtime_us"].as_u64())
    else {
        return invalid("the window was not recorded", window.clone());
    };
    if polls < 2 || first > window_ns || last < host_ended_ns {
        return invalid(
            "the polls do not cover the window",
            json!({"first_ns": first, "window_ns": window_ns, "last_ns": last, "host_ended_ns": host_ended_ns,
                   "polls": polls}),
        );
    }
    if gap > CHILD_GAP_MAX_NS {
        return invalid(
            "poll gap",
            json!({"largest_gap_ns": gap, "limit_ns": CHILD_GAP_MAX_NS}),
        );
    }
    let (events, errors) = trace2;
    if !errors.is_empty() {
        return invalid("the trace2 stream is missing or unparsed", json!(errors));
    }
    let Some(procs) = poll["procs"].as_array() else {
        return invalid("the poll lists no processes", Value::Null);
    };
    // Rule 2: only the host alive right before its stop.
    if !empty(&prestop["alive"]) {
        return fail(
            "CONTROL_CHILD",
            "alive at the host stop",
            prestop["alive"].clone(),
        );
    }
    // Rule 2: git starts before the window's CLOCK_REALTIME reading are listed apart, never judged in it.
    let (mut starts, mut apart) = (Vec::new(), Vec::new());
    for event in events.iter().filter(|e| e["event"] == "start") {
        let sid = event["sid"].as_str().unwrap_or_default();
        let Some(pid) = sid
            .rsplit_once("-P")
            .and_then(|(_, p)| u32::from_str_radix(p, 16).ok())
        else {
            return invalid("a trace2 start without a pid in its sid", event.clone());
        };
        let Some(us) = event["time"].as_str().and_then(trace2_us) else {
            return invalid("a trace2 start without a time", event.clone());
        };
        let entry = json!({"sid": sid, "pid": pid, "argv": event["argv"], "time": event["time"]});
        if us >= window_us {
            starts.push(entry);
        } else {
            apart.push(entry);
        }
    }
    let sids: BTreeSet<&str> = starts.iter().filter_map(|s| s["sid"].as_str()).collect();
    let ours = |e: &&Value| e["sid"].as_str().is_some_and(|s| sids.contains(s));
    // Rule 3: each start has its exit; none started a child.
    if let Some(spawned) = events
        .iter()
        .filter(ours)
        .find(|e| e["event"] == "child_start")
    {
        return fail(
            "CONTROL_CHILD",
            "a traced git started a child",
            spawned.clone(),
        );
    }
    let exits: BTreeMap<&str, Value> = events
        .iter()
        .filter(ours)
        .filter(|e| e["event"] == "exit")
        .filter_map(|e| Some((e["sid"].as_str()?, e["code"].clone())))
        .collect();
    if let Some(unended) = starts
        .iter()
        .find(|s| !exits.contains_key(s["sid"].as_str().unwrap_or_default()))
    {
        return fail("CONTROL_CHILD", "a traced git has no exit", unended.clone());
    }
    // Rule 3: exactly the reads of every persisted cancel workspace record (a multiset).
    let mut expected = Vec::new();
    for record in records {
        let Some(reads) = workspace_reads(record) else {
            return fail(
                "CONTROL_CHILD",
                "a workspace record without its git reads",
                record.clone(),
            );
        };
        expected.extend(reads.iter().map(|argv| json!(argv).to_string()));
    }
    expected.sort();
    if !expected.is_empty() && starts.is_empty() && apart.is_empty() {
        // git-config(1) trace2.destinationDebug: a target git cannot open silently disables tracing.
        return invalid(
            "git wrote no trace2 event while a record names its reads",
            json!({"records": records.len()}),
        );
    }
    let mut traced: Vec<String> = starts.iter().map(|s| s["argv"].to_string()).collect();
    traced.sort();
    if traced != expected {
        return fail(
            "CONTROL_CHILD",
            "the traced gits are not the workspace records' reads",
            json!({"traced": traced, "expected": expected, "records": records.len()}),
        );
    }
    // Rule 4: every process a poll saw in the window is one of those gits (or a traced git's child), by pid.
    let mut known: BTreeSet<u64> = starts.iter().filter_map(|s| s["pid"].as_u64()).collect();
    known.extend(
        events
            .iter()
            .filter(ours)
            .filter(|e| e["event"] == "child_exit")
            .filter_map(|e| e["pid"].as_u64()),
    );
    let seen: Vec<&Value> = procs
        .iter()
        .filter(|c| c["last_ns"].as_u64().is_none_or(|l| l >= window_ns))
        .collect();
    if let Some(stranger) = seen
        .iter()
        .find(|c| !c["pid"].as_u64().is_some_and(|p| known.contains(&p)))
    {
        return fail(
            "CONTROL_CHILD",
            "a process no trace2 start names",
            (*stranger).clone(),
        );
    }
    let gits: Vec<Value> = starts
        .iter()
        .map(|s| json!({"pid": s["pid"], "argv": s["argv"], "exit": exits.get(s["sid"].as_str().unwrap_or_default())}))
        .collect();
    json!({"status": "PASS", "gits": gits, "apart": apart, "seen": seen, "polls": polls, "largest_gap_ns": gap,
           "pid_max": std::fs::read_to_string("/proc/sys/kernel/pid_max").ok().map(|t| t.trim().to_owned()),
           "limit": CHILD_LIMIT})
}

/// Arguments joined by one NUL and no trailing NUL. A `/proc` cmdline read torn inside an argument has no NUL
/// after the cut, so a trailing NUL would stop that partial argument being a prefix of the complete one.
fn nul_joined(argv: &Value) -> Option<Vec<u8>> {
    let args = argv.as_array()?;
    let mut bytes = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            bytes.push(0);
        }
        bytes.extend_from_slice(arg.as_str()?.as_bytes());
    }
    Some(bytes)
}

/// DC-T10S1-EXECTEAR (D1): `read` is an exec tear between `own` (the host's NUL-joined cmdline) and `complete`
/// (the NUL-joined target argv) when `len(read) <= len(complete)` and there is `k` with `1 <= k <= len(read)` such
/// that `read[..k] == own[..k]` and `read[k..] == complete[k..read.len()]`.
fn is_exec_tear(read: &[u8], complete: &[u8], own: &[u8]) -> bool {
    read.len() <= complete.len()
        && (1..=read.len().min(own.len()))
            .any(|k| read[..k] == own[..k] && read[k..] == complete[k..read.len()])
}

/// DC-T10S1-EXECTEAR (D1): `read` is consistent with `complete` when it is a byte-prefix of `complete`
/// (T10S1-CI-TORN) or an exec tear between `own` and `complete`.
fn consistent_with(read: &[u8], complete: &[u8], own: &[u8]) -> bool {
    complete.starts_with(read) || is_exec_tear(read, complete, own)
}

/// The argv judged for one polled process (DC-T10S1-EXECTEAR amendment 1, D2').
///
/// Empty reads are ignored everywhere.
/// (a) `fallback` (`T`, trace2's start argv of that pid) present: every non-empty read must be consistent
/// with `T` under D1 (`consistent_with(r, T, own)`); otherwise `None`. Selects the longest non-empty read
/// that is a byte-prefix of `T`, or `T` when no non-empty read is a byte-prefix of `T` (all reads are exec
/// tears of `T`, or there are no non-empty reads).
/// (b) `fallback` absent: candidates are the distinct non-empty reads that are not byte-prefixes of `own`.
/// Selects the unique candidate `A` with which every non-empty read is consistent under D1; no such
/// candidate, or more than one, -> `None`.
fn selected_argv(reads: &[Value], fallback: Option<Value>, own: &[u8]) -> Option<Value> {
    let mut joined = Vec::with_capacity(reads.len());
    for read in reads {
        joined.push(nul_joined(read)?);
    }
    let non_empty: Vec<(usize, &[u8])> = joined
        .iter()
        .enumerate()
        .filter(|(_, bytes)| !bytes.is_empty())
        .map(|(idx, bytes)| (idx, bytes.as_slice()))
        .collect();

    if let Some(fb) = fallback {
        let t = nul_joined(&fb)?;
        if !non_empty
            .iter()
            .all(|(_, bytes)| consistent_with(bytes, &t, own))
        {
            return None;
        }
        return match non_empty
            .iter()
            .filter(|(_, bytes)| t.starts_with(bytes))
            .max_by_key(|(_, bytes)| bytes.len())
        {
            Some(&(idx, _)) => Some(reads[idx].clone()),
            None => Some(fb),
        };
    }

    if non_empty.is_empty() {
        return None;
    }

    let mut distinct_candidates: Vec<(usize, &[u8])> = Vec::new();
    for &(idx, bytes) in &non_empty {
        if own.starts_with(bytes) {
            continue;
        }
        if !distinct_candidates
            .iter()
            .any(|&(prev_idx, _)| reads[prev_idx] == reads[idx])
        {
            distinct_candidates.push((idx, bytes));
        }
    }

    let mut matching = distinct_candidates.into_iter().filter(|&(_, cand_bytes)| {
        non_empty
            .iter()
            .all(|(_, bytes)| consistent_with(bytes, cand_bytes, own))
    });
    let first = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    Some(reads[first.0].clone())
}

fn traced_argv_for_pid(events: &[Value], pid: &Value) -> Option<Value> {
    events
        .iter()
        .filter(|e| e["event"] == "start")
        .find(|e| {
            e["sid"]
                .as_str()
                .and_then(|s| s.rsplit_once("-P"))
                .and_then(|(_, p)| u32::from_str_radix(p, 16).ok())
                .is_some_and(|p| pid.as_u64() == Some(u64::from(p)))
        })
        .map(|e| e["argv"].clone())
}

/// The cancel workspace record's git reads (crates/hoh-app/src/host/control.rs `git` and `workspace_within`): the
/// exact argv each one runs with; `diff` names HEAD's object id (or the empty tree's) as its last argument.
fn workspace_git_read(argv: &Value) -> Option<&'static str> {
    let argv: Vec<&str> = argv
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let (prefix, rest) = argv.split_at_checked(4)?;
    if prefix != ["git", "--no-optional-locks", "-c", "core.fsmonitor=false"] {
        return None;
    }
    let object_id = |s: &str| {
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    match rest {
        ["rev-parse", "--verify", "HEAD"] => Some("rev-parse HEAD"),
        ["rev-parse", "--verify", "HEAD^{tree}"] => Some("rev-parse HEAD^{tree}"),
        ["diff", "--binary", "--no-ext-diff", "--no-textconv", base] if object_id(base) => {
            Some("diff")
        }
        ["ls-files", "-z", "--others", "--exclude-standard"] => Some("ls-files"),
        ["status", "--porcelain", "-z"] => Some("status"),
        _ => None,
    }
}

fn wait_ready_line(log: &Path, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if std::fs::read_to_string(log).is_ok_and(|t| {
            t.lines()
                .any(|l| l.starts_with("ui.backfill.progress ") && l.ends_with(" index_ready=true"))
        }) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The counts the gate compares before and after the probe host (read only, the host stopped).
fn counts(db: &Path) -> R<Value> {
    readback(
        db,
        "SELECT json_object('attempts', (SELECT count(*) FROM attempts), 'sessions', (SELECT count(*) FROM sessions), \
         'tasks', (SELECT count(*) FROM tasks), 'leases', (SELECT count(*) FROM leases), \
         'runs', (SELECT json_group_array(json_array(run_id, state)) FROM runs))",
    )
}

/// The control Run's persisted facts after the host stopped.
fn control_facts(db: &Path, run: &str) -> R<Value> {
    readback(
        db,
        &format!(
            "SELECT json_object('state', (SELECT state FROM runs WHERE run_id='{run}'), \
             'spec_id', (SELECT spec_id FROM runs WHERE run_id='{run}'), \
             'commands', (SELECT json_group_array(json_array(kind, command_id)) FROM \
               (SELECT kind, command_id FROM commands WHERE run_id='{run}' ORDER BY accepted_at, command_id)), \
             'tasks', (SELECT count(*) FROM tasks WHERE run_id='{run}'), \
             'attempts', (SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id=a.task_id WHERE t.run_id='{run}'), \
             'events_by_kind', (SELECT json_group_object(kind, n) FROM \
               (SELECT kind, count(*) AS n FROM events WHERE run_id='{run}' GROUP BY kind)), \
             'outbox', (SELECT json_group_array(json_array(recipient_role, state)) FROM outbox WHERE run_id='{run}'))"
        ),
    )
}

#[test]
fn t10s1_control_run_during_first_backfill_answers_202_persists_and_dispatches_nothing() -> R {
    let root = tempfile::Builder::new()
        .prefix("t10s1-probe-")
        .tempdir_in(repo_parent()?)?;
    let project = root.path().join("p");
    let home = root.path().join("home");
    std::fs::create_dir_all(&project)?;
    let spec_sha256 = project_with_spec(&project, &home)?;
    fill(&project)?;
    // The team file only now: the in-process fill host (the test's own PATH) never saw a team or a Run.
    std::fs::write(project.join(".hoh/config.toml"), CONFIG_TOML)?;
    let db = project.join(".hoh/state.db");

    // The approved specification, through the product host in the release environment shape: StartRun (BLOCKED on
    // runtime:no_spec), ApproveSpec, then CancelRun of that run (the fixture holds no Run that could work).
    // ApproveSpec goes through the approval fixture. StartRun and CancelRun stay on `call` (no approval authority).
    let mut first = spawn_host(&project, &home, &root.path().join("host-a.stderr"), None)?;
    let approval = (|| -> R<Value> {
        let (port, token) = announced(&project, &mut first)?;
        let owner = start_run(
            port,
            &token,
            "spec-owner",
            "approve the fixture specification",
        )?;
        let owner_id = owner["body"]["run_id"]
            .as_str()
            .ok_or("spec owner run id")?
            .to_owned();
        let approved = {
            let (_, got) = call(port, &token, "GET", &format!("/v1/runs/{owner_id}"), None)?;
            let body = json!({"schema_version": "1.0", "command_id": "t10s1-approve", "idempotency_key": "t10s1-approve",
                "expected_revision": got["revision"], "run_id": owner_id, "kind": "ApproveSpec",
                "payload": {"spec_sha256": spec_sha256, "decision": "APPROVE_ONLY"}});
            let (status, answer) = call_as_user(port, &token, "POST", "/v1/commands", Some(&body))?;
            json!({"status": status, "body": answer})
        };
        let revision = revision_of(port, &token, &owner_id)?;
        let cancelled = command(
            port,
            &token,
            &owner_id,
            "CancelRun",
            "owner-cancel",
            revision,
        )?;
        let end = Instant::now() + Duration::from_secs(30);
        let mut state = get_run(port, &token, &owner_id)?;
        while state["state"] != "CANCELLED" && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
            state = get_run(port, &token, &owner_id)?;
        }
        Ok(
            json!({"owner": owner, "owner_id": owner_id, "approve": approved, "cancel": cancelled, "final": state}),
        )
    })();
    let first_stopped = stop(&mut first);
    let approval = approval?;
    assert!(
        first_stopped?.success(),
        "the approval host did not stop cleanly"
    );
    assert_eq!(
        approval["approve"]["status"], 202,
        "ApproveSpec: {approval}"
    );
    assert_eq!(
        approval["final"]["state"], "CANCELLED",
        "the spec owner run: {approval}"
    );
    let owner_id = approval["owner_id"].as_str().ok_or("owner id")?.to_owned();

    let pending = pending_first_backfill(&project)?;
    let before = counts(&db)?;

    let git_trace = root.path().join("git-trace2.jsonl");
    let mut child = spawn_host(
        &project,
        &home,
        &root.path().join("host-b.stderr"),
        Some(&git_trace),
    )?;
    let host_pid = child.id();
    let host_start = start_of(host_pid).unwrap_or_default();
    let zero = Instant::now();
    let on = Arc::new(AtomicBool::new(true));
    let first_poll = Arc::new(AtomicBool::new(false));
    let watcher = watch_children(
        host_pid,
        host_start.clone(),
        zero,
        on.clone(),
        first_poll.clone(),
    );
    let at = |t: Instant| t.duration_since(zero).as_secs_f64() * 1000.0;
    let probe_run = (|| -> R<Value> {
        let (port, token) = announced(&project, &mut child)?;
        let announced_ms = at(Instant::now());
        let polled = Instant::now() + WATCH_END;
        while !first_poll.load(Ordering::SeqCst) {
            if Instant::now() >= polled {
                return Err("the child watcher took no first poll within WATCH_END".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let owner_rebuilding = get_run(port, &token, &owner_id)?;
        // DC-T10S1-CHILDREN rule 2: the window opens here (CLOCK_REALTIME for git's trace2 times, the watcher's clock
        // for its polls) and closes once the host was reaped.
        let window = json!({"realtime_us": realtime_us()?, "mono_ns": nanos_since(zero)});
        let start_sent_ms = at(Instant::now());
        let started = start_run(port, &token, "control", CONTROL_GOAL)?;
        let run = started["body"]["run_id"]
            .as_str()
            .ok_or("control run id")?
            .to_owned();
        let after_start = get_run(port, &token, &run)?;
        let pause = command(
            port,
            &token,
            &run,
            "PauseRun",
            "pause",
            after_start["revision"].clone(),
        )?;
        // Ruling G2: the cancel reads the revision once the pause settled (PAUSED, or the revision moved).
        let settling = settle_pause(port, &token, &run, Duration::from_secs(10))?;
        let settled_revision = settling
            .last()
            .map(|r| r["revision"].clone())
            .unwrap_or_default();
        let cancel = command(port, &token, &run, "CancelRun", "cancel", settled_revision)?;
        let after_cancel = get_run(port, &token, &run)?;
        let cancel_answered_ms = at(Instant::now());
        let page = |path: String| {
            call(port, &token, "GET", &path, None).map_or_else(
                |e| json!({"error": e.to_string()}),
                |(status, body)| json!({"status": status, "code": body["code"], "details": body["details"]}),
            )
        };
        let paging = json!({
            "timeline": page(format!("/v1/runs/{run}/timeline?limit=100")),
            "inputs": page(format!("/v1/runs/{run}/inputs?limit=100")),
        });
        let ready_line = wait_ready_line(&project.join(".hoh/host.log"), Duration::from_secs(120));
        let ready_ms = at(Instant::now());
        let end = Instant::now() + Duration::from_secs(30);
        let mut last = get_run(port, &token, &run)?;
        while last["state"] != "CANCELLED" && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
            last = get_run(port, &token, &run)?;
        }
        // Several runner ticks after the cancel and the backfill: anything the Run would start shows up here.
        std::thread::sleep(Duration::from_secs(5));
        let settled = get_run(port, &token, &run)?;
        Ok(
            json!({"run_id": run, "announced_ms": announced_ms, "owner_rebuilding": owner_rebuilding,
            "window": window, "start_sent_ms": start_sent_ms, "start": started, "after_start": after_start, "pause": pause,
            "pause_settling": settling, "cancel": cancel, "after_cancel": after_cancel,
            "cancel_answered_ms": cancel_answered_ms, "paging_while_rebuilding": paging,
            "ready_line": ready_line, "ready_ms": ready_ms, "cancelled": last, "settled": settled}),
        )
    })();
    // Rule 2: the read of the host's processes right before its stop: nothing but the host alive.
    let mut prestop_errors = Vec::new();
    let (alive_now, host_present) = host_source(host_pid, &host_start, &mut prestop_errors);
    let alive_now: Vec<Value> = alive_now
        .iter()
        .map(|p| {
            json!({"pid": p, "start_time": start_of(*p).ok(),
                   "cmdline": std::fs::read(format!("/proc/{p}/cmdline")).ok().map(|b| split_argv(&b))})
        })
        .collect();
    let prestop = json!({"host_present": host_present, "alive": alive_now, "errors": prestop_errors,
                         "mono_ns": nanos_since(zero)});
    let stop_ms = at(Instant::now());
    let stopped = stop(&mut child);
    // The host reaped: the window closes; the watcher takes one more poll and ends within WATCH_END (rule 5).
    let host_ended_ns = nanos_since(zero);
    on.store(false, Ordering::SeqCst);
    let poll = watcher.recv_timeout(WATCH_END).ok();
    let trace2 = trace2_events(&git_trace);
    let probe_run = probe_run?;
    let stopped_ok = stopped?.success();
    let run = probe_run["run_id"].as_str().ok_or("run id")?.to_owned();
    let after = counts(&db)?;
    let control = control_facts(&db, &run)?;
    // Rule 3: the cancel workspace records persisted for the control Run, each naming the gits it ran.
    let records = readback(
        &db,
        &format!(
            "SELECT json_group_array(json(payload_json)) FROM (SELECT payload_json FROM events \
             WHERE run_id='{run}' AND kind='cancel.workspace' ORDER BY seq)"
        ),
    )?;
    let verdict = children_verdict(
        &probe_run["window"],
        host_ended_ns,
        poll.as_ref(),
        &prestop,
        &trace2,
        records.as_array().map_or(&[][..], Vec::as_slice),
    );
    // Each process the watcher saw in the window, with the argv `selected_argv` judged (DC-T10S1-EXECTEAR
    // amendment 1, D1/D2'/D3): empty reads ignored; with trace2 start `T`, every non-empty read must be
    // consistent with `T` (byte-prefix or exec tear with `host_own`), selecting the longest byte-prefix of `T`
    // or `T` itself; without `T`, the unique distinct non-empty read not a byte-prefix of `host_own` with
    // which every non-empty read is consistent, else nothing; and every git the stream names.
    let traced_argv = |pid: &Value| traced_argv_for_pid(&trace2.0, pid);
    // T10S1-R-303 (RM-V12): every pid git's trace2 stream names among its starts.
    let traced_pids: BTreeSet<u64> = trace2
        .0
        .iter()
        .filter(|e| e["event"] == "start")
        .filter_map(|e| {
            e["sid"]
                .as_str()
                .and_then(|s| s.rsplit_once("-P"))
                .and_then(|(_, p)| u32::from_str_radix(p, 16).ok())
                .map(u64::from)
        })
        .collect();
    let window_ns = probe_run["window"]["mono_ns"].as_u64().unwrap_or(u64::MAX);
    let host_own = poll
        .as_ref()
        .and_then(|p| nul_joined(&p["host"]["argv"]))
        .unwrap_or_default();
    let in_window: Vec<Value> = poll
        .as_ref()
        .and_then(|p| p["procs"].as_array())
        .into_iter()
        .flatten()
        .filter(|c| c["last_ns"].as_u64().is_none_or(|l| l >= window_ns))
        .map(|c| {
            let mut c = c.clone();
            let argv = selected_argv(
                c["argvs"].as_array().map(Vec::as_slice).unwrap_or(&[]),
                traced_argv(&c["pid"]),
                &host_own,
            )
            .unwrap_or_default();
            c["git_read"] = json!(workspace_git_read(&argv));
            c
        })
        .collect();
    let traced: Vec<Value> = trace2
        .0
        .iter()
        .filter(|e| e["event"] == "start")
        .map(|e| json!({"sid": e["sid"], "argv": e["argv"], "time": e["time"], "git_read": workspace_git_read(&e["argv"])}))
        .collect();
    let facts = json!({
        "approval": approval, "pending_backfill": pending, "host": {"pid": host_pid, "start": host_start,
        "stopped_cleanly": stopped_ok, "stop_ms": stop_ms, "ended_ns": host_ended_ns}, "probe": probe_run,
        "before": before, "after": after, "control": control, "workspace_records": records, "prestop": prestop,
        "poll": poll, "trace2_errors": trace2.1, "children_in_window": in_window, "git_trace2_starts": traced,
        "children_verdict": verdict,
    });
    println!("t10s1 probe facts: {facts}");
    if let Some(out) = std::env::var_os("HOH_T10S1_PROBE_OUT") {
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out)?;
        std::fs::write(out.join("probe.json"), serde_json::to_vec_pretty(&facts)?)?;
        for name in ["host-a.stderr", "host-b.stderr", "git-trace2.jsonl"] {
            let _ = std::fs::copy(root.path().join(name), out.join(name));
        }
        let _ = std::fs::copy(project.join(".hoh/host.log"), out.join("host.log"));
    }

    let tries = |v: &Value| {
        v.as_array()
            .map(|t| {
                t.iter()
                    .map(|x| {
                        (
                            x["status"].as_u64(),
                            x["body"]["code"].as_str().map(str::to_owned),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let stale = (Some(409), Some("STALE_REVISION".to_owned()));
    let accepted = (Some(202), None);
    let pause_tries = tries(&probe_run["pause"]);
    let cancel_tries = tries(&probe_run["cancel"]);
    let rebuilding = json!({"state": "rebuilding", "generation": null, "indexed_through": null});
    let counts_equal = |k: &str| before[k].is_u64() && before[k] == after[k];
    let checks = json!({
        "start_202": probe_run["start"]["status"] == 202,
        "first_backfill_at_start": probe_run["owner_rebuilding"]["index_status"] == rebuilding,
        // Ruling G2 (T10S1-R-206: Pause as Cancel): exactly 202, or one 409 STALE_REVISION then 202 at the revision
        // read again.
        "pause_202": pause_tries == vec![accepted.clone()] || pause_tries == vec![stale.clone(), accepted.clone()],
        "cancel_202": cancel_tries == vec![accepted.clone()] || cancel_tries == vec![stale, accepted],
        "pause_settled_before_cancel": probe_run["pause_settling"].as_array().is_some_and(|r| {
            r.last().is_some_and(|l| l["state"] == "PAUSED" || l["revision"].as_u64() > r[0]["revision"].as_u64())
        }),
        "cancel_answered_while_rebuilding": probe_run["after_cancel"]["index_status"] == rebuilding,
        "backfill_finished": probe_run["ready_line"] == true,
        "cancelled": probe_run["settled"]["state"] == "CANCELLED" && control["state"] == "CANCELLED",
        "pause_and_cancel_persisted": control["commands"].as_array().is_some_and(|c| {
            c.iter().any(|k| k[0] == "PauseRun") && c.iter().any(|k| k[0] == "CancelRun")
        }),
        "no_attempt": control["attempts"] == 0 && counts_equal("attempts"),
        "no_session": counts_equal("sessions"),
        "no_lease": counts_equal("leases"),
        "no_task": control["tasks"] == 0 && counts_equal("tasks"),
        // Ruling G1: every child in the window is one of the workspace record's git reads, ended before the stop.
        "children_are_workspace_git_reads": in_window.iter().all(|c| c["git_read"].is_string()),
        "children_ended_before_stop": prestop["alive"].as_array().is_some_and(Vec::is_empty),
        // Every git the host ran (trace2, the ones no poll saw included) is one of those reads.
        "every_traced_git_is_a_workspace_read": traced.iter().all(|t| t["git_read"].is_string()),
        // DC-T10S1-CHILDREN rules 2-5: the traced gits are exactly the records' reads, each polled pid one of them,
        // the observation valid (trace2 parsed, the watcher ended in time without errors, the host in its source at
        // the first poll and before the stop, the largest poll gap within CHILD_GAP_MAX_NS).
        "children_accounted_for": verdict["status"] == "PASS",
        // T10S1-R-303 (RM-V12): the polls themselves saw at least one of the traced gits (not all: a git that lives
        // inside one poll gap is not seen, rule 6); a watcher blind to the host's children must not pass on trace2
        // alone.
        "children_saw_a_traced_git": in_window
            .iter()
            .any(|c| c["pid"].as_u64().is_some_and(|p| traced_pids.contains(&p))),
        "host_stopped_cleanly": stopped_ok,
    });
    for (name, ok) in checks.as_object().into_iter().flatten() {
        assert_eq!(ok, &json!(true), "{name}: {facts}");
    }
    Ok(())
}

/// Synthetic facts of one gate run (DC-T10S1-CHILDREN rules 2-5): the window opened at 1 s (monotonic, since the
/// watcher's zero) and 2026-12-10T06:12:00.000000Z, one cancel workspace record of a repository (head `VERDICT_HEAD`),
/// its five gits traced in the window (each with its exit) and each seen by a poll, the host reaped at 3 s.
const VERDICT_HEAD: &str = "6efd6f5986fba1ee4cf9cbacafcd844ef2e53641";

struct VerdictFacts {
    window: Value,
    host_ended_ns: u64,
    poll: Option<Value>,
    prestop: Value,
    trace2: (Vec<Value>, Vec<String>),
    records: Vec<Value>,
}

/// One change of the synthetic facts (a case of the invalid-observation test).
type Change = Box<dyn Fn(&mut VerdictFacts)>;

impl VerdictFacts {
    fn new() -> Self {
        let tails: [&[&str]; 5] = [
            &["rev-parse", "--verify", "HEAD"],
            &["rev-parse", "--verify", "HEAD^{tree}"],
            &[
                "diff",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                VERDICT_HEAD,
            ],
            &["ls-files", "-z", "--others", "--exclude-standard"],
            &["status", "--porcelain", "-z"],
        ];
        let mut facts = Self {
            window: json!({"realtime_us": 1_796_883_120_000_000_u64, "mono_ns": 1_000_000_000_u64}),
            host_ended_ns: 3_000_000_000,
            poll: Some(
                json!({"polls": 2000, "first_ns": 900_000_000_u64, "last_ns": 3_000_100_000_u64,
                "largest_gap_ns": 2_000_000_u64, "host_at_first": true, "host_at_last": false, "errors": [],
                "procs": []}),
            ),
            prestop: json!({"host_present": true, "alive": [], "errors": []}),
            trace2: (Vec::new(), Vec::new()),
            records: vec![
                json!({"head": VERDICT_HEAD, "head_tree": "a".repeat(40), "diff_sha256": "d"}),
            ],
        };
        facts.trace2.0.push(
            json!({"event": "version", "sid": "20261210T061159.000000Z-Hdeadbeef-P00000700",
            "time": "2026-12-10T06:11:59.000000Z"}),
        );
        for (n, tail) in tails.iter().enumerate() {
            facts.git(0x710 + u32::try_from(n).unwrap_or_default(), n, tail);
        }
        facts
    }

    /// One traced git of `pid` (start and exit `n` microseconds into the window's second) seen by one poll.
    fn git(&mut self, pid: u32, n: usize, tail: &[&str]) {
        let sid = format!("20261210T061200.{n:06}Z-Hdeadbeef-P{pid:08x}");
        let argv: Vec<&str> = GIT_PREFIX
            .iter()
            .copied()
            .chain(tail.iter().copied())
            .collect();
        self.trace2.0.push(json!({"event": "start", "sid": sid,
            "time": format!("2026-12-10T06:12:00.{:06}Z", 100 + n), "argv": argv}));
        self.trace2.0.push(json!({"event": "exit", "sid": sid,
            "time": format!("2026-12-10T06:12:00.{:06}Z", 900 + n), "code": 0}));
        self.seen(pid, json!({"argvs": [argv]}));
    }

    /// A process of `pid` seen by the polls in the window, with `state` (argvs, own, empty, unreadable).
    fn seen(&mut self, pid: u32, state: Value) {
        let mut entry = json!({"pid": pid, "start_time": "5000", "first_ns": 1_100_000_000_u64,
            "last_ns": 1_110_000_000_u64, "argvs": [], "own": false, "empty": false, "unreadable": false});
        for (k, v) in state.as_object().into_iter().flatten() {
            entry[k] = v.clone();
        }
        if let Some(procs) = self.poll.as_mut().and_then(|p| p["procs"].as_array_mut()) {
            procs.push(entry);
        }
    }

    fn verdict(&self) -> Value {
        children_verdict(
            &self.window,
            self.host_ended_ns,
            self.poll.as_ref(),
            &self.prestop,
            &self.trace2,
            &self.records,
        )
    }

    fn reason(&self) -> (String, String) {
        let v = self.verdict();
        (
            v["status"].as_str().unwrap_or("?").to_owned(),
            v["reason"].as_str().unwrap_or("").to_owned(),
        )
    }
}

fn pass() -> (String, String) {
    ("PASS".to_owned(), String::new())
}

fn fail(reason: &str) -> (String, String) {
    ("FAIL".to_owned(), reason.to_owned())
}

#[test]
fn t10s1_children_verdict_passes_the_five_reads_of_one_record_each_matched_by_pid() {
    let facts = VerdictFacts::new();
    let v = facts.verdict();
    assert_eq!(v["status"], "PASS", "{v}");
    assert_eq!(v["gits"].as_array().map(Vec::len), Some(5), "{v}");
    assert_eq!(v["seen"].as_array().map(Vec::len), Some(5), "{v}");
    assert_eq!(v["largest_gap_ns"], 2_000_000, "{v}");
    assert!(
        v["limit"].as_str().is_some_and(|l| l.contains("poll gap")),
        "{v}"
    );
    // A process seen only between fork and exec (the host's argv), only as an ended child, or unreadable: matched by
    // its pid all the same.
    for state in [
        json!({"argvs": [], "own": true}),
        json!({"argvs": [], "empty": true}),
        json!({"argvs": [], "unreadable": true}),
    ] {
        let mut facts = VerdictFacts::new();
        if let Some(p) = facts.poll.as_mut().and_then(|p| p["procs"].as_array_mut()) {
            p[0] = json!({"pid": 0x710, "start_time": "5000", "first_ns": 1_100_000_000_u64, "last_ns": 1_100_000_000_u64,
                          "argvs": [], "own": false, "empty": false, "unreadable": false});
            for (k, val) in state.as_object().into_iter().flatten() {
                p[0][k] = val.clone();
            }
        }
        assert_eq!(facts.reason(), pass(), "{state}");
    }
}

#[test]
fn t10s1_children_verdict_takes_the_reads_a_record_ran_a_failed_git_ends_them() {
    // Not a work tree: HEAD unreadable (head null), the diff against git's empty tree fails and ends the record.
    let mut facts = VerdictFacts::new();
    facts.trace2.0.retain(|e| e["event"] == "version");
    if let Some(p) = facts.poll.as_mut() {
        p["procs"] = json!([]);
    }
    facts.records = vec![json!({"head": null, "head_tree": null,
        "error": format!("git diff --binary --no-ext-diff --no-textconv {EMPTY_TREE}: exit status: 129")})];
    facts.git(0x720, 0, &["rev-parse", "--verify", "HEAD"]);
    facts.git(0x721, 1, &["rev-parse", "--verify", "HEAD^{tree}"]);
    facts.git(
        0x722,
        2,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            EMPTY_TREE,
        ],
    );
    assert_eq!(facts.reason(), pass());
    // Five traced for that record: two more than it ran.
    let mut more = VerdictFacts::new();
    more.records = facts.records.clone();
    assert_eq!(more.reason(), fail("CONTROL_CHILD"));
    // An error naming no git of the record, a head that is no object id, or a record that is no object.
    for record in [
        json!({"head": null, "error": "git fetch: exit status: 1"}),
        json!({"head": null, "error": "spawn failed"}),
        json!({"head": "HEAD", "diff_sha256": "d"}),
        json!("record"),
    ] {
        let mut bad = VerdictFacts::new();
        bad.records = vec![record.clone()];
        assert_eq!(bad.reason(), fail("CONTROL_CHILD"), "{record}");
    }
    // Two records: ten reads expected, five traced.
    let mut two = VerdictFacts::new();
    two.records.push(two.records[0].clone());
    assert_eq!(two.reason(), fail("CONTROL_CHILD"));
    // T10S1-R-303 (RM-V2): an error naming a rev-parse is no way a record ends (control.rs `git` ignores a failed
    // rev-parse): two rev-parses traced for such a record are a record without its git reads, not a record of two.
    for tail in [
        ["rev-parse", "--verify", "HEAD"],
        ["rev-parse", "--verify", "HEAD^{tree}"],
    ] {
        let mut facts = VerdictFacts::new();
        facts.trace2.0.retain(|e| e["event"] == "version");
        if let Some(p) = facts.poll.as_mut() {
            p["procs"] = json!([]);
        }
        facts.records = vec![json!({"head": null, "head_tree": null,
            "error": format!("git {}: exit status: 128", tail.join(" "))})];
        facts.git(0x728, 0, &["rev-parse", "--verify", "HEAD"]);
        facts.git(0x729, 1, &["rev-parse", "--verify", "HEAD^{tree}"]);
        assert_eq!(facts.reason(), fail("CONTROL_CHILD"), "{tail:?}");
    }
}

#[test]
fn t10s1_children_verdict_any_other_git_or_process_in_the_window_fails() {
    // Another git, a read with another diff base, one read fewer, a git without its exit, a git that started a child.
    let mut other = VerdictFacts::new();
    other.git(0x730, 7, &["fetch"]);
    assert_eq!(other.reason(), fail("CONTROL_CHILD"));
    let mut base = VerdictFacts::new();
    base.records[0]["head"] = json!("7".repeat(40));
    assert_eq!(base.reason(), fail("CONTROL_CHILD"));
    let mut fewer = VerdictFacts::new();
    fewer
        .trace2
        .0
        .retain(|e| !e["sid"].as_str().is_some_and(|s| s.ends_with("P00000714")));
    assert_eq!(fewer.reason(), fail("CONTROL_CHILD"));
    let mut unended = VerdictFacts::new();
    unended.trace2.0.retain(|e| {
        !(e["event"] == "exit" && e["sid"].as_str().is_some_and(|s| s.ends_with("P00000712")))
    });
    assert_eq!(unended.reason(), fail("CONTROL_CHILD"));
    let mut spawned = VerdictFacts::new();
    spawned.trace2.0.push(
        json!({"event": "child_start", "sid": "20261210T061200.000002Z-Hdeadbeef-P00000712",
        "time": "2026-12-10T06:12:00.000500Z", "child_id": 0, "argv": ["sh", "-c", "x"]}),
    );
    assert_eq!(spawned.reason(), fail("CONTROL_CHILD"));
    // A process no trace2 start names, in any state the poll read it: an agent, the host's argv, an ended child.
    for state in [
        json!({"argvs": [["codex", "exec"]]}),
        json!({"own": true}),
        json!({"empty": true}),
        json!({"unreadable": true}),
    ] {
        let mut stranger = VerdictFacts::new();
        stranger.seen(999, state.clone());
        let v = stranger.verdict();
        assert_eq!(
            (v["status"].as_str(), v["reason"].as_str()),
            (Some("FAIL"), Some("CONTROL_CHILD")),
            "{state}"
        );
        assert_eq!(v["detail"]["pid"], 999, "{v}");
    }
    // Alive at the read right before the stop.
    let mut alive = VerdictFacts::new();
    alive.prestop["alive"] = json!([{"pid": 0x714, "start_time": "5000", "cmdline": ["git"]}]);
    assert_eq!(alive.reason(), fail("CONTROL_CHILD"));
}

#[test]
fn t10s1_children_verdict_earlier_starts_and_processes_are_apart_from_the_window() {
    // A git that started before the window's CLOCK_REALTIME reading is listed apart, never judged in the window; one
    // in the reading's own microsecond is in it.
    let mut early = VerdictFacts::new();
    early.trace2.0.push(
        json!({"event": "start", "sid": "20261210T061159.000000Z-Hdeadbeef-P00000600",
        "time": "2026-12-10T06:11:59.999999Z", "argv": ["git", "fetch"]}),
    );
    let v = early.verdict();
    assert_eq!(v["status"], "PASS", "{v}");
    assert_eq!(v["apart"].as_array().map(Vec::len), Some(1), "{v}");
    let mut edge = VerdictFacts::new();
    edge.trace2.0.push(
        json!({"event": "start", "sid": "20261210T061200.000000Z-Hdeadbeef-P00000601",
        "time": "2026-12-10T06:12:00.000000Z", "argv": ["git", "fetch"]}),
    );
    edge.trace2.0.push(
        json!({"event": "exit", "sid": "20261210T061200.000000Z-Hdeadbeef-P00000601",
        "time": "2026-12-10T06:12:00.000001Z", "code": 0}),
    );
    assert_eq!(edge.reason(), fail("CONTROL_CHILD"));
    // A process the polls saw only before the window opened.
    let mut before = VerdictFacts::new();
    before.seen(
        998,
        json!({"argvs": [["hoh", "__wal-probe"]], "first_ns": 10_u64, "last_ns": 999_999_999_u64}),
    );
    assert_eq!(before.reason(), pass());
    before.seen(997, json!({"argvs": [["hoh", "__wal-probe"]], "first_ns": 10_u64, "last_ns": 1_000_000_000_u64}));
    assert_eq!(before.reason(), fail("CONTROL_CHILD"));
}

#[test]
fn t10s1_children_verdict_an_invalid_observation_fails_as_such() {
    let invalid = fail("OBSERVATION_INVALID");
    let cases: Vec<(&str, Change)> = vec![
        (
            "the watcher did not end within its bound",
            Box::new(|f| f.poll = None),
        ),
        (
            "the poll reported an error",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["errors"] = json!(["children: EIO"]);
                }
            }),
        ),
        (
            "the host was not in the source at the first poll",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["host_at_first"] = json!(false);
                }
            }),
        ),
        (
            "the host was not in the source right before the stop",
            Box::new(|f| f.prestop["host_present"] = json!(false)),
        ),
        (
            "the read before the stop failed",
            Box::new(|f| f.prestop["errors"] = json!(["task: EIO"])),
        ),
        (
            "a gap past CHILD_GAP_MAX_NS",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["largest_gap_ns"] = json!(CHILD_GAP_MAX_NS + 1);
                }
            }),
        ),
        (
            "the first poll after the window opened",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["first_ns"] = json!(1_000_000_001_u64);
                }
            }),
        ),
        (
            "the last poll before the host ended",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["last_ns"] = json!(2_999_999_999_u64);
                }
            }),
        ),
        (
            "one poll only",
            Box::new(|f| {
                if let Some(p) = f.poll.as_mut() {
                    p["polls"] = json!(1);
                }
            }),
        ),
        (
            "no trace2 stream",
            Box::new(|f| {
                f.trace2 = (
                    Vec::new(),
                    vec!["git-trace2.jsonl: No such file".to_owned()],
                )
            }),
        ),
        (
            "a trace2 line that does not parse",
            Box::new(|f| f.trace2.1.push("line 9: EOF".to_owned())),
        ),
        (
            "a trace2 start without a pid in its sid",
            Box::new(|f| {
                f.trace2.0.push(json!({"event": "start", "sid": "x", "time": "2026-12-10T06:12:00.000700Z", "argv": ["git"]}));
            }),
        ),
        ("no window", Box::new(|f| f.window = json!({}))),
        // git-config(1) trace2.destinationDebug: a target git cannot open silently disables tracing.
        (
            "git wrote no trace2 event while a record names its reads",
            Box::new(|f| f.trace2.0.clear()),
        ),
    ];
    for (why, change) in cases {
        let mut facts = VerdictFacts::new();
        change(&mut facts);
        assert_eq!(facts.reason(), invalid, "{why}");
    }
    // The gap bound itself passes.
    let mut at_bound = VerdictFacts::new();
    if let Some(p) = at_bound.poll.as_mut() {
        p["largest_gap_ns"] = json!(CHILD_GAP_MAX_NS);
    }
    assert_eq!(at_bound.reason(), pass());
}

#[test]
fn t10s1_trace2_time_reads_utc_microseconds() {
    assert_eq!(trace2_us("1970-01-01T00:00:00.000001Z"), Some(1));
    assert_eq!(
        trace2_us("2026-12-10T06:12:00.000000Z"),
        Some(1_796_883_120_000_000)
    );
    assert_eq!(
        trace2_us("2024-02-29T23:59:59.999999Z"),
        Some(1_709_251_199_999_999)
    );
    for bad in [
        "2026-12-10T06:12:00Z",
        "2026-12-10T06:12:00.000000",
        "2026-12-10 06:12:00.000000Z",
        "x",
    ] {
        assert_eq!(trace2_us(bad), None, "{bad}");
    }
}

/// T10S1-CI-TORN. The reads are pid 495718's pair (a complete `rev-parse`, then a last read torn inside
/// `core.fsmonitor`) and the two neighbours of that rule: another program, and no read at all.
#[test]
fn t10s1_ci_torn_a_torn_cmdline_is_the_prefix_of_the_complete_argv_never_another_process() {
    let full = json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "rev-parse",
        "--verify",
        "HEAD"
    ]);
    let torn = json!(["git", "--no-optional-locks", "-c", "core."]);
    let other = json!(["codex", "exec"]);
    let fallback = json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "-z"
    ]);
    let own = b"/opt/runner/work/hoh/hoh/target/debug/hoh\0__host";
    // [full, torn] -> the complete argv. The last read is the torn one, so today's selection is not this argv.
    assert_eq!(
        selected_argv(&[full.clone(), torn.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "a torn last cmdline read is a byte-prefix of the complete argv, judged as that argv"
    );
    // [torn, full] -> the complete argv.
    assert_eq!(
        selected_argv(&[torn, full.clone()], Some(full.clone()), own),
        Some(full.clone())
    );
    // [git argv, another program's argv] -> nothing (the trace2 fallback is not used).
    assert_eq!(
        selected_argv(&[full, other], Some(fallback.clone()), own),
        None
    );
    // [] -> the trace2 fallback.
    assert_eq!(
        selected_argv(&[], Some(fallback.clone()), own),
        Some(fallback)
    );
}

fn synthetic_host_own() -> &'static [u8] {
    b"/opt/runner/work/hoh/hoh/target/debug/hoh\0__host\0--root\0/var/r"
}

fn git_ls_files_argv() -> Value {
    json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard"
    ])
}

fn argv_from_nul_bytes(bytes: &[u8]) -> Value {
    json!(split_argv(bytes))
}

/// DC-T10S1-EXECTEAR: CI vector (pid 169164) in both read orders.
#[test]
fn t10s1_exectear_ci_vector_selects_complete_argv_in_either_order() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let tear = json!([
        "/opt/runner/work/hoh/hoh/target/fsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard"
    ]);
    assert_eq!(
        selected_argv(&[tear.clone(), full.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "[tear, full] must select the complete argv"
    );
    assert_eq!(
        selected_argv(&[full.clone(), tear], Some(full.clone()), own),
        Some(full.clone()),
        "[full, tear] must select the complete argv"
    );
}

/// DC-T10S1-EXECTEAR: boundary k values (k = 1, k = len(R) - 1, k = len(R)) and k = 0 mutant killer.
#[test]
fn t10s1_exectear_boundary_k_values_one_len_minus_one_and_full_prefix_of_own() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let full_bytes = nul_joined(&full).expect("full bytes");

    // k = 1: first byte from O, rest from A.
    let mut k1_bytes = Vec::with_capacity(full_bytes.len());
    k1_bytes.push(own[0]);
    k1_bytes.extend_from_slice(&full_bytes[1..]);
    let k1 = argv_from_nul_bytes(&k1_bytes);
    assert_eq!(
        selected_argv(&[k1, full.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "k = 1 exec tear must be consistent with A"
    );

    // k = len(R) - 1: R[..len(R)-1] == O[..len(R)-1], last byte from A.
    let r_len = 20;
    let mut km1_bytes = own[..r_len - 1].to_vec();
    km1_bytes.push(full_bytes[r_len - 1]);
    let km1 = argv_from_nul_bytes(&km1_bytes);
    assert_eq!(
        selected_argv(&[km1, full.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "k = len(R) - 1 exec tear must be consistent with A"
    );

    // k = len(R): pure prefix of O (pre-exec read).
    let pure_o = argv_from_nul_bytes(&own[..24]);
    assert_eq!(
        selected_argv(&[pure_o, full.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "k = len(R) (pure prefix of O) must be consistent with A"
    );

    // Mutant killer (k range off by one, 0 allowed): a complete non-tear read is not an exec tear of itself
    // (k >= 1 required by D1), and with no trace2 fallback it must be selected.
    assert!(
        !is_exec_tear(&full_bytes, &full_bytes, own),
        "k = 0 must not be allowed in is_exec_tear"
    );
    assert_eq!(
        selected_argv(std::slice::from_ref(&full), None, own),
        Some(full),
        "complete read with no trace2 fallback must not be treated as an exec tear"
    );
}

/// DC-T10S1-EXECTEAR: a tear whose head is NOT a prefix of O, a tear of O with another program's argv,
/// and a read longer than A must all be rejected (None).
#[test]
fn t10s1_exectear_rejects_non_host_head_and_other_program_tear() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();

    // Head is NOT a prefix of O (kills "O check removed" mutant).
    let bad_head = json!([
        "/other/runner/work/hoh/hoh/targefsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard"
    ]);
    assert_eq!(
        selected_argv(&[bad_head, full.clone()], Some(full.clone()), own),
        None,
        "tear whose head is not a prefix of O must be rejected"
    );

    // Tear of O with another program's argv.
    let other_tear = json!([
        "/opt/runner/work/hoh/hoh/target/codex",
        "exec",
        "--model",
        "gpt-5"
    ]);
    assert_eq!(
        selected_argv(&[other_tear, full.clone()], Some(full.clone()), own),
        None,
        "tear of O with another program's argv must be rejected"
    );

    // Read longer than A (even if pure prefix of O).
    let short_full = json!(["git", "status"]);
    let longer_o = argv_from_nul_bytes(&own[..30]);
    assert_eq!(
        selected_argv(&[longer_o, short_full.clone()], Some(short_full), own),
        None,
        "read longer than A must be rejected"
    );
}

/// DC-T10S1-EXECTEAR: all reads tears + trace2 argv -> trace2's argv; all reads tears and no trace2 -> None.
#[test]
fn t10s1_exectear_all_tears_uses_trace2_or_none_without_trace2() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let tear = json!([
        "/opt/runner/work/hoh/hoh/target/fsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard"
    ]);

    assert_eq!(
        selected_argv(std::slice::from_ref(&tear), Some(full.clone()), own),
        Some(full),
        "all reads tears + trace2 argv must select trace2's argv"
    );
    // Without trace2, a pure prefix of O yields None; a single non-prefix tear is indistinguishable
    // from a real argv sharing O's prefix under D2'(b), so selected_argv returns Some(tear) and
    // workspace_git_read rejects it as non-git.
    let pure_o = argv_from_nul_bytes(&own[..24]);
    assert_eq!(
        selected_argv(&[pure_o], None, own),
        None,
        "pure prefix of O without trace2 must return None"
    );
    assert_eq!(
        selected_argv(std::slice::from_ref(&tear), None, own),
        Some(tear.clone()),
        "single non-prefix read without trace2 is the unique candidate under D2'(b)"
    );
    assert_eq!(
        workspace_git_read(&tear),
        None,
        "exec-torn argv is rejected as non-git by workspace_git_read"
    );
}

/// DC-T10S1-EXECTEAR: kills "trace2 consistency check removed" mutant.
#[test]
fn t10s1_exectear_rejects_read_inconsistent_with_trace2() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let other_traced = json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "-z"
    ]);
    assert_eq!(
        selected_argv(&[full], Some(other_traced), own),
        None,
        "read inconsistent with trace2 start argv must return None"
    );
}

/// DC-T10S1-EXECTEAR amendment 2 (consequence 2, reversing amendment 1 consequence 1):
/// T present, reads = [strict byte-prefix P of T] -> Some(T).
#[test]
fn t10s1_exectear_amend1_t_present_strict_prefix_returns_prefix() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let prefix = json!(["git", "--no-optional-locks"]);
    assert_eq!(
        selected_argv(std::slice::from_ref(&prefix), Some(full.clone()), own),
        Some(full),
        "strict byte-prefix of T with T present must select T under D2''"
    );

    let abs_full = json!(["/usr/bin/git", "status", "--porcelain", "-z"]);
    let abs_prefix = json!(["/usr/bin/git", "status"]);
    assert_eq!(
        selected_argv(
            std::slice::from_ref(&abs_prefix),
            Some(abs_full.clone()),
            own
        ),
        Some(abs_full),
        "strict byte-prefix of T sharing O[0] with T present must select T under D2''"
    );
}

/// DC-T10S1-EXECTEAR amendment 1 (test 2): T present, reads = [R] with T a byte-prefix of R -> None.
/// Kills RM10 ("reversed prefix check").
#[test]
fn t10s1_exectear_amend1_t_present_read_longer_than_t_returns_none() {
    let own = synthetic_host_own();
    let short_t = json!(["git", "--no-optional-locks"]);
    let longer_r = git_ls_files_argv();
    assert_eq!(
        selected_argv(&[longer_r], Some(short_t), own),
        None,
        "read longer than T (even with T a prefix of R) must return None"
    );
}

/// DC-T10S1-EXECTEAR amendment 1 (test 3): same first byte as host own O.
/// Kills the old first-byte filter (is_exec_tear(bytes, bytes, own)).
#[test]
fn t10s1_exectear_amend1_same_first_byte_as_host_own() {
    let cases: [(&[u8], Value, Value); 2] = [
        (
            b"/opt/host/bin/hoh\0__host\0--root\0/var/r",
            json!(["/usr/bin/git", "status", "--porcelain", "-z"]),
            json!(["/usr/bin/git", "status"]),
        ),
        (
            b"git-host/bin/hoh\0__host\0--root\0/var/r",
            json!(["git", "status", "--porcelain", "-z"]),
            json!(["git", "status"]),
        ),
    ];

    for (own, full, prefix) in cases {
        let full_bytes = nul_joined(&full).expect("full bytes");
        let k = 8.min(full_bytes.len()).min(own.len());
        let mut tear_bytes = own[..k].to_vec();
        tear_bytes.extend_from_slice(&full_bytes[k..]);
        let tear = argv_from_nul_bytes(&tear_bytes);

        // Without T: [A] -> Some(A)
        assert_eq!(
            selected_argv(std::slice::from_ref(&full), None, own),
            Some(full.clone()),
            "without T, [A] sharing O[0] must return Some(A)"
        );
        // Without T: [tear, A] and [A, tear] -> Some(A)
        assert_eq!(
            selected_argv(&[tear.clone(), full.clone()], None, own),
            Some(full.clone()),
            "without T, [tear, A] sharing O[0] must return Some(A)"
        );
        assert_eq!(
            selected_argv(&[full.clone(), tear.clone()], None, own),
            Some(full.clone()),
            "without T, [A, tear] sharing O[0] must return Some(A)"
        );
        // Without T: [P] (strict prefix of A, not a prefix of O) -> Some(P)
        assert_eq!(
            selected_argv(std::slice::from_ref(&prefix), None, own),
            Some(prefix.clone()),
            "without T, [P] sharing O[0] but not a prefix of O must return Some(P)"
        );
        // With T = A: [P] -> Some(A) under D2'' (amendment 2), [tear] -> Some(A)
        assert_eq!(
            selected_argv(std::slice::from_ref(&prefix), Some(full.clone()), own),
            Some(full.clone()),
            "with T = A, [P] sharing O[0] must return Some(A) under D2''"
        );
        assert_eq!(
            selected_argv(&[tear], Some(full.clone()), own),
            Some(full),
            "with T = A, [tear] sharing O[0] must return Some(A)"
        );
    }
}

/// DC-T10S1-EXECTEAR amendment 1 (test 4): empty reads are ignored everywhere.
#[test]
fn t10s1_exectear_amend1_empty_reads_ignored() {
    let own = synthetic_host_own();
    let full = git_ls_files_argv();
    let tear = json!([
        "/opt/runner/work/hoh/hoh/target/fsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard"
    ]);
    let empty = json!([]);

    // [tear, ""] with T -> as [tear] -> Some(T)
    assert_eq!(
        selected_argv(&[tear, empty.clone()], Some(full.clone()), own),
        Some(full.clone()),
        "[tear, empty] with T must ignore empty and return Some(T)"
    );
    // [A, ""] without T -> Some(A)
    assert_eq!(
        selected_argv(&[full.clone(), empty.clone()], None, own),
        Some(full.clone()),
        "[A, empty] without T must ignore empty and return Some(A)"
    );
    // [""] with T -> Some(T)
    assert_eq!(
        selected_argv(std::slice::from_ref(&empty), Some(full.clone()), own),
        Some(full),
        "[empty] with T must ignore empty and return Some(T)"
    );
    // [""] without T -> None
    assert_eq!(
        selected_argv(&[empty], None, own),
        None,
        "[empty] without T must return None"
    );
}

/// DC-T10S1-EXECTEAR amendment 1 (test 5): (b) T absent — pure prefix of O excluded, and uniqueness check.
///
/// Proof that two byte-distinct non-empty reads A != B cannot both be consistent with each other under D1:
/// consistent_with(B, A, O) => len(B) <= len(A), and consistent_with(A, B, O) => len(A) <= len(B), so
/// len(A) == len(B). Since A != B, neither is a byte-prefix of the other, so both is_exec_tear(B, A, O)
/// (at some k1) and is_exec_tear(A, B, O) (at some k2) must hold. WLOG k1 <= k2: then
/// A[..k1] == O[..k1] == B[..k1] and A[k1..] == B[k1..], contradicting A != B.
/// Ambiguity can still arise when two distinct JSON argv Values have identical NUL-joined bytes
/// (e.g. ["git", "status"] vs ["git\0status"]); the uniqueness check rejects this as None.
#[test]
fn t10s1_exectear_amend1_t_absent_ambiguity_and_pure_o_prefix() {
    let own = synthetic_host_own();

    // Pure prefix of O alone without T -> None (kills mutant: not excluding pure prefixes of O).
    let pure_o = argv_from_nul_bytes(&own[..24]);
    assert_eq!(
        selected_argv(&[pure_o], None, own),
        None,
        "pure prefix of O without T must return None"
    );

    // Two distinct Value candidates with identical NUL-joined bytes, both consistent with all reads -> None
    // (kills mutant: (b) without the uniqueness check / first match wins).
    let split = json!(["git", "status"]);
    let embedded_nul = json!(["git\0status"]);
    assert_eq!(
        selected_argv(&[split, embedded_nul], None, own),
        None,
        "two distinct candidates both consistent with all reads must return None"
    );
}

/// DC-T10S1-EXECTEAR amendment 2 (consequence 1): FLAKE-63 vector (pid 874962, single 32-byte torn read
/// with trace2 start argv T for status) -> Some(T), and workspace_git_read(T) == Some("status").
#[test]
fn t10s1_exectear_amend2_flake63_vector_selects_traced_status_argv() {
    let own = synthetic_host_own();
    let torn = json!(["git", "--no-optional-locks", "-c", "core."]);
    let status = json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "-z"
    ]);
    let selected = selected_argv(std::slice::from_ref(&torn), Some(status.clone()), own);
    assert_eq!(
        selected,
        Some(status.clone()),
        "FLAKE-63: single 32-byte torn read with trace2 status argv T must select T"
    );
    assert_eq!(
        workspace_git_read(&selected.unwrap()),
        Some("status"),
        "selected status argv must classify as workspace_git_read status"
    );
}

/// DC-T10S1-EXECTEAR amendment 2 (consequence 4b): trace2 start argv T for a different pid must not be
/// used for another pid.
#[test]
fn t10s1_exectear_amend2_other_pid_trace2_not_used() {
    let own = synthetic_host_own();
    let torn = json!(["git", "--no-optional-locks", "-c", "core."]);
    let status = json!([
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "-z"
    ]);
    // trace2 event belongs to pid 874961 (0x000d59d1), not pid 874962 (0x000d59d2).
    let events = vec![json!({
        "event": "start",
        "sid": "20261214T001408.321185Z-Ha5ae8de9-P000d59d1",
        "argv": status
    })];
    let other_pid_t = traced_argv_for_pid(&events, &json!(874962));
    assert_eq!(
        other_pid_t, None,
        "trace2 start for pid 874961 must not match pid 874962"
    );
    let selected = selected_argv(std::slice::from_ref(&torn), other_pid_t, own);
    assert_eq!(
        selected,
        Some(torn.clone()),
        "without T for its own pid, single torn read stays truncated under D2'(b)"
    );
    assert_eq!(
        workspace_git_read(&selected.unwrap()),
        None,
        "truncated read without own-pid T must be rejected by workspace_git_read"
    );
}
