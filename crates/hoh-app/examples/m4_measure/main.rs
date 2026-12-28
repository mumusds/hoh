//! The M4 release measurement's candidate-side tool (docs/adr/ADR-042.md decisions 1 and 2), built by `release_build`
//! in its own cargo invocation (`cargo build --release --locked --offline -p hoh-app --example m4_measure`, decision 3:
//! the measured `hoh` is built alone). It is never a client of the product's private modules: what it reads of a host
//! goes through the public HTTP API.
//!
//! - `m4_measure spec-index`: in the scripted CTO's turn (the working directory is the project), the product's own
//!   index generator over the two setup sources or the single M4 fixture source, written to `docs/spec/index.json`
//!   (`hoh_core::specindex`, as the debug setup proof's test binary does).
//! - `m4_measure agent --rate R --count N --bytes B [--setsid-descendant] [--load-id I] --session S --record F --ident J`:
//!   the load of the Developer turn (decision 1 负载生产者). It first leaves a `setsid sleep` descendant for the cleanup proof,
//!   appends its identity, the descendant's and its clock's (boot_id, time namespace) to F, then writes N native
//!   Claude stream-json lines at R/s on absolute CLOCK_MONOTONIC deadlines, each with B bytes of public text that start
//!   with `m4s:<k>:<emit_mono_ns>`. It never reads stdin (the adapter has closed it).
//! - `m4_measure drive --dir D --path P --project J --after A --host-identity H --agent-record F --exec E`: decision
//!   2's driver, in its literal scope. It writes D/ready.json and waits for D/release; asserts the auth shape; opens
//!   the fast, slow and reconnect streams from `after=A` (D/streams.json); takes the load Run from D/load.json; sends
//!   100 STEER inputs to the developer, 1/s; pauses the slow stream at +10 s for 30 s; reconnects near marker 5000 by
//!   Last-Event-ID; reads H from the Run after the load, replays from A on a fourth stream, checks the 409 conflict,
//!   cancels the Run and waits for every input's fate; closes the four streams in order, each claiming its host.log
//!   `sse.stream_ended` line; writes D/result.json and the sample files. Exit 0 only when its own verdicts all pass
//!   (a cross-check: scripts/product/m4measure/derive.py decides).
//! - `m4_measure slow --dir D --project P --run RUN --host-pid N --host-start T --exec E --count K --rate R`: the measuring
//!   client of the slow-client pair (M4-T10 S3-A R6, [`slow`]).
//! - `m4_measure tui --dir D --project P --run RUN --hoh HOH --tui-unit U --slice S ...`: the release TUI driver (M4-T10
//!   S2-B, [`tui`]): the outer terminal of `hoh attach RUN` in its own literal scope, closed-loop input samples on the
//!   driver's clock, the screen record; it records its section's calls ([`tui_env`]).
//! - `m4_measure detach --dir D --project P --run RUN --hoh HOH --tui-units U1,..,U8 --slice S ... --arm FIFO --edge FIFO`:
//!   eight such TUIs behind one proxy, detached one after the other while the product's writer is busy ([`tui::eight`]).
//! - `m4_measure paste --dir D --project P --run RUN --hoh HOH --tui-unit U --slice S`: the outer terminal of the paste
//!   RSS sub-case (M4-T07 S5b, [`paste`]): an idle window, an unfinished 64 MiB paste, a settle window, the answer.
//! - `m4_measure proxy --project P --log L --capture DIR --token-file T --ready F --parent PID`: the counting proxy on
//!   the TUI's host socket ([`proxy`]), started by the TUI driver; it records its relays' calls ([`proxy_env`]).
//! - `m4_measure replay --dir D [--log L] [--out F] [--seed N]`: re-runs the proxy's relays and the driver's section
//!   over their recorded calls and writes `D/replay.json` ([`proxy_replay`], [`tui_replay`]; DC-T10S2B-OBS r6 A1.1).
//! - `m4_measure stats --project P --hoh H`: what the product's query function does for the recorded timeline requests
//!   over the stopped clone ([`stats`], M4-T10 S4 R3.9).
//! - `m4_measure schema`: prints the one closed table of what both producers seal ([`schema`], Amendment 6 C9.1).
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

mod block;
mod parts;
mod paste;
mod proxy;
mod proxy_env;
mod proxy_replay;
mod schema;
mod screen;
mod slow;
mod stats;
mod tui;
mod tui_env;
mod tui_replay;

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECOND: i64 = 1_000_000_000;
const SUBSCENARIOS: [&str; 4] = ["sse_fast", "sse_slow", "sse_reconnect", "sse_conflict"];

// ---- shared --------------------------------------------------------------------------------------------------------

fn spec_index(project: &Path) -> R {
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(project.join("docs/spec"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "md") {
            sources.push(hoh_core::specindex::Source {
                path: path.strip_prefix(project)?.to_string_lossy().into_owned(),
                bytes: std::fs::read(path)?,
            });
        }
    }
    sources.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<&str> = sources.iter().map(|source| source.path.as_str()).collect();
    if paths != ["docs/spec/m4.md", "docs/spec/spec.md"] && paths != ["docs/spec/m4-fixture.md"] {
        return Err(format!(
            "docs/spec holds {paths:?}, expected m4.md + spec.md or just m4-fixture.md"
        )
        .into());
    }
    let index = hoh_core::specindex::generate_index(&sources)?;
    std::fs::write(project.join(hoh_core::specindex::PATH), index.bytes())?;
    Ok(())
}

/// `--name value` options and bare `--flag`s.
struct Args(BTreeMap<String, Option<String>>);

impl Args {
    fn parse(argv: &[String]) -> R<Self> {
        let mut out = BTreeMap::new();
        let mut i = 0;
        while i < argv.len() {
            let name = argv[i]
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {:?}", argv[i]))?;
            let value = argv.get(i + 1).filter(|v| !v.starts_with("--")).cloned();
            i += if value.is_some() { 2 } else { 1 };
            out.insert(name.to_owned(), value);
        }
        Ok(Self(out))
    }
    fn get(&self, name: &str) -> R<&str> {
        self.0
            .get(name)
            .and_then(|v| v.as_deref())
            .ok_or_else(|| format!("--{name} is required").into())
    }
    fn num<T: std::str::FromStr>(&self, name: &str) -> R<T>
    where
        T::Err: std::fmt::Display,
    {
        self.get(name)?
            .parse()
            .map_err(|e| format!("--{name}: {e}").into())
    }
    fn flag(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

/// pid and /proc/<pid>/stat start time (field 22, as text) of a live process.
fn identity(pid: u32) -> R<Value> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let start = stat
        .rsplit_once(')')
        .ok_or("stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("starttime")?
        .to_owned();
    Ok(json!({"pid": pid, "start_time": start}))
}

/// The clock identity decision 2 compares between agent and driver: one boot, one time namespace.
fn clock() -> R<Value> {
    Ok(json!({
        "boot_id": std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "time_ns": std::fs::read_link("/proc/self/ns/time")?.to_string_lossy(),
    }))
}

fn write_json(path: &Path, value: &Value) -> R {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

fn wait_file(path: &Path, limit: Duration) -> R<Value> {
    let end = parts::mono_ns() + i64::try_from(limit.as_nanos())?;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(value) = serde_json::from_str(&text)
        {
            return Ok(value);
        }
        if parts::mono_ns() > end {
            return Err(format!("{} did not appear within {limit:?}", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- agent ---------------------------------------------------------------------------------------------------------

fn agent(args: &Args) -> R {
    match args.0.get("mode").and_then(|v| v.as_deref()) {
        Some("block") => {
            let record = args
                .0
                .get("record")
                .and_then(|v| v.as_deref())
                .map(Path::new);
            let response_id = args
                .0
                .get("response-id")
                .and_then(|v| v.as_deref())
                .unwrap_or("m4_block");
            return block::run_agent(
                args.get("kind")?,
                args.num("bytes")?,
                args.num("delta-bytes")?,
                args.get("marker-prefix")?,
                response_id,
                record,
            );
        }
        None | Some("load") => {}
        Some(other) => return Err(format!("unknown --mode {other:?}").into()),
    }
    let load = if args.flag("load-id") {
        Some(parts::load_id(args.get("load-id")?)?)
    } else {
        None
    };
    let descendant = if args.flag("setsid-descendant") {
        // setsid(1) calls setsid() itself when it is no group leader (a spawned child is not): one pid, its own session.
        let child = std::process::Command::new("setsid")
            .args(["sleep", "3600"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        identity(child.id())?
    } else {
        Value::Null
    };
    let ident: Value = serde_json::from_str(args.get("ident")?)?;
    let record = json!({"ident": ident, "process": identity(std::process::id())?, "descendant": descendant,
                        "clock": clock()?, "started_mono_ns": parts::mono_ns()});
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(args.get("record")?)?;
    file.write_all(format!("{record}\n").as_bytes())?;
    drop(file);
    if args.flag("release") {
        // S3-A R2: the orchestrator reads from /proc who this process is before its first line, then lets it go, by name
        // (T10S3P1-R-104).
        let given = wait_file(Path::new(args.get("release")?), Duration::from_secs(30))?;
        let mine = json!({"burst": load, "pid": record["process"]["pid"], "start_time": record["process"]["start_time"]});
        if ["burst", "pid", "start_time"]
            .iter()
            .any(|k| given[k] != mine[k])
        {
            return Err(format!("another process's release: {given}, not {mine}").into());
        }
    }
    let mut out = std::io::stdout().lock();
    let emitted = parts::emit_load(
        &mut out,
        args.num("rate")?,
        args.num("count")?,
        args.num("bytes")?,
        args.get("session")?,
        load,
    )?;
    if args.flag("ledger") {
        let rows: Vec<_> = emitted
            .iter()
            .map(|e| {
                [
                    i64::try_from(e.k).unwrap_or(0),
                    e.deadline_ns,
                    e.emit_ns,
                    e.flushed_ns,
                ]
            })
            .collect();
        write_json(Path::new(args.get("ledger")?), &json!(rows))?;
    }
    Ok(())
}

// ---- HTTP over the TCP listener (one Host, the token, no Origin, no Authorization: decision 2 请求形状) ----------

#[derive(Clone)]
struct Host {
    port: u16,
    token: String,
}

impl Host {
    fn host_header(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
}

struct Head {
    status: u16,
    chunked: bool,
    length: Option<usize>,
}

fn send(
    host: &Host,
    method: &str,
    path: &str,
    token: Option<&str>,
    host_header: &str,
    extra: &[(&str, String)],
    body: Option<&Value>,
) -> R<TcpStream> {
    let mut stream = TcpStream::connect(("127.0.0.1", host.port))?;
    stream.set_nodelay(true)?;
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: {host_header}\r\n");
    if let Some(token) = token {
        text.push_str(&format!("X-HoH-Token: {token}\r\n"));
    }
    for (name, value) in extra {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    let body = body.map(Value::to_string);
    if let Some(body) = &body {
        text.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    text.push_str("Connection: close\r\n\r\n");
    if let Some(body) = &body {
        text.push_str(body);
    }
    stream.write_all(text.as_bytes())?;
    Ok(stream)
}

/// The response head, and what of the body was read with it.
fn read_head(stream: &mut TcpStream) -> R<(Head, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut piece = [0u8; 4096];
    loop {
        let n = stream.read(&mut piece)?;
        if n == 0 {
            return Err("connection closed before the response head".into());
        }
        buf.extend_from_slice(&piece[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut response = httparse::Response::new(&mut headers);
        if let httparse::Status::Complete(len) = response.parse(&buf)? {
            let mut head = Head {
                status: response.code.ok_or("no status")?,
                chunked: false,
                length: None,
            };
            for h in response.headers.iter() {
                let value = String::from_utf8_lossy(h.value).to_ascii_lowercase();
                if h.name.eq_ignore_ascii_case("transfer-encoding") && value.contains("chunked") {
                    head.chunked = true;
                }
                if h.name.eq_ignore_ascii_case("content-length") {
                    head.length = value.trim().parse().ok();
                }
            }
            return Ok((head, buf[len..].to_vec()));
        }
    }
}

fn request(
    host: &Host,
    method: &str,
    path: &str,
    token: Option<&str>,
    host_header: &str,
    extra: &[(&str, String)],
    body: Option<&Value>,
) -> R<(u16, Value)> {
    let mut stream = send(host, method, path, token, host_header, extra, body)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let (head, mut rest) = read_head(&mut stream)?;
    let mut body = Vec::new();
    if head.chunked {
        let mut chunked = parts::Chunked::default();
        let mut piece = vec![0u8; 65536];
        chunked.feed(&rest, &mut body)?;
        while !chunked.done {
            let n = stream.read(&mut piece)?;
            if n == 0 {
                break;
            }
            chunked.feed(&piece[..n], &mut body)?;
        }
    } else if let Some(length) = head.length {
        while rest.len() < length {
            let mut piece = vec![0u8; length - rest.len()];
            let n = stream.read(&mut piece)?;
            if n == 0 {
                break;
            }
            rest.extend_from_slice(&piece[..n]);
        }
        body = rest;
    } else {
        stream.read_to_end(&mut rest)?;
        body = rest;
    }
    Ok((
        head.status,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    ))
}

fn api(host: &Host, method: &str, path: &str, body: Option<&Value>) -> R<(u16, Value)> {
    request(
        host,
        method,
        path,
        Some(&host.token),
        &host.host_header(),
        &[],
        body,
    )
}

/// A command for Run `run`, its expected revision read from the Run and resubmitted on STALE_REVISION (at most 20).
fn submit(host: &Host, run: &str, kind: &str, key: &str, payload: Value) -> R<Value> {
    let mut tries = Vec::new();
    for attempt in 0..20 {
        let (_, snapshot) = api(host, "GET", &format!("/v1/runs/{run}"), None)?;
        let command_id = format!("{key}-{attempt}");
        let body = json!({"schema_version": "1.0", "command_id": command_id, "idempotency_key": command_id,
                          "expected_revision": snapshot["revision"], "run_id": run, "kind": kind, "payload": payload});
        let (status, answer) = api(host, "POST", "/v1/commands", Some(&body))?;
        tries.push(json!({"status": status, "answer": answer, "mono_ns": parts::mono_ns()}));
        if status == 409 && answer["code"] == "STALE_REVISION" {
            continue;
        }
        return Ok(
            json!({"status": status, "command_id": answer["command_id"].as_str().unwrap_or(&command_id),
                         "answer": answer, "tries": tries}),
        );
    }
    Ok(json!({"status": 409, "command_id": null, "tries": tries}))
}

// ---- streams -------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Ev {
    seq: i64,
    recv_ns: i64,
    kind: String,
    run: Option<String>,
    payload: Value,
    marker: Option<(u64, i64)>,
    text_bytes: usize,
}

impl Ev {
    fn of(frame: &parts::Frame, recv_ns: i64) -> R<Self> {
        let data: Value = serde_json::from_str(&frame.data)?;
        let seq = frame
            .id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .or_else(|| data["seq"].as_i64())
            .ok_or("an event without seq")?;
        let mut payload = data["payload"].clone();
        let text = payload["text"].as_str().unwrap_or("");
        let marker = parts::parse_marker(text);
        let text_bytes = text.len();
        if let Some(object) = payload.as_object_mut() {
            object.remove("text");
        }
        Ok(Self {
            seq,
            recv_ns,
            kind: data["kind"].as_str().unwrap_or("").to_owned(),
            run: data["run_id"].as_str().map(str::to_owned),
            payload,
            marker,
            text_bytes,
        })
    }
    fn of_run(&self, run: &str) -> bool {
        self.run.as_deref() == Some(run) || self.payload["run_id"] == run
    }
}

#[derive(Debug, Default)]
struct Log {
    events: Vec<Ev>,
    eof: bool,
    rst: bool,
    error: Option<String>,
    /// The slow stream's pause: when it stopped reading and when it resumed (CLOCK_MONOTONIC ns).
    paused: Option<(i64, i64)>,
    /// The reconnect stream: last seq before its active close, the marker then, the Last-Event-ID it sent, its
    /// stream_ended claim and the second connection's status.
    reconnect: Option<Value>,
}

impl Log {
    fn last_seq(&self) -> i64 {
        self.events.last().map_or(0, |e| e.seq)
    }
}

/// What the streams share: the load's start (first marker on the fast stream), the host.log lines.
struct Shared {
    load_start_ns: AtomicI64,
    ended: Mutex<Vec<(String, i64)>>,
    stop: AtomicBool,
}

struct Stream {
    log: Arc<Mutex<Log>>,
    socket: Arc<Mutex<TcpStream>>,
    closing: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Fast,
    Slow,
    Reconnect,
    Fourth,
}

fn open_events(
    host: &Host,
    after: Option<i64>,
    last_event_id: Option<i64>,
) -> R<(TcpStream, Vec<u8>, u16)> {
    let path = after.map_or_else(
        || "/v1/events".to_owned(),
        |a| format!("/v1/events?after={a}"),
    );
    let mut extra = vec![("Accept", "text/event-stream".to_owned())];
    if let Some(id) = last_event_id {
        extra.push(("Last-Event-ID", id.to_string()));
    }
    let mut stream = send(
        host,
        "GET",
        &path,
        Some(&host.token),
        &host.host_header(),
        &extra,
        None,
    )?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let (head, rest) = read_head(&mut stream)?;
    if head.status != 200 || !head.chunked {
        return Err(format!(
            "GET {path}: status {} (chunked {})",
            head.status, head.chunked
        )
        .into());
    }
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    Ok((stream, rest, head.status))
}

/// Wait for a new `sse.stream_ended` line after `baseline` lines, at most 10 s (decision 2): the claim, or None.
fn claim(shared: &Shared, baseline: usize) -> Option<(String, i64)> {
    let end = parts::mono_ns() + 10 * SECOND;
    while parts::mono_ns() < end {
        if let Some(line) = shared
            .ended
            .lock()
            .ok()
            .and_then(|l| l.get(baseline).cloned())
        {
            return Some(line);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

fn ended_count(shared: &Shared) -> usize {
    shared.ended.lock().map_or(0, |l| l.len())
}

struct Reader {
    role: Role,
    host: Host,
    shared: Arc<Shared>,
    log: Arc<Mutex<Log>>,
    socket: Arc<Mutex<TcpStream>>,
    closing: Arc<AtomicBool>,
    reconnect_at: u64,
}

impl Reader {
    fn run(self, mut stream: TcpStream, leftover: Vec<u8>) {
        let mut chunked = parts::Chunked::default();
        let mut sse = parts::SseParser::default();
        let mut piece = vec![0u8; 1 << 16];
        let mut pending = leftover;
        let mut reconnected = self.role != Role::Reconnect;
        loop {
            if !pending.is_empty() {
                if let Err(error) = self.absorb(&mut chunked, &mut sse, &pending) {
                    self.fail(error.to_string());
                    return;
                }
                pending.clear();
            }
            if self.role == Role::Slow {
                self.maybe_pause();
            }
            if !reconnected && self.should_reconnect() {
                reconnected = true;
                match self.reconnect(&stream) {
                    Ok((next, rest)) => {
                        stream = next;
                        chunked = parts::Chunked::default();
                        sse = parts::SseParser::default();
                        pending = rest;
                        continue;
                    }
                    Err(error) => {
                        self.fail(format!("reconnect: {error}"));
                        return;
                    }
                }
            }
            match stream.read(&mut piece) {
                Ok(0) => {
                    if !self.closing.load(Ordering::SeqCst)
                        && let Ok(mut log) = self.log.lock()
                    {
                        log.eof = true;
                    }
                    return;
                }
                Ok(n) => pending.extend_from_slice(&piece[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => {
                    if !self.closing.load(Ordering::SeqCst)
                        && let Ok(mut log) = self.log.lock()
                    {
                        if e.kind() == std::io::ErrorKind::ConnectionReset {
                            log.rst = true;
                        }
                        log.error = Some(e.to_string());
                    }
                    return;
                }
            }
        }
    }

    fn fail(&self, error: String) {
        if let Ok(mut log) = self.log.lock() {
            log.error = Some(error);
        }
    }

    fn absorb(&self, chunked: &mut parts::Chunked, sse: &mut parts::SseParser, input: &[u8]) -> R {
        let mut decoded = Vec::new();
        chunked.feed(input, &mut decoded)?;
        let frames = sse.feed(&decoded)?;
        if frames.is_empty() {
            return Ok(());
        }
        // The receive time of a frame is read when it has been parsed (decision 2's end point).
        let now = parts::mono_ns();
        let mut events = Vec::with_capacity(frames.len());
        for frame in &frames {
            events.push(Ev::of(frame, now)?);
        }
        if self.role == Role::Fast && events.iter().any(|e| e.marker.is_some()) {
            let _ = self.shared.load_start_ns.compare_exchange(
                0,
                now,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
        self.log
            .lock()
            .map_err(|_| "log lock")?
            .events
            .extend(events);
        Ok(())
    }

    /// The slow stream stops reading 10 s after the load started, for 30 s (decision 2 sse_slow).
    fn maybe_pause(&self) {
        let start = self.shared.load_start_ns.load(Ordering::SeqCst);
        let paused = self.log.lock().map_or(true, |l| l.paused.is_some());
        if start == 0 || paused || parts::mono_ns() < start + 10 * SECOND {
            return;
        }
        let at = parts::mono_ns();
        let _ = parts::sleep_until(at + 30 * SECOND);
        if let Ok(mut log) = self.log.lock() {
            log.paused = Some((at, parts::mono_ns()));
        }
    }

    fn should_reconnect(&self) -> bool {
        self.log.lock().is_ok_and(|l| {
            l.events
                .iter()
                .rev()
                .take(64)
                .any(|e| e.marker.is_some_and(|(k, _)| k >= self.reconnect_at))
        })
    }

    /// Close the old connection, claim its stream_ended line, then reconnect with `Last-Event-ID: <last seq>`.
    fn reconnect(&self, old: &TcpStream) -> R<(TcpStream, Vec<u8>)> {
        let (last, marker) = {
            let log = self.log.lock().map_err(|_| "log lock")?;
            let marker = log
                .events
                .iter()
                .rev()
                .find_map(|e| e.marker.map(|(k, _)| k))
                .unwrap_or(0);
            (log.last_seq(), marker)
        };
        let baseline = ended_count(&self.shared);
        let closed_ns = parts::mono_ns();
        old.shutdown(Shutdown::Both)?;
        let line = claim(&self.shared, baseline);
        let mut record = json!({"last_seq": last, "marker_at_disconnect": marker, "closed_mono_ns": closed_ns,
            "baseline": baseline, "stream_ended": line.as_ref().map(|(l, at)| json!({"line": l, "mono_ns": at})),
            "last_event_id": last});
        let opened = open_events(&self.host, None, Some(last));
        let result = match opened {
            Ok((stream, rest, status)) => {
                record["status"] = json!(status);
                record["reopened_mono_ns"] = json!(parts::mono_ns());
                if let Ok(clone) = stream.try_clone()
                    && let Ok(mut socket) = self.socket.lock()
                {
                    *socket = clone;
                }
                Ok((stream, rest))
            }
            Err(error) => {
                record["error"] = json!(error.to_string());
                Err(error)
            }
        };
        if line.is_none() {
            record["claim_timeout"] = json!(true);
        }
        if let Ok(mut log) = self.log.lock() {
            log.reconnect = Some(record);
        }
        result
    }
}

fn start_stream(
    host: &Host,
    shared: &Arc<Shared>,
    role: Role,
    after: i64,
    reconnect_at: u64,
) -> R<Stream> {
    let (stream, rest, _) = open_events(host, Some(after), None)?;
    let socket = Arc::new(Mutex::new(stream.try_clone()?));
    let log = Arc::new(Mutex::new(Log::default()));
    let closing = Arc::new(AtomicBool::new(false));
    let reader = Reader {
        role,
        host: host.clone(),
        shared: shared.clone(),
        log: log.clone(),
        socket: socket.clone(),
        closing: closing.clone(),
        reconnect_at,
    };
    let thread = std::thread::Builder::new()
        .name("m4-sse".to_owned())
        .spawn(move || reader.run(stream, rest))?;
    Ok(Stream {
        log,
        socket,
        closing,
        thread: Some(thread),
    })
}

type Snapshot = (
    Vec<Ev>,
    bool,
    bool,
    Option<String>,
    Option<(i64, i64)>,
    Option<Value>,
);

impl Stream {
    fn snapshot(&self) -> R<Snapshot> {
        let l = self.log.lock().map_err(|_| "log lock")?;
        Ok((
            l.events.clone(),
            l.eof,
            l.rst,
            l.error.clone(),
            l.paused,
            l.reconnect.clone(),
        ))
    }
    fn last_seq(&self) -> i64 {
        self.log.lock().map_or(0, |l| l.last_seq())
    }
    /// Close this stream and claim the host.log line its end writes (decision 2's ordered close).
    fn close(&mut self, shared: &Shared) -> Value {
        let baseline = ended_count(shared);
        let at = parts::mono_ns();
        self.closing.store(true, Ordering::SeqCst);
        if let Ok(socket) = self.socket.lock() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let line = claim(shared, baseline);
        json!({"closed_mono_ns": at, "baseline": baseline,
               "line": line.as_ref().map(|(l, _)| l.clone()),
               "gauges": line.as_ref().and_then(|(l, _)| parts::stream_ended(l)),
               "claimed_mono_ns": line.as_ref().map(|(_, t)| *t), "timeout": line.is_none()})
    }
}

/// Follow host.log from its end now, through rotations (the old segment's descriptor is read out first), keeping
/// every `sse.stream_ended` line and when it was read.
fn tail_host_log(path: PathBuf, shared: Arc<Shared>) -> R<std::thread::JoinHandle<()>> {
    use std::io::{Seek as _, SeekFrom};
    use std::os::unix::fs::MetadataExt as _;
    let mut file = std::fs::File::open(&path)?;
    file.seek(SeekFrom::End(0))?;
    Ok(std::thread::Builder::new()
        .name("m4-host-log".to_owned())
        .spawn(move || {
            let mut partial = Vec::new();
            let mut piece = vec![0u8; 65536];
            let mut take = |file: &mut std::fs::File, partial: &mut Vec<u8>| {
                while let Ok(n) = file.read(&mut piece) {
                    if n == 0 {
                        break;
                    }
                    partial.extend_from_slice(&piece[..n]);
                }
                while let Some(end) = partial.iter().position(|&b| b == b'\n') {
                    let line = String::from_utf8_lossy(&partial[..end]).into_owned();
                    partial.drain(..=end);
                    if line.contains("sse.stream_ended")
                        && let Ok(mut ended) = shared.ended.lock()
                    {
                        ended.push((line, parts::mono_ns()));
                    }
                }
            };
            while !shared.stop.load(Ordering::SeqCst) {
                take(&mut file, &mut partial);
                let rotated = std::fs::metadata(&path)
                    .ok()
                    .zip(file.metadata().ok())
                    .is_some_and(|(now, held)| now.ino() != held.ino());
                if rotated && let Ok(next) = std::fs::File::open(&path) {
                    take(&mut file, &mut partial);
                    file = next;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })?)
}

// ---- drive ---------------------------------------------------------------------------------------------------------

struct Drive {
    dir: PathBuf,
    path: String,
    exec: String,
    host: Host,
    after: i64,
    host_identity: Value,
    agent_record: PathBuf,
    count: u64,
    steers: u64,
    record: serde_json::Map<String, Value>,
}

fn drive(args: &Args) -> R<i32> {
    let dir = PathBuf::from(args.get("dir")?);
    let project = PathBuf::from(args.get("project")?);
    let info: Value = serde_json::from_slice(&std::fs::read(project.join(".hoh/host.json"))?)?;
    let host = Host {
        port: u16::try_from(info["port"].as_u64().ok_or("host.json has no port")?)?,
        token: info["token"]
            .as_str()
            .ok_or("host.json has no token")?
            .to_owned(),
    };
    let mut d = Drive {
        dir: dir.clone(),
        path: args.get("path")?.to_owned(),
        exec: args.get("exec")?.to_owned(),
        host,
        after: args.num("after")?,
        host_identity: serde_json::from_str(args.get("host-identity")?)?,
        agent_record: PathBuf::from(args.get("agent-record")?),
        count: args.num("count")?,
        steers: args.num("steers")?,
        record: serde_json::Map::new(),
    };
    write_json(
        &dir.join("ready.json"),
        &json!({"pid": std::process::id(), "identity": identity(std::process::id())?, "mono_ns": parts::mono_ns()}),
    )?;
    wait_file(&dir.join("release"), Duration::from_secs(120))?;
    let shared = Arc::new(Shared {
        load_start_ns: AtomicI64::new(0),
        ended: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false),
    });
    let tail = tail_host_log(project.join(".hoh/host.log"), shared.clone())?;
    let code = match d.run(&shared) {
        Ok(code) => code,
        Err(error) => {
            d.record
                .insert("error".to_owned(), json!(error.to_string()));
            2
        }
    };
    shared.stop.store(true, Ordering::SeqCst);
    let _ = tail.join();
    d.record.insert("exit".to_owned(), json!(code));
    d.record.insert(
        "stream_ended_lines".to_owned(),
        json!(shared.ended.lock().map(|l| l.clone()).unwrap_or_default()),
    );
    write_json(&d.dir.join("result.json"), &Value::Object(d.record.clone()))?;
    Ok(code)
}

impl Drive {
    fn note(&mut self, key: &str, value: Value) {
        self.record.insert(key.to_owned(), value);
    }

    /// Decision 2 认证准备断言: the right headers 200; no token, a wrong token and a wrong Host 403 each.
    fn auth(&self) -> R<Value> {
        let h = &self.host;
        let right = h.host_header();
        let wrong_host = format!("127.0.0.1:{}", u32::from(h.port) + 1);
        let status = |token: Option<&str>, host: &str| -> R<u16> {
            Ok(request(h, "GET", "/v1/runs", token, host, &[], None)?.0)
        };
        Ok(
            json!({"valid": status(Some(&h.token), &right)?, "missing": status(None, &right)?,
                  "wrong": status(Some("m4-wrong-token"), &right)?, "host": status(Some(&h.token), &wrong_host)?}),
        )
    }

    fn watermark(&self, run: &str) -> R<i64> {
        let (status, snapshot) = api(&self.host, "GET", &format!("/v1/runs/{run}"), None)?;
        if status != 200 {
            return Err(format!("GET /v1/runs/{run}: {status}").into());
        }
        snapshot["watermark"]
            .as_i64()
            .ok_or_else(|| "no watermark".into())
    }

    fn run(&mut self, shared: &Arc<Shared>) -> R<i32> {
        let auth = self.auth()?;
        self.note("auth", auth.clone());
        let auth_ok = auth == json!({"valid": 200, "missing": 403, "wrong": 403, "host": 403});
        if !auth_ok {
            write_json(
                &self.dir.join("streams.json"),
                &json!({"ok": false, "reason": "AUTH_SHAPE", "auth": auth}),
            )?;
            self.note("reason", json!("AUTH_SHAPE"));
            return Ok(1);
        }
        let mut fast = start_stream(&self.host, shared, Role::Fast, self.after, 0)?;
        let mut slow = start_stream(&self.host, shared, Role::Slow, self.after, 0)?;
        let mut reconnect = start_stream(
            &self.host,
            shared,
            Role::Reconnect,
            self.after,
            self.count / 2,
        )?;
        write_json(
            &self.dir.join("streams.json"),
            &json!({"ok": true, "mono_ns": parts::mono_ns()}),
        )?;
        let load = wait_file(&self.dir.join("load.json"), Duration::from_secs(300))?;
        let run = load["run_id"]
            .as_str()
            .ok_or("load.json has no run_id")?
            .to_owned();
        self.note("load_run", json!(run));
        // The load starts with its first marker on the fast stream; 100 STEER inputs to the developer, 1/s.
        let start_limit = parts::mono_ns() + 300 * SECOND;
        while shared.load_start_ns.load(Ordering::SeqCst) == 0 {
            if parts::mono_ns() > start_limit {
                return Err("LOAD_NOT_STARTED: no marker on the fast stream within 300 s".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let load_start = shared.load_start_ns.load(Ordering::SeqCst);
        self.note("load_started_mono_ns", json!(load_start));
        let steer = {
            let (host, run, key, n) = (
                self.host.clone(),
                run.clone(),
                format!("m4-steer-{}-{}", self.path, self.exec),
                self.steers,
            );
            std::thread::spawn(move || -> Vec<Value> {
                let mut out = Vec::new();
                for i in 0..n {
                    let _ = parts::sleep_until(load_start + i64::try_from(i).unwrap_or(0) * SECOND);
                    let at = parts::mono_ns();
                    let payload = json!({"text": format!("m4 steer {i}"), "target_role": "developer", "input_kind": "STEER"});
                    let sent = submit(&host, &run, "SendInput", &format!("{key}-{i}"), payload)
                        .unwrap_or_else(|e| json!({"status": null, "error": e.to_string()}));
                    out.push(json!({"i": i, "submitted_mono_ns": at, "sent": sent}));
                }
                out
            })
        };
        // The load ends with all markers, an acceptance of the Run on the fast stream and the inputs sent: at most
        // 600 s after its start, at most 240 s after its last marker, and 30 s after the last new marker once the
        // Run is accepted and the inputs are sent (a marker the product dropped never comes).
        let mut limit = load_start + 600 * SECOND;
        let mut steer = Some(steer);
        let mut steered = Vec::new();
        let (mut seen, mut seen_at) = (0usize, parts::mono_ns());
        loop {
            let (markers, accepted) = fast.log.lock().map_or((0, false), |l| {
                let markers: BTreeSet<u64> = l
                    .events
                    .iter()
                    .filter_map(|e| e.marker.map(|(k, _)| k))
                    .collect();
                let accepted = l
                    .events
                    .iter()
                    .any(|e| acceptance(&e.kind) && e.of_run(&run));
                (markers.len(), accepted)
            });
            if u64::try_from(markers)? >= self.count {
                limit = limit.min(parts::mono_ns() + 240 * SECOND);
            }
            if steer
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
                && let Some(handle) = steer.take()
            {
                steered = handle.join().unwrap_or_default();
            }
            if u64::try_from(markers)? >= self.count && accepted && steer.is_none() {
                break;
            }
            if markers != seen {
                (seen, seen_at) = (markers, parts::mono_ns());
            }
            if accepted && steer.is_none() && parts::mono_ns() > seen_at + 30 * SECOND {
                self.note(
                    "load_end_incomplete",
                    json!({"markers": markers, "accepted": accepted}),
                );
                break;
            }
            if parts::mono_ns() > limit {
                self.note(
                    "load_end_timeout",
                    json!({"markers": markers, "accepted": accepted}),
                );
                if let Some(handle) = steer.take() {
                    steered = handle.join().unwrap_or_default();
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.note("steer", json!(steered));
        let h = self.watermark(&run)?;
        self.note("h", json!({"watermark": h, "mono_ns": parts::mono_ns()}));
        // The fourth connection replays from A: S is what it has read up to H.
        let mut fourth = start_stream(&self.host, shared, Role::Fourth, self.after, 0)?;
        wait_until(|| fourth.last_seq() >= h, 120)?;
        let (status, answer) = request(
            &self.host,
            "GET",
            &format!("/v1/events?after={}", self.after),
            Some(&self.host.token),
            &self.host.host_header(),
            &[
                ("Accept", "text/event-stream".to_owned()),
                ("Last-Event-ID", h.to_string()),
            ],
            None,
        )?;
        self.note("conflict", json!({"after": self.after, "last_event_id": h, "http_status": status, "answer": answer}));
        let cancel = submit(
            &self.host,
            &run,
            "CancelRun",
            &format!("m4-cancel-{}-{}", self.path, self.exec),
            json!({"reason": "m4 load finished"}),
        )?;
        self.note("cancel", cancel);
        let inputs: Vec<String> = steered
            .iter()
            .filter(|s| s["sent"]["status"] == 202)
            .filter_map(|s| {
                s["sent"]["command_id"]
                    .as_str()
                    .map(|c| format!("{c}/input"))
            })
            .collect();
        let fate_end = parts::mono_ns() + 30 * SECOND;
        let fates = loop {
            let fates = fourth
                .log
                .lock()
                .map_or_else(|_| (false, BTreeMap::new()), |l| fate(&l.events, &run, h));
            if (fates.0
                && inputs
                    .iter()
                    .all(|i| fates.1.get(i).is_some_and(|s: &Vec<i64>| s.len() == 1)))
                || parts::mono_ns() > fate_end
            {
                break fates;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let missing: Vec<&String> = inputs
            .iter()
            .filter(|i| fates.1.get(*i).is_none_or(|s| s.len() != 1))
            .collect();
        self.note(
            "fate",
            json!({"run_cancelled": fates.0, "missing": missing, "rejected": fates.1}),
        );
        let e = self.watermark(&run)?;
        self.note("e", json!({"watermark": e, "mono_ns": parts::mono_ns()}));
        let caught = wait_until(
            || {
                [&fast, &slow, &reconnect, &fourth]
                    .iter()
                    .all(|s| s.last_seq() >= e)
            },
            60,
        );
        self.note("caught_up", json!(caught.is_ok()));
        // Decision 2's fixed order: fourth, fast, reconnect, slow; each claims the next stream_ended line.
        let mut closes = serde_json::Map::new();
        for (name, stream) in [
            ("fourth", &mut fourth),
            ("fast", &mut fast),
            ("reconnect", &mut reconnect),
            ("slow", &mut slow),
        ] {
            closes.insert(name.to_owned(), stream.close(shared));
        }
        self.note("closes", Value::Object(closes.clone()));
        let rows = self.rows(
            &fast, &slow, &reconnect, &fourth, &run, h, e, &steered, &fates.1, &closes, &missing,
        )?;
        let passed = rows.iter().all(|r| r["facts"]["status"] == "PASS");
        self.note("rows", json!(rows));
        Ok(if passed { 0 } else { 1 })
    }

    #[allow(clippy::too_many_arguments)]
    fn rows(
        &self,
        fast: &Stream,
        slow: &Stream,
        reconnect: &Stream,
        fourth: &Stream,
        run: &str,
        h: i64,
        e: i64,
        steered: &[Value],
        rejected: &BTreeMap<String, Vec<i64>>,
        closes: &serde_json::Map<String, Value>,
        missing: &[&String],
    ) -> R<Vec<Value>> {
        let (fast_ev, ..) = fast.snapshot()?;
        let (slow_ev, slow_eof, slow_rst, slow_error, paused, _) = slow.snapshot()?;
        let (rec_ev, rec_eof, rec_rst, rec_error, _, rec_info) = reconnect.snapshot()?;
        let (fourth_ev, ..) = fourth.snapshot()?;
        let upto = |events: &[Ev]| -> Vec<i64> {
            events
                .iter()
                .filter(|x| x.seq <= e)
                .map(|x| x.seq)
                .collect()
        };
        let committed = upto(&fourth_ev);
        let agent = std::fs::read_to_string(&self.agent_record)?
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|r| r["ident"]["run_id"] == run)
            .ok_or("no agent record of the load run")?;
        let driver_clock = clock()?;
        let clock = json!({"agent_boot_id": agent["clock"]["boot_id"], "driver_boot_id": driver_clock["boot_id"],
                           "agent_time_ns": agent["clock"]["time_ns"], "driver_time_ns": driver_clock["time_ns"]});
        let auth = self.record.get("auth").cloned().unwrap_or(Value::Null);
        let base = json!({"auth": auth, "clock": clock, "path": self.path, "after": self.after, "h": h, "e": e,
                          "committed_seqs": committed, "label": "product+synthetic"});
        let mut out = Vec::new();
        // sse_fast: its seqs, its samples, the inputs' three events, the kinds.
        let inputs: Vec<Value> = steered
            .iter()
            .map(|s| {
                let command = s["sent"]["command_id"].as_str().unwrap_or("");
                let input = format!("{command}/input");
                let seq_of = |kind: &str| {
                    fast_ev
                        .iter()
                        .find(|x| x.kind == kind && x.payload["input_id"] == input.as_str() && x.seq <= e)
                        .map(|x| x.seq)
                };
                let rejected = rejected.get(&input).filter(|s| s.len() == 1).map(|s| s[0]);
                let rejected_on_fast = rejected.filter(|r| fast_ev.iter().any(|x| x.seq == *r));
                json!({"i": s["i"], "command_id": command, "input_id": input, "status": s["sent"]["status"],
                       "accepted_seq": seq_of("input.accepted"), "queued_seq": seq_of("input.queued"),
                       "rejected_seq": rejected_on_fast})
            })
            .collect();
        let mut kinds = json!({"tool": 0, "decision": 0, "acceptance": 0});
        for x in fast_ev.iter().filter(|x| x.seq <= e && x.of_run(run)) {
            let class = if x.kind == "public.tool_started" || x.kind == "public.tool_completed" {
                "tool"
            } else if x.kind == "decision.applied" {
                "decision"
            } else if acceptance(&x.kind) {
                "acceptance"
            } else {
                continue;
            };
            kinds[class] = json!(kinds[class].as_u64().unwrap_or(0) + 1);
        }
        let fast_samples = self.samples("sse_fast", &fast_ev, e);
        let slow_samples = self.samples("sse_slow", &slow_ev, e);
        let mut f = base.clone();
        f["received_seqs"] = json!(upto(&fast_ev));
        f["inputs"] = json!(inputs);
        f["input_fate_missing"] = json!(missing);
        f["kinds"] = kinds;
        f["stream_ended"] = closes["fast"].clone();
        out.push(("sse_fast", f, Some(fast_samples)));
        let mut f = base.clone();
        f["received_seqs"] = json!(upto(&slow_ev));
        let (paused_at, resumed_at) = paused.unwrap_or((0, 0));
        #[allow(clippy::cast_precision_loss)]
        let secs = |ns: i64| ns as f64 / 1e9;
        f["paused_mono"] = json!(secs(paused_at));
        f["resumed_mono"] = json!(secs(resumed_at));
        f["load_started_mono"] = json!(secs(
            self.record
                .get("load_started_mono_ns")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        ));
        f["eof"] = json!(slow_eof);
        f["rst"] = json!(slow_rst);
        f["error"] = json!(slow_error);
        let gauges = &closes["slow"]["gauges"];
        for key in [
            "max_pending_items",
            "max_pending_bytes",
            "oversized_events",
            "events_sent",
        ] {
            f[key] = gauges[key].clone();
        }
        f["stream_ended"] = closes["slow"].clone();
        out.push(("sse_slow", f, Some(slow_samples)));
        let mut f = base.clone();
        f["received_seqs"] = json!(upto(&rec_ev));
        let info = rec_info.unwrap_or(Value::Null);
        f["last_seq"] = info["last_seq"].clone();
        f["last_event_id"] = info["last_event_id"].clone();
        f["marker_at_disconnect"] = info["marker_at_disconnect"].clone();
        f["reconnect"] = info;
        f["eof"] = json!(rec_eof);
        f["rst"] = json!(rec_rst);
        f["error"] = json!(rec_error);
        f["stream_ended"] = closes["reconnect"].clone();
        out.push(("sse_reconnect", f, None));
        let conflict = self.record.get("conflict").cloned().unwrap_or(Value::Null);
        let f = json!({"auth": base["auth"], "path": self.path, "after": self.after,
                       "last_event_id": conflict["last_event_id"], "http_status": conflict["http_status"],
                       "code": conflict["answer"]["code"], "answer": conflict["answer"], "label": "product+synthetic"});
        out.push(("sse_conflict", f, None));
        let mut rows = Vec::new();
        for (sub, mut facts, samples) in out {
            let (status, reason) =
                parts::self_verdict(sub, &facts, samples.as_deref().unwrap_or(&[]));
            facts["status"] = json!(status);
            facts["self_reason"] = json!(reason);
            let mut row = json!({"subscenario": sub, "path": self.path, "facts": facts});
            if let Some(samples) = samples {
                let file = self.dir.join(format!("{sub}.jsonl"));
                let mut text = String::new();
                for s in &samples {
                    text.push_str(&s.to_string());
                    text.push('\n');
                }
                std::fs::write(&file, text)?;
                row["samples_file"] = json!(file);
                row["samples_lines"] = json!(samples.len());
            }
            rows.push(row);
        }
        debug_assert_eq!(rows.len(), SUBSCENARIOS.len());
        Ok(rows)
    }

    fn samples(&self, sub: &str, events: &[Ev], e: i64) -> Vec<Value> {
        events
            .iter()
            .filter(|x| x.seq <= e)
            .filter_map(|x| {
                let (k, emit) = x.marker?;
                Some(json!({"schema_version": "1", "scenario": "sse", "owner": "M4-T03", "test_id": "TEST-064-05",
                    "subscenario": sub, "path": self.path, "seq": x.seq, "marker": k, "emit_mono_ns": emit,
                    "receive_mono_ns": x.recv_ns, "latency_ns": x.recv_ns - emit,
                    "latency_kind": "emit_to_receive_upper_bound", "bytes": x.text_bytes, "kind": x.kind,
                    "label": "product+synthetic", "host": self.host_identity}))
            })
            .collect()
    }
}

fn acceptance(kind: &str) -> bool {
    kind == "task.accepted" || kind == "candidate.accepted"
}

/// The fate replay after H (decision 1 step 14 c): whether the Run's cancellation is there, and each input's
/// `input.rejected{boundary:next_attempt,reason:run_ended}` seqs (by the run in its payload, CTO Q10).
fn fate(events: &[Ev], run: &str, h: i64) -> (bool, BTreeMap<String, Vec<i64>>) {
    let mut rejected: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut cancelled = false;
    for x in events.iter().filter(|x| x.seq > h) {
        if x.kind == "run.cancelled" && x.of_run(run) {
            cancelled = true;
        }
        if x.kind == "input.rejected"
            && x.payload["run_id"] == run
            && x.payload["boundary"] == "next_attempt"
            && x.payload["reason"] == "run_ended"
            && let Some(input) = x.payload["input_id"].as_str()
        {
            rejected.entry(input.to_owned()).or_default().push(x.seq);
        }
    }
    (cancelled, rejected)
}

fn wait_until(mut done: impl FnMut() -> bool, seconds: i64) -> R {
    let end = parts::mono_ns() + seconds * SECOND;
    while !done() {
        if parts::mono_ns() > end {
            return Err(format!("not reached within {seconds} s").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.first().map(String::as_str) {
        Some("spec-index") if args.len() == 1 => std::env::current_dir()
            .map_err(Into::into)
            .and_then(|project| spec_index(&project))
            .map(|()| 0),
        Some("agent") => Args::parse(&args[1..]).and_then(|a| agent(&a)).map(|()| 0),
        Some("drive") => Args::parse(&args[1..]).and_then(|a| drive(&a)),
        Some("slow") => Args::parse(&args[1..]).and_then(|a| slow::run(&a)),
        Some("stats") => Args::parse(&args[1..]).and_then(|a| stats::run(&a)),
        Some("tui") => tui::run(&args[1..]),
        Some("detach") => tui::eight::run(&args[1..]),
        Some("paste") => paste::run(&args[1..]),
        Some("proxy") => proxy::run(&args[1..]),
        Some("replay") => proxy_replay::run(&args[1..]),
        Some("schema") if args.len() == 1 => {
            println!("{:#}", schema::table());
            Ok(0)
        }
        _ => Err(
            "usage: m4_measure spec-index | agent ... | drive ... | slow ... | stats ... | tui ... | detach ... | paste ... | proxy ... | replay ... | schema".into(),
        ),
    };
    match done {
        Ok(0) => std::process::ExitCode::SUCCESS,
        Ok(code) => std::process::ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("m4_measure: {error}");
            // C13.1: a usage error is its own status: nothing was read, started or written.
            if error.is::<tui::Usage>() {
                return std::process::ExitCode::from(2);
            }
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod fixture_index {
    #[test]
    fn t10s3a_the_fixture_index_is_the_adopted_one_and_has_only_one_source() -> super::R {
        let tmp = tempfile::Builder::new().prefix("t10s3k5-").tempdir()?;
        let spec = tmp.path().join("docs/spec");
        std::fs::create_dir_all(&spec)?;
        std::fs::write(
            spec.join("m4-fixture.md"),
            "# 用户\nM4 fixture\n# 范围\nM4 fixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n\
             ## REQ-900 M4 fixture requirement\n### AC-900-01\ngiven: fixture\nwhen: checked\nthen: fixture result\n\
             check: integration\n",
        )?;
        super::spec_index(tmp.path())?;
        assert_eq!(
            crate::proxy_replay::digest(&std::fs::read(spec.join("index.json"))?),
            "47e589b126006785338d934aa873438424c689650c1c739591cc4482acd0590e"
        );
        std::fs::write(spec.join("spec.md"), "")?;
        assert!(super::spec_index(tmp.path()).is_err());
        Ok(())
    }
}
