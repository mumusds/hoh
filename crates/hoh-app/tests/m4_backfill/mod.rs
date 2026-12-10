//! ADR-042 slice R3 (decision 3 `backfill`): the host's `ui.backfill.*` lines in host.log and the backfill orchestrator's
//! resume checkpoint. Infrastructure tests without a TEST id, on small fixtures this test makes itself (never the
//! prepared million-event fixture): the store's own production commits and its debug rebuild, so the product host
//! finds a backfill to do. Component, never a release measurement or acceptance.

use super::*;
use hoh_app::host::{Host, HostConfig};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{Commit, Intent, NewEvent, Options, Store};
use std::collections::BTreeMap;

fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

/// A temporary directory on the project disk (the repository's parent), never TMPDIR (which may be a tmpfs or /tmp).
fn on_disk(name: &str) -> R<tempfile::TempDir> {
    let repo = std::fs::canonicalize(repository())?;
    Ok(tempfile::Builder::new()
        .prefix(&format!("m4t03-r3-{name}-"))
        .tempdir_in(repo.parent().ok_or("the repository has no parent")?)?)
}

/// The latest UI build of `db` as the product's BuildStatus reads it (test code: python's sqlite3, read only).
fn build_status(db: &Path) -> R<Value> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import json, sqlite3, sys\n\
             c = sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True)\n\
             r = c.execute('SELECT generation, indexed_through, target_watermark, index_ready, access_version \
             FROM ui_index_generations ORDER BY generation DESC LIMIT 1').fetchone()\n\
             m = c.execute('SELECT coalesce(max(seq), 0) FROM events').fetchone()[0]\n\
             print(json.dumps({'generation': r[0], 'indexed_through': r[1], 'target_watermark': r[2], \
             'index_ready': bool(r[3]) and r[4] == 4, 'max_seq': m}))",
        ])
        .arg(db)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// M4-T10 S1 (DC-T10S1-CHILDREN rule 3): the payloads of `run`'s cancel workspace records in `db`, in order (test code:
/// python's sqlite3, read only; the release probe reads them through the helper's stopped part).
fn workspace_records(db: &Path, run: &str) -> R<Value> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import json, sqlite3, sys\n\
             c = sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True)\n\
             print(json.dumps([json.loads(r[0]) for r in c.execute(\"SELECT payload_json FROM events \
             WHERE run_id = ? AND kind = 'cancel.workspace' ORDER BY seq\", (sys.argv[2],))]))",
        ])
        .arg(db)
        .arg(run)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// A project whose store holds `events` committed events and a new UI generation still to build: an in-process host
/// commits them in batches of 500 (the production commit path), stops; then the store alone starts the rebuild (the
/// debug production rebuild path, not finished) and closes. The product host started afterwards backfills it.
fn backfill_fixture(project: &Path, events: usize) -> R<Value> {
    Ok(fixture_build(project, events, false)?.0)
}

/// M4-T10 S1: `backfill_fixture` plus one Run, so the S1 probe pages a real Run on a real small host: the fixture host's
/// production command path starts it (no approved specification: BLOCKED on runtime:no_spec, ADR-031 decision 1) and
/// cancels it before the host stops and the rebuild starts. Returns the build status (with the Run's last state) and
/// the Run's id.
fn backfill_fixture_with_run(project: &Path, events: usize) -> R<(Value, String)> {
    let (status, run) = fixture_build(project, events, true)?;
    Ok((status, run.ok_or("the fixture Run was not started")?))
}

/// One HTTP exchange with an in-process host over its TCP port; the status and the JSON body.
async fn http_exchange(
    host: &Host,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let body = body.map(Value::to_string).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n\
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

/// The fixture Run: StartRun, then CancelRun at the revision the 202 named (once more at a getRun's revision after a
/// STALE_REVISION); then getRun until the Run leaves CANCEL_REQUESTED (10 s at most). Its id and last state.
async fn fixture_run(host: &Host) -> R<(String, Value)> {
    let start = json!({"schema_version": "1.0", "command_id": "t10s1-fixture-start",
        "idempotency_key": "t10s1-fixture-start", "kind": "StartRun", "run_id": null, "expected_revision": 0,
        "payload": {"goal": "m4 scale fixture run", "mode": "BUILD", "interactive": true}});
    let (status, started) = http_exchange(host, "POST", "/v1/commands", Some(&start)).await?;
    let run = started["run_id"]
        .as_str()
        .ok_or_else(|| format!("StartRun {status}: {started}"))?
        .to_owned();
    let mut revision = started["revision"]
        .as_i64()
        .ok_or_else(|| format!("StartRun {status}: {started}"))?;
    let path = format!("/v1/runs/{run}");
    for n in 0..2 {
        let id = format!("t10s1-fixture-cancel-{n}");
        let cancel = json!({"schema_version": "1.0", "command_id": id, "idempotency_key": id,
            "kind": "CancelRun", "run_id": run, "expected_revision": revision,
            "payload": {"reason": "m4 scale fixture run"}});
        let (status, answer) = http_exchange(host, "POST", "/v1/commands", Some(&cancel)).await?;
        if status == 202 {
            break;
        }
        if status != 409 || answer["code"] != "STALE_REVISION" || n == 1 {
            return Err(format!("CancelRun {status}: {answer}").into());
        }
        let (_, got) = http_exchange(host, "GET", &path, None).await?;
        revision = got["revision"].as_i64().ok_or("no revision")?;
    }
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, got) = http_exchange(host, "GET", &path, None).await?;
        if status == 200 && (got["state"] != "CANCEL_REQUESTED" || Instant::now() > end) {
            return Ok((run, got["state"].clone()));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn fixture_build(project: &Path, events: usize, with_run: bool) -> R<(Value, Option<String>)> {
    std::fs::create_dir_all(project)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let run = runtime.block_on(async {
        let mut config = HostConfig::new(project);
        config.port = 0;
        config.store.wal_probe = Some(probe());
        let host = Host::start(config).await?;
        let mut n = 0;
        while n < events {
            let batch: Vec<NewEvent> = (n..events.min(n + 500))
                .map(|i| NewEvent {
                    intent: Intent::Progress,
                    project_id: host.project_id.clone(),
                    event_id: format!("r3-fixture/ev-{i}"),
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
        let run = if with_run {
            Some(fixture_run(&host).await?)
        } else {
            None
        };
        if !host.shutdown().await {
            return Err::<Option<(String, Value)>, Box<dyn std::error::Error>>(
                "the fixture host did not stop".into(),
            );
        }
        let store = Store::open(
            &project.join(".hoh/state.db"),
            Options {
                wal_probe: Some(probe()),
                ..Options::new(hoh_core::spawn::Direct::shared())
            },
        )?;
        let building = store.debug_rebuild_ui_index(false).await?;
        if building.index_ready || building.indexed_through != 0 {
            return Err(format!("the rebuild did not start from 0: {building:?}").into());
        }
        let ended = store.writer_ended();
        drop(store);
        if !ended.await {
            return Err("the fixture store's writer did not end cleanly".into());
        }
        Ok(run)
    })?;
    let mut status = build_status(&project.join(".hoh/state.db"))?;
    Ok(match run {
        Some((id, state)) => {
            status["fixture_run_state"] = state;
            (status, Some(id))
        }
        None => (status, None),
    })
}

/// One `ui.backfill.*` record: the whole line, its byte offset in host.log, and its fields.
#[derive(Debug)]
struct Line {
    offset: usize,
    kind: String,
    fields: BTreeMap<String, String>,
}

/// The `ui.backfill.(begin|progress)` lines of `log`, each checked against the full grammar of ADR-042 decision 3.
fn backfill_lines(log: &[u8]) -> R<Vec<Line>> {
    const KEYS: [&str; 7] = [
        "host_pid",
        "host_start_time",
        "boot_id",
        "generation",
        "indexed_through",
        "target_watermark",
        "index_ready",
    ];
    let mut lines = Vec::new();
    let mut offset = 0;
    for raw in log.split_inclusive(|b| *b == b'\n') {
        let at = offset;
        offset += raw.len();
        let text = std::str::from_utf8(raw)?;
        if !text.contains("ui.backfill.") {
            continue;
        }
        let body = text
            .strip_suffix('\n')
            .ok_or_else(|| format!("a backfill line without its newline: {text:?}"))?;
        let mut words = body.split(' ');
        let kind = match words.next() {
            Some("ui.backfill.begin") => "begin",
            Some("ui.backfill.progress") => "progress",
            other => return Err(format!("not a whole backfill line: {other:?} in {text:?}").into()),
        };
        let mut fields = BTreeMap::new();
        for (word, key) in words.by_ref().zip(KEYS) {
            let value = word
                .strip_prefix(key)
                .and_then(|w| w.strip_prefix('='))
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("field {key} expected in {text:?}"))?;
            fields.insert(key.to_owned(), value.to_owned());
        }
        if fields.len() != KEYS.len() || words.next().is_some() {
            return Err(format!("not the backfill grammar: {text:?}").into());
        }
        for key in [
            "host_pid",
            "host_start_time",
            "generation",
            "indexed_through",
            "target_watermark",
        ] {
            fields[key].parse::<i64>()?;
        }
        if !matches!(fields["index_ready"].as_str(), "true" | "false") {
            return Err(format!("index_ready is not a boolean: {text:?}").into());
        }
        lines.push(Line {
            offset: at,
            kind: kind.to_owned(),
            fields,
        });
    }
    Ok(lines)
}

/// Wait up to `limit` for `what`, polling every 50 ms.
fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> R<bool>) -> R {
    let end = Instant::now() + limit;
    while !done()? {
        if Instant::now() >= end {
            return Err(format!("{what}: not within {limit:?}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The product host `hoh __host <project>` started directly, its stderr before it is ready kept in `stderr`.
fn spawn_host(project: &Path, home: &Path, stderr: &Path) -> R<std::process::Child> {
    std::fs::create_dir_all(home)?;
    Ok(Command::new(env!("CARGO_BIN_EXE_hoh"))
        .arg("__host")
        .arg(project)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(stderr)?)
        .spawn()?)
}

fn host_pid(project: &Path) -> Option<u64> {
    std::fs::read(project.join(".hoh/host.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["pid"].as_u64())
}

/// SIGTERM to `child`, then wait for it at most 30 s (SIGKILL past that).
fn stop(child: &mut std::process::Child) -> R<std::process::ExitStatus> {
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("pid")?,
        rustix::process::Signal::TERM,
    )?;
    let status = wait_bounded(child, Duration::from_secs(30));
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    status
}

/// ADR-042 decision 3 (backfill observation, M4T03R-502): the host writes `ui.backfill.begin` once, after its ready
/// callback moved stderr to host.log and before its first batch commits (its values are the durable breakpoint the
/// process found), then a `ui.backfill.progress` line after each progress change, the last one `index_ready=true`.
/// Every line carries the host's identity prefix, equal to what this test reads from /proc/<pid>/stat and boot_id.
#[test]
fn m4_backfill_progress_lines() -> R {
    let t = on_disk("lines")?;
    let project = t.path().join("p");
    let before = backfill_fixture(&project, 1600)?;
    let mut child = spawn_host(
        &project,
        &t.path().join("home"),
        &t.path().join("host.stderr"),
    )?;
    let pid = child.id();
    let ready = wait_for(
        "the host to announce itself",
        Duration::from_secs(30),
        || {
            if let Some(status) = child.try_wait()? {
                return Err(format!("the host ended: {status}").into());
            }
            Ok(host_pid(&project) == Some(u64::from(pid)))
        },
    );
    let start = start_of(pid);
    let log = project.join(".hoh/host.log");
    let indexed = ready.and_then(|()| {
        wait_for(
            "index_ready=true in host.log",
            Duration::from_secs(60),
            || {
                Ok(std::fs::read_to_string(&log).is_ok_and(|t| {
                    t.lines().any(|l| {
                        l.starts_with("ui.backfill.progress ") && l.ends_with(" index_ready=true")
                    })
                }))
            },
        )
    });
    let stopped = stop(&mut child);
    indexed?;
    let start = start?;
    assert!(stopped?.success(), "the host did not stop cleanly");
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let text = std::fs::read(&log)?;
    let lines = backfill_lines(&text)?;
    let pre_ready = std::fs::read_to_string(t.path().join("host.stderr"))?;
    let begins: Vec<&Line> = lines.iter().filter(|l| l.kind == "begin").collect();
    let progress: Vec<&Line> = lines.iter().filter(|l| l.kind == "progress").collect();
    let value = |l: &Line, k: &str| l.fields[k].parse::<i64>().unwrap_or(-1);
    let begin = begins
        .first()
        .ok_or("no ui.backfill.begin line in host.log")?;
    let through: Vec<i64> = progress
        .iter()
        .map(|l| value(l, "indexed_through"))
        .collect();
    let checks = json!({
        "one_begin": begins.len() == 1,
        "begin_first": lines.first().is_some_and(|l| l.kind == "begin"),
        "begin_is_the_durable_breakpoint": value(begin, "generation") == before["generation"]
            && value(begin, "indexed_through") == before["indexed_through"]
            && value(begin, "target_watermark") == before["target_watermark"]
            && begin.fields["index_ready"] == "false",
        "begin_before_every_progress": progress.iter().all(|p| p.offset > begin.offset),
        "progress_during_the_backfill": through.iter().any(|&v| v > 0 && v < value(begin, "target_watermark")),
        "progress_monotone": through.windows(2).all(|w| w[0] <= w[1]),
        "last_is_ready": progress.last().is_some_and(|l| l.fields["index_ready"] == "true"
            && value(l, "indexed_through") == value(l, "target_watermark")),
        "progress_same_generation": progress.iter().all(|l| l.fields["generation"] == begin.fields["generation"]),
        "identity_prefix": lines.iter().all(|l| l.fields["host_pid"] == pid.to_string()
            && l.fields["host_start_time"] == start && l.fields["boot_id"] == boot.trim()),
        "nothing_before_ready": !pre_ready.contains("ui.backfill."),
    });
    for (name, ok) in checks.as_object().into_iter().flatten() {
        assert_eq!(
            ok,
            &json!(true),
            "{name}: before {before}; lines {lines:?}; host.log {}",
            String::from_utf8_lossy(&text)
        );
    }
    Ok(())
}

/// A Git project with one commit at `<root>/p` (the installer needs it to exist), as service.rs makes it.
fn git_project(root: &Path) -> R<PathBuf> {
    let at = root.join("p");
    std::fs::create_dir_all(&at)?;
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&at)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .status()?;
        if !status.success() {
            return Err(format!("git {args:?} failed").into());
        }
    }
    Ok(std::fs::canonicalize(at)?)
}

/// Events of the resume fixture: a backfill of several seconds in a debug build, so the orchestrator's kill lands while
/// it runs and a delayed signal still meets an unfinished backfill.
const RESUME_EVENTS: usize = 60_000;

/// ADR-042 decision 3 (M4T03R-306, -502, -601): backfill.subcase kills the installed host (its hoh-host@ unit under the
/// test's private manager) through a pidfd at the first progress line with 0 < indexed_through < target, systemd restarts
/// it, and the restarted host's first `ui.backfill.begin` resumes the same generation from the durable checkpoint.
/// `variant` selects the timing (resume.py). Labelled component.
fn resume(variant: &str) -> R {
    let repo = std::fs::canonicalize(repository())?;
    let manager = installed::Manager::start_with(installed::Options {
        root_in: Some(
            repo.parent()
                .ok_or("the repository has no parent")?
                .to_owned(),
        ),
        prefix: "hohsd.r3.",
        ..installed::Options::default()
    })?;
    let project = git_project(manager.root())?;
    let before = backfill_fixture(&project, RESUME_EVENTS)?;
    if variant.contains("rotation") {
        std::fs::write(
            project.join(".hoh/config.toml"),
            "config_version = \"1.0\"\n\n[observability]\nlog_segment_bytes = 1048576\nlog_segments = 2\n",
        )?;
    }
    let bundle = installed::stage_bundle(&manager.root().join("bundle"), b"")?;
    let out = manager.install(&bundle, &["--project", project.to_str().ok_or("path")?])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "install.sh: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Room for the rotation variant's prefill between the kill and the restart (checked: no host runs meanwhile).
    let dropins = manager
        .home()
        .join(".config/systemd/user/hoh-host@.service.d");
    std::fs::create_dir_all(&dropins)?;
    std::fs::write(dropins.join("r3.conf"), "[Service]\nRestartSec=4\n")?;
    let reload = manager.systemctl(&["daemon-reload"])?;
    assert!(reload.status.success(), "daemon-reload");
    let unit = hoh_app::unit::unit_name(&hoh_app::unit::instance(&project));
    let record = manager.root().join("record.json");
    let run = manager
        .command("python3")
        .arg(repo.join("crates/hoh-app/tests/m4_backfill/resume.py"))
        .arg(variant)
        .arg(&project)
        .arg(&unit)
        .arg(&record)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(&project)
        .output()?;
    let stopped = manager.systemctl(&["stop", &unit]);
    if let Some(ev) = std::env::var_os("HOH_R3_SELFTEST_OUT") {
        let dir = PathBuf::from(ev).join(variant);
        std::fs::create_dir_all(&dir)?;
        let _ = std::fs::copy(&record, dir.join("record.json"));
        std::fs::write(dir.join("driver.stdout"), &run.stdout)?;
        std::fs::write(dir.join("driver.stderr"), &run.stderr)?;
        let _ = std::fs::copy(project.join(".hoh/host.log"), dir.join("host.log"));
        std::fs::write(dir.join("manager.log"), manager.log())?;
    }
    stopped?;
    assert!(
        run.status.success(),
        "{variant}: before {before}\n{}\n{}\nmanager: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
        manager
            .log()
            .lines()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}

#[test]
fn m4_backfill_resume_checkpoint() -> R {
    resume("delayed_signal")
}

#[test]
fn m4_backfill_resume_checkpoint_delayed_reread() -> R {
    resume("delayed_reread")
}

#[test]
fn m4_backfill_resume_checkpoint_rotation() -> R {
    resume("rotation")
}

#[test]
fn m4_backfill_resume_checkpoint_first_attach_after_rotation() -> R {
    resume("first_attach_after_rotation")
}

/// ADR-042 decision 3 `backfill` on the release service path (R3 on R2's private.py): one production
/// `private.Backfill` round (a private manager in its own outer scope, the common slice, both drop-ins, one installer
/// run enabling both projects) runs `backfill.subcase` on two small fixtures, the second killed mid-backfill and
/// restarted by its unit. Asserts (service.py) the barrier clients, the identity readback (no unplanned restart) and
/// release-group registration of every host invocation, and the stop. The test target's hoh stands in for the release
/// build. Each fixture is built where its host runs: a store copied to another project path opens as a second project
/// of that database (begin_host keys projects by repo_path), whose first host start fails on the first project's
/// `host-epoch/1/…` event ids (reported in the R3 record, not exercised here). Labelled component.
#[test]
fn m4_backfill_release_service_path() -> R {
    let root = on_disk("service")?;
    let normal = root.path().join("normal");
    let kill = root.path().join("kill");
    // M4-T10 S1: the normal fixture holds one Run, for the S1 probe service.py runs on the normal clone.
    let (normal_status, fixture_run) = backfill_fixture_with_run(&normal, RESUME_EVENTS)?;
    let before = [normal_status, backfill_fixture(&kill, RESUME_EVENTS)?];
    let repo = std::fs::canonicalize(repository())?;
    let record = root.path().join("record.json");
    let run = Command::new("python3")
        .arg(repo.join("crates/hoh-app/tests/m4_backfill/service.py"))
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(std::fs::canonicalize(&normal)?)
        .arg(std::fs::canonicalize(&kill)?)
        .arg(&record)
        .arg(&fixture_run)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .output()?;
    if let Some(ev) = std::env::var_os("HOH_R3_SELFTEST_OUT") {
        let dir = PathBuf::from(ev).join("service_path");
        std::fs::create_dir_all(&dir)?;
        let _ = std::fs::copy(&record, dir.join("record.json"));
        std::fs::write(dir.join("driver.stdout"), &run.stdout)?;
        std::fs::write(dir.join("driver.stderr"), &run.stderr)?;
        if let Ok(logs) = std::fs::read_dir(root.path().join("service-logs")) {
            for log in logs.flatten() {
                let _ = std::fs::copy(log.path(), dir.join(log.file_name()));
            }
        }
    }
    assert!(
        run.status.success(),
        "service path: before {before:?}\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    // M4-T10 S1 (DC-T10S1-CHILDREN rules 2-5): the probe's children facts against the control Run's cancel workspace
    // records, read from the stopped normal clone's store (service.py --children).
    let written: Value = serde_json::from_slice(&std::fs::read(&record)?)?;
    let control = written["scale"]["probe.json"]["control_runs"][0]
        .as_str()
        .ok_or("the probe started no control Run")?
        .to_owned();
    let records = root.path().join("workspace-records.json");
    std::fs::write(
        &records,
        serde_json::to_vec(&workspace_records(&normal.join(".hoh/state.db"), &control)?)?,
    )?;
    let judged = Command::new("python3")
        .arg(repo.join("crates/hoh-app/tests/m4_backfill/service.py"))
        .arg("--children")
        .arg(&record)
        .arg(&records)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if let Some(ev) = std::env::var_os("HOH_R3_SELFTEST_OUT") {
        let dir = PathBuf::from(ev).join("service_path");
        let _ = std::fs::copy(
            root.path().join("children-clause.json"),
            dir.join("children-clause.json"),
        );
        std::fs::write(dir.join("children.stdout"), &judged.stdout)?;
        std::fs::write(dir.join("children.stderr"), &judged.stderr)?;
    }
    assert!(
        judged.status.success(),
        "children: {}\n{}",
        String::from_utf8_lossy(&judged.stdout),
        String::from_utf8_lossy(&judged.stderr)
    );
    Ok(())
}
