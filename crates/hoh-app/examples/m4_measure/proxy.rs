//! `m4_measure proxy`: the counting proxy on the TUI's host socket (M4-T10 S2-B; lead ruling Q5 (i); plan §4 P3).
//!
//! The TUI finds its host by `<project>/.hoh/host.json`, whose socket is `<project>/.hoh/host.sock`. The proxy binds its
//! own socket beside it (`.hoh/m4px.sock`, a name as long as `host.sock`) and exchanges the two names in one
//! `renameat2(RENAME_EXCHANGE)`: from then on a connection to `.hoh/host.sock` reaches the proxy, which connects to the
//! host's socket (now named `.hoh/m4px.sock`) and copies every byte both ways unchanged as soon as it is read (the TUI
//! gets exactly the host's bytes and the host exactly the TUI's). The same fixture idea as the T05 S5a 403 test's proxy.
//! On SIGTERM, SIGINT, SIGHUP or its starter's end (PR_SET_PDEATHSIG, the starter checked after it is set) it stops
//! accepting, ends its relays, exchanges the names back when both still hold the inodes it recorded, removes its own
//! socket, writes its final line and exits 0. It never records a header's value (the token stays unread).
//!
//! The log (`--log`, one JSON object per line, written whole) on the starter's CLOCK_MONOTONIC; `--ready` reports the
//! clock as {boot_id, time_ns} (DC-T10S2A-CLOCKS):
//! - `request`, when its response ended or its connection closed: method, path, query (decoded), range (`Range:
//!   bytes=a-b` as [a, b]), command (`kind` and `command_id` of a `POST /v1/commands` body: a transport retry of one
//!   id is recorded with that id), start_mono_ns (the read that held the request's first byte), status,
//!   headers_mono_ns (the response head forwarded whole), end_mono_ns (the body's last byte forwarded to the client;
//!   for a response cut short, the close) with ended_by (`body`, `client_close`, `host_close`, `proxy_stop`), bytes
//!   (the body, dechunked), wire_in/wire_out, content_type, items (a JSON page's top-level `items` count), frames;
//! - `sse`, per server-sent event of a text/event-stream response when it was forwarded: seq (its `id:`), data_bytes,
//!   text_bytes (the string values named `text` under its `payload`);
//! - `final`: connections, requests, whether the names were exchanged back.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufWriter, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::parts::{self, Chunked, SseParser};
use crate::tui::{Opts, R, clock, identity, write_json};

/// The proxy's own socket beside the host's: as many bytes as `host.sock`.
pub const SIDE: &str = "m4px.sock";
pub const HOST: &str = "host.sock";
/// A JSON body kept to count a page's items or to read a command: at most this many bytes.
const KEEP_BODY: usize = 8 * 1024 * 1024;
const TICK: rustix::time::Timespec = rustix::time::Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};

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

/// Red stub: the names' exchange as round 1 did it.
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

    /// Red stub: round 1's bind with the exchange as a parameter (a failed exchange returns, its side socket left).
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
        exchange(&side, &host)?;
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
        if let Err(e) = rustix::fs::renameat_with(
            rustix::fs::CWD,
            &self.side,
            rustix::fs::CWD,
            &self.host,
            rustix::fs::RenameFlags::EXCHANGE,
        ) {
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

/// The log: one JSON object per line, each line written whole and flushed.
#[derive(Debug, Clone)]
struct Log(Arc<Mutex<BufWriter<std::fs::File>>>);

impl Log {
    fn line(&self, value: &Value) {
        let mut out = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }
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
    let log = Log(Arc::new(Mutex::new(BufWriter::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(opts.get("log")?)?,
    ))));
    let (mut swap, listener) = Swap::bind(&project)?;
    listener.set_nonblocking(true)?;
    write_json(
        Path::new(opts.get("ready")?),
        &json!({"process": identity(std::process::id())?, "clock": clock()?, "started_mono_ns": parts::mono_ns(),
                "socket": swap.host, "upstream": swap.side, "ours": [swap.ours.0, swap.ours.1],
                "theirs": [swap.theirs.0, swap.theirs.1]}),
    )?;
    let stop = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(AtomicU64::new(0));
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
                    requests: Arc::clone(&requests),
                };
                let upstream = swap.side.clone();
                relays.push(std::thread::spawn(move || relay.run(&client, &upstream)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
    }
    stop.store(true, Ordering::SeqCst);
    drop(listener);
    // Each relay looks at `stop` every tick; one that has not ended within 5 s is left to the process exit.
    let end = parts::mono_ns() + 5_000_000_000;
    let mut unjoined = 0;
    for relay in relays {
        while !relay.is_finished() && parts::mono_ns() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        if relay.is_finished() {
            let _ = relay.join();
        } else {
            unjoined += 1;
        }
    }
    let restored = swap.restore();
    log.line(
        &json!({"type": "final", "connections": conn, "requests": requests.load(Ordering::SeqCst),
                     "unjoined_relays": unjoined, "swap": restored, "mono_ns": parts::mono_ns()}),
    );
    Ok(0)
}

// ---- one connection ------------------------------------------------------------------------------------------------

struct Relay {
    conn: u64,
    log: Log,
    stop: Arc<AtomicBool>,
    requests: Arc<AtomicU64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Close,
    Empty,
    Length(usize),
    Chunked,
}

/// One request and its response as they pass.
#[derive(Debug, Default)]
struct Exchange {
    record: serde_json::Map<String, Value>,
    body: Vec<u8>,
}

/// The client's bytes cut into requests (Content-Length bodies).
#[derive(Debug, Default)]
struct Requests {
    head: Vec<u8>,
    start: i64,
    body_left: usize,
    current: Option<Exchange>,
    seq: u64,
}

/// The host's bytes of one response.
#[derive(Debug, Default)]
struct Response {
    head: Vec<u8>,
    framing: Option<Framing>,
    left: usize,
    chunked: Chunked,
    sse: Option<SseParser>,
    keep: bool,
    kept: Vec<u8>,
    bytes: usize,
    frames: u64,
    wire: usize,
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

impl Requests {
    /// Client bytes read at `at`; each request whose head and body are complete goes to `done`.
    fn feed(&mut self, conn: u64, mut input: &[u8], at: i64, done: &mut VecDeque<Exchange>) {
        while !input.is_empty() {
            if let Some(current) = self.current.as_mut() {
                let take = self.body_left.min(input.len());
                let room = KEEP_BODY.saturating_sub(current.body.len());
                current.body.extend_from_slice(&input[..take.min(room)]);
                self.body_left -= take;
                input = &input[take..];
                if self.body_left == 0
                    && let Some(mut exchange) = self.current.take()
                {
                    command(&mut exchange);
                    done.push_back(exchange);
                }
                continue;
            }
            if self.head.is_empty() {
                // The read that holds a request's first byte: its start.
                self.start = at;
            }
            self.head.extend_from_slice(input);
            input = &[];
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut request = httparse::Request::new(&mut headers);
            let Ok(httparse::Status::Complete(len)) = request.parse(&self.head) else {
                return;
            };
            self.seq += 1;
            let target = request.path.unwrap_or("");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let query: serde_json::Map<String, Value> = query
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    (decode(k), json!(decode(v)))
                })
                .collect();
            let length: usize = header(request.headers, "content-length")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut exchange = Exchange::default();
            let r = &mut exchange.record;
            r.insert("type".into(), json!("request"));
            r.insert("conn".into(), json!(conn));
            r.insert("seq".into(), json!(self.seq));
            r.insert("method".into(), json!(request.method.unwrap_or("")));
            r.insert("path".into(), json!(path));
            r.insert("query".into(), Value::Object(query));
            r.insert(
                "range".into(),
                header(request.headers, "range").map_or(Value::Null, range),
            );
            r.insert("command".into(), Value::Null);
            r.insert("start_mono_ns".into(), json!(self.start));
            r.insert("wire_in".into(), json!(len + length));
            let rest = self.head.split_off(len);
            self.head.clear();
            self.body_left = length;
            if length == 0 {
                command(&mut exchange);
                done.push_back(exchange);
            } else {
                self.current = Some(exchange);
            }
            self.feed(conn, &rest, at, done);
        }
    }
}

/// A `POST /v1/commands` body's command kind and id, as the request carried them.
fn command(exchange: &mut Exchange) {
    let r = &exchange.record;
    if r.get("method").and_then(Value::as_str) != Some("POST")
        || r.get("path").and_then(Value::as_str) != Some("/v1/commands")
    {
        return;
    }
    let body: Value = serde_json::from_slice(&exchange.body).unwrap_or(Value::Null);
    exchange.record.insert(
        "command".into(),
        json!({"name": body.get("kind").cloned().unwrap_or(Value::Null),
               "command_id": body.get("command_id").cloned().unwrap_or(Value::Null)}),
    );
    exchange.body.clear();
}

impl Response {
    /// Host bytes forwarded to the client at `at`. True once the response has ended.
    fn feed(&mut self, ex: &mut Exchange, log: &Log, conn: u64, input: &[u8], at: i64) -> bool {
        self.wire += input.len();
        if self.framing.is_some() {
            return self.body(ex, log, conn, input, at);
        }
        self.head.extend_from_slice(input);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        let Ok(httparse::Status::Complete(len)) = response.parse(&self.head) else {
            return false;
        };
        let status = response.code.unwrap_or(0);
        let content_type = header(response.headers, "content-type")
            .unwrap_or("")
            .to_owned();
        let head_only = ex.record.get("method").and_then(Value::as_str) == Some("HEAD");
        let framing = if head_only || (100..200).contains(&status) || status == 204 || status == 304
        {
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
        if let Framing::Length(n) = framing {
            self.left = n;
        }
        if framing == Framing::Empty || framing == Framing::Length(0) {
            return true;
        }
        let rest = self.head.split_off(len);
        self.head.clear();
        self.body(ex, log, conn, &rest, at)
    }

    fn body(&mut self, ex: &mut Exchange, log: &Log, conn: u64, input: &[u8], at: i64) -> bool {
        let mut decoded = Vec::new();
        let ended = match self.framing {
            Some(Framing::Length(_)) => {
                let take = self.left.min(input.len());
                decoded.extend_from_slice(&input[..take]);
                self.left -= take;
                self.left == 0
            }
            Some(Framing::Chunked) => {
                if self.chunked.feed(input, &mut decoded).is_err() {
                    ex.record.insert("framing_error".into(), json!(true));
                }
                self.chunked.done
            }
            Some(Framing::Close) => {
                decoded.extend_from_slice(input);
                false
            }
            Some(Framing::Empty) | None => true,
        };
        self.bytes += decoded.len();
        if self.keep && self.kept.len() < KEEP_BODY {
            let room = KEEP_BODY - self.kept.len();
            self.kept
                .extend_from_slice(&decoded[..decoded.len().min(room)]);
        }
        if let Some(sse) = self.sse.as_mut() {
            for frame in sse.feed(&decoded).unwrap_or_default() {
                self.frames += 1;
                let event: Value = serde_json::from_str(&frame.data).unwrap_or(Value::Null);
                log.line(&json!({"type": "sse", "conn": conn,
                                 "seq": frame.id.as_deref().and_then(|i| i.parse::<u64>().ok()),
                                 "id": frame.id, "mono_ns": at, "data_bytes": frame.data.len(),
                                 "text_bytes": text_bytes(&event)}));
            }
        }
        ended
    }

    /// Complete the record: the end, how it ended, the counts.
    fn close(&self, ex: &mut Exchange, end: i64, ended_by: &str) {
        let items = if self.keep {
            serde_json::from_slice::<Value>(&self.kept)
                .ok()
                .and_then(|v| v.get("items").and_then(Value::as_array).map(Vec::len))
        } else {
            None
        };
        let r = &mut ex.record;
        r.insert("end_mono_ns".into(), json!(end));
        r.insert("ended_by".into(), json!(ended_by));
        r.insert("bytes".into(), json!(self.bytes));
        r.insert("wire_out".into(), json!(self.wire));
        r.insert("frames".into(), json!(self.frames));
        r.insert("items".into(), json!(items));
        r.entry("status").or_insert(Value::Null);
        r.entry("headers_mono_ns").or_insert(Value::Null);
        r.entry("content_type").or_insert(Value::Null);
    }
}

impl Relay {
    fn run(self, client: &UnixStream, upstream: &Path) {
        let host = match UnixStream::connect(upstream) {
            Ok(host) => host,
            Err(e) => {
                self.log.line(
                    &json!({"type": "connect_failed", "conn": self.conn, "error": e.to_string(),
                                      "mono_ns": parts::mono_ns()}),
                );
                return;
            }
        };
        let mut requests = Requests::default();
        let mut pending: VecDeque<Exchange> = VecDeque::new();
        let mut response = Response::default();
        let mut client_reads = true;
        let mut buf = vec![0u8; 1 << 16];
        let ended_by = loop {
            if self.stop.load(Ordering::SeqCst) {
                break "proxy_stop";
            }
            let (host_rev, client_rev) = {
                let mut fds = [
                    rustix::event::PollFd::new(&host, rustix::event::PollFlags::IN),
                    rustix::event::PollFd::new(client, rustix::event::PollFlags::IN),
                ];
                let n = if client_reads { 2 } else { 1 };
                match rustix::event::poll(&mut fds[..n], Some(&TICK)) {
                    Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => {}
                    Err(_) => break "proxy_stop",
                }
                let client_rev = if client_reads {
                    fds[1].revents()
                } else {
                    rustix::event::PollFlags::empty()
                };
                (fds[0].revents(), client_rev)
            };
            if !client_rev.is_empty() {
                match (&*client).read(&mut buf) {
                    Ok(0) | Err(_) => {
                        // A full close abandons what is in flight; a half close still reads the response.
                        if client_rev.contains(rustix::event::PollFlags::HUP) {
                            break "client_close";
                        }
                        client_reads = false;
                        let _ = host.shutdown(std::net::Shutdown::Write);
                    }
                    Ok(n) => {
                        requests.feed(self.conn, &buf[..n], parts::mono_ns(), &mut pending);
                        if (&host).write_all(&buf[..n]).is_err() {
                            break "host_close";
                        }
                    }
                }
            }
            if !host_rev.is_empty() {
                match (&host).read(&mut buf) {
                    Ok(0) | Err(_) => {
                        // A response framed by the close ends here.
                        if response.framing == Some(Framing::Close)
                            && let Some(mut ex) = pending.pop_front()
                        {
                            response.close(&mut ex, parts::mono_ns(), "body");
                            self.done(ex);
                        }
                        break "host_close";
                    }
                    Ok(n) => {
                        if (&*client).write_all(&buf[..n]).is_err() {
                            break "client_close";
                        }
                        let at = parts::mono_ns();
                        self.forwarded(&mut pending, &mut response, &buf[..n], at);
                    }
                }
            }
        };
        // What is still in flight ends at the close.
        let end = parts::mono_ns();
        if let Some(mut ex) = pending.pop_front() {
            response.close(&mut ex, end, ended_by);
            self.done(ex);
        }
        for mut ex in pending.into_iter().chain(requests.current.take()) {
            Response::default().close(&mut ex, end, ended_by);
            self.done(ex);
        }
    }

    /// Host bytes forwarded at `at` feed the response of the oldest pending request; a response that ended is
    /// recorded (one response per connection read: the client asks `Connection: close`).
    fn forwarded(
        &self,
        pending: &mut VecDeque<Exchange>,
        response: &mut Response,
        bytes: &[u8],
        at: i64,
    ) {
        let Some(ex) = pending.front_mut() else {
            return;
        };
        if response.feed(ex, &self.log, self.conn, bytes, at)
            && let Some(mut ex) = pending.pop_front()
        {
            response.close(&mut ex, at, "body");
            self.done(ex);
            *response = Response::default();
        }
    }

    fn done(&self, ex: Exchange) {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.log.line(&Value::Object(ex.record));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
