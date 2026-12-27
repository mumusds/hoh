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
//! On SIGTERM, SIGINT, SIGHUP or its starter's end (PR_SET_PDEATHSIG, the starter checked after it is set) it logs
//! `stop`, stops accepting, ends its relays (each logs its `relay_end`), exchanges the names back when both still hold
//! the inodes it recorded (`swap_back`), removes its own socket and exits after its `exit` line with one status (the
//! one the call records' end record and the exit line hold, Amendment 4 C5.2): 0 when the evidence is complete, 1
//! when a relay did not end within the stop bound, a connect to the host failed, an upload was not delivered
//! (accepted bytes not all written to the host, or not all in complete requests: a request line the client cut
//! before its CRLF, r3 E3, R-406), a file before the call records was not written, its dry replay of the masked
//! capture was not valid, or its token verdict was not clean (Amendment 3 C1.4: a value of the known set outside an
//! X-HoH-Token header value, raw or in a decoder's value, an unusable extra header value, the known set over its
//! bound, a capture overflow, an unparsed head holding the header name: then only `token-verdict.json` is written and
//! no `exit` line; stderr names the counts, never a value). The token is held in memory only, to mask it (r6 B3):
//! `--token-file` names the file the TUI client reads it from (`<project>/.hoh/host.json`); a token under 16 bytes or
//! not printable ASCII is refused before anything is measured (`token_invalid`). No core dump; a panic shows no bytes.
//!
//! Record and replay at the call boundary (DC-T10S2B-OBS r6 A1.1, A1.4, B8, B9; [`crate::proxy_env`]): the relay of
//! one connection, `Relay::run` from the connect to `relay_end` with `relay`, `forwarded` and the parsers they call,
//! is generic over one [`Env`]; the live Env records every call in memory (nothing is written on the timed path) and
//! `m4_measure replay` re-runs the same code over the recorded results. The stop order: the stop, the relays joined
//! within the stop bound, the names exchanged back, the proved write-out (`--capture DIR`: the two read streams masked,
//! replay.json and the journal at `--log` from the dry replay, the calls last, their end record holding the exit
//! line; or `token-verdict.json` only), then that `exit` line (when the calls were written), then the exit.
//!
//! The log (`--log`; DC-T10S2B-OBS r4 P1): one JSON object per line, appended whole under one lock that
//! also stamps it, so `seq` is contiguous from 0 and `mono_ns` (the starter's CLOCK_MONOTONIC) non-decreasing; `kind`
//! and that kind's own fields, `of` the earlier line it belongs to (a connection's `accept`, a request's `request`, a
//! response's `response`). Byte progress is a cumulative offset; no line stores a duration, an end, a total, a count
//! or a summary (a request's end, its upload's completion, a response's body size are derived by
//! `tui_path.derive`). `--ready` reports the clock as {boot_id, time_ns} (DC-T10S2A-CLOCKS). The kinds:
//! - `begin` (pid, start_time, boot_id, time_ns, capture_cap), first; `exit` (status), last; `stop`, `swap_back`
//!   (restored);
//! - per connection: `accept`; `connect` or `connect_failed` (why: `proxy_stop` or the error); `client_read` (offset:
//!   the client's bytes accepted so far) and `host_write` (offset: those written to the host so far, r2 E2);
//!   `client_eof` (the client's half close read), `client_close` (its full close, logged when the proxy sees the
//!   hang-up, r3 E3: when the client stopped, also while its accepted bytes still wait for room), `host_shut` (the
//!   client's end of file passed on), `host_eof` (the host's end of file read), `client_shut` (that end passed on),
//!   `relay_end` (B4: the Env's sums client_read, host_written, host_read, client_written; unfinished_response: the
//!   bytes of a response not ended at the connection's end; unfinished_request: the bytes of a request head not
//!   complete there, or read after an unparsed head); `stray` (side, bytes: host bytes forwarded with no request
//!   waiting for them);
//! - per request, when its line was parsed, before the bytes of that read are forwarded: `request` (method, path,
//!   query decoded with one value per key, query_repeated: each decoded key the query repeated, once, in the order it
//!   repeated: the host refuses a repeated key, fix 2b Q5); `request_head` (length: the request's bytes, head and
//!   declared body; range: `Range: bytes=a-b` as [a, b]); `command` (name and command_id of a `POST /v1/commands`
//!   body: a transport retry of one id is recorded with that id; an `invalid` line instead when the body has no
//!   kind and command_id), written once the body was read to its end, whatever the response (R-410);
//! - per response: `response` (status, media: json, sse or other; B4: framing, length, chunked, close or none, and
//!   declared_len, a length framing's Content-Length, both read from the head) when its head was forwarded whole;
//!   `body` (offset:
//!   the body bytes written to the client so far, dechunked, trailers not body); `event` (id, data_bytes, json: its
//!   data parses as JSON, the host's events always do, crates/hoh-app/src/host/http.rs:1912-1922; text_bytes: the
//!   string values named `text` under its `payload`) per server-sent event when the bytes that completed it were
//!   forwarded, inside an unfinished chunk too; `body_end` (items: a JSON page's top-level `items` count; watermark:
//!   a getRun's; B4: wire_bytes, the bytes it consumed of the client's stream, interim heads and its own head
//!   included, and decoded_bytes) when the body's last byte, a trailer section's end included, was forwarded;
//! - `invalid` (why) of the connection, request or response whose facts cannot be read: an unparsed head, chunk
//!   framing, an SSE stream that does not decode, an event whose data is not JSON.
//!
//! Pipelined responses (R-110): each response consumes exactly its framed bytes and the rest of a read starts the next
//! one; the TUI itself sends `Connection: close` on every request (crates/hoh-client/src/client.rs:101-111).

use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::VecDeque;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::parts::{self, SseParser};
use crate::proxy_env::{self, Decoder, Env, HeadEnd, Live, Side, Store, TICK};
use crate::proxy_replay::{digest, removed};
use crate::schema::tags;
use crate::tui::{Opt, Opts, R, Takes, clock, identity};

/// The proxy's own socket beside the host's: as many bytes as `host.sock`.
pub const SIDE: &str = "m4px.sock";
pub const HOST: &str = "host.sock";
/// A JSON body kept to count a page's items or to read a command: at most this many bytes.
const KEEP_BODY: usize = 8 * 1024 * 1024;
/// A side is read only while the bytes waiting for the other side are fewer than this.
const PENDING_MAX: usize = 256 * 1024;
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

/// What the exit status is decided from (never logged: the log holds observations only).
#[derive(Debug, Default)]
pub(crate) struct Counts {
    connect_failed: AtomicU64,
    uploads_truncated: AtomicU64,
}

/// `proxy --project P --log L --capture DIR --token-file T --ready F --parent PID [--no-report] [--no-capture]
/// [--capture-cap BYTES] [--pause-write-out MARKER]` (the last two for tests only; the cap is recorded in every output).
/// `--no-report`: the driver's proxy, which writes no replay.json (C12.3). `--no-capture`: the perturbation arm (B7): the
/// live journal alone, `capture: off` in every output, no observation.
const OPTIONS: [Opt; 10] = [
    Opt::required("project", Takes::Text),
    Opt::required("log", Takes::Text),
    Opt::required("capture", Takes::Text),
    Opt::required("token-file", Takes::Text),
    Opt::required("ready", Takes::Text),
    Opt::required("parent", Takes::Number(i32::MAX as u64)),
    Opt::optional("no-report", Takes::Flag),
    Opt::optional("no-capture", Takes::Flag),
    // Amendment 3 C3 (R-1206): the test option only lowers the cap.
    Opt::optional("capture-cap", Takes::Number(proxy_env::CAP as u64)),
    Opt::optional("pause-write-out", Takes::Text),
];

/// The `proxy` command ([`OPTIONS`]).
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv, &OPTIONS)?;
    // B3: no core dump of the buffers; a panic names its place only.
    rustix::process::setrlimit(
        rustix::process::Resource::Core,
        rustix::process::Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )?;
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        eprintln!("m4_measure proxy: panic at {at}");
    }));
    let parent = i32::try_from(opts.num("parent", 0))?;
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
    let journal = PathBuf::from(opts.get("log")?);
    let capture = PathBuf::from(opts.get("capture")?);
    let pause = opts.opt("pause-write-out").map(Path::new);
    // C12.3: no report of an earlier replay stands beside this capture.
    removed(&capture.join(proxy_env::REPLAY))?;
    let report = (!opts.given("no-report")).then_some(proxy_env::REPLAY);
    let token = proxy_env::read_token(Path::new(opts.get("token-file")?))?;
    let cap = usize::try_from(opts.num("capture-cap", proxy_env::CAP as u64))?;
    // The option's use is a fact of its own (R-1600): its value may equal the production cap. The parser's presence bit
    // (R-1703), never derived from a value.
    let cap_option = opts.given("capture-cap");
    let off = opts.given("no-capture");
    let store = Arc::new(Store::new(cap, cap_option, &token).without_capture(off));
    let (mut swap, listener) = Swap::bind(&project)?;
    listener.set_nonblocking(true)?;
    let me = identity(std::process::id())?;
    let clock = clock()?;
    store.line(
        None,
        "begin",
        None,
        json!({"pid": me["pid"], "start_time": me["start_time"], "boot_id": clock["boot_id"],
               "time_ns": clock["time_ns"], "capture": store.arm(), "capture_cap": cap,
               "cap_option": cap_option}),
    );
    // C7.4: proved before it is written; a hit ends the proxy here, its verdict the only file (the names exchanged
    // back when `swap` drops).
    if let Err(e) = store.write_proved(
        Path::new(opts.get("ready")?),
        &proxy_env::pretty(&json!({
            "process": me, "clock": clock, "started_mono_ns": parts::mono_ns(), "capture": store.arm(),
            "socket": swap.host, "upstream": swap.side, "ours": [swap.ours.0, swap.ours.1],
            "theirs": [swap.theirs.0, swap.theirs.1]})),
    ) {
        store.refuse(&capture, None)?;
        return Err(e.into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let counts = Arc::new(Counts::default());
    let mut relays = Vec::new();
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
                let by = json!({"peer": peer(&client)});
                let conn = store.line(None, "accept", None, by).0;
                let env = Live::new(
                    conn,
                    Arc::clone(&store),
                    Arc::clone(&stop),
                    client,
                    swap.side.clone(),
                );
                let relay = Relay::new(conn, env, Arc::clone(&counts));
                relays.push(std::thread::spawn(move || relay.run()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
    }
    // The stop is logged before the relays can see it: a relay's end after this line ended by the stop.
    store.line(None, "stop", None, json!({}));
    store.stop_store(&stop);
    drop(listener);
    let end = parts::mono_ns() + STOP_BOUND_NS;
    let mut unjoined = 0u64;
    for relay in relays {
        while !relay.is_finished() && parts::mono_ns() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        if !(relay.is_finished() && relay.join().is_ok()) {
            unjoined += 1;
        }
    }
    // B8: the names are restored before the write-out, so a kill during it leaves the socket restored.
    let restored = swap.restore();
    store.line(
        None,
        "swap_back",
        None,
        json!({"restored": restored["restored"] == true}),
    );
    let connect_failed = counts.connect_failed.load(Ordering::SeqCst);
    let truncated = counts.uploads_truncated.load(Ordering::SeqCst);
    let complete = unjoined == 0 && connect_failed == 0 && truncated == 0;
    // Amendment 4 C5.2: the write-out computes the exit status once (the relays complete, its dry replay valid, no late
    // call, the files before the call records written) and seals the exit line of that status, its exact bytes, in
    // the call records' end record; `append_line` then appends the same line to the journal, and the same status is
    // the process's exit (tests/m4measure_sealed.rs compares the real exit code with the sealed and published status).
    // The line is stamped once, when the write-out first asks for it (after its dry replay, before its first byte: the
    // exit line of either status and the end record holding it are proved with the other output buffers, C5.4). A
    // failure to write the call records or to append the line comes after the status: `unsealed` makes the exit status
    // non-zero and records it in proxy-invalid.json, which the replay refuses (C7.5). A token verdict that is not clean
    // wrote no content and no exit line (C1.4): status 1.
    let output = proxy_env::proxy_output(pause, complete, report);
    let (out, exit) = proxy_env::append_line(&store, &journal, "exit", |line| {
        let out = proxy_env::write_out_as(&output, &store, &token, &capture, &journal, line);
        let exit = out.exit.clone();
        (out, exit)
    });
    let status = proxy_env::unsealed(
        &capture,
        proxy_env::PROXY_INVALID,
        report,
        &out,
        &exit,
        &token,
    );
    drop(token);
    if status == 0 && out.errors.is_empty() && matches!(exit, Ok(true)) {
        return Ok(0);
    }
    eprintln!(
        "m4_measure proxy: incomplete evidence: exit status {status}, unjoined relays {unjoined}, failed connects \
         {connect_failed}, uploads not delivered {truncated}, write-out errors {:?}, exit line {}, capture overflow \
         {}, late calls {}, token verdict {:?} (occurrences elsewhere {}, decoded {}, unusable header values {}), dry \
         replay refused by {:?}, names {restored}",
        out.errors,
        match &exit {
            Ok(true) => "ok".to_owned(),
            Ok(false) if !out.invalid.is_empty() =>
                "not written (the dry replay is INVALID)".to_owned(),
            Ok(false) if out.reasons.is_empty() => "not written (no call records)".to_owned(),
            Ok(false) => "not written (token-verdict.json only)".to_owned(),
            Err(e) => e.kind().to_string(),
        },
        out.overflow,
        out.late,
        tags(&out.reasons),
        out.masked.elsewhere + out.masked.residual,
        out.masked.decoded,
        out.masked.invalid,
        out.invalid,
    );
    Ok(status)
}

// ---- one connection ------------------------------------------------------------------------------------------------

/// One connection's relay over its Env (A1.1: the replayed section).
#[derive(Debug)]
pub(crate) struct Relay<E: Env> {
    /// The seq of its `accept` line: the connection's name in the log.
    pub(crate) conn: u64,
    pub(crate) env: E,
    counts: Arc<Counts>,
    /// The client's bytes read (accepted) and written to the host so far (r2 E2): the offsets of the progress lines.
    read: Cell<u64>,
    written: Cell<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    Close,
    Empty,
    Length(usize),
    Chunked,
}

/// One request and its response as they pass: its `request` line's seq, its `response` line's once the head was
/// forwarded, whether it is a HEAD request.
#[derive(Debug, Default)]
pub(crate) struct Exchange {
    request: u64,
    response: Option<u64>,
    head_only: bool,
}

/// The client's bytes cut into requests (Content-Length bodies).
#[derive(Debug, Default)]
pub(crate) struct Requests {
    head: Vec<u8>,
    /// The current request's line was parsed: its `request` line's seq and method.
    line: Option<(u64, String, bool)>,
    body_left: usize,
    /// The command body being read and its request's seq (r3 E3, R-410: read to its end whatever the response did).
    body: Vec<u8>,
    body_of: Option<u64>,
    /// Bytes no longer parsed (an unparsed head).
    invalid: bool,
    /// The bytes of an unparsed head and every byte after it (B4: part of `unfinished_request`).
    unparsed: u64,
    /// The client stream's bytes fed so far, and the offset where the current head began (Amendment 3 C1.1).
    fed: u64,
    head_from: u64,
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
pub(crate) struct Response {
    head: Vec<u8>,
    framing: Option<Framing>,
    left: usize,
    chunked: Dechunk,
    sse: Option<SseParser>,
    keep: bool,
    kept: Vec<u8>,
    /// The body bytes forwarded so far (dechunked): the `body` lines' offset.
    bytes: usize,
    /// The framing could not be read: the rest of the connection's bytes are not parsed.
    broken: bool,
    /// The bytes it consumed of the client's stream, interim heads and its own head included (B4 `wire_bytes`).
    wire: u64,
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

/// Every string of a parsed JSON value, object keys included (C1.3 decoder Json: what the parsers read).
pub fn json_strings(value: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    let mut todo = vec![value];
    while let Some(v) = todo.pop() {
        match v {
            Value::String(s) => out.push(s.as_str()),
            Value::Array(items) => todo.extend(items),
            Value::Object(map) => {
                for (k, v) in map {
                    out.push(k.as_str());
                    todo.push(v);
                }
            }
            _ => {}
        }
    }
    out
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
    /// Client bytes read, before they are forwarded: a request's line writes its `request` line (its start); a
    /// complete head its `request_head` (the request's length: head and declared body) and opens its exchange in
    /// `pending`; a command's body is read here to its end, whenever its response ended (r3 E3, R-410), and its
    /// `command` line written.
    pub(crate) fn feed<E: Env>(
        &mut self,
        relay: &Relay<E>,
        mut input: &[u8],
        pending: &mut VecDeque<Exchange>,
    ) {
        let (base, total) = (self.fed, input.len());
        self.fed += total as u64;
        if self.invalid {
            self.unparsed += input.len() as u64;
            return;
        }
        while !input.is_empty() && !self.invalid {
            if self.body_left > 0 {
                let take = self.body_left.min(input.len());
                if self.body_of.is_some() {
                    let room = KEEP_BODY.saturating_sub(self.body.len());
                    self.body.extend_from_slice(&input[..take.min(room)]);
                }
                self.body_left -= take;
                input = &input[take..];
                if self.body_left == 0 {
                    self.command(relay);
                }
                continue;
            }
            let before = self.head.len();
            if before == 0 {
                self.head_from = base + (total - input.len()) as u64;
            }
            self.head.extend_from_slice(input);
            if self.line.is_none()
                && let Some(end) = self.head.windows(2).position(|w| w == b"\r\n")
            {
                let line = String::from_utf8_lossy(&self.head[..end]).into_owned();
                let mut words = line.split(' ');
                let method = words.next().unwrap_or("").to_owned();
                let raw_target = words.next().unwrap_or("");
                let (path, query, repeated) = target(raw_target);
                let seq = relay.env.line(
                    "request",
                    Some(relay.conn),
                    json!({"method": method, "path": path, "query": query, "query_repeated": repeated}),
                );
                if relay.env.scanning() {
                    // C1.3 decoder Query: the percent-decoded target, each decoded query key and value.
                    relay
                        .env
                        .decoded(Decoder::Query, seq, decode(raw_target).as_bytes());
                    for (k, v) in &query {
                        relay.env.decoded(Decoder::Query, seq, k.as_bytes());
                        relay
                            .env
                            .decoded(Decoder::Query, seq, v.as_str().unwrap_or("").as_bytes());
                    }
                }
                let command = method == "POST" && path == "/v1/commands";
                self.line = Some((seq, method, command));
            }
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut request = httparse::Request::new(&mut headers);
            let len = match request.parse(&self.head) {
                Ok(httparse::Status::Complete(len)) => len,
                Ok(httparse::Status::Partial) => return,
                Err(e) => {
                    let of = self.line.as_ref().map_or(relay.conn, |l| l.0);
                    relay.env.head(self.head_from, HeadEnd::Unparsed, &[]);
                    relay.env.line(
                        "invalid",
                        Some(of),
                        json!({"why": format!("request head: {e}")}),
                    );
                    self.invalid = true;
                    self.unparsed += self.head.len() as u64;
                    self.head.clear();
                    return;
                }
            };
            // C1.1: the head's X-HoH-Token values, collected as it is forwarded (any non-empty value).
            let tokens: Vec<&[u8]> = request
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("x-hoh-token"))
                .map(|h| h.value.trim_ascii())
                .filter(|v| !v.is_empty())
                .collect();
            relay
                .env
                .head(self.head_from, HeadEnd::Complete(len), &tokens);
            if relay.env.scanning() {
                // C1.3 decoder Header: the request's header values.
                let of = self.line.as_ref().map_or(relay.conn, |l| l.0);
                for h in request.headers.iter() {
                    relay.env.decoded(Decoder::Header, of, h.value);
                }
            }
            let length: usize = header(request.headers, "content-length")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let range = header(request.headers, "range").map(range);
            let Some((seq, method, command)) = self.line.take() else {
                // A head whose line has no CRLF cannot parse complete.
                self.invalid = true;
                self.unparsed += self.head.len() as u64;
                self.head.clear();
                return;
            };
            let (range, bad_range) = match range {
                Some(r) if r.is_array() => (r, false),
                Some(_) => (Value::Null, true),
                None => (Value::Null, false),
            };
            relay.env.line(
                "request_head",
                Some(seq),
                json!({"length": len + length, "range": range}),
            );
            if bad_range {
                relay.env.line(
                    "invalid",
                    Some(seq),
                    json!({"why": "a Range that is not bytes=first-last"}),
                );
            }
            let used = (len - before).min(input.len());
            input = &input[used..];
            self.head.clear();
            self.body_left = length;
            self.body.clear();
            self.body_of = command.then_some(seq);
            if command && length == 0 {
                self.command(relay);
            }
            pending.push_back(Exchange {
                request: seq,
                response: None,
                head_only: method == "HEAD",
            });
        }
    }

    /// The command body read to its end: its `command` line (kind and id as the request carried them), or `invalid`
    /// when it does not parse.
    fn command<E: Env>(&mut self, relay: &Relay<E>) {
        let Some(seq) = self.body_of.take() else {
            return;
        };
        let body: Value = serde_json::from_slice(&self.body).unwrap_or(Value::Null);
        if relay.env.scanning() {
            // C1.3 decoder Json: the command body's strings.
            for s in json_strings(&body) {
                relay.env.decoded(Decoder::Json, seq, s.as_bytes());
            }
        }
        match (
            body.get("kind").and_then(Value::as_str),
            body.get("command_id").and_then(Value::as_str),
        ) {
            (Some(name), Some(id)) if !name.is_empty() && !id.is_empty() => {
                relay.env.line(
                    "command",
                    Some(seq),
                    json!({"name": name, "command_id": id}),
                );
            }
            _ => {
                relay.env.line(
                    "invalid",
                    Some(seq),
                    json!({"why": "a command body without its kind and command_id"}),
                );
            }
        }
        self.body.clear();
    }

    /// The head cut by the connection's end (Amendment 3 C1.1): its place, and the values of its X-HoH-Token lines
    /// that ended (the cut line is masked in place by the header-line mask).
    fn cut<E: Env>(&self, relay: &Relay<E>) {
        if self.head.is_empty() || self.invalid {
            return;
        }
        let tokens: Vec<&[u8]> = proxy_env::header_spans(&self.head)
            .into_iter()
            .filter(|&(_, to)| to < self.head.len())
            .map(|(from, to)| self.head[from..to].trim_ascii())
            .filter(|v| !v.is_empty())
            .collect();
        relay.env.head(self.head_from, HeadEnd::Partial, &tokens);
    }

    /// Every accepted byte belongs to a complete request (no partial line or head, no body still due, nothing
    /// unparsed): else an upload not delivered (r3 E3, R-406).
    fn complete(&self) -> bool {
        self.head.is_empty() && self.line.is_none() && self.body_left == 0 && !self.invalid
    }

    /// B4 `unfinished_request`: the bytes of a request head not complete, and those of an unparsed head and after it.
    pub(crate) fn unfinished(&self) -> u64 {
        self.head.len() as u64 + self.unparsed
    }
}

impl Response {
    /// Host bytes forwarded to the client: (consumed, ended); bytes after the response's end are left for the next
    /// one (pipelining). An interim 1xx head (101 aside: an upgrade, unmetered) is skipped.
    fn feed<E: Env>(&mut self, ex: &mut Exchange, relay: &Relay<E>, input: &[u8]) -> (usize, bool) {
        let mut used = 0;
        loop {
            if self.broken {
                return (input.len(), false);
            }
            if let Some(resp) = ex.response {
                let (n, ended) = self.body(resp, relay, &input[used..]);
                return (used + n, ended);
            }
            let before = self.head.len();
            self.head.extend_from_slice(&input[used..]);
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut response = httparse::Response::new(&mut headers);
            let len = match response.parse(&self.head) {
                Ok(httparse::Status::Complete(len)) => len,
                Ok(httparse::Status::Partial) => return (input.len(), false),
                Err(e) => {
                    relay.env.line(
                        "invalid",
                        Some(ex.request),
                        json!({"why": format!("response head: {e}")}),
                    );
                    self.broken = true;
                    continue;
                }
            };
            used += len - before;
            if relay.env.scanning() {
                // C1.3 decoder Header: the response's header values.
                for h in response.headers.iter() {
                    relay.env.decoded(Decoder::Header, ex.request, h.value);
                }
            }
            let status = response.code.unwrap_or(0);
            if status == 101 {
                // Amendment 3 C3 (R-1207): a 101 switches the connection to another protocol: its head has framing
                // none, and the upgraded stream after it cannot be metered (`upgrade_unmetered`, the observation
                // INVALID; the TUI client never upgrades): every later byte is this open response's.
                let resp = relay.env.line(
                    "response",
                    Some(ex.request),
                    json!({"status": status, "media": "other", "framing": "none", "declared_len": null}),
                );
                ex.response = Some(resp);
                relay.env.line(
                    "invalid",
                    Some(resp),
                    json!({"why": "upgrade_unmetered: a 101 switches the connection to a protocol the proxy does not meter"}),
                );
                self.head.clear();
                self.broken = true;
                return (input.len(), false);
            }
            if (100..200).contains(&status) {
                // An interim response: the final head follows.
                self.head.clear();
                continue;
            }
            let content_type = header(response.headers, "content-type").unwrap_or("");
            let framing = if ex.head_only || status == 204 || status == 304 {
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
            let media = if content_type.starts_with("text/event-stream") {
                self.sse = Some(SseParser::default());
                "sse"
            } else if content_type.starts_with("application/json") {
                self.keep = true;
                "json"
            } else {
                "other"
            };
            let (named, declared) = match framing {
                Framing::Length(n) => ("length", Some(n)),
                Framing::Chunked => ("chunked", None),
                Framing::Close => ("close", None),
                Framing::Empty => ("none", None),
            };
            ex.response = Some(relay.env.line(
                "response",
                Some(ex.request),
                json!({"status": status, "media": media, "framing": named, "declared_len": declared}),
            ));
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

    /// Body bytes forwarded: (consumed, ended). The decoded bytes advance the `body` line's offset; each SSE event
    /// they complete is an `event` line after it.
    fn body<E: Env>(&mut self, resp: u64, relay: &Relay<E>, input: &[u8]) -> (usize, bool) {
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
                    relay.env.line(
                        "invalid",
                        Some(resp),
                        json!({"why": format!("chunk framing: {e}")}),
                    );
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
        if relay.env.scanning() && !decoded.is_empty() {
            // C1.3 decoder Body: the decoded (de-chunked) body, one stream per response.
            relay.env.decoded(Decoder::Body, resp, &decoded);
        }
        if !decoded.is_empty() {
            self.bytes += decoded.len();
            relay
                .env
                .line("body", Some(resp), json!({"offset": self.bytes}));
        }
        if self.keep && self.kept.len() < KEEP_BODY {
            let room = KEEP_BODY - self.kept.len();
            self.kept
                .extend_from_slice(&decoded[..decoded.len().min(room)]);
        }
        if let Some(sse) = self.sse.as_mut() {
            match sse.feed(&decoded) {
                Ok(frames) => {
                    for frame in frames {
                        let event = serde_json::from_str::<Value>(&frame.data);
                        if relay.env.scanning() {
                            // C1.3 decoders Sse (the id and data field values) and Json (the event's strings).
                            let id = frame.id.as_deref().unwrap_or("");
                            relay.env.decoded(Decoder::Sse, resp, id.as_bytes());
                            relay.env.decoded(Decoder::Sse, resp, frame.data.as_bytes());
                            for s in event.as_ref().map(json_strings).unwrap_or_default() {
                                relay.env.decoded(Decoder::Json, resp, s.as_bytes());
                            }
                        }
                        relay.env.line(
                            "event",
                            Some(resp),
                            // S3-A R1: with the event's own seq, whose it is and its load marker.
                            event_fields(&frame, event.as_ref().ok()),
                        );
                    }
                }
                Err(e) => {
                    relay.env.line(
                        "invalid",
                        Some(resp),
                        json!({"why": format!("event stream: {e}")}),
                    );
                    self.sse = None;
                }
            }
        }
        (used, ended)
    }

    /// The body's end: its `body_end` line, with a JSON page's top-level `items` count and `watermark` (getRun's).
    fn end<E: Env>(&self, resp: u64, relay: &Relay<E>) {
        let page = self
            .keep
            .then(|| serde_json::from_slice::<Value>(&self.kept).ok())
            .flatten();
        if relay.env.scanning() {
            // C1.3 decoder Json: the JSON page's strings.
            for s in page.as_ref().map(json_strings).unwrap_or_default() {
                relay.env.decoded(Decoder::Json, resp, s.as_bytes());
            }
        }
        let items = page
            .as_ref()
            .and_then(|v| v.get("items").and_then(Value::as_array).map(Vec::len));
        let watermark = page
            .as_ref()
            .and_then(|v| v.get("watermark").and_then(Value::as_i64))
            .filter(|w| *w >= 0);
        relay.env.line(
            "body_end",
            Some(resp),
            json!({"items": items, "watermark": watermark, "wire_bytes": self.wire,
                   "decoded_bytes": self.bytes}),
        );
    }
}

/// One direction's bytes read and not yet written.
#[derive(Debug, Default)]
struct Pipe {
    pending: Vec<u8>,
    /// End of file read from the source (its half close or full close).
    eof: bool,
    /// The destination's write side was shut after the source's end of file was passed on.
    shut: bool,
}

/// A non-blocking connect to the host's socket (r2 E2, R-307): a full listen queue (EAGAIN) is retried on a new socket
/// every tick until the stop; Err(why): `proxy_stop`, or the error.
fn connect<E: Env>(env: &E) -> Result<(), String> {
    loop {
        if env.stop() {
            return Err("proxy_stop".to_owned());
        }
        env.socket().map_err(|e| e.to_string())?;
        match env.connect() {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {
                env.sleep(u64::try_from(TICK.tv_nsec).unwrap_or(20_000_000));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

impl<E: Env> Relay<E> {
    pub(crate) fn new(conn: u64, env: E, counts: Arc<Counts>) -> Relay<E> {
        Relay {
            conn,
            env,
            counts,
            read: Cell::new(0),
            written: Cell::new(0),
        }
    }

    /// The `relay_end` line with B4's totals: the Env's sums and the bytes of the request and response not finished.
    fn end_line(&self, unfinished_response: u64, unfinished_request: u64) {
        let t = self.env.totals();
        self.env.line(
            "relay_end",
            Some(self.conn),
            json!({"client_read": t.client_read, "host_written": t.host_written, "host_read": t.host_read,
                   "client_written": t.client_written, "unfinished_response": unfinished_response,
                   "unfinished_request": unfinished_request}),
        );
    }

    pub(crate) fn run(self) {
        if let Err(why) = connect(&self.env) {
            self.counts.connect_failed.fetch_add(1, Ordering::SeqCst);
            self.env
                .line("connect_failed", Some(self.conn), json!({"why": why}));
            self.end_line(0, 0);
            return;
        }
        self.env.line("connect", Some(self.conn), json!({}));
        let mut requests = Requests::default();
        let mut pending: VecDeque<Exchange> = VecDeque::new();
        let mut response = Response::default();
        if let (Ok(()), Ok(())) = (
            self.env.set_nonblocking(Side::Client),
            self.env.set_nonblocking(Side::Host),
        ) {
            self.relay(&mut requests, &mut pending, &mut response);
        }
        requests.cut(&self);
        // Accepted bytes not all written to the host, or not all in complete requests (r3 E3, R-406): an upload not
        // delivered.
        if self.written.get() != self.read.get() || !requests.complete() {
            self.counts.uploads_truncated.fetch_add(1, Ordering::SeqCst);
        }
        self.end_line(response.wire, requests.unfinished());
    }

    /// The client's full close (r3 E3), logged once when the proxy sees it.
    fn closed(&self, closed: &mut bool) {
        if !*closed {
            *closed = true;
            self.env.line("client_close", Some(self.conn), json!({}));
        }
    }

    /// Relay until both sides ended, the client closed and its upload was written, the host failed, or the stop.
    fn relay(
        &self,
        requests: &mut Requests,
        pending: &mut VecDeque<Exchange>,
        response: &mut Response,
    ) {
        use rustix::event::PollFlags as P;
        let mut up = Pipe::default();
        let mut down = Pipe::default();
        let mut buf = vec![0u8; 1 << 16];
        // The client's full close (r2 E2): from then on the upload it handed over is drained to the host, the host's
        // bytes read and dropped; the relay ends once the upload is written (or at the stop). `closed`: the proxy saw
        // the close (its `client_close` line, r3 E3), also while the upload it handed over still waits in the socket.
        let mut client_gone = false;
        let mut closed = false;
        loop {
            if self.env.stop() || (up.shut && down.shut) {
                break;
            }
            if client_gone && up.pending.is_empty() {
                break;
            }
            let mut client_events = P::empty();
            let room = up.pending.len() < PENDING_MAX;
            if !client_gone && !up.eof && room {
                client_events |= P::IN;
            }
            if !client_gone && !down.pending.is_empty() {
                client_events |= P::OUT;
            }
            let mut host_events = P::empty();
            if !down.eof && down.pending.len() < PENDING_MAX {
                host_events |= P::IN;
            }
            if !up.pending.is_empty() {
                host_events |= P::OUT;
            }
            // A side is polled only for what the relay waits for: a hang-up is reported whatever the events, so a
            // side with nothing to wait for would wake the poll at once. The client's full close (a hang-up) is waited
            // for until it is seen or the proxy shut the client's write side, also while its bytes wait for room
            // (r3 E3: the close is stamped when the client stopped, not after the drain).
            let want_client = !client_events.is_empty() || (!closed && !down.shut);
            let want_host = !host_events.is_empty();
            let (client_rev, host_rev) = match self.env.poll(
                want_client.then_some(client_events),
                want_host.then_some(host_events),
            ) {
                Ok((0, _, _)) | Err(rustix::io::Errno::INTR) => continue,
                Ok((_, client_rev, host_rev)) => (client_rev, host_rev),
                Err(_) => break,
            };
            // The client: its bytes, its end of file.
            if !client_gone && !up.eof && room && client_rev.intersects(P::IN | P::HUP | P::ERR) {
                match self.env.read(Side::Client, &mut buf) {
                    Ok(Some(0)) => {
                        up.eof = true;
                        self.env.line("client_eof", Some(self.conn), json!({}));
                    }
                    Ok(Some(n)) => {
                        self.read.set(self.read.get() + n as u64);
                        self.env.line(
                            "client_read",
                            Some(self.conn),
                            json!({"offset": self.read.get()}),
                        );
                        requests.feed(self, &buf[..n], pending);
                        up.pending.extend_from_slice(&buf[..n]);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.closed(&mut closed);
                        client_gone = true;
                    }
                }
            }
            // HUP before the proxy shut the client's write side: the client closed both directions (a half close
            // alone is an end of file), logged when seen; once its accepted bytes are read the response in flight
            // is abandoned, the accepted upload still drained.
            if !closed && client_rev.intersects(P::HUP | P::ERR) && !down.shut {
                self.closed(&mut closed);
            }
            if closed && up.eof {
                client_gone = true;
            }
            if !client_gone && !down.pending.is_empty() && client_rev.contains(P::OUT) {
                match self.env.write(Side::Client, &down.pending) {
                    Ok(n) => {
                        let sent: Vec<u8> = down.pending.drain(..n).collect();
                        self.forwarded(pending, response, &sent);
                    }
                    Err(_) => {
                        self.closed(&mut closed);
                        client_gone = true;
                    }
                }
            }
            // The host: its bytes (dropped once the client is gone), its end of file.
            if !down.eof && host_rev.intersects(P::IN | P::HUP | P::ERR) {
                match self.env.read(Side::Host, &mut buf) {
                    Ok(Some(0)) => {
                        down.eof = true;
                        self.env.line("host_eof", Some(self.conn), json!({}));
                    }
                    Ok(Some(n)) if !client_gone => down.pending.extend_from_slice(&buf[..n]),
                    Ok(Some(_) | None) => {}
                    Err(_) => break,
                }
            }
            if client_gone {
                down.pending.clear();
            }
            if !up.pending.is_empty() && host_rev.contains(P::OUT) {
                match self.env.write(Side::Host, &up.pending) {
                    Ok(n) => {
                        up.pending.drain(..n);
                        if n > 0 {
                            self.written.set(self.written.get() + n as u64);
                            self.env.line(
                                "host_write",
                                Some(self.conn),
                                json!({"offset": self.written.get()}),
                            );
                        }
                    }
                    Err(_) => break,
                }
            }
            if !up.pending.is_empty() && host_rev.intersects(P::ERR) {
                break;
            }
            // An end of file is passed on once its direction's bytes are written.
            if up.eof && up.pending.is_empty() && !up.shut {
                let _ = self.env.shutdown(Side::Host);
                up.shut = true;
                self.env.line("host_shut", Some(self.conn), json!({}));
            }
            if !client_gone && down.eof && down.pending.is_empty() && !down.shut {
                // A response framed by the close ends here.
                if response.framing == Some(Framing::Close)
                    && let Some(ex) = pending.pop_front()
                    && let Some(resp) = ex.response
                {
                    response.end(resp, self);
                    *response = Response::default();
                }
                let _ = self.env.shutdown(Side::Client);
                down.shut = true;
                self.env.line("client_shut", Some(self.conn), json!({}));
            }
        }
    }

    /// Host bytes forwarded feed the responses of the pending requests in order: each consumes its framed bytes, the
    /// rest starts the next (R-110); bytes with no request waiting are stray.
    pub(crate) fn forwarded(
        &self,
        pending: &mut VecDeque<Exchange>,
        response: &mut Response,
        mut bytes: &[u8],
    ) {
        while !bytes.is_empty() {
            let Some(ex) = pending.front_mut() else {
                self.env.line(
                    "stray",
                    Some(self.conn),
                    json!({"side": "host", "bytes": bytes.len()}),
                );
                return;
            };
            let (used, ended) = response.feed(ex, self, bytes);
            response.wire += used as u64;
            bytes = &bytes[used..];
            if !ended {
                return;
            }
            if let Some(ex) = pending.pop_front()
                && let Some(resp) = ex.response
            {
                response.end(resp, self);
            }
            *response = Response::default();
        }
    }
}

/// R5. Hash the ordered public fields of each boundary where the proxy decodes the data.
/// The independent stream projects its own fields (tui_keys.project). No command text on this line.
fn boundary(event: &Value) -> Option<String> {
    let p = &event["payload"];
    let fields: &[&str] = match event["kind"].as_str()? {
        "public.tool_started" | "public.tool_completed" => &[
            "task_id",
            "role_epoch",
            "spec_id",
            "native_stream",
            "block_id",
            "stream",
            "complete",
        ],
        "decision.applied" => &["decision_id", "causation_id", "kind"],
        "candidate.accepted" => &["candidate_id", "join_id"],
        "task.accepted" => &["candidate_id", "join_id", "task_id", "by"],
        _ => return None,
    };
    let mut key = vec![event["project_id"].clone(), event["event_id"].clone()];
    key.extend(fields.iter().map(|&k| p[k].clone()));
    if event["kind"] == "decision.applied" {
        let tasks = p["payload"]["plan"]["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                json!([
                    t["task_id"],
                    t["role"],
                    t["writer"],
                    t["depends_on"],
                    t["requirement_ids"]
                ])
            });
        key.push(Value::Array(tasks.collect()));
    }
    Some(digest(Value::Array(key).to_string().as_bytes()))
}

/// An `event` line's fields: the frame's id and sizes, the sha256 of its data line (T10S3P1-R-103), and what its JSON says
/// of itself (S3-A R1): its seq, its Run and Attempt, its kind, its item's native id, and the load marker `[k, emit]` a public
/// event's text starts with; each null where there is none.
fn event_fields(frame: &parts::Frame, event: Option<&Value>) -> Value {
    let json = event.is_some();
    let event = event.unwrap_or(&Value::Null);
    let payload = &event["payload"];
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let marker = event["kind"]
        .as_str()
        .filter(|kind| kind.starts_with("public."))
        .and_then(|_| parts::parse_marker(payload["text"].as_str()?))
        .filter(|(k, emit)| *k > 0 && *emit > 0);
    json!({"id": frame.id, "data_bytes": frame.data.len(), "data_sha256": digest(frame.data.as_bytes()), "json": json,
           "text_bytes": text_bytes(event),
           "event_seq": event["seq"].as_u64(), "run": text(&event["run_id"]), "attempt": text(&event["attempt_id"]),
           "event": text(&event["kind"]), "native": text(&payload["native_item_id"]), "marker": marker.map(|(k, emit)| json!([k, emit])),
           "boundary": boundary(event)})
}

/// The process that connected, as the kernel took it at the connect (SO_PEERCRED): a proxy more than one client uses says of
/// each connection whose it is.
fn peer(client: &UnixStream) -> Option<i32> {
    let who = rustix::net::sockopt::socket_peercred(client).ok()?;
    Some(who.pid.as_raw_nonzero().get())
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

    /// S3-A R1: an `event` line says of its event what the event says of itself: its seq, whose it is, its item and its load
    /// marker; null what it has not. A marker is a public event's own text's, never another string's.
    #[test]
    fn t10s3a_an_event_line_has_its_seq_identity_and_marker() {
        let said = |data: &str| {
            let frame = parts::Frame {
                id: Some("9".to_owned()),
                data: data.to_owned(),
            };
            let event = serde_json::from_str::<Value>(data).ok();
            let mut fields = event_fields(&frame, event.as_ref());
            let line = fields.as_object_mut().unwrap();
            assert_eq!(line.remove("id"), Some(json!("9")));
            assert_eq!(line.remove("data_bytes"), Some(json!(data.len())));
            // R-103: of the data line's own bytes, whatever they name.
            assert_eq!(
                line.remove("data_sha256"),
                Some(json!(digest(data.as_bytes())))
            );
            fields
        };
        let event = |kind: &str, text: &str| {
            json!({"seq": 9, "kind": kind, "run_id": "r1", "attempt_id": "a1", "event_id": "m4s:4:5 ",
                   "payload": {"native_item_id": "00000000-0002-4000-8000-000000000007", "text": text}})
            .to_string()
        };
        let want = |kind: &str, bytes: usize, marker: Value| {
            let key = (kind == "public.tool_started")
                .then(|| digest(br#"[null,"m4s:4:5 ",null,null,null,null,null,null,null]"#));
            json!({"json": true, "text_bytes": bytes, "event_seq": 9, "run": "r1", "attempt": "a1", "event": kind,
                   "native": "00000000-0002-4000-8000-000000000007", "marker": marker, "boundary": key})
        };
        let line = "command: m4s:7:123456789 m4 load";
        assert_eq!(
            said(&event("public.tool_started", line)),
            want("public.tool_started", line.len(), json!([7, 123_456_789]))
        );
        for (kind, text) in [
            ("public.message", "no marker"),
            ("public.message", "m4s:0:5 x"),
            ("public.message", "m4s:7:-5 x"),
            ("attempt.moved", "m4s:7:5 x"),
        ] {
            assert_eq!(
                said(&event(kind, text)),
                want(kind, text.len(), Value::Null)
            );
        }
        // T10S3P1-R-110: the frame's id is 9 here too; the seq is the data's own word, or none.
        for (seq, said_seq) in [(json!(8), json!(8)), (Value::Null, Value::Null)] {
            let mut data: Value = serde_json::from_str(&event("attempt.moved", "")).unwrap();
            data["seq"] = seq;
            assert_eq!(said(&data.to_string())["event_seq"], said_seq);
            data.as_object_mut().unwrap().remove("seq");
            assert_eq!(said(&data.to_string())["event_seq"], Value::Null);
        }
        let none = json!({"json": false, "text_bytes": 0, "event_seq": null, "run": null, "attempt": null, "event": null,
                          "native": null, "marker": null, "boundary": null});
        assert_eq!(said("not json"), none);
    }

    #[test]
    fn t10s3a_boundary_is_from_the_client_event() {
        let frame = parts::Frame {
            id: Some("9".into()),
            data: String::new(),
        };
        let row = json!({"project_id":"p","event_id":"e","kind":"public.tool_started",
            "payload":{"task_id":"t","role_epoch":1,"spec_id":"s","native_stream":"claude",
                       "block_id":"b","stream":"input","complete":false,"text":"not a key"}});
        assert_eq!(
            event_fields(&frame, Some(&row))["boundary"],
            digest(br#"["p","e","t",1,"s","claude","b","input",false]"#)
        );
    }
}
