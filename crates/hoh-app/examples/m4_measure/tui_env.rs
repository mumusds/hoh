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
//!   with n | again | intr | err with e), `winsize` (size, at: the PTY-out bytes parsed at the call; r), `stop_store`
//!   (pre), `join` (r), `close` (r: the master's last descriptor closed).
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
use crate::proxy_env::{Cursor, Scan, Store, TICK, pretty, rec_g};
use crate::proxy_replay::digest;
use crate::screen::Size;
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
/// The section's threads (the records' `c`).
pub const MAIN: u64 = 0;
pub const READER: u64 = 1;

/// The driver's decoders (Amendment 3 C1.3 (ii)), a closed list: the dry replay scans every value one yields for the
/// host token. Each call site carries a `C1.3 decoder` comment; the table in docs/m4-fixture-verification.md names the
/// same lines.
/// - `Text`: the printable bytes of the PTY output outside its escape sequences, one stream (tui.rs:937,
///   `Section::decoded`; `Screen::text`).
/// - `Rows`: the screen's rows joined without a break, at every frame end and after every chunk (tui.rs:940,
///   `Section::decoded`).
/// - `Json`: the strings of a file the section waited for (the registration, the hold files: tui.rs:804,
///   `Section::wait_file`).
/// - `Journal`: the strings of the journal lines the replay publishes (tui_replay.rs:349, `replay_buffers`).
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

/// The fields each line of the driver's journal may carry beside the base keys (Amendment 5 C7.2), by kind: a closed
/// list, each with the line of tui.rs that writes the kind (the first of two). A line is produced from the driver code's
/// own values; of a file another process wrote only the registration's three fields are one ([`registration`]).
pub const LINE_FIELDS: [(&str, &[&str], &str); 21] = [
    (
        "begin",
        &["pid", "start_time", "boot_id", "time_ns", "capture_cap"],
        "tui.rs:1370",
    ),
    ("plan", &["bound_ns", "settle_ns"], "tui.rs:1376"),
    ("proxy", &["pid", "start_time"], "tui.rs:1504"),
    ("release", &[], "tui.rs:776"),
    ("phase", &["size"], "tui.rs:815"),
    ("attach", &[], "tui.rs:884"),
    ("child", &["pid"], "tui.rs:888"),
    ("tui", &["unit", "pid", "start_time"], "tui.rs:897"),
    ("registered", &["unit", "pid", "start_time"], "tui.rs:796"),
    ("input", &["key", "expected", "single_line"], "tui.rs:1122"),
    ("out", &["read_ns", "offset"], "tui.rs:916"),
    ("frame", &["end", "size", "cursor", "editor"], "tui.rs:922"),
    ("outcome", &["status"], "tui.rs:834"),
    ("timeout", &[], "tui.rs:1141"),
    ("settle", &["outcome", "stable_mono_ns"], "tui.rs:1052"),
    ("check", &["ok"], "tui.rs:1078"),
    ("stop", &["why"], "tui.rs:763"),
    ("hangup", &["master_closed"], "tui.rs:1239"),
    ("tui_exit", &["exit", "signal", "killed"], "tui.rs:1530"),
    ("proxy_exit", &["exit", "signal", "killed"], "tui.rs:1541"),
    ("exit", &["status"], "tui.rs:1411"),
];

/// The `registered` line's fields from the registration file's object: exactly `unit` (a string), `pid` and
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
            sent: Cell::new(0),
            written: Cell::new(0),
            #[cfg(test)]
            line_delay: RefCell::default(),
            #[cfg(test)]
            write_delay: Cell::new(Duration::ZERO),
        }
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
            Some(v) => self
                .store
                .write_proved(&self.dir.join("tui.json"), &pretty(v)),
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
pub struct Replayed {
    pub lines: Vec<(u64, String)>,
    pub divergence: Option<String>,
    pub left: Vec<String>,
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

    pub fn finish(self) -> Replayed {
        let (lines, divergence, left) = self.calls.finish();
        Replayed {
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
                .diverge(format!("record g={}: no usable {name}", rec_g(r)));
            Replay::why(None)
        })
    }

    fn io(r: &Value) -> rustix::io::Errno {
        match r["r"].as_str() {
            Some("again") => rustix::io::Errno::AGAIN,
            Some("intr") => rustix::io::Errno::INTR,
            _ => rustix::io::Errno::from_raw_os_error(Cursor::errno(r)),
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
                self.calls.diverge(format!(
                    "record g={}: no such receive result {}",
                    rec_g(r),
                    r["r"]
                ));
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
            found => {
                self.calls.diverge(format!(
                    "record g={}: {} {i} received, the reader's send {i} is {}",
                    rec_g(r),
                    r["r"],
                    match found {
                        None => "none",
                        Some(Chunk::End(_)) => "its end",
                        Some(Chunk::Bytes(..)) => "a chunk",
                    }
                ));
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
                self.calls.diverge(format!(
                    "record g={}: {} byte(s) accepted of {}",
                    rec_g(r),
                    r["n"],
                    bytes.len()
                ));
                Err(rustix::io::Errno::IO)
            }
        }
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
                        self.calls.diverge(format!(
                            "record g={}: a read of {} byte(s) at offset {}: the capture holds {} and the reads \
                             before it took {at}",
                            rec_g(r),
                            r["n"],
                            r["off"],
                            self.pty.len()
                        ));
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
