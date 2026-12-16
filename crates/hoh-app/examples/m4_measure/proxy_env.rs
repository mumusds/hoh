//! The proxy relay's Env (DC-T10S2B-OBS r6 Amendment 1 A1.1, A1.4; Amendment 2 B2, B3, B5, B9): every
//! nondeterministic input or effect of the replayed section (`Relay::run` from the connect to `relay_end`, with
//! `relay`, `forwarded` and the parsers they call) is one call of [`Env`]. Three implementations, each in this file:
//!
//! - [`Live`] makes the call and records it in the [`Store`]: its kind, arguments, result or errno and its own
//!   (`g`, `ns`) from the one locked global stamp (so the relay threads and the main thread share one total order);
//!   a read's bytes go to the connection's capture stream. Nothing is written to disk on the timed path: the store is
//!   an append-only in-memory buffer with a hard cap ([`CAP`]); reaching it records the overflow (the observation is
//!   INVALID) and relaying continues. The journal (`Log::line` of earlier rounds) is an Env call too: its line goes to
//!   the in-memory journal, its (seq, mono_ns) is the call's result.
//! - [`Replay`] returns the recorded results after matching each call's kind and arguments (the requested events and
//!   read length; a write's side, offered stream offset and offered length, B2: no write content is compared); a
//!   mismatch, a missing record or an unconsumed one is a DIVERGENCE naming the record.
//! - [`Facts`] journals only (the metamorphic check feeds the parsers through it; it makes no syscall).
//!
//! The write-out (Amendment 3 C1, B8) runs after the relays ended and the names were exchanged back, and proves the
//! exact output before it writes a byte. The known set K is the measured host's token (read at start) and every
//! non-empty X-HoH-Token value the relays forwarded in a parsed request head (collected by the relay through
//! [`Env::head`], whatever the capture's cap; at most [`KNOWN_MAX`] values of at most [`KNOWN_LEN_MAX`] bytes). The
//! streams are joined into the files' layout first; then in every final buffer (the two capture files, the journal,
//! the call records) the union of all occurrence ranges of all values of K is masked with `*` of the same length, and
//! within each request head (and only there) each `x-hoh-token:` line from after its colon to its line end (B3's
//! header-line mask). An occurrence outside those header values is a hit (`token_elsewhere`). The proxy then runs
//! `m4_measure replay`'s own code over the masked buffers in memory (the dry replay) with a [`Scan`] of every value
//! the producer's decoders yield (C1.3, the decoder table: [`Decoder`]) and scans the journal and replay.json it would
//! publish. Any hit, an extra header value that is no usable token (`token_invalid`), K over its bound
//! (`token_set_overflow`), a capture overflow (`capture_overflow`: the dry replay cannot cover bytes not captured) or
//! an unparsed head holding the header name (`token_in_unparsed_head`) makes the observation INVALID: only
//! `token-verdict.json` is written (counts, reasons, connection ids, offsets, lengths; never bytes). Otherwise the
//! masked capture files, the dry replay's journal and replay.json, then the call records are written. K is held in
//! memory only. The exit line (Amendment 4 C5.2) is an output buffer too: its text for either status (one stamp) and
//! the end record holding it are scanned with the rest before the first byte; the status is computed once, after the
//! files before the call records were written, and the call records' end record holds the exit line of that status;
//! [`append_line`] then appends that same line to the journal. When the call records or that line cannot be written the
//! process still exits non-zero, with the failure in `<producer>-invalid.json` ([`unsealed`], Amendment 5 C7.5).
//!
//! The files a producer writes before its write-out (the driver's ready.json, tui.json, hold-*.json and plan file, the
//! proxy's ready file; Amendment 5 C7.4) each go through [`Store::write_proved`]: built in memory, their bytes and
//! decoded strings proved against the host token first. A hit writes no such file and ends in token-verdict.json only
//! (`token_in_protocol_file`).
//!
//! Record lines (`proxy-calls.jsonl`, one JSON object per call; `c` the connection, absent on the main thread):
//! `line` (jk: the journal kind, j: its seq; t: a main-thread line's exact bytes, Amendment 4 C5.1), `stop` (pre:
//! the clock before the load, r: its result; `ns` is read after it), `stop_store` (main; pre: the clock before the
//! store), `socket`, `connect`, `sleep` (req), `nonblock` (s), `poll` (ec, eh: the events asked of the client and
//! host, null when not polled; r: the count or e: errno; rc, rh: revents), `read` (s, len; r: n|eof|again|intr|err,
//! n and off: the connection stream's offset, or e), `write` (s, off: the offered range's offset in its stream, len;
//! r: n|again|intr|err, n or e), `shutdown` (s).
//! The last line is `end` (the write-out: per connection its streams' place in the capture files, the files' lengths
//! and sha256, the cap, the overflow, the token counts, the write-out's duration; exit: the exit line's exact bytes,
//! Amendment 4 C5.2).

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rustix::event::PollFlags;

use crate::parts;
use crate::proxy_replay::{Replayed, Source};
use crate::schema::{self, Diag, Key, Reason, io_word};

/// The proxy's capture cap (A1.4): calls, captured bytes and journal together.
pub const CAP: usize = 1 << 30;
/// The relay's poll tick (the live poll's timeout).
pub const TICK: rustix::time::Timespec = rustix::time::Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
/// The shortest token the producer measures with (B3).
pub const TOKEN_MIN: usize = 16;
/// K's bound (Amendment 3 C1.1): at most this many distinct values, each of at most [`KNOWN_LEN_MAX`] bytes.
pub const KNOWN_MAX: usize = 64;
pub const KNOWN_LEN_MAX: usize = 8 * 1024;
/// The file an INVALID token verdict writes instead of any content (C1.4).
pub const TOKEN_VERDICT: &str = "token-verdict.json";
pub const REPLAY: &str = "replay.json";
/// The proxy's live journal where the driver has it (`--log`), and the replay's default.
pub const JOURNAL: &str = "proxy.jsonl";
pub const CALLS: &str = "proxy-calls.jsonl";
pub const C2H: &str = "proxy-c2h.bin";
pub const H2C: &str = "proxy-h2c.bin";
/// What [`unsealed`] writes for each producer (Amendment 5 C7.5); the replay refuses a directory that holds one.
pub const PROXY_INVALID: &str = "proxy-invalid.json";
pub const DRIVER_INVALID: &str = "driver-invalid.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Client,
    Host,
}

impl Side {
    pub fn tag(self) -> &'static str {
        match self {
            Side::Client => "c",
            Side::Host => "h",
        }
    }
}

/// A connection's sums of the Env's accepted results (B4: `relay_end`'s totals, never parser counts).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub client_read: u64,
    pub host_written: u64,
    pub host_read: u64,
    pub client_written: u64,
}

/// Where a request head the relay forwarded ends (Amendment 3 C1.1): its CRLFCRLF (the head's length from its request
/// line), cut by the connection's end, or not parseable (the rest of the client's stream).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadEnd {
    Complete(usize),
    Partial,
    Unparsed,
}

/// The producer's decoders (Amendment 3 C1.3 (ii)), a closed list: the dry replay scans every value one yields for
/// every value of K. Each call site carries a `C1.3 decoder` comment; the table in docs/m4-fixture-verification.md
/// names the same lines.
/// - `Query`: the percent-decoded request target and its decoded query keys and values (proxy.rs:711,
///   `Requests::feed`; `decode` proxy.rs:571, `target` proxy.rs:647).
/// - `Json`: the JSON strings the parsers read (`json_strings` proxy.rs:625): a command body (proxy.rs:815,
///   `Requests::command`), an SSE event's data (proxy.rs:1026, `Response::body`), a JSON page (proxy.rs:1062,
///   `Response::end`).
/// - `Body`: a response's decoded (de-chunked) body bytes, one stream per response (proxy.rs:1006, `Response::body`;
///   `Dechunk::feed` proxy.rs:476).
/// - `Sse`: an SSE event's id and data field values (proxy.rs:1026, `Response::body`; parts.rs:222 `SseParser::feed`).
/// - `Header`: the request's and the response's header values (proxy.rs:756, `Requests::feed`; proxy.rs:901,
///   `Response::feed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoder {
    Query,
    Json,
    Body,
    Sse,
    Header,
}

impl Decoder {
    pub fn tag(self) -> &'static str {
        match self {
            Decoder::Query => "query",
            Decoder::Json => "json",
            Decoder::Body => "body",
            Decoder::Sse => "sse",
            Decoder::Header => "header",
        }
    }
}

/// Every nondeterministic input or effect of the replayed section.
pub trait Env {
    /// One journal line of `kind` (its own `fields`) that belongs to line `of`: its seq (the stamp is the call's).
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64;
    /// The stop flag's load.
    fn stop(&self) -> bool;
    /// A new non-blocking socket for the host (`socket_with`).
    fn socket(&self) -> rustix::io::Result<()>;
    /// Its connect to the host's socket.
    fn connect(&self) -> rustix::io::Result<()>;
    /// The connect retries' sleep.
    fn sleep(&self, ns: u64);
    fn set_nonblocking(&self, side: Side) -> std::io::Result<()>;
    /// One poll round (TICK): the events asked of each side (None: that side not polled); (count, client revents,
    /// host revents).
    fn poll(
        &self,
        client: Option<PollFlags>,
        host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)>;
    /// A read of at most `buf.len()` bytes: Some(n) (0: end of file), None (would block or interrupted), or the error.
    fn read(&self, side: Side, buf: &mut [u8]) -> std::io::Result<Option<usize>>;
    /// A write of `bytes`: the accepted count (0: would block or interrupted), or the error.
    fn write(&self, side: Side, bytes: &[u8]) -> std::io::Result<usize>;
    /// The write side's shutdown.
    fn shutdown(&self, side: Side) -> std::io::Result<()>;
    /// The sums of the accepted results so far (bookkeeping of the calls above, not a call).
    fn totals(&self) -> Totals;
    /// A request head the relay forwards (Amendment 3 C1.1; bookkeeping, not a call): it starts at offset `from` of
    /// the connection's client stream and ends at `end`; `tokens`: its non-empty X-HoH-Token values (K's members).
    fn head(&self, from: u64, end: HeadEnd, tokens: &[&[u8]]);
    /// Whether the decoders' values are scanned (the dry replay, C1.3): the parsers yield them only then.
    fn scanning(&self) -> bool;
    /// A value decoder `decoder` yielded for journal line `of` (C1.3 (ii)).
    fn decoded(&self, decoder: Decoder, of: u64, value: &[u8]);
}

/// An Env borrowed: the replay keeps its Env to read what the run consumed.
impl<T: Env + ?Sized> Env for &T {
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        (**self).line(kind, of, fields)
    }
    fn stop(&self) -> bool {
        (**self).stop()
    }
    fn socket(&self) -> rustix::io::Result<()> {
        (**self).socket()
    }
    fn connect(&self) -> rustix::io::Result<()> {
        (**self).connect()
    }
    fn sleep(&self, ns: u64) {
        (**self).sleep(ns);
    }
    fn set_nonblocking(&self, side: Side) -> std::io::Result<()> {
        (**self).set_nonblocking(side)
    }
    fn poll(
        &self,
        client: Option<PollFlags>,
        host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)> {
        (**self).poll(client, host)
    }
    fn read(&self, side: Side, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        (**self).read(side, buf)
    }
    fn write(&self, side: Side, bytes: &[u8]) -> std::io::Result<usize> {
        (**self).write(side, bytes)
    }
    fn shutdown(&self, side: Side) -> std::io::Result<()> {
        (**self).shutdown(side)
    }
    fn totals(&self) -> Totals {
        (**self).totals()
    }
    fn head(&self, from: u64, end: HeadEnd, tokens: &[&[u8]]) {
        (**self).head(from, end, tokens);
    }
    fn scanning(&self) -> bool {
        (**self).scanning()
    }
    fn decoded(&self, decoder: Decoder, of: u64, value: &[u8]) {
        (**self).decoded(decoder, of, value);
    }
}

/// A journal line's base keys: the store's own (its seq, its stamp, the line's kind, the earlier line it names).
pub const BASE: [&str; 4] = ["seq", "mono_ns", "kind", "of"];

/// A journal line as live and replay both write it: seq, mono_ns, kind, of, the kind's fields (one JSON object). A base
/// key is never a field's (Amendment 5 C7.2): the fields of each kind are the code's closed list, without one
/// (schema.rs `LINES`; tests/m4measure_driver.rs and m4measure_sealed.rs compare it with real journals), and an object
/// that held one could not change the line's own.
pub fn journal_line(seq: u64, mono_ns: i64, kind: &str, of: Option<u64>, fields: Value) -> String {
    let mut line = match fields {
        Value::Object(fields) => fields,
        _ => serde_json::Map::new(),
    };
    line.retain(|name, _| !BASE.contains(&name.as_str()));
    line.insert("seq".into(), json!(seq));
    line.insert("mono_ns".into(), json!(mono_ns));
    line.insert("kind".into(), json!(kind));
    if let Some(of) = of {
        line.insert("of".into(), json!(of));
    }
    Value::Object(line).to_string()
}

fn io_result_tag(e: &std::io::Error) -> String {
    format!(",\"r\":\"err\",\"e\":{}", e.raw_os_error().unwrap_or(-1))
}

fn errno_tag(r: &rustix::io::Result<()>) -> String {
    match r {
        Ok(()) => ",\"r\":\"ok\"".to_owned(),
        Err(e) => format!(",\"r\":\"err\",\"e\":{}", e.raw_os_error()),
    }
}

fn unit_tag(r: &std::io::Result<()>) -> String {
    match r {
        Ok(()) => ",\"r\":\"ok\"".to_owned(),
        Err(e) => io_result_tag(e),
    }
}

fn flags(f: Option<PollFlags>) -> String {
    f.map_or_else(|| "null".to_owned(), |f| f.bits().to_string())
}

// ---- the store ----------------------------------------------------------------------------------------------------

/// The `begin` line's `capture` and each ready file's: the measured arm, and the perturbation arm (B7), which no consumer
/// takes as an observation.
pub const ARMS: [&str; 2] = ["on", "off"];

/// The in-memory capture (A1.4): call records, the journal and each connection's two read streams (client to host,
/// host to client), under one lock that also stamps (g: every call, j: every journal line; ns: CLOCK_MONOTONIC read
/// under the lock).
#[derive(Debug)]
pub struct Store {
    inner: Mutex<Inner>,
    /// B7: false in the perturbation arm (`--no-capture`): the calls are made and none is recorded; the journal alone is
    /// kept.
    capture: bool,
}

#[derive(Debug, Default)]
struct Inner {
    g: u64,
    j: u64,
    calls: Vec<u8>,
    journal: Vec<u8>,
    streams: BTreeMap<u64, [Vec<u8>; 2]>,
    used: usize,
    cap: usize,
    cap_option: bool,
    overflow: Option<u64>,
    /// The write-out took the buffers: a later call (a relay that did not end) is counted, not kept.
    closed: bool,
    late: u64,
    /// K's forwarded values (C1.1), distinct, each with the connection that first sent it; beyond the bound: the
    /// set's overflow. Kept whatever the capture's cap (R-1203).
    known: Vec<(u64, Vec<u8>)>,
    known_overflow: bool,
    /// Each connection's request heads: (offset in its client stream, end).
    heads: BTreeMap<u64, Vec<(u64, HeadEnd)>>,
    /// The host token the files before the write-out are proved against (C7.4), and the hits they had.
    token: Vec<u8>,
    protocol: Vec<Diag>,
}

impl Inner {
    /// Append `rec` (and `bytes` to the stream) within the cap; else the overflow (kept at its first g).
    fn keep(
        &mut self,
        g: u64,
        rec: &str,
        journal: Option<&str>,
        bytes: Option<(u64, usize, &[u8])>,
    ) {
        if self.closed {
            self.late += 1;
            return;
        }
        if self.overflow.is_some() {
            return;
        }
        let need = rec.len() + journal.map_or(0, |j| j.len() + 1) + bytes.map_or(0, |b| b.2.len());
        if self.used + need > self.cap {
            self.overflow = Some(g);
            return;
        }
        self.used += need;
        self.calls.extend_from_slice(rec.as_bytes());
        if let Some(j) = journal {
            self.journal.extend_from_slice(j.as_bytes());
            self.journal.push(b'\n');
        }
        if let Some((conn, dir, b)) = bytes {
            self.streams.entry(conn).or_default()[dir].extend_from_slice(b);
        }
    }
}

fn rec_line(g: u64, conn: Option<u64>, ns: i64, kind: &str, body: &str) -> String {
    let c = conn.map_or_else(String::new, |c| format!("\"c\":{c},"));
    format!("{{\"g\":{g},{c}\"ns\":{ns},\"k\":\"{kind}\"{body}}}\n")
}

impl Store {
    /// `token`: the host token [`Store::write_proved`] proves each file against.
    pub fn new(cap: usize, cap_option: bool, token: &[u8]) -> Store {
        Store {
            inner: Mutex::new(Inner {
                cap,
                cap_option,
                token: token.to_vec(),
                ..Inner::default()
            }),
            capture: true,
        }
    }

    /// The store of the perturbation arm (B7) when `off`: no call and no byte is recorded.
    pub fn without_capture(mut self, off: bool) -> Store {
        self.capture = !off;
        self
    }

    /// The arm, as every output names it ([`ARMS`]).
    pub fn arm(&self) -> &'static str {
        ARMS[usize::from(!self.capture)]
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// One call record of thread `conn` (None: the main thread) with its kind's fields `body` (`,"name":value...`):
    /// its stamp (g, ns).
    pub fn record(&self, conn: Option<u64>, kind: &str, body: &str) -> (u64, i64) {
        if !self.capture {
            return (0, parts::mono_ns());
        }
        let mut inner = self.lock();
        let g = inner.g;
        inner.g += 1;
        let ns = parts::mono_ns();
        let rec = rec_line(g, conn, ns, kind, body);
        inner.keep(g, &rec, None, None);
        (g, ns)
    }

    /// A read record whose bytes go to the connection's stream `dir` (0: client to host, 1: host to client), `off`
    /// the stream's length before them.
    pub fn record_read(&self, conn: u64, dir: usize, body: &str, bytes: &[u8]) {
        if !self.capture {
            return;
        }
        let mut inner = self.lock();
        let g = inner.g;
        inner.g += 1;
        let ns = parts::mono_ns();
        let off = inner.streams.get(&conn).map_or(0, |s| s[dir].len());
        let body = if bytes.is_empty() {
            body.to_owned()
        } else {
            format!("{body},\"n\":{},\"off\":{off}", bytes.len())
        };
        let rec = rec_line(g, Some(conn), ns, "read", &body);
        inner.keep(g, &rec, None, Some((conn, dir, bytes)));
    }

    /// One journal line: its (seq, mono_ns), stamped under the lock with its `line` record. A main-thread line's record
    /// carries the line's exact bytes (`t`, without its `\n`; Amendment 4 C5.1): the replay publishes a lifecycle line
    /// only when it equals them.
    pub fn line(
        &self,
        conn: Option<u64>,
        kind: &str,
        of: Option<u64>,
        fields: Value,
    ) -> (u64, i64) {
        let mut inner = self.lock();
        let (g, j) = (inner.g, inner.j);
        inner.g += 1;
        inner.j += 1;
        let ns = parts::mono_ns();
        let text = journal_line(j, ns, kind, of, fields);
        if !self.capture {
            inner.keep(g, "", Some(&text), None);
            return (j, ns);
        }
        let sealed = if conn.is_none() {
            format!(",\"t\":{}", Value::String(text.clone()))
        } else {
            String::new()
        };
        let rec = rec_line(
            g,
            conn,
            ns,
            "line",
            &format!(",\"jk\":\"{kind}\",\"j\":{j}{sealed}"),
        );
        inner.keep(g, &rec, Some(&text), None);
        (j, ns)
    }

    /// The seq of the next journal line (B9: the driver's recorded starting state).
    pub fn next_line(&self) -> u64 {
        self.lock().j
    }

    /// The journal so far (the driver's unit tests read it before a write-out).
    #[cfg(test)]
    pub fn journal(&self) -> Vec<u8> {
        self.lock().journal.clone()
    }

    /// A request head a relay forwarded (C1.1): its place and its X-HoH-Token values, added to K.
    pub fn head(&self, conn: u64, from: u64, end: HeadEnd, tokens: &[&[u8]]) {
        let mut inner = self.lock();
        if inner.closed {
            inner.late += 1;
            return;
        }
        inner.heads.entry(conn).or_default().push((from, end));
        for value in tokens {
            if value.is_empty() || inner.known.iter().any(|(_, k)| k.as_slice() == *value) {
                continue;
            }
            if inner.known.len() >= KNOWN_MAX || value.len() > KNOWN_LEN_MAX {
                inner.known_overflow = true;
                continue;
            }
            inner.known.push((conn, value.to_vec()));
        }
    }

    /// A hit outside the capture's buffers (C7.4): `file` would hold the host token (at `offset` of its bytes, when one
    /// place holds it). No value is kept.
    pub fn protocol_hit(&self, reason: Reason, file: &str, offset: Option<usize>) {
        let mut inner = self.lock();
        let hit = Diag::new(reason)
            .word(Key::In, file)
            .index(Key::Length, inner.token.len());
        inner.protocol.push(match offset {
            Some(at) => hit.index(Key::Offset, at),
            None => hit,
        });
    }

    /// A JSON file a producer writes before its write-out (C7.4): its exact `bytes`, built in memory, are proved first
    /// ([`json_hit`]). A hit is kept for the verdict and nothing is written; the error names the file only. The file is
    /// whole at its name or not there (a sibling, then a rename).
    pub fn write_proved(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        let file = file_name(path);
        let (closed, token) = {
            let inner = self.lock();
            (inner.closed, inner.token.clone())
        };
        if closed {
            return Err(format!("{file}: written after the write-out"));
        }
        if let Some(at) = json_hit(bytes, &token) {
            self.protocol_hit(Reason::TokenInProtocolFile, &file, Some(at));
            return Err(format!(
                "token_in_protocol_file: {file} would hold the host's token"
            ));
        }
        let sibling = path.with_extension("tmp");
        std::fs::write(&sibling, bytes)
            .and_then(|()| std::fs::rename(&sibling, path))
            .map_err(|e| format!("{file}: {}", e.kind()))
    }

    /// The proxy's refusal of a file before its write-out (C9.5, R-1605), taken over by the driver once the proxy ended:
    /// the hits of `verdict` (the proxy's token verdict, empty without one) that are such a file's, read back key by key
    /// ([`Verdict::parsed`]). The run is INVALID as a whole: this producer's write-out then writes its verdict only, the
    /// proxy's kept in it.
    pub fn adopt_refusal(&self, verdict: &[u8]) {
        let hits = Verdict::parsed(verdict).map_or_else(Vec::new, |v| v.hits);
        let files = hits
            .into_iter()
            .filter(|h| PROTOCOL_REASONS.contains(&h.reason()));
        self.lock().protocol.extend(files);
    }

    /// The producer ends before its write-out: token-verdict.json for the hits kept so far (none: no file).
    pub fn refuse(&self, dir: &Path, producer: Option<&str>) -> Result<(), String> {
        let inner = self.lock();
        if inner.protocol.is_empty() {
            return Ok(());
        }
        let masked = Masked {
            known: 1,
            protocol: inner.protocol.len() as u64,
            ..Masked::default()
        };
        let reasons = protocol_reasons(&inner.protocol);
        let capture = (&*inner, self.capture);
        write_verdict(dir, producer, &reasons, &masked, capture, &inner.protocol)
            .map_err(|e| e.to_string())
    }

    /// The main thread's stop store (B5b): the clock before it, the store, its record.
    pub fn stop_store(&self, stop: &AtomicBool) {
        let pre = parts::mono_ns();
        stop.store(true, Ordering::SeqCst);
        self.record(None, "stop_store", &format!(",\"pre\":{pre}"));
    }
}

// ---- the live Env -------------------------------------------------------------------------------------------------

/// One connection's live Env: the client's socket, the host's once connected.
#[derive(Debug)]
pub struct Live {
    conn: u64,
    store: Arc<Store>,
    stop: Arc<AtomicBool>,
    client: UnixStream,
    upstream: PathBuf,
    socket: RefCell<Option<rustix::fd::OwnedFd>>,
    host: RefCell<Option<UnixStream>>,
    totals: Cell<Totals>,
}

impl Live {
    pub fn new(
        conn: u64,
        store: Arc<Store>,
        stop: Arc<AtomicBool>,
        client: UnixStream,
        upstream: PathBuf,
    ) -> Live {
        Live {
            conn,
            store,
            stop,
            client,
            upstream,
            socket: RefCell::new(None),
            host: RefCell::new(None),
            totals: Cell::new(Totals::default()),
        }
    }

    fn rec(&self, kind: &str, body: &str) {
        self.store.record(Some(self.conn), kind, body);
    }

    /// The side's stream (the host's only once connected).
    fn with<T>(
        &self,
        side: Side,
        f: impl FnOnce(&UnixStream) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        match side {
            Side::Client => f(&self.client),
            Side::Host => match self.host.borrow().as_ref() {
                Some(host) => f(host),
                None => Err(std::io::Error::from(std::io::ErrorKind::NotConnected)),
            },
        }
    }
}

impl Env for Live {
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        self.store.line(Some(self.conn), kind, of, fields).0
    }

    fn stop(&self) -> bool {
        let pre = parts::mono_ns();
        let stop = self.stop.load(Ordering::SeqCst);
        self.rec("stop", &format!(",\"pre\":{pre},\"r\":{stop}"));
        stop
    }

    fn socket(&self) -> rustix::io::Result<()> {
        use rustix::net::{AddressFamily, SocketFlags, SocketType};
        let made = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        );
        let r = made.map(|fd| {
            *self.socket.borrow_mut() = Some(fd);
        });
        self.rec("socket", &errno_tag(&r));
        r
    }

    fn connect(&self) -> rustix::io::Result<()> {
        let r = (|| {
            let addr = rustix::net::SocketAddrUnix::new(&self.upstream)?;
            let socket = self.socket.borrow_mut().take();
            let Some(fd) = socket else {
                return Err(rustix::io::Errno::BADF);
            };
            rustix::net::connect(&fd, &addr)?;
            *self.host.borrow_mut() = Some(UnixStream::from(fd));
            Ok(())
        })();
        self.rec("connect", &errno_tag(&r));
        r
    }

    fn sleep(&self, ns: u64) {
        std::thread::sleep(Duration::from_nanos(ns));
        self.rec("sleep", &format!(",\"req\":{ns}"));
    }

    fn set_nonblocking(&self, side: Side) -> std::io::Result<()> {
        let r = self.with(side, |s| s.set_nonblocking(true));
        self.rec(
            "nonblock",
            &format!(",\"s\":\"{}\"{}", side.tag(), unit_tag(&r)),
        );
        r
    }

    fn poll(
        &self,
        client: Option<PollFlags>,
        host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)> {
        let guard = self.host.borrow();
        let mut fds = Vec::with_capacity(2);
        if let Some(events) = client {
            fds.push(rustix::event::PollFd::new(&self.client, events));
        }
        if let (Some(events), Some(h)) = (host, guard.as_ref()) {
            fds.push(rustix::event::PollFd::new(h, events));
        }
        let r = rustix::event::poll(&mut fds, Some(&TICK));
        let mut revents = fds.iter().map(rustix::event::PollFd::revents);
        let rc = if client.is_some() {
            revents.next().unwrap_or(PollFlags::empty())
        } else {
            PollFlags::empty()
        };
        let rh = revents.next().unwrap_or(PollFlags::empty());
        let result = match &r {
            Ok(n) => format!(",\"r\":{n}"),
            Err(e) => format!(",\"e\":{}", e.raw_os_error()),
        };
        self.rec(
            "poll",
            &format!(
                ",\"ec\":{},\"eh\":{}{result},\"rc\":{},\"rh\":{}",
                flags(client),
                flags(host),
                rc.bits(),
                rh.bits()
            ),
        );
        r.map(|n| (n, rc, rh))
    }

    fn read(&self, side: Side, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let r = self.with(side, |mut s| s.read(buf));
        let head = format!(",\"s\":\"{}\",\"len\":{}", side.tag(), buf.len());
        let dir = usize::from(side == Side::Host);
        match r {
            Ok(0) => {
                self.store
                    .record_read(self.conn, dir, &format!("{head},\"r\":\"eof\""), &[]);
                Ok(Some(0))
            }
            Ok(n) => {
                let mut t = self.totals.get();
                match side {
                    Side::Client => t.client_read += n as u64,
                    Side::Host => t.host_read += n as u64,
                }
                self.totals.set(t);
                self.store
                    .record_read(self.conn, dir, &format!("{head},\"r\":\"n\""), &buf[..n]);
                Ok(Some(n))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                self.rec("read", &format!("{head},\"r\":\"again\""));
                Ok(None)
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                self.rec("read", &format!("{head},\"r\":\"intr\""));
                Ok(None)
            }
            Err(e) => {
                self.rec("read", &format!("{head}{}", io_result_tag(&e)));
                Err(e)
            }
        }
    }

    fn write(&self, side: Side, bytes: &[u8]) -> std::io::Result<usize> {
        let mut t = self.totals.get();
        let off = match side {
            Side::Client => t.client_written,
            Side::Host => t.host_written,
        };
        let r = self.with(side, |mut s| s.write(bytes));
        let head = format!(
            ",\"s\":\"{}\",\"off\":{off},\"len\":{}",
            side.tag(),
            bytes.len()
        );
        match r {
            Ok(n) => {
                match side {
                    Side::Client => t.client_written += n as u64,
                    Side::Host => t.host_written += n as u64,
                }
                self.totals.set(t);
                self.rec("write", &format!("{head},\"r\":\"n\",\"n\":{n}"));
                Ok(n)
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                self.rec("write", &format!("{head},\"r\":\"again\""));
                Ok(0)
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                self.rec("write", &format!("{head},\"r\":\"intr\""));
                Ok(0)
            }
            Err(e) => {
                self.rec("write", &format!("{head}{}", io_result_tag(&e)));
                Err(e)
            }
        }
    }

    fn shutdown(&self, side: Side) -> std::io::Result<()> {
        let r = self.with(side, |s| s.shutdown(std::net::Shutdown::Write));
        self.rec(
            "shutdown",
            &format!(",\"s\":\"{}\"{}", side.tag(), unit_tag(&r)),
        );
        r
    }

    fn totals(&self) -> Totals {
        self.totals.get()
    }

    fn head(&self, from: u64, end: HeadEnd, tokens: &[&[u8]]) {
        self.store.head(self.conn, from, end, tokens);
    }

    fn scanning(&self) -> bool {
        false
    }

    fn decoded(&self, _decoder: Decoder, _of: u64, _value: &[u8]) {}
}

// ---- the replay Env -----------------------------------------------------------------------------------------------

/// One thread's records, consumed in order by a replay Env (the proxy's [`Replay`], the driver's `tui_env::Replay`):
/// each call's kind and arguments matched against the code's, the first mismatch kept as the divergence, the journal
/// lines written so far.
#[derive(Debug)]
pub struct Cursor<'a> {
    recs: Vec<&'a Value>,
    at: Cell<usize>,
    lines: RefCell<Vec<(u64, String)>>,
    divergence: RefCell<Option<Diag>>,
}

/// What a replayed thread left ([`Cursor::finish`]): the journal lines it wrote as (seq, line), its divergence, the
/// records it did not consume.
pub type Finished<'a> = (Vec<(u64, String)>, Option<Diag>, Vec<&'a Value>);

/// The divergence at the record `r`: what is not the code's.
pub fn diverged(r: &Value, what: &str) -> Diag {
    Diag::new(Reason::Divergence)
        .record(r)
        .word(Key::What, what)
}

/// One connection's recorded calls, returned in order after their kind and arguments matched the code's call.
#[derive(Debug)]
pub struct Replay<'a> {
    conn: u64,
    scan: Option<&'a Scan>,
    calls: Cursor<'a>,
    streams: [&'a [u8]; 2],
    read_at: Cell<[usize; 2]>,
    totals: Cell<Totals>,
    /// The request heads the re-run relay forwards, and how many of their tokens can be one (C9.2).
    heads: RefCell<Vec<(u64, HeadEnd)>>,
    usable: Cell<u64>,
}

/// What a re-run over the masked streams recounts of the token account (C9.2): the X-HoH-Token lines, those whose value
/// can be a token (a head's line that ended, [`TOKEN_MIN`] bytes or more: at most one new value of K each), and the
/// unparsed heads that hold the name.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Headers {
    pub values: u64,
    pub usable: u64,
    pub unparsed: u64,
}

impl<'a> Cursor<'a> {
    pub fn new(recs: Vec<&'a Value>) -> Cursor<'a> {
        Cursor {
            recs,
            at: Cell::new(0),
            lines: RefCell::new(Vec::new()),
            divergence: RefCell::new(None),
        }
    }

    pub fn diverge(&self, why: Diag) {
        let mut d = self.divergence.borrow_mut();
        if d.is_none() {
            *d = Some(why);
        }
    }

    /// The next record when it is of `kind`; else the divergence (then every later call ends the section).
    pub fn take(&self, kind: &str) -> Option<&'a Value> {
        if self.divergence.borrow().is_some() {
            return None;
        }
        let i = self.at.get();
        let Some(r) = self.recs.get(i).copied() else {
            // The code called `kind` after the last record.
            let last = i.checked_sub(1).and_then(|p| self.recs.get(p));
            let why = last.map_or_else(
                || Diag::new(Reason::Divergence).word(Key::What, "no_record"),
                |r| diverged(r, "no_record"),
            );
            self.diverge(why.word(Key::Called, kind));
            return None;
        };
        if r.get("k").and_then(Value::as_str) != Some(kind) {
            self.diverge(diverged(r, "another_call").word(Key::Called, kind));
            return None;
        }
        self.at.set(i + 1);
        Some(r)
    }

    /// The record's argument `name` equals the code's.
    pub fn arg(&self, r: &Value, name: &str, code: &Value) -> bool {
        let got = r.get(name).unwrap_or(&Value::Null);
        if got == code {
            return true;
        }
        self.diverge(diverged(r, "another_argument").word(Key::Field, name));
        false
    }

    pub fn errno(r: &Value) -> i32 {
        r.get("e")
            .and_then(Value::as_i64)
            .and_then(|e| i32::try_from(e).ok())
            .unwrap_or(-1)
    }

    fn unit(r: &Value) -> std::io::Result<()> {
        if r.get("r").and_then(Value::as_str) == Some("ok") {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(Cursor::errno(r)))
        }
    }

    pub fn errno_unit(r: &Value) -> rustix::io::Result<()> {
        if r.get("r").and_then(Value::as_str) == Some("ok") {
            Ok(())
        } else {
            Err(Cursor::kernel_errno(r))
        }
    }

    /// A rustix call's errno. A record without one of the kernel's range is refused by its schema (`Ty::Errno`); the code
    /// still runs on it, so it gets an error, never a panic.
    pub fn kernel_errno(r: &Value) -> rustix::io::Errno {
        match Cursor::errno(r) {
            e @ 1..=4095 => rustix::io::Errno::from_raw_os_error(e),
            _ => rustix::io::Errno::IO,
        }
    }

    pub fn n(&self, r: &Value) -> Option<usize> {
        let n = r
            .get("n")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        if n.is_none() {
            self.diverge(diverged(r, "no_count"));
        }
        n
    }

    /// A journal line of the code: its record's (seq, stamp), the line built from the code's own kind and fields.
    pub fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> Option<(u64, i64)> {
        let r = self.take("line")?;
        if !self.arg(r, "jk", &json!(kind)) {
            return None;
        }
        let (Some(j), Some(ns)) = (
            r.get("j").and_then(Value::as_u64),
            r.get("ns").and_then(Value::as_i64),
        ) else {
            self.diverge(diverged(r, "no_stamp"));
            return None;
        };
        self.lines
            .borrow_mut()
            .push((j, journal_line(j, ns, kind, of, fields)));
        Some((j, ns))
    }

    pub fn finish(mut self) -> Finished<'a> {
        let at = self.at.get().min(self.recs.len());
        let left = self.recs.split_off(at);
        (self.lines.into_inner(), self.divergence.into_inner(), left)
    }
}

impl<'a> Replay<'a> {
    /// Connection `conn`'s replay over its records and streams; `scan`: the dry replay's decoder scan (C1.3).
    pub fn new(
        conn: u64,
        recs: Vec<&'a Value>,
        c2h: &'a [u8],
        h2c: &'a [u8],
        scan: Option<&'a Scan>,
    ) -> Replay<'a> {
        Replay {
            conn,
            scan,
            calls: Cursor::new(recs),
            streams: [c2h, h2c],
            read_at: Cell::new([0, 0]),
            totals: Cell::new(Totals::default()),
            heads: RefCell::new(Vec::new()),
            usable: Cell::new(0),
        }
    }

    /// The header values of the heads the re-run relay forwarded, recounted over the masked stream.
    pub fn headers(&self) -> Headers {
        let found = head_spans(self.streams[0], &self.heads.borrow());
        Headers {
            values: found.values.len() as u64,
            usable: self.usable.get(),
            unparsed: found.unparsed.len() as u64,
        }
    }

    /// [`Cursor::finish`].
    pub fn finish(self) -> Finished<'a> {
        self.calls.finish()
    }
}

impl Env for Replay<'_> {
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        self.calls.line(kind, of, fields).map_or(0, |(j, _)| j)
    }

    fn stop(&self) -> bool {
        self.calls
            .take("stop")
            .is_none_or(|r| r.get("r") == Some(&Value::Bool(true)))
    }

    fn socket(&self) -> rustix::io::Result<()> {
        self.calls
            .take("socket")
            .map_or(Err(rustix::io::Errno::IO), Cursor::errno_unit)
    }

    fn connect(&self) -> rustix::io::Result<()> {
        self.calls
            .take("connect")
            .map_or(Err(rustix::io::Errno::IO), Cursor::errno_unit)
    }

    fn sleep(&self, ns: u64) {
        if let Some(r) = self.calls.take("sleep") {
            self.calls.arg(r, "req", &json!(ns));
        }
    }

    fn set_nonblocking(&self, side: Side) -> std::io::Result<()> {
        match self.calls.take("nonblock") {
            Some(r) if self.calls.arg(r, "s", &json!(side.tag())) => Cursor::unit(r),
            _ => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        }
    }

    fn poll(
        &self,
        client: Option<PollFlags>,
        host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)> {
        let ask = |f: Option<PollFlags>| f.map_or(Value::Null, |f| json!(f.bits()));
        let Some(r) = self.calls.take("poll") else {
            return Err(rustix::io::Errno::IO);
        };
        if !self.calls.arg(r, "ec", &ask(client)) || !self.calls.arg(r, "eh", &ask(host)) {
            return Err(rustix::io::Errno::IO);
        }
        if r.get("e").is_some() {
            return Err(Cursor::kernel_errno(r));
        }
        let bits = |name: &str| {
            PollFlags::from_bits_retain(
                r.get(name)
                    .and_then(Value::as_u64)
                    .and_then(|b| u16::try_from(b).ok())
                    .unwrap_or(0),
            )
        };
        let Some(n) = r
            .get("r")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
        else {
            self.calls.diverge(diverged(r, "no_count"));
            return Err(rustix::io::Errno::IO);
        };
        Ok((n, bits("rc"), bits("rh")))
    }

    fn read(&self, side: Side, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let broken = || Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let Some(r) = self.calls.take("read") else {
            return broken();
        };
        if !self.calls.arg(r, "s", &json!(side.tag()))
            || !self.calls.arg(r, "len", &json!(buf.len()))
        {
            return broken();
        }
        match r.get("r").and_then(Value::as_str) {
            Some("eof") => Ok(Some(0)),
            Some("again" | "intr") => Ok(None),
            Some("n") => {
                let dir = usize::from(side == Side::Host);
                let mut at = self.read_at.get();
                let Some(n) = self.calls.n(r) else {
                    return broken();
                };
                if !self.calls.arg(r, "off", &json!(at[dir])) {
                    return broken();
                }
                let end = at[dir].checked_add(n);
                let Some(bytes) = end.and_then(|end| self.streams[dir].get(at[dir]..end)) else {
                    self.calls.diverge(
                        diverged(r, "beyond_capture")
                            .index(Key::Offset, at[dir])
                            .index(Key::Length, self.streams[dir].len()),
                    );
                    return broken();
                };
                if n == 0 || n > buf.len() {
                    self.calls.diverge(diverged(r, "read_size"));
                    return broken();
                }
                buf[..n].copy_from_slice(bytes);
                at[dir] += n;
                self.read_at.set(at);
                let mut t = self.totals.get();
                match side {
                    Side::Client => t.client_read += n as u64,
                    Side::Host => t.host_read += n as u64,
                }
                self.totals.set(t);
                Ok(Some(n))
            }
            _ => Err(std::io::Error::from_raw_os_error(Cursor::errno(r))),
        }
    }

    fn write(&self, side: Side, bytes: &[u8]) -> std::io::Result<usize> {
        let broken = || Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let mut t = self.totals.get();
        let off = match side {
            Side::Client => t.client_written,
            Side::Host => t.host_written,
        };
        let Some(r) = self.calls.take("write") else {
            return broken();
        };
        if !self.calls.arg(r, "s", &json!(side.tag()))
            || !self.calls.arg(r, "off", &json!(off))
            || !self.calls.arg(r, "len", &json!(bytes.len()))
        {
            return broken();
        }
        match r.get("r").and_then(Value::as_str) {
            Some("n") => {
                let Some(n) = self.calls.n(r) else {
                    return broken();
                };
                if n > bytes.len() {
                    self.calls
                        .diverge(diverged(r, "accepted_size").index(Key::Length, bytes.len()));
                    return broken();
                }
                match side {
                    Side::Client => t.client_written += n as u64,
                    Side::Host => t.host_written += n as u64,
                }
                self.totals.set(t);
                Ok(n)
            }
            Some("again" | "intr") => Ok(0),
            _ => Err(std::io::Error::from_raw_os_error(Cursor::errno(r))),
        }
    }

    fn shutdown(&self, side: Side) -> std::io::Result<()> {
        match self.calls.take("shutdown") {
            Some(r) if self.calls.arg(r, "s", &json!(side.tag())) => Cursor::unit(r),
            _ => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        }
    }

    fn totals(&self) -> Totals {
        self.totals.get()
    }

    fn head(&self, from: u64, end: HeadEnd, tokens: &[&[u8]]) {
        self.heads.borrow_mut().push((from, end));
        let usable = tokens.iter().filter(|t| t.len() >= TOKEN_MIN).count();
        self.usable.set(self.usable.get() + usable as u64);
    }

    fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    fn decoded(&self, decoder: Decoder, of: u64, value: &[u8]) {
        if let Some(scan) = self.scan {
            scan.feed(self.conn, decoder, of, value);
        }
    }
}

// ---- the facts Env (the metamorphic check) ------------------------------------------------------------------------

/// One journal line the facts Env kept: (seq, kind, of, fields).
pub type FactLine = (u64, String, Option<u64>, Value);

/// Journals only: (seq, kind, of, fields) from seq 1; every syscall fails and the stop is raised.
#[derive(Debug, Default)]
pub struct Facts {
    pub lines: RefCell<Vec<FactLine>>,
}

impl Env for Facts {
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        let mut lines = self.lines.borrow_mut();
        let seq = lines.len() as u64 + 1;
        lines.push((seq, kind.to_owned(), of, fields));
        seq
    }
    fn stop(&self) -> bool {
        true
    }
    fn socket(&self) -> rustix::io::Result<()> {
        Err(rustix::io::Errno::NOSYS)
    }
    fn connect(&self) -> rustix::io::Result<()> {
        Err(rustix::io::Errno::NOSYS)
    }
    fn sleep(&self, _ns: u64) {}
    fn set_nonblocking(&self, _side: Side) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
    fn poll(
        &self,
        _client: Option<PollFlags>,
        _host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)> {
        Err(rustix::io::Errno::NOSYS)
    }
    fn read(&self, _side: Side, _buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
    fn write(&self, _side: Side, _bytes: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
    fn shutdown(&self, _side: Side) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
    fn totals(&self) -> Totals {
        Totals::default()
    }
    fn head(&self, _from: u64, _end: HeadEnd, _tokens: &[&[u8]]) {}
    fn scanning(&self) -> bool {
        false
    }
    fn decoded(&self, _decoder: Decoder, _of: u64, _value: &[u8]) {}
}

// ---- the token (B3) -----------------------------------------------------------------------------------------------

/// A token the producer measures with: at least [`TOKEN_MIN`] bytes, printable ASCII.
pub fn token_ok(token: &[u8]) -> bool {
    token.len() >= TOKEN_MIN && token.iter().all(|b| (0x20..=0x7e).contains(b))
}

/// The measured host's token, from the file the TUI client reads it from (`<project>/.hoh/host.json`'s `token`,
/// crates/hoh-client/src/client.rs host_json): Err(`token_invalid`: why, never the value).
pub fn read_token(path: &Path) -> Result<Vec<u8>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("token_invalid: the token file cannot be read: {}", e.kind()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "token_invalid: the token file is not JSON".to_owned())?;
    let token = value
        .get("token")
        .and_then(Value::as_str)
        .ok_or("token_invalid: the token file names no token")?;
    if !token_ok(token.as_bytes()) {
        return Err(format!(
            "token_invalid: the token is not {TOKEN_MIN} or more printable ASCII bytes"
        ));
    }
    Ok(token.as_bytes().to_vec())
}

/// The spans (start, end) after the colon of each line of `stream` that starts with `x-hoh-token:` (any case), to the
/// line's CR or LF or the stream's end.
pub fn header_spans(stream: &[u8]) -> Vec<(usize, usize)> {
    const NAME: &[u8] = b"x-hoh-token:";
    let mut spans = Vec::new();
    let mut start = 0;
    while start < stream.len() {
        let end = stream[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(stream.len(), |p| start + p);
        let line = &stream[start..end];
        if line.len() >= NAME.len() && line[..NAME.len()].eq_ignore_ascii_case(NAME) {
            let value_end = if line.last() == Some(&b'\r') {
                end - 1
            } else {
                end
            };
            spans.push((start + NAME.len(), value_end.max(start + NAME.len())));
        }
        start = end + 1;
    }
    spans
}

/// The X-HoH-Token lines of a connection's request heads in its client stream (C1.1, C9.2): the one parse the write-out
/// masks by ([`prove`]) and the replay recounts by (a mask keeps the header's name and its value's length).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HeadSpans {
    /// Each line's value, from after its colon to its end, within the complete and the cut heads.
    pub values: Vec<(usize, usize)>,
    /// The unparsed heads that hold the header's name.
    pub unparsed: Vec<(usize, usize)>,
}

pub fn head_spans(stream: &[u8], heads: &[(u64, HeadEnd)]) -> HeadSpans {
    let mut out = HeadSpans::default();
    for &(from, end) in heads {
        let from = usize::try_from(from).unwrap_or(usize::MAX);
        if from >= stream.len() {
            continue;
        }
        let to = match end {
            HeadEnd::Complete(n) => from.saturating_add(n).min(stream.len()),
            HeadEnd::Partial | HeadEnd::Unparsed => stream.len(),
        };
        let head = &stream[from..to];
        if end == HeadEnd::Unparsed {
            if head
                .windows(b"x-hoh-token".len())
                .any(|w| w.eq_ignore_ascii_case(b"x-hoh-token"))
            {
                out.unparsed.push((from, to));
            }
            continue;
        }
        let spans = header_spans(head);
        out.values
            .extend(spans.into_iter().map(|(a, b)| (from + a, from + b)));
    }
    out
}

/// Every occurrence of `needle` in `buf`, overlapping ones too: their start offsets.
fn occurrences(buf: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || needle.len() > buf.len() {
        return out;
    }
    for i in 0..=buf.len() - needle.len() {
        if buf[i] == needle[0] && &buf[i..i + needle.len()] == needle {
            out.push(i);
        }
    }
    out
}

/// `buf` holds `needle`.
pub fn holds(buf: &[u8], needle: &[u8]) -> bool {
    !occurrences(buf, needle).is_empty()
}

/// A JSON text as the file that would hold it (C7.4), [`Store::write_proved`]'s bytes.
pub fn pretty(value: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap_or_default()
}

/// Where a JSON text holds `token` (C7.4): its first occurrence in the bytes, else the first string literal that holds it
/// once decoded. Each literal of the text is decoded (a value, a key, a repeated key a parsed object would drop).
pub fn json_hit(text: &[u8], token: &[u8]) -> Option<usize> {
    if let Some(at) = occurrences(text, token).first() {
        return Some(*at);
    }
    let mut from = 0;
    while let Some(open) = text[from..].iter().position(|&b| b == b'"') {
        let open = from + open;
        let mut end = open + 1;
        while end < text.len() && text[end] != b'"' {
            end += if text[end] == b'\\' { 2 } else { 1 };
        }
        from = (end + 1).min(text.len());
        let decoded = serde_json::from_slice::<String>(&text[open..from]);
        if decoded.is_ok_and(|s| holds(s.as_bytes(), token)) {
            return Some(open);
        }
    }
    None
}

/// The dry replay's scan of the producer decoders' values (Amendment 3 C1.3 (ii)): every value of K as a substring of
/// each value a [`Decoder`] yields; a response's decoded body is one stream (each piece scanned behind the last
/// `longest - 1` bytes of the pieces before it, a hit counted once).
#[derive(Debug, Default)]
pub struct Scan {
    known: Vec<Vec<u8>>,
    tails: RefCell<BTreeMap<u64, Vec<u8>>>,
    hits: RefCell<Vec<Diag>>,
    count: Cell<u64>,
}

impl Scan {
    pub fn new(known: Vec<Vec<u8>>) -> Scan {
        Scan {
            known,
            ..Scan::default()
        }
    }

    pub fn feed(&self, conn: u64, decoder: Decoder, of: u64, value: &[u8]) {
        self.feed_as(conn, decoder.tag(), decoder == Decoder::Body, of, value);
    }

    /// One value of the decoder `tag` (the driver's decoders too, tui_env.rs); `stream`: the values of one `of` are one
    /// stream, scanned across their joins.
    pub fn feed_as(&self, conn: u64, tag: &str, stream: bool, of: u64, value: &[u8]) {
        let longest = self.known.iter().map(Vec::len).max().unwrap_or(0);
        if longest == 0 {
            return;
        }
        if stream {
            let mut tails = self.tails.borrow_mut();
            let tail = tails.entry(of).or_default();
            let carried = tail.len();
            tail.extend_from_slice(value);
            for k in &self.known {
                for at in occurrences(tail, k) {
                    if at + k.len() > carried {
                        self.hit(conn, tag, of, k.len());
                    }
                }
            }
            let keep = longest - 1;
            if tail.len() > keep {
                let cut = tail.len() - keep;
                tail.drain(..cut);
            }
            return;
        }
        for k in &self.known {
            for _ in occurrences(value, k) {
                self.hit(conn, tag, of, k.len());
            }
        }
    }

    fn hit(&self, conn: u64, tag: &str, of: u64, length: usize) {
        self.count.set(self.count.get() + 1);
        let mut hits = self.hits.borrow_mut();
        if hits.len() < KNOWN_MAX {
            hits.push(
                Diag::new(Reason::TokenDecoded)
                    .word(Key::In, tag)
                    .at(Key::C, conn)
                    .at(Key::Of, of)
                    .index(Key::Length, length),
            );
        }
    }

    /// (the decoded hits' count, the first of them).
    pub fn found(&self) -> (u64, Vec<Diag>) {
        (self.count.get(), self.hits.borrow().clone())
    }
}

/// The token proof's counts (C1.4: token-verdict.json's `counts`, the end record's `token`).
#[derive(Debug, Default, Clone, Copy)]
pub struct Masked {
    pub known: u64,
    pub header_values: u64,
    pub elsewhere: u64,
    pub decoded: u64,
    pub invalid: u64,
    pub unparsed_heads: u64,
    pub residual: u64,
    /// The files before the write-out that would have held the host token (C7.4).
    pub protocol: u64,
    pub set_overflow: bool,
}

/// A producer's replay over its masked buffers: the calls, the streams' files, the live journal.
pub type Dry<'a> = dyn Fn(&[u8], &[Vec<u8>; 2], &[u8], &Scan) -> Replayed + 'a;

/// One producer's write-out (the proxy's: [`proxy_output`]; the driver's: tui.rs `run`): its files, its dry replay and the
/// exit statuses it can seal.
pub struct Output<'a> {
    /// token-verdict.json's `producer` (None: the proxy, which names none).
    pub producer: Option<&'a str>,
    /// Each capture stream's (file, name in the end record): one or two.
    pub files: &'a [(&'a str, &'a str)],
    pub calls: &'a str,
    /// The file of the dry replay's report (None: the report is proved and not written).
    pub report: Option<&'a str>,
    /// The exit status of a complete run and of any other.
    pub statuses: [i32; 2],
    /// The run before the write-out was complete.
    pub complete: bool,
    /// A test's pause after the first file (a marker file, then a sleep).
    pub pause: Option<&'a Path>,
    /// The producer's dry replay over (the calls with their end record, the capture files, the live journal), its
    /// decoders' values scanned: only its VALID variant holds what may be written.
    pub dry: &'a Dry<'a>,
}

impl std::fmt::Debug for Output<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output")
            .field("producer", &self.producer)
            .field("files", &self.files)
            .field("calls", &self.calls)
            .finish_non_exhaustive()
    }
}

/// The proof over the final buffers (C1.1, C1.2): K (the host token, then the forwarded values), the header-value
/// ranges inside the request heads (the allowed occurrences), the union of every occurrence range of every value of K
/// masked with `*` (each outside a header value a hit), and B3's header-line mask within the heads.
#[derive(Debug, Default)]
struct Proof {
    known: Vec<Vec<u8>>,
    masked: Masked,
    hits: Vec<Diag>,
}

impl Proof {
    fn hit(&mut self, hit: Diag) {
        if self.hits.len() < KNOWN_MAX {
            self.hits.push(hit);
        }
    }
}

/// The connection whose stream holds offset `at` of a capture file (`dir` 0: c2h, 1: h2c).
fn conn_at(places: &BTreeMap<u64, [(usize, usize); 2]>, dir: usize, at: usize) -> Option<u64> {
    places
        .iter()
        .find(|(_, p)| p[dir].0 <= at && at < p[dir].0 + p[dir].1)
        .map(|(c, _)| *c)
}

/// C1.1, C1.2 over `bufs` (the two capture files, the journal, the call records; `names`: what the verdict calls
/// them), in place.
fn prove(
    token: &[u8],
    inner: &Inner,
    places: &BTreeMap<u64, [(usize, usize); 2]>,
    names: [&str; 4],
    bufs: [&mut Vec<u8>; 4],
) -> Proof {
    let mut proof = Proof::default();
    proof.known.push(token.to_vec());
    for (conn, value) in &inner.known {
        if value.as_slice() == token {
            continue;
        }
        if !token_ok(value) {
            proof.masked.invalid += 1;
            proof.hit(
                Diag::new(Reason::TokenInvalid)
                    .word(Key::In, "header")
                    .at(Key::C, *conn)
                    .index(Key::Length, value.len()),
            );
        }
        proof.known.push(value.clone());
    }
    proof.masked.known = proof.known.len() as u64;
    proof.masked.set_overflow = inner.known_overflow || proof.known.len() > KNOWN_MAX;
    // The header values: within each complete or cut request head, each x-hoh-token line from after its colon.
    let mut allowed: Vec<(usize, usize)> = Vec::new();
    for (conn, heads) in &inner.heads {
        let Some(&[(base, len), _]) = places.get(conn) else {
            continue;
        };
        let found = head_spans(&bufs[0][base..base + len], heads);
        for (from, to) in found.unparsed {
            proof.masked.unparsed_heads += 1;
            proof.hit(
                Diag::new(Reason::TokenInUnparsedHead)
                    .word(Key::In, C2H)
                    .at(Key::C, *conn)
                    .index(Key::Offset, base + from)
                    .index(Key::Length, to - from),
            );
        }
        for (from, to) in found.values {
            allowed.push((base + from, base + to));
            proof.masked.header_values += 1;
        }
    }
    allowed.sort_unstable();
    for (i, buf) in bufs.into_iter().enumerate() {
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for k in &proof.known {
            for at in occurrences(buf, k) {
                ranges.push((at, at + k.len()));
            }
        }
        ranges.sort_unstable();
        for &(a, b) in &ranges {
            let inside = i == 0 && {
                let j = allowed.partition_point(|s| s.0 <= a);
                allowed[..j].iter().rev().any(|s| a >= s.0 && b <= s.1)
            };
            if !inside {
                proof.masked.elsewhere += 1;
                let conn = if i < 2 { conn_at(places, i, a) } else { None };
                let hit = Diag::new(Reason::TokenElsewhere)
                    .word(Key::In, names[i])
                    .index(Key::Offset, a)
                    .index(Key::Length, b - a);
                proof.hit(match conn {
                    Some(conn) => hit.at(Key::C, conn),
                    None => hit,
                });
            }
        }
        if i == 0 {
            ranges.extend_from_slice(&allowed);
        }
        let len = buf.len();
        for (a, b) in ranges {
            buf[a..b.min(len)].fill(b'*');
        }
    }
    proof
}

/// The token verdict's reasons after a proof.
fn token_reasons(inner: &Inner, masked: &Masked) -> Vec<Reason> {
    let mut reasons = protocol_reasons(&inner.protocol);
    for (reason, bad) in [
        (
            Reason::TokenElsewhere,
            masked.elsewhere + masked.residual > 0,
        ),
        (Reason::TokenDecoded, masked.decoded > 0),
        (Reason::TokenInvalid, masked.invalid > 0),
        (Reason::TokenSetOverflow, masked.set_overflow),
        (Reason::CaptureOverflow, inner.overflow.is_some()),
        (Reason::TokenInUnparsedHead, masked.unparsed_heads > 0),
    ] {
        if bad {
            reasons.push(reason);
        }
    }
    reasons
}

/// Why a file before the write-out would have held the token (C7.4).
const PROTOCOL_REASONS: [Reason; 2] = [Reason::TokenInPlan, Reason::TokenInProtocolFile];

/// The distinct reasons of the files before the write-out that would have held the token (C7.4).
fn protocol_reasons(hits: &[Diag]) -> Vec<Reason> {
    PROTOCOL_REASONS
        .into_iter()
        .filter(|reason| hits.iter().any(|h| h.reason() == *reason))
        .collect()
}

/// token-verdict.json (C1.4): counts, reasons, places, lengths, never bytes: every field of it is one of these
/// (schema.rs's DIAGNOSTICS, C11.1).
#[derive(Debug, Default)]
struct Verdict {
    /// None: the proxy's.
    driver: bool,
    reasons: Vec<Reason>,
    masked: Masked,
    recorded: bool,
    cap: u64,
    cap_option: bool,
    overflow: Option<u64>,
    hits: Vec<Diag>,
    /// The proxy's own one, in the driver's.
    proxy: Option<Box<Verdict>>,
}

impl Verdict {
    fn value(&self) -> Value {
        let m = &self.masked;
        let reasons = schema::tags(&self.reasons);
        let mut verdict = json!({
            "schema": "m4_measure.token_verdict/1", "valid": false, "reasons": reasons,
            "counts": {"known": m.known, "header_values": m.header_values, "elsewhere": m.elsewhere,
                       "decoded": m.decoded, "invalid": m.invalid, "unparsed_heads": m.unparsed_heads,
                       "residual": m.residual, "protocol": m.protocol},
            "set_overflow": m.set_overflow,
            "capture": {"recorded": self.recorded, "cap": self.cap, "cap_option": self.cap_option,
                        "overflow": self.overflow},
            "hits": schema::values(&self.hits),
        });
        if self.driver {
            verdict["producer"] = json!("driver");
            verdict["proxy"] = self.proxy.as_ref().map_or(Value::Null, |p| p.value());
        }
        verdict
    }

    /// A verdict file's, read field by field: nothing of it is kept that is not one of the fields above, each a count, a
    /// flag or a word of its list. None: no such verdict.
    fn parsed(bytes: &[u8]) -> Option<Verdict> {
        let v = schema::closed(bytes).ok()?;
        let count = |name: &str| v["counts"][name].as_u64();
        let reasons = v["reasons"].as_array()?.iter();
        let hits = v["hits"].as_array()?.iter();
        Some(Verdict {
            driver: false,
            reasons: reasons
                .map(|r| Reason::of(r.as_str()?))
                .collect::<Option<_>>()?,
            masked: Masked {
                known: count("known")?,
                header_values: count("header_values")?,
                elsewhere: count("elsewhere")?,
                decoded: count("decoded")?,
                invalid: count("invalid")?,
                unparsed_heads: count("unparsed_heads")?,
                residual: count("residual")?,
                protocol: count("protocol")?,
                set_overflow: v["set_overflow"].as_bool()?,
            },
            recorded: v["capture"]["recorded"].as_bool()?,
            cap: v["capture"]["cap"].as_u64()?,
            cap_option: v["capture"]["cap_option"].as_bool()?,
            overflow: v["capture"]["overflow"].as_u64(),
            hits: hits.map(Diag::parsed).collect::<Option<_>>()?,
            proxy: None,
        })
    }
}

/// C1.4: INVALID writes no capture, call record, journal or replay content: `dir`/token-verdict.json only. One verdict
/// file in a run's directory: the driver's keeps an INVALID one of the proxy in it. Err: what failed.
fn write_verdict(
    dir: &Path,
    producer: Option<&str>,
    reasons: &[Reason],
    masked: &Masked,
    (inner, recorded): (&Inner, bool),
    hits: &[Diag],
) -> Result<(), Diag> {
    let path = dir.join(TOKEN_VERDICT);
    let of_proxy = producer.and_then(|_| Verdict::parsed(&std::fs::read(&path).ok()?));
    let verdict = Verdict {
        driver: producer.is_some(),
        reasons: reasons.to_vec(),
        masked: *masked,
        recorded,
        cap: inner.cap as u64,
        cap_option: inner.cap_option,
        overflow: inner.overflow,
        hits: hits.to_vec(),
        proxy: of_proxy.map(Box::new),
    };
    std::fs::write(&path, pretty(&verdict.value())).map_err(|e| not_written(TOKEN_VERDICT, &e))
}

/// A file of the write-out that was not written.
fn not_written(file: &str, e: &std::io::Error) -> Diag {
    Diag::new(Reason::WriteOutFailed)
        .word(Key::File, file)
        .word(Key::Error, io_word(e.kind()))
}

/// The write-out's account (its `end` record and token-verdict.json hold it).
#[derive(Debug, Default)]
pub struct WriteOut {
    pub masked: Masked,
    pub overflow: bool,
    pub late: u64,
    /// The files not written.
    pub errors: Vec<Diag>,
    /// The token verdict's reasons (empty: it is clean, C1.4).
    pub reasons: Vec<Reason>,
    /// Why the dry replay is INVALID (C11.2: no content is written then; empty: it is valid, or the token verdict came
    /// first).
    pub invalid: Vec<Diag>,
    /// The exit status, computed once (Amendment 4 C5.2): 1 when the token verdict is not clean or the dry replay is
    /// INVALID (no content, no exit line); else 0 exactly when the run's relays were complete, no call came after the
    /// buffers were taken and every file before the call records was written.
    pub status: i32,
    /// The exit line, its exact bytes, that the written end record holds (None: no end record holds an exit line, and
    /// none is appended).
    pub exit: Option<String>,
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| {
        String::from_utf8_lossy(n.as_encoded_bytes()).into_owned()
    })
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The proxy's write-out ([`write_out_as`]): `complete`: the run's relays all joined, no failed connect, every upload
/// delivered; `report`: the file of its own report (None: the driver's proxy, whose run the driver decides on, C12.3).
/// A test may pause after the first file written (`pause`: a marker file created, then a sleep), to be killed there.
pub fn proxy_output<'a>(
    pause: Option<&'a Path>,
    complete: bool,
    report: Option<&'a str>,
) -> Output<'a> {
    fn dry(calls: &[u8], files: &[Vec<u8>; 2], live: &[u8], scan: &Scan) -> Replayed {
        crate::proxy_replay::dry(calls, &files[0], &files[1], live, scan)
    }
    Output {
        producer: None,
        files: &[(C2H, "c2h"), (H2C, "h2c")],
        calls: CALLS,
        report,
        statuses: [0, 1],
        complete,
        pause,
        dry: &dry,
    }
}

/// The write-out (A1.4, B8, Amendment 3 C1, Amendment 4 C5.2) of either producer ([`Output`]): the store's buffers
/// taken, the streams joined, masked and proved, the dry replay run over them in memory, and the exit line
/// (`exit_line`: its text for a status, one stamp; [`append_line`]) for either status with the end record holding it
/// proved too. Then exactly one of (Amendment 7 C11.2):
/// - a token verdict that is not clean: `dir`/token-verdict.json only, status 1, no exit line;
/// - the dry replay INVALID: nothing here ([`unsealed`] writes its diagnostics), status 1, no exit line;
/// - the dry replay's VALID variant, the only one that holds content: the capture files, its journal at `journal`, then
///   the status computed once, then the calls with the end record holding the exit line of that status, then the
///   report with the name and the digest of each of those files as they end (the exit line included, C12.2), last.
pub fn write_out_as(
    output: &Output<'_>,
    store: &Store,
    token: &[u8],
    dir: &Path,
    journal: &Path,
    exit_line: &dyn Fn(Value) -> String,
) -> WriteOut {
    let (started, mut inner) = {
        let mut guard = store.lock();
        // Read under the lock: not before the last record's stamp (C9.2, `write_out_ns`).
        let started = parts::mono_ns();
        let taken = std::mem::take(&mut *guard);
        guard.closed = true;
        guard.g = taken.g;
        guard.j = taken.j;
        (started, taken)
    };
    if !store.capture {
        return write_journal(output, store, token, dir, journal, (inner, exit_line));
    }
    // C1.2: the final buffers, the streams joined in the files' layout before anything is masked (R-1202).
    let mut files: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut index = Vec::new();
    let mut places: BTreeMap<u64, [(usize, usize); 2]> = BTreeMap::new();
    for (conn, streams) in &inner.streams {
        let mut place = [(0, 0); 2];
        for (dir_i, s) in streams.iter().enumerate() {
            place[dir_i] = (files[dir_i].len(), s.len());
            files[dir_i].extend_from_slice(s);
        }
        places.insert(*conn, place);
        let mut entry = json!({ "c": conn });
        for ((_, name), p) in output.files.iter().zip(place) {
            entry[*name] = json!([p.0, p.1]);
        }
        index.push(entry);
    }
    inner.streams.clear();
    let mut journal_buf = std::mem::take(&mut inner.journal);
    let mut calls = std::mem::take(&mut inner.calls);
    let file = |i: usize| output.files.get(i).map_or("", |f| f.0);
    let [first, second] = &mut files;
    let proof = prove(
        token,
        &inner,
        &places,
        [file(0), file(1), "journal", output.calls],
        [first, second, &mut journal_buf, &mut calls],
    );
    let mut masked = proof.masked;
    let mut end = json!({
        "k": "end", "records": inner.g, "lines": inner.j, "cap": inner.cap, "cap_option": inner.cap_option,
        "overflow": inner.overflow, "conns": index,
        "token": {"known": masked.known, "header_values": masked.header_values, "elsewhere": masked.elsewhere,
                  "invalid": masked.invalid, "unparsed_heads": masked.unparsed_heads,
                  "set_overflow": masked.set_overflow},
        "write_out_ns": parts::mono_ns() - started,
    });
    for ((_, name), bytes) in output.files.iter().zip(&files) {
        end[*name] = json!({"len": bytes.len(), "sha256": sha256_hex(bytes)});
    }
    let records = calls.len();
    calls.extend_from_slice(end.to_string().as_bytes());
    calls.push(b'\n');
    // C1.3: the dry replay over the masked buffers, the decoders' values scanned; then what it would publish.
    let scan = Scan::new(proof.known.clone());
    let replayed = (output.dry)(&calls, &files, &journal_buf, &scan);
    let (decoded, decoded_hits) = scan.found();
    masked.decoded = decoded;
    masked.protocol = inner.protocol.len() as u64;
    let mut hits = inner.protocol.clone();
    hits.extend(proof.hits);
    hits.extend(decoded_hits);
    // C5.2, C5.4: the exit line of either status (one stamp), the end record holding its exact bytes and the report naming
    // the files that end with them are output buffers too, scanned before the first byte like the others.
    let sealing: Vec<Sealing> = match &replayed {
        Replayed::Valid(valid) => {
            let digests = |bytes: &[u8]| Sha256::new_with_prefix(bytes);
            let (of_calls, of_journal) = (digests(&calls[..records]), digests(valid.journal()));
            let captures: Vec<Source> = output
                .files
                .iter()
                .map(|(name, field)| Source {
                    name: (*name).to_owned(),
                    sha256: end[*field]["sha256"].as_str().unwrap_or("").to_owned(),
                })
                .collect();
            output
                .statuses
                .into_iter()
                .map(|status| {
                    let line = exit_line(json!({ "status": status }));
                    let mut sealed = end.clone();
                    sealed["exit"] = Value::String(line.clone());
                    let sealed = format!("{sealed}\n").into_bytes();
                    let (calls, journal_end) = (
                        of_calls.clone().chain_update(&sealed),
                        of_journal.clone().chain_update(&line).chain_update(b"\n"),
                    );
                    let mut sources = vec![source(output.calls, calls.finalize())];
                    sources.extend(captures.iter().cloned());
                    sources.push(source(&file_name(journal), journal_end.finalize()));
                    Sealing {
                        line,
                        sealed,
                        report: valid.report(&sources),
                    }
                })
                .collect()
        }
        Replayed::Invalid(_) => Vec::new(),
    };
    let reports: Vec<Vec<u8>> = sealing.iter().map(|s| pretty(&s.report)).collect();
    let mut outputs: Vec<(&str, &[u8])> = Vec::new();
    if let Replayed::Valid(valid) = &replayed {
        outputs.push(("journal", valid.journal()));
    }
    for (s, report) in sealing.iter().zip(&reports) {
        outputs.push(("exit line", s.line.as_bytes()));
        outputs.push((output.calls, &s.sealed));
        outputs.push((output.report.unwrap_or("report"), report));
    }
    for (name, bytes) in outputs {
        for k in &proof.known {
            for at in occurrences(bytes, k) {
                masked.residual += 1;
                if hits.len() < 2 * KNOWN_MAX {
                    hits.push(
                        Diag::new(Reason::TokenElsewhere)
                            .word(Key::In, name)
                            .index(Key::Offset, at)
                            .index(Key::Length, k.len()),
                    );
                }
            }
        }
    }
    let reasons = token_reasons(&inner, &masked);
    let mut out = WriteOut {
        masked,
        overflow: inner.overflow.is_some(),
        late: store.lock().late,
        status: output.statuses[1],
        ..WriteOut::default()
    };
    if !reasons.is_empty() {
        out.errors.extend(
            write_verdict(
                dir,
                output.producer,
                &reasons,
                &masked,
                (&inner, true),
                &hits,
            )
            .err(),
        );
        out.reasons = reasons;
        return out;
    }
    // C11.2: the one place a producer's content is written, and only the VALID variant holds any.
    let valid = match replayed {
        Replayed::Valid(valid) => valid,
        Replayed::Invalid(invalid) => {
            out.invalid = invalid.diagnostics().cloned().collect();
            return out;
        }
    };
    let write = |errors: &mut Vec<Diag>, path: &Path, bytes: &[u8]| {
        if let Err(e) = std::fs::write(path, bytes) {
            errors.push(not_written(&file_name(path), &e));
            return false;
        }
        true
    };
    for (i, ((name, _), bytes)) in output.files.iter().zip(&files).enumerate() {
        write(&mut out.errors, &dir.join(name), bytes);
        if let (0, Some(marker)) = (i, output.pause) {
            let _ = std::fs::write(marker, b"{}");
            std::thread::sleep(Duration::from_secs(30));
        }
    }
    let published = valid.into_journal();
    write(&mut out.errors, journal, &published);
    out.late = store.lock().late;
    let whole = |out: &WriteOut| output.complete && out.late == 0 && out.errors.is_empty();
    // The report under its temporary name (C12.1), of the status so far: one that cannot be written is a failure like the
    // others', and then there is none.
    let report = output.report.filter(|_| out.errors.is_empty());
    let sibling = report.map(|name| dir.join(name).with_extension("tmp"));
    if let Some(path) = &sibling
        && let Some(bytes) = reports.get(usize::from(!whole(&out)))
    {
        write(&mut out.errors, path, bytes);
    }
    // C5.2: the status, once, before the call records are sealed; their end record holds the exit line of it.
    let of = usize::from(!whole(&out));
    out.status = output.statuses[of];
    let Some(sealing) = sealing.into_iter().nth(of) else {
        return out;
    };
    calls.truncate(records);
    calls.extend_from_slice(&sealing.sealed);
    let sealed = write(&mut out.errors, &dir.join(output.calls), &calls);
    if let (Some(name), Some(path)) = (report, &sibling) {
        if !out.errors.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Err(e) = std::fs::rename(path, dir.join(name)) {
            // After the status: the run is not sealed (`unsealed`).
            out.errors.push(not_written(name, &e));
            return out;
        }
    }
    out.exit = sealed.then_some(sealing.line);
    out
}

/// The perturbation arm's write-out (B7, A1.8): no call was recorded, so there is nothing to replay and no capture, call
/// record or report: the live journal alone, whose `begin` line says `capture: off` (every consumer refuses it). The same
/// proof before its first byte: no value of K in the journal's or either exit line's bytes or decoded strings.
fn write_journal(
    output: &Output<'_>,
    store: &Store,
    token: &[u8],
    dir: &Path,
    journal: &Path,
    (mut inner, exit_line): (Inner, &dyn Fn(Value) -> String),
) -> WriteOut {
    let lines = output.statuses.map(|s| exit_line(json!({ "status": s })));
    let mut bytes = std::mem::take(&mut inner.journal);
    let mut ends = lines.join("\n").into_bytes();
    let proof = prove(
        token,
        &inner,
        &BTreeMap::new(),
        ["", "", "journal", "exit line"],
        [&mut Vec::new(), &mut Vec::new(), &mut bytes, &mut ends],
    );
    let (mut masked, mut hits) = (proof.masked, inner.protocol.clone());
    masked.protocol = hits.len() as u64;
    hits.extend(proof.hits);
    for k in &proof.known {
        if let Some(at) = json_hit(&bytes, k) {
            masked.decoded += 1;
            let hit = Diag::new(Reason::TokenDecoded).word(Key::In, "journal");
            hits.push(hit.index(Key::Offset, at).index(Key::Length, k.len()));
        }
    }
    let reasons = token_reasons(&inner, &masked);
    let mut out = WriteOut {
        masked,
        overflow: inner.overflow.is_some(),
        late: store.lock().late,
        status: output.statuses[1],
        ..WriteOut::default()
    };
    if !reasons.is_empty() {
        let written = write_verdict(
            dir,
            output.producer,
            &reasons,
            &masked,
            (&inner, false),
            &hits,
        );
        out.errors.extend(written.err());
        out.reasons = reasons;
        return out;
    }
    if let Err(e) = std::fs::write(journal, &bytes) {
        out.errors.push(not_written(&file_name(journal), &e));
        return out;
    }
    let of = usize::from(!(output.complete && out.late == 0));
    out.status = output.statuses[of];
    out.exit = lines.into_iter().nth(of);
    out
}

/// What the write-out ends with for one exit status: the exit line, the end record holding it (with its newline), the
/// report of the files that hold them.
struct Sealing {
    line: String,
    sealed: Vec<u8>,
    report: Value,
}

fn source(name: &str, digest: impl AsRef<[u8]>) -> Source {
    Source {
        name: name.to_owned(),
        sha256: hex(digest.as_ref()),
    }
}

/// The journal's last line, the exit line (B8, Amendment 4 C5.2): `seal` (the write-out) gets the line's text for any
/// fields, stamped once, at its first use, with the store's next seq and the clock; it writes the end record holding
/// the exact bytes of the one it seals and returns those bytes (None: none sealed, no line) with its own result. That
/// line, the same bytes, is then appended to `journal`: (the seal's result, whether a line was appended).
pub fn append_line<T>(
    store: &Store,
    journal: &Path,
    kind: &str,
    seal: impl FnOnce(&dyn Fn(Value) -> String) -> (T, Option<String>),
) -> (T, std::io::Result<bool>) {
    let stamp: Cell<Option<(u64, i64)>> = Cell::new(None);
    let line = |fields: Value| {
        let (j, ns) = stamp.get().unwrap_or_else(|| {
            let mut inner = store.lock();
            let j = inner.j;
            inner.j += 1;
            let first = (j, parts::mono_ns());
            stamp.set(Some(first));
            first
        });
        journal_line(j, ns, kind, None, fields)
    };
    let (sealed, text) = seal(&line);
    let Some(text) = text else {
        return (sealed, Ok(false));
    };
    let append = || -> std::io::Result<bool> {
        let mut f = std::fs::OpenOptions::new().append(true).open(journal)?;
        writeln!(f, "{text}")?;
        f.flush()?;
        Ok(true)
    };
    (sealed, append())
}

/// The process's exit status after the write-out (Amendment 5 C7.5, R-1505). The sealed status when its exit line is in
/// both the call records' end record and the journal, or when a token verdict wrote no content (already non-zero).
/// Otherwise there is no evidence whatever status was decided: never 0; why (the dry replay INVALID, C11.2; the files
/// not written) is recorded where it can be, in `dir`/`name`, a refusal artifact made of DIAGNOSTICS alone (C11.1); the
/// producer's own `report` (None: it writes none) is taken back, so no valid report of an unsealed capture stays.
pub fn unsealed(
    dir: &Path,
    name: &str,
    report: Option<&str>,
    out: &WriteOut,
    exit: &std::io::Result<bool>,
    token: &[u8],
) -> i32 {
    if !out.reasons.is_empty() || (out.exit.is_some() && matches!(exit, Ok(true))) {
        return out.status;
    }
    let status = if out.status == 0 { 1 } else { out.status };
    let mut diags = out.errors.clone();
    if let Err(e) = exit {
        let failed = Diag::new(Reason::WriteOutFailed).word(Key::In, "exit line");
        diags.push(failed.word(Key::Error, io_word(e.kind())));
    }
    if let Some(report) = report
        && let Err(e) = std::fs::remove_file(dir.join(report))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        diags.push(not_written(report, &e));
    }
    let mut reasons = Vec::new();
    if !out.invalid.is_empty() {
        reasons.push(Reason::DryReplayInvalid);
    }
    diags.extend(out.invalid.iter().take(KNOWN_MAX).cloned());
    for reason in schema::reasons(&diags) {
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    let reasons = schema::tags(&reasons);
    let record =
        json!({"schema": "m4_measure.write_out_invalid/1", "valid": false, "reasons": reasons,
                        "status": status, "diagnostics": schema::values(&diags)})
        .to_string();
    if holds(record.as_bytes(), token) {
        return status;
    }
    if let Err(e) = std::fs::write(dir.join(name), record) {
        eprintln!("m4_measure: {name}: {}", e.kind());
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &[u8] = b"t0k3n-synthetic-0123456789abcdef";

    #[test]
    fn t10s2b_r6_header_spans_cover_any_case_and_a_cut_line() {
        let s = b"GET / HTTP/1.1\r\nX-HoH-Token: abc\r\nx-hoh-token:def\nX-HOH-TOKEN: gh";
        let spans = header_spans(s);
        let values: Vec<&[u8]> = spans.iter().map(|&(a, b)| &s[a..b]).collect();
        assert_eq!(values, vec![&b" abc"[..], b"def", b" gh"]);
    }

    fn holds(buf: &[u8], value: &[u8]) -> bool {
        buf.windows(value.len()).any(|w| w == value)
    }

    #[test]
    fn t10s2b_r6_masking_keeps_lengths_and_counts_occurrences_elsewhere() {
        // Amendment 3 C1.2 (R-1251, R-1204): the forwarded value LONG-<token>-LONG holds the host token; in its header
        // both are allowed, in the body (a header-shaped line) both are hits and their union is masked whole; the
        // header-line mask applies inside the head only.
        let long = [&b"LONG-"[..], TOKEN, b"-LONG"].concat();
        let mut c2h = b"POST /v1/upload HTTP/1.1\r\nx-hoh-token: ".to_vec();
        c2h.extend_from_slice(&long);
        c2h.extend_from_slice(b"\r\nContent-Length: 55\r\n\r\n");
        let head_len = c2h.len();
        c2h.extend_from_slice(b"x-hoh-token: ");
        c2h.extend_from_slice(&long);
        let len = c2h.len();
        let mut inner = Inner::default();
        inner.known.push((1, long.clone()));
        inner
            .heads
            .insert(1, vec![(0, HeadEnd::Complete(head_len))]);
        let places = BTreeMap::from([(1, [(0, len), (0, 0)])]);
        let (mut h2c, mut journal, mut calls) =
            (Vec::new(), b"{\"kind\":\"request\"}\n".to_vec(), Vec::new());
        let proof = prove(
            TOKEN,
            &inner,
            &places,
            [C2H, H2C, "journal", CALLS],
            [&mut c2h, &mut h2c, &mut journal, &mut calls],
        );
        let m = proof.masked;
        assert_eq!(
            (m.known, m.header_values, m.elsewhere, m.invalid),
            (2, 1, 2, 0)
        );
        assert_eq!(c2h.len(), len);
        for part in [TOKEN, &long, b"LONG-", b"-LONG"] {
            assert!(!holds(&c2h, part));
        }
        assert!(c2h.starts_with(b"POST /v1/upload HTTP/1.1\r\nx-hoh-token:*"));
        assert!(c2h[head_len..].starts_with(b"x-hoh-token: *"));
        let reasons = schema::reasons(&proof.hits);
        assert_eq!(reasons, [Reason::TokenElsewhere]);
    }

    /// C7.4 (R-1503): a JSON text holds the token as bytes, or in a string literal once decoded: a value, a key, a
    /// repeated key's dropped value; a literal after an escaped quote or backslash is still found, and the same text
    /// without the token is not a hit. A proved write leaves no file on a hit.
    #[test]
    fn t10s2b_r6b_fix1_a_json_text_is_proved_by_its_bytes_and_its_decoded_literals() {
        let text = std::str::from_utf8(TOKEN).unwrap();
        let escaped = format!("\\u{:04x}{}", TOKEN[0], &text[1..]);
        let rows = [
            (format!(r#"{{"a":"{text}"}}"#), Some(6)),
            (format!(r#"{{"a":"x-{escaped}-x"}}"#), Some(5)),
            (format!(r#"{{"{escaped}":1}}"#), Some(1)),
            (format!(r#"{{"a":"{escaped}","a":"z"}}"#), Some(5)),
            (format!(r#"["\"","\\","{escaped}"]"#), Some(11)),
            (
                format!(r#"{{"a":"{}"}}"#, &escaped[..escaped.len() - 1]),
                None,
            ),
            (r#"["\"","\\","#.to_owned(), None),
        ];
        let dir = tempfile::Builder::new()
            .prefix("t10s2b-p-")
            .tempdir()
            .unwrap();
        for (i, (json, at)) in rows.iter().enumerate() {
            assert_eq!(json_hit(json.as_bytes(), TOKEN), *at, "row {i}");
            let store = Store::new(CAP, false, TOKEN);
            let path = dir.path().join(format!("{i}.json"));
            let wrote = store.write_proved(&path, json.as_bytes());
            assert_eq!(wrote.is_ok(), at.is_none(), "row {i}: {wrote:?}");
            assert_eq!(path.exists(), at.is_none(), "row {i}");
            assert!(!wrote.err().unwrap_or_default().contains(text), "row {i}");
        }
    }

    #[test]
    fn t10s2b_r6_fix1_a_short_forwarded_value_is_invalid_and_k_is_bounded() {
        let store = Store::new(CAP, false, TOKEN);
        let mut values: Vec<Vec<u8>> = vec![b"short".to_vec()];
        values.extend((0..KNOWN_MAX).map(|i| format!("value-{i:04}-0123456789").into_bytes()));
        let refs: Vec<&[u8]> = values.iter().map(Vec::as_slice).collect();
        store.head(1, 0, HeadEnd::Complete(10), &refs);
        let inner = store.lock();
        assert_eq!(inner.known.len(), KNOWN_MAX);
        assert!(inner.known_overflow);
        let proof = prove(
            TOKEN,
            &inner,
            &BTreeMap::new(),
            [C2H, H2C, "journal", CALLS],
            [
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            ],
        );
        assert_eq!(proof.masked.invalid, 1);
        assert!(proof.masked.set_overflow);
    }

    #[test]
    fn t10s2b_r6_fix1_the_scan_finds_a_value_split_across_body_pieces_once() {
        let scan = Scan::new(vec![TOKEN.to_vec()]);
        scan.feed(1, Decoder::Body, 5, &TOKEN[..10]);
        scan.feed(1, Decoder::Body, 5, &TOKEN[10..]);
        scan.feed(1, Decoder::Body, 5, b"more");
        scan.feed(1, Decoder::Body, 6, &TOKEN[10..]);
        assert_eq!(scan.found().0, 1);
        scan.feed(1, Decoder::Query, 7, &[&b"a="[..], TOKEN].concat());
        let (count, hits) = scan.found();
        assert_eq!(count, 2);
        assert_eq!(hits[1].value()["in"], "query");
    }

    /// R-1502 (Amendment 5 C7.2): a journal line's base keys are the store's own: no field of its kind's object is one,
    /// whatever the object holds.
    #[test]
    fn t10s2b_r6b_fix1_no_field_overrides_a_base_key() {
        let fields = json!({"seq": 9, "mono_ns": 9, "kind": "other", "of": 9, "pid": 5});
        let line: Value =
            serde_json::from_str(&journal_line(3, 70, "registered", Some(2), fields.clone()))
                .unwrap();
        assert_eq!(
            line,
            json!({"seq": 3, "mono_ns": 70, "kind": "registered", "of": 2, "pid": 5})
        );
        // A line of no earlier line has no `of` whatever its object holds.
        let line: Value =
            serde_json::from_str(&journal_line(3, 70, "registered", None, fields)).unwrap();
        assert_eq!(
            line,
            json!({"seq": 3, "mono_ns": 70, "kind": "registered", "pid": 5})
        );
    }

    /// A dry replay that refuses: nothing is written after it.
    fn nothing() -> Replayed {
        let why = vec![Diag::new(Reason::NoEndRecord)];
        Replayed::Invalid(crate::proxy_replay::Invalid::refused("", 0, why))
    }

    /// The write-out's calls as its dry replay sees them (the end record last), of a producer whose capture files are
    /// `files`; nothing of it is kept.
    fn sealed_calls(store: &Store, files: &[(&str, &str)]) -> Vec<Value> {
        let dir = tempfile::Builder::new()
            .prefix("t10s2b-s-")
            .tempdir()
            .unwrap();
        let seen = RefCell::new(Vec::new());
        let output = Output {
            producer: None,
            files,
            calls: CALLS,
            report: None,
            statuses: [0, 1],
            complete: true,
            pause: None,
            dry: &|calls, _, _, _| {
                *seen.borrow_mut() = calls.to_vec();
                nothing()
            },
        };
        let line = |fields: Value| journal_line(9, 9, "exit", None, fields);
        let journal = dir.path().join("journal");
        write_out_as(&output, store, TOKEN, dir.path(), &journal, &line);
        let calls = seen.into_inner();
        calls
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice(l).unwrap())
            .collect()
    }

    /// The relay's records no whole run of the component tests reaches (tests/m4measure_sealed.rs `UNREACHED`), each with its
    /// exact key set, written out (C13.6): the row's name there (the thread, the kind, the result), its keys.
    const REACHED_HERE: [(&str, &str); 10] = [
        ("relay socket err", "c e g k ns r"),
        ("relay connect err", "c e g k ns r"),
        ("relay nonblock err", "c e g k ns r s"),
        ("relay poll err", "c e ec eh g k ns rc rh"),
        ("relay sleep", "c g k ns req"),
        ("relay read again", "c g k len ns r s"),
        ("relay read err", "c e g k len ns r s"),
        ("relay write again", "c g k len ns off r s"),
        ("relay write err", "c e g k len ns off r s"),
        ("relay shutdown err", "c e g k ns r s"),
    ];
    /// The ones nothing can trigger, with the reason.
    const UNTRIGGERED: [(&str, &str); 2] = [
        (
            "relay read intr",
            "both streams are non-blocking (`nonblock`): the kernel answers EAGAIN before it would sleep, so no signal \
             interrupts the read",
        ),
        (
            "relay write intr",
            "as the read: a write that cannot go on answers EAGAIN or its count, it never sleeps",
        ),
    ];
    const CHILD: &str = "T10S2B_WITHOUT_DESCRIPTORS";

    /// C9.1, C13.6 (R-1710): the records of the live Env's failures (no host socket, a host stream not connected, a full or
    /// an empty socket, a closed peer; without a free descriptor: no socket, a failed poll) are exactly their rows of the
    /// schema, each variant with its own key set; so is the end record of an empty capture and of one that overflowed.
    /// The descriptors' limit is the process's: that part runs in a child of this test, this same test.
    #[test]
    fn t10s2b_r6b_fix2_the_live_envs_failures_and_end_records_are_the_schemas() {
        use crate::schema::{Half, end_problem, record_problem};
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let (client, peer) = UnixStream::pair().unwrap();
        client.set_nonblocking(true).unwrap();
        let store = Arc::new(Store::new(CAP, false, TOKEN));
        let stop = Arc::new(AtomicBool::new(false));
        let absent = std::env::temp_dir().join("t10s2b-no-such-socket");
        let env = Live::new(7, Arc::clone(&store), stop, client, absent);
        let child = std::env::var_os(CHILD).is_some();
        if child {
            let limit = getrlimit(Resource::Nofile);
            let none = Rlimit {
                current: Some(0),
                ..limit
            };
            setrlimit(Resource::Nofile, none).unwrap();
            let failed = (env.socket(), env.poll(Some(PollFlags::IN), None));
            setrlimit(Resource::Nofile, limit).unwrap();
            assert!(failed.0.is_err() && failed.1.is_err(), "{failed:?}");
        } else {
            assert!(env.connect().is_err(), "no socket yet");
            env.socket().unwrap();
            assert!(env.connect().is_err(), "no such host socket");
            env.sleep(1);
            let mut buf = [0u8; 64];
            assert!(env.set_nonblocking(Side::Host).is_err());
            assert!(env.read(Side::Host, &mut buf).is_err());
            assert!(env.write(Side::Host, b"x").is_err());
            assert!(env.shutdown(Side::Host).is_err());
            assert_eq!(env.read(Side::Client, &mut buf).unwrap(), None);
            while env.write(Side::Client, &[0u8; 1 << 16]).unwrap() > 0 {}
            env.poll(None, None).unwrap();
            env.poll(Some(PollFlags::OUT), None).unwrap();
            drop(peer);
            assert!(env.write(Side::Client, b"x").is_err(), "the peer closed");
        }
        let recs = sealed_calls(&store, &[(C2H, "c2h"), (H2C, "h2c")]);
        let (end, calls) = recs.split_last().unwrap();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for r in calls {
            assert_eq!(record_problem(Half::Proxy, r), None, "{r}");
            let failed = r["r"].is_null() && !r["e"].is_null();
            let result = r["r"].as_str().or(failed.then_some("err"));
            let result = result.map_or_else(String::new, |r| format!(" {r}"));
            let name = format!("relay {}{result}", r["k"].as_str().unwrap());
            let mut keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            seen.insert(name, keys.join(" "));
        }
        let [alone, with] = [true, false].map(|limited| {
            let of_child = ["relay socket err", "relay poll err"];
            REACHED_HERE
                .iter()
                .filter(move |(name, _)| of_child.contains(name) == limited)
        });
        for (name, keys) in if child { alone } else { with } {
            assert_eq!(seen.get(*name).map(String::as_str), Some(*keys), "{name}");
        }
        assert!(
            UNTRIGGERED
                .iter()
                .all(|(name, _)| !seen.contains_key(*name))
        );
        assert_eq!(end_problem(Half::Proxy, end, false), None);
        if child {
            return;
        }
        let name = std::thread::current().name().unwrap().to_owned();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&status.stdout).into_owned();
        assert!(
            status.status.success() && said.contains("1 passed"),
            "{said}"
        );
        // Nothing recorded; then a capture over its cap, with a stream kept and one not.
        for (cap, overflow) in [(CAP, Value::Null), (90, json!(1))] {
            let store = Store::new(cap, cap != CAP, TOKEN);
            if cap != CAP {
                store.record_read(1, 0, ",\"s\":\"c\",\"len\":4,\"r\":\"n\"", b"1234");
                store.record_read(2, 1, ",\"s\":\"h\",\"len\":4,\"r\":\"n\"", b"1234");
            }
            for (half, files) in [
                (Half::Proxy, &[(C2H, "c2h"), (H2C, "h2c")][..]),
                (Half::Driver, &[("driver-pty.bin", "pty")][..]),
            ] {
                if half == Half::Driver && cap != CAP {
                    continue;
                }
                let recs = sealed_calls(&store, files);
                let end = recs.last().unwrap();
                assert_eq!(end_problem(half, end, false), None, "{end}");
                assert_eq!(end["overflow"], overflow);
            }
        }
    }

    /// C9.2-R (R-1601): the recount over a masked stream is the write-out's own count: complete heads (any case, an empty
    /// value), a cut head whose last line the cut left open, an unparsed head that holds the name, body bytes shaped like
    /// a header line outside every head.
    #[test]
    fn t10s2b_r6b_fix2_the_header_values_are_recounted_over_the_mask() {
        let first = b"GET / HTTP/1.1\r\nX-HoH-Token: 0123456789abcdef-1\r\nx-hoh-token:\r\n\r\n";
        let body = b"x-hoh-token: body\r\n";
        let cut = b"GET /2 HTTP/1.1\r\nx-hoh-token: 0123456789abcdef-1\r\nx-hoh-token: 0123";
        let mut stream = [&first[..], body, cut].concat();
        let at = (first.len() + body.len()) as u64;
        let heads = [(0, HeadEnd::Complete(first.len())), (at, HeadEnd::Partial)];
        let found = head_spans(&stream, &heads);
        assert_eq!((found.values.len(), found.unparsed.len()), (4, 0));
        for (a, b) in found.values.clone() {
            stream[a..b].fill(b'*');
        }
        assert_eq!(head_spans(&stream, &heads), found);
        let unparsed = [(0, HeadEnd::Unparsed), (at + 1000, HeadEnd::Partial)];
        let found = head_spans(&stream, &unparsed);
        assert_eq!(
            (found.values.len(), found.unparsed),
            (0, vec![(0, stream.len())])
        );
    }

    #[test]
    fn t10s2b_r6_a_short_or_unprintable_token_is_refused() {
        assert!(!token_ok(b"short"));
        assert!(!token_ok(b"0123456789abcde\x01"));
        assert!(token_ok(TOKEN));
    }

    /// The store of a producer that measured nothing: the proxy's lifecycle without a connection, the driver's stopped
    /// before its release.
    fn lifecycle(half: crate::schema::Half) -> Store {
        use crate::schema::Half;
        let cap = if half == Half::Proxy {
            CAP
        } else {
            crate::tui_env::CAP
        };
        let store = Store::new(cap, false, TOKEN);
        let begin = json!({"pid": 1, "start_time": 1, "boot_id": "b", "time_ns": "1", "capture": store.arm(),
                           "capture_cap": cap, "cap_option": false});
        store.line(None, "begin", None, begin);
        if half == Half::Proxy {
            store.line(None, "stop", None, json!({}));
            store.stop_store(&AtomicBool::new(false));
            store.line(None, "swap_back", None, json!({"restored": true}));
        } else {
            store.line(
                None,
                "plan",
                Some(0),
                json!({"bound_ns": 1, "settle_ns": 1}),
            );
            store.line(None, "stop", None, json!({"why": "SIGTERM"}));
            store.line(None, "hangup", Some(0), json!({"master_closed": true}));
        }
        store
    }

    /// The end of a producer's run over `store` in a directory of its own, with its own dry replay (proxy.rs, tui.rs
    /// `run`): (its exit status, the directory).
    fn ended(half: crate::schema::Half, store: &Store) -> (i32, tempfile::TempDir) {
        let dir = tempfile::Builder::new()
            .prefix("t10s2b-e-")
            .tempdir()
            .unwrap();
        let d = dir.path();
        let proxy = half == crate::schema::Half::Proxy;
        let journal = d.join(if proxy {
            JOURNAL
        } else {
            crate::tui_env::JOURNAL
        });
        let (out, exit) = append_line(store, &journal, "exit", |line| {
            let out = if proxy {
                let output = proxy_output(None, true, Some(REPLAY));
                write_out_as(&output, store, TOKEN, d, &journal, line)
            } else {
                let output = Output {
                    producer: Some("driver"),
                    files: &[(crate::tui_env::PTY, crate::tui_env::PTY_NAME)],
                    calls: crate::tui_env::CALLS,
                    report: None,
                    statuses: [0, 1],
                    complete: true,
                    pause: None,
                    dry: &|calls, files, live, scan| {
                        crate::tui_replay::dry(calls, &files[0], b"[]", live, scan)
                    },
                };
                write_out_as(&output, store, TOKEN, d, &journal, line)
            };
            let exit = out.exit.clone();
            (out, exit)
        });
        let (name, report) = if proxy {
            (PROXY_INVALID, Some(REPLAY))
        } else {
            (DRIVER_INVALID, None)
        };
        (unsealed(d, name, report, &out, &exit, TOKEN), dir)
    }

    fn files_of(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| file_name(&e.unwrap().path()))
            .collect();
        out.sort();
        out
    }

    /// R-1701 (C11.1, C11.2): a producer whose dry replay is INVALID writes its INVALID artifact only, `<producer>-invalid.json`:
    /// no journal, no capture, no call record, no report; the artifact holds no string of the records (the store's own
    /// undeclared record is the failure). Both producers, each with its own dry replay; without that record each run is
    /// whole.
    #[test]
    fn t10s2b_r6b_fix3_r1701_an_invalid_dry_replay_writes_its_diagnostics_only() {
        use crate::schema::Half;
        let mut wrong = Vec::new();
        for (half, invalid, whole) in [
            (
                Half::Proxy,
                PROXY_INVALID,
                &[CALLS, C2H, H2C, JOURNAL, REPLAY][..],
            ),
            (
                Half::Driver,
                DRIVER_INVALID,
                &[
                    crate::tui_env::CALLS,
                    crate::tui_env::PTY,
                    crate::tui_env::JOURNAL,
                ],
            ),
        ] {
            let (status, dir) = ended(half, &lifecycle(half));
            let mut want: Vec<&str> = whole.to_vec();
            want.sort_unstable();
            assert_eq!(
                (status, files_of(dir.path())),
                (0, want.iter().map(|w| (*w).to_owned()).collect()),
                "{half:?}: the control"
            );
            let store = lifecycle(half);
            store.record(Some(0), "note", ",\"v\":\"t10s2b-a-sealed-string\"");
            let (status, dir) = ended(half, &store);
            let left = files_of(dir.path());
            if status == 0 || left != [invalid] {
                let journal = whole
                    .iter()
                    .find(|n| n.ends_with(JOURNAL) || n.ends_with(crate::tui_env::JOURNAL));
                let lines = std::fs::read_to_string(dir.path().join(journal.unwrap()))
                    .unwrap_or_default()
                    .lines()
                    .count();
                wrong.push(format!(
                    "{half:?}: exit {status}, the files {left:?}, {lines} line(s) in the journal"
                ));
                continue;
            }
            let text = std::fs::read_to_string(dir.path().join(invalid)).unwrap();
            let artifact: Value = serde_json::from_str(&text).unwrap();
            let named = text.contains("sealed_record") && text.contains("dry_replay_invalid");
            if artifact["valid"] != json!(false)
                || artifact["status"] != json!(status)
                || !named
                || text.contains("t10s2b-a-sealed-string")
                || text.contains("mono_ns")
            {
                wrong.push(format!("{half:?}: {text}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// What a producer's dry replay is given: the calls with their end record, the capture files, the live journal.
    type Given = (Vec<u8>, [Vec<u8>; 2], Vec<u8>);

    fn given(half: crate::schema::Half, store: &Store) -> Given {
        let dir = tempfile::Builder::new()
            .prefix("t10s2b-g-")
            .tempdir()
            .unwrap();
        let seen = RefCell::new(None);
        let names: &[(&str, &str)] = if half == crate::schema::Half::Proxy {
            &[(C2H, "c2h"), (H2C, "h2c")]
        } else {
            &[(crate::tui_env::PTY, crate::tui_env::PTY_NAME)]
        };
        let output = Output {
            producer: None,
            files: names,
            calls: CALLS,
            report: None,
            statuses: [0, 1],
            complete: true,
            pause: None,
            dry: &|calls, files, live, scan| {
                *seen.borrow_mut() = Some((calls.to_vec(), files.clone(), live.to_vec()));
                replayed(half, calls, files, live, scan)
            },
        };
        let line = |fields: Value| journal_line(9, 9, "exit", None, fields);
        write_out_as(
            &output,
            store,
            TOKEN,
            dir.path(),
            &dir.path().join("journal"),
            &line,
        );
        seen.into_inner().unwrap()
    }

    /// The half's own dry replay.
    fn replayed(
        half: crate::schema::Half,
        calls: &[u8],
        files: &[Vec<u8>; 2],
        live: &[u8],
        scan: &Scan,
    ) -> Replayed {
        if half == crate::schema::Half::Proxy {
            crate::proxy_replay::dry(calls, &files[0], &files[1], live, scan)
        } else {
            crate::tui_replay::dry(calls, &files[0], b"[]", live, scan)
        }
    }

    fn is_valid(r: &Replayed) -> bool {
        matches!(r, Replayed::Valid(_))
    }

    /// R-1706 (C13.4): the digests of the capture files are re-derived wherever the bytes are there: the dry replay of both
    /// producers refuses an end record whose digest of a stream is another, as the file replay does.
    #[test]
    fn t10s2b_r6b_fix3_r1706_the_dry_replay_checks_the_digests() {
        use crate::schema::Half;
        let mut wrong = Vec::new();
        for (half, streams) in [(Half::Proxy, &["c2h", "h2c"][..]), (Half::Driver, &["pty"])] {
            let (calls, files, live) = given(half, &lifecycle(half));
            let scan = || Scan::new(vec![TOKEN.to_vec()]);
            assert!(
                is_valid(&replayed(half, &calls, &files, &live, &scan())),
                "{half:?}: the control"
            );
            for stream in streams {
                let text = std::str::from_utf8(&calls).unwrap();
                let mut lines: Vec<Value> = text
                    .lines()
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect();
                lines.last_mut().unwrap()[*stream]["sha256"] = json!(sha256_hex(b"another"));
                let edited: String = lines.iter().map(|l| format!("{l}\n")).collect();
                if is_valid(&replayed(half, edited.as_bytes(), &files, &live, &scan())) {
                    wrong.push(format!(
                        "{half:?}: {stream}.sha256 of other bytes: the dry replay is valid"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
