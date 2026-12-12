//! M2-T12 Engine host: the local command API, its idempotency and failure paths, the database settings and location
//! checks, and the openapi contract of the endpoints M2 uses (REQ-022, REQ-036, REQ-041, REQ-062; ADR-016).

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;

use common::quiescent::{Quiet, Watermark, await_quiescent};
use hoh_app::host::{Host, HostConfig, HostHooks};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand, Step};
use hoh_core::persistence::{FaultHooks, PersistError, location};
use hoh_core::protocol::ErrorCode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Set for the child process the exit-code tests start: the project, and what to inject.
const CHILD_PROJECT: &str = "HOH_TEST_HOST_PROJECT";
const CHILD_MOUNTINFO: &str = "HOH_TEST_HOST_MOUNTINFO";
const CHILD_WAL_FAIL: &str = "HOH_TEST_HOST_WAL_FAIL";
/// The child's open-file limit, to run it out of descriptors.
const CHILD_NOFILE: &str = "HOH_TEST_HOST_NOFILE";
/// Set for a child whose writer panics at its first commit.
const CHILD_PANIC: &str = "HOH_TEST_HOST_PANIC";
const CHILD_PANIC_WHEN: &str = "HOH_TEST_HOST_PANIC_WHEN";
/// The child sends itself SIGTERM the moment its host has announced itself (host.json written).
const CHILD_TERM_AT_ANNOUNCE: &str = "HOH_TEST_HOST_TERM_AT_ANNOUNCE";

/// A commit hook that panics: the writer thread unwinds (CR-006: a fault made by test code).
#[derive(Debug)]
struct Panicking;

/// A commit hook that makes `<path>.entered`, waits until `path` exists, then panics: the commit is held while the
/// test stops the host, and the writer panics during the stop (CR-006: a fault made by test code).
#[derive(Debug)]
struct PanickingWhen(PathBuf);

impl FaultHooks for PanickingWhen {
    fn before_commit(&self) -> Result<(), PersistError> {
        let mut entered = self.0.clone().into_os_string();
        entered.push(".entered");
        let _ = std::fs::write(entered, "");
        let end = Instant::now() + Duration::from_secs(60);
        while !self.0.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::panic::resume_unwind(Box::new("writer panic during the stop"));
    }
}

impl FaultHooks for Panicking {
    fn before_commit(&self) -> Result<(), PersistError> {
        std::panic::resume_unwind(Box::new("writer panic"));
    }
}

/// A child process that is always ended: on any way out of a test, a failed assertion included, it gets SIGTERM, a
/// moment, then SIGKILL, and is reaped (M2T12R-154).
struct ChildGuard(std::process::Child);

impl ChildGuard {
    fn spawn(command: &mut Command) -> R<ChildGuard> {
        Ok(ChildGuard(command.spawn()?))
    }
}

impl std::ops::Deref for ChildGuard {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            if let Some(pid) = i32::try_from(self.0.id())
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
            let end = Instant::now() + Duration::from_secs(5);
            while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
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

/// A host configuration for `project` on a free port.
fn config(project: &Path) -> HostConfig {
    let mut config = HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(probe());
    config
}

/// Start a host in a project another host of this process just let go. A process that spawns children (the WAL
/// self-test's probe of a parallel test) shares every open file with each child until it execs, so a lock just
/// released can still be held for that instant: a refusal (69) is tried again for a moment. Tests that expect the
/// refusal call [`Host::start`] themselves.
async fn start_when_free(config: HostConfig) -> Result<Host, hoh_app::host::StartError> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match Host::start(config.clone()).await {
            Err(e) if e.exit_code == 69 && Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

/// What this process still has open of the project lock: the `.hoh` directory itself (the flock) or its pid file.
/// A child forked by a parallel test may hold copies for an instant, but this process's own table must be clear
/// once a start failed or a stop returned (ADR-016 decision 12, M2T12R-180).
fn lock_files_held(project: &Path) -> R<Vec<String>> {
    let files = project.join(".hoh").canonicalize()?;
    let directory = files.to_string_lossy().into_owned();
    let pid_file = files.join("host.lock").to_string_lossy().into_owned();
    let mut held = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let Ok(target) = std::fs::read_link(entry?.path()) else {
            continue;
        };
        let target = target.to_string_lossy().into_owned();
        if target == directory || target.starts_with(&pid_file) {
            held.push(target);
        }
    }
    Ok(held)
}

/// Run `script` (Python, sqlite3 module) against the project's database; its stdout. Test code: the product never
/// writes outside persistence.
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
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn db(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

/// CREATED runs `ids` in the host's project.
fn seed_runs(host: &Host, project: &Path, ids: &[String]) -> R {
    seed_runs_in(project, &host.project_id, ids)
}

/// CREATED runs `ids` in project `project_id`, each at work: one task with an attempt running, so a pause waits for
/// its safe point and the host's loop leaves the run PAUSE_REQUESTED (docs/adr/ADR-021.md decision 7).
fn seed_runs_in(project: &Path, project_id: &str, ids: &[String]) -> R {
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.readline().strip(); \
                  ids=[l.strip() for l in sys.stdin if l.strip()]; \
                  c.execute(\"INSERT OR IGNORE INTO specs(spec_id, project_id, sha256, revision) VALUES ('s-seed', ?, printf('%064d', 7), 1)\", (p,)); \
                  c.executemany(\"INSERT INTO runs(run_id, project_id, state, mode, created_at) VALUES (?, ?, 'CREATED', 'AUTO', '2026-11-06T00:00:00Z')\", \
                  [(i, p) for i in ids]); \
                  c.executemany(\"INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES (?, ?, 's-seed', 'RUNNING', 1, 'developer', 1, 1)\", \
                  [(i + '/t', i) for i in ids]); \
                  c.executemany(\"INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES (?, ?, 'RUNNING', 1, 1, 1, '2026-11-06T00:00:00Z')\", \
                  [(i + '/a', i + '/t') for i in ids]); c.commit(); c.close()";
    let mut input = format!("{project_id}\n");
    for id in ids {
        input.push_str(id);
        input.push('\n');
    }
    python(&db(project), script, &input).map(drop)
}

/// A query's single value, read outside the product.
fn scalar(project: &Path, sql: &str) -> R<String> {
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); print(c.execute(sys.stdin.read()).fetchone()[0])";
    Ok(python(&db(project), script, sql)?.trim().to_owned())
}

/// Where a request goes.
#[derive(Clone)]
enum To {
    Tcp(u16),
    Unix(PathBuf),
}

/// A response: status, lower-cased headers, body.
#[derive(Debug)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> R<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

/// Write `request` and read the whole response (the connection is closed by the server after it).
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    request: Vec<u8>,
) -> R<Vec<u8>> {
    // A server may answer and close before the whole request is written (an oversized body): what it sent is still
    // read (M2T12R-99).
    let _ = stream.write_all(&request).await;
    let mut raw = Vec::new();
    // A reset after the request counts as an empty response; a stream that does not end fails the test, not hangs it
    // (M2T12R-96).
    match tokio::time::timeout(Duration::from_secs(30), stream.read_to_end(&mut raw)).await {
        Ok(_) => Ok(raw),
        Err(_) => Err(format!(
            "no end of response after 30 s: {}",
            String::from_utf8_lossy(&raw)
        )
        .into()),
    }
}

fn request_bytes(
    to: &To,
    method: &str,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> Vec<u8> {
    let host = match to {
        To::Tcp(port) => format!("127.0.0.1:{port}"),
        To::Unix(_) => "localhost".to_owned(),
    };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head.push_str(&format!("X-HoH-Token: {token}\r\n"));
    }
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

/// Parse a complete response; `None` when no status line came (the connection closed without a response).
fn parse(raw: &[u8]) -> R<Option<Reply>> {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let head = std::str::from_utf8(&raw[..end])?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .ok_or("no status line")?
        .parse()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let mut body = raw[end + 4..].to_vec();
    if headers
        .iter()
        .any(|(n, v)| n == "transfer-encoding" && v.contains("chunked"))
    {
        body = dechunk(&body);
    }
    Ok(Some(Reply {
        status,
        headers,
        body,
    }))
}

/// The data of a chunked body (as much as arrived).
fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = raw.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&raw[..line_end])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok());
        let Some(size) = size else { break };
        let start = line_end + 2;
        if size == 0 || raw.len() < start + size {
            out.extend_from_slice(&raw[start.min(raw.len())..(start + size).min(raw.len())]);
            break;
        }
        out.extend_from_slice(&raw[start..start + size]);
        raw = &raw[(start + size + 2).min(raw.len())..];
    }
    out
}

/// One request; `Ok(None)` when the connection closed without a response.
async fn send(
    to: &To,
    method: &str,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> R<Option<Reply>> {
    let request = request_bytes(to, method, path, token, extra, body);
    let raw = match to {
        To::Tcp(port) => {
            exchange(
                tokio::net::TcpStream::connect(("127.0.0.1", *port)).await?,
                request,
            )
            .await?
        }
        To::Unix(path) => exchange(tokio::net::UnixStream::connect(path).await?, request).await?,
    };
    parse(&raw)
}

/// A request that must get a response.
async fn call(to: &To, method: &str, path: &str, token: &str, body: &[u8]) -> R<Reply> {
    send(to, method, path, Some(token), &[], body)
        .await?
        .ok_or_else(|| format!("{method} {path}: no response").into())
}

/// A PauseRun command body.
fn pause(command_id: &str, key: &str, run_id: &str, expected: i64, reason: &str) -> Vec<u8> {
    json!({
        "schema_version": "1.0",
        "command_id": command_id,
        "idempotency_key": key,
        "expected_revision": expected,
        "kind": "PauseRun",
        "run_id": run_id,
        "payload": {"reason": reason},
    })
    .to_string()
    .into_bytes()
}

/// An SSE subscriber reading in the background: the events seen so far, as (seq, Event).
struct Subscriber {
    seen: Arc<Mutex<Vec<(i64, Value)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Subscriber {
    async fn connect(to: To, token: &str, path: &str) -> R<Subscriber> {
        Self::connect_with(to, token, path, &[]).await
    }

    async fn connect_with(
        to: To,
        token: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> R<Subscriber> {
        let request = request_bytes(&to, "GET", path, Some(token), extra, b"");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = seen.clone();
        let stream: Box<dyn AsyncReadWrite> = match &to {
            To::Tcp(port) => Box::new(tokio::net::TcpStream::connect(("127.0.0.1", *port)).await?),
            To::Unix(path) => Box::new(tokio::net::UnixStream::connect(path).await?),
        };
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut stream = stream;
            if stream.write_all(&request).await.is_err() {
                return;
            }
            let mut raw = Vec::new();
            let mut buf = vec![0u8; 8192];
            let mut ready = Some(ready_tx);
            loop {
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                raw.extend_from_slice(&buf[..n]);
                let Ok(Some(reply)) = parse(&raw) else {
                    continue;
                };
                if let Some(ready) = ready.take() {
                    let _ = ready.send(reply.header("content-type").unwrap_or("").to_owned());
                }
                let text = String::from_utf8_lossy(&reply.body).into_owned();
                let mut events = Vec::new();
                for block in text.split("\n\n") {
                    let id = block
                        .lines()
                        .find_map(|l| l.strip_prefix("id:"))
                        .map(str::trim);
                    let data = block
                        .lines()
                        .find_map(|l| l.strip_prefix("data:"))
                        .map(str::trim);
                    if let (Some(id), Some(data)) = (id, data)
                        && let (Ok(seq), Ok(event)) =
                            (id.parse::<i64>(), serde_json::from_str::<Value>(data))
                    {
                        events.push((seq, event));
                    }
                }
                if let Ok(mut seen) = into.lock() {
                    *seen = events;
                }
            }
        });
        let content_type = tokio::time::timeout(Duration::from_secs(5), ready_rx).await??;
        if content_type != "text/event-stream" {
            return Err(format!("the events stream answered {content_type}").into());
        }
        Ok(Subscriber { seen, task })
    }

    fn events(&self) -> Vec<(i64, Value)> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The events of `kind` for `run_id` seen so far.
    fn count(&self, run_id: &str, kind: &str) -> usize {
        self.events()
            .iter()
            .filter(|(_, e)| e["run_id"] == run_id && e["kind"] == kind)
            .count()
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.task.abort();
    }
}

trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

/// Wait until `done` holds, at most `limit`.
async fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    done()
}

/// The formal database files under `.hoh/` (not the lock, the self-test's own files are removed by it).
fn db_files(project: &Path) -> Vec<String> {
    std::fs::read_dir(project.join(".hoh"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".db") || n.ends_with("-wal") || n.ends_with("-shm"))
                .collect()
        })
        .unwrap_or_default()
}

/// The host run in a process of its own (this test binary, the child entry below): exit code and stderr.
fn host_process(
    project: &Path,
    mountinfo: Option<&Path>,
    wal_fail: Option<&str>,
) -> R<(i32, String)> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "host_child",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CHILD_PROJECT, project);
    if let Some(mountinfo) = mountinfo {
        command.env(CHILD_MOUNTINFO, mountinfo);
    }
    if let Some(step) = wal_fail {
        command.env(CHILD_WAL_FAIL, step);
    }
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    // A host that started would wait for a signal; these hosts must not start.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? {
            let out = child.wait_with_output()?;
            let code = status.code().ok_or("killed by a signal")?;
            return Ok((code, String::from_utf8_lossy(&out.stderr).into_owned()));
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the host process did not end".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The test's fault hooks (CR-006): the product's do nothing, these make the faults.
///
/// A disk that is full while the flag is set: the commit fails as SQLITE_FULL would.
#[derive(Debug)]
struct FullDisk(AtomicBool);

impl FaultHooks for FullDisk {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.0.load(Ordering::SeqCst) {
            Err(PersistError::Full(
                "injected: the file system is full".to_owned(),
            ))
        } else {
            Ok(())
        }
    }
}

/// Commits that fail as a write to a file system turned read-only does (SQLite's SQLITE_IOERR_WRITE), while on.
#[derive(Debug)]
struct FailingWrites(AtomicBool);

impl FaultHooks for FailingWrites {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.0.load(Ordering::SeqCst) {
            Err(PersistError::Storage("disk I/O error".to_owned()))
        } else {
            Ok(())
        }
    }
}

/// A WAL self-test whose step fails.
#[derive(Debug)]
struct FailingStep(Step);

impl FaultHooks for FailingStep {
    fn before_wal_step(&self, step: Step) -> Result<(), String> {
        if step == self.0 {
            Err("injected".to_owned())
        } else {
            Ok(())
        }
    }
}

/// A connection dropped after the commit while the flag is set: the response is never written.
#[derive(Debug)]
struct DropAfterCommit(AtomicBool);

impl HostHooks for DropAfterCommit {
    fn after_commit(&self) {
        if self.0.load(Ordering::SeqCst) {
            std::panic::resume_unwind(Box::new("connection dropped after commit"));
        }
    }
}

/// A stop signal at the instant the host announced itself (CR-006 F2: a signal the process sends itself, test code).
#[derive(Debug)]
struct TermAtAnnounce;

impl HostHooks for TermAtAnnounce {
    fn announced(&self) {
        let _ =
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM);
    }
}

/// The child entry of [`host_process`]: runs `hoh_app::host::run` and exits with its code.
#[test]
#[ignore = "run by the exit-code tests in a process of their own"]
fn host_child() {
    let Some(project) = std::env::var_os(CHILD_PROJECT) else {
        return;
    };
    let mut config = config(Path::new(&project));
    if let Some(file) = std::env::var_os(CHILD_MOUNTINFO) {
        config.mountinfo = std::fs::read_to_string(file).ok();
    }
    if std::env::var_os(CHILD_PANIC).is_some() {
        config.store.faults = Arc::new(Panicking);
    }
    if std::env::var_os(CHILD_TERM_AT_ANNOUNCE).is_some() {
        config.hooks = Arc::new(TermAtAnnounce);
    }
    if let Some(go) = std::env::var_os(CHILD_PANIC_WHEN) {
        config.store.faults = Arc::new(PanickingWhen(PathBuf::from(go)));
    }
    if let Some(step) = std::env::var_os(CHILD_WAL_FAIL) {
        let failing = match step.to_str() {
            Some("shared-memory") => Step::SharedMemory,
            _ => Step::Checkpoint,
        };
        config.store.faults = Arc::new(FailingStep(failing));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    if let Some(limit) =
        std::env::var_os(CHILD_NOFILE).and_then(|l| l.to_str()?.parse::<u64>().ok())
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let old = getrlimit(Resource::Nofile);
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(limit),
                maximum: old.maximum,
            },
        )
        .expect("the limit");
    }
    let code = runtime.block_on(hoh_app::host::run(config));
    std::process::exit(i32::from(code));
}

/// K+P twice is one command (the same bytes, a replay header the second time, one event); K+P' is 409 KEY_REUSE.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_022_02_same_key_replays_and_another_payload_is_key_reuse() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    let body = pause("c1", "K", "r1", 0, "P");
    let first = call(&to, "POST", "/v1/commands", &host.token, &body).await?;
    let second = call(&to, "POST", "/v1/commands", &host.token, &body).await?;
    assert_eq!(
        (first.status, second.status),
        (202, 202),
        "{first:?} {second:?}"
    );
    assert_eq!(first.body, second.body, "the replay is not byte-equal");
    assert_eq!(second.header("idempotent-replayed"), Some("true"));
    assert_eq!(first.header("idempotent-replayed"), None);
    let accepted = first.json()?;
    assert_eq!(accepted["command_id"], "c1");
    assert_eq!(accepted["revision"], 1);
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "1");
    // The host's own reconcile events at its start aside (ADR-019 decision 5).
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT count(*) FROM events WHERE kind NOT LIKE 'reconcile.%'"
        )?,
        "1"
    );
    // PauseRun's notice to the commander is a runtime notice (ADR-016 decision 5, ADR-018 decision 4, M2T04R-251).
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT json_extract(payload_json, '$.notice') FROM outbox"
        )?,
        "runtime"
    );
    let other = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "K", "r1", 0, "P'"),
    )
    .await?;
    assert_eq!(other.status, 409, "{other:?}");
    assert_eq!(other.json()?["code"], "KEY_REUSE");
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "1");
    // The host's own reconcile events at its start aside (ADR-019 decision 5).
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT count(*) FROM events WHERE kind NOT LIKE 'reconcile.%'"
        )?,
        "1"
    );
    host.shutdown().await;
    Ok(())
}

/// A COMMIT that fails as a full disk would is a retryable error that no subscriber sees, and the run is unchanged;
/// once the fault is off, a new command is 202 and each subscriber sees exactly one event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_036_04_failed_commit_is_retryable_and_reaches_no_subscriber() -> R {
    let dir = tempfile::tempdir()?;
    let full = Arc::new(FullDisk(AtomicBool::new(true)));
    let mut config = config(dir.path());
    config.store.faults = full.clone();
    let host = Host::start(config).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let tcp = To::Tcp(host.port);
    let sse = Subscriber::connect(tcp.clone(), &host.token, "/v1/events").await?;
    // The TUI's projection: a fold of the events it reads over the socket.
    let projection =
        Subscriber::connect(To::Unix(host.socket.clone()), &host.token, "/v1/events").await?;
    let before = call(&tcp, "GET", "/v1/runs/r1", &host.token, b"")
        .await?
        .json()?;
    let failed = call(
        &tcp,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "r1", 0, "full"),
    )
    .await?;
    assert_ne!(failed.status, 202, "{failed:?}");
    let error = failed.json()?;
    assert_eq!(error["retryable"], true, "{error}");
    assert_eq!(error["code"], "DB_FULL", "{error}");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(sse.count("r1", "run.pause_requested"), 0);
    assert_eq!(projection.count("r1", "run.pause_requested"), 0);
    let after = call(&tcp, "GET", "/v1/runs/r1", &host.token, b"")
        .await?
        .json()?;
    assert_eq!(
        (&after["state"], &after["revision"]),
        (&before["state"], &before["revision"])
    );
    full.0.store(false, Ordering::SeqCst);
    let applied = call(
        &tcp,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c2", "k2", "r1", 0, "room"),
    )
    .await?;
    assert_eq!(applied.status, 202, "{applied:?}");
    assert!(
        until(Duration::from_secs(5), || sse
            .count("r1", "run.pause_requested")
            == 1
            && projection.count("r1", "run.pause_requested") == 1)
        .await,
        "{:?} {:?}",
        sse.events(),
        projection.events()
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(sse.count("r1", "run.pause_requested"), 1);
    assert_eq!(projection.count("r1", "run.pause_requested"), 1);
    drop((sse, projection));
    host.shutdown().await;
    Ok(())
}

/// A commit that fails for another reason than a full disk or a lock (docs/09 fault matrix item 7: a file system
/// turned read-only under the host) is a non-retryable 503 whose message says the store's reason, since the host's
/// log may be on the same file system; nothing is written, and once writes work again a command is taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_store_failure_reaches_the_client_with_its_reason_and_writes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let failing = Arc::new(FailingWrites(AtomicBool::new(true)));
    let mut config = config(dir.path());
    config.store.faults = failing.clone();
    let host = Host::start(config).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let tcp = To::Tcp(host.port);
    let before = call(&tcp, "GET", "/v1/runs/r1", &host.token, b"")
        .await?
        .json()?;
    let failed = call(
        &tcp,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "r1", 0, "io"),
    )
    .await?;
    assert_eq!(failed.status, 503, "{failed:?}");
    let error = failed.json()?;
    assert_eq!(
        (&error["code"], &error["retryable"]),
        (&json!("UNPROCESSABLE"), &json!(false)),
        "{error}"
    );
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("disk I/O error")),
        "{error}"
    );
    let after = call(&tcp, "GET", "/v1/runs/r1", &host.token, b"")
        .await?
        .json()?;
    assert_eq!(
        (&after["state"], &after["revision"]),
        (&before["state"], &before["revision"])
    );
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    failing.0.store(false, Ordering::SeqCst);
    let applied = call(
        &tcp,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c2", "k2", "r1", 0, "io"),
    )
    .await?;
    assert_eq!(applied.status, 202, "{applied:?}");
    host.shutdown().await;
    Ok(())
}

/// A connection dropped after COMMIT and before the 202: the retry gets the first result, the command has one event,
/// another payload under the key is KEY_REUSE, and the key has one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_041_04_retry_after_disconnect_returns_first_result() -> R {
    let dir = tempfile::tempdir()?;
    let dropping = Arc::new(DropAfterCommit(AtomicBool::new(true)));
    let mut config = config(dir.path());
    config.hooks = dropping.clone();
    let host = Host::start(config).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let body = pause("c1", "K", "r1", 0, "X");
    let lost = send(&to, "POST", "/v1/commands", Some(&host.token), &[], &body).await?;
    assert!(lost.is_none(), "a response came: {lost:?}");
    // Before any retry: the first request committed (its command, result, event and the run's move are there).
    let stored_text = scalar(
        dir.path(),
        "SELECT result_json FROM commands WHERE idempotency_key = 'K'",
    )?;
    let stored: Value = serde_json::from_str(&stored_text)?;
    assert_eq!(
        (&stored["command_id"], &stored["revision"]),
        (&json!("c1"), &json!(1)),
        "{stored}"
    );
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT count(*) FROM events WHERE json_extract(payload_json, '$.command_id') = 'c1'"
        )?,
        "1"
    );
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT state || ' ' || revision FROM runs WHERE run_id = 'r1'"
        )?,
        "PAUSE_REQUESTED 1"
    );
    dropping.0.store(false, Ordering::SeqCst);
    let retry = call(&to, "POST", "/v1/commands", &host.token, &body).await?;
    assert_eq!(retry.status, 202, "{retry:?}");
    // The retry is the first result replayed, byte for byte.
    assert_eq!(retry.header("idempotent-replayed"), Some("true"));
    assert_eq!(String::from_utf8(retry.body.clone())?, stored_text);
    let retried = retry.json()?;
    assert_eq!(
        (&retried["command_id"], &retried["revision"]),
        (&stored["command_id"], &stored["revision"])
    );
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT count(*) FROM events WHERE json_extract(payload_json, '$.command_id') = 'c1'"
        )?,
        "1"
    );
    let reuse = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "K", "r1", 0, "Y"),
    )
    .await?;
    assert_eq!(reuse.status, 409, "{reuse:?}");
    assert_eq!(reuse.json()?["code"], "KEY_REUSE");
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT count(*) FROM commands WHERE idempotency_key = 'K'"
        )?,
        "1"
    );
    host.shutdown().await;
    Ok(())
}

/// Every connection has the required settings and the readers refuse writes; with an outside connection holding the
/// write lock, a command waits (202 when the lock goes within the busy timeout, 503 DB_BUSY after 5 to 6 s when it
/// does not) while reads answer within 500 ms. The host has nothing else to write (AC-062-01's given: a host just
/// started, the outside connection, two PauseRuns): its runs have no work, so a pause completes at once, and the
/// second hold begins only once the first run is PAUSED. A run pausing with work keeps the host's pause step taking
/// the write lock at each tick (docs/adr/ADR-021.md decision 7); the single writer takes its jobs in order, and a
/// command queued behind such a step, or behind the idle input sweep, still waits for the lock only until one busy
/// timeout after it was submitted (DC-FLK14b).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_062_01_settings_busy_writer_responsive_reads() -> R {
    busy_writer(Duration::ZERO).await
}

/// AC-062-01 with each command sent 250 ms after the outside connection took the lock, over one period of the host's
/// idle input sweep (200 ms), which then waits for the lock on the single writer ahead of the command (FLK-14-P1):
/// the command's DB_BUSY still comes 5 to 6 s after it was sent, its 202 within 5 s (DC-FLK14b: a write waits for
/// the lock at most busy_timeout from its submission, whatever is queued ahead of it).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_062_01_busy_answer_not_delayed_by_background_sweep() -> R {
    busy_writer(Duration::from_millis(250)).await
}

/// An outside connection's write lock (a `BEGIN IMMEDIATE` of a python3 of its own), held until [`OutsideLock::release`]
/// (a line on its stdin) and never on a wall clock of its own (DC-FLK14); dropped on any path, a failed assertion's
/// too, it is released and its child reaped (M3F-101, like `WriteLock` in tui_pty.rs).
struct OutsideLock(std::process::Child);

impl OutsideLock {
    fn take(db: &Path) -> R<OutsideLock> {
        let mut child = Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], isolation_level=None); \
                 c.execute('BEGIN IMMEDIATE'); print('locked', flush=True); sys.stdin.readline(); \
                 c.execute('COMMIT')",
            ])
            .arg(db)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        // Held before anything can fail, so its drop reaps the child on every path.
        let stdout = child.stdout.take();
        let lock = OutsideLock(child);
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(stdout.ok_or("no stdout")?),
            &mut line,
        )?;
        if line.trim() != "locked" {
            return Err(format!("the write lock was not taken: {line:?}").into());
        }
        Ok(lock)
    }

    /// Releases the lock: the connection commits and ends.
    fn release(&mut self) -> R {
        let stdin = self.0.stdin.as_mut().ok_or("released twice")?;
        std::io::Write::write_all(stdin, b"release\n")?;
        Ok(())
    }

    /// Waits for the connection's end (its stdin closed first): how it ended.
    fn end(mut self) -> R<std::process::ExitStatus> {
        drop(self.0.stdin.take());
        Ok(self.0.wait()?)
    }
}

impl Drop for OutsideLock {
    fn drop(&mut self) {
        // Its own child: released (it commits and ends), else killed; reaped either way.
        if let Some(mut stdin) = self.0.stdin.take() {
            let _ = std::io::Write::write_all(&mut stdin, b"release\n");
        }
        let end = Instant::now() + Duration::from_secs(5);
        while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The body of the AC-062-01 tests: each PauseRun is sent `delay` after the outside connection took the lock.
async fn busy_writer(delay: Duration) -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    python(
        &db(dir.path()),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.read().strip(); \
         c.executemany(\"INSERT INTO runs(run_id, project_id, state, mode, created_at) VALUES (?, ?, 'CREATED', 'AUTO', \
         '2026-11-06T00:00:00Z')\", [('r1', p), ('r2', p)]); c.commit(); c.close()",
        &host.project_id,
    )?;
    let diagnostics = host.diagnostics().await?;
    for pragmas in std::iter::once(&diagnostics.writer).chain(&diagnostics.readers) {
        assert_eq!(
            (
                pragmas.journal_mode.as_str(),
                pragmas.foreign_keys,
                pragmas.busy_timeout_ms,
                pragmas.synchronous
            ),
            ("wal", 1, 5000, 2),
            "{pragmas:?}"
        );
    }
    assert!(!diagnostics.readers.is_empty());
    assert!(diagnostics.readers_read_only, "a reader accepted a write");
    let to = To::Tcp(host.port);
    // The outside connection holds the write lock until the test releases it (a line on its stdin, or its stdin closed
    // when the test ends), never on a wall clock of its own: the 2 s hold ends 2 s after the command is sent, once the
    // command is seen still waiting; the 7 s hold ends once the test has the command's reply and 7 s have passed
    // (FLK-14: a hold timed from the lock let a command that reached SQLite over 2 s late find the lock gone).
    for (hold, run, expect_busy) in [(2, "r1", false), (7, "r2", true)] {
        let before = call(&to, "GET", &format!("/v1/runs/{run}"), &host.token, b"")
            .await?
            .json()?;
        let mut locker = OutsideLock::take(&db(dir.path()))?;
        tokio::time::sleep(delay).await;
        let started = Instant::now();
        let held_until = tokio::time::Instant::from_std(started) + Duration::from_secs(hold);
        let mut command = tokio::spawn({
            let to = to.clone();
            let token = host.token.clone();
            let body = pause(&format!("c-{run}"), &format!("k-{run}"), run, 0, "busy");
            async move { call(&to, "POST", "/v1/commands", &token, &body).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let read_at = Instant::now();
        let read = call(&to, "GET", &format!("/v1/runs/{run}"), &host.token, b"").await?;
        let read_took = read_at.elapsed();
        assert_eq!(read.status, 200);
        assert!(
            read_took <= Duration::from_millis(500),
            "GET took {read_took:?}"
        );
        let (reply, took) = if expect_busy {
            let reply = (&mut command).await??;
            let took = started.elapsed();
            tokio::time::sleep_until(held_until).await;
            locker.release()?;
            (reply, took)
        } else {
            tokio::time::sleep_until(held_until).await;
            if command.is_finished() {
                return Err(format!(
                    "the command did not wait for the lock: {:?}",
                    command.await?
                )
                .into());
            }
            locker.release()?;
            ((&mut command).await??, started.elapsed())
        };
        assert!(locker.end()?.success(), "the outside connection failed");
        if expect_busy {
            assert_eq!(reply.status, 503, "{reply:?} after {took:?}");
            let error = reply.json()?;
            assert_eq!(
                (&error["code"], &error["retryable"]),
                (&json!("DB_BUSY"), &json!(true))
            );
            assert!(
                took >= Duration::from_secs(5) && took <= Duration::from_secs(6),
                "503 after {took:?}"
            );
            let after = call(&to, "GET", &format!("/v1/runs/{run}"), &host.token, b"")
                .await?
                .json()?;
            assert_eq!(
                (&after["state"], &after["revision"]),
                (&before["state"], &before["revision"])
            );
        } else {
            assert_eq!(reply.status, 202, "{reply:?}");
            assert!(took <= Duration::from_secs(5), "202 after {took:?}");
        }
        // The host's pause step done (no work: PAUSED at once), nothing of it left to write. The host has no runner,
        // so no supervisor: nothing for a cursor to take in.
        if !expect_busy {
            let quiet = Quiet::new(run, Watermark::Unsupervised);
            let db = db(dir.path());
            tokio::task::block_in_place(|| {
                await_quiescent(&db, &quiet, Duration::from_secs(10), |s| {
                    s.run_state == "PAUSED"
                })
            })
            .map_err(|e| e.to_string())?;
        }
    }
    host.shutdown().await;
    Ok(())
}

/// With a writer queue of 8, 8 clients sending 500 state-changing commands each get 202 or a retryable error, never
/// SQLITE_BUSY; every 202 has exactly one event and its outbox row, and event seqs are unique and increasing.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn test_062_02_queue_8_under_4000_commands_loses_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let mut config = config(dir.path());
    config.store.queue = 8;
    let host = Host::start(config).await?;
    let runs: Vec<String> = (0..4000).map(|n| format!("run-{n}")).collect();
    seed_runs(&host, dir.path(), &runs)?;
    let to = To::Tcp(host.port);
    let mut clients = Vec::new();
    for client in 0..8 {
        let (to, token) = (to.clone(), host.token.clone());
        clients.push(tokio::spawn(async move {
            let mut accepted = Vec::new();
            let mut retryable = Vec::new();
            for n in 0..500 {
                let run = format!("run-{}", client * 500 + n);
                let id = format!("cmd-{client}-{n}");
                let reply = call(
                    &to,
                    "POST",
                    "/v1/commands",
                    &token,
                    &pause(&id, &id, &run, 0, "load"),
                )
                .await?;
                let text = String::from_utf8_lossy(&reply.body).into_owned();
                if text.contains("SQLITE_BUSY") {
                    return Err(format!("a client saw SQLITE_BUSY: {text}").into());
                }
                match reply.status {
                    202 => accepted.push(
                        json!({"id": id, "run": run, "body": text, "client": client, "n": n}),
                    ),
                    503 if reply.json()?["retryable"] == true => {
                        retryable.push(json!({"id": id, "run": run}))
                    }
                    other => return Err(format!("{id}: {other} {text}").into()),
                }
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((accepted, retryable))
        }));
    }
    let (mut accepted, mut retried) = (Vec::new(), Vec::new());
    for client in clients {
        let (ok, again) = client.await??;
        accepted.extend(ok);
        retried.extend(again);
    }
    assert_eq!(accepted.len() + retried.len(), 4000);
    // Each 202: its command row with the exact result returned, the run moved to that revision, one event and one
    // outbox row pointing at it. Each retryable answer: nothing written, the run unchanged. Seqs are unique, and the
    // commands one client sent one after another got increasing seqs (commit order is seq order, M2T12R-06).
    let check = "import sqlite3,sys,json; c=sqlite3.connect(sys.argv[1]); d=json.load(sys.stdin); \
                 cmd={r[0]: r[1:] for r in c.execute('SELECT command_id, run_id, result_json FROM commands')}; \
                 run={r[0]: r[1:] for r in c.execute('SELECT run_id, state, revision FROM runs')}; \
                 ev={}; [ev.setdefault(r[0], []).append(r[1]) for r in c.execute(\"SELECT json_extract(payload_json,'$.command_id'), seq FROM events\")]; \
                 ob={}; [ob.setdefault(r[0], []).append(r[1]) for r in c.execute(\"SELECT json_extract(payload_json,'$.command_id'), event_seq FROM outbox\")]; \
                 seqs=[r[0] for r in c.execute(\"SELECT seq FROM events WHERE kind NOT LIKE 'reconcile.%' ORDER BY rowid\")]; \
                 ok=d['accepted']; no=d['retried']; \
                 print(json.dumps({'commands': len(cmd), \
                   'missing_command': sum(1 for a in ok if a['id'] not in cmd), \
                   'result_differs': sum(1 for a in ok if a['id'] in cmd and (cmd[a['id']][0]!=a['run'] or cmd[a['id']][1]!=a['body'])), \
                   'run_not_moved': sum(1 for a in ok if tuple(run.get(a['run'], ())) != ('PAUSE_REQUESTED', json.loads(a['body'])['revision'])), \
                   'events_not_one': sum(1 for a in ok if len(ev.get(a['id'], []))!=1), \
                   'outbox_not_its_event': sum(1 for a in ok if ob.get(a['id'], []) != ev.get(a['id'], [None])), \
                   'retried_wrote': sum(1 for a in no if a['id'] in cmd or a['id'] in ev or tuple(run.get(a['run'], ())) != ('CREATED', 0)), \
                   'events': len(seqs), 'unique': len(set(seqs))==len(seqs), \
                   'client_order': all(all(x<y for x,y in zip(l, l[1:])) for l in [[ev[a['id']][0] for a in sorted((a for a in ok if a['client']==k and len(ev.get(a['id'], []))==1), key=lambda a: a['n'])] for k in range(8)])}))";
    let input = json!({"accepted": accepted, "retried": retried}).to_string();
    let summary: Value = serde_json::from_str(&python(&db(dir.path()), check, &input)?)?;
    assert_eq!(
        summary,
        json!({"commands": accepted.len(), "missing_command": 0, "result_differs": 0, "run_not_moved": 0,
               "events_not_one": 0, "outbox_not_its_event": 0, "retried_wrote": 0,
               "events": accepted.len(), "unique": true, "client_order": true})
    );
    host.shutdown().await;
    Ok(())
}

/// The location check refuses the network file systems of the fixture and passes ext4 and tmpfs; a host started on
/// such a location exits non-zero naming DB_ON_NETWORK_FS, with no database file made.
#[test]
fn test_062_04_network_fs_refused_and_no_db_files() -> R {
    let fixture = "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
                   2 1 0:61 / /p1 rw - nfs4 server:/a rw\n\
                   3 1 0:62 / /p2 rw - cifs //server/b rw\n\
                   4 1 0:63 / /p3 rw - fuse.sshfs user@server:/c rw\n\
                   5 1 8:2 / /p4 rw - ext4 /dev/sda2 rw\n\
                   6 1 0:64 / /p5 rw - tmpfs tmpfs rw\n";
    for (path, refused, fstype) in [
        ("/p1", true, "nfs4"),
        ("/p2", true, "cifs"),
        ("/p3", true, "fuse.sshfs"),
        ("/p4", false, "ext4"),
        ("/p5", false, "tmpfs"),
    ] {
        let checked = location::check(&Path::new(path).join(".hoh"), fixture);
        match checked {
            Err(found) => {
                assert!(refused, "{path} refused on {found}");
                assert_eq!(found, fstype);
                let e = PersistError::OnNetworkFs {
                    path: path.into(),
                    fstype: found,
                };
                assert_eq!(e.error_code(), Some(ErrorCode::DbOnNetworkFs));
                assert!(e.to_string().contains("DB_ON_NETWORK_FS"), "{e}");
            }
            Ok(found) => {
                assert!(!refused, "{path} passed");
                assert_eq!(found.as_deref(), Some(fstype));
            }
        }
    }
    // The host on /p1: the project directory is mounted from nfs4 in the fixture.
    let dir = tempfile::tempdir()?;
    let p1 = dir.path().canonicalize()?.join("p1");
    std::fs::create_dir(&p1)?;
    let mountinfo = dir.path().join("mountinfo");
    std::fs::write(
        &mountinfo,
        format!(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:61 / {} rw - nfs4 server:/a rw\n",
            p1.display()
        ),
    )?;
    let (code, stderr) = host_process(&p1, Some(&mountinfo), None)?;
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("DB_ON_NETWORK_FS"), "{stderr}");
    assert_eq!(db_files(&p1), Vec::<String>::new());
    Ok(())
}

/// On ext4 the self-test passes and commands are accepted; a self-test whose shared memory or checkpoint step fails
/// ends the host non-zero naming DB_WAL_UNSUPPORTED, with no formal database file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_062_06_wal_self_test_failure_refuses_start() -> R {
    let dir = tempfile::tempdir()?;
    // /p4 on ext4, as the Given says (the temporary directory may be tmpfs, M2T12R-07).
    let ext4 = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let p4 = ext4.path().canonicalize()?.join("p4");
    std::fs::create_dir(&p4)?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    assert_eq!(
        location::check(&p4, &mounts),
        Ok(Some("ext4".to_owned())),
        "{}",
        p4.display()
    );
    let host = Host::start(config(&p4)).await?;
    seed_runs(&host, &p4, &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let reply = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "r1", 0, "p4"),
    )
    .await?;
    assert_eq!(reply.status, 202, "{reply:?}");
    let run = call(&to, "GET", "/v1/runs/r1", &host.token, b"")
        .await?
        .json()?;
    assert_eq!(run["state"], "PAUSE_REQUESTED");
    host.shutdown().await;
    for (name, step) in [("p6", "shared-memory"), ("p7", "checkpoint")] {
        let project = dir.path().join(name);
        std::fs::create_dir(&project)?;
        let (code, stderr) = host_process(&project, None, Some(step))?;
        assert_ne!(code, 0, "{name}: {stderr}");
        assert!(stderr.contains("DB_WAL_UNSUPPORTED"), "{name}: {stderr}");
        assert_eq!(db_files(&project), Vec::<String>::new(), "{name}");
        // Nothing was served: no socket, no host.json.
        assert!(!project.join(".hoh/host.sock").exists(), "{name}");
        assert!(!project.join(".hoh/host.json").exists(), "{name}");
    }
    Ok(())
}

/// The fault hook traits and the one product implementation each may have.
const HOOKS: [(&str, &str); 3] = [
    ("FaultHooks", "NoFaults"),
    ("HostHooks", "NoHostFaults"),
    ("ProbeBehaviour", "NormalProbe"),
];

/// Violations of the hook rule in one product source file: an implementation of a hook trait other than its
/// product type, or the product type with a body (it must use the no-op defaults). Inline `#[cfg(test)]` modules are
/// test code and skipped.
fn hook_violations(source: &str) -> Vec<String> {
    let mut product = String::new();
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() == "#[cfg(test)]"
            && lines
                .peek()
                .is_some_and(|next| next.trim_start().starts_with("mod "))
        {
            // The test module runs to the end of the file (the convention of this workspace).
            break;
        }
        product.push_str(line);
        product.push('\n');
    }
    let mut violations = Vec::new();
    for (hook, only) in HOOKS {
        let needle = format!("impl {hook} for ");
        let mut rest = product.as_str();
        while let Some(at) = rest.find(&needle) {
            let after = &rest[at + needle.len()..];
            let ty: String = after
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let body = after[ty.len()..].trim_start();
            if ty != only {
                violations.push(format!("impl {hook} for {ty}"));
            } else if !body.starts_with("{}") {
                violations.push(format!("impl {hook} for {ty} has a body"));
            }
            rest = after;
        }
    }
    violations
}

/// Every product source file of the workspace, without unit-test files.
fn product_sources() -> R<Vec<PathBuf>> {
    product_sources_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
}

/// [`product_sources`] of the workspace whose `crates/` directory is `crates` (a fixture tree in the guard's own test).
fn product_sources_in(crates: &Path) -> R<Vec<PathBuf>> {
    let mut found = Vec::new();
    for krate in ["hoh-core", "hoh-agents", "hoh-app"] {
        // Test code is left out by the guards' one classifier (CR-058).
        found.extend(common::source_tree::product_files(
            &crates.join(krate).join("src"),
        )?);
    }
    Ok(found)
}

/// The hook rule's violations, each as `path: violation`, and how often each hook's product type is implemented with
/// no body.
type HookFindings = (Vec<String>, std::collections::BTreeMap<&'static str, usize>);

/// [`HookFindings`] of the product source files `files`.
fn hook_guard(files: &[PathBuf]) -> R<HookFindings> {
    let mut seen = std::collections::BTreeMap::new();
    let mut violations = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(path)?;
        for v in hook_violations(&source) {
            violations.push(format!("{}: {v}", path.display()));
        }
        for (hook, only) in HOOKS {
            if source.contains(&format!("impl {hook} for {only} {{}}")) {
                *seen.entry(hook).or_insert(0) += 1;
            }
        }
    }
    Ok((violations, seen))
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guard judges a file by how its parent declares it.
/// The same file implementing a fault hook with another type is a violation as a product module (`pub mod x;`) and not
/// as a test module (`#[cfg(test)] mod x;`), whose file is compiled only into test builds.
#[test]
fn guard_testmod_hook_guard_leaves_a_test_module_file_out() -> R {
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = common::source_tree::declared_tree(
            dir.path(),
            "hoh-app/src/host/x.rs",
            declared,
            "impl HostHooks for Sneaky {}\n",
        )?;
        let (violations, _) = hook_guard(&product_sources_in(&crates)?)?;
        assert_eq!(
            violations
                .iter()
                .any(|v| v.ends_with("host/x.rs: impl HostHooks for Sneaky")),
            product,
            "declared `{declared}`: {violations:?}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`product_sources_in`] returns the classifier's error, naming the file, when
/// a module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product
/// files over this walker's roots (hoh-core, hoh-agents, hoh-app).
#[test]
fn guard_testmod_hook_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let crates = common::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-core/src/w.rs", "pub fn f() {}\n"),
        ],
    )?;
    let err = product_sources_in(&crates).unwrap_err().to_string();
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut got = product_sources_in(&crates)?;
    got.sort();
    let mut expect = Vec::new();
    for krate in ["hoh-core", "hoh-agents", "hoh-app"] {
        expect.extend(common::source_tree::product_files(
            &crates.join(krate).join("src"),
        )?);
    }
    expect.sort();
    assert_eq!(
        got, expect,
        "the hook walker reads a different set than the classifier"
    );
    Ok(())
}

/// The product implements each fault hook only with its no-op type, which keeps the trait's no-op defaults: every
/// implementation that makes a fault is in a test target (CR-006 F2, F4).
#[test]
fn only_the_no_op_fault_hooks_are_in_product_code() -> R {
    let (violations, seen) = hook_guard(&product_sources()?)?;
    assert_eq!(violations, Vec::<String>::new());
    assert_eq!(
        seen,
        HOOKS
            .iter()
            .map(|(hook, _)| (*hook, 1))
            .collect::<std::collections::BTreeMap<_, _>>(),
        "each hook has its product type exactly once"
    );
    // The scan itself: a no-op type with a body, another type, and test modules.
    assert_eq!(
        hook_violations(
            "impl FaultHooks for NoFaults {\n    fn before_commit(&self) -> R { Err(x) }\n}\n"
        ),
        vec!["impl FaultHooks for NoFaults has a body".to_owned()]
    );
    assert_eq!(
        hook_violations("impl HostHooks for Sneaky {}\n"),
        vec!["impl HostHooks for Sneaky".to_owned()]
    );
    assert_eq!(
        hook_violations(
            "impl ProbeBehaviour for NormalProbe {}\n#[cfg(test)]\nmod tests {\n    impl ProbeBehaviour for Stale {}\n}\n"
        ),
        Vec::<String>::new()
    );
    Ok(())
}

/// The product's hooks do nothing when called: commits and every self-test step go ahead, the response is sent.
#[test]
fn the_product_hooks_do_nothing() {
    use hoh_app::host::NoHostFaults;
    use hoh_core::persistence::NoFaults;
    assert!(NoFaults.before_commit().is_ok());
    for step in [
        Step::Open,
        Step::EnableWal,
        Step::Write,
        Step::SharedMemory,
        Step::Locking,
        Step::Checkpoint,
    ] {
        assert_eq!(NoFaults.before_wal_step(step), Ok(()), "{step:?}");
    }
    // The steps of a compat manifest's replacement (docs/adr/ADR-030.md decision 10, M2T15R-04): each goes ahead.
    {
        use hoh_core::compat_manifest::Step;
        for step in [Step::Written, Step::Synced, Step::Renamed] {
            assert!(NoFaults.manifest_at(step).is_ok(), "{step:?}");
        }
    }
    let answered = std::panic::catch_unwind(|| NoHostFaults.after_commit());
    assert!(answered.is_ok());
    // The points of M2-T05 (ADR-019 decisions 1, 8, 10): every one returns and does nothing (M2T05R-58).
    use hoh_app::host::RunnerPoint;
    use hoh_core::persistence::WritePoint;
    let points = std::panic::catch_unwind(|| {
        for point in [
            WritePoint::Begun,
            WritePoint::StateWritten,
            WritePoint::EventsWritten,
            WritePoint::OutboxWritten,
            WritePoint::Committed,
        ] {
            NoFaults.at("Commit", point);
        }
        for point in [
            RunnerPoint::BeforeSend,
            RunnerPoint::AfterSend,
            RunnerPoint::AfterAck,
            RunnerPoint::AfterSpawn,
            RunnerPoint::AfterEffectStarted,
            RunnerPoint::AfterEffectCommitted,
        ] {
            NoHostFaults.runner(point);
        }
        NoHostFaults.announced();
    });
    assert!(points.is_ok());
    // What a product configuration carries: no runner (no executor before M2-T07), the observer that confirms
    // nothing, the MonotonicClock (anchored at the system time).
    let config = HostConfig::new(Path::new("/project"));
    assert_eq!(format!("{:?}", config.hooks), "NoHostFaults");
    assert_eq!(format!("{:?}", config.store.faults), "NoFaults");
    assert!(config.runner.is_none());
    assert_eq!(format!("{:?}", config.reconcile.observer), "NoObserver");
    let now = std::time::SystemTime::now();
    let clock = config.clock.0.now();
    assert!(clock.duration_since(now).unwrap_or_default() < Duration::from_secs(5));
    assert!(now.duration_since(clock).unwrap_or_default() < Duration::from_secs(5));
}

/// The openapi schema at `pointer` (a response body), with its references made local: protocol `$defs` and the
/// components it uses are copied in, so the product's validator checks it as one document.
fn openapi_schema(pointer: &str) -> R<hoh_core::schema::Schema> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
    let openapi: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("openapi.json"))?)?;
    let protocol: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("protocol.schema.json"))?)?;
    let schema = openapi
        .pointer(pointer)
        .ok_or(format!("no {pointer}"))?
        .clone();
    let mut defs = protocol["$defs"]
        .as_object()
        .cloned()
        .ok_or("no protocol $defs")?;
    for (name, value) in openapi["components"]["schemas"]
        .as_object()
        .ok_or("no components")?
    {
        defs.insert(format!("Api{name}"), value.clone());
    }
    let mut document = schema;
    document["$defs"] = Value::Object(defs);
    let text = document
        .to_string()
        .replace("./protocol.schema.json#/$defs/", "#/$defs/")
        .replace("#/components/schemas/", "#/$defs/Api");
    Ok(hoh_core::schema::Schema::new(serde_json::from_str(&text)?)?)
}

fn conforms(schema: &hoh_core::schema::Schema, body: &Value) -> R {
    schema
        .validate(body)
        .map_err(|violations| format!("{body} violates the contract: {violations:?}").into())
}

/// submitCommand and getRun answer as openapi says: 202 bodies, a replay's header, and Error bodies for 400, 409,
/// 422 and 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_and_runs_follow_the_openapi_contract() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let accepted = openapi_schema(
        "/paths/~1v1~1commands/post/responses/202/content/application~1json/schema",
    )?;
    let error = openapi_schema("/components/schemas/Error")?;
    let run = openapi_schema(
        "/paths/~1v1~1runs~1{run_id}/get/responses/200/content/application~1json/schema",
    )?;
    let body = pause("c1", "k1", "r1", 0, "contract");
    let first = call(&to, "POST", "/v1/commands", &host.token, &body).await?;
    assert_eq!(first.status, 202);
    assert_eq!(first.header("content-type"), Some("application/json"));
    conforms(&accepted, &first.json()?)?;
    let replay = call(&to, "POST", "/v1/commands", &host.token, &body).await?;
    assert_eq!(
        (replay.status, replay.header("idempotent-replayed")),
        (202, Some("true"))
    );
    conforms(&accepted, &replay.json()?)?;
    for (request, status, code) in [
        (b"not json".to_vec(), 400, "BAD_REQUEST"),
        (br#"{"schema_version":"1.0"}"#.to_vec(), 400, "BAD_REQUEST"),
        (pause("c1", "k1", "r1", 0, "other"), 409, "KEY_REUSE"),
        (pause("c2", "k2", "r1", 0, "stale"), 409, "STALE_REVISION"),
        (pause("c3", "k3", "missing", 0, "none"), 409, "RUN_NOT_FOUND"),
        // A run not paused does not resume (ADR-021 decision 7).
        (
            json!({"schema_version": "1.0", "command_id": "c6", "idempotency_key": "k6", "expected_revision": 1,
                   "kind": "ResumeRun", "run_id": "r1", "payload": {"reason": "later"}})
            .to_string()
            .into_bytes(),
            409,
            "ILLEGAL_TRANSITION",
        ),
    ] {
        let reply = call(&to, "POST", "/v1/commands", &host.token, &request).await?;
        assert_eq!(reply.status, status, "{reply:?}");
        let body = reply.json()?;
        conforms(&error, &body)?;
        assert_eq!(body["code"], code, "{body}");
    }
    let stale = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c5", "k5", "r1", 0, "stale"),
    )
    .await?
    .json()?;
    assert_eq!(stale["current_revision"], 1, "{stale}");
    let got = call(&to, "GET", "/v1/runs/r1", &host.token, b"").await?;
    assert_eq!(got.status, 200);
    let got = got.json()?;
    conforms(&run, &got)?;
    assert_eq!(
        (&got["state"], &got["revision"]),
        (&json!("PAUSE_REQUESTED"), &json!(1))
    );
    let missing = call(&to, "GET", "/v1/runs/missing", &host.token, b"").await?;
    assert_eq!(missing.status, 404);
    let missing = missing.json()?;
    conforms(&error, &missing)?;
    assert_eq!(missing["code"], "RUN_NOT_FOUND");
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "1");
    let mode = json!({"schema_version": "1.0", "command_id": "c4", "idempotency_key": "k4", "expected_revision": 1,
        "kind": "SetMode", "run_id": "r1", "payload": {"mode": "PLAN"}}).to_string().into_bytes();
    let changed = call(&to, "POST", "/v1/commands", &host.token, &mode).await?;
    assert_eq!(changed.status, 202, "{changed:?}");
    conforms(&accepted, &changed.json()?)?;
    assert_eq!(
        scalar(dir.path(), "SELECT mode FROM runs WHERE run_id = 'r1'")?,
        "PLAN"
    );
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "2");
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mode_cycle_is_frozen_in_the_run_snapshot() -> R {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join(".hoh"))?;
    std::fs::write(
        dir.path().join(hoh_core::config::FILE),
        "config_version = \"1.0\"\n[ui]\nmode_cycle = [\"PLAN\", \"AUTO\"]\n",
    )?;
    let host = Host::start(config(dir.path())).await?;
    let request = json!({"schema_version":"1.0", "command_id":"cycle-start", "idempotency_key":"cycle-start",
        "expected_revision":0, "kind":"StartRun", "run_id":null, "payload":{"goal":"snapshot", "mode":"PLAN", "interactive":true}}).to_string().into_bytes();
    let accepted = call(
        &To::Tcp(host.port),
        "POST",
        "/v1/commands",
        &host.token,
        &request,
    )
    .await?;
    assert_eq!(accepted.status, 202, "{accepted:?}");
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT json_extract(config_snapshot_json, '$.ui.mode_cycle') FROM runs"
        )?,
        "[\"PLAN\",\"AUTO\"]"
    );
    std::fs::write(
        dir.path().join(hoh_core::config::FILE),
        "config_version = \"1.0\"\n",
    )?;
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT json_extract(config_snapshot_json, '$.ui.mode_cycle') FROM runs"
        )?,
        "[\"PLAN\",\"AUTO\"]"
    );
    host.shutdown().await;
    Ok(())
}

/// A ResumeRun refused answers 409 ILLEGAL_TRANSITION whose `details` name the run's state and, in a stop state, what of
/// its stop still holds (docs/adr/ADR-031.md decision 16; the client reads `details.state` and `details.stop`, never
/// the message): INCOMPLETE with its iterations used up names `stop`, WAITING_EXTERNAL with a retry to come its
/// earliest `next_retry_at`, BLOCKED its `reasons`; a run in no stop state only its `state`. The body is openapi's
/// Error with the run's revision; no command is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_resume_names_the_runs_state_and_what_of_its_stop_still_holds() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let to = To::Tcp(host.port);
    let error = openapi_schema("/components/schemas/Error")?;
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.stdin.read()); c.commit(); \
                  c.close()";
    let project = &host.project_id;
    python(
        &db(dir.path()),
        script,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s-seed', '{project}', printf('%064d', 7), 1);
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, resume_state, blocked_reason,
               blocked_reasons_json, created_at) VALUES
               ('r-inc', '{project}', 's-seed', 'INCOMPLETE', 'AUTO', 2, 'RUNNING', NULL, '[]', '2026-11-06T00:00:00Z'),
               ('r-wait', '{project}', 's-seed', 'WAITING_EXTERNAL', 'AUTO', 3, 'RUNNING', NULL, '[]',
                '2026-11-06T00:00:00Z'),
               ('r-blk', '{project}', 's-seed', 'BLOCKED', 'AUTO', 4, 'RUNNING', 'BLOCKED_AUTH', '[\"BLOCKED_AUTH\"]',
                '2026-11-06T00:00:00Z'),
               ('r-run', '{project}', 's-seed', 'RUNNING', 'AUTO', 5, NULL, NULL, '[]', '2026-11-06T00:00:00Z');
             INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, used_value) VALUES
               ('run', 'r-inc', 'iterations', 3, 3);
             INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate, next_retry_at)
               VALUES ('r-wait/t', 'r-wait', 's-seed', 'READY', 1, 'developer', 1, 1, '2099-01-01T00:00:00Z');"
        ),
    )?;
    for (run, revision, details) in [
        (
            "r-inc",
            2,
            json!({"state": "INCOMPLETE", "stop": "max_iterations"}),
        ),
        (
            "r-wait",
            3,
            json!({"state": "WAITING_EXTERNAL", "next_retry_at": "2099-01-01T00:00:00Z"}),
        ),
        (
            "r-blk",
            4,
            json!({"state": "BLOCKED", "reasons": ["BLOCKED_AUTH"]}),
        ),
        ("r-run", 5, json!({"state": "RUNNING"})),
    ] {
        let body = json!({"schema_version": "1.0", "command_id": format!("c-{run}"),
                          "idempotency_key": format!("k-{run}"), "expected_revision": revision,
                          "kind": "ResumeRun", "run_id": run, "payload": {"reason": "later"}})
        .to_string();
        let reply = call(&to, "POST", "/v1/commands", &host.token, body.as_bytes()).await?;
        assert_eq!(reply.status, 409, "{run}: {reply:?}");
        let body = reply.json()?;
        conforms(&error, &body)?;
        assert_eq!(
            (&body["code"], &body["current_revision"], &body["details"]),
            (&json!("ILLEGAL_TRANSITION"), &json!(revision), &details),
            "{run}: {body}"
        );
    }
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    host.shutdown().await;
    Ok(())
}

/// The host takes SendInput and AnswerQuestion (docs/adr/ADR-031.md decisions 6, 7 and 9): getRun lists the run's open
/// questions (`projection.questions`); an answer naming another choice is 400 BAD_REQUEST, one naming no open question
/// 409 ILLEGAL_TRANSITION without `details.state` (the client's 1), any input to an ended run 409 ILLEGAL_TRANSITION with
/// `details.state` (the client's 64), nothing stored for any; an accepted answer is 202 with the run's new revision, its
/// acceptance event naming its command and the question, the question gone from getRun.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inputs_and_answers_are_accepted_and_refused_as_the_contract_says() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let to = To::Tcp(host.port);
    let error = openapi_schema("/components/schemas/Error")?;
    let accepted = openapi_schema(
        "/paths/~1v1~1commands/post/responses/202/content/application~1json/schema",
    )?;
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.stdin.read()); c.commit(); \
                  c.close()";
    let project = &host.project_id;
    python(
        &db(dir.path()),
        script,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s-seed', '{project}', printf('%064d', 7), 1);
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, resume_state, blocked_reason,
               blocked_reasons_json, created_at) VALUES
               ('r-q', '{project}', 's-seed', 'BLOCKED', 'AUTO', 4, 'SPECIFYING', 'NEED_DECISION', '[\"NEED_DECISION\"]',
                '2026-11-06T00:00:00Z'),
               ('r-done', '{project}', 's-seed', 'COMPLETED', 'AUTO', 5, NULL, NULL, '[]', '2026-11-06T00:00:00Z');
             INSERT INTO decisions(decision_id, run_id, role_epoch, expected_revision, payload_json, state) VALUES
               ('D1', 'r-q', 1, 3, '{{\"kind\": \"request_user_decision\", \"question_id\": \"q\",
                 \"question\": \"选哪个方案？\", \"choices\": [{{\"choice_id\": \"a\", \"label\": \"方案A\"}}],
                 \"requires_user\": true}}', 'PROPOSED');
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('{project}', 'r-q/blocker/0', 'r-q', 'run.blocker_claimed', '{{\"reason\": \"NEED_DECISION\",
                 \"source\": \"commander:D1\", \"open\": [[\"commander:D1\", \"NEED_DECISION\"]], \"n\": 0}}',
                '2026-11-06T00:00:00Z');"
        ),
    )?;
    let got = call(&to, "GET", "/v1/runs/r-q", &host.token, b"")
        .await?
        .json()?;
    assert_eq!(
        got["projection"]["questions"],
        json!([{"question_id": "D1", "source": "commander", "task_id": null, "subject": null, "reason": null,
            "refusal": false, "round_id": null, "round_root": null, "join_id": null, "candidate_id": null,
            "current_round": null, "candidate_state": null, "text": "选哪个方案？",
            "choices": [{"choice_id": "a", "label": "方案A"}], "default": null}]),
        "{got}"
    );
    let command = |id: &str, run: &str, revision: i64, kind: &str, payload: Value| {
        json!({"schema_version": "1.0", "command_id": id, "idempotency_key": format!("k-{id}"),
               "expected_revision": revision, "kind": kind, "run_id": run, "payload": payload})
        .to_string()
    };
    for (body, status, code, state) in [
        (
            command(
                "c1",
                "r-q",
                4,
                "AnswerQuestion",
                json!({"question_id": "D1", "answer": "x", "choice_id": "z"}),
            ),
            400,
            "BAD_REQUEST",
            None,
        ),
        (
            command(
                "c2",
                "r-q",
                4,
                "AnswerQuestion",
                json!({"question_id": "nope", "answer": "x"}),
            ),
            409,
            "ILLEGAL_TRANSITION",
            None,
        ),
        (
            command(
                "c3",
                "r-done",
                5,
                "SendInput",
                json!({"text": "x", "target_role": null, "input_kind": "REPLY"}),
            ),
            409,
            "ILLEGAL_TRANSITION",
            Some("COMPLETED"),
        ),
        (
            command(
                "c4",
                "r-done",
                5,
                "AnswerQuestion",
                json!({"question_id": "D1", "answer": "x"}),
            ),
            409,
            "ILLEGAL_TRANSITION",
            Some("COMPLETED"),
        ),
    ] {
        let reply = call(&to, "POST", "/v1/commands", &host.token, body.as_bytes()).await?;
        assert_eq!(reply.status, status, "{body}: {reply:?}");
        let refused = reply.json()?;
        conforms(&error, &refused)?;
        assert_eq!(refused["code"], code, "{refused}");
        assert_eq!(refused["details"]["state"].as_str(), state, "{refused}");
    }
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    let reply = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        command(
            "c5",
            "r-q",
            4,
            "AnswerQuestion",
            json!({"question_id": "D1", "answer": "方案A"}),
        )
        .as_bytes(),
    )
    .await?;
    assert_eq!(reply.status, 202, "{reply:?}");
    let body = reply.json()?;
    conforms(&accepted, &body)?;
    assert_eq!(body["revision"], 5);
    assert_eq!(
        scalar(
            dir.path(),
            "SELECT json_object('command_id', json_extract(payload_json, '$.command_id'), 'question_id', \
             json_extract(payload_json, '$.question_id')) FROM events WHERE kind = 'question.answer_accepted'"
        )?,
        r#"{"command_id":"c5","question_id":"D1"}"#
    );
    let got = call(&to, "GET", "/v1/runs/r-q", &host.token, b"")
        .await?
        .json()?;
    assert_eq!(got["projection"]["questions"], json!([]), "{got}");
    assert_eq!(got["state"], "SPECIFYING", "{got}");
    host.shutdown().await;
    Ok(())
}

/// W13 through the host (docs/adr/ADR-031.md decisions 1, 6 and 8): StartRun in a project with no approved
/// specification is 202 at revision 1, the run BLOCKED and getRun's `projection.questions` its one question
/// runtime:no_spec (run-level, adopt/draft per CR-026, with adopt its default); AnswerQuestion adopt while there is still none is
/// 202 at the next revision, the run BLOCKED and the question still listed; once a specification is approved, adopt
/// again: 202 at the next revision, the run CREATED on it and no question left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_without_a_spec_lists_its_no_spec_question_and_its_adopt_answer_takes_one_approved_since()
-> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let to = To::Tcp(host.port);
    let accepted = openapi_schema(
        "/paths/~1v1~1commands/post/responses/202/content/application~1json/schema",
    )?;
    let post = |body: Value| {
        let to = &to;
        let token = host.token.clone();
        async move {
            let reply = call(
                to,
                "POST",
                "/v1/commands",
                &token,
                body.to_string().as_bytes(),
            )
            .await?;
            R::Ok((reply.status, reply.json()?))
        }
    };
    let (status, started) = post(json!({"schema_version": "1.0", "command_id": "c-start",
        "idempotency_key": "k-start", "expected_revision": 0, "kind": "StartRun", "run_id": null,
        "payload": {"goal": "没有规格", "mode": "AUTO", "interactive": false}}))
    .await?;
    assert_eq!(status, 202, "{started}");
    conforms(&accepted, &started)?;
    assert_eq!(started["revision"], 1);
    let run = started["run_id"].as_str().ok_or("no run_id")?.to_owned();
    let get = || async {
        call(&to, "GET", &format!("/v1/runs/{run}"), &host.token, b"")
            .await?
            .json()
    };
    let got = get().await?;
    assert_eq!(got["state"], "BLOCKED", "{got}");
    let questions = got["projection"]["questions"].clone();
    let [question] = questions.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err(format!("not one question: {got}").into());
    };
    assert_eq!(
        (
            &question["source"],
            &question["subject"],
            &question["reason"],
            &question["choices"],
            &question["default"]
        ),
        (
            &json!("runtime"),
            &json!("run"),
            &json!("no_spec"),
            &json!([
                {"choice_id": "adopt", "label": "采用项目已批准的规格"},
                {"choice_id": "draft", "label": "由 Plan 起草规格并请我批准"}
            ]),
            &json!("adopt")
        ),
        "{got}"
    );
    let question_id = question["question_id"]
        .as_str()
        .ok_or("no question_id")?
        .to_owned();
    let answer = |id: &str, revision: i64| {
        json!({"schema_version": "1.0", "command_id": id, "idempotency_key": format!("k-{id}"),
            "expected_revision": revision, "kind": "AnswerQuestion", "run_id": run,
            "payload": {"question_id": question_id, "answer": "adopt"}})
    };
    let (status, body) = post(answer("c-a1", 1)).await?;
    assert_eq!((status, &body["revision"]), (202, &json!(2)), "{body}");
    let got = get().await?;
    assert_eq!(got["state"], "BLOCKED", "{got}");
    assert_eq!(
        got["projection"]["questions"].as_array().map(Vec::len),
        Some(1),
        "{got}"
    );
    python(
        &db(dir.path()),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.stdin.read()); c.commit(); c.close()",
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', '{}', printf('%064d', 1), 1);",
            host.project_id
        ),
    )?;
    let (status, body) = post(answer("c-a2", 2)).await?;
    assert_eq!((status, &body["revision"]), (202, &json!(3)), "{body}");
    let got = get().await?;
    assert_eq!(
        (&got["state"], &got["revision"]),
        (&json!("CREATED"), &json!(3)),
        "{got}"
    );
    assert_eq!(got["projection"]["questions"], json!([]), "{got}");
    assert_eq!(
        scalar(
            dir.path(),
            &format!("SELECT spec_id FROM runs WHERE run_id = '{run}'")
        )?,
        "s1"
    );
    host.shutdown().await;
    Ok(())
}

/// Every route refuses a request without the token, on the port one whose Host is not the bound loopback address or
/// whose Origin is elsewhere, and on the socket one with any Origin, with 403 FORBIDDEN; `/healthz` needs no token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_are_checked_before_anything_else() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let tcp = To::Tcp(host.port);
    let unix = To::Unix(host.socket.clone());
    let error = openapi_schema("/components/schemas/Error")?;
    let body = pause("c1", "k1", "r1", 0, "forbidden");
    let rebound = format!("evil.example:{}", host.port);
    let elsewhere = "http://evil.example";
    let wrong = "0".repeat(64);
    for (to, token, extra, method, path, payload) in [
        (&tcp, None, vec![], "POST", "/v1/commands", body.as_slice()),
        (
            &tcp,
            Some(wrong.as_str()),
            vec![],
            "GET",
            "/v1/runs/r1",
            b"".as_slice(),
        ),
        (
            &tcp,
            Some(host.token.as_str()),
            vec![("Origin", elsewhere)],
            "POST",
            "/v1/commands",
            body.as_slice(),
        ),
        (&unix, None, vec![], "GET", "/v1/events", b"".as_slice()),
        (
            &unix,
            Some(host.token.as_str()),
            vec![("Origin", elsewhere)],
            "GET",
            "/v1/runs/r1",
            b"".as_slice(),
        ),
    ] {
        let reply = send(to, method, path, token, &extra, payload)
            .await?
            .ok_or("no response")?;
        assert_eq!(reply.status, 403, "{method} {path} {extra:?}: {reply:?}");
        let body = reply.json()?;
        conforms(&error, &body)?;
        assert_eq!(body["code"], "FORBIDDEN");
    }
    // A request naming another Host (DNS rebinding): refused before its token is looked at.
    let rebinding = format!(
        "GET /v1/runs/r1 HTTP/1.1\r\nHost: {rebound}\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",
        host.token
    );
    let raw = exchange(
        tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?,
        rebinding.into_bytes(),
    )
    .await?;
    let reply = parse(&raw)?.ok_or("no response")?;
    assert_eq!(reply.status, 403, "{reply:?}");
    conforms(&error, &reply.json()?)?;
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    for to in [&tcp, &unix] {
        let health = send(to, "GET", "/healthz", None, &[], b"")
            .await?
            .ok_or("no response")?;
        assert_eq!(health.status, 200, "{health:?}");
    }
    host.shutdown().await;
    Ok(())
}

/// Run `ra` on specification `s-acc` (REQ-1 with AC-1-01 and AC-1-02, its task `ra/t`), its candidate C1 frozen first
/// and REJECTED with a FAIL row of AC-1-01, then C2 VERIFYING without rows; three Issues on C1, `i1` materialised
/// RESOLVED with nothing that resolves it. Test code: the product never writes outside persistence.
fn seed_acceptance(host: &Host, project: &Path) -> R<(String, String)> {
    let (c1, c2) = (
        format!("CAND-{}", "1".repeat(64)),
        format!("CAND-{}", "2".repeat(64)),
    );
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.readline().strip(); \
                  c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()";
    let sql = format!(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s-acc', :p, printf('%064d', 9), 1);
         INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES
           ('ra', :p, 's-acc', 'RUNNING', 'AUTO', '2026-11-13T00:00:00Z');
         INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-1', 's-acc', 'r', 1);
         INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES
           ('AC-1-01', 'REQ-1', 's-acc', 'a', 'unit'), ('AC-1-02', 'REQ-1', 's-acc', 'b', 'unit');
         INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
           ('ra/t', 'ra', 's-acc', 'VERIFYING', 1, 'developer', 1, 1);
         INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('ra/t', 'REQ-1', 's-acc');
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at) VALUES
           ('ra/a', 'ra/t', 'SETTLED', 1, 1, 1, '2026-11-13T00:00:00Z');
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256,
           test_plan_sha256, source_path, state, created_at) VALUES
           ('{c1}', 'ra', printf('%040d', 1), printf('%040d', 1), printf('%064d', 9), printf('%064d', 2),
            printf('%064d', 3), 'c1.json', 'REJECTED', '2026-11-13T00:00:00Z'),
           ('{c2}', 'ra', printf('%040d', 2), printf('%040d', 2), printf('%064d', 9), printf('%064d', 2),
            printf('%064d', 3), 'c2.json', 'VERIFYING', '2026-11-13T00:00:00Z');
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           (:p, 'ra/f1', 'ra', 'candidate.frozen', json_object('candidate_id', '{c1}', 'superseded', json('[]')),
            '2026-11-13T00:00:00Z'),
           (:p, 'ra/f2', 'ra', 'candidate.frozen', json_object('candidate_id', '{c2}', 'superseded', json('[]')),
            '2026-11-13T00:00:00Z');
         INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) VALUES ('ra/art', printf('%064d', 5), 'e', 1, 'x');
         INSERT INTO evidence(evidence_id, candidate_id, attempt_id, artifact_id, check_id, kind, outcome, mode,
           created_at) VALUES ('ra/ev', '{c1}', 'ra/a', 'ra/art', 'unit', 'check', 'FAIL', 'product',
           '2026-11-13T00:00:00Z');
         INSERT INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason) VALUES
           ('AC-1-01', 's-acc', '{c1}', 'ra/ev', 'FAIL', 'TEST-001-01 in check unit');
         INSERT INTO issues(issue_id, run_id, candidate_id, fingerprint, severity, state, description) VALUES
           ('i1', 'ra', '{c1}', printf('%064d', 11), 'high', 'RESOLVED', 'first'),
           ('i2', 'ra', '{c1}', printf('%064d', 12), 'low', 'OPEN', 'second'),
           ('i3', 'ra', '{c1}', printf('%064d', 13), 'medium', 'OPEN', 'third');"
    );
    python(&db(project), script, &format!("{}\n{sql}", host.project_id))?;
    Ok((c1, c2))
}

/// listAcceptance and listIssues answer as openapi says (docs/adr/ADR-029.md decision 5; M2-T12: the endpoints M2
/// uses have contract tests): Pages of each candidate's in-scope ACs, the latest candidate first, and of the run's
/// Issues, newest first, each state evaluated now (i1's RESOLVED column, nothing resolving it: REOPENED), paged by
/// limit and cursor; getRun's projection has the acceptance summary; a run that does not exist is 404 RUN_NOT_FOUND
/// and a limit or cursor that cannot be read 404 BAD_REQUEST, Error bodies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_and_issues_follow_the_openapi_contract() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let (c1, c2) = seed_acceptance(&host, dir.path())?;
    let to = To::Tcp(host.port);
    let page = |path: &str| {
        openapi_schema(&format!(
            "/paths/~1v1~1runs~1{{run_id}}~1{path}/get/responses/200/content/application~1json/schema"
        ))
    };
    let (acceptance, issues, tasks) = (page("acceptance")?, page("issues")?, page("tasks")?);
    let run = openapi_schema(
        "/paths/~1v1~1runs~1{run_id}/get/responses/200/content/application~1json/schema",
    )?;
    let error = openapi_schema("/components/schemas/Error")?;
    let get = |path: String| {
        let (to, token) = (to.clone(), host.token.clone());
        async move {
            let reply = call(&to, "GET", &path, &token, b"").await?;
            R::Ok((reply.status, reply.json()?))
        }
    };
    // Each item names its TEST (none in this fixture's AC bodies) and the evidence its rows cite (REQ-032).
    let item = |candidate: &str,
                state: &str,
                ac: &str,
                label: &str,
                latest: bool,
                evidence: &[&str]| {
        json!({"spec_id": "s-acc", "spec_revision": 1, "candidate_id": candidate, "candidate_state": state,
            "ac_id": ac, "test_id": null, "label": label, "why": null, "evidence_ids": evidence, "latest": latest})
    };
    let (status, all) = get("/v1/runs/ra/acceptance".to_owned()).await?;
    assert_eq!(status, 200, "{all}");
    conforms(&acceptance, &all)?;
    assert_eq!(
        all["items"],
        json!([
            item(&c2, "VERIFYING", "AC-1-01", "NOT_RUN", true, &[]),
            item(&c2, "VERIFYING", "AC-1-02", "NOT_RUN", true, &[]),
            item(&c1, "REJECTED", "AC-1-01", "FAIL", false, &["ra/ev"]),
            item(&c1, "REJECTED", "AC-1-02", "NOT_RUN", false, &[]),
        ])
    );
    assert_eq!(all["next_cursor"], json!(null));
    assert!(all["watermark"].as_i64().is_some_and(|w| w > 0), "{all}");
    let (_, first) = get("/v1/runs/ra/acceptance?limit=3".to_owned()).await?;
    conforms(&acceptance, &first)?;
    let cursor = first["next_cursor"]
        .as_str()
        .ok_or("a next page")?
        .to_owned();
    let (_, second) = get(format!("/v1/runs/ra/acceptance?limit=3&cursor={cursor}")).await?;
    conforms(&acceptance, &second)?;
    assert_eq!(second["next_cursor"], json!(null));
    let paged: Vec<Value> = [&first, &second]
        .iter()
        .flat_map(|p| p["items"].as_array().cloned().unwrap_or_default())
        .collect();
    assert_eq!(json!(paged), all["items"]);
    let (status, listed) = get("/v1/runs/ra/issues".to_owned()).await?;
    assert_eq!(status, 200, "{listed}");
    conforms(&issues, &listed)?;
    let issue = |id: &str, severity: &str, state: &str, n: u8, description: &str| {
        json!({"issue_id": id, "candidate_id": c1, "severity": severity, "state": state,
            "fingerprint": format!("{:0>64}", 10 + n), "description": description, "report_id": null,
            "finding_id": null})
    };
    assert_eq!(
        listed["items"],
        json!([
            issue("i3", "medium", "OPEN", 3, "third"),
            issue("i2", "low", "OPEN", 2, "second"),
            issue("i1", "high", "REOPENED", 1, "first"),
        ])
    );
    let (_, first) = get("/v1/runs/ra/issues?limit=2".to_owned()).await?;
    conforms(&issues, &first)?;
    let cursor = first["next_cursor"]
        .as_str()
        .ok_or("a next page")?
        .to_owned();
    let (_, second) = get(format!("/v1/runs/ra/issues?limit=2&cursor={cursor}")).await?;
    conforms(&issues, &second)?;
    assert_eq!(
        (
            first["items"].clone(),
            second["items"].clone(),
            second["next_cursor"].clone()
        ),
        (
            json!([listed["items"][0], listed["items"][1]]),
            json!([listed["items"][2]]),
            json!(null)
        )
    );
    // listTasks (docs/adr/ADR-039.md decision 2): a Page, whatever the run's tasks.
    let (status, listed) = get("/v1/runs/ra/tasks".to_owned()).await?;
    assert_eq!(status, 200, "{listed}");
    conforms(&tasks, &listed)?;
    let (status, got) = get("/v1/runs/ra".to_owned()).await?;
    assert_eq!(status, 200);
    conforms(&run, &got)?;
    assert_eq!(
        got["projection"]["acceptance"],
        json!({"candidate_id": c2, "candidate_state": "VERIFYING", "spec_revision": 1, "accepted": 0, "passing": 0, "total": 2})
    );
    for (path, code) in [
        ("/v1/runs/missing/acceptance", "RUN_NOT_FOUND"),
        ("/v1/runs/missing/issues", "RUN_NOT_FOUND"),
        ("/v1/runs/ra/acceptance?limit=0", "BAD_REQUEST"),
        ("/v1/runs/ra/acceptance?limit=501", "BAD_REQUEST"),
        ("/v1/runs/ra/acceptance?cursor=nonsense", "BAD_REQUEST"),
        // M3B-53a: the third part is the revision order, not a bare AC id.
        ("/v1/runs/ra/acceptance?cursor=1:1:AC-1-01", "BAD_REQUEST"),
        ("/v1/runs/ra/issues?limit=x", "BAD_REQUEST"),
        ("/v1/runs/ra/issues?cursor=nonsense", "BAD_REQUEST"),
        ("/v1/runs/missing/tasks", "RUN_NOT_FOUND"),
        ("/v1/runs/ra/tasks?limit=0", "BAD_REQUEST"),
        ("/v1/runs/ra/tasks?cursor=nonsense", "BAD_REQUEST"),
    ] {
        let (status, body) = get(path.to_owned()).await?;
        assert_eq!(status, 404, "{path}: {body}");
        conforms(&error, &body)?;
        assert_eq!(body["code"], code, "{path}: {body}");
    }
    host.shutdown().await;
    Ok(())
}

/// streamEvents: an SSE stream whose ids are event seqs and whose data are protocol Events, replaying (after, H] and
/// then going live; `after` and Last-Event-ID that disagree are 409.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_follow_the_openapi_contract() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(
        &host,
        dir.path(),
        &["r1".to_owned(), "r2".to_owned(), "r3".to_owned()],
    )?;
    let to = To::Tcp(host.port);
    let error = openapi_schema("/components/schemas/Error")?;
    let protocol_event = {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
        let protocol: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("protocol.schema.json"))?)?;
        let mut document = json!({"$ref": "#/$defs/Event"});
        document["$defs"] = protocol["$defs"].clone();
        hoh_core::schema::Schema::new(document)?
    };
    for (n, run) in ["r1", "r2"].iter().enumerate() {
        let reply = call(
            &to,
            "POST",
            "/v1/commands",
            &host.token,
            &pause(&format!("c{n}"), &format!("k{n}"), run, 0, "replay"),
        )
        .await?;
        assert_eq!(reply.status, 202);
    }
    let first_seq: i64 = scalar(
        dir.path(),
        "SELECT min(seq) FROM events WHERE kind NOT LIKE 'reconcile.%'",
    )?
    .parse()?;
    // After the first event: the second is replayed, the third arrives live.
    let subscriber = Subscriber::connect(
        to.clone(),
        &host.token,
        &format!("/v1/events?after={first_seq}"),
    )
    .await?;
    assert!(
        until(Duration::from_secs(5), || subscriber.events().len() == 1).await,
        "{:?}",
        subscriber.events()
    );
    let reply = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c9", "k9", "r3", 0, "live"),
    )
    .await?;
    assert_eq!(reply.status, 202);
    assert!(
        until(Duration::from_secs(5), || subscriber.events().len() == 2).await,
        "{:?}",
        subscriber.events()
    );
    let events = subscriber.events();
    let runs: Vec<&Value> = events.iter().map(|(_, e)| &e["run_id"]).collect();
    assert_eq!(runs, vec![&json!("r2"), &json!("r3")]);
    for (seq, event) in &events {
        conforms(&protocol_event, event)?;
        assert_eq!(event["seq"], *seq);
        assert!(*seq > first_seq);
    }
    let filtered = Subscriber::connect(
        to.clone(),
        &host.token,
        "/v1/events?run_id=r3&kinds=run.pause_requested",
    )
    .await?;
    assert!(
        until(Duration::from_secs(5), || filtered.events().len() == 1).await,
        "{:?}",
        filtered.events()
    );
    assert_eq!(filtered.events()[0].1["run_id"], "r3");
    let conflict = send(
        &to,
        "GET",
        "/v1/events?after=1",
        Some(&host.token),
        &[("Last-Event-ID", "2")],
        b"",
    )
    .await?
    .ok_or("no response")?;
    assert_eq!(conflict.status, 409, "{conflict:?}");
    conforms(&error, &conflict.json()?)?;
    drop((subscriber, filtered));
    host.shutdown().await;
    Ok(())
}

/// One open SSE stream read raw, comments included: frame by frame, the chunked transfer decoded.
struct Frames {
    reader: tokio::io::BufReader<tokio::net::TcpStream>,
    pending: Vec<u8>,
}

impl Frames {
    async fn open(to: &To, path: &str, token: &str, headers: &[(&str, String)]) -> R<Self> {
        use tokio::io::AsyncBufReadExt as _;
        let To::Tcp(port) = to else {
            return Err("Frames reads a TCP stream".into());
        };
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", *port)).await?;
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        socket
            .write_all(&request_bytes(to, "GET", path, Some(token), &headers, b""))
            .await?;
        let mut reader = tokio::io::BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        assert!(line.contains("200"), "{line}");
        loop {
            line.clear();
            reader.read_line(&mut line).await?;
            if line == "\r\n" || line == "\n" {
                break;
            }
        }
        Ok(Self {
            reader,
            pending: Vec::new(),
        })
    }

    /// The next frame (up to and including its blank line), or an error at the end of the stream.
    async fn frame(&mut self) -> R<String> {
        use tokio::io::AsyncBufReadExt as _;
        loop {
            if let Some(end) = self.pending.windows(2).position(|w| w == b"\n\n") {
                return Ok(String::from_utf8(self.pending.drain(..end + 2).collect())?);
            }
            let mut size = String::new();
            self.reader.read_line(&mut size).await?;
            let n = usize::from_str_radix(size.trim().split(';').next().ok_or("chunk")?, 16)?;
            if n == 0 {
                return Err("end of stream".into());
            }
            let mut buf = vec![0; n + 2];
            self.reader.read_exact(&mut buf).await?;
            self.pending.extend_from_slice(&buf[..n]);
        }
    }
}

/// M4T02S4-301 (ADR-041 S4 decision 39). The host ends each stream's replay with one comment,
/// `: upto H`, where H is the high-watermark the connection captured: after the last replayed
/// event, before any live one, once, for every filter and cursor entry; and also when the
/// client's cursor (`after` or Last-Event-ID, or both agreeing) is beyond H and nothing is
/// replayed. Before fix2 the comment named the client's cursor then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_events_stream_ends_its_replay_with_the_connect_high_watermark() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned(), "r2".to_owned()])?;
    let to = To::Tcp(host.port);
    tokio::time::sleep(Duration::from_millis(250)).await;
    async fn commit(
        host: &Host,
        name: String,
        run: Option<&'static str>,
        kind: hoh_core::kinds::ProducedEventKind,
    ) -> R<i64> {
        let committed = host
            .store()
            .commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: host.project_id.clone(),
                    event_id: name.to_owned(),
                    run_id: run.map(str::to_owned),
                    kind,
                    payload: json!({"speaker":"system","text":name,"summary":name}),
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            })
            .await?;
        Ok(committed.event_seqs[0])
    }
    // More than a page of rows (PAGE = 500), with rows of other runs and other kinds at both ends.
    let mut expected: Vec<(i64, Option<&'static str>, &'static str)> = Vec::new();
    for n in 0..510 {
        let run = match n % 3 {
            0 => Some("r1"),
            1 => Some("r2"),
            _ => None,
        };
        let kind = if n % 2 == 0 {
            K::PublicMessage
        } else {
            K::PublicActivity
        };
        let seq = commit(&host, format!("seed-{n}"), run, kind).await?;
        expected.push((
            seq,
            run,
            if n % 2 == 0 {
                "public.message"
            } else {
                "public.activity"
            },
        ));
    }
    let base = expected[0].0 - 1;
    // (filter, cursor entry): every filter by `after`, by Last-Event-ID, and by both.
    for filter in [
        "",
        "&run_id=r1",
        "&kinds=public.message",
        "&run_id=r1&kinds=public.message",
        "&run_id=missing",
    ] {
        for cursor in ["after", "header", "both"] {
            let h = host.store().reader()?.max_seq()?;
            let path = if cursor == "header" {
                format!("/v1/events?{}", filter.trim_start_matches('&'))
            } else {
                format!("/v1/events?after={base}{filter}")
            };
            let headers = if cursor == "after" {
                vec![]
            } else {
                vec![("Last-Event-ID", base.to_string())]
            };
            let mut stream = Frames::open(&to, &path, &host.token, &headers).await?;
            // Committed after the headers: necessarily beyond the captured H, so live, after the comment.
            let live = commit(
                &host,
                format!("live-{filter}-{cursor}"),
                Some("r1"),
                K::PublicMessage,
            )
            .await?;
            let mut seen = Vec::new();
            let upto = loop {
                let frame = tokio::time::timeout(Duration::from_secs(10), stream.frame()).await??;
                if frame.starts_with(": upto") {
                    assert!(
                        !frame.contains("id:") && !frame.contains("data:"),
                        "{frame:?}"
                    );
                    break frame;
                }
                let id = frame
                    .lines()
                    .find_map(|l| l.strip_prefix("id:"))
                    .ok_or("replay id")?
                    .trim()
                    .parse::<i64>()?;
                assert!(
                    id <= h,
                    "live before the comment: {filter} {cursor} {frame}"
                );
                seen.push(id);
            };
            assert_eq!(
                upto.trim(),
                format!(": upto {h}"),
                "{filter} {cursor}: H mismatch"
            );
            let wanted: Vec<i64> = expected
                .iter()
                .filter(|(_, run, kind)| {
                    (!filter.contains("run_id=")
                        || *run
                            == Some(if filter.contains("missing") {
                                "missing"
                            } else {
                                "r1"
                            }))
                        && (!filter.contains("kinds=") || *kind == "public.message")
                })
                .map(|(seq, _, _)| *seq)
                .collect();
            assert_eq!(seen, wanted, "replay filter={filter} cursor={cursor}");
            if !filter.contains("missing") {
                let frame = tokio::time::timeout(Duration::from_secs(10), stream.frame()).await??;
                assert!(
                    frame.contains(&format!("id: {live}\n")),
                    "first live frame {frame}"
                );
                let next = commit(
                    &host,
                    format!("live2-{filter}-{cursor}"),
                    Some("r1"),
                    K::PublicMessage,
                )
                .await?;
                let frame = tokio::time::timeout(Duration::from_secs(10), stream.frame()).await??;
                assert!(
                    frame.contains(&format!("id: {next}\n")),
                    "the comment was emitted twice: {frame}"
                );
                expected.push((live, Some("r1"), "public.message"));
                expected.push((next, Some("r1"), "public.message"));
            } else {
                assert!(
                    tokio::time::timeout(Duration::from_millis(80), stream.frame())
                        .await
                        .is_err(),
                    "a no-match filter emitted a frame"
                );
                expected.push((live, Some("r1"), "public.message"));
            }
        }
    }
    // A cursor beyond H: nothing is replayed, and the comment still names the connection's H.
    let h = host.store().reader()?.max_seq()?;
    let future = h + 1000;
    for (path, headers) in [
        (format!("/v1/events?after={future}"), vec![]),
        (
            "/v1/events".to_owned(),
            vec![("Last-Event-ID", future.to_string())],
        ),
        (
            format!("/v1/events?after={future}"),
            vec![("Last-Event-ID", future.to_string())],
        ),
        (format!("/v1/events?after={future}&run_id=r1"), vec![]),
    ] {
        let mut stream = Frames::open(&to, &path, &host.token, &headers).await?;
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.frame()).await??;
        assert_eq!(
            frame.trim(),
            format!(": upto {h}"),
            "{path} {headers:?}: the comment is the client's cursor, not the connect H"
        );
        assert!(
            !frame.contains("id:") && !frame.contains("data:"),
            "{frame:?}"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), stream.frame())
                .await
                .is_err(),
            "a second frame after the comment"
        );
    }
    // The 409 paths carry no comment.
    for (path, headers) in [
        (
            "/v1/events?after=1".to_owned(),
            vec![("Last-Event-ID", "2".to_owned())],
        ),
        ("/v1/events?after=-1".to_owned(), vec![]),
    ] {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let reply = send(&to, "GET", &path, Some(&host.token), &headers, b"")
            .await?
            .ok_or("response")?;
        assert_eq!(reply.status, 409);
        assert!(
            !String::from_utf8_lossy(&reply.body).contains(": upto"),
            "{path}"
        );
    }
    host.shutdown().await;
    Ok(())
}

/// An event's `attempt_id` is its payload's when that is a string, else null (docs/adr/ADR-031.md decision 10): what
/// a client's stderr forwarding collects the attempts of a run by.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_names_the_attempt_its_payload_names() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.readline().strip(); \
                  c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()";
    let sql = "INSERT INTO runs(run_id, project_id, state, mode, created_at) VALUES
                 ('ra', :p, 'RUNNING', 'AUTO', '2026-11-15T00:00:00Z');
               INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
                 (:p, 'ra/1', 'ra', 'attempt.started', '{\"attempt_id\": \"ra/a1\"}', '2026-11-15T00:00:00Z'),
                 (:p, 'ra/2', 'ra', 'attempt.odd', '{\"attempt_id\": 7}', '2026-11-15T00:00:01Z'),
                 (:p, 'ra/3', 'ra', 'run.noted', '{}', '2026-11-15T00:00:02Z');";
    python(
        &db(dir.path()),
        script,
        &format!("{}\n{sql}", host.project_id),
    )?;
    let subscriber = Subscriber::connect(
        To::Unix(host.socket.clone()),
        &host.token,
        "/v1/events?run_id=ra",
    )
    .await?;
    assert!(
        until(Duration::from_secs(5), || subscriber.events().len() == 3).await,
        "{:?}",
        subscriber.events()
    );
    let protocol_event = {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
        let protocol: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("protocol.schema.json"))?)?;
        let mut document = json!({"$ref": "#/$defs/Event"});
        document["$defs"] = protocol["$defs"].clone();
        hoh_core::schema::Schema::new(document)?
    };
    let events = subscriber.events();
    for (_, event) in &events {
        conforms(&protocol_event, event)?;
    }
    let named: Vec<&Value> = events.iter().map(|(_, e)| &e["attempt_id"]).collect();
    assert_eq!(named, vec![&json!("ra/a1"), &json!(null), &json!(null)]);
    drop(subscriber);
    host.shutdown().await;
    Ok(())
}

/// getRun's `projection.result` is the run's result as of the watermark, from the same function as its `run.result`
/// (docs/adr/ADR-031.md decision 12): with no event after a stopped run's result it is that result's payload, plus
/// the run's label and revision; for a run still at work its `exit_code` is null and `last_event_seq` the watermark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_shows_its_result_as_of_the_watermark() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let to = To::Unix(host.socket.clone());
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.readline().strip(); \
                  c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()";
    let sql = "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', :p, printf('%064d', 1), 3);
               INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES
                 ('REQ-2', 's1', 'b', 1), ('REQ-1', 's1', 'a', 1);
               INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) VALUES
                 ('rp', :p, 's1', 'CREATED', 'AUTO', '2026-11-15T00:00:00Z'),
                 ('rw', :p, 's1', 'RUNNING', 'AUTO', '2026-11-15T00:00:01Z');";
    python(
        &db(dir.path()),
        script,
        &format!("{}\n{sql}", host.project_id),
    )?;
    // rp has no attempt: its pause lands at once, with its run.result (ADR-031 decision 3).
    let paused = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "rp", 0, "snapshot"),
    )
    .await?;
    assert_eq!(paused.status, 202, "{paused:?}");
    assert!(
        until(Duration::from_secs(10), || {
            scalar(
                dir.path(),
                "SELECT count(*) FROM events WHERE run_id = 'rp' AND kind = 'run.result'",
            )
            .is_ok_and(|n| n == "1")
        })
        .await
    );
    let (result_seq, result): (i64, Value) = {
        let text = scalar(
            dir.path(),
            "SELECT json_object('seq', seq, 'payload', json(payload_json)) FROM events WHERE kind = 'run.result'",
        )?;
        let row: Value = serde_json::from_str(&text)?;
        (row["seq"].as_i64().ok_or("no seq")?, row["payload"].clone())
    };
    assert_eq!(
        scalar(dir.path(), "SELECT max(seq) FROM events")?,
        result_seq.to_string(),
        "nothing after the result"
    );
    let got = call(&to, "GET", "/v1/runs/rp", &host.token, b"")
        .await?
        .json()?;
    let mut shown = got["projection"]["result"].clone();
    assert_eq!(
        (shown["label"].take(), shown["revision"].take()),
        (json!("PAUSED"), got["revision"].clone()),
        "{got}"
    );
    let shown: serde_json::Map<String, Value> = shown
        .as_object()
        .ok_or("no result object")?
        .iter()
        .filter(|(k, _)| !["label", "revision"].contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert_eq!(Value::Object(shown), result, "{got}");
    assert_eq!(result["remaining_requirements"], json!(["REQ-1", "REQ-2"]));
    let working = call(&to, "GET", "/v1/runs/rw", &host.token, b"")
        .await?
        .json()?;
    let shown = &working["projection"]["result"];
    assert_eq!(
        (
            &shown["run_id"],
            &shown["state"],
            &shown["exit_code"],
            &shown["blocked_reason"],
            &shown["spec_revision"],
            &shown["accepted"],
            &shown["total"],
            &shown["last_event_seq"],
            &shown["label"],
            &shown["revision"],
        ),
        (
            &json!("rw"),
            &json!("RUNNING"),
            &json!(null),
            &json!(null),
            &json!(3),
            &json!(0),
            &json!(2),
            &working["watermark"],
            &json!("RUNNING"),
            &json!(0),
        ),
        "{working}"
    );
    assert!(shown["cost_status"].is_string() && shown.get("cost_usd").is_some());
    host.shutdown().await;
    Ok(())
}

/// A host stops with event streams open: they end with the stop itself, well before the grace; host.json and the
/// socket go, and the lock is free again (M2T12R-01).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_stops_with_subscribers() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let tcp = Subscriber::connect(To::Tcp(host.port), &host.token, "/v1/events").await?;
    let unix =
        Subscriber::connect(To::Unix(host.socket.clone()), &host.token, "/v1/events").await?;
    let socket = host.socket.clone();
    let started = Instant::now();
    assert!(tokio::time::timeout(Duration::from_secs(15), host.shutdown()).await?);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stopped after {:?}",
        started.elapsed()
    );
    assert!(!socket.exists());
    assert!(!dir.path().join(".hoh/host.json").exists());
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    drop((tcp, unix));
    let next = start_when_free(config(dir.path())).await?;
    assert_eq!(next.host_epoch, 2);
    next.shutdown().await;
    Ok(())
}

/// One response read from a kept-alive connection (by its Content-Length).
async fn read_one(stream: &mut tokio::net::TcpStream) -> R<Option<Reply>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            if raw.len() >= end + 4 + length {
                return parse(&raw[..end + 4 + length]);
            }
        }
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf)).await??;
        if n == 0 {
            return parse(&raw);
        }
        raw.extend_from_slice(&buf[..n]);
    }
}

/// After the stop nothing more is taken: a new connection is refused, and a kept-alive one is closed or answered
/// 503 GONE (retryable); either way nothing is written (ADR-016 decision 12, M2T12R-90, -94).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_after_the_stop_get_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let (port, token) = (host.port, host.token.clone());
    let mut kept = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    kept.write_all(format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
        .await?;
    assert_eq!(
        read_one(&mut kept).await?.ok_or("no health answer")?.status,
        200
    );
    let stopping = tokio::spawn(host.shutdown());
    // The stop has happened once the port takes no new connection.
    let end = Instant::now() + Duration::from_secs(10);
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok()
    {
        assert!(Instant::now() < end, "the port still takes connections");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let body = pause("c-late", "k-late", "r1", 0, "late");
    let request = request_bytes(
        &To::Tcp(port),
        "POST",
        "/v1/commands",
        Some(&token),
        &[],
        &body,
    );
    let _ = kept.write_all(&request).await;
    if let Some(reply) = read_one(&mut kept).await.ok().flatten() {
        assert_eq!(reply.status, 503, "{reply:?}");
        let error = reply.json()?;
        assert_eq!(
            (&error["code"], &error["retryable"]),
            (&json!("GONE"), &json!(true)),
            "{error}"
        );
    }
    tokio::time::timeout(Duration::from_secs(15), stopping).await??;
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    Ok(())
}

/// A host process ends on SIGTERM though a client is subscribed, and removes host.json and the socket.
#[test]
fn a_host_process_ends_on_sigterm_with_a_subscriber() -> R {
    let dir = tempfile::tempdir()?;
    let mut child = ChildGuard::spawn(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_PROJECT, dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped()),
    )?;
    let host_json = dir.path().join(".hoh/host.json");
    let end = Instant::now() + Duration::from_secs(30);
    while !host_json.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let info: Value = serde_json::from_str(&std::fs::read_to_string(&host_json)?)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let subscriber = runtime.block_on(Subscriber::connect(
        To::Unix(PathBuf::from(info["socket"].as_str().ok_or("no socket")?)),
        info["token"].as_str().ok_or("no token")?,
        "/v1/events",
    ))?;
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("no pid")?;
    rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
    let end = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the host did not end on SIGTERM".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(subscriber);
    assert_eq!(status.code(), Some(0));
    assert!(!host_json.exists());
    assert!(!dir.path().join(".hoh/host.sock").exists());
    Ok(())
}

/// Whether this process's own cgroup is delegated to it (a cgroup can be made below it), as a host decides.
fn own_cgroup_delegated() -> bool {
    let Some(path) = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("0::").map(str::to_owned))
        })
    else {
        return false;
    };
    let probe = Path::new("/sys/fs/cgroup")
        .join(path.trim().trim_start_matches('/'))
        .join(format!("hoh-test-probe-{}", std::process::id()));
    std::fs::create_dir(&probe).is_ok() && std::fs::remove_dir(&probe).is_ok()
}

/// What a running host leaves for its clients (ADR-016 decision 1): host.json readable by the owner only, written
/// whole, naming the pid, project, epoch, port, socket and token; the socket also 0600; a second host in the project
/// exits 69 naming the holder (M2T12R-04).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_leaves_its_files_and_holds_the_project() -> R {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let files = dir.path().join(".hoh");
    let mode = |path: &Path| std::fs::metadata(path).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode(&files.join("host.json"))?, 0o600);
    assert_eq!(mode(&host.socket)?, 0o600);
    let info: Value = serde_json::from_str(&std::fs::read_to_string(files.join("host.json"))?)?;
    // How its attempts are tracked, as this process's cgroup allows, and why (docs/adr/ADR-021.md decision 8d,
    // M2T06R-402; the host's own finding, M2T06R-557).
    let reason = if own_cgroup_delegated() {
        "its own cgroup is delegated: each attempt gets a cgroup of its own".to_owned()
    } else {
        let cgroup = std::fs::read_to_string("/proc/self/cgroup")?;
        let own = cgroup
            .lines()
            .find_map(|l| l.strip_prefix("0::"))
            .ok_or("no cgroup v2 line")?;
        let found = info["process_tracking_reason"].as_str().unwrap_or_default();
        let wanted = format!(
            "its own cgroup {} is not delegated to it (no cgroup can be made below it: ",
            Path::new("/sys/fs/cgroup")
                .join(own.trim().trim_start_matches('/'))
                .display()
        );
        assert!(found.starts_with(&wanted), "{found}");
        found.to_owned()
    };
    let tracking = if own_cgroup_delegated() {
        "cgroup"
    } else {
        "proc"
    };
    assert_eq!(
        info,
        json!({"pid": std::process::id(), "project_id": host.project_id, "host_epoch": host.host_epoch,
               "port": host.port, "socket": host.socket, "token": host.token,
               "process_tracking": tracking, "process_tracking_reason": reason,
               // Not run as its systemd unit (docs/adr/ADR-023.md decision 7), and no client said why.
               "supervisor": null, "supervision_reason": "not started by its systemd unit"})
    );
    assert_eq!(host.token.len(), 64);
    let leftovers: Vec<String> = std::fs::read_dir(&files)?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("host.json."))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new());
    let second = Host::start(config(dir.path())).await;
    let refused = second.err().ok_or("a second host started")?;
    assert_eq!(refused.exit_code, 69, "{refused}");
    assert!(
        refused
            .message
            .contains(&format!("pid {}", std::process::id())),
        "{refused}"
    );
    host.shutdown().await;
    Ok(())
}

/// A host's `.hoh/` is kept out of git: the start writes `.hoh/.gitignore` holding `*` when there is none, and leaves
/// one already there as it is (docs/adr/ADR-027.md decision 3).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_keeps_its_state_dir_out_of_git() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let ignore = dir.path().join(".hoh/.gitignore");
    assert_eq!(
        std::fs::read_to_string(&ignore)?,
        hoh_core::state_dir::IGNORE_ALL
    );
    host.shutdown().await;
    std::fs::write(&ignore, "state.db*\n")?;
    let host = Host::start(config(dir.path())).await?;
    assert_eq!(std::fs::read_to_string(&ignore)?, "state.db*\n");
    host.shutdown().await;
    Ok(())
}

/// A socket left by a host that did not clean up is removed at the next start; a file that is not a socket is left
/// and the start refused (ADR-016 decision 1, M2T12R-04).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_socket_is_replaced_and_anything_else_is_left() -> R {
    let dir = tempfile::tempdir()?;
    let files = dir.path().join(".hoh");
    std::fs::create_dir_all(&files)?;
    drop(std::os::unix::net::UnixListener::bind(
        files.join("host.sock"),
    )?);
    assert!(files.join("host.sock").exists());
    let host = Host::start(config(dir.path())).await?;
    let reply = call(
        &To::Unix(host.socket.clone()),
        "GET",
        "/healthz",
        &host.token,
        b"",
    )
    .await?;
    assert_eq!(reply.status, 200);
    host.shutdown().await;
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    std::fs::write(files.join("host.sock"), "not a socket")?;
    let refused = start_when_free(config(dir.path()))
        .await
        .err()
        .ok_or("started over a file")?;
    assert!(refused.message.contains("is not a socket"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(files.join("host.sock"))?,
        "not a socket"
    );
    assert!(!files.join("host.json").exists());
    Ok(())
}

/// More of the request checks (M2T12R-04, -05): the loopback Origin passes; /healthz checks Host; a second Host or
/// Origin, and a request target naming another authority, are refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_request_checks_hold_at_their_edges() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let loopback = format!("http://127.0.0.1:{}", host.port);
    let ok = send(
        &to,
        "GET",
        "/v1/runs/r1",
        Some(&host.token),
        &[("Origin", &loopback)],
        b"",
    )
    .await?
    .ok_or("no response")?;
    assert_eq!(ok.status, 200, "{ok:?}");
    let raw = |text: String| {
        let port = host.port;
        async move {
            let bytes = exchange(
                tokio::net::TcpStream::connect(("127.0.0.1", port)).await?,
                text.into_bytes(),
            )
            .await?;
            parse(&bytes)?
                .ok_or_else(|| Box::<dyn std::error::Error + Send + Sync>::from("no response"))
        }
    };
    let bound = format!("127.0.0.1:{}", host.port);
    for request in [
        "GET /healthz HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n".to_owned(),
        format!(
            "GET /v1/runs/r1 HTTP/1.1\r\nHost: {bound}\r\nHost: evil.example\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",
            host.token
        ),
        format!(
            "GET /v1/runs/r1 HTTP/1.1\r\nHost: {bound}\r\nOrigin: {loopback}\r\nOrigin: http://evil.example\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",
            host.token
        ),
        format!(
            "GET http://evil.example/v1/runs/r1 HTTP/1.1\r\nHost: {bound}\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",
            host.token
        ),
    ] {
        let reply = raw(request.clone()).await?;
        assert_eq!(reply.status, 403, "{request:?}: {reply:?}");
        assert_eq!(reply.json()?["code"], "FORBIDDEN");
    }
    host.shutdown().await;
    Ok(())
}

/// Malformed requests get Error bodies with the contract's codes, and no database text reaches a client
/// (M2T12R-02, -03): a bad cursor is 409, a run id that is not text 404, an oversized body 400, an unknown route 404,
/// a command_id another command used 409 CONFLICT with a fixed message; and a resume by Last-Event-ID alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn malformed_requests_get_error_bodies() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned(), "r2".to_owned()])?;
    let to = To::Tcp(host.port);
    let error = openapi_schema("/components/schemas/Error")?;
    let big = vec![b' '; 3 << 20];
    for (method, path, body, status, code) in [
        (
            "GET",
            "/v1/events?after=abc",
            b"".as_slice(),
            409,
            "CONFLICT",
        ),
        (
            "GET",
            "/v1/events?after=99999999999999999999",
            b"".as_slice(),
            409,
            "CONFLICT",
        ),
        (
            "GET",
            "/v1/events?after=-1",
            b"".as_slice(),
            409,
            "CONFLICT",
        ),
        ("GET", "/v1/runs/%FF", b"".as_slice(), 404, "RUN_NOT_FOUND"),
        ("POST", "/v1/commands", big.as_slice(), 400, "BAD_REQUEST"),
        ("GET", "/v1/nothing", b"".as_slice(), 404, "NOT_FOUND"),
        ("DELETE", "/v1/runs/r1", b"".as_slice(), 404, "NOT_FOUND"),
    ] {
        let reply = call(&to, method, path, &host.token, body).await?;
        assert_eq!(reply.status, status, "{method} {path}: {reply:?}");
        let body = reply.json()?;
        conforms(&error, &body)?;
        assert_eq!(body["code"], code, "{method} {path}: {body}");
    }
    let bad_id = send(
        &to,
        "GET",
        "/v1/events",
        Some(&host.token),
        &[("Last-Event-ID", "x")],
        b"",
    )
    .await?
    .ok_or("no response")?;
    assert_eq!(bad_id.status, 409, "{bad_id:?}");
    // The same command_id under another key: refused without the database's text.
    let first = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("dup", "ka", "r1", 0, "a"),
    )
    .await?;
    assert_eq!(first.status, 202);
    let clash = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("dup", "kb", "r2", 0, "b"),
    )
    .await?;
    assert_eq!(clash.status, 409, "{clash:?}");
    let text = String::from_utf8_lossy(&clash.body).into_owned();
    conforms(&error, &clash.json()?)?;
    assert_eq!(clash.json()?["code"], "CONFLICT");
    for database_text in ["UNIQUE", "constraint", "commands.", "SQLITE", "sqlite"] {
        assert!(!text.contains(database_text), "{text}");
    }
    assert_eq!(
        scalar(dir.path(), "SELECT state FROM runs WHERE run_id = 'r2'")?,
        "CREATED"
    );
    // Resuming by Last-Event-ID alone: only what came after it.
    let first_seq = scalar(dir.path(), "SELECT max(seq) FROM events")?;
    let resumed = Subscriber::connect_with(
        to.clone(),
        &host.token,
        "/v1/events",
        &[("Last-Event-ID", &first_seq)],
    )
    .await?;
    let next = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c2", "k2", "r2", 0, "next"),
    )
    .await?;
    assert_eq!(next.status, 202);
    assert!(
        until(Duration::from_secs(5), || resumed.events().len() == 1).await,
        "{:?}",
        resumed.events()
    );
    assert_eq!(resumed.events()[0].1["run_id"], "r2");
    drop(resumed);
    host.shutdown().await;
    Ok(())
}

/// A commit held past the grace: its connection is ended without a response, but the project stays locked until the
/// writer has finished it, so no write of a stopped host can follow the next host's start (ADR-016 decision 12,
/// M2T12R-60, -91, -97).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_host_finishes_its_writes_before_the_lock_goes() -> R {
    use std::sync::mpsc;
    #[derive(Debug)]
    struct Latched(Mutex<(mpsc::Sender<()>, mpsc::Receiver<()>)>);
    impl FaultHooks for Latched {
        fn before_commit(&self) -> Result<(), PersistError> {
            let latch = self
                .0
                .lock()
                .map_err(|_| PersistError::Storage("latch".to_owned()))?;
            let _ = latch.0.send(());
            let _ = latch.1.recv();
            Ok(())
        }
    }
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let dir = tempfile::tempdir()?;
    let mut held = config(dir.path());
    held.store.faults = Arc::new(Latched(Mutex::new((entered_tx, release_rx))));
    let host = Host::start(held).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let token = host.token.clone();
    let command = tokio::spawn(async move {
        send(
            &to,
            "POST",
            "/v1/commands",
            Some(&token),
            &[],
            &pause("c-slow", "k-slow", "r1", 0, "slow"),
        )
        .await
    });
    tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(10))).await??;
    let stopping = tokio::spawn(host.shutdown());
    // Past the grace: the connection is ended, the commit still waits, and the project is still locked.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), command).await???;
    assert!(answer.is_none(), "{answer:?}");
    assert!(
        !stopping.is_finished(),
        "shutdown returned with a write pending"
    );
    let refused = Host::start(config(dir.path()))
        .await
        .err()
        .ok_or("a second host started while the first wrote")?;
    assert_eq!(refused.exit_code, 69, "{refused}");
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "0");
    release.send(())?;
    assert!(tokio::time::timeout(Duration::from_secs(10), stopping).await??);
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM commands")?, "1");
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    let next = start_when_free(config(dir.path())).await?;
    assert_eq!(next.host_epoch, 2);
    next.shutdown().await;
    Ok(())
}

/// A Host dropped without `shutdown` stops the same way: the project is locked until its writer has ended, and only
/// then can another host start (ADR-016 decision 12, M2T12R-93).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_host_keeps_the_project_until_its_writer_ends() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let subscriber =
        Subscriber::connect(To::Unix(host.socket.clone()), &host.token, "/v1/events").await?;
    let socket = host.socket.clone();
    drop(host);
    // Its files go with it (M2T12R-153).
    assert!(!socket.exists());
    assert!(!dir.path().join(".hoh/host.json").exists());
    let end = Instant::now() + Duration::from_secs(15);
    let next = loop {
        match Host::start(config(dir.path())).await {
            Ok(next) => break next,
            Err(e) if e.exit_code == 69 && Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    assert_eq!(next.host_epoch, 2);
    // The dropped host's stream ended with it.
    assert!(until(Duration::from_secs(5), || subscriber.task.is_finished()).await);
    next.shutdown().await;
    Ok(())
}

/// A start that fails after binding leaves nothing served: a port in use leaves no socket; a host.json that cannot
/// be written stops serving and removes the socket, and the lock is free afterwards (M2T12R-08, -63).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_start_leaves_nothing_served() -> R {
    let dir = tempfile::tempdir()?;
    let busy = std::net::TcpListener::bind("127.0.0.1:0")?;
    let mut taken = config(dir.path());
    taken.port = busy.local_addr()?.port();
    let refused = Host::start(taken)
        .await
        .err()
        .ok_or("started on a port in use")?;
    assert!(refused.message.contains("cannot bind"), "{refused}");
    assert!(!dir.path().join(".hoh/host.sock").exists());
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    drop(busy);
    // host.json is a directory with something in it: it cannot be replaced.
    std::fs::create_dir_all(dir.path().join(".hoh/host.json"))?;
    std::fs::write(dir.path().join(".hoh/host.json/keep"), "")?;
    let refused = start_when_free(config(dir.path()))
        .await
        .err()
        .ok_or("started without host.json")?;
    assert!(refused.message.contains("host.json"), "{refused}");
    assert!(!dir.path().join(".hoh/host.sock").exists());
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    std::fs::remove_dir_all(dir.path().join(".hoh/host.json"))?;
    let host = start_when_free(config(dir.path())).await?;
    assert!(host.shutdown().await);
    assert_eq!(lock_files_held(dir.path())?, Vec::<String>::new());
    Ok(())
}

/// On the socket a request target naming an authority is refused; a Last-Event-ID that is not ASCII is unreadable,
/// 409 (M2T12R-62, -63).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_and_cursor_edges_are_refused() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let request = format!(
        "GET http://localhost/healthz HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",
        host.token
    );
    let raw = exchange(
        tokio::net::UnixStream::connect(&host.socket).await?,
        request.into_bytes(),
    )
    .await?;
    let reply = parse(&raw)?.ok_or("no response")?;
    assert_eq!(reply.status, 403, "{reply:?}");
    let mut request = format!(
        "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nConnection: close\r\nLast-Event-ID: ",
        host.port, host.token
    )
    .into_bytes();
    request.extend_from_slice(&[0xff, 0xfe]);
    request.extend_from_slice(b"\r\n\r\n");
    let raw = exchange(
        tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?,
        request,
    )
    .await?;
    let reply = parse(&raw)?.ok_or("no response")?;
    assert_eq!(reply.status, 409, "{reply:?}");
    assert_eq!(reply.json()?["code"], "CONFLICT");
    host.shutdown().await;
    Ok(())
}

/// CPU time (user + system, clock ticks) of process `pid`.
fn cpu_ticks(pid: u32) -> R<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = &stat[stat.rfind(')').ok_or("no comm")? + 2..];
    let fields: Vec<&str> = after.split(' ').collect();
    Ok(fields[11].parse::<u64>()? + fields[12].parse::<u64>()?)
}

/// A host out of file descriptors does not spin on its listener: an accept error other than a per-connection one
/// waits 1 s (M2T12R-92).
#[test]
fn a_host_out_of_descriptors_does_not_spin() -> R {
    let dir = tempfile::tempdir()?;
    let mut child = ChildGuard::spawn(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_PROJECT, dir.path())
            .env(CHILD_NOFILE, "80")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    )?;
    let host_json = dir.path().join(".hoh/host.json");
    let end = Instant::now() + Duration::from_secs(30);
    while !host_json.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let outcome = (|| -> R {
        let info: Value = serde_json::from_str(&std::fs::read_to_string(&host_json)?)?;
        let port = u16::try_from(info["port"].as_u64().ok_or("no port")?)?;
        // More connections than the child has descriptors for.
        let mut held = Vec::new();
        for _ in 0..150 {
            if let Ok(stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                held.push(stream);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        let before = cpu_ticks(child.id())?;
        std::thread::sleep(Duration::from_secs(2));
        let used = cpu_ticks(child.id())? - before;
        // Spinning burns about 200 ticks (a whole core) in 2 s; waiting a few.
        assert!(used < 40, "the host used {used} ticks in 2 s");
        drop(held);
        Ok(())
    })();
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("no pid")?;
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    let end = Instant::now() + Duration::from_secs(15);
    while child.try_wait()?.is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait()?.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome
}

/// A host whose writer committed after 200,000 events written outside it: the replay of all of them is due.
async fn host_with_a_long_replay(dir: &Path) -> R<Host> {
    let host = Host::start(config(dir)).await?;
    let script = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=sys.stdin.read().strip(); \
                  c.executemany(\"INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES (?, ?, NULL, 'test.fill', '{}', '2026-11-06T00:00:00Z')\", \
                  [(p, 'fill-%d' % i) for i in range(200000)]); c.commit(); c.close()";
    python(&db(dir), script, &host.project_id)?;
    // One command through the writer moves the watermark past the filled events.
    seed_runs(&host, dir, &["r1".to_owned()])?;
    let reply = call(
        &To::Tcp(host.port),
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "r1", 0, "fill"),
    )
    .await?;
    assert_eq!(reply.status, 202);
    Ok(host)
}

/// An SSE request on a new connection, read until the replay has begun.
async fn replay_begun(host: &Host) -> R<tokio::net::TcpStream> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    stream
        .write_all(
            format!(
                "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\n\r\n",
                host.port, host.token
            )
            .as_bytes(),
        )
        .await?;
    let mut buf = vec![0u8; 65536];
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("\"test.fill\"") {
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf)).await??;
        assert!(n > 0, "the stream closed before replaying");
        seen.extend_from_slice(&buf[..n]);
    }
    Ok(stream)
}

/// A replaying stream that its client keeps reading ends with the stop at its next step, long before the replay is
/// done (M2T12R-98, -121).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaying_stream_ends_with_the_stop() -> R {
    let dir = tempfile::tempdir()?;
    let host = host_with_a_long_replay(dir.path()).await?;
    let mut stream = replay_begun(&host).await?;
    // A slow reader: the stream keeps being polled, and the replay would take far longer than the grace.
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => tokio::time::sleep(Duration::from_millis(2)).await,
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(15), host.shutdown()).await?;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "stopped after {:?}",
        started.elapsed()
    );
    tokio::time::timeout(Duration::from_secs(5), reader).await??;
    Ok(())
}

/// A replaying stream whose client reads nothing is not polled, so it cannot see the stop: its connection is ended
/// after the grace (ADR-016 decision 12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_stream_is_ended_after_the_grace() -> R {
    let dir = tempfile::tempdir()?;
    let host = host_with_a_long_replay(dir.path()).await?;
    let idle = replay_begun(&host).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(15), host.shutdown()).await?;
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "stopped after {:?}",
        started.elapsed()
    );
    drop(idle);
    Ok(())
}

/// A writer that panics does not let the project go: the lock stays held (until the process ends) while the rest of
/// its host still runs, so no other host can take over (ADR-016 decision 12, M2T12R-120).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_panic_keeps_the_project_locked() -> R {
    let dir = tempfile::tempdir()?;
    let mut panicking = config(dir.path());
    panicking.store.faults = Arc::new(Panicking);
    let host = Host::start(panicking).await?;
    seed_runs(&host, dir.path(), &["r1".to_owned()])?;
    let to = To::Tcp(host.port);
    let reply = call(
        &to,
        "POST",
        "/v1/commands",
        &host.token,
        &pause("c1", "k1", "r1", 0, "boom"),
    )
    .await?;
    assert_eq!(reply.status, 503, "{reply:?}");
    let error = reply.json()?;
    assert_eq!(
        (&error["code"], &error["retryable"]),
        (&json!("GONE"), &json!(true)),
        "{error}"
    );
    // The writer's end, not a poll: GONE can reach the client while the panic still unwinds (M2T12R-181).
    let finished = tokio::time::timeout(Duration::from_secs(5), host.writer_ended()).await?;
    assert!(!finished, "the writer's panic read as a normal end");
    assert!(!host.writer_alive());
    let health = send(&to, "GET", "/healthz", None, &[], b"")
        .await?
        .ok_or("no health answer")?;
    assert_eq!(health.status, 503, "{health:?}");
    let refused = Host::start(config(dir.path()))
        .await
        .err()
        .ok_or("another host took over")?;
    assert_eq!(refused.exit_code, 69, "{refused}");
    assert!(
        !host.shutdown().await,
        "the stop reported a writer that panicked as finished"
    );
    let still = Host::start(config(dir.path()))
        .await
        .err()
        .ok_or("the lock went with the panic")?;
    assert_eq!(still.exit_code, 69, "{still}");
    Ok(())
}

/// A stopping host removes only its own host.json (by its token) and the socket it bound (by inode): files another
/// host put there are left (M2T12R-120).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_host_removes_only_its_own_files() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let files = dir.path().join(".hoh");
    std::fs::write(files.join("host.json"), r#"{"token": "another host's"}"#)?;
    std::fs::remove_file(&host.socket)?;
    let other = std::os::unix::net::UnixListener::bind(&host.socket)?;
    host.shutdown().await;
    assert_eq!(
        std::fs::read_to_string(files.join("host.json"))?,
        r#"{"token": "another host's"}"#
    );
    assert!(files.join("host.sock").exists());
    drop(other);
    Ok(())
}

/// A host whose writer dies stops and its process exits 1: commands are 503 GONE (retry with the next host) and
/// `/healthz` 503 meanwhile; once the process is gone the next host starts (ADR-016 decision 12, M2T12R-150).
#[test]
fn a_host_whose_writer_dies_exits_non_zero() -> R {
    let dir = tempfile::tempdir()?;
    let mut child = ChildGuard::spawn(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_PROJECT, dir.path())
            .env(CHILD_PANIC, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    )?;
    let host_json = dir.path().join(".hoh/host.json");
    let end = Instant::now() + Duration::from_secs(30);
    while !host_json.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let info: Value = serde_json::from_str(&std::fs::read_to_string(&host_json)?)?;
    seed_runs_in(
        dir.path(),
        info["project_id"].as_str().ok_or("no project")?,
        &["r1".to_owned()],
    )?;
    let port = u16::try_from(info["port"].as_u64().ok_or("no port")?)?;
    let token = info["token"].as_str().ok_or("no token")?.to_owned();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let to = To::Tcp(port);
        let reply = call(
            &to,
            "POST",
            "/v1/commands",
            &token,
            &pause("c1", "k1", "r1", 0, "boom"),
        )
        .await?;
        assert_eq!(reply.status, 503, "{reply:?}");
        assert_eq!(reply.json()?["code"], "GONE");
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })?;
    let end = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        assert!(
            Instant::now() < end,
            "the host did not stop after its writer died"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1));
    assert!(!host_json.exists());
    // The child has exited: nothing of this process held the project, so the start must not need a retry.
    runtime.block_on(async {
        let next = Host::start(config(dir.path())).await?;
        assert_eq!(next.host_epoch, 2);
        next.shutdown().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })
}

/// A writer that panics during the stop still makes the process exit 1: the signal came first, but the last write
/// failed (M2T12R-185).
#[test]
fn a_writer_panic_during_the_stop_exits_non_zero() -> R {
    let dir = tempfile::tempdir()?;
    let go = dir.path().join("go");
    let mut child = ChildGuard::spawn(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_PROJECT, dir.path())
            .env(CHILD_PANIC_WHEN, &go)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    )?;
    let host_json = dir.path().join(".hoh/host.json");
    let end = Instant::now() + Duration::from_secs(30);
    while !host_json.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let info: Value = serde_json::from_str(&std::fs::read_to_string(&host_json)?)?;
    seed_runs_in(
        dir.path(),
        info["project_id"].as_str().ok_or("no project")?,
        &["r1".to_owned()],
    )?;
    let port = u16::try_from(info["port"].as_u64().ok_or("no port")?)?;
    let token = info["token"].as_str().ok_or("no token")?.to_owned();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    // The commit waits in its hook; its connection is ended at the stop's grace without an answer.
    let command = runtime.spawn(async move {
        let _ = call(
            &To::Tcp(port),
            "POST",
            "/v1/commands",
            &token,
            &pause("c1", "k1", "r1", 0, "held"),
        )
        .await;
    });
    let entered = dir.path().join("go.entered");
    let end = Instant::now() + Duration::from_secs(20);
    while !entered.exists() {
        assert!(Instant::now() < end, "the commit never reached its hook");
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("no pid")?;
    rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
    // host.json goes only in the stop: the signal has been taken before the writer panics.
    let end = Instant::now() + Duration::from_secs(20);
    while host_json.exists() {
        assert!(Instant::now() < end, "the host did not begin its stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(&go, "")?;
    let end = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        assert!(Instant::now() < end, "the host did not exit");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1));
    runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), command).await })??;
    Ok(())
}

/// The lock is the `.hoh` directory itself: removing host.lock while a host runs does not let a second host start
/// (M2T12R-152).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_the_pid_file_does_not_free_the_project() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    std::fs::remove_file(dir.path().join(".hoh/host.lock"))?;
    let refused = Host::start(config(dir.path()))
        .await
        .err()
        .ok_or("a second host started")?;
    assert_eq!(refused.exit_code, 69, "{refused}");
    // The refused start does not make a pid file of its own, and says it cannot name the holder (M2T12R-182).
    assert!(refused.message.contains("pid unknown"), "{refused}");
    assert!(!dir.path().join(".hoh/host.lock").exists());
    host.shutdown().await;
    Ok(())
}

/// A pid file that cannot be opened (here a directory) does not hide a held project: the start is refused, 69
/// (M2T12R-182).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pid_file_that_cannot_be_opened_still_refuses_a_held_project() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    std::fs::remove_file(dir.path().join(".hoh/host.lock"))?;
    std::fs::create_dir(dir.path().join(".hoh/host.lock"))?;
    let refused = Host::start(config(dir.path()))
        .await
        .err()
        .ok_or("a second host started")?;
    assert_eq!(refused.exit_code, 69, "{refused}");
    host.shutdown().await;
    Ok(())
}

/// TEST-038-05: a running run's scheduler weights cannot change (CR-007: 409 RUN_CONFIG_FROZEN, nothing written);
/// its snapshot stays (4,3,3,2) and the next round scores with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_038_05_a_running_runs_weights_change_is_409_and_its_snapshot_stays() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let world = "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.stdin.read()); c.commit()";
    let snapshot = r#"{"scheduler": {"weights": {"user_value": 4, "unblock_value": 3, "risk_reduction": 3, "information_gain": 2}, "max_wait_rounds": 20}}"#;
    let sql = format!(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', '{p}', printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, config_snapshot_json, created_at) VALUES ('R', '{p}', 's1', 'RUNNING', 'AUTO', 4, '{snapshot}', '2026-11-06T00:00:00Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES ('sd', 'claude', 'developer', '1', '{{\"structured_events\": true}}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-06T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq, user_value, unblock_value, risk_reduction, information_gain, cost_estimate) VALUES ('T1', 'R', 's1', 'READY', 'developer', 1, 1, 2, 1, 1, 1, 2);",
        p = host.project_id
    );
    python(&db(dir.path()), world, &sql)?;
    let read_snapshot = || {
        scalar(
            dir.path(),
            "SELECT config_snapshot_json FROM runs WHERE run_id = 'R'",
        )
    };
    let before = read_snapshot()?;
    let (commands, events) = (
        scalar(dir.path(), "SELECT count(*) FROM commands")?,
        scalar(dir.path(), "SELECT count(*) FROM events")?,
    );
    let request = serde_json::to_vec(&json!({
        "schema_version": "1.0", "command_id": "c1", "idempotency_key": "k1", "expected_revision": 4,
        "kind": "ConfigureTeam", "run_id": "R",
        "payload": {"scheduler": {"weights": {"user_value": 1, "unblock_value": 1, "risk_reduction": 1,
                                              "information_gain": 1}}, "apply_at": "checkpoint"}
    }))?;
    let reply = call(
        &To::Tcp(host.port),
        "POST",
        "/v1/commands",
        &host.token,
        &request,
    )
    .await?;
    assert_eq!(reply.status, 409, "{reply:?}");
    let body = reply.json()?;
    assert_eq!(
        (
            &body["code"],
            &body["retryable"],
            &body["current_revision"],
            &body["details"]["key_path"]
        ),
        (
            &json!("RUN_CONFIG_FROZEN"),
            &json!(false),
            &json!(null),
            &json!("scheduler")
        ),
        "{body}"
    );
    let after = read_snapshot()?;
    assert_eq!(after, before);
    let weights: Value = serde_json::from_str(&after)?;
    assert_eq!(
        weights["scheduler"]["weights"],
        json!({"user_value": 4, "unblock_value": 3, "risk_reduction": 3, "information_gain": 2})
    );
    assert_eq!(
        scalar(dir.path(), "SELECT count(*) FROM commands")?,
        commands
    );
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM events")?, events);
    // A run that does not exist is 409 RUN_NOT_FOUND; a binding that is not a role's keys is refused with its key path
    // and nothing written (REQ-018, docs/adr/ADR-022.md decision 5).
    let mut missing: Value = serde_json::from_slice(&request)?;
    missing["run_id"] = json!("nope");
    let reply = call(
        &To::Tcp(host.port),
        "POST",
        "/v1/commands",
        &host.token,
        &serde_json::to_vec(&missing)?,
    )
    .await?;
    assert_eq!(
        (reply.status, reply.json()?["code"].clone()),
        (409, json!("RUN_NOT_FOUND"))
    );
    let mut bindings: Value = serde_json::from_slice(&request)?;
    bindings["payload"] = json!({"bindings": {"qa": "pi"}, "apply_at": "checkpoint"});
    // A team change's expected_revision is the team's (ADR-022 decision 3): none was written yet, so 0.
    bindings["expected_revision"] = json!(0);
    let reply = call(
        &To::Tcp(host.port),
        "POST",
        "/v1/commands",
        &host.token,
        &serde_json::to_vec(&bindings)?,
    )
    .await?;
    let refused = reply.json()?;
    assert_eq!(
        (
            reply.status,
            refused["code"].clone(),
            refused["details"]["key_path"].clone()
        ),
        (400, json!("INVALID_TEAM_CONFIG"), json!("bindings.qa")),
        "{refused}"
    );
    assert_eq!(
        scalar(dir.path(), "SELECT count(*) FROM commands")?,
        commands
    );
    assert_eq!(scalar(dir.path(), "SELECT count(*) FROM events")?, events);
    host.shutdown().await;
    // One round on the same database scores T1 with the snapshot's weights: (4*2 + 3*1 + 3*1 + 2*1) / 2 = 8.
    let store = hoh_core::persistence::Store::open(&db(dir.path()), config(dir.path()).store)?;
    let context = hoh_core::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events".to_owned()].into(),
        )]
        .into(),
        ..Default::default()
    };
    let round = store.schedule_round("R", context).await?;
    let dispatched = round.dispatched.ok_or("nothing dispatched")?;
    assert_eq!(dispatched.task_id, "T1");
    assert!(
        (dispatched.score.value() - 8.0).abs() <= 1e-9,
        "{:?}",
        dispatched.score
    );
    let event: Value = serde_json::from_str(&scalar(
        dir.path(),
        "SELECT payload_json FROM events WHERE kind = 'schedule.round'",
    )?)?;
    assert_eq!(
        event["weights"],
        json!({"user_value": 4, "unblock_value": 3, "risk_reduction": 3, "information_gain": 2})
    );
    if let Some(evidence) = std::env::var_os("HOH_EVIDENCE_DIR") {
        std::fs::write(
            Path::new(&evidence).join("test-038-05.json"),
            serde_json::to_vec_pretty(&json!({
                "request": serde_json::from_slice::<Value>(&request)?,
                "response": {"status": 409, "body": body},
                "snapshot_before": serde_json::from_str::<Value>(&before)?,
                "snapshot_after": weights,
                "round_event": event,
            }))?,
        )?;
    }
    Ok(())
}

/// A SIGTERM that arrives as soon as the host has written host.json (a supervisor stopping it right after its start)
/// stops it as any other: exit 0, host.json and the socket removed (ADR-019 decision 10; the CI run of the recovery
/// check met this window).
#[test]
fn a_stop_signal_as_the_host_announces_itself_stops_it_cleanly() -> R {
    let dir = tempfile::tempdir()?;
    let mut child = ChildGuard::spawn(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_PROJECT, dir.path())
            .env(CHILD_TERM_AT_ANNOUNCE, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped()),
    )?;
    let end = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end {
            return Err("the host did not end".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!dir.path().join(".hoh/host.json").exists());
    assert!(!dir.path().join(".hoh/host.sock").exists());
    Ok(())
}

/// A snapshot that reads its input and prints a quiet [`common::quiescent::Snapshot`] for a host without a supervisor.
const QUIET_SNAPSHOT: &str = r#"
import json, sys
sys.stdin.read()
print(json.dumps({"max_seq": 0, "cursor": None, "run_state": "", "pending_triggers": [], "in_flight": [],
                  "unanswered_wakes": [], "pending_outputs": [], "reads": {}, "dump": None}))
"#;

/// A snapshot that never finishes in time: it writes its pid to the file named as its database, then sleeps 10 s.
const SLOW_SNAPSHOT: &str = r#"
import os, sys, time
open(sys.argv[1], "w").write(str(os.getpid()))
time.sleep(10)
"#;

/// FLK-01 (M3 flakes round 2): await_quiescent's bound holds while its snapshot runs. A snapshot still running at the
/// bound is killed and reaped, and the wait ends within the limit plus a small margin with the bound's error.
#[test]
fn await_quiescent_ends_a_slow_snapshot_at_its_bound() -> R {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let pid_file = dir.path().join("snapshot.pid");
    let quiet = Quiet::new("run-1", Watermark::Unsupervised);
    let limit = Duration::from_millis(200);
    let started = Instant::now();
    let got =
        common::quiescent::await_quiescent_by(SLOW_SNAPSHOT, &pid_file, &quiet, limit, |_| true);
    let took = started.elapsed();
    let error = got
        .err()
        .ok_or("a snapshot still running at the bound was accepted")?;
    assert!(
        took < limit + Duration::from_secs(1),
        "the wait took {took:?} for a limit of {limit:?}: {error}"
    );
    assert!(
        error.to_string().contains("not quiescent within"),
        "{error}"
    );
    let pid = std::fs::read_to_string(&pid_file)?;
    assert!(
        !Path::new(&format!("/proc/{}", pid.trim())).exists(),
        "the snapshot {pid} is still there after the wait: not killed and reaped"
    );
    Ok(())
}

/// FLK-01 (M3 flakes round 2): a quiet snapshot judged after the bound is not accepted: the deadline is checked before
/// a snapshot is, so the wait never succeeds past its limit.
#[test]
fn await_quiescent_does_not_accept_a_snapshot_judged_after_its_bound() -> R {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let quiet = Quiet::new("run-1", Watermark::Unsupervised);
    let limit = Duration::from_millis(100);
    let started = Instant::now();
    let got = common::quiescent::await_quiescent_by(
        QUIET_SNAPSHOT,
        &dir.path().join("unused.db"),
        &quiet,
        limit,
        |_| {
            std::thread::sleep(limit + Duration::from_millis(200));
            true
        },
    );
    let took = started.elapsed();
    let error = got.err().ok_or_else(|| {
        format!("a quiet snapshot judged {took:?} into a {limit:?} wait was accepted")
    })?;
    assert!(
        error.to_string().contains("not quiescent within"),
        "{error}"
    );
    Ok(())
}

/// M3J-300: a role's RUNNING attempt (started, its prompt packed) is quiet under `running_roles`, and so is the wake
/// it answers; its attempt before RUNNING, another role's RUNNING attempt and a wake whose turn is not running are
/// not.
#[test]
fn await_quiescent_allows_only_the_running_attempts_of_its_running_roles() -> R {
    use common::quiescent::{Attempt, Snapshot, Wake};
    let attempt = |id: &str, state: &str, role: &str| Attempt {
        attempt_id: format!("{id}/attempt-1"),
        task_id: id.to_owned(),
        state: state.to_owned(),
        role: role.to_owned(),
    };
    let wake = |id: &str, state: &str, role: &str| Wake {
        wake: format!("{id}/wake"),
        attempt_id: format!("{id}/attempt-1"),
        task_id: id.to_owned(),
        state: state.to_owned(),
        role: role.to_owned(),
    };
    let quiet = Quiet {
        running_roles: &["commander"],
        ..Quiet::new("run-1", Watermark::Unsupervised)
    };
    let running = Snapshot {
        max_seq: 0,
        cursor: None,
        run_state: "RUNNING".to_owned(),
        pending_triggers: Vec::new(),
        in_flight: vec![attempt("turn-1", "RUNNING", "commander")],
        unanswered_wakes: vec![wake("turn-1", "RUNNING", "commander")],
        pending_outputs: Vec::new(),
        reads: Default::default(),
        dump: None,
    };
    assert_eq!(running.differences(&quiet), Vec::<String>::new());
    let unquiet = Snapshot {
        in_flight: vec![
            attempt("turn-1", "RUNNING", "commander"),
            attempt("turn-2", "PREPARED", "commander"),
            attempt("turn-3", "STARTING", "commander"),
            attempt("T-1", "RUNNING", "developer"),
        ],
        unanswered_wakes: vec![
            wake("turn-1", "RUNNING", "commander"),
            wake("turn-4", "FAILED", "commander"),
        ],
        ..running.clone()
    };
    let differences = unquiet.differences(&quiet);
    assert_eq!(differences.len(), 4, "{differences:#?}");
    for id in ["turn-2", "turn-3", "T-1", "turn-4"] {
        assert!(
            differences.iter().any(|d| d.contains(id)),
            "{id} not named: {differences:#?}"
        );
    }
    assert!(
        !differences.iter().any(|d| d.contains("turn-1/")),
        "{differences:#?}"
    );
    // Without the role, its RUNNING attempt and its wake are in flight as any other.
    let strict = Quiet::new("run-1", Watermark::Unsupervised);
    assert_eq!(running.differences(&strict).len(), 2);
    Ok(())
}

// CR-062, AC-064-01: exercise the public HTTP routes against committed and indexed facts.
async fn tx_commit(
    host: &Host,
    id: &str,
    run: Option<&str>,
    kind: hoh_core::kinds::ProducedEventKind,
    payload: Value,
) -> R<i64> {
    use hoh_core::persistence::{Commit, Intent, NewEvent};
    let committed = host
        .store()
        .commit(Commit {
            events: vec![NewEvent {
                project_id: host.project_id.clone(),
                event_id: id.into(),
                run_id: run.map(str::to_owned),
                kind,
                payload,
                intent: Intent::Progress,
            }],
            ..Default::default()
        })
        .await?;
    Ok(committed.event_seqs[0])
}

async fn tx_get(host: &Host, path: &str, status: u16, schema: &str) -> R<Value> {
    let reply = call(&To::Tcp(host.port), "GET", path, &host.token, &[]).await?;
    assert_eq!(reply.status, status, "{path}");
    let value = reply.json()?;
    conforms(
        &openapi_schema(&format!("/components/schemas/{schema}"))?,
        &value,
    )?;
    Ok(value)
}

async fn tx_timeline(
    host: &Host,
    path: &str,
    desc: bool,
    h: i64,
    interleave: &mut usize,
) -> R<Vec<Value>> {
    use hoh_core::kinds::ProducedEventKind as K;
    let order = if desc { "desc" } else { "asc" };
    let mut query = format!("{path}&order={order}&watermark={h}");
    let mut rows = Vec::new();
    for _ in 0..20 {
        let page = tx_get(host, &query, 200, "TimelinePage").await?;
        assert_eq!(page["watermark"], h);
        let items = page["items"].as_array().ok_or("items")?;
        assert!(items.len() <= 2);
        rows.extend_from_slice(items);
        let Some(cursor) = page["next_cursor"].as_str() else {
            assert!(page["next_cursor"].is_null());
            return Ok(rows);
        };
        let project = path.starts_with("/v1/timeline?");
        let other = if desc { "asc" } else { "desc" };
        let bad = tx_get(
            host,
            &format!("{path}&order={other}&cursor={cursor}"),
            if project { 400 } else { 404 },
            "Error",
        )
        .await?;
        assert_eq!(
            bad["code"],
            if project {
                "QUERY_INVALID"
            } else {
                "BAD_REQUEST"
            }
        );
        if project {
            assert_eq!(bad["details"]["param"], "cursor");
        }
        *interleave += 1;
        tx_commit(
            host,
            &format!("late-{interleave}"),
            Some("r1"),
            K::SessionStart,
            json!({"role":"developer","role_epoch":7,"session_id":"S"}),
        )
        .await?;
        // The cursor alone must retain H, even after another matching commit.
        query = format!("{path}&order={order}&cursor={cursor}");
    }
    Err("Timeline cursor did not advance".into())
}

#[tokio::test]
async fn t10tx_timeline_desc_h13_union_is_exact() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into()])?;
    python(
        &db(dir.path()),
        r#"import sqlite3,sys
with sqlite3.connect(sys.argv[1]) as c:
    c.execute("INSERT INTO sessions VALUES('S','codex','developer',NULL,NULL,'fixture','{}')")
"#,
        "",
    )?;
    let target = json!({"role_epoch":7,"session_id":"S"});
    let other = json!({"role_epoch":9,"session_id":"X"});
    let ordinary = json!({"role":"developer","role_epoch":7,"session_id":"S"});
    let prepared = |from: &Value, to: &Value| json!({"role":"developer","role_epoch":to["role_epoch"],"from":from,"to":to});
    let mut seqs = Vec::new();
    // Session, H13 session, from, to, both, and an inadmissible cross-side tuple.
    for (n, (kind, payload)) in [
        (K::PublicMessage, ordinary.clone()),
        (K::HandoffPrepared, prepared(&target, &other)),
        (K::SessionStart, ordinary.clone()),
        (K::HandoffPrepared, prepared(&other, &target)),
        (K::HandoffPrepared, prepared(&target, &target)),
        (
            K::HandoffPrepared,
            prepared(
                &json!({"role_epoch":9,"session_id":"S"}),
                &json!({"role_epoch":7,"session_id":"X"}),
            ),
        ),
        (K::PublicMessage, ordinary.clone()),
        (K::SessionStart, ordinary),
    ]
    .into_iter()
    .enumerate()
    {
        seqs.push(tx_commit(&host, &format!("h13-{n}"), Some("r1"), kind, payload).await?);
    }
    let h = seqs[7];
    let mut interleave = 0;
    for (route, selector, indices) in [
        ("/v1/timeline", "session_id=S", vec![1, 2, 3, 4, 5, 6]),
        ("/v1/timeline", "role_epoch=7", vec![1, 2, 3, 4, 5, 6]),
        (
            "/v1/timeline",
            "session_id=S&role_epoch=7",
            vec![1, 2, 3, 4, 6],
        ),
        (
            "/v1/runs/r1/timeline",
            "session_id=S&role_epoch=7",
            vec![1, 2, 3, 4, 6],
        ),
    ] {
        let path = format!(
            "{route}?limit=2&{selector}&after_seq={}&before_seq={}",
            seqs[0], seqs[7]
        );
        let mut asc = tx_timeline(&host, &path, false, h, &mut interleave).await?;
        let expected: Vec<_> = indices.into_iter().map(|i| json!(seqs[i])).collect();
        assert_eq!(
            asc.iter().map(|row| row["seq"].clone()).collect::<Vec<_>>(),
            expected
        );
        asc.reverse();
        assert_eq!(
            tx_timeline(&host, &path, true, h, &mut interleave).await?,
            asc
        );
    }
    let path = "/v1/timeline?limit=2&session_id=S";
    let desc = tx_timeline(&host, path, true, h, &mut interleave).await?;
    assert_eq!(desc.len(), 8);
    assert_eq!(desc[0]["seq"], h);
    assert_eq!(desc[7]["seq"], seqs[0]);
    let bad = tx_get(&host, "/v1/timeline?order=DESC", 400, "Error").await?;
    assert_eq!(bad["details"]["param"], "order");
    assert_eq!(
        tx_get(&host, "/v1/runs/r1/timeline?order=other", 404, "Error").await?["code"],
        "BAD_REQUEST"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn t10tx_input_state_by_id_uses_latest_applied_seq() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into(), "r2".into()])?;
    tx_commit(
        &host,
        "other",
        Some("r1"),
        K::InputQueued,
        json!({"input_id":"x"}),
    )
    .await?;
    let birth = tx_commit(
        &host,
        "accept",
        Some("r1"),
        K::InputAccepted,
        json!({"input_id":"i/2","kind":"STEER","role_epoch":7,"target_role":"developer"}),
    )
    .await?;
    let h0 = tx_commit(
        &host,
        "queued",
        Some("r1"),
        K::InputQueued,
        json!({"input_id":"i/2"}),
    )
    .await?;
    let applied = tx_commit(
        &host,
        "delivery",
        Some("r1"),
        K::InputDelivered,
        json!({"input_id":"i/2","boundary":"turn","attempt_id":"r1/a"}),
    )
    .await?;
    let later = tx_commit(
        &host,
        "apply",
        Some("r1"),
        K::InputApplied,
        json!({"input_id":"i/2"}),
    )
    .await?;
    let rejected = tx_commit(
        &host,
        "reject",
        None,
        K::InputRejected,
        json!({"run_id":"r1","input_id":"i3","reason":"stale"}),
    )
    .await?;
    let path = "/v1/runs/r1/inputs";
    for (h, state) in [(applied, "DELIVERED"), (h0, "QUEUED"), (later, "APPLIED")] {
        let by_id = tx_get(
            &host,
            &format!("{path}?input_id=i%2F2&limit=1&watermark={h}"),
            200,
            "Page",
        )
        .await?;
        assert_eq!(by_id["watermark"], h);
        assert!(by_id["next_cursor"].is_null());
        let full = tx_get(&host, &format!("{path}?watermark={h}"), 200, "Page").await?;
        assert_eq!(by_id["items"], json!([full["items"][1]]));
        let row = &by_id["items"][0];
        assert_eq!(row["input_id"], "i/2");
        assert_eq!(row["accept_seq"], birth);
        assert_eq!(row["last_seq"], h);
        assert_eq!(row["state"], state);
        if h == applied {
            assert_eq!(row["boundary"], "turn");
            assert_eq!(row["attempt_id"], "r1/a");
        }
    }
    let project = tx_get(&host, &format!("{path}?input_id=i3"), 200, "Page").await?;
    assert_eq!(project["watermark"], rejected);
    assert_eq!(project["items"][0]["rejection_reason"], "stale");
    for query in [
        format!("{path}?input_id=i%2F2&watermark={}", birth - 1),
        format!("{path}?input_id=missing"),
        "/v1/runs/r2/inputs?input_id=i3".into(),
    ] {
        let empty = tx_get(&host, &query, 200, "Page").await?;
        assert_eq!(empty["items"], json!([]));
        assert!(empty["next_cursor"].is_null());
    }
    let first = tx_get(&host, &format!("{path}?limit=1"), 200, "Page").await?;
    let cursor = first["next_cursor"].as_str().ok_or("history cursor")?;
    for query in [
        format!("limit=1&input_id=i%2F2&cursor={cursor}"),
        "input_id=".into(),
        "input_id=x&input_id=y".into(),
        format!("input_id=x&watermark={}", rejected + 1),
    ] {
        assert_eq!(
            tx_get(&host, &format!("{path}?{query}"), 404, "Error").await?["code"],
            "BAD_REQUEST"
        );
    }
    assert_eq!(host.store().reader()?.max_seq()?, rejected);
    assert!(host.shutdown().await);
    Ok(())
}

// CR-062 E, AC-005-01, AC-064-01/02. Count bytes on the socket, including
// escaping, array separators and the actual cursor (not a placeholder).
const TX_PAGE_BYTES: usize = 256 * 1024;
const TX_RUN: &str = "/v1/runs/r1/events";
const TX_PROJECT: &str = "/v1/project/events";

async fn tx_page(host: &Host, path: &str) -> R<Value> {
    let reply = call(&To::Tcp(host.port), "GET", path, &host.token, &[]).await?;
    assert_eq!(reply.status, 200, "{path}");
    assert_eq!(reply.header("content-type"), Some("application/json"));
    let page = reply.json()?;
    conforms(&openapi_schema("/components/schemas/EventPage")?, &page)?;
    let n = page["items"].as_array().ok_or("items")?.len();
    assert!(n <= 500);
    assert_eq!(reply.body.len(), page.to_string().len());
    if reply.body.len() > TX_PAGE_BYTES {
        assert_eq!(n, 1);
        assert_eq!(page["oversize"], true);
        let mut plain = page.clone();
        plain.as_object_mut().ok_or("page")?.remove("oversize");
        assert!(plain.to_string().len() > TX_PAGE_BYTES);
    } else {
        assert!(page.get("oversize").is_none());
    }
    Ok(page)
}

fn tx_seqs(page: &Value) -> R<Vec<i64>> {
    page["items"]
        .as_array()
        .ok_or("EventPage items")?
        .iter()
        .map(|e| e["seq"].as_i64().ok_or_else(|| "Event seq".into()))
        .collect()
}

async fn tx_bad(host: &Host, path: &str, param: &str) -> R {
    let project = path.starts_with(TX_PROJECT);
    let error = tx_get(host, path, if project { 400 } else { 404 }, "Error").await?;
    if project {
        assert_eq!(error["code"], "QUERY_INVALID", "{path}");
        assert_eq!(error["details"]["param"], param, "{path}");
    } else {
        assert_eq!(error["code"], "BAD_REQUEST", "{path}");
    }
    Ok(())
}

async fn tx_route_contract(host: &Host, project: bool) -> R {
    let path = if project { TX_PROJECT } else { TX_RUN };
    let api: Value = serde_json::from_str(include_str!("../../../contracts/openapi.json"))?;
    let route = path.replace("r1", "{run_id}");
    let op = &api["paths"][&route]["get"];
    assert_eq!(
        op["operationId"],
        if project {
            "listProjectEvents"
        } else {
            "listRunEvents"
        }
    );
    let mut names = std::collections::BTreeSet::new();
    for p in op["parameters"].as_array().ok_or("parameters")? {
        let param = match p["$ref"].as_str() {
            Some(r) => api.pointer(&r[1..]).ok_or("parameter reference")?,
            None => p,
        };
        assert!(names.insert(param["name"].as_str().ok_or("parameter name")?));
    }
    let mut expected = std::collections::BTreeSet::from([
        "after_seq",
        "before_seq",
        "cursor",
        "kinds",
        "limit",
        "order",
        "watermark",
    ]);
    if !project {
        expected.extend(["run_id", "attempt_id"]);
    }
    assert_eq!(names, expected);
    let responses = &op["responses"];
    assert_eq!(responses.as_object().ok_or("responses")?.len(), 5);
    assert_eq!(
        responses["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/EventPage"
    );
    assert_eq!(
        responses["410"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CursorExpiredError"
    );
    assert_eq!(responses["403"]["$ref"], "#/components/responses/Forbidden");
    for status in ["503", if project { "400" } else { "404" }] {
        assert_eq!(responses[status]["$ref"], "#/components/responses/Error");
    }
    let denied = send(&To::Tcp(host.port), "GET", path, None, &[], &[])
        .await?
        .ok_or("no response")?;
    assert_eq!(denied.status, 403);
    conforms(
        &openapi_schema("/components/schemas/Error")?,
        &denied.json()?,
    )?;
    assert_eq!(denied.json()?["code"], "FORBIDDEN");
    for (q, param) in [
        ("limit=0", "limit"),
        ("limit=501", "limit"),
        ("limit=x", "limit"),
        ("limit=1&limit=1", "limit"),
        ("kinds=", "kinds"),
        ("kinds=,a", "kinds"),
        ("kinds=a,,b", "kinds"),
        ("kinds=a%2C", "kinds"),
        ("kinds=%FF", "kinds"),
        ("order=DESC", "order"),
        ("watermark=-1", "watermark"),
        ("watermark=9223372036854775807", "watermark"),
        ("after_seq=-1", "after_seq"),
        ("before_seq=x", "before_seq"),
        ("cursor=", "cursor"),
        ("cursor=bad", "cursor"),
        ("run_id=r1", "run_id"),
    ] {
        tx_bad(host, &format!("{path}?{q}"), param).await?;
    }
    Ok(())
}

// Exercise both unavailable-index cases in the same real host. Only the
// derived index metadata is fault-injected, leaving the committed log intact.
async fn tx_generation(host: &Host, root: &Path, path: &str) -> R {
    let first = tx_page(host, &format!("{path}?limit=1")).await?;
    let h = first["watermark"].as_i64().ok_or("watermark")?;
    let cursor = first["next_cursor"]
        .as_str()
        .ok_or("expected another page")?;
    let next = format!("{path}?limit=1&cursor={cursor}");
    #[cfg(debug_assertions)]
    {
        host.store().debug_rebuild_ui_index(true).await?;
        let expired = tx_get(host, &next, 410, "CursorExpiredError").await?;
        assert_eq!(expired["code"], "CURSOR_EXPIRED");
        assert_eq!(expired["snapshot_watermark"], h);
        let new = tx_page(host, &format!("{path}?limit=1&watermark={h}")).await?;
        assert_eq!(first["items"], new["items"]);
    }
    let generation = host
        .store()
        .reader()?
        .ui_serving_index_status(h)?
        .generation;
    let update = |change: &str| {
        python(
            &db(root),
            &format!(
                "import sqlite3,sys\nwith sqlite3.connect(sys.argv[1]) as c:\n c.execute('UPDATE ui_index_generations SET {change} WHERE generation={generation}')"
            ),
            "",
        )
    };
    for change in [
        "indexed_through=indexed_through-1",
        "active=0,index_ready=0",
    ] {
        update(change)?;
        let unavailable = tx_get(host, path, 503, "Error").await?;
        assert_eq!(unavailable["code"], "DB_BUSY");
        assert_eq!(unavailable["details"]["reason"], "index_rebuilding");
        assert!(unavailable.get("items").is_none());
        let old = format!("{path}?watermark={}", h - 1);
        if change.starts_with("indexed") {
            assert_eq!(tx_page(host, &old).await?["watermark"], h - 1);
        } else {
            assert_eq!(
                tx_get(host, &old, 503, "Error").await?["details"]["reason"],
                "index_rebuilding"
            );
        }
        tx_bad(host, &format!("{next}x"), "cursor").await?;
    }
    update(&format!("active=1,index_ready=1,indexed_through={h}"))?;
    assert_eq!(tx_page(host, path).await?["watermark"], h);
    Ok(())
}

// The writer uses a fixed-width timestamp. Size a real committed event with
// a known wire length, then verify that length against the returned bytes.
async fn tx_sized(host: &Host, target: usize) -> R<i64> {
    use hoh_core::kinds::ProducedEventKind::PublicMessage;
    use hoh_core::persistence::{EventRow, sse_event_json};
    let seq = host.store().reader()?.max_seq()? + 1;
    let event = EventRow {
        seq,
        project_id: host.project_id.clone(),
        event_id: format!("size-{seq}"),
        run_id: Some("r1".into()),
        kind: "public.message".into(),
        created_at: hoh_core::time::now_rfc3339(),
        payload: json!({"text":"界\n\"","pad":""}),
    };
    let extra = target - sse_event_json(&event).to_string().len();
    let mut payload = event.payload;
    payload["pad"] = json!("x".repeat(extra));
    assert_eq!(
        tx_commit(host, &event.event_id, Some("r1"), PublicMessage, payload).await?,
        seq
    );
    Ok(seq)
}

async fn tx_byte_boundary(host: &Host) -> R {
    for bytes in [TX_PAGE_BYTES - 1, TX_PAGE_BYTES, TX_PAGE_BYTES + 1] {
        let after = host.store().reader()?.max_seq()?;
        let h = after + 2;
        let envelope = json!({"items":[],"watermark":h,"next_cursor":null})
            .to_string()
            .len();
        tx_sized(host, 1024).await?;
        tx_sized(host, bytes - envelope - 1024 - 1).await?;
        let url = format!("{TX_RUN}?after_seq={after}&watermark={h}");
        let page = tx_page(host, &url).await?;
        eprintln!(
            "two-item EventPage {bytes} bytes, first page {} bytes",
            page.to_string().len()
        );
        if bytes <= TX_PAGE_BYTES {
            assert_eq!(tx_seqs(&page)?, [after + 1, h]);
            assert!(page["next_cursor"].is_null());
            assert_eq!(page.to_string().len(), bytes);
        } else {
            assert_eq!(tx_seqs(&page)?, [after + 1]);
            let cursor = page["next_cursor"]
                .as_str()
                .ok_or("missing byte continuation")?;
            let last = tx_page(host, &format!("{url}&cursor={cursor}")).await?;
            assert_eq!(tx_seqs(&last)?, [h]);
            assert!(last["next_cursor"].is_null());
            assert_eq!(envelope + 1025 + last["items"][0].to_string().len(), bytes);
        }
    }
    Ok(())
}

#[tokio::test]
async fn t10tx_run_events_page_contract() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    use hoh_core::persistence::{Commit, Intent, NewEvent};
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into(), "r2".into()])?;
    let start = host.store().reader()?.max_seq()?;
    assert_eq!(
        tx_page(&host, TX_RUN).await?,
        json!({"items":[],"next_cursor":null,"watermark":start})
    );
    tx_route_contract(&host, false).await?;
    assert_eq!(
        tx_get(&host, "/v1/runs/missing/events", 404, "Error").await?["code"],
        "RUN_NOT_FOUND"
    );
    for id in ["", "r2%2Fa"] {
        tx_bad(&host, &format!("{TX_RUN}?attempt_id={id}"), "attempt_id").await?;
    }

    let a = json!({"attempt_id":"r1/a"});
    let mut seq = vec![];
    for (n, (scope, kind, payload)) in [
        (Some("r1"), K::PublicMessage, a.clone()),
        (Some("r1"), K::RunModeChangePending, json!({})),
        (Some("r1"), K::PublicMessage, a.clone()),
        (None, K::PublicMessage, json!({})),
        (Some("r2"), K::PublicMessage, json!({"attempt_id":"r2/a"})),
        (Some("r1"), K::PublicMessage, json!({})),
        (Some("r1"), K::AdapterError, a.clone()),
        (Some("r1"), K::SessionStart, a.clone()),
        (Some("r1"), K::RunModeChanged, json!({})),
        (Some("r1"), K::AdapterError, a.clone()),
    ]
    .into_iter()
    .enumerate()
    {
        seq.push(tx_commit(&host, &format!("scope-{n}"), scope, kind, payload).await?);
    }
    let h = seq[9];
    let path = format!("{TX_RUN}?limit=1");
    let first = tx_page(&host, &path).await?;
    assert_eq!(tx_seqs(&first)?, [seq[0]]);
    assert_eq!(first["watermark"], h);
    let cursor = first["next_cursor"].as_str().ok_or("no Run cursor")?;
    tx_commit(
        &host,
        "late",
        Some("r1"),
        K::RunModeChangePending,
        json!({}),
    )
    .await?;
    let next = format!("{path}&cursor={cursor}");
    let second = tx_page(&host, &next).await?;
    assert_eq!(second["watermark"], h);
    assert_eq!(tx_seqs(&second)?, [seq[1]]);
    assert_eq!(second, tx_page(&host, &next).await?);
    for mismatch in [
        "order=desc",
        "kinds=public.message",
        "attempt_id=r1%2Fa",
        "after_seq=1",
        "before_seq=2",
        "watermark=0",
    ] {
        tx_bad(&host, &format!("{next}&{mismatch}"), "cursor").await?;
    }
    for bad in [
        next.replace("limit=1", "limit=2"),
        next.replacen("r1", "r2", 1),
        format!("{next}x"),
        format!("{TX_PROJECT}?limit=1&cursor={cursor}"),
    ] {
        tx_bad(&host, &bad, "cursor").await?;
    }

    for (filter, ids) in [
        ("", vec![0, 1, 2, 5, 6, 7, 8, 9]),
        ("attempt_id=r1%2Fa", vec![0, 2, 6, 7, 9]),
        (
            "kinds=public.message,adapter.error,public.message",
            vec![0, 2, 5, 6, 9],
        ),
        (
            "kinds=adapter.error%2Cpublic.message&attempt_id=r1%2Fa",
            vec![0, 2, 6, 9],
        ),
    ] {
        for desc in [false, true] {
            let order = if desc { "desc" } else { "asc" };
            let query = format!(
                "{TX_RUN}?{filter}&after_seq={}&before_seq={h}&watermark={h}&order={order}&limit=2",
                seq[0]
            );
            let mut want: Vec<_> = ids
                .iter()
                .filter(|&&i| i != 0 && i != 9)
                .map(|&i| seq[i])
                .collect();
            if desc {
                want.reverse();
            }
            let mut url = query.clone();
            for (n, chunk) in want.chunks(2).enumerate() {
                let page = tx_page(&host, &url).await?;
                assert_eq!(page["watermark"], h);
                assert_eq!(tx_seqs(&page)?, chunk, "{query}");
                if 2 * (n + 1) < want.len() {
                    url = format!(
                        "{query}&cursor={}",
                        page["next_cursor"].as_str().ok_or("missing next page")?
                    );
                } else {
                    assert!(page["next_cursor"].is_null());
                }
            }
        }
    }
    for q in [
        "watermark=0",
        "before_seq=0",
        "after_seq=9223372036854775807",
        "kinds=unknown",
        "attempt_id=missing",
    ] {
        let empty = tx_page(&host, &format!("{TX_RUN}?{q}")).await?;
        assert!(tx_seqs(&empty)?.is_empty() && empty["next_cursor"].is_null());
    }

    // Sparse pending-mode recovery (Q-a) must seek straight across a long
    // unrelated suffix, even with limit=1. Also exercise exact 499/500/501.
    let after = host.store().reader()?.max_seq()?;
    let events = (0..800)
        .map(|n| NewEvent {
            project_id: host.project_id.clone(),
            event_id: format!("range-{n}"),
            run_id: Some("r1".into()),
            kind: K::PublicMessage,
            payload: json!({}),
            intent: Intent::Progress,
        })
        .collect();
    host.store()
        .commit(Commit {
            events,
            ..Default::default()
        })
        .await?;
    for (suffix, size) in [("", 100), ("&limit=499", 499), ("&limit=500", 500)] {
        let page = tx_page(&host, &format!("{TX_RUN}?after_seq={after}{suffix}")).await?;
        assert_eq!(
            tx_seqs(&page)?,
            (after + 1..=after + size).collect::<Vec<_>>()
        );
        assert!(page["next_cursor"].is_string());
    }
    let mode =
        format!("{TX_RUN}?order=desc&limit=1&kinds=run.mode_changed,run.mode_change_pending");
    assert_eq!(tx_seqs(&tx_page(&host, &mode).await?)?, [after]);
    assert_eq!(
        tx_seqs(&tx_page(&host, &format!("{mode}&watermark={h}")).await?)?,
        [seq[8]]
    );
    tx_byte_boundary(&host).await?;
    tx_generation(&host, dir.path(), TX_RUN).await?;
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn t10tx_project_events_page_contract() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into()])?;
    let after = host.store().reader()?.max_seq()?;
    let path = format!("{TX_PROJECT}?after_seq={after}");
    assert_eq!(
        tx_page(&host, &path).await?,
        json!({"items":[],"next_cursor":null,"watermark":after})
    );
    tx_route_contract(&host, true).await?;
    tx_bad(&host, &format!("{path}&attempt_id=r1%2Fa"), "attempt_id").await?;
    let a = tx_commit(&host, "a", None, K::PublicMessage, json!({"run_id":"r1"})).await?;
    tx_commit(&host, "b", Some("r1"), K::PublicMessage, json!({})).await?;
    let c = tx_commit(&host, "c", None, K::AdapterError, json!({})).await?;
    let h = tx_commit(&host, "d", None, K::PublicMessage, json!({})).await?;
    assert_eq!(tx_seqs(&tx_page(&host, &path).await?)?, [a, c, h]);
    assert_eq!(
        tx_seqs(&tx_page(&host, &format!("{path}&before_seq={h}&order=desc")).await?)?,
        [c, a]
    );
    let query = format!("{path}&order=desc&limit=1&kinds=public.message,absent");
    let first = tx_page(&host, &query).await?;
    assert_eq!(first["watermark"], h);
    assert_eq!(tx_seqs(&first)?, [h]);
    assert!(first["items"][0]["run_id"].is_null());
    let cursor = first["next_cursor"].as_str().ok_or("no project cursor")?;
    tx_commit(&host, "late", None, K::PublicMessage, json!({})).await?;
    let next = format!("{query}&cursor={cursor}");
    let last = tx_page(&host, &next).await?;
    assert_eq!(last["watermark"], h);
    assert_eq!(tx_seqs(&last)?, [a]);
    assert!(last["items"][0]["run_id"].is_null());
    assert!(last["next_cursor"].is_null());
    for bad in [
        next.replace("desc", "asc"),
        next.replace("public.message", "adapter.error"),
        next.replace("limit=1", "limit=2"),
        format!("{next}x"),
        format!("{next}&watermark=0"),
        next.replace(TX_PROJECT, TX_RUN),
    ] {
        tx_bad(&host, &bad, "cursor").await?;
    }
    tx_generation(&host, dir.path(), TX_PROJECT).await?;
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn t10tx_oversize_event_is_alone_on_its_page() -> R {
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into()])?;
    let start = host.store().reader()?.max_seq()?;
    let mut original = vec![];
    // CR062-R-100: in particular, exercise all three original counterexamples
    // (262143/4/5-byte Events when the envelope is 45 bytes).
    for bytes in [
        262188,
        262189,
        262190,
        TX_PAGE_BYTES - 1,
        TX_PAGE_BYTES,
        TX_PAGE_BYTES + 1,
    ] {
        let after = host.store().reader()?.max_seq()?;
        let h = after + 1;
        let envelope = json!({"items":[],"watermark":h,"next_cursor":null})
            .to_string()
            .len();
        tx_sized(&host, bytes - envelope).await?;
        let mut page = tx_page(&host, &format!("{TX_RUN}?after_seq={after}&watermark={h}")).await?;
        assert_eq!(tx_seqs(&page)?, [h]);
        assert!(page["next_cursor"].is_null());
        assert_eq!(
            page.as_object_mut().ok_or("page")?.remove("oversize"),
            (bytes > TX_PAGE_BYTES).then_some(json!(true))
        );
        assert_eq!(page.to_string().len(), bytes);
        let event = &page["items"][0];
        assert_eq!(event.to_string().len(), bytes - envelope);
        eprintln!(
            "Event {} bytes, page {bytes} bytes before flag",
            event.to_string().len()
        );
        original.push(event.clone());
    }
    // Real cursor overhead can make an otherwise ordinary Event oversize.
    // All six must still arrive intact, individually, followed by a small item.
    let end = tx_sized(&host, 1024).await?;
    let base = format!("{TX_RUN}?after_seq={start}");
    let mut url = base.clone();
    for event in original {
        let page = tx_page(&host, &url).await?;
        assert_eq!(page["oversize"], true);
        assert!(page["items"][0] == event, "event {} changed", event["seq"]);
        let cursor = page["next_cursor"]
            .as_str()
            .ok_or("dropped following Event")?;
        url = format!("{base}&cursor={cursor}");
    }
    let last = tx_page(&host, &url).await?;
    assert_eq!(tx_seqs(&last)?, [end]);
    assert!(last["next_cursor"].is_null());
    assert!(last.get("oversize").is_none());
    assert!(host.shutdown().await);
    Ok(())
}

// Keep the original data bytes here: parsing and reserializing would mask
// differences in field order or escaping between the two transports.
async fn tx_sse_data(host: &Host, after: i64, count: usize) -> R<Vec<String>> {
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    tcp.write_all(&request_bytes(
        &To::Tcp(host.port),
        "GET",
        &format!("/v1/events?after={after}"),
        Some(&host.token),
        &[],
        &[],
    ))
    .await?;
    let mut buf = [0; 8192];
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = tcp.read(&mut buf).await?;
            if n == 0 {
                return Err("SSE ended early".into());
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some(reply) = parse(&raw)? {
                assert_eq!(reply.status, 200);
                let text = String::from_utf8_lossy(&reply.body);
                let data: Vec<_> = text
                    .split("\n\n")
                    .take_while(|b| !b.is_empty())
                    .filter_map(|b| {
                        b.lines()
                            .find_map(|l| l.strip_prefix("data: "))
                            .filter(|s| serde_json::from_str::<Value>(s).is_ok())
                            .map(str::to_owned)
                    })
                    .collect();
                if data.len() >= count {
                    return Ok(data);
                }
            }
        }
    })
    .await?
}

#[tokio::test]
async fn t10tx_event_page_items_equal_the_sse_events() -> R {
    use hoh_core::kinds::ProducedEventKind as K;
    let dir = tempfile::tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    seed_runs(&host, dir.path(), &["r1".into()])?;
    let after = host.store().reader()?.max_seq()?;
    tx_commit(
        &host,
        "pub",
        Some("r1"),
        K::PublicMessage,
        json!({"attempt_id":"r1/a","text":"雪\n\"\\","extra":[1,null,true]}),
    )
    .await?;
    tx_commit(
        &host,
        "project",
        None,
        K::AdapterError,
        json!({"error":"audit-only","message":"public"}),
    )
    .await?;
    tx_commit(
        &host,
        "agent",
        Some("r1"),
        K::AdapterError,
        json!({"error":"audit-only","attempt_id":"r1/a"}),
    )
    .await?;
    let data = tx_sse_data(&host, after, 3).await?;
    assert_eq!(data.len(), 3);
    for (path, ids) in [(TX_RUN, vec![0, 2]), (TX_PROJECT, vec![1])] {
        let reply = call(
            &To::Tcp(host.port),
            "GET",
            &format!("{path}?after_seq={after}"),
            &host.token,
            &[],
        )
        .await?;
        assert_eq!(reply.status, 200, "{path}");
        conforms(
            &openapi_schema("/components/schemas/EventPage")?,
            &reply.json()?,
        )?;
        let wire = String::from_utf8(reply.body)?;
        let expected = ids
            .iter()
            .map(|&i: &usize| data[i].as_str())
            .collect::<Vec<_>>()
            .join(",");
        assert!(wire.contains(&format!("\"items\":[{expected}]")), "{wire}");
        assert!(!wire.contains("audit-only"));
        assert!(wire.contains("raw_audit_only"));
    }
    assert!(host.shutdown().await);
    Ok(())
}

// Two fresh projects can have identical Run ids, query, seqs and generation.
// Neither route may accept the other project's position as its own.
#[tokio::test]
async fn t10tx_event_cursor_binds_the_host_project() -> R {
    use hoh_core::kinds::ProducedEventKind::PublicMessage;
    let left = tempfile::tempdir()?;
    let right = tempfile::tempdir()?;
    let a = Host::start(config(left.path())).await?;
    let b = Host::start(config(right.path())).await?;
    assert_ne!(a.project_id, b.project_id);
    for (host, dir) in [(&a, left.path()), (&b, right.path())] {
        seed_runs(host, dir, &["r1".into()])?;
        for (id, run) in [("p", None), ("r", Some("r1"))] {
            for i in 0..2 {
                tx_commit(host, &format!("{id}{i}"), run, PublicMessage, json!({})).await?;
            }
        }
    }
    for scope in [TX_PROJECT, TX_RUN] {
        let path = format!("{scope}?kinds=public.message&limit=1");
        let first = tx_page(&a, &path).await?;
        let other = tx_page(&b, &path).await?;
        assert_eq!(first["watermark"], other["watermark"]);
        assert_eq!(tx_seqs(&first)?, tx_seqs(&other)?);
        let cursor = first["next_cursor"].as_str().ok_or("missing cursor")?;
        let next = format!("{path}&cursor={cursor}");
        assert_eq!(tx_seqs(&tx_page(&a, &next).await?)?.len(), 1);
        tx_bad(&b, &next, "cursor").await?;
    }
    assert!(a.shutdown().await);
    assert!(b.shutdown().await);
    Ok(())
}
