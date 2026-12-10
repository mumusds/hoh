//! M4-T10 S1 Q1 gate (debug probe; component, no TEST id, never a release measurement or acceptance): a control Run
//! started, paused and cancelled through the product HTTP API while the product host (`hoh __host`, environment
//! cleared, PATH=/usr/bin:/bin and a private HOME as the release manager gives it: no agent CLI) does the first
//! backfill of a small project that holds an approved specification and the release fixture's team file. Pause and
//! Cancel must answer 202 and persist (Cancel at the revision read after the pause settled, one STALE_REVISION retry
//! allowed and recorded: lead ruling G2, 2026-12-10), and the Run must dispatch nothing: no Attempt, session, lease or
//! task row, and every child of the host from StartRun to the host's stop is one of the cancel workspace record's git
//! reads (argv matched exactly, crates/hoh-app/src/host/control.rs `workspace_within`) and ended before the stop
//! (ruling G1): any other child, an agent's included, fails it. The facts go to `$HOH_T10S1_PROBE_OUT/probe.json` when
//! it is set (the gate's evidence), and to stdout.
use super::*;
use hoh_core::persistence::{Options, Store};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Committed events before the rebuild: a first backfill of several seconds in a debug build.
const FILLER: usize = 60_000;
/// The release fixture's team file (scripts/product/m4measure/fixture/m4_fixture.rs CONFIG_TOML): every working role
/// staffed with codex, which the cleared PATH does not hold.
const CONFIG_TOML: &str = "config_version = \"1.0\"\n[team.developer]\nagent = \"codex\"\n[team.qa]\nagent = \"codex\"\n\
    [team.reviewer]\nagent = \"codex\"\nindependent_session = true\n";
/// The goal of the S1 release probe's control Run (scripts/product/m4measure/scale_probe.py).
const CONTROL_GOAL: &str = "m4 control probe";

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

/// The `start` events of a git trace2 event stream: pid (the last `-P<hex>` of the event's sid) -> argv.
fn git_starts(trace: &Path) -> R<BTreeMap<u32, Value>> {
    let mut starts = BTreeMap::new();
    let text = match std::fs::read_to_string(trace) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(starts),
        Err(e) => return Err(e.into()),
    };
    for line in text.lines() {
        let event: Value = serde_json::from_str(line)?;
        if event["event"] != "start" {
            continue;
        }
        let sid = event["sid"].as_str().ok_or("trace2 sid")?;
        let pid = sid.rsplit_once("-P").ok_or("trace2 sid without a pid")?.1;
        starts.insert(u32::from_str_radix(pid, 16)?, event["argv"].clone());
    }
    Ok(starts)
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
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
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

/// After an accepted PauseRun: getRun every 20 ms, at most `limit`, until the run is PAUSED or its revision moved past
/// the first read's (ruling G2: the pause settled); every read listed, the last one deciding.
fn settle_pause(port: u16, token: &str, run: &str, limit: Duration) -> R<Vec<Value>> {
    let end = Instant::now() + limit;
    let mut reads: Vec<Value> = Vec::new();
    loop {
        let got = get_run(port, token, run)?;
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
    let (status, got) = call(port, token, "GET", &format!("/v1/runs/{run}"), None)?;
    Ok(
        json!({"status": status, "state": got["state"], "revision": got["revision"],
        "index_status": got["projection"]["ui"]["index_status"], "watermark": got["watermark"]}),
    )
}

/// Every child of `pid` (any of its threads) seen while `on` holds, polled every millisecond: pid, start time, the
/// milliseconds since `zero` it was first and last seen as a child, and its argv, read again at every poll while it is a
/// child (one read between fork and exec still shows the host's argv and is skipped; an ended, unreaped child shows
/// none: the last argv read is the one judged).
fn watch_children(
    pid: u32,
    zero: Instant,
    on: Arc<AtomicBool>,
) -> std::thread::JoinHandle<BTreeMap<String, Value>> {
    std::thread::spawn(move || {
        let mut seen: BTreeMap<String, Value> = BTreeMap::new();
        let own = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        while on.load(Ordering::SeqCst) {
            if let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) {
                for task in tasks.flatten() {
                    let Ok(text) = std::fs::read_to_string(task.path().join("children")) else {
                        continue;
                    };
                    for child in text.split_whitespace() {
                        let Some(start) = child.parse::<u32>().ok().and_then(|c| start_of(c).ok())
                        else {
                            continue;
                        };
                        let ms = zero.elapsed().as_secs_f64() * 1000.0;
                        let argv = std::fs::read(format!("/proc/{child}/cmdline"))
                            .ok()
                            .filter(|b| *b != own)
                            .map(|b| {
                                b.split(|c| *c == 0)
                                    .filter(|a| !a.is_empty())
                                    .map(|a| String::from_utf8_lossy(a).into_owned())
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let entry = seen.entry(format!("{child}/{start}")).or_insert_with(
                            || json!({"pid": child, "start": start, "first_ms": ms, "argvs": []}),
                        );
                        entry["last_ms"] = json!(ms);
                        if !argv.is_empty() {
                            let argv = json!(argv);
                            if let Some(list) = entry["argvs"].as_array_mut()
                                && list.last() != Some(&argv)
                            {
                                list.push(argv.clone());
                            }
                            entry["argv"] = argv;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        seen
    })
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

/// Whether the process `pid` that started at `start` still exists.
fn alive(pid: &Value, start: &Value) -> bool {
    pid.as_str()
        .and_then(|p| p.parse::<u32>().ok())
        .and_then(|p| start_of(p).ok())
        .is_some_and(|now| start.as_str() == Some(now.as_str()))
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
            let (status, answer) = call(port, &token, "POST", "/v1/commands", Some(&body))?;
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
    let zero = Instant::now();
    let on = Arc::new(AtomicBool::new(true));
    let watcher = watch_children(host_pid, zero, on.clone());
    let at = |t: Instant| t.duration_since(zero).as_secs_f64() * 1000.0;
    let probe_run = (|| -> R<Value> {
        let (port, token) = announced(&project, &mut child)?;
        let announced_ms = at(Instant::now());
        let owner_rebuilding = get_run(port, &token, &owner_id)?;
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
            "start_sent_ms": start_sent_ms, "start": started, "after_start": after_start, "pause": pause,
            "pause_settling": settling, "cancel": cancel, "after_cancel": after_cancel,
            "cancel_answered_ms": cancel_answered_ms, "paging_while_rebuilding": paging,
            "ready_line": ready_line, "ready_ms": ready_ms, "cancelled": last, "settled": settled}),
        )
    })();
    let host_start = start_of(host_pid).unwrap_or_default();
    // One more poll of the watcher, then every child it saw is read back: ended (and reaped) before the stop.
    std::thread::sleep(Duration::from_millis(20));
    on.store(false, Ordering::SeqCst);
    let children = watcher.join().map_err(|_| "the child watcher panicked")?;
    let stop_ms = at(Instant::now());
    let children: Vec<Value> = children
        .into_values()
        .map(|mut c| {
            c["ended_before_stop"] = json!(!alive(&c["pid"], &c["start"]));
            c
        })
        .collect();
    let stopped = stop(&mut child);
    // Each child's argv: the one the watcher read, else (seen only after it ended) git's own trace2 start of that pid.
    let starts = git_starts(&git_trace)?;
    let children: Vec<Value> = children
        .into_iter()
        .map(|mut c| {
            let traced = c["pid"]
                .as_str()
                .and_then(|p| p.parse::<u32>().ok())
                .and_then(|p| starts.get(&p))
                .cloned();
            c["trace2_argv"] = json!(traced);
            let argv = if c["argv"].is_array() {
                c["argv"].clone()
            } else {
                c["trace2_argv"].clone()
            };
            c["git_read"] = json!(workspace_git_read(&argv));
            c
        })
        .collect();
    let traced: Vec<Value> = starts
        .iter()
        .map(|(pid, argv)| json!({"pid": pid, "argv": argv, "git_read": workspace_git_read(argv)}))
        .collect();
    let probe_run = probe_run?;
    let stopped_ok = stopped?.success();
    let run = probe_run["run_id"].as_str().ok_or("run id")?.to_owned();
    let after = counts(&db)?;
    let control = control_facts(&db, &run)?;
    let start_sent_ms = probe_run["start_sent_ms"].as_f64().ok_or("start ms")?;
    // The window: StartRun sent -> the host's stop. A child first seen before it (the host's own WAL probe at start)
    // is listed, not judged.
    let in_window: Vec<&Value> = children
        .iter()
        .filter(|c| c["last_ms"].as_f64().is_some_and(|ms| ms >= start_sent_ms))
        .collect();
    let facts = json!({
        "approval": approval, "pending_backfill": pending, "host": {"pid": host_pid, "start": host_start,
        "stopped_cleanly": stopped_ok, "stop_ms": stop_ms}, "probe": probe_run, "before": before, "after": after,
        "control": control, "children": children, "children_in_window": in_window, "git_trace2_starts": traced,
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
        "pause_202": pause_tries == vec![accepted.clone()],
        // Ruling G2: exactly 202, or one 409 STALE_REVISION then 202 at the revision read again.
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
        "children_ended_before_stop": in_window.iter().all(|c| c["ended_before_stop"] == true),
        // Every git the host ran (trace2, the ones no poll saw included) is one of those reads.
        "every_traced_git_is_a_workspace_read": traced.iter().all(|t| t["git_read"].is_string()),
        "host_stopped_cleanly": stopped_ok,
    });
    for (name, ok) in checks.as_object().into_iter().flatten() {
        assert_eq!(ok, &json!(true), "{name}: {facts}");
    }
    Ok(())
}
