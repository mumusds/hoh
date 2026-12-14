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
//! The write-out (B3, B8) runs after the relays ended and the names were exchanged back: every known token value
//! (the measured host's token read at start, and each distinct X-HoH-Token header value the client sent) is masked
//! in memory with `*` of the same length in every buffer (captures, call records, journal), and in the client's
//! stream each line starting with `x-hoh-token:` (any case) from after its colon to its line end or the stream's end;
//! an occurrence elsewhere is counted (`token_elsewhere`: INVALID, the masked files still written). Only then is the
//! first byte written. The token is held in memory only, to mask it.
//!
//! Record lines (`proxy-calls.jsonl`, one JSON object per call; `c` the connection, absent on the main thread):
//! `line` (jk: the journal kind, j: its seq), `stop` (pre: the clock before the load, r: its result; `ns` is read
//! after it), `stop_store` (main; pre: the clock before the store), `socket`, `connect`, `sleep` (req), `nonblock`
//! (s), `poll` (ec, eh: the events asked of the client and host, null when not polled; r: the count or e: errno; rc,
//! rh: revents), `read` (s, len; r: n|eof|again|intr|err, n and off: the connection stream's offset, or e),
//! `write` (s, off: the offered range's offset in its stream, len; r: n|again|intr|err, n or e), `shutdown` (s).
//! The last line is `end` (the write-out: per connection its streams' place in the capture files, the files' lengths
//! and sha256, the cap, the overflow, the token counts, the write-out's duration).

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

/// The proxy's capture cap (A1.4): calls, captured bytes and journal together.
pub const CAP: usize = 1 << 30;
/// The relay's poll tick (the live poll's timeout).
pub const TICK: rustix::time::Timespec = rustix::time::Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
/// The shortest token the producer measures with (B3).
pub const TOKEN_MIN: usize = 16;
pub const CALLS: &str = "proxy-calls.jsonl";
pub const C2H: &str = "proxy-c2h.bin";
pub const H2C: &str = "proxy-h2c.bin";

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
}

/// A journal line as live and replay both write it: seq, mono_ns, kind, of, the kind's fields (one JSON object).
pub fn journal_line(seq: u64, mono_ns: i64, kind: &str, of: Option<u64>, fields: Value) -> String {
    let mut line = serde_json::Map::new();
    line.insert("seq".into(), json!(seq));
    line.insert("mono_ns".into(), json!(mono_ns));
    line.insert("kind".into(), json!(kind));
    if let Some(of) = of {
        line.insert("of".into(), json!(of));
    }
    if let Value::Object(fields) = fields {
        line.extend(fields);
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

/// The in-memory capture (A1.4): call records, the journal and each connection's two read streams (client to host,
/// host to client), under one lock that also stamps (g: every call, j: every journal line; ns: CLOCK_MONOTONIC read
/// under the lock).
#[derive(Debug)]
pub struct Store {
    inner: Mutex<Inner>,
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
    pub fn new(cap: usize, cap_option: bool) -> Store {
        Store {
            inner: Mutex::new(Inner {
                cap,
                cap_option,
                ..Inner::default()
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// One call record of thread `conn` (None: the main thread) with its kind's fields `body` (`,"name":value...`):
    /// its stamp (g, ns).
    pub fn record(&self, conn: Option<u64>, kind: &str, body: &str) -> (u64, i64) {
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
    fn record_read(&self, conn: u64, dir: usize, body: &str, bytes: &[u8]) {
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

    /// One journal line: its (seq, mono_ns), stamped under the lock with its `line` record.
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
        let rec = rec_line(
            g,
            conn,
            ns,
            "line",
            &format!(",\"jk\":\"{kind}\",\"j\":{j}"),
        );
        inner.keep(g, &rec, Some(&text), None);
        (j, ns)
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
}

// ---- the replay Env -----------------------------------------------------------------------------------------------

/// One connection's recorded calls, returned in order after their kind and arguments matched the code's call.
#[derive(Debug)]
pub struct Replay<'a> {
    recs: Vec<&'a Value>,
    at: Cell<usize>,
    streams: [&'a [u8]; 2],
    read_at: Cell<[usize; 2]>,
    totals: Cell<Totals>,
    lines: RefCell<Vec<(u64, String)>>,
    divergence: RefCell<Option<String>>,
}

fn rec_g(r: &Value) -> String {
    r.get("g").map_or_else(|| "?".to_owned(), Value::to_string)
}

impl<'a> Replay<'a> {
    pub fn new(recs: Vec<&'a Value>, c2h: &'a [u8], h2c: &'a [u8]) -> Replay<'a> {
        Replay {
            recs,
            at: Cell::new(0),
            streams: [c2h, h2c],
            read_at: Cell::new([0, 0]),
            totals: Cell::new(Totals::default()),
            lines: RefCell::new(Vec::new()),
            divergence: RefCell::new(None),
        }
    }

    fn diverge(&self, why: String) {
        let mut d = self.divergence.borrow_mut();
        if d.is_none() {
            *d = Some(why);
        }
    }

    /// The next record when it is of `kind`; else the divergence (then every later call ends the section).
    fn take(&self, kind: &str) -> Option<&'a Value> {
        if self.divergence.borrow().is_some() {
            return None;
        }
        let i = self.at.get();
        let Some(r) = self.recs.get(i).copied() else {
            let last = i
                .checked_sub(1)
                .and_then(|p| self.recs.get(p))
                .map_or_else(|| "none".to_owned(), |r| rec_g(r));
            self.diverge(format!(
                "missing record: the code called {kind} after record g={last}"
            ));
            return None;
        };
        if r.get("k").and_then(Value::as_str) != Some(kind) {
            self.diverge(format!(
                "record g={}: {} recorded, the code called {kind}",
                rec_g(r),
                r.get("k").unwrap_or(&Value::Null)
            ));
            return None;
        }
        self.at.set(i + 1);
        Some(r)
    }

    /// The record's argument `name` equals the code's.
    fn arg(&self, r: &Value, name: &str, code: &Value) -> bool {
        let got = r.get(name).unwrap_or(&Value::Null);
        if got == code {
            return true;
        }
        self.diverge(format!(
            "record g={} ({}): {name} {got} recorded, the code's {code}",
            rec_g(r),
            r.get("k").unwrap_or(&Value::Null)
        ));
        false
    }

    fn errno(r: &Value) -> i32 {
        r.get("e")
            .and_then(Value::as_i64)
            .and_then(|e| i32::try_from(e).ok())
            .unwrap_or(-1)
    }

    fn unit(r: &Value) -> std::io::Result<()> {
        if r.get("r").and_then(Value::as_str) == Some("ok") {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(Replay::errno(r)))
        }
    }

    fn errno_unit(r: &Value) -> rustix::io::Result<()> {
        if r.get("r").and_then(Value::as_str) == Some("ok") {
            Ok(())
        } else {
            Err(rustix::io::Errno::from_raw_os_error(Replay::errno(r)))
        }
    }

    fn n(&self, r: &Value) -> Option<usize> {
        let n = r
            .get("n")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        if n.is_none() {
            self.diverge(format!("record g={}: no count", rec_g(r)));
        }
        n
    }

    /// (the journal lines the replay wrote as (seq, line), the divergence, the records not consumed).
    pub fn finish(self) -> (Vec<(u64, String)>, Option<String>, Vec<String>) {
        let at = self.at.get();
        let left: Vec<String> = self.recs[at.min(self.recs.len())..]
            .iter()
            .map(|r| format!("g={} ({})", rec_g(r), r.get("k").unwrap_or(&Value::Null)))
            .collect();
        (self.lines.into_inner(), self.divergence.into_inner(), left)
    }
}

impl Env for Replay<'_> {
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> u64 {
        let Some(r) = self.take("line") else {
            return 0;
        };
        if !self.arg(r, "jk", &json!(kind)) {
            return 0;
        }
        let (Some(j), Some(ns)) = (
            r.get("j").and_then(Value::as_u64),
            r.get("ns").and_then(Value::as_i64),
        ) else {
            self.diverge(format!("record g={}: a line without its stamp", rec_g(r)));
            return 0;
        };
        self.lines
            .borrow_mut()
            .push((j, journal_line(j, ns, kind, of, fields)));
        j
    }

    fn stop(&self) -> bool {
        self.take("stop")
            .is_none_or(|r| r.get("r") == Some(&Value::Bool(true)))
    }

    fn socket(&self) -> rustix::io::Result<()> {
        self.take("socket")
            .map_or(Err(rustix::io::Errno::IO), Replay::errno_unit)
    }

    fn connect(&self) -> rustix::io::Result<()> {
        self.take("connect")
            .map_or(Err(rustix::io::Errno::IO), Replay::errno_unit)
    }

    fn sleep(&self, ns: u64) {
        if let Some(r) = self.take("sleep") {
            self.arg(r, "req", &json!(ns));
        }
    }

    fn set_nonblocking(&self, side: Side) -> std::io::Result<()> {
        match self.take("nonblock") {
            Some(r) if self.arg(r, "s", &json!(side.tag())) => Replay::unit(r),
            _ => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        }
    }

    fn poll(
        &self,
        client: Option<PollFlags>,
        host: Option<PollFlags>,
    ) -> rustix::io::Result<(usize, PollFlags, PollFlags)> {
        let ask = |f: Option<PollFlags>| f.map_or(Value::Null, |f| json!(f.bits()));
        let Some(r) = self.take("poll") else {
            return Err(rustix::io::Errno::IO);
        };
        if !self.arg(r, "ec", &ask(client)) || !self.arg(r, "eh", &ask(host)) {
            return Err(rustix::io::Errno::IO);
        }
        if r.get("e").is_some() {
            return Err(rustix::io::Errno::from_raw_os_error(Replay::errno(r)));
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
            self.diverge(format!("record g={}: a poll without its count", rec_g(r)));
            return Err(rustix::io::Errno::IO);
        };
        Ok((n, bits("rc"), bits("rh")))
    }

    fn read(&self, side: Side, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let broken = || Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let Some(r) = self.take("read") else {
            return broken();
        };
        if !self.arg(r, "s", &json!(side.tag())) || !self.arg(r, "len", &json!(buf.len())) {
            return broken();
        }
        match r.get("r").and_then(Value::as_str) {
            Some("eof") => Ok(Some(0)),
            Some("again" | "intr") => Ok(None),
            Some("n") => {
                let dir = usize::from(side == Side::Host);
                let mut at = self.read_at.get();
                let Some(n) = self.n(r) else {
                    return broken();
                };
                if !self.arg(r, "off", &json!(at[dir])) {
                    return broken();
                }
                let Some(bytes) = self.streams[dir].get(at[dir]..at[dir] + n) else {
                    self.diverge(format!(
                        "record g={}: {n} byte(s) at {} beyond the capture ({} bytes)",
                        rec_g(r),
                        at[dir],
                        self.streams[dir].len()
                    ));
                    return broken();
                };
                if n == 0 || n > buf.len() {
                    self.diverge(format!("record g={}: a read of {n} byte(s)", rec_g(r)));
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
            _ => Err(std::io::Error::from_raw_os_error(Replay::errno(r))),
        }
    }

    fn write(&self, side: Side, bytes: &[u8]) -> std::io::Result<usize> {
        let broken = || Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let mut t = self.totals.get();
        let off = match side {
            Side::Client => t.client_written,
            Side::Host => t.host_written,
        };
        let Some(r) = self.take("write") else {
            return broken();
        };
        if !self.arg(r, "s", &json!(side.tag()))
            || !self.arg(r, "off", &json!(off))
            || !self.arg(r, "len", &json!(bytes.len()))
        {
            return broken();
        }
        match r.get("r").and_then(Value::as_str) {
            Some("n") => {
                let Some(n) = self.n(r) else {
                    return broken();
                };
                if n > bytes.len() {
                    self.diverge(format!(
                        "record g={}: {n} byte(s) accepted of {} offered",
                        rec_g(r),
                        bytes.len()
                    ));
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
            _ => Err(std::io::Error::from_raw_os_error(Replay::errno(r))),
        }
    }

    fn shutdown(&self, side: Side) -> std::io::Result<()> {
        match self.take("shutdown") {
            Some(r) if self.arg(r, "s", &json!(side.tag())) => Replay::unit(r),
            _ => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        }
    }

    fn totals(&self) -> Totals {
        self.totals.get()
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

/// Every occurrence of `needle` in `buf`, each overwritten with `*`: their count.
pub fn mask_all(buf: &mut [u8], needle: &[u8]) -> u64 {
    if needle.is_empty() || needle.len() > buf.len() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    while i + needle.len() <= buf.len() {
        if buf[i] == needle[0] && &buf[i..i + needle.len()] == needle {
            buf[i..i + needle.len()].fill(b'*');
            count += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

/// What the masking did: the known values, the header values masked, the occurrences elsewhere, the header values
/// not usable as a token (too short or not printable).
#[derive(Debug, Default, Clone, Copy)]
pub struct Masked {
    pub known: u64,
    pub header_values: u64,
    pub elsewhere: u64,
    pub invalid: u64,
}

/// B3's masking over the buffers the write-out writes, in memory, before any byte is written.
fn mask(token: &[u8], inner: &mut Inner) -> Masked {
    let mut m = Masked::default();
    let mut known: Vec<Vec<u8>> = vec![token.to_vec()];
    for streams in inner.streams.values_mut() {
        let c2h = &mut streams[0];
        for (from, to) in header_spans(c2h) {
            let value = c2h[from..to].trim_ascii();
            if !value.is_empty() {
                if token_ok(value) {
                    if !known.iter().any(|k| k.as_slice() == value) {
                        known.push(value.to_vec());
                    }
                } else {
                    m.invalid += 1;
                }
            }
            c2h[from..to].fill(b'*');
            m.header_values += 1;
        }
    }
    m.known = known.len() as u64;
    for value in &known {
        // The journal holds a value as a JSON string: its escaped form too.
        let escaped = serde_json::to_string(&String::from_utf8_lossy(value).into_owned())
            .map(|s| s.as_bytes()[1..s.len() - 1].to_vec())
            .unwrap_or_default();
        for streams in inner.streams.values_mut() {
            for s in streams.iter_mut() {
                m.elsewhere += mask_all(s, value);
            }
        }
        m.elsewhere += mask_all(&mut inner.journal, value);
        if escaped != *value {
            m.elsewhere += mask_all(&mut inner.journal, &escaped);
        }
        m.elsewhere += mask_all(&mut inner.calls, value);
    }
    m
}

/// The write-out's account (its `end` record holds it).
#[derive(Debug, Default)]
pub struct WriteOut {
    pub masked: Masked,
    pub overflow: bool,
    pub late: u64,
    pub errors: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The write-out (A1.4, B3, B8): the store's buffers taken, masked, then written: the capture files and the calls
/// (its `end` record last) under `dir`, the journal at `journal`. A test may pause after the first file written
/// (`pause`: a marker file created, then a sleep), to be killed there.
pub fn write_out(
    store: &Store,
    token: &[u8],
    dir: &Path,
    journal: &Path,
    pause: Option<&Path>,
) -> WriteOut {
    let started = parts::mono_ns();
    let mut inner = {
        let mut guard = store.lock();
        let taken = std::mem::take(&mut *guard);
        guard.closed = true;
        guard.g = taken.g;
        guard.j = taken.j;
        taken
    };
    let masked = mask(token, &mut inner);
    let mut out = WriteOut {
        masked,
        overflow: inner.overflow.is_some(),
        late: 0,
        errors: Vec::new(),
    };
    let mut files: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut index = Vec::new();
    for (conn, streams) in &inner.streams {
        let mut place = Vec::new();
        for (dir_i, s) in streams.iter().enumerate() {
            place.push(json!([files[dir_i].len(), s.len()]));
            files[dir_i].extend_from_slice(s);
        }
        index.push(json!({"c": conn, "c2h": place[0], "h2c": place[1]}));
    }
    let mut write = |path: &Path, bytes: &[u8]| {
        if let Err(e) = std::fs::write(path, bytes) {
            out.errors.push(format!("{}: {}", path.display(), e.kind()));
        }
    };
    write(&dir.join(C2H), &files[0]);
    if let Some(marker) = pause {
        let _ = std::fs::write(marker, b"{}");
        std::thread::sleep(Duration::from_secs(30));
    }
    write(&dir.join(H2C), &files[1]);
    write(journal, &inner.journal);
    let end = json!({
        "k": "end", "records": inner.g, "lines": inner.j, "cap": inner.cap, "cap_option": inner.cap_option,
        "overflow": inner.overflow, "conns": index,
        "c2h": {"len": files[0].len(), "sha256": sha256_hex(&files[0])},
        "h2c": {"len": files[1].len(), "sha256": sha256_hex(&files[1])},
        "token": {"known": masked.known, "header_values": masked.header_values, "elsewhere": masked.elsewhere,
                  "invalid": masked.invalid},
        "write_out_ns": parts::mono_ns() - started,
    });
    let mut calls = std::mem::take(&mut inner.calls);
    calls.extend_from_slice(end.to_string().as_bytes());
    calls.push(b'\n');
    write(&dir.join(CALLS), &calls);
    out.late = store.lock().late;
    out
}

/// The journal's last line, after the write-out: appended to `journal` with the store's next stamp.
pub fn append_line(
    store: &Store,
    journal: &Path,
    kind: &str,
    fields: Value,
) -> std::io::Result<()> {
    let (j, ns) = {
        let mut inner = store.lock();
        let j = inner.j;
        inner.j += 1;
        (j, parts::mono_ns())
    };
    let mut f = std::fs::OpenOptions::new().append(true).open(journal)?;
    writeln!(f, "{}", journal_line(j, ns, kind, None, fields))?;
    f.flush()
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

    #[test]
    fn t10s2b_r6_masking_keeps_lengths_and_counts_occurrences_elsewhere() {
        let mut inner = Inner::default();
        let mut c2h = b"POST /v1/commands HTTP/1.1\r\nx-hoh-token: ".to_vec();
        c2h.extend_from_slice(TOKEN);
        c2h.extend_from_slice(b"\r\nContent-Length: 40\r\n\r\n{\"text\":\"");
        c2h.extend_from_slice(TOKEN);
        c2h.extend_from_slice(b"\"}");
        let len = c2h.len();
        inner
            .streams
            .insert(1, [c2h, b"HTTP/1.1 200 OK\r\n\r\n".to_vec()]);
        inner.journal = b"{\"kind\":\"request\"}\n".to_vec();
        let m = mask(TOKEN, &mut inner);
        assert_eq!(
            (m.known, m.header_values, m.elsewhere, m.invalid),
            (1, 1, 1, 0)
        );
        let c2h = &inner.streams[&1][0];
        assert_eq!(c2h.len(), len);
        assert!(!c2h.windows(TOKEN.len()).any(|w| w == TOKEN));
        assert!(c2h.starts_with(b"POST /v1/commands HTTP/1.1\r\nx-hoh-token:*"));
    }

    #[test]
    fn t10s2b_r6_a_short_or_unprintable_token_is_refused() {
        assert!(!token_ok(b"short"));
        assert!(!token_ok(b"0123456789abcde\x01"));
        assert!(token_ok(TOKEN));
    }
}
