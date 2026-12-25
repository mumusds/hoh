//! T10-RSS (REQ-064): what the host does goes on while getRuns wait, for the object collector or for anything else:
//! nothing stands in a queue behind them. What must not happen is held by gates, never shown by a pause: every wait here
//! is for something that has to come.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![cfg(debug_assertions)]

use hoh_app::host::{Host, HostConfig, HostHooks};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::objects;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{
    ArtifactRow, Commit, DebugUiProjectionReadPoint as Point, FaultHooks, Intent, NewEvent,
    debug_install_ui_projection_read_barrier_at as at_get_run,
};
use serde_json::json;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::time::timeout;

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// How long what has to come may take on a busy machine; a test only waits so long when it fails.
const PATIENCE: Duration = Duration::from_secs(20);
/// What a gate lets pass at last whatever the test does, so that a failed test's runtime can end.
const GATE: Duration = Duration::from_secs(90);

/// Where steps are held: each is counted as it comes and stays until the gate opens.
#[derive(Debug, Default)]
struct Gate {
    state: Mutex<(usize, bool)>,
    changed: Condvar,
}

impl Gate {
    fn pass(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.0 += 1;
        drop(
            self.changed
                .wait_timeout_while(state, GATE, |(_, open)| !*open)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn open(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }

    fn came(&self) -> usize {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    async fn reached(&self, n: usize, what: &str) -> R {
        let came = until(async || Ok(self.came() >= n)).await;
        came.map_err(|e| format!("{what}: {} of {n} came: {e}", self.came()).into())
    }
}

/// Opens its gate at the test's end, however it ends.
struct Opens(Arc<Gate>);

impl Drop for Opens {
    fn drop(&mut self) {
        self.0.open();
    }
}

impl std::ops::Deref for Opens {
    type Target = Gate;
    fn deref(&self) -> &Gate {
        &self.0
    }
}

/// Waits until `there` says so.
async fn until(mut there: impl AsyncFnMut() -> R<bool>) -> R {
    let end = Instant::now() + PATIENCE;
    while !there().await? {
        if Instant::now() > end {
            return Err(format!("not in {PATIENCE:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

/// The host's hooks: an object collection is held where it has written a tombstone, with the lock every pin takes.
#[derive(Debug, Default)]
struct Hooks {
    collected: Gate,
    tombstone: Arc<Gate>,
}

impl HostHooks for Hooks {
    fn object_gc_finished(&self) {
        self.collected.open();
        self.collected.pass();
    }
}

impl FaultHooks for Hooks {
    fn object_gc_tombstone(&self, _sha: &str) {
        self.tombstone.pass();
    }
}

async fn start(project: &Path, hooks: Arc<Hooks>) -> R<Host> {
    let mut config = HostConfig::new(project);
    config.port = 0;
    config.stop_bound = Duration::from_millis(200);
    config.hooks = hooks.clone();
    config.store.faults = hooks.clone();
    config.store.wal_probe = Some(ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    });
    let host = Host::start(config).await?;
    // The collection every host makes at its start is over, so the only one later is the test's.
    hooks.collected.reached(1, "the first collection").await?;
    Ok(host)
}

/// A registered object's digest.
async fn register(host: &Host, project: &Path, bytes: &[u8]) -> R<String> {
    let sha = objects::put_checked(project, bytes, 0, None)?;
    let digest = sha.to_string();
    host.store()
        .debug_register_artifacts(vec![ArtifactRow {
            path: objects::relative_path(&sha),
            text_kind: sha.text_classification().map(Into::into),
            sha256: sha,
            bytes: bytes.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "object".into(),
        }])
        .await?;
    Ok(digest)
}

/// Two Runs named after `test` (the getRun barrier is the process's): `<test>-current`, whose candidate's
/// specification getRun reads under a pin, and `<test>-other`, which has none.
async fn runs(host: &Host, project: &Path, test: &str) -> R<(String, String)> {
    let spec = register(host, project, br#"{"requirements":[]}"#).await?;
    let named = json!({"path": objects::relative_path(&spec), "sha256": spec});
    let manifest = json!({"schema_version": "1.0", "spec": named, "environment": named, "test_plan": named,
        "source_files": [named]});
    let manifest = register(host, project, &serde_json::to_vec(&manifest)?).await?;
    let (current, other) = (format!("{test}-current"), format!("{test}-other"));
    const SEED: &str = r#"
import sqlite3, sys
db, project, spec, manifest, current, other = sys.argv[1:]
c = sqlite3.connect(db, timeout=10)
c.execute("PRAGMA foreign_keys=ON")
now = "2026-12-24T00:00:00Z"
c.execute("INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s',?,?,1)", (project, spec))
for run, of in ((current, "s"), (other, None)):
    c.execute("INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES(?,?,?,'CREATED','AUTO',?)",
              (run, project, of, now))
c.execute("INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,"
          "test_plan_sha256,source_path,state,created_at) VALUES('c',?,?,?,?,?,?,?,'FROZEN',?)",
          (current, "1" * 40, "2" * 40, spec, spec, spec, manifest, now))
c.commit()
"#;
    let seeded = std::process::Command::new("python3")
        .args(["-c", SEED])
        .arg(project.join(".hoh/state.db"))
        .args([&host.project_id, &spec])
        .arg(objects::relative_path(&manifest))
        .args([&current, &other])
        .status()?;
    assert!(seeded.success());
    for run in [&current, &other] {
        assert_eq!(get(host, &format!("/v1/runs/{run}")).await?, 200, "{run}");
    }
    Ok((current, other))
}

/// The routes that answer in pages.
fn pages(run: &str) -> Vec<String> {
    vec![
        "/v1/project/events?limit=10".to_owned(),
        format!("/v1/runs/{run}/events?limit=10"),
        "/v1/timeline?level=agent&limit=10".to_owned(),
        format!("/v1/runs/{run}/timeline?limit=10"),
        format!("/v1/runs/{run}/evidence?limit=10"),
        format!("/v1/runs/{run}/inputs?limit=10"),
    ]
}

async fn send(host: &Host, method: &str, path: &str, body: &str) -> R<UnixStream> {
    let mut stream = UnixStream::connect(&host.socket).await?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: hoh\r\nX-HoH-Token: {}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        host.token,
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    Ok(stream)
}

/// The status of the answer, read to its end; no time limit of its own.
async fn status(mut stream: UnixStream) -> R<u16> {
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    Ok(std::str::from_utf8(answer.get(9..12).ok_or("no status")?)?.parse()?)
}

async fn get(host: &Host, path: &str) -> R<u16> {
    timeout(PATIENCE, status(send(host, "GET", path, "").await?)).await?
}

/// Reads from `stream` until `mark` has come.
async fn read_to(stream: &mut UnixStream, mark: &str) -> R {
    let mut came = Vec::new();
    while !came.ends_with(mark.as_bytes()) {
        came.push(stream.read_u8().await?);
    }
    Ok(())
}

/// A download of the object `sha`, its head read and its body begun.
async fn download(host: &Host, sha: &str) -> R<UnixStream> {
    let path = objects::relative_path(sha).replace('/', "%2F");
    let mut stream = send(host, "GET", &format!("/v1/artifacts/{sha}%3A{path}"), "").await?;
    timeout(PATIENCE, read_to(&mut stream, "\r\n\r\n")).await??;
    Ok(stream)
}

/// An object collection of the test's own, held with its lock (`Hooks::tombstone`): it collects `orphan`.
async fn collecting(
    host: &Arc<Host>,
    project: &Path,
    hooks: &Hooks,
    orphan: &str,
) -> R<tokio::task::JoinHandle<R<Vec<String>>>> {
    let old = std::fs::FileTimes::new()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    std::fs::File::options()
        .write(true)
        .open(objects::object_path(project, orphan)?)?
        .set_times(old)?;
    let (host, project) = (host.clone(), project.to_owned());
    let sweep = tokio::spawn(async move {
        let grace = Duration::from_secs(48 * 3600);
        Ok(host
            .store()
            .collect_objects(&project, grace)
            .await?
            .collected)
    });
    hooks.tombstone.reached(1, "the collection's lock").await?;
    Ok(sweep)
}

/// Cancels `run` and waits until it is CANCELLED.
async fn cancel(host: &Host, run: &str) -> R {
    let command = json!({"schema_version": "1.0", "command_id": format!("cancel-{run}"),
        "idempotency_key": format!("cancel-{run}"), "expected_revision": 0, "kind": "CancelRun", "run_id": run,
        "payload": {"reason": "cancel"}});
    let said = send(host, "POST", "/v1/commands", &command.to_string()).await?;
    assert_eq!(status(said).await?, 202);
    let reader = host.store().reader()?;
    until(async || {
        let run = reader.snapshot(run)?;
        Ok(run.is_some_and(|(run, ..)| run.state == "CANCELLED"))
    })
    .await
}

/// Something that has to go on, by its name.
type Way<'a> = (String, std::pin::Pin<Box<dyn Future<Output = R> + 'a>>);

/// What of `ways` did not go on: each has to end well in time.
async fn stuck<'a>(ways: Vec<Way<'a>>) -> Vec<String> {
    let ways = ways.into_iter().map(async |(name, way)| {
        let ended = timeout(PATIENCE, way).await;
        match ended {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(format!("{name}: {e}")),
            Err(_) => Some(format!("{name}: waited {PATIENCE:?}")),
        }
    });
    let ended = futures_util::future::join_all(ways).await;
    ended.into_iter().flatten().collect()
}

async fn ok(host: &Host, path: &str) -> R {
    match status(send(host, "GET", path, "").await?).await? {
        200 => Ok(()),
        other => Err(format!("HTTP {other}").into()),
    }
}

/// Each of `paths` is to be answered with 200.
fn answers<'a>(host: &'a Host, paths: Vec<String>) -> Vec<Way<'a>> {
    let answer = |path: String| -> Way<'a> {
        (path.clone(), Box::pin(async move { ok(host, &path).await }))
    };
    paths.into_iter().map(answer).collect()
}

fn whole(host: Arc<Host>) -> R<Host> {
    Arc::into_inner(host).ok_or_else(|| "the host is still used".into())
}

/// T10RSS-R-100: four getRuns are held; another Run's getRun, the Run list, every page, the next event of a stream, a
/// cancel until its Run is CANCELLED and the health answer go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t10rss_r100_everything_else_goes_on_while_getruns_are_held() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    let host = Arc::new(start(dir.path(), Arc::default()).await?);
    let (current, other) = runs(&host, dir.path(), "r100held").await?;
    let last = host.store().reader()?.max_seq()?;
    let mut events = send(&host, "GET", &format!("/v1/events?after={last}"), "").await?;
    timeout(PATIENCE, read_to(&mut events, ": upto ")).await??;
    let gate = Opens(Arc::default());
    let step = gate.0.clone();
    let _barrier = at_get_run(&current, Point::AfterWatermark, move || step.pass());
    let mut held = Vec::new();
    for _ in 0..4 {
        let stream = send(&host, "GET", &format!("/v1/runs/{current}"), "").await?;
        held.push(tokio::spawn(status(stream)));
    }
    gate.reached(4, "the held getRuns").await?;
    let mut paths = vec![
        "/healthz".to_owned(),
        format!("/v1/runs/{other}"),
        "/v1/runs?limit=10".to_owned(),
    ];
    paths.extend(pages(&current));
    let mut ways = answers(&host, paths);
    ways.push((
        "the next event".into(),
        Box::pin(async {
            let event = NewEvent {
                project_id: host.project_id.clone(),
                event_id: "r100/next".into(),
                run_id: None,
                kind: ProducedEventKind::AdapterItem,
                payload: json!({"mark": "the-next-event"}),
                intent: Intent::Progress,
            };
            host.store()
                .commit(Commit {
                    events: vec![event],
                    ..Commit::default()
                })
                .await?;
            read_to(&mut events, "the-next-event").await
        }),
    ));
    ways.push(("cancel".into(), Box::pin(cancel(&host, &other))));
    let stuck = stuck(ways).await;
    assert!(held.iter().all(|run| !run.is_finished()), "not held");
    gate.open();
    for run in held {
        assert_eq!(timeout(PATIENCE, run).await???, 200);
    }
    assert!(stuck.is_empty(), "waited for the getRuns: {stuck:?}");
    drop(events);
    assert!(whole(host)?.shutdown().await);
    Ok(())
}

/// The control loop, one of the tasks a stop waits for, has just cancelled `run`; where it could not, it has had the
/// time to come to its reads and is held there. A stop while `gate` still holds steps ends in its bound (200 ms here;
/// the abandoned connections end by themselves, so nothing takes the connections' grace of 5 s), says that it is
/// incomplete, and lets the project go once the steps have ended.
async fn stops_in_its_bound(host: Host, project: &Path, run: &str, gate: &Gate) -> R {
    let cancelled = timeout(Duration::from_secs(5), cancel(&host, run)).await;
    let ended = host.writer_ended();
    let began = Instant::now();
    let stopped = timeout(PATIENCE, host.shutdown()).await;
    let took = began.elapsed();
    gate.open();
    assert!(
        matches!(cancelled, Ok(Ok(()))),
        "the cancel waited; the stop: {stopped:?} in {took:?}"
    );
    let clean = stopped.map_err(|_| "the stop waited for held steps")?;
    assert!(!clean, "a stop with held steps said it was complete");
    assert!(took < Duration::from_secs(5), "the stop took {took:?}");
    assert!(timeout(PATIENCE, ended).await?);
    let again = start(project, Arc::default()).await?;
    assert_eq!(get(&again, "/v1/runs?limit=10").await?, 200);
    assert!(again.shutdown().await);
    Ok(())
}

/// T10RSS-R-100: four getRuns are held and 20 more were given up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t10rss_r100_a_stop_keeps_its_bound_with_held_getruns_and_abandoned_ones() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    let host = start(dir.path(), Arc::default()).await?;
    let (current, other) = runs(&host, dir.path(), "r100stop").await?;
    let gate = Opens(Arc::default());
    let step = gate.0.clone();
    let _barrier = at_get_run(&current, Point::AfterWatermark, move || step.pass());
    let mut clients = Vec::new();
    for _ in 0..4 {
        clients.push(send(&host, "GET", &format!("/v1/runs/{current}"), "").await?);
    }
    gate.reached(4, "the held getRuns").await?;
    for _ in 0..20 {
        clients.push(send(&host, "GET", &format!("/v1/runs/{other}"), "").await?);
    }
    assert_eq!(get(&host, "/healthz").await?, 200);
    drop(clients);
    stops_in_its_bound(host, dir.path(), &other, &gate).await
}

/// T10RSS-R-101: the collector has its lock and four getRuns wait for it; another Run's getRun, the Run list, every
/// page and the next segments of a running download go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t10rss_r101_only_what_takes_a_pin_waits_for_the_collector() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    let hooks: Arc<Hooks> = Arc::default();
    let lock = Opens(hooks.tombstone.clone());
    let host = Arc::new(start(dir.path(), hooks.clone()).await?);
    let (current, other) = runs(&host, dir.path(), "r101lock").await?;
    let object = register(&host, dir.path(), &vec![b'z'; 4 << 20]).await?;
    let mut running = download(&host, &object).await?;
    let orphan = register(&host, dir.path(), b"nothing names this").await?;
    let sweep = collecting(&host, dir.path(), &hooks, &orphan).await?;
    let began = Opens(Arc::default());
    began.open();
    let step = began.0.clone();
    let _barrier = at_get_run(&current, Point::AfterWatermark, move || step.pass());
    let mut pinned = Vec::new();
    for _ in 0..4 {
        let stream = send(&host, "GET", &format!("/v1/runs/{current}"), "").await?;
        pinned.push(tokio::spawn(status(stream)));
    }
    began.reached(4, "the getRuns that take a pin").await?;
    let mut paths = vec![format!("/v1/runs/{other}"), "/v1/runs?limit=10".to_owned()];
    paths.extend(pages(&current));
    let mut ways = answers(&host, paths);
    ways.push((
        "the download".into(),
        Box::pin(async {
            running.read_exact(&mut vec![0; 3 << 20]).await?;
            Ok(())
        }),
    ));
    let stuck = stuck(ways).await;
    assert!(
        pinned.iter().all(|run| !run.is_finished()),
        "the lock was not held"
    );
    lock.open();
    for run in pinned {
        assert_eq!(timeout(PATIENCE, run).await???, 200);
    }
    assert_eq!(timeout(PATIENCE, sweep).await???, [orphan]);
    assert!(stuck.is_empty(), "waited for the collector: {stuck:?}");
    // The download's end releases its pin, which takes the collector's lock.
    let mut rest = Vec::new();
    timeout(PATIENCE, running.read_to_end(&mut rest)).await??;
    assert_eq!(rest.len(), 1 << 20);
    assert!(whole(host)?.shutdown().await);
    Ok(())
}
