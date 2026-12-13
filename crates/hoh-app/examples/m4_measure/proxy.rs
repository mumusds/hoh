//! `m4_measure proxy`: the counting proxy on the TUI's host socket (M4-T10 S2-B; lead ruling Q5 (i); plan §4 P3;
//! DC-T10S2B-OBS O6).
//!
//! The TUI finds its host by `<project>/.hoh/host.json`, whose socket is `<project>/.hoh/host.sock`. The proxy binds its
//! own socket beside it (`.hoh/m4px.sock`, a name as long as `host.sock`) and exchanges the two names in one
//! `renameat2(RENAME_EXCHANGE)`: from then on a connection to `.hoh/host.sock` reaches the proxy, which connects to the
//! host's socket (now named `.hoh/m4px.sock`) and copies every byte both ways unchanged (the TUI gets exactly the host's
//! bytes and the host exactly the TUI's). A failed exchange removes the proxy's socket again (R-201). The same fixture
//! idea as the T05 S5a 403 test's proxy.
//!
//! Each connection's relay is non-blocking, its connect to the host too (DC-T10S2B-OBS r2 E2, R-307: a full listen queue
//! is retried every tick until the stop, then logged `connect_failed`): it reads a side only while that side's pending
//! bytes are under a bound and writes what the other side accepts, so a client that stops reading holds the relay in
//! its poll, never in a write, and every relay sees the stop within one tick (O6). Each direction's end of file and
//! the full close are tracked apart: a client's half close still gets its response, its full close afterwards ends the
//! connection at that close once the upload the proxy accepted from it is written to the host (r2 E2, R-301: the
//! drain ends at the stop; the host's bytes meanwhile are read and dropped); the host's half close never cuts the rest
//! of the client's upload (R-109).
//!
//! On SIGTERM, SIGINT, SIGHUP or its starter's end (PR_SET_PDEATHSIG, the starter checked after it is set) it stops
//! accepting, ends its relays (each logs what was in flight), exchanges the names back when both still hold the inodes
//! it recorded, removes its own socket, writes its final line and exits: 0 when the evidence is complete, 1 when a
//! started request has no end record, a relay did not end within the stop bound, a connect to the host failed, an
//! upload was not delivered, or a log line failed to be written or flushed (the final line also goes to stderr then). It never records a header's value (the token stays unread).
//!
//! The log (`--log`, one JSON object per line, written whole) on the starter's CLOCK_MONOTONIC; `--ready` reports the
//! clock as {boot_id, time_ns} (DC-T10S2A-CLOCKS):
//! - `start`, when a request's line was parsed, before the bytes of that read are forwarded: conn, seq, method, path,
//!   start_mono_ns (the read that held the request's first byte);
//! - `request`, when its response ended or its connection closed and its upload was written to the host (a response
//!   that ends before its upload, R-109, waits for it; the relay's end records what is left): method, path, query
//!   (decoded, one value per key), query_repeated (each decoded key the query repeated, once, in the order it repeated:
//!   the host refuses a repeated key, fix 2b Q5), range (`Range:
//!   bytes=a-b` as [a, b]), command (`kind` and `command_id` of a `POST /v1/commands` body: a transport retry of one
//!   id is recorded with that id; null values when the body does not parse), start_mono_ns, status, headers_mono_ns
//!   (the response head forwarded whole), end_mono_ns (the body's last byte forwarded to the client, a trailer
//!   section's end included; for a response cut short, the close; on the client's full close, the moment the proxy
//!   saw it, r3 E3: when the client stopped, never the upload's drain after it) with ended_by (`body`, `client_close`,
//!   `host_close`, `proxy_stop`) and body_state (`complete`; `cancelled` when the client closed first; `truncated`
//!   when the host closed or the proxy stopped first), bytes (the body bytes written to the client so far, dechunked,
//!   trailers not body), upload_bytes (the request's bytes the proxy accepted from the client), wire_in (those of them
//!   written to the host, r2 E2) and upload_state (`delivered` when the whole request, head and declared body, was
//!   written to the host; else `truncated`: the client closed before it sent it all, or the stop came first),
//!   upload_done_mono_ns (when its last byte was written to the host, r3 E3: on a full close the drain's completion,
//!   after the request's end; null when not delivered),
//!   wire_out (this exchange's bytes written to the client), content_type, items (a JSON page's top-level `items` count), frames, and `invalid` (why its facts cannot
//!   be read: an unparsed head, chunk framing (with round 1's `framing_error: true`), an SSE stream that does not
//!   decode, an event whose data is not JSON) when any;
//! - `sse`, per server-sent event of a text/event-stream response when the bytes that completed it were forwarded
//!   (inside an unfinished chunk too): seq (its `id:`), data_bytes, json (its data parses as JSON: the host's events
//!   always do, crates/hoh-app/src/host/http.rs:1912-1922), text_bytes (the string values named `text` under its
//!   `payload`);
//! - `stray`, host bytes forwarded with no request waiting for them (a connection whose records cannot be read);
//! - `unattributed`, at a relay's end the client's bytes the proxy accepted that no recorded request accounts for (a
//!   request line the client cut before its CRLF, r3 E3, R-406): their count, never the bytes; they count as an upload
//!   not delivered;
//! - `connection`, when a relay ended: how, when each side's end of file was read, its `sse` lines (sse_frames);
//! - `connect_failed`, a relay whose connect to the host failed: why (`proxy_stop` or the error);
//! - `final`: connections, relays started/joined/unjoined, requests started/ended, failed connects, uploads not
//!   delivered, `sse` lines, log errors, the names exchanged back, `ok`.
//!
//! Pipelined responses (R-110): each response consumes exactly its framed bytes and the rest of a read starts the next
//! one; the TUI itself sends `Connection: close` on every request (crates/hoh-client/src/client.rs:101-111).

use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufWriter, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::parts::{self, SseParser};
use crate::tui::{Opts, R, clock, identity, write_json};

/// The proxy's own socket beside the host's: as many bytes as `host.sock`.
pub const SIDE: &str = "m4px.sock";
pub const HOST: &str = "host.sock";
/// A JSON body kept to count a page's items or to read a command: at most this many bytes.
const KEEP_BODY: usize = 8 * 1024 * 1024;
/// A side is read only while the bytes waiting for the other side are fewer than this.
const PENDING_MAX: usize = 256 * 1024;
const TICK: rustix::time::Timespec = rustix::time::Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
/// The relays end within this bound after the stop (each sees it within one tick).
const STOP_BOUND_NS: i64 = 5_000_000_000;

fn file_id(path: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// `.hoh/host.sock` and `.hoh/m4px.sock` exchanged, with the (device, inode) each name holds after the exchange.
#[derive(Debug)]
struct Swap {
    host: PathBuf,
    side: PathBuf,
    ours: (u64, u64),
    theirs: (u64, u64),
    swapped: bool,
}

/// The names' exchange: `renameat2(RENAME_EXCHANGE)` (a parameter of `bind_with` for the failure test).
fn exchange(a: &Path, b: &Path) -> rustix::io::Result<()> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        a,
        rustix::fs::CWD,
        b,
        rustix::fs::RenameFlags::EXCHANGE,
    )
}

impl Swap {
    fn bind(project: &Path) -> R<(Swap, UnixListener)> {
        Swap::bind_with(project, exchange)
    }

    /// Bind the side socket and exchange the names; when the exchange fails the side socket (still under its own
    /// name, holding the inode bound here) is removed before the error returns (R-201).
    fn bind_with(
        project: &Path,
        exchange: fn(&Path, &Path) -> rustix::io::Result<()>,
    ) -> R<(Swap, UnixListener)> {
        use std::os::unix::fs::FileTypeExt as _;
        let dir = project.join(".hoh");
        let host = dir.join(HOST);
        let side = dir.join(SIDE);
        let meta =
            std::fs::symlink_metadata(&host).map_err(|e| format!("{}: {e}", host.display()))?;
        if !meta.file_type().is_socket() {
            return Err(format!("{} is not a socket", host.display()).into());
        }
        let theirs = (meta.dev(), meta.ino());
        if std::fs::symlink_metadata(&side).is_ok() {
            return Err(format!("{} exists already", side.display()).into());
        }
        let listener = UnixListener::bind(&side)?;
        let ours = file_id(&side).ok_or("the proxy socket vanished after its bind")?;
        if let Err(e) = exchange(&side, &host) {
            if file_id(&side) == Some(ours) {
                let _ = std::fs::remove_file(&side);
            }
            return Err(format!("exchange {} and {}: {e}", side.display(), host.display()).into());
        }
        let swap = Swap {
            host,
            side,
            ours,
            theirs,
            swapped: true,
        };
        if file_id(&swap.host) != Some(ours) || file_id(&swap.side) != Some(theirs) {
            return Err("the exchanged names do not hold the recorded inodes".into());
        }
        Ok((swap, listener))
    }

    /// Exchange the names back when both still hold the recorded inodes, then remove the proxy's socket (now at the
    /// side name) by its inode.
    fn restore(&mut self) -> Value {
        if !self.swapped {
            return json!({"restored": false, "why": "not exchanged"});
        }
        if file_id(&self.host) != Some(self.ours) || file_id(&self.side) != Some(self.theirs) {
            return json!({"restored": false, "why": "a name no longer holds its recorded inode"});
        }
        if let Err(e) = exchange(&self.side, &self.host) {
            return json!({"restored": false, "why": format!("exchange back: {e}")});
        }
        self.swapped = false;
        let removed =
            file_id(&self.side) == Some(self.ours) && std::fs::remove_file(&self.side).is_ok();
        json!({"restored": file_id(&self.host) == Some(self.theirs), "removed_own_socket": removed})
    }
}

impl Drop for Swap {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// The log: one JSON object per line, each line written whole and flushed; a failed write or flush is counted.
#[derive(Debug, Clone)]
struct Log {
    out: Arc<Mutex<BufWriter<std::fs::File>>>,
    errors: Arc<AtomicU64>,
}

impl Log {
    fn line(&self, value: &Value) {
        let mut out = self
            .out
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if writeln!(out, "{value}").is_err() || out.flush().is_err() {
            self.errors.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn errors(&self) -> u64 {
        self.errors.load(Ordering::SeqCst)
    }
}

/// What every relay adds to: the requests started and ended, failed connects, uploads not delivered, `sse` lines.
#[derive(Debug, Default)]
struct Counts {
    started: AtomicU64,
    ended: AtomicU64,
    connect_failed: AtomicU64,
    uploads_truncated: AtomicU64,
    sse_frames: AtomicU64,
}

/// `proxy --project P --log L --ready F --parent PID`.
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv)?;
    let parent: i32 = opts.num("parent")?;
    // Ends with its starter: the signal is set first, then the starter is checked (it may have ended before).
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
    if rustix::process::getppid().map(|p| p.as_raw_nonzero().get()) != Some(parent) {
        return Err("the starter ended before the proxy started".into());
    }
    let term = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&term))?;
    }
    let project = PathBuf::from(opts.get("project")?);
    let log = Log {
        out: Arc::new(Mutex::new(BufWriter::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(opts.get("log")?)?,
        ))),
        errors: Arc::new(AtomicU64::new(0)),
    };
    let (mut swap, listener) = Swap::bind(&project)?;
    listener.set_nonblocking(true)?;
    write_json(
        Path::new(opts.get("ready")?),
        &json!({"process": identity(std::process::id())?, "clock": clock()?, "started_mono_ns": parts::mono_ns(),
                "socket": swap.host, "upstream": swap.side, "ours": [swap.ours.0, swap.ours.1],
                "theirs": [swap.theirs.0, swap.theirs.1]}),
    )?;
    let stop = Arc::new(AtomicBool::new(false));
    let counts = Arc::new(Counts::default());
    let mut relays = Vec::new();
    let mut conn = 0u64;
    while !term.load(Ordering::SeqCst) {
        let mut fds = [rustix::event::PollFd::new(
            &listener,
            rustix::event::PollFlags::IN,
        )];
        match rustix::event::poll(&mut fds, Some(&TICK)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        match listener.accept() {
            Ok((client, _)) => {
                conn += 1;
                let relay = Relay {
                    conn,
                    log: log.clone(),
                    stop: Arc::clone(&stop),
                    counts: Arc::clone(&counts),
                    read: Cell::new(0),
                    written: Cell::new(0),
                    late: RefCell::new(Vec::new()),
                    commands: RefCell::new(BTreeMap::new()),
                    sse: Cell::new(0),
                };
                let upstream = swap.side.clone();
                relays.push(std::thread::spawn(move || relay.run(client, &upstream)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
    }
    stop.store(true, Ordering::SeqCst);
    drop(listener);
    let end = parts::mono_ns() + STOP_BOUND_NS;
    let (mut joined, mut unjoined) = (0u64, 0u64);
    for relay in relays {
        while !relay.is_finished() && parts::mono_ns() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        if relay.is_finished() && relay.join().is_ok() {
            joined += 1;
        } else {
            unjoined += 1;
        }
    }
    let restored = swap.restore();
    let started = counts.started.load(Ordering::SeqCst);
    let ended = counts.ended.load(Ordering::SeqCst);
    let connect_failed = counts.connect_failed.load(Ordering::SeqCst);
    let truncated = counts.uploads_truncated.load(Ordering::SeqCst);
    let errors_before = log.errors();
    let ok = unjoined == 0
        && started == ended
        && connect_failed == 0
        && truncated == 0
        && errors_before == 0;
    let summary = json!({"type": "final", "connections": conn, "relays_started": conn, "relays_joined": joined,
                         "unjoined_relays": unjoined, "requests_started": started, "requests_ended": ended,
                         "requests": ended, "connect_failed": connect_failed, "uploads_truncated": truncated,
                         "sse_frames": counts.sse_frames.load(Ordering::SeqCst), "log_errors": errors_before,
                         "swap": restored, "ok": ok, "mono_ns": parts::mono_ns()});
    log.line(&summary);
    if ok && log.errors() == 0 {
        return Ok(0);
    }
    eprintln!("m4_measure proxy: incomplete evidence: {summary}");
    Ok(1)
}

// ---- one connection ------------------------------------------------------------------------------------------------

struct Relay {
    conn: u64,
    log: Log,
    stop: Arc<AtomicBool>,
    counts: Arc<Counts>,
    /// The client's bytes read (accepted) and written to the host so far (r2 E2).
    read: Cell<u64>,
    written: Cell<u64>,
    /// Ended exchanges whose upload is not written yet (the host may answer before it read the whole upload, R-109).
    late: RefCell<Vec<Exchange>>,
    /// Each command's (name, id) by its request's seq, once its body was read to its end (r3 E3, R-410: whenever the
    /// response ended).
    commands: RefCell<BTreeMap<u64, Value>>,
    /// The `sse` lines this connection logged.
    sse: Cell<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Close,
    Empty,
    Length(usize),
    Chunked,
}

/// One request and its response as they pass; the request is `up_start..declared_end` of the client's stream (its head
/// and its declared body; u64::MAX for a head never completed).
#[derive(Debug, Default)]
struct Exchange {
    record: serde_json::Map<String, Value>,
    up_start: u64,
    declared_end: u64,
    /// When the proxy wrote the request's last byte to the host (r3 E3).
    upload_done: Option<i64>,
}

/// The client's bytes cut into requests (Content-Length bodies).
#[derive(Debug, Default)]
struct Requests {
    head: Vec<u8>,
    start: i64,
    /// The client's bytes fed so far, and the offset of the current head's first byte.
    fed: u64,
    head_start: u64,
    /// The current request's line was parsed (its `start` line written).
    line: Option<serde_json::Map<String, Value>>,
    body_left: usize,
    seq: u64,
    /// The command body being read and its request's seq (r3 E3, R-410: read to its end whatever the response did).
    body: Vec<u8>,
    body_of: Option<u64>,
    /// Bytes no longer parsed (an unparsed head): why.
    invalid: Option<String>,
}

/// HTTP/1.1 chunked transfer decoding, incremental: every data byte is delivered as it is fed, a trailer section is
/// consumed (not body), and `feed` reports how many input bytes belong to this body.
#[derive(Debug, Default)]
struct Dechunk {
    state: ChunkState,
    line: Vec<u8>,
    trailers: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ChunkState {
    #[default]
    Size,
    Data(usize),
    DataCr,
    DataLf,
    Trailer,
    Done,
}

impl Dechunk {
    /// Feed bytes; data goes to `out`. Ok(consumed): the bytes of this body (fewer than `input` only once done).
    fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<usize, String> {
        let mut at = 0;
        while at < input.len() && self.state != ChunkState::Done {
            match self.state {
                ChunkState::Size | ChunkState::Trailer => {
                    let b = input[at];
                    at += 1;
                    if b != b'\n' {
                        if self.line.len() > 4096 {
                            return Err("a chunk line over 4096 bytes".to_owned());
                        }
                        self.line.push(b);
                        continue;
                    }
                    let line = std::mem::take(&mut self.line);
                    let line = line.strip_suffix(b"\r").unwrap_or(&line);
                    if self.state == ChunkState::Trailer {
                        if line.is_empty() {
                            self.state = ChunkState::Done;
                        } else {
                            self.trailers = true;
                        }
                        continue;
                    }
                    let text = std::str::from_utf8(line).map_err(|e| e.to_string())?;
                    let size = text.split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(size, 16)
                        .map_err(|e| format!("chunk size {size:?}: {e}"))?;
                    self.state = if size == 0 {
                        ChunkState::Trailer
                    } else {
                        ChunkState::Data(size)
                    };
                }
                ChunkState::Data(left) => {
                    let take = left.min(input.len() - at);
                    out.extend_from_slice(&input[at..at + take]);
                    at += take;
                    self.state = if take == left {
                        ChunkState::DataCr
                    } else {
                        ChunkState::Data(left - take)
                    };
                }
                ChunkState::DataCr => {
                    if input[at] != b'\r' {
                        return Err("chunk data not followed by CRLF".to_owned());
                    }
                    at += 1;
                    self.state = ChunkState::DataLf;
                }
                ChunkState::DataLf => {
                    if input[at] != b'\n' {
                        return Err("chunk data not followed by CRLF".to_owned());
                    }
                    at += 1;
                    self.state = ChunkState::Size;
                }
                ChunkState::Done => {}
            }
        }
        Ok(at)
    }

    fn done(&self) -> bool {
        self.state == ChunkState::Done
    }
}

/// The host's bytes of one response.
#[derive(Debug, Default)]
struct Response {
    head: Vec<u8>,
    framing: Option<Framing>,
    left: usize,
    chunked: Dechunk,
    sse: Option<SseParser>,
    keep: bool,
    kept: Vec<u8>,
    bytes: usize,
    frames: u64,
    wire: usize,
    /// The framing could not be read: the rest of the connection's bytes are not parsed.
    broken: bool,
}

fn header<'a>(headers: &'a [httparse::Header<'a>], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .and_then(|h| std::str::from_utf8(h.value).ok())
}

/// `%XX` and `+` decoded, as a query value is read.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(hex).unwrap_or("-"), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `Range: bytes=a-b` header as [a, b] (b null when open-ended); another form as its text.
pub fn range(value: &str) -> Value {
    let parsed = value
        .trim()
        .strip_prefix("bytes=")
        .and_then(|spec| spec.split_once('-'))
        .and_then(|(a, b)| {
            let a = a.trim().parse::<u64>().ok()?;
            match b.trim() {
                "" => Some(json!([a, null])),
                b => b.parse::<u64>().ok().map(|b| json!([a, b])),
            }
        });
    parsed.unwrap_or_else(|| json!(value))
}

/// The UTF-8 bytes of the string values named `text` under an event's `payload` (its public text).
pub fn text_bytes(event: &Value) -> usize {
    fn walk(value: &Value) -> usize {
        match value {
            Value::Object(map) => map
                .iter()
                .map(|(k, v)| match v {
                    Value::String(s) if k == "text" => s.len(),
                    other => walk(other),
                })
                .sum(),
            Value::Array(items) => items.iter().map(walk).sum(),
            _ => 0,
        }
    }
    event.get("payload").map_or(0, walk)
}

/// A request target's path, its decoded query (one value per key, the last) and each decoded key that repeats, once
/// in the order it repeated: the host refuses a repeated key after decoding it (crates/hoh-app/src/host/query.rs:54-75,
/// `Duplicate`), so the map alone would hide a query the host never served (fix 2b, Q5).
fn target(target: &str) -> (String, serde_json::Map<String, Value>, Vec<String>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut map = serde_json::Map::new();
    let mut repeated = Vec::new();
    for p in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        let key = decode(k);
        if map.insert(key.clone(), json!(decode(v))).is_some() && !repeated.contains(&key) {
            repeated.push(key);
        }
    }
    (path.to_owned(), map, repeated)
}

impl Requests {
    /// Client bytes read at `at`, before they are forwarded: a request's line writes its `start` line; a complete head
    /// opens its exchange in `pending`; a command's body is read here to its end, whenever its response ended (r3 E3,
    /// R-410), and its (name, id) kept for its record.
    fn feed(&mut self, relay: &Relay, mut input: &[u8], at: i64, pending: &mut VecDeque<Exchange>) {
        while !input.is_empty() && self.invalid.is_none() {
            if self.body_left > 0 {
                let take = self.body_left.min(input.len());
                if self.body_of.is_some() {
                    let room = KEEP_BODY.saturating_sub(self.body.len());
                    self.body.extend_from_slice(&input[..take.min(room)]);
                    if take == self.body_left {
                        self.command(relay);
                    }
                }
                self.body_left -= take;
                self.fed += take as u64;
                input = &input[take..];
                continue;
            }
            if self.head.is_empty() {
                // The read that holds a request's first byte: its start.
                self.start = at;
                self.head_start = self.fed;
            }
            let before = self.head.len();
            self.head.extend_from_slice(input);
            if self.line.is_none()
                && let Some(end) = self.head.windows(2).position(|w| w == b"\r\n")
            {
                self.seq += 1;
                let line = String::from_utf8_lossy(&self.head[..end]).into_owned();
                let mut words = line.split(' ');
                let method = words.next().unwrap_or("").to_owned();
                let (path, query, repeated) = target(words.next().unwrap_or(""));
                let mut record = serde_json::Map::new();
                record.insert("type".into(), json!("request"));
                record.insert("conn".into(), json!(relay.conn));
                record.insert("seq".into(), json!(self.seq));
                record.insert("method".into(), json!(method));
                record.insert("path".into(), json!(path));
                record.insert("query".into(), Value::Object(query));
                record.insert("query_repeated".into(), json!(repeated));
                record.insert("start_mono_ns".into(), json!(self.start));
                relay.counts.started.fetch_add(1, Ordering::SeqCst);
                relay.log.line(
                    &json!({"type": "start", "conn": relay.conn, "seq": self.seq,
                                       "method": method, "path": path, "start_mono_ns": self.start,
                                       "mono_ns": parts::mono_ns()}),
                );
                self.line = Some(record);
            }
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut request = httparse::Request::new(&mut headers);
            let len = match request.parse(&self.head) {
                Ok(httparse::Status::Complete(len)) => len,
                Ok(httparse::Status::Partial) => {
                    self.fed += input.len() as u64;
                    return;
                }
                Err(e) => {
                    self.invalid = Some(format!("request head: {e}"));
                    return;
                }
            };
            let length: usize = header(request.headers, "content-length")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut exchange = Exchange::default();
            let mut record = self.line.take().unwrap_or_default();
            record.insert(
                "range".into(),
                header(request.headers, "range").map_or(Value::Null, range),
            );
            record.insert("command".into(), Value::Null);
            let is_command = record.get("method").and_then(Value::as_str) == Some("POST")
                && record.get("path").and_then(Value::as_str) == Some("/v1/commands");
            exchange.record = record;
            let used = (len - before).min(input.len());
            input = &input[used..];
            self.fed += used as u64;
            exchange.up_start = self.head_start;
            exchange.declared_end = self.head_start + (len + length) as u64;
            self.head.clear();
            self.body_left = length;
            self.body.clear();
            self.body_of = is_command.then_some(self.seq);
            if is_command && length == 0 {
                self.command(relay);
            }
            pending.push_back(exchange);
        }
    }

    /// The command body read to its end: its kind and id, as the request carried them (null values when it does not
    /// parse: tui_path makes such an attempt OBSERVATION_INVALID), kept for its request's record.
    fn command(&mut self, relay: &Relay) {
        let Some(seq) = self.body_of.take() else {
            return;
        };
        let body: Value = serde_json::from_slice(&self.body).unwrap_or(Value::Null);
        relay.commands.borrow_mut().insert(
            seq,
            json!({"name": body.get("kind").cloned().unwrap_or(Value::Null),
                   "command_id": body.get("command_id").cloned().unwrap_or(Value::Null)}),
        );
        self.body.clear();
    }

    /// A request whose line was parsed but whose head never completed: its exchange, to be ended with the connection.
    fn unfinished(&mut self) -> Option<Exchange> {
        let mut record = self.line.take()?;
        record.insert("range".into(), Value::Null);
        record.insert("command".into(), Value::Null);
        record.insert("head_incomplete".into(), json!(true));
        Some(Exchange {
            record,
            up_start: self.head_start,
            declared_end: u64::MAX,
            upload_done: None,
        })
    }

    /// The client's bytes accepted after the last request this relay can record and before any request line (r3 E3,
    /// R-406: a line cut before its CRLF): no record accounts for them.
    fn unattributed(&self) -> usize {
        if self.line.is_none() && self.invalid.is_none() {
            self.head.len()
        } else {
            0
        }
    }
}

impl Response {
    /// Host bytes forwarded to the client at `at`: Ok((consumed, ended)); bytes after the response's end are left for
    /// the next one (pipelining). An interim 1xx head (101 aside) is skipped.
    fn feed(&mut self, ex: &mut Exchange, relay: &Relay, input: &[u8], at: i64) -> (usize, bool) {
        let mut used = 0;
        loop {
            if self.broken {
                self.wire += input.len() - used;
                return (input.len(), false);
            }
            if self.framing.is_some() {
                let (n, ended) = self.body(ex, relay, &input[used..], at);
                self.wire += n;
                return (used + n, ended);
            }
            let before = self.head.len();
            self.head.extend_from_slice(&input[used..]);
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut response = httparse::Response::new(&mut headers);
            let len = match response.parse(&self.head) {
                Ok(httparse::Status::Complete(len)) => len,
                Ok(httparse::Status::Partial) => {
                    self.wire += input.len() - used;
                    return (input.len(), false);
                }
                Err(e) => {
                    invalid(ex, format!("response head: {e}"));
                    self.broken = true;
                    continue;
                }
            };
            let head_bytes = len - before;
            used += head_bytes;
            self.wire += head_bytes;
            let status = response.code.unwrap_or(0);
            if (100..200).contains(&status) && status != 101 {
                // An interim response: the final head follows.
                self.head.clear();
                continue;
            }
            let content_type = header(response.headers, "content-type")
                .unwrap_or("")
                .to_owned();
            let head_only = ex.record.get("method").and_then(Value::as_str) == Some("HEAD");
            let framing = if head_only || status == 204 || status == 304 {
                Framing::Empty
            } else if header(response.headers, "transfer-encoding")
                .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
            {
                Framing::Chunked
            } else if let Some(n) =
                header(response.headers, "content-length").and_then(|v| v.trim().parse().ok())
            {
                Framing::Length(n)
            } else {
                Framing::Close
            };
            ex.record.insert("status".into(), json!(status));
            ex.record.insert("headers_mono_ns".into(), json!(at));
            ex.record.insert("content_type".into(), json!(content_type));
            if content_type.starts_with("text/event-stream") {
                self.sse = Some(SseParser::default());
            }
            self.keep = content_type.starts_with("application/json");
            self.framing = Some(framing);
            self.head.clear();
            if let Framing::Length(n) = framing {
                self.left = n;
            }
            if framing == Framing::Empty || framing == Framing::Length(0) {
                return (used, true);
            }
        }
    }

    /// Body bytes: Ok((consumed, ended)); the decoded bytes are counted as forwarded.
    fn body(&mut self, ex: &mut Exchange, relay: &Relay, input: &[u8], at: i64) -> (usize, bool) {
        let mut decoded = Vec::new();
        let (used, ended) = match self.framing {
            Some(Framing::Length(_)) => {
                let take = self.left.min(input.len());
                decoded.extend_from_slice(&input[..take]);
                self.left -= take;
                (take, self.left == 0)
            }
            Some(Framing::Chunked) => match self.chunked.feed(input, &mut decoded) {
                Ok(n) => (n, self.chunked.done()),
                Err(e) => {
                    invalid(ex, format!("chunk framing: {e}"));
                    // R-310: round 1's flag, beside `invalid`.
                    ex.record.insert("framing_error".into(), json!(true));
                    self.broken = true;
                    (input.len(), false)
                }
            },
            Some(Framing::Close) => {
                decoded.extend_from_slice(input);
                (input.len(), false)
            }
            Some(Framing::Empty) | None => (0, true),
        };
        self.bytes += decoded.len();
        if self.keep && self.kept.len() < KEEP_BODY {
            let room = KEEP_BODY - self.kept.len();
            self.kept
                .extend_from_slice(&decoded[..decoded.len().min(room)]);
        }
        if let Some(sse) = self.sse.as_mut() {
            match sse.feed(&decoded) {
                Ok(frames) => {
                    for frame in frames {
                        self.frames += 1;
                        // R-313: an event whose data is not JSON makes its request's facts unreadable (never zero
                        // text).
                        let event = serde_json::from_str::<Value>(&frame.data);
                        if event.is_err() {
                            invalid(ex, "event stream: an event's data is not JSON".to_owned());
                        }
                        relay.sse.set(relay.sse.get() + 1);
                        relay.counts.sse_frames.fetch_add(1, Ordering::SeqCst);
                        relay.log.line(&json!({"type": "sse", "conn": relay.conn,
                                         "seq": frame.id.as_deref().and_then(|i| i.parse::<u64>().ok()),
                                         "id": frame.id, "mono_ns": at, "data_bytes": frame.data.len(),
                                         "json": event.is_ok(),
                                         "text_bytes": event.as_ref().map_or(0, text_bytes)}));
                    }
                }
                Err(e) => {
                    invalid(ex, format!("event stream: {e}"));
                    self.sse = None;
                }
            }
        }
        (used, ended)
    }

    /// Complete the record: the end, how it ended, the body's state, the counts.
    fn close(&self, ex: &mut Exchange, end: i64, ended_by: &str) {
        let items = if self.keep {
            serde_json::from_slice::<Value>(&self.kept)
                .ok()
                .and_then(|v| v.get("items").and_then(Value::as_array).map(Vec::len))
        } else {
            None
        };
        let state = match ended_by {
            "body" => "complete",
            "client_close" => "cancelled",
            _ => "truncated",
        };
        let r = &mut ex.record;
        r.insert("end_mono_ns".into(), json!(end));
        r.insert("ended_by".into(), json!(ended_by));
        r.insert("body_state".into(), json!(state));
        r.insert("bytes".into(), json!(self.bytes));
        r.insert("wire_out".into(), json!(self.wire));
        r.insert("frames".into(), json!(self.frames));
        r.insert("items".into(), json!(items));
        r.insert("trailers".into(), json!(self.chunked.trailers));
        r.entry("status").or_insert(Value::Null);
        r.entry("headers_mono_ns").or_insert(Value::Null);
        r.entry("content_type").or_insert(Value::Null);
    }
}

/// An in-flight exchange's end at the connection's end: never before its own start or response head (a request read
/// after the client's close was seen starts after it).
fn not_before(ex: &Exchange, end: i64) -> i64 {
    ["start_mono_ns", "headers_mono_ns"]
        .iter()
        .filter_map(|k| ex.record.get(*k).and_then(Value::as_i64))
        .fold(end, i64::max)
}

/// An exchange whose facts cannot be read, and why (the first reason kept).
fn invalid(ex: &mut Exchange, why: String) {
    ex.record.entry("invalid").or_insert(json!(why));
}

/// One direction's bytes read and not yet written.
#[derive(Debug, Default)]
struct Pipe {
    pending: Vec<u8>,
    /// End of file read from the source (its half close or full close), when.
    eof: Option<i64>,
    /// The destination's write side was shut after the source's end of file was passed on.
    shut: bool,
}

fn readable(fd: &UnixStream, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
    match (&*fd).read(buf) {
        Ok(n) => Ok(Some(n)),
        Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn writable(fd: &UnixStream, bytes: &[u8]) -> std::io::Result<usize> {
    match (&*fd).write(bytes) {
        Ok(n) => Ok(n),
        Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted =>
        {
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

/// A non-blocking connect to the host's socket (r2 E2, R-307): a full listen queue (EAGAIN) is retried on a new socket
/// every tick until the stop; Err(why): `proxy_stop`, or the error.
fn connect(upstream: &Path, stop: &AtomicBool) -> Result<UnixStream, String> {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let addr = SocketAddrUnix::new(upstream).map_err(|e| e.to_string())?;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err("proxy_stop".to_owned());
        }
        let fd = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .map_err(|e| e.to_string())?;
        match rustix::net::connect(&fd, &addr) {
            Ok(()) => return Ok(UnixStream::from(fd)),
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {
                std::thread::sleep(Duration::from_nanos(
                    u64::try_from(TICK.tv_nsec).unwrap_or(20_000_000),
                ));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

impl Relay {
    fn run(self, client: UnixStream, upstream: &Path) {
        let host = match connect(upstream, &self.stop) {
            Ok(host) => host,
            Err(why) => {
                self.counts.connect_failed.fetch_add(1, Ordering::SeqCst);
                self.log.line(
                    &json!({"type": "connect_failed", "conn": self.conn, "why": why,
                                      "mono_ns": parts::mono_ns()}),
                );
                return;
            }
        };
        let mut requests = Requests::default();
        let mut pending: VecDeque<Exchange> = VecDeque::new();
        let mut response = Response::default();
        let (ended_by, closed) = match (client.set_nonblocking(true), host.set_nonblocking(true)) {
            (Ok(()), Ok(())) => {
                self.relay(&client, &host, &mut requests, &mut pending, &mut response)
            }
            _ => ("proxy_stop", None),
        };
        // Both sides ended without completing a response: the host closed first.
        let ended_by = if ended_by == "ended" {
            "host_close"
        } else {
            ended_by
        };
        // What is still in flight ends at the close: on the client's full close when the proxy saw it (r3 E3, R-403:
        // when the client stopped, not when the upload it handed over was drained to the host).
        let now = parts::mono_ns();
        let end = match (ended_by, closed) {
            ("client_close", Some(at)) => at,
            _ => now,
        };
        // Accepted bytes no record accounts for (r3 E3, R-406): counted, the upload not delivered.
        let lost = requests.unattributed();
        if lost > 0 {
            self.counts.uploads_truncated.fetch_add(1, Ordering::SeqCst);
            self.log.line(
                &json!({"type": "unattributed", "conn": self.conn, "bytes": lost, "mono_ns": now}),
            );
        }
        if let Some(mut ex) = pending.pop_front() {
            let end = not_before(&ex, end);
            response.close(&mut ex, end, ended_by);
            self.done(ex);
        }
        for mut ex in pending.into_iter().chain(requests.unfinished()) {
            let end = not_before(&ex, end);
            Response::default().close(&mut ex, end, ended_by);
            self.done(ex);
        }
        self.flush_late(true);
        if let Some(why) = requests.invalid {
            self.log.line(
                &json!({"type": "stray", "conn": self.conn, "side": "client", "why": why,
                                  "mono_ns": now}),
            );
        }
    }

    /// Relay until both sides ended, the client closed, the host closed under an upload, or the stop; how it ended and
    /// when the proxy saw the client's full close (r3 E3), if it did.
    fn relay(
        &self,
        client: &UnixStream,
        host: &UnixStream,
        requests: &mut Requests,
        pending: &mut VecDeque<Exchange>,
        response: &mut Response,
    ) -> (&'static str, Option<i64>) {
        use rustix::event::PollFlags as P;
        let mut up = Pipe::default();
        let mut down = Pipe::default();
        let mut buf = vec![0u8; 1 << 16];
        // The client's full close (r2 E2): from then on the upload it handed over is drained to the host, the host's
        // bytes read and dropped; the relay ends once the upload is written (or at the stop). `closed`: when the proxy
        // saw the close (r3 E3), also while the upload it handed over still waits in the socket.
        let mut client_gone = false;
        let mut closed: Option<i64> = None;
        let ended_by = loop {
            if self.stop.load(Ordering::SeqCst) {
                break "proxy_stop";
            }
            if up.shut && down.shut {
                break "ended";
            }
            if client_gone && up.pending.is_empty() {
                break "client_close";
            }
            let mut client_events = P::empty();
            let room = up.pending.len() < PENDING_MAX;
            if !client_gone && up.eof.is_none() && room {
                client_events |= P::IN;
            }
            if !client_gone && !down.pending.is_empty() {
                client_events |= P::OUT;
            }
            let mut host_events = P::empty();
            if down.eof.is_none() && down.pending.len() < PENDING_MAX {
                host_events |= P::IN;
            }
            if !up.pending.is_empty() {
                host_events |= P::OUT;
            }
            // A side is polled only for what the relay waits for: a hang-up is reported whatever the events, so a
            // side with nothing to wait for would wake the poll at once. The client's full close (a hang-up) is waited
            // for until it is seen or the proxy shut the client's write side, also while its bytes wait for room
            // (r3 E3: the close is stamped when the client stopped, not after the drain).
            let want_client = !client_events.is_empty() || (closed.is_none() && !down.shut);
            let want_host = !host_events.is_empty();
            let (client_rev, host_rev) = {
                let mut fds = Vec::with_capacity(2);
                if want_client {
                    fds.push(rustix::event::PollFd::new(client, client_events));
                }
                if want_host {
                    fds.push(rustix::event::PollFd::new(host, host_events));
                }
                match rustix::event::poll(&mut fds, Some(&TICK)) {
                    Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => {}
                    Err(_) => break "proxy_stop",
                }
                let mut revents = fds.iter().map(rustix::event::PollFd::revents);
                let client_rev = if want_client {
                    revents.next().unwrap_or(P::empty())
                } else {
                    P::empty()
                };
                (client_rev, revents.next().unwrap_or(P::empty()))
            };
            // The client: its bytes, its end of file.
            if !client_gone
                && up.eof.is_none()
                && room
                && client_rev.intersects(P::IN | P::HUP | P::ERR)
            {
                match readable(client, &mut buf) {
                    Ok(Some(0)) => up.eof = Some(parts::mono_ns()),
                    Ok(Some(n)) => {
                        self.read.set(self.read.get() + n as u64);
                        requests.feed(self, &buf[..n], parts::mono_ns(), pending);
                        up.pending.extend_from_slice(&buf[..n]);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        closed = closed.or_else(|| Some(parts::mono_ns()));
                        client_gone = true;
                    }
                }
            }
            // HUP before the proxy shut the client's write side: the client closed both directions (a half close
            // alone is an end of file), stamped when seen; once its accepted bytes are read the response in flight
            // is abandoned, the accepted upload still drained.
            if closed.is_none() && client_rev.intersects(P::HUP | P::ERR) && !down.shut {
                closed = Some(parts::mono_ns());
            }
            if closed.is_some() && up.eof.is_some() {
                client_gone = true;
            }
            if !client_gone && !down.pending.is_empty() && client_rev.contains(P::OUT) {
                match writable(client, &down.pending) {
                    Ok(n) => {
                        let at = parts::mono_ns();
                        let sent: Vec<u8> = down.pending.drain(..n).collect();
                        self.forwarded(pending, response, &sent, at);
                    }
                    Err(_) => {
                        closed = closed.or_else(|| Some(parts::mono_ns()));
                        client_gone = true;
                    }
                }
            }
            // The host: its bytes (dropped once the client is gone), its end of file.
            if down.eof.is_none() && host_rev.intersects(P::IN | P::HUP | P::ERR) {
                match readable(host, &mut buf) {
                    Ok(Some(0)) => down.eof = Some(parts::mono_ns()),
                    Ok(Some(n)) if !client_gone => down.pending.extend_from_slice(&buf[..n]),
                    Ok(Some(_) | None) => {}
                    Err(_) => break "host_close",
                }
            }
            if client_gone {
                down.pending.clear();
            }
            if !up.pending.is_empty() && host_rev.contains(P::OUT) {
                match writable(host, &up.pending) {
                    Ok(n) => {
                        up.pending.drain(..n);
                        self.written.set(self.written.get() + n as u64);
                        self.uploaded(pending, parts::mono_ns());
                        self.flush_late(false);
                    }
                    Err(_) => break "host_close",
                }
            }
            if !up.pending.is_empty() && host_rev.intersects(P::ERR) {
                break "host_close";
            }
            // An end of file is passed on once its direction's bytes are written.
            if up.eof.is_some() && up.pending.is_empty() && !up.shut {
                let _ = host.shutdown(std::net::Shutdown::Write);
                up.shut = true;
            }
            if !client_gone && down.eof.is_some() && down.pending.is_empty() && !down.shut {
                // A response framed by the close ends here.
                if response.framing == Some(Framing::Close)
                    && let Some(mut ex) = pending.pop_front()
                {
                    response.close(&mut ex, parts::mono_ns(), "body");
                    self.done(ex);
                    *response = Response::default();
                }
                let _ = client.shutdown(std::net::Shutdown::Write);
                down.shut = true;
            }
        };
        self.log.line(
            &json!({"type": "connection", "conn": self.conn, "ended_by": ended_by,
                              "client_eof_mono_ns": up.eof, "host_eof_mono_ns": down.eof,
                              "sse_frames": self.sse.get(), "mono_ns": parts::mono_ns()}),
        );
        (ended_by, closed)
    }

    /// The exchanges (in flight or waiting) whose last byte the host now has: their upload done at `at` (r3 E3).
    fn uploaded(&self, pending: &mut VecDeque<Exchange>, at: i64) {
        let written = self.written.get();
        for ex in pending.iter_mut().chain(self.late.borrow_mut().iter_mut()) {
            if ex.upload_done.is_none() && written >= ex.declared_end {
                ex.upload_done = Some(at);
            }
        }
    }

    /// Host bytes forwarded at `at` feed the responses of the pending requests in order: each consumes its framed
    /// bytes, the rest starts the next (R-110); bytes with no request waiting are logged as stray.
    fn forwarded(
        &self,
        pending: &mut VecDeque<Exchange>,
        response: &mut Response,
        mut bytes: &[u8],
        at: i64,
    ) {
        while !bytes.is_empty() {
            let Some(ex) = pending.front_mut() else {
                self.log
                    .line(&json!({"type": "stray", "conn": self.conn, "side": "host",
                                      "bytes": bytes.len(), "mono_ns": at}));
                return;
            };
            let (used, ended) = response.feed(ex, self, bytes, at);
            bytes = &bytes[used..];
            if ended && let Some(mut ex) = pending.pop_front() {
                response.close(&mut ex, at, "body");
                self.done(ex);
                *response = Response::default();
            } else if !ended {
                return;
            }
        }
    }

    /// An ended exchange is recorded once its whole upload is written to the host; until then it waits (the host may
    /// answer before it read the whole upload, R-109), at the relay's end it is recorded as it stands (r2 E2).
    fn done(&self, ex: Exchange) {
        if self.written.get() >= ex.declared_end {
            self.record(ex);
        } else {
            self.late.borrow_mut().push(ex);
        }
    }

    /// Record the waiting exchanges whose upload is written now (`all`: every one, the relay ended).
    fn flush_late(&self, all: bool) {
        let late = std::mem::take(&mut *self.late.borrow_mut());
        for ex in late {
            if all || self.written.get() >= ex.declared_end {
                self.record(ex);
            } else {
                self.late.borrow_mut().push(ex);
            }
        }
    }

    /// The record with its upload (r2 E2): the bytes of the request the proxy accepted from the client, those of them
    /// written to the host, delivered when the whole request (head and declared body) was written.
    fn record(&self, mut ex: Exchange) {
        let accepted = self.read.get().clamp(ex.up_start, ex.declared_end) - ex.up_start;
        let delivered = self.written.get().clamp(ex.up_start, ex.declared_end) - ex.up_start;
        let (state, done) = if self.written.get() >= ex.declared_end {
            (
                "delivered",
                ex.upload_done.or_else(|| Some(parts::mono_ns())),
            )
        } else {
            self.counts.uploads_truncated.fetch_add(1, Ordering::SeqCst);
            ("truncated", None)
        };
        let r = &mut ex.record;
        // The command its body named, read to the body's end (r3 E3, R-410).
        if let Some(seq) = r.get("seq").and_then(Value::as_u64)
            && let Some(command) = self.commands.borrow_mut().remove(&seq)
        {
            r.insert("command".into(), command);
        }
        r.insert("upload_bytes".into(), json!(accepted));
        r.insert("wire_in".into(), json!(delivered));
        r.insert("upload_state".into(), json!(state));
        r.insert("upload_done_mono_ns".into(), json!(done));
        self.counts.ended.fetch_add(1, Ordering::SeqCst);
        self.log.line(&Value::Object(ex.record));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dechunk_all(pieces: &[&[u8]]) -> (Vec<u8>, usize, bool, bool) {
        let mut d = Dechunk::default();
        let mut out = Vec::new();
        let mut used = 0;
        for piece in pieces {
            used += d.feed(piece, &mut out).unwrap();
        }
        (out, used, d.done(), d.trailers)
    }

    /// R-111: data inside an unfinished chunk is delivered as it arrives; a trailer section ends the body and is not
    /// body; bytes after the end are not consumed (the next response's).
    #[test]
    fn t10s2b_dechunk_counts_bytes_as_they_pass_and_trailers_are_not_body() {
        let (out, used, done, _) = dechunk_all(&[b"1000\r\n", &[b'a'; 1000]]);
        assert_eq!((out.len(), used, done), (1000, 1006, false));
        let wire = b"3\r\nxyz\r\n0\r\nX-Count: 3\r\n\r\nHTTP/1.1";
        let (out, used, done, trailers) = dechunk_all(&[wire]);
        assert_eq!(out, b"xyz");
        assert_eq!(used, wire.len() - b"HTTP/1.1".len());
        assert!(done && trailers);
        let split: Vec<&[u8]> = wire[..wire.len() - 8].chunks(1).collect();
        let (out, used, done, _) = dechunk_all(&split);
        assert_eq!(
            (out.as_slice(), used, done),
            (&b"xyz"[..], wire.len() - 8, true)
        );
    }

    /// R-201: a failed exchange leaves no side socket behind.
    #[test]
    fn t10s2b_a_failed_exchange_unlinks_the_side_socket() {
        let dir = tempfile::Builder::new()
            .prefix("m4t10s2b-swap-")
            .tempdir()
            .unwrap();
        std::fs::create_dir(dir.path().join(".hoh")).unwrap();
        let _host = UnixListener::bind(dir.path().join(".hoh").join(HOST)).unwrap();
        let failed: fn(&Path, &Path) -> rustix::io::Result<()> =
            |_, _| Err(rustix::io::Errno::PERM);
        let got = Swap::bind_with(dir.path(), failed);
        assert!(got.is_err(), "the exchange failed but the bind returned Ok");
        assert!(
            std::fs::symlink_metadata(dir.path().join(".hoh").join(SIDE)).is_err(),
            "the side socket is left after a failed exchange"
        );
        let (mut swap, _listener) = Swap::bind(dir.path()).unwrap();
        assert_eq!(swap.restore()["restored"], true);
    }
}
