//! The release TUI driver's Env (DC-T10S2B-OBS r6 Amendment 1 A1.1 (b), A1.4; Amendment 2 B1, B2, B5a, B9): every
//! nondeterministic input or effect of the replayed section is one call of [`Env`]. The section is the driver's main
//! thread from the `release` line to the `hangup` line (`Section::run` in tui.rs and what it calls in tui.rs and
//! screen.rs) and its PTY reader thread (`reader` in tui.rs). Two implementations, both in this file:
//!
//! - [`Live`] makes the call and records it in the proxy's [`Store`] (proxy_env.rs; one store per producer): its kind,
//!   arguments, result or error and its own (`g`, `ns`) from the store's one locked stamp. Nothing is written to disk
//!   on the timed path. The reader thread's bytes go to the store's one capture stream; the bytes written to the PTY
//!   are not kept (B2): a write's record is its offset in the PTY-in stream, its length and its result, and the replay
//!   computes the bytes again from the plan and the code.
//! - [`Replay`] returns the recorded results after matching each call's kind and arguments; a mismatch, a missing or an
//!   unconsumed record is a DIVERGENCE naming the record (proxy_env.rs [`Cursor`]).
//!
//! Records (`driver-calls.jsonl`, one JSON object per call). `c` names the thread: absent, a lifecycle line of the main
//! thread outside the section (`line` with `t`, the line's exact bytes, C5.1); 0, the main thread in the section; 1, the
//! reader thread.
//! - the main thread (`c` 0): `start` (the state at the release, B9: j, the next journal seq; plan_len, plan_sha256;
//!   bound_ns, settle_ns, first_screen_ns; size; rx, master, slave: what the section owns), `clock` (its `ns` is the
//!   value read), `line` (jk, j), `term` (the signal flag; r), `plan` (the plan file read; plan_len, plan_sha256; r),
//!   `wait_file` (file, limit; r: ok with v, the file's object | signal | err with t), `write_file` (file, v; r: ok |
//!   err with t), `reader_start` (r), `spawn` (r: ok with pid | err with t), `tui` (pid; the published identity: r: ok
//!   with unit, start_time | err with t), `publish` (tui.json written; r), `recv` (pre, wait; r: chunk with i, its
//!   index | end with i | timeout | disconnected), `try_recv` (pre; r: the same with empty), `write` (off, len; r: n
//!   with n | again | intr | err with e), `winsize` (size, at: the PTY-out bytes parsed at the call; r), a detach's
//!   `arm` (who; r), `edge` (wait; r: edge with who, poll | timeout | err with t) and `leave` (limit; r: ok with exit,
//!   signal, start_time | timeout | err with t), `stop_store` (pre), `join` (r), `close` (r: the master's last descriptor
//!   closed).
//! - the reader thread (`c` 1): `stop` (pre, r), `poll` (ev; r: the count | err with e; rv: the revents), `read` (len;
//!   r: n with n, off | eof | again | intr | err with e), `clock` (the chunk's read time, or the end's), `send` (pre, i,
//!   at, then n: the chunk's length or end: true; r).
//!
//! The last record is the write-out's `end` (proxy_env.rs; its capture stream is `pty`).

use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::parts;
use crate::proxy_env::{
    self, Cursor, DRIVER_INVALID, PROXY_INVALID, Scan, Store, TICK, TOKEN_VERDICT, diverged, pretty,
};
use crate::proxy_replay::digest;
use crate::schema::{Diag, Key};
use crate::screen::Size;
use crate::tui::eight::{Link, child_end, poller_word};
use crate::tui::{Wait, read_identity, wait_json, winsize};

/// The driver's capture cap (A1.4): calls, PTY-out bytes and journal together.
pub const CAP: usize = 256 << 20;
pub const JOURNAL: &str = "driver.jsonl";
pub const CALLS: &str = "driver-calls.jsonl";
/// The PTY-out capture, and its name in the end record.
pub const PTY: &str = "driver-pty.bin";
pub const PTY_NAME: &str = "pty";
/// The plan the section reads, written before the release (a given plan's bytes, or the generated one's).
pub const PLAN: &str = "driver-plan.json";
/// The driver is ready (the PTY, the proxy); the TUI's identity; what the driver waits for: the orchestrator's release
/// and registration.
pub const READY: &str = "ready.json";
pub const TUI: &str = "tui.json";
pub const RELEASE: &str = "release";
pub const REGISTERED: &str = "tui-registered.json";
/// The orchestrator's word that it is this TUI's turn to be detached (tui/detach.rs).
pub const TURN: &str = "turn.json";
/// What the driver has its proxy write in D: its ready file, its journal, its two streams.
pub const PROXY_READY: &str = "proxy-ready.json";
pub const PROXY_STDOUT: &str = "proxy.stdout";
pub const PROXY_STDERR: &str = "proxy.stderr";

/// A name of [`PROTOCOL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Name {
    Exact(&'static str),
    /// `hold-<cols>x<rows>-<n>.<this>` ([`hold_file`]): a held input's file, the orchestrator's answers to it.
    Hold(&'static str),
    /// `burst-<cols>x<rows>.<this>` ([`burst_file`]): a size's event load, the orchestrator's answers to it.
    Burst(&'static str),
    /// The proxy's own file at the name the driver gives it (the proxy's ready file, its journal and its stderr): a proxy
    /// started without a driver has them beside its capture too, so they do not make a directory a driver's.
    Proxy(&'static str),
}

/// The driver's files in D (Amendment 6 C9.3, R-1602): ONE closed list of every name its code writes, has its proxy write
/// for it or waits for, used by each of those sites (tests/bundle/test_m4measure_protocol.py) and by the replay, which
/// takes a directory with any of them but the proxy's own three for a driver's run ([`protocol_file`]). Two producers may
/// name a constant alike: an entry is the constant of its own module, the proxy's under `proxy_env::`.
pub const PROTOCOL: &[Name] = &[
    // The replay's inputs.
    Name::Exact(PLAN),
    Name::Exact(PTY),
    Name::Exact(JOURNAL),
    Name::Exact(CALLS),
    // The protocol with the orchestrator.
    Name::Exact(READY),
    Name::Exact(RELEASE),
    Name::Exact(TUI),
    Name::Exact(REGISTERED),
    Name::Exact(TURN),
    Name::Hold("json"),
    Name::Hold("on"),
    Name::Hold("off"),
    Name::Burst("json"),
    Name::Burst("on"),
    Name::Burst("off"),
    // Its proxy's, at the names it gives it.
    Name::Exact(PROXY_STDOUT),
    Name::Proxy(proxy_env::JOURNAL),
    Name::Proxy(PROXY_READY),
    Name::Proxy(PROXY_STDERR),
    // Its verdicts.
    Name::Exact(TOKEN_VERDICT),
    Name::Exact(DRIVER_INVALID),
];

/// The refusal artifacts (Amendment 7 C12.3), one list: what a producer leaves when it refuses its own observation. The
/// observation is INVALID as a whole, whatever else the directory holds: the replay refuses both halves
/// (proxy_replay.rs `inputs`), every consumer the directory (tui_path.py `REFUSALS`, the same names:
/// tests/bundle/test_m4measure_consume.py).
pub const REFUSALS: [&str; 3] = [TOKEN_VERDICT, DRIVER_INVALID, PROXY_INVALID];

/// The hold file of the held input `k` (`<cols>x<rows>-<n>`) with the extension `ext` of [`Name::Hold`].
pub fn hold_file(k: &str, ext: &str) -> String {
    format!("hold-{k}.{ext}")
}

/// The file of `size`'s event load (scenario `t10-block`) with the extension `ext` of [`Name::Burst`]: the driver asks for
/// the load (`json`), the orchestrator writes when its first event was seen (`on`) and when its last one was (`off`).
pub fn burst_file(size: Size, ext: &str) -> String {
    format!("burst-{}.{ext}", size.name())
}

/// Whether `name` makes a directory a driver's run: one of the driver's files ([`PROTOCOL`], not the proxy's own), or the
/// sibling a write leaves when it is killed before its rename (`Store::write_proved`: the file's name with the extension
/// `tmp`; the orchestrator's `release` has no extension, its sibling is `release.tmp`).
pub fn protocol_file(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let sized = |size: &str| {
        size.split_once('x')
            .is_some_and(|(cols, rows)| number(cols) && number(rows))
    };
    let hold = |k: &str| {
        k.rsplit_once('-')
            .is_some_and(|(size, n)| number(n) && sized(size))
    };
    let listed = |name: &str| {
        PROTOCOL.iter().any(|known| match known {
            Name::Exact(n) => *n == name || Path::new(n).with_extension("tmp") == Path::new(name),
            Name::Hold(ext) => name
                .strip_prefix("hold-")
                .and_then(|rest| rest.strip_suffix(ext)?.strip_suffix('.'))
                .is_some_and(hold),
            Name::Burst(ext) => name
                .strip_prefix("burst-")
                .and_then(|rest| rest.strip_suffix(ext)?.strip_suffix('.'))
                .is_some_and(sized),
            Name::Proxy(_) => false,
        })
    };
    listed(name)
        || name
            .strip_suffix(".tmp")
            .is_some_and(|stem| listed(&format!("{stem}.json")))
}

/// The section's threads (the records' `c`).
pub const MAIN: u64 = 0;
pub const READER: u64 = 1;

/// The driver's decoders (Amendment 3 C1.3 (ii)), a closed list: the dry replay scans every value one yields for the
/// host token. Each call site carries a `C1.3 decoder` comment; the table in docs/m4-fixture-verification.md names the
/// same lines.
/// - `Text`: the printable bytes of the PTY output outside its escape sequences, one stream (tui.rs:1027,
///   `Section::decoded`; `Screen::text`).
/// - `Rows`: the screen's rows joined without a break, at every frame end and after every chunk (tui.rs:1030,
///   `Section::decoded`).
/// - `Json`: the strings of a file the section waited for (the registration, the hold files: tui.rs:893,
///   `Section::wait_file`).
/// - `Journal`: the strings of the journal lines the replay publishes (tui_replay.rs:332, `replay_buffers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoder {
    Text,
    Rows,
    Json,
    Journal,
}

impl Decoder {
    pub fn tag(self) -> &'static str {
        match self {
            Decoder::Text => "pty text",
            Decoder::Rows => "screen rows",
            Decoder::Json => "json",
            Decoder::Journal => "journal strings",
        }
    }
}

/// The `registered` line's fields (schema.rs `LINES`) from the registration file's object, the only line fields another
/// process wrote: exactly `unit` (a string), `pid` and
/// `start_time` (integers from 0); any other object (another key, a base key, a missing one, another type) gives none.
pub fn registration(object: &Value) -> Option<Value> {
    let map = object.as_object().filter(|m| m.len() == 3)?;
    Some(json!({
        "unit": map.get("unit")?.as_str()?,
        "pid": map.get("pid")?.as_u64()?,
        "start_time": map.get("start_time")?.as_u64()?,
    }))
}

/// What the reader hands the main thread: a chunk with its read time, or the end with its time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chunk {
    Bytes(i64, Vec<u8>),
    End(i64),
}

/// A channel receive's result: `Nothing`: the timeout, or an empty channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recv {
    Chunk(Chunk),
    Nothing,
    Disconnected,
}

/// How the TUI ended, of the process still there to be reaped: its exit code or its signal, and its start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub start_time: u64,
}

/// The section's starting state at the release (B9): the plan file by digest, the options, the first size. (The log's
/// seq and the ownership of the receiver and the PTY's two ends are in the same record.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub plan_len: u64,
    pub plan_sha256: String,
    pub bound_ns: i64,
    pub settle_ns: i64,
    pub first_screen_ns: i64,
    pub size: Size,
}

impl Start {
    fn fields(&self) -> String {
        format!(
            ",\"plan_len\":{},\"plan_sha256\":\"{}\",\"bound_ns\":{},\"settle_ns\":{},\"first_screen_ns\":{},\
             \"size\":\"{}\"",
            self.plan_len,
            self.plan_sha256,
            self.bound_ns,
            self.settle_ns,
            self.first_screen_ns,
            self.size.name()
        )
    }

    fn of(r: &Value) -> Option<Start> {
        Some(Start {
            plan_len: r["plan_len"].as_u64()?,
            plan_sha256: r["plan_sha256"].as_str()?.to_owned(),
            bound_ns: r["bound_ns"].as_i64()?,
            settle_ns: r["settle_ns"].as_i64()?,
            first_screen_ns: r["first_screen_ns"].as_i64()?,
            size: Size::parse(r["size"].as_str()?).ok()?,
        })
    }
}

/// The driver's calls. The reader thread makes `stop`, `poll`, `read`, `clock` and `send`; the main thread the others
/// and `clock`.
pub trait Env {
    /// The starting state (the section's first call).
    fn start(&self) -> Option<Start>;
    /// CLOCK_MONOTONIC: the record's own stamp.
    fn clock(&self) -> i64;
    /// One journal line: its (seq, mono_ns).
    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> (u64, i64);
    /// The signal flag.
    fn term(&self) -> bool;
    /// The plan file's bytes.
    fn read_plan(&self) -> Result<Vec<u8>, String>;
    /// D/`file`'s JSON value once it parses, within `limit_ns` (a raised signal flag ends the wait).
    fn wait_file(&self, file: &str, limit_ns: i64) -> Result<Value, Wait>;
    fn write_file(&self, file: &str, value: &Value) -> Result<(), String>;
    fn start_reader(&self) -> Result<(), String>;
    /// The TUI's spawn: its pid.
    fn spawn_tui(&self) -> Result<u32, String>;
    /// The TUI's identity read back (tui.json's object, kept for [`Env::publish`]): its unit and start time.
    fn tui_identity(&self, pid: u32) -> Result<(String, u64), String>;
    fn publish(&self) -> Result<(), String>;
    /// A receive of at most `wait_ns`.
    fn recv(&self, wait_ns: i64) -> Recv;
    fn try_recv(&self) -> Recv;
    /// One write of the PTY-in stream's next bytes.
    fn write(&self, bytes: &[u8]) -> rustix::io::Result<usize>;
    /// A detach (tui/detach.rs): the lock poller asked for its word on a hold, for the TUI `who`.
    fn arm(&self, who: u32) -> Result<(), String>;
    /// The poller's word, waited for at most `wait_ns`: (the TUI it is for, the poll it was said at).
    fn edge(&self, wait_ns: i64) -> Result<Option<(u64, u64)>, String>;
    /// The TUI's own end, waited for at most `limit_ns` and left for the teardown to reap. None: it did not end.
    fn leave(&self, limit_ns: i64) -> Result<Option<Left>, String>;
    /// TIOCSWINSZ, with `parsed` PTY-out bytes parsed.
    fn set_winsize(&self, size: Size, parsed: u64) -> rustix::io::Result<()>;
    /// The store of the reader's stop flag.
    fn stop_reader(&self);
    fn join_reader(&self);
    /// The receiver and the PTY dropped: whether the master's last descriptor closed.
    fn close(&self) -> bool;
    /// The reader's load of its stop flag.
    fn stop(&self) -> bool;
    fn poll(&self) -> rustix::io::Result<usize>;
    fn read(&self, buf: &mut [u8]) -> rustix::io::Result<usize>;
    /// The next chunk handed to the main thread: whether it was taken.
    fn send(&self, chunk: Chunk) -> bool;
    /// Whether the decoders' values are scanned (the dry replay only).
    fn scanning(&self) -> bool;
    /// A value a decoder yielded.
    fn decoded(&self, decoder: Decoder, of: u64, value: &[u8]);
}

// ---- the live Env -------------------------------------------------------------------------------------------------

/// The driver's PTY as the section uses it: the master (the reader shares it), and the slave's name for tui.json.
#[derive(Debug)]
pub struct Master {
    pub fd: Arc<OwnedFd>,
    pub path: PathBuf,
    pub rdev: u64,
}

/// A thread's live Env: the main thread's holds the PTY, the prepared TUI command, the channel and the reader; the
/// reader's only the master, its stop flag and the channel's sender.
#[derive(Debug)]
pub struct Live {
    thread: u64,
    store: Arc<Store>,
    dir: PathBuf,
    start: Option<Start>,
    unit: String,
    term: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    master: RefCell<Option<Master>>,
    /// The TUI's command: it holds the slave until the spawn (R-200: no slave of the driver's is open after it).
    command: RefCell<Option<Command>>,
    rx: RefCell<Option<mpsc::Receiver<(u64, Chunk)>>>,
    tx: Option<mpsc::Sender<(u64, Chunk)>>,
    reader: RefCell<Option<std::thread::JoinHandle<()>>>,
    child: RefCell<Option<Child>>,
    identity: RefCell<Option<Value>>,
    /// A detach's ends of the FIFOs to the lock poller.
    link: Option<Link>,
    /// The chunks sent (the reader's) and the PTY-in bytes written (the main thread's) so far.
    sent: Cell<u64>,
    written: Cell<u64>,
    /// Test builds only: a pause before a line of this kind is stamped, and before each write.
    #[cfg(test)]
    pub line_delay: RefCell<std::collections::BTreeMap<&'static str, Duration>>,
    #[cfg(test)]
    pub write_delay: Cell<Duration>,
}

fn unit(r: &rustix::io::Result<()>) -> String {
    match r {
        Ok(()) => ",\"r\":\"ok\"".to_owned(),
        Err(e) => format!(",\"r\":\"err\",\"e\":{}", e.raw_os_error()),
    }
}

fn text(e: &str) -> String {
    format!(",\"r\":\"err\",\"t\":{}", Value::from(e))
}

fn count(r: &rustix::io::Result<usize>) -> String {
    match r {
        Ok(n) => format!(",\"r\":\"n\",\"n\":{n}"),
        Err(rustix::io::Errno::AGAIN) => ",\"r\":\"again\"".to_owned(),
        Err(rustix::io::Errno::INTR) => ",\"r\":\"intr\"".to_owned(),
        Err(e) => format!(",\"r\":\"err\",\"e\":{}", e.raw_os_error()),
    }
}

impl Live {
    /// The main thread's Env from the release on: it owns the master and, with `command`, the slave.
    pub fn new(
        store: Arc<Store>,
        dir: &Path,
        start: Start,
        term: Arc<AtomicBool>,
        master: Master,
        command: Option<Command>,
        unit: String,
    ) -> Live {
        Live {
            thread: MAIN,
            store,
            dir: dir.to_path_buf(),
            start: Some(start),
            unit,
            term,
            stop: Arc::new(AtomicBool::new(false)),
            master: RefCell::new(Some(master)),
            command: RefCell::new(command),
            rx: RefCell::new(None),
            tx: None,
            reader: RefCell::new(None),
            child: RefCell::new(None),
            identity: RefCell::new(None),
            link: None,
            sent: Cell::new(0),
            written: Cell::new(0),
            #[cfg(test)]
            line_delay: RefCell::default(),
            #[cfg(test)]
            write_delay: Cell::new(Duration::ZERO),
        }
    }

    /// The reader thread's Env on the same master, stop flag and store.
    fn reader(&self, master: &Master, tx: mpsc::Sender<(u64, Chunk)>) -> Live {
        Live {
            thread: READER,
            store: Arc::clone(&self.store),
            dir: PathBuf::new(),
            start: None,
            unit: String::new(),
            term: Arc::clone(&self.term),
            stop: Arc::clone(&self.stop),
            master: RefCell::new(Some(Master {
                fd: Arc::clone(&master.fd),
                path: PathBuf::new(),
                rdev: 0,
            })),
            command: RefCell::new(None),
            rx: RefCell::new(None),
            tx: Some(tx),
            reader: RefCell::new(None),
            child: RefCell::new(None),
            identity: RefCell::new(None),
            link: None,
            sent: Cell::new(0),
            written: Cell::new(0),
            #[cfg(test)]
            line_delay: RefCell::default(),
            #[cfg(test)]
            write_delay: Cell::new(Duration::ZERO),
        }
    }

    /// With the FIFOs to the lock poller: a detach's.
    pub fn linked(mut self, link: Link) -> Live {
        self.link = Some(link);
        self
    }

    /// The TUI's child, for the teardown after the section.
    pub fn take_child(&self) -> Option<Child> {
        self.child.borrow_mut().take()
    }

    #[cfg(test)]
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Tests: the driver's receiver is this one (the test sends the chunks itself).
    #[cfg(test)]
    pub fn receive_from(&self, rx: Option<mpsc::Receiver<(u64, Chunk)>>) {
        *self.rx.borrow_mut() = rx;
    }

    #[cfg(test)]
    pub fn master(&self) -> Arc<OwnedFd> {
        Arc::clone(&self.master.borrow().as_ref().unwrap().fd)
    }

    #[cfg(test)]
    pub fn term_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.term)
    }

    fn rec(&self, kind: &str, body: &str) -> i64 {
        self.store.record(Some(self.thread), kind, body).1
    }

    /// A receive's record: its pre-time, its argument `head` and what it returned.
    fn received(
        &self,
        kind: &str,
        head: &str,
        nothing: &str,
        got: Result<(u64, Chunk), bool>,
    ) -> Recv {
        let (body, recv) = match got {
            Ok((i, chunk)) => {
                let r = match &chunk {
                    Chunk::Bytes(..) => "chunk",
                    Chunk::End(_) => "end",
                };
                (format!(",\"r\":\"{r}\",\"i\":{i}"), Recv::Chunk(chunk))
            }
            Err(true) => (",\"r\":\"disconnected\"".to_owned(), Recv::Disconnected),
            Err(false) => (format!(",\"r\":\"{nothing}\""), Recv::Nothing),
        };
        self.rec(kind, &format!("{head}{body}"));
        recv
    }

    fn with_master<T>(
        &self,
        f: impl FnOnce(&OwnedFd) -> rustix::io::Result<T>,
    ) -> rustix::io::Result<T> {
        match self.master.borrow().as_ref() {
            Some(m) => f(&m.fd),
            None => Err(rustix::io::Errno::BADF),
        }
    }
}

impl Env for Live {
    fn start(&self) -> Option<Start> {
        let start = self.start.clone()?;
        let j = self.store.next_line();
        self.rec(
            "start",
            &format!(
                ",\"j\":{j}{},\"rx\":{},\"master\":{},\"slave\":{}",
                start.fields(),
                self.rx.borrow().is_some(),
                self.master.borrow().is_some(),
                self.command.borrow().is_some()
            ),
        );
        Some(start)
    }

    fn clock(&self) -> i64 {
        self.rec("clock", "")
    }

    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> (u64, i64) {
        #[cfg(test)]
        if let Some(d) = self.line_delay.borrow().get(kind) {
            std::thread::sleep(*d);
        }
        self.store.line(Some(self.thread), kind, of, fields)
    }

    fn term(&self) -> bool {
        let r = self.term.load(Ordering::SeqCst);
        self.rec("term", &format!(",\"r\":{r}"));
        r
    }

    fn read_plan(&self) -> Result<Vec<u8>, String> {
        let r = std::fs::read(self.dir.join(PLAN)).map_err(|e| format!("{PLAN}: {e}"));
        let body = match &r {
            Ok(b) => format!(
                ",\"plan_len\":{},\"plan_sha256\":\"{}\",\"r\":\"ok\"",
                b.len(),
                digest(b)
            ),
            Err(e) => text(e),
        };
        self.rec("plan", &body);
        r
    }

    fn wait_file(&self, file: &str, limit_ns: i64) -> Result<Value, Wait> {
        let limit = Duration::from_nanos(limit_ns.unsigned_abs());
        let r = wait_json(&self.dir.join(file), limit, &self.term);
        let body = match &r {
            Ok(v) => format!(",\"r\":\"ok\",\"v\":{v}"),
            Err(Wait::Signal) => ",\"r\":\"signal\"".to_owned(),
            Err(Wait::Failed(e)) => text(e),
        };
        self.rec(
            "wait_file",
            &format!(",\"file\":{},\"limit\":{limit_ns}{body}", Value::from(file)),
        );
        r
    }

    fn write_file(&self, file: &str, value: &Value) -> Result<(), String> {
        let r = self
            .store
            .write_proved(&self.dir.join(file), &pretty(value));
        self.rec(
            "write_file",
            &format!(
                ",\"file\":{},\"v\":{value}{}",
                Value::from(file),
                r.as_ref()
                    .map_or_else(|e| text(e), |()| ",\"r\":\"ok\"".to_owned())
            ),
        );
        r
    }

    fn start_reader(&self) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let r = match self.master.borrow().as_ref() {
            None => Err("the master is closed".to_owned()),
            Some(master) => {
                let env = self.reader(master, tx);
                std::thread::Builder::new()
                    .name("pty-reader".into())
                    .spawn(move || crate::tui::reader(&env))
                    .map_err(|e| e.to_string())
            }
        };
        let r = r.map(|handle| {
            *self.reader.borrow_mut() = Some(handle);
            *self.rx.borrow_mut() = Some(rx);
        });
        self.rec(
            "reader_start",
            &r.as_ref()
                .map_or_else(|e| text(e), |()| ",\"r\":\"ok\"".to_owned()),
        );
        r
    }

    fn spawn_tui(&self) -> Result<u32, String> {
        let r = match self.command.borrow_mut().take() {
            None => Err("no TUI command".to_owned()),
            // The command is dropped after the spawn, and the driver's slave descriptors with it.
            Some(mut command) => command.spawn().map_err(|e| e.to_string()),
        };
        let r = r.map(|child| {
            let pid = child.id();
            *self.child.borrow_mut() = Some(child);
            pid
        });
        self.rec(
            "spawn",
            &r.as_ref()
                .map_or_else(|e| text(e), |pid| format!(",\"r\":\"ok\",\"pid\":{pid}")),
        );
        r
    }

    fn tui_identity(&self, pid: u32) -> Result<(String, u64), String> {
        let unit = format!("{}.scope", self.unit);
        let r = match self.master.borrow().as_ref() {
            None => Err("the master is closed".to_owned()),
            Some(m) => read_identity(pid, &unit, m).map_err(|e| e.to_string()),
        };
        let r = r.map(|(start, value)| {
            *self.identity.borrow_mut() = Some(value);
            (unit, start)
        });
        let body = r.as_ref().map_or_else(
            |e| text(e),
            |(unit, start)| {
                format!(
                    ",\"r\":\"ok\",\"unit\":{},\"start_time\":{start}",
                    Value::from(unit.as_str())
                )
            },
        );
        self.rec("tui", &format!(",\"pid\":{pid}{body}"));
        r
    }

    fn publish(&self) -> Result<(), String> {
        let r = match self.identity.borrow().as_ref() {
            None => Err("no TUI identity".to_owned()),
            Some(v) => self.store.write_proved(&self.dir.join(TUI), &pretty(v)),
        };
        self.rec(
            "publish",
            &r.as_ref()
                .map_or_else(|e| text(e), |()| ",\"r\":\"ok\"".to_owned()),
        );
        r
    }

    fn recv(&self, wait_ns: i64) -> Recv {
        let pre = parts::mono_ns();
        let got = match self.rx.borrow().as_ref() {
            None => Err(true),
            Some(rx) => rx
                .recv_timeout(Duration::from_nanos(wait_ns.unsigned_abs()))
                .map_err(|e| e == mpsc::RecvTimeoutError::Disconnected),
        };
        self.received(
            "recv",
            &format!(",\"pre\":{pre},\"wait\":{wait_ns}"),
            "timeout",
            got,
        )
    }

    fn try_recv(&self) -> Recv {
        let pre = parts::mono_ns();
        let got = match self.rx.borrow().as_ref() {
            None => Err(true),
            Some(rx) => rx
                .try_recv()
                .map_err(|e| e == mpsc::TryRecvError::Disconnected),
        };
        self.received("try_recv", &format!(",\"pre\":{pre}"), "empty", got)
    }

    fn write(&self, bytes: &[u8]) -> rustix::io::Result<usize> {
        #[cfg(test)]
        std::thread::sleep(self.write_delay.get());
        let off = self.written.get();
        let r = self.with_master(|fd| rustix::io::write(fd, bytes));
        if let Ok(n) = &r {
            self.written.set(off + *n as u64);
        }
        self.rec(
            "write",
            &format!(",\"off\":{off},\"len\":{}{}", bytes.len(), count(&r)),
        );
        r
    }

    fn arm(&self, who: u32) -> Result<(), String> {
        let word = format!("{who}\n");
        let r = match &self.link {
            None => Err("no lock poller".to_owned()),
            Some(link) => match rustix::io::write(&link.arm, word.as_bytes()) {
                Ok(n) if n == word.len() => Ok(()),
                Ok(_) => Err("the lock poller was not asked whole".to_owned()),
                Err(e) => Err(e.to_string()),
            },
        };
        self.rec(
            "arm",
            &format!(
                ",\"who\":{who}{}",
                r.as_ref()
                    .map_or_else(|e| text(e), |()| ",\"r\":\"ok\"".to_owned())
            ),
        );
        r
    }

    fn edge(&self, wait_ns: i64) -> Result<Option<(u64, u64)>, String> {
        let r = match &self.link {
            None => Err("no lock poller".to_owned()),
            Some(link) => poller_word(&link.edge, wait_ns),
        };
        let body = match &r {
            Ok(Some((who, poll))) => format!(",\"r\":\"edge\",\"who\":{who},\"poll\":{poll}"),
            Ok(None) => ",\"r\":\"timeout\"".to_owned(),
            Err(e) => text(e),
        };
        self.rec("edge", &format!(",\"wait\":{wait_ns}{body}"));
        r
    }

    fn leave(&self, limit_ns: i64) -> Result<Option<Left>, String> {
        let r = match self.child.borrow().as_ref() {
            None => Err("no TUI".to_owned()),
            Some(child) => child_end(child.id(), limit_ns),
        };
        let number = |n: Option<i32>| Value::from(n);
        let body = match &r {
            Ok(Some(left)) => format!(
                ",\"r\":\"ok\",\"exit\":{},\"signal\":{},\"start_time\":{}",
                number(left.exit),
                number(left.signal),
                left.start_time
            ),
            Ok(None) => ",\"r\":\"timeout\"".to_owned(),
            Err(e) => text(e),
        };
        self.rec("leave", &format!(",\"limit\":{limit_ns}{body}"));
        r
    }

    fn set_winsize(&self, size: Size, parsed: u64) -> rustix::io::Result<()> {
        let r = self.with_master(|fd| rustix::termios::tcsetwinsize(fd, winsize(size)));
        self.rec(
            "winsize",
            &format!(",\"size\":\"{}\",\"at\":{parsed}{}", size.name(), unit(&r)),
        );
        r
    }

    fn stop_reader(&self) {
        let pre = parts::mono_ns();
        self.stop.store(true, Ordering::SeqCst);
        self.rec("stop_store", &format!(",\"pre\":{pre}"));
    }

    fn join_reader(&self) {
        let reader = self.reader.borrow_mut().take();
        let r = match reader.map(std::thread::JoinHandle::join) {
            None => "none",
            Some(Ok(())) => "ok",
            Some(Err(_)) => "panic",
        };
        self.rec("join", &format!(",\"r\":\"{r}\""));
    }

    fn close(&self) -> bool {
        self.rx.borrow_mut().take();
        // The command holds the slave when the TUI was never spawned.
        self.command.borrow_mut().take();
        // The last reference: dropping it closes the master.
        let closed = self
            .master
            .borrow_mut()
            .take()
            .map(|m| Arc::try_unwrap(m.fd))
            .is_some_and(|m| m.is_ok());
        self.rec("close", &format!(",\"r\":{closed}"));
        closed
    }

    fn stop(&self) -> bool {
        let pre = parts::mono_ns();
        let r = self.stop.load(Ordering::SeqCst);
        self.rec("stop", &format!(",\"pre\":{pre},\"r\":{r}"));
        r
    }

    fn poll(&self) -> rustix::io::Result<usize> {
        let events = rustix::event::PollFlags::IN;
        let mut revents = 0;
        let r = self.with_master(|fd| {
            let mut fds = [rustix::event::PollFd::new(fd, events)];
            let r = rustix::event::poll(&mut fds, Some(&TICK));
            revents = fds[0].revents().bits();
            r
        });
        let body = match &r {
            Ok(n) => format!(",\"r\":{n}"),
            Err(e) => format!(",\"r\":\"err\",\"e\":{}", e.raw_os_error()),
        };
        self.rec(
            "poll",
            &format!(",\"ev\":{}{body},\"rv\":{revents}", events.bits()),
        );
        r
    }

    fn read(&self, buf: &mut [u8]) -> rustix::io::Result<usize> {
        let len = buf.len();
        let r = self.with_master(|fd| rustix::io::read(fd, &mut *buf));
        match &r {
            Ok(0) => {
                self.rec("read", &format!(",\"len\":{len},\"r\":\"eof\""));
            }
            // The store appends the bytes to the thread's stream and names their place (`n`, `off`).
            Ok(n) => self.store.record_read(
                self.thread,
                0,
                &format!(",\"len\":{len},\"r\":\"n\""),
                &buf[..*n],
            ),
            Err(_) => {
                self.rec("read", &format!(",\"len\":{len}{}", count(&r)));
            }
        }
        r
    }

    fn send(&self, chunk: Chunk) -> bool {
        let i = self.sent.get();
        self.sent.set(i + 1);
        let what = sent(&chunk);
        let pre = parts::mono_ns();
        let taken = self
            .tx
            .as_ref()
            .is_some_and(|tx| tx.send((i, chunk)).is_ok());
        self.rec(
            "send",
            &format!(
                ",\"pre\":{pre},\"i\":{i}{what},\"r\":\"{}\"",
                if taken { "ok" } else { "closed" }
            ),
        );
        taken
    }

    fn scanning(&self) -> bool {
        false
    }

    fn decoded(&self, _decoder: Decoder, _of: u64, _value: &[u8]) {}
}

/// A send's arguments: the chunk's read time and length, or the end and its time.
fn sent(chunk: &Chunk) -> String {
    match chunk {
        Chunk::Bytes(at, bytes) => format!(",\"at\":{at},\"n\":{}", bytes.len()),
        Chunk::End(at) => format!(",\"at\":{at},\"end\":true"),
    }
}

// ---- the replay Env -----------------------------------------------------------------------------------------------

/// What the replayed main thread consumed, in its order: a chunk of the reader's, a resize at a parsed offset (the
/// metamorphic check's recorded chunking, B6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Chunk(usize),
    Resize(Size, u64),
}

/// One thread's recorded calls, returned in order after their kind and arguments matched the code's call.
#[derive(Debug)]
pub struct Replay<'a> {
    calls: Cursor<'a>,
    scan: Option<&'a Scan>,
    /// The PTY-out capture (the reader's) and how much of it its reads returned.
    pty: &'a [u8],
    read_at: Cell<usize>,
    /// What the replayed reader sent.
    sent: RefCell<Vec<Chunk>>,
    /// The main thread's: the chunks the replayed reader sent, how many it received, the plan file's bytes.
    chunks: &'a [Chunk],
    plan: &'a [u8],
    events: RefCell<Vec<Event>>,
    received: Cell<usize>,
    written: Cell<u64>,
    reader_started: Cell<bool>,
}

/// What the replay of one thread left: its journal lines, its divergence, its unconsumed records, what the reader sent,
/// what the main thread consumed.
#[derive(Debug)]
pub struct Ran<'a> {
    pub lines: Vec<(u64, String)>,
    pub divergence: Option<Diag>,
    pub left: Vec<&'a Value>,
    pub sent: Vec<Chunk>,
    pub events: Vec<Event>,
}

impl<'a> Replay<'a> {
    /// The reader thread over its records and the PTY-out capture.
    pub fn reader(recs: Vec<&'a Value>, pty: &'a [u8]) -> Replay<'a> {
        Replay::new(recs, pty, &[], &[], None)
    }

    /// The main thread over its records, the chunks the replayed reader sent and the plan file's bytes.
    pub fn main(
        recs: Vec<&'a Value>,
        chunks: &'a [Chunk],
        plan: &'a [u8],
        scan: Option<&'a Scan>,
    ) -> Replay<'a> {
        Replay::new(recs, &[], chunks, plan, scan)
    }

    fn new(
        recs: Vec<&'a Value>,
        pty: &'a [u8],
        chunks: &'a [Chunk],
        plan: &'a [u8],
        scan: Option<&'a Scan>,
    ) -> Replay<'a> {
        Replay {
            calls: Cursor::new(recs),
            scan,
            pty,
            read_at: Cell::new(0),
            sent: RefCell::new(Vec::new()),
            chunks,
            plan,
            events: RefCell::new(Vec::new()),
            received: Cell::new(0),
            written: Cell::new(0),
            reader_started: Cell::new(false),
        }
    }

    pub fn finish(self) -> Ran<'a> {
        let (lines, divergence, left) = self.calls.finish();
        Ran {
            lines,
            divergence,
            left,
            sent: self.sent.into_inner(),
            events: self.events.into_inner(),
        }
    }

    /// The record's error text, or what the code sees after a divergence.
    fn why(r: Option<&Value>) -> String {
        r.and_then(|r| r["t"].as_str())
            .unwrap_or("the replay diverged")
            .to_owned()
    }

    fn ok(r: Option<&'a Value>) -> Result<&'a Value, String> {
        match r {
            Some(r) if r["r"] == "ok" => Ok(r),
            r => Err(Replay::why(r)),
        }
    }

    /// A field of an ok record, or the divergence.
    fn field<T>(&self, r: &Value, name: &str, v: Option<T>) -> Result<T, String> {
        v.ok_or_else(|| {
            self.calls
                .diverge(diverged(r, "not_usable").word(Key::Field, name));
            Replay::why(None)
        })
    }

    fn io(r: &Value) -> rustix::io::Errno {
        match r["r"].as_str() {
            Some("again") => rustix::io::Errno::AGAIN,
            Some("intr") => rustix::io::Errno::INTR,
            _ => Cursor::kernel_errno(r),
        }
    }

    /// A receive's result: the reader's chunk `i`, the next one of its sends (the channel keeps their order).
    fn received(&self, r: Option<&Value>, nothing: &str) -> Recv {
        let Some(r) = r else {
            return Recv::Disconnected;
        };
        let end = match r["r"].as_str() {
            Some("chunk") => false,
            Some("end") => true,
            Some("disconnected") => return Recv::Disconnected,
            Some(n) if n == nothing => return Recv::Nothing,
            _ => {
                self.calls.diverge(diverged(r, "no_such_result"));
                return Recv::Disconnected;
            }
        };
        let i = self.received.get();
        if !self.calls.arg(r, "i", &json!(i)) {
            return Recv::Disconnected;
        }
        match self.chunks.get(i) {
            Some(chunk) if matches!(chunk, Chunk::End(_)) == end => {
                self.received.set(i + 1);
                if !end {
                    self.events.borrow_mut().push(Event::Chunk(i));
                }
                Recv::Chunk(chunk.clone())
            }
            // The reader's send `i` is none, or its end for a chunk, or a chunk for its end.
            _ => {
                self.calls
                    .diverge(diverged(r, "another_send").index(Key::Count, i));
                Recv::Disconnected
            }
        }
    }
}

impl Env for Replay<'_> {
    fn start(&self) -> Option<Start> {
        let r = self.calls.take("start")?;
        // The section starts with both ends of the PTY (the slave in the TUI's command) and no receiver.
        for (name, owned) in [("rx", false), ("master", true), ("slave", true)] {
            if !self.calls.arg(r, name, &json!(owned)) {
                return None;
            }
        }
        self.field(r, "starting state", Start::of(r)).ok()
    }

    fn clock(&self) -> i64 {
        self.calls
            .take("clock")
            .and_then(|r| r["ns"].as_i64())
            .unwrap_or(i64::MAX)
    }

    fn line(&self, kind: &str, of: Option<u64>, fields: Value) -> (u64, i64) {
        self.calls.line(kind, of, fields).unwrap_or((0, 0))
    }

    fn term(&self) -> bool {
        self.calls.take("term").is_none_or(|r| r["r"] == true)
    }

    fn read_plan(&self) -> Result<Vec<u8>, String> {
        let r = Replay::ok(self.calls.take("plan"))?;
        for (name, v) in [
            ("plan_len", json!(self.plan.len())),
            ("plan_sha256", json!(digest(self.plan))),
        ] {
            if !self.calls.arg(r, name, &v) {
                return Err(Replay::why(None));
            }
        }
        Ok(self.plan.to_vec())
    }

    fn wait_file(&self, file: &str, limit_ns: i64) -> Result<Value, Wait> {
        let Some(r) = self.calls.take("wait_file") else {
            return Err(Wait::Signal);
        };
        if !(self.calls.arg(r, "file", &json!(file))
            && self.calls.arg(r, "limit", &json!(limit_ns)))
        {
            return Err(Wait::Signal);
        }
        match r["r"].as_str() {
            Some("ok") => Ok(r["v"].clone()),
            Some("signal") => Err(Wait::Signal),
            _ => Err(Wait::Failed(Replay::why(Some(r)))),
        }
    }

    fn write_file(&self, file: &str, value: &Value) -> Result<(), String> {
        let r = self.calls.take("write_file");
        if let Some(r) = r
            && !(self.calls.arg(r, "file", &json!(file)) && self.calls.arg(r, "v", value))
        {
            return Err(Replay::why(None));
        }
        Replay::ok(r).map(|_| ())
    }

    fn start_reader(&self) -> Result<(), String> {
        let started = Replay::ok(self.calls.take("reader_start")).map(|_| ());
        self.reader_started.set(started.is_ok());
        started
    }

    fn spawn_tui(&self) -> Result<u32, String> {
        let r = Replay::ok(self.calls.take("spawn"))?;
        let pid = r["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
        self.field(r, "pid", pid)
    }

    fn tui_identity(&self, pid: u32) -> Result<(String, u64), String> {
        let r = self.calls.take("tui");
        if let Some(r) = r
            && !self.calls.arg(r, "pid", &json!(pid))
        {
            return Err(Replay::why(None));
        }
        let r = Replay::ok(r)?;
        let id = r["unit"].as_str().zip(r["start_time"].as_u64());
        self.field(r, "identity", id.map(|(u, s)| (u.to_owned(), s)))
    }

    fn publish(&self) -> Result<(), String> {
        Replay::ok(self.calls.take("publish")).map(|_| ())
    }

    fn recv(&self, wait_ns: i64) -> Recv {
        let r = self
            .calls
            .take("recv")
            .filter(|r| self.calls.arg(r, "wait", &json!(wait_ns)));
        self.received(r, "timeout")
    }

    fn try_recv(&self) -> Recv {
        self.received(self.calls.take("try_recv"), "empty")
    }

    fn write(&self, bytes: &[u8]) -> rustix::io::Result<usize> {
        let off = self.written.get();
        let Some(r) = self.calls.take("write") else {
            return Err(rustix::io::Errno::IO);
        };
        if !(self.calls.arg(r, "off", &json!(off)) && self.calls.arg(r, "len", &json!(bytes.len())))
        {
            return Err(rustix::io::Errno::IO);
        }
        if r["r"] != "n" {
            return Err(Replay::io(r));
        }
        match self.calls.n(r) {
            Some(n) if n <= bytes.len() => {
                self.written.set(off + n as u64);
                Ok(n)
            }
            _ => {
                self.calls
                    .diverge(diverged(r, "accepted_size").index(Key::Length, bytes.len()));
                Err(rustix::io::Errno::IO)
            }
        }
    }

    fn arm(&self, who: u32) -> Result<(), String> {
        let r = self.calls.take("arm");
        if let Some(r) = r
            && !self.calls.arg(r, "who", &json!(who))
        {
            return Err(Replay::why(None));
        }
        Replay::ok(r).map(|_| ())
    }

    fn edge(&self, wait_ns: i64) -> Result<Option<(u64, u64)>, String> {
        let r = self
            .calls
            .take("edge")
            .filter(|r| self.calls.arg(r, "wait", &json!(wait_ns)));
        match r {
            Some(r) if r["r"] == "timeout" => Ok(None),
            Some(r) if r["r"] == "edge" => {
                let word = r["who"].as_u64().zip(r["poll"].as_u64());
                self.field(r, "poll", word).map(Some)
            }
            r => Err(Replay::why(r)),
        }
    }

    fn leave(&self, limit_ns: i64) -> Result<Option<Left>, String> {
        let r = self
            .calls
            .take("leave")
            .filter(|r| self.calls.arg(r, "limit", &json!(limit_ns)));
        if r.is_some_and(|r| r["r"] == "timeout") {
            return Ok(None);
        }
        let r = Replay::ok(r)?;
        let number = |name: &str| r[name].as_i64().and_then(|n| i32::try_from(n).ok());
        let start_time = self.field(r, "start_time", r["start_time"].as_u64())?;
        Ok(Some(Left {
            exit: number("exit"),
            signal: number("signal"),
            start_time,
        }))
    }

    fn set_winsize(&self, size: Size, parsed: u64) -> rustix::io::Result<()> {
        let Some(r) = self.calls.take("winsize") else {
            return Err(rustix::io::Errno::IO);
        };
        if !(self.calls.arg(r, "size", &json!(size.name()))
            && self.calls.arg(r, "at", &json!(parsed)))
        {
            return Err(rustix::io::Errno::IO);
        }
        self.events.borrow_mut().push(Event::Resize(size, parsed));
        Cursor::errno_unit(r)
    }

    fn stop_reader(&self) {
        self.calls.take("stop_store");
    }

    fn join_reader(&self) {
        // A reader that panicked sent no end: nothing it left is evidence. None: it was never started.
        let r = if self.reader_started.get() {
            "ok"
        } else {
            "none"
        };
        if let Some(join) = self.calls.take("join") {
            self.calls.arg(join, "r", &json!(r));
        }
    }

    fn close(&self) -> bool {
        self.calls.take("close").is_some_and(|r| r["r"] == true)
    }

    fn stop(&self) -> bool {
        self.calls.take("stop").is_none_or(|r| r["r"] == true)
    }

    fn poll(&self) -> rustix::io::Result<usize> {
        let Some(r) = self.calls.take("poll") else {
            return Err(rustix::io::Errno::IO);
        };
        if !self
            .calls
            .arg(r, "ev", &json!(rustix::event::PollFlags::IN.bits()))
        {
            return Err(rustix::io::Errno::IO);
        }
        match r["r"].as_u64().and_then(|n| usize::try_from(n).ok()) {
            // Its count is the descriptors with an event: schema.rs `out_of_bounds` (C13.3).
            Some(n) => Ok(n),
            None => Err(Replay::io(r)),
        }
    }

    fn read(&self, buf: &mut [u8]) -> rustix::io::Result<usize> {
        let Some(r) = self.calls.take("read") else {
            return Err(rustix::io::Errno::IO);
        };
        if !self.calls.arg(r, "len", &json!(buf.len())) {
            return Err(rustix::io::Errno::IO);
        }
        match r["r"].as_str() {
            Some("eof") => Ok(0),
            Some("n") => {
                let at = self.read_at.get();
                let n = self.calls.n(r).unwrap_or(0);
                let bytes = at.checked_add(n).and_then(|end| self.pty.get(at..end));
                match (bytes, buf.get_mut(..n)) {
                    (Some(bytes), Some(to)) if n > 0 && r["off"] == json!(at) => {
                        to.copy_from_slice(bytes);
                        self.read_at.set(at + n);
                        Ok(n)
                    }
                    _ => {
                        self.calls.diverge(
                            diverged(r, "beyond_capture")
                                .index(Key::Offset, at)
                                .index(Key::Length, self.pty.len()),
                        );
                        Err(rustix::io::Errno::IO)
                    }
                }
            }
            _ => Err(Replay::io(r)),
        }
    }

    fn send(&self, chunk: Chunk) -> bool {
        let Some(r) = self.calls.take("send") else {
            return false;
        };
        let i = self.sent.borrow().len();
        let args = match &chunk {
            Chunk::Bytes(at, b) => [("i", json!(i)), ("at", json!(at)), ("n", json!(b.len()))],
            Chunk::End(at) => [("i", json!(i)), ("at", json!(at)), ("end", json!(true))],
        };
        if !args.iter().all(|(name, v)| self.calls.arg(r, name, v)) {
            return false;
        }
        self.sent.borrow_mut().push(chunk);
        r["r"] == "ok"
    }

    fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    fn decoded(&self, decoder: Decoder, of: u64, value: &[u8]) {
        if let Some(scan) = self.scan {
            scan.feed_as(MAIN, decoder.tag(), decoder == Decoder::Text, of, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_env::{Output, journal_line, write_out_as};
    use crate::proxy_replay::{Invalid, Replayed};
    use crate::schema::{Half, Reason, end_problem, record_problem};
    use std::collections::BTreeMap;

    /// R-1602 (C9.3): the names of the driver's files, a hold file's exact pattern, the killed write's sibling; no other.
    #[test]
    fn t10s2b_r6b_fix2_a_protocol_file_is_a_listed_name() {
        for name in [
            PLAN,
            READY,
            TUI,
            RELEASE,
            "ready.tmp",
            "driver-plan.tmp",
            "hold-80x24-1.tmp",
            "release.tmp",
        ] {
            assert!(protocol_file(name), "{name}");
        }
        for ext in ["json", "on", "off"] {
            assert!(protocol_file(&hold_file("180x40-12", ext)), "{ext}");
            let size = Size::parse("180x40").unwrap();
            assert_eq!(burst_file(size, ext), format!("burst-180x40.{ext}"));
            assert!(protocol_file(&burst_file(size, ext)), "{ext}");
        }
        for name in [
            "",
            "replay.json",
            "proxy.jsonl",
            PROXY_READY,
            "proxy-ready.tmp",
            PROXY_STDERR,
            "release.json",
            "burst-.json",
            "burst-80x24-1.json",
            "burst-80x24.txt",
            "hold-.json",
            "hold-80x24.json",
            "hold-80x24-.json",
            "hold-x24-1.json",
            "hold-80x24-1json",
            "hold-80x24-1.txt",
            "a-hold-80x24-1.json",
            "other.tmp",
            ".tmp",
        ] {
            assert!(!protocol_file(name), "{name}");
        }
    }

    /// T10S3P3-R-102: a process ended by an exit code or by a signal, never by both or neither; a number no wait status has is
    /// refused and does not become the null beside it.
    #[test]
    fn t10s3a_the_end_of_a_tui_is_a_code_or_a_signal() {
        let ended = |exit: Value, signal: Value| {
            let rec = json!({"g": 9, "ns": 5, "c": 0, "k": "leave", "limit": 7, "r": "ok",
                "exit": exit, "signal": signal, "start_time": 9});
            record_problem(Half::Driver, &rec)
        };
        for (exit, signal) in [
            (json!(0), Value::Null),
            (json!(255), Value::Null),
            (Value::Null, json!(1)),
            (Value::Null, json!(64)),
        ] {
            assert!(
                ended(exit.clone(), signal.clone()).is_none(),
                "{exit} {signal}"
            );
        }
        for (exit, signal) in [
            (json!(0), json!(2_147_483_648_u64)),
            (json!(4_294_967_296_u64), Value::Null),
            (json!(256), Value::Null),
            (Value::Null, json!(65)),
            (Value::Null, json!(0)),
            (json!(0), json!(15)),
            (Value::Null, Value::Null),
        ] {
            assert!(
                ended(exit.clone(), signal.clone()).is_some(),
                "{exit} {signal}"
            );
        }
    }

    /// The driver's records no whole run of the component tests reaches, or only by a chunk's timing
    /// (tests/m4measure_driver.rs `UNREACHED`), each with its exact key set, written out (C13.6).
    const REACHED_HERE: [(&str, &str); 30] = [
        ("section plan err", "c g k ns r t"),
        ("section wait_file err", "c file g k limit ns r t"),
        ("section wait_file signal", "c file g k limit ns r"),
        ("section write_file err", "c file g k ns r t v"),
        ("section reader_start err", "c g k ns r t"),
        ("section spawn err", "c g k ns r t"),
        ("section tui err", "c g k ns pid r t"),
        ("section publish err", "c g k ns r t"),
        ("section recv disconnected", "c g k ns pre r wait"),
        ("section try_recv chunk", "c g i k ns pre r"),
        ("section try_recv disconnected", "c g k ns pre r"),
        ("section recv end", "c g i k ns pre r wait"),
        ("section try_recv end", "c g i k ns pre r"),
        ("section write again", "c g k len ns off r"),
        ("section write err", "c e g k len ns off r"),
        ("section winsize err", "at c e g k ns r size"),
        ("reader poll err", "c e ev g k ns r rv"),
        ("reader read eof", "c g k len ns r"),
        ("reader read again", "c g k len ns r"),
        ("reader read err", "c e g k len ns r"),
        ("reader send closed", "at c g i k n ns pre r"),
        ("reader send end closed", "at c end g i k ns pre r"),
        // A detach's, which no run of that file makes (S3-A R4).
        ("section arm ok", "c g k ns r who"),
        ("section arm err", "c g k ns r t who"),
        ("section edge edge", "c g k ns poll r wait who"),
        ("section edge timeout", "c g k ns r wait"),
        ("section edge err", "c g k ns r t wait"),
        (
            "section leave ok",
            "c exit g k limit ns r signal start_time",
        ),
        ("section leave timeout", "c g k limit ns r"),
        ("section leave err", "c g k limit ns r t"),
    ];
    /// The ones nothing can trigger, with the reason.
    const UNTRIGGERED: [(&str, &str); 2] = [
        (
            "section write intr",
            "the driver's signal handlers are installed with SA_RESTART (signal-hook): the kernel restarts the write",
        ),
        (
            "reader read intr",
            "the read follows a poll that found the master ready, and a signal's handler restarts it (SA_RESTART)",
        ),
    ];

    /// C9.1, C13.6 (R-1710): the records of the live Env's failures (no plan file, a wait that ends by its limit or by the
    /// signal, a file that cannot be written, no command, no identity, a channel without its other end, a PTY full,
    /// empty, at its end or closed) are exactly their rows of the schema, each variant with its own key set; so is the end
    /// record after them.
    #[test]
    fn t10s2b_r6b_fix2_the_drivers_live_failures_are_the_schemas() {
        let dir = tempfile::Builder::new()
            .prefix("t10s2b-l-")
            .tempdir()
            .unwrap();
        let size = Size::parse("80x24").unwrap();
        let start = Start {
            plan_len: 2,
            plan_sha256: digest(b"[]"),
            bound_ns: 1,
            settle_ns: 1,
            first_screen_ns: 1,
            size,
        };
        let (master, slave) = crate::tui::open_pty(size).unwrap();
        for fd in [&*master.fd, &slave] {
            let flags = rustix::fs::fcntl_getfl(fd).unwrap();
            rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK).unwrap();
        }
        let store = Arc::new(Store::new(CAP, false, b"synthetic-token-0123456789"));
        let term = Arc::new(AtomicBool::new(false));
        let unit = "t10s2b-l".to_owned();
        let mut live = Live::new(
            Arc::clone(&store),
            dir.path(),
            start,
            Arc::clone(&term),
            master,
            None,
            unit,
        );
        let mut buf = [0u8; 64];
        let is_err = |r: Result<(), String>, what: &str| assert!(r.is_err(), "{what}");
        // The reader's thread: its receiver gone, then the master closed.
        let (tx, rx) = mpsc::channel();
        let reader = live.reader(live.master.borrow().as_ref().unwrap(), tx);
        assert_eq!(reader.read(&mut buf), Err(rustix::io::Errno::AGAIN));
        // A PTY's master never reads its end as 0 bytes (it fails); the code takes one all the same.
        let null = std::fs::File::open("/dev/null").unwrap();
        let pty = reader.master.borrow_mut().replace(Master {
            fd: Arc::new(null.into()),
            path: PathBuf::new(),
            rdev: 0,
        });
        assert_eq!(reader.read(&mut buf), Ok(0));
        *reader.master.borrow_mut() = pty;
        drop(rx);
        assert!(!reader.send(Chunk::Bytes(1, vec![1])));
        assert!(!reader.send(Chunk::End(2)));
        reader.master.borrow_mut().take();
        assert!(reader.poll().is_err() && reader.read(&mut buf).is_err());
        // The main thread's.
        assert!(live.start().is_some());
        is_err(live.read_plan().map(|_| ()), "no plan file");
        assert!(live.wait_file("release", 1).is_err(), "the limit");
        term.store(true, Ordering::SeqCst);
        assert!(live.wait_file("release", 1).is_err(), "the signal");
        is_err(live.write_file("no/such.json", &json!({})), "no directory");
        is_err(live.spawn_tui().map(|_| ()), "no command");
        is_err(live.publish(), "no identity");
        assert_eq!(live.recv(1), Recv::Disconnected);
        assert_eq!(live.try_recv(), Recv::Disconnected);
        let (tx, rx) = mpsc::channel();
        *live.rx.borrow_mut() = Some(rx);
        for (i, chunk) in [Chunk::End(1), Chunk::End(1), Chunk::Bytes(1, vec![1])]
            .into_iter()
            .enumerate()
        {
            tx.send((i as u64, chunk)).unwrap();
        }
        assert_eq!(live.recv(1), Recv::Chunk(Chunk::End(1)));
        assert_eq!(live.try_recv(), Recv::Chunk(Chunk::End(1)));
        assert_eq!(live.try_recv(), Recv::Chunk(Chunk::Bytes(1, vec![1])));
        while live.write(&[b'x'; 1 << 12]).is_ok() {}
        // A detach's calls: no poller and no TUI, then a poller that is asked and answers and a TUI that is there and ends.
        is_err(live.arm(5), "no poller");
        is_err(live.edge(1).map(|_| ()), "no poller");
        is_err(live.leave(1).map(|_| ()), "no TUI");
        let fifos = ["arm", "edge"].map(|name| dir.path().join(name));
        let made = Command::new("mkfifo").args(&fifos).status().unwrap();
        assert!(made.success());
        let poller = Link::open(&fifos[0], &fifos[1]).unwrap();
        live.link = Some(Link::open(&fifos[0], &fifos[1]).unwrap());
        assert_eq!((live.arm(5), live.edge(1)), (Ok(()), Ok(None)));
        let n = rustix::io::read(&poller.arm, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"5\n");
        rustix::io::write(&poller.edge, b"5 77\n").unwrap();
        assert_eq!(live.edge(1), Ok(Some((5, 77))));
        for word in [b"5 77".as_slice(), b"5\n", b"5 77\n6 78\n"] {
            rustix::io::write(&poller.edge, word).unwrap();
            is_err(live.edge(1).map(|_| ()), "no whole word");
        }
        let sleep = Command::new("sleep").arg("60").spawn().unwrap();
        let (pid, start_time) = (sleep.id(), crate::tui::start_time(sleep.id()).unwrap());
        *live.child.borrow_mut() = Some(sleep);
        assert_eq!(live.leave(1), Ok(None));
        let own = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        rustix::process::kill_process(own, rustix::process::Signal::TERM).unwrap();
        let left = Left {
            exit: None,
            signal: Some(15),
            start_time,
        };
        assert_eq!(live.leave(10_000_000_000), Ok(Some(left)));
        let mut child = live.child.borrow_mut().take().unwrap();
        assert!(!child.wait().unwrap().success(), "still to be reaped");
        live.close();
        is_err(live.start_reader(), "the master closed");
        is_err(live.tui_identity(1).map(|_| ()), "the master closed");
        assert!(live.write(b"x").is_err() && live.set_winsize(size, 0).is_err());
        let seen = RefCell::new(Vec::new());
        let output = Output {
            producer: Some("driver"),
            files: &[(PTY, PTY_NAME)],
            calls: CALLS,
            report: None,
            statuses: [0, 1],
            complete: true,
            pause: None,
            dry: &|calls, _, _, _| {
                *seen.borrow_mut() = calls.to_vec();
                let why = vec![Diag::new(Reason::NoEndRecord)];
                Replayed::Invalid(Invalid::refused("", 0, why))
            },
        };
        let line = |fields: Value| journal_line(9, 9, "exit", None, fields);
        let journal = dir.path().join(JOURNAL);
        let token = b"synthetic-token-0123456789";
        write_out_as(&output, &store, token, dir.path(), &journal, &line);
        let calls = seen.into_inner();
        let recs: Vec<Value> = calls
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice(l).unwrap())
            .collect();
        let (end, recs) = recs.split_last().unwrap();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for r in recs {
            assert_eq!(record_problem(Half::Driver, r), None, "{r}");
            let thread = if r["c"] == MAIN { "section" } else { "reader" };
            let end = if r["end"].is_null() { "" } else { " end" };
            let name = format!(
                "{thread} {}{end} {}",
                r["k"].as_str().unwrap(),
                r["r"].as_str().unwrap_or("-")
            );
            let mut keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            seen.insert(name, keys.join(" "));
        }
        for (name, keys) in REACHED_HERE {
            assert_eq!(seen.get(name).map(String::as_str), Some(keys), "{name}");
        }
        assert!(
            UNTRIGGERED
                .iter()
                .all(|(name, _)| !seen.contains_key(*name))
        );
        assert_eq!(end_problem(Half::Driver, end, false), None);
    }
}
