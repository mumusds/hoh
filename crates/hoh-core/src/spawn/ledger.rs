//! The process's spawn ledger and its reaper (DC-FLAKE35, docs/adr/ADR-021.md decision 8d).
//!
//! Every start of the process goes through one lock and condition variable: the starts in flight (and those on the
//! process's main thread), the starts so far, the reapers waiting and their generation, whether the process is a
//! verified subreaper, and the current registrations (pid, start time, owner). A registration is a token ([`Registration`])
//! that travels with the duty to wait for its child and goes when the status is consumed or nobody will wait any more.
//!
//! The reaper takes only the adopted orphans of a subreaper: zombies on the main thread's `children` list that have no
//! registration, while no start is in flight on the main thread (a child of a running non-main thread is on that
//! thread's list, never the main thread's, until the thread exits: F3, G1). It waits for main-thread starts at most
//! [`REAPER_WAIT`], then skips; other threads' starts never wait for it, nor it for them (G2, G4).

use rustix::process::{Pid, WaitId, WaitIdOptions, getpid, pidfd_open, waitid};
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The environment variable whose value owns a start: an attempt's marker (`<project_id>/<attempt_id>`).
pub const OWNER_ENV: &str = "HOH_ATTEMPT_ID";

/// How long a reaper pass waits at most for the main thread's starts in flight before it skips (B).
pub const REAPER_WAIT: Duration = Duration::from_millis(100);

#[derive(Debug)]
struct Entry {
    token: u64,
    pid: u32,
    start: Option<u64>,
    owner: Option<String>,
}

#[derive(Debug)]
struct Book {
    in_flight: usize,
    in_flight_main: usize,
    starts: u64,
    reapers_waiting: usize,
    gate: u64,
    subreaper: bool,
    entries: Vec<Entry>,
    next_token: u64,
    pass_running: bool,
    passes_started: u64,
    passes_finished: u64,
}

impl Book {
    /// A start counted by [`begin`] is over (registered or not).
    fn finish(&mut self, main: bool) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if main {
            self.in_flight_main = self.in_flight_main.saturating_sub(1);
        }
    }
}

static BOOK: Mutex<Book> = Mutex::new(Book {
    in_flight: 0,
    in_flight_main: 0,
    starts: 0,
    reapers_waiting: 0,
    gate: 0,
    subreaper: false,
    entries: Vec::new(),
    next_token: 0,
    pass_running: false,
    passes_started: 0,
    passes_finished: 0,
});
static CHANGED: Condvar = Condvar::new();

/// The ledger, held (a panic while it was held leaves it as it was: every change to it is one step).
fn book() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the calling thread is the process's main thread (its tid is the pid): `/proc/thread-self` names
/// `<pid>/task/<tid>`. When that cannot be read the start counts as on the main thread, the side where a reaper waits
/// for it (at most [`REAPER_WAIT`]), never the side where it could take an unregistered child.
pub fn on_main_thread() -> bool {
    std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|link| {
            let text = link.to_str()?.to_owned();
            let (pid, tid) = text.split_once("/task/")?;
            Some(pid == tid)
        })
        .unwrap_or(true)
}

/// A start counted in flight: [`InFlight::register`] once the child is spawned; dropped otherwise (the spawn failed,
/// panicked or returned early: std's `spawn` has waited for a child whose exec failed), it only stops counting.
#[derive(Debug)]
pub struct InFlight {
    main: bool,
    done: bool,
}

/// Count a start in flight. On the main thread, while a reaper waits, it first waits for that one wait to end (the
/// generation to move): at most [`REAPER_WAIT`]. A start on another thread never waits.
pub fn begin() -> InFlight {
    let main = on_main_thread();
    let mut book = book();
    if main && book.reapers_waiting > 0 {
        let gate = book.gate;
        while book.gate == gate && book.reapers_waiting > 0 {
            book = CHANGED.wait(book).unwrap_or_else(PoisonError::into_inner);
        }
    }
    book.starts += 1;
    book.in_flight += 1;
    if main {
        book.in_flight_main += 1;
    }
    drop(book);
    hold::at(hold::Point::Counted);
    InFlight { main, done: false }
}

impl InFlight {
    /// The child `pid` was spawned by this start, with owner `owner`: registered (with its start time, read now: it is
    /// not reaped, so its pid is its own) in the same hold of the lock that stops counting it.
    pub fn register(mut self, pid: u32, owner: Option<String>) -> Registration {
        hold::at(hold::Point::Unregistered);
        let start = start_of(pid);
        let mut book = book();
        let token = book.next_token;
        book.next_token += 1;
        book.entries.push(Entry {
            token,
            pid,
            start,
            owner,
        });
        book.finish(self.main);
        self.done = true;
        drop(book);
        CHANGED.notify_all();
        Registration {
            token,
            _thread: None,
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if !self.done {
            book().finish(self.main);
            CHANGED.notify_all();
        }
    }
}

/// A child's registration: it goes with the duty to wait for the child and is dropped when its status is consumed, or
/// when nobody will wait for it any more. Dropped by its token, so a reused pid never removes another's.
#[derive(Debug)]
pub struct Registration {
    token: u64,
    /// The end of the thread the child has for its own, if it has one. Dropped after [`Registration::drop`] ran, so the
    /// entry is gone first; an unreaped child is the main thread's then, where the reaper looks.
    _thread: Option<Sender<()>>,
}

impl Registration {
    /// This registration, which keeps the thread that waits for the drop of `thread`.
    pub(super) fn keeps(mut self, thread: Sender<()>) -> Registration {
        self._thread = Some(thread);
        self
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let token = self.token;
        book().entries.retain(|e| e.token != token);
        CHANGED.notify_all();
    }
}

/// The owner of a start of `command`: the [`OWNER_ENV`] the child gets, set on `command`, removed from it (none), or
/// inherited from this process.
///
/// `Command::get_envs` does not show `Command::env_clear()` (DCF35I-204): after `env_clear()` alone the child gets no
/// [`OWNER_ENV`], yet this falls back to the one this process has. A start that clears the environment therefore also
/// names its owner on the command: `env_remove(OWNER_ENV)` for none, or `env(OWNER_ENV, ..)` for an Attempt's.
pub fn owner_of(command: &Command) -> Option<String> {
    for (key, value) in command.get_envs() {
        if key == OWNER_ENV {
            return value.map(|v| v.to_string_lossy().into_owned());
        }
    }
    std::env::var_os(OWNER_ENV).map(|v| v.to_string_lossy().into_owned())
}

/// A current registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub pid: u32,
    /// Its start time (clock ticks after boot) as read when it was spawned; `None` when it could not be read.
    pub start: Option<u64>,
    pub owner: Option<String>,
}

/// The current registrations.
pub fn registrations() -> Vec<Registered> {
    book()
        .entries
        .iter()
        .map(|e| Registered {
            pid: e.pid,
            start: e.start,
            owner: e.owner.clone(),
        })
        .collect()
}

/// Whether this process became a verified subreaper through [`become_subreaper`].
pub fn is_subreaper() -> bool {
    book().subreaper
}

/// Make this process a subreaper (`PR_SET_CHILD_SUBREAPER`), checked first: only while it has started nothing through
/// the ledger, has no start in flight, and no thread of it has a child (G5); all under the ledger's lock, so no
/// registered start comes between the check and the prctl. Then read back (a flag: 1, F1). Once set it stays: HoH
/// never clears it.
pub fn become_subreaper() -> io::Result<()> {
    let mut book = book();
    if book.subreaper {
        return Ok(());
    }
    if book.starts != 0 || book.in_flight != 0 {
        return Err(io::Error::other(
            "this process has started a process already",
        ));
    }
    if has_children()? {
        return Err(io::Error::other("this process has a child"));
    }
    rustix::process::set_child_subreaper(Some(Pid::INIT))?;
    if rustix::process::child_subreaper()? != Some(Pid::INIT) {
        return Err(io::Error::other(
            "PR_GET_CHILD_SUBREAPER did not read back 1",
        ));
    }
    book.subreaper = true;
    Ok(())
}

/// Whether any thread of this process has a child (`/proc/self/task/<tid>/children`); an error when that cannot be
/// read whole.
fn has_children() -> io::Result<bool> {
    for task in std::fs::read_dir("/proc/self/task")? {
        let children = std::fs::read_to_string(task?.path().join("children"))?;
        if !children.trim().is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A process as its `stat` shows it: its parent, its start time, and whether it has ended (a zombie with one thread).
struct Stat {
    ppid: u32,
    start: u64,
    ended: bool,
}

fn stat(pid: u32) -> Option<Stat> {
    let bytes = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = bytes.windows(2).rposition(|w| w == b") ")?;
    let fields: Vec<&[u8]> = bytes.get(end + 2..)?.split(|b| *b == b' ').collect();
    let number = |i: usize| -> Option<u64> {
        std::str::from_utf8(fields.get(i)?)
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let zombie = fields.first().is_some_and(|f| matches!(f, [b'Z' | b'X']));
    Some(Stat {
        ppid: u32::try_from(number(1)?).ok()?,
        start: number(19)?,
        ended: zombie && number(17)? == 1,
    })
}

fn start_of(pid: u32) -> Option<u64> {
    stat(pid).map(|s| s.start)
}

/// What one reaper pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// This process is not a verified subreaper: nothing is reaped, ever (DCF35R-603).
    NotSubreaper,
    /// Another caller's pass that began after this call ended.
    ByAnother,
    /// No adopted zombie was found.
    NoCandidate,
    /// A main-thread start stayed in flight past [`REAPER_WAIT`]: nothing was reaped this time.
    Skipped,
    /// This many adopted zombies were reaped.
    Reaped(usize),
}

/// Clears "a pass is running" on every return of a pass, a panic included (DCF35R-602).
struct Running {
    number: u64,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut book = book();
        book.pass_running = false;
        book.passes_finished = book.passes_finished.max(self.number);
        drop(book);
        CHANGED.notify_all();
    }
}

/// A reaper waiting for the main thread's starts: counted in `reapers_waiting` while it lives, its end moving the
/// generation so a main-thread start waits for at most one wait.
struct Waiting(Option<MutexGuard<'static, Book>>);

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut book = self.0.take().unwrap_or_else(book);
        book.reapers_waiting = book.reapers_waiting.saturating_sub(1);
        book.gate = book.gate.wrapping_add(1);
        drop(book);
        CHANGED.notify_all();
    }
}

/// Reap the adopted orphans that have ended: one pass that began after this call has run when it returns (this
/// caller's, or another's it waited for: at most two passes, each bounded by [`REAPER_WAIT`] and the reads). Nothing at
/// all unless this process is a verified subreaper.
pub fn reap() -> Pass {
    let mut book = book();
    if !book.subreaper {
        return Pass::NotSubreaper;
    }
    let target = book.passes_started + 1;
    while book.pass_running {
        book = CHANGED.wait(book).unwrap_or_else(PoisonError::into_inner);
        if book.passes_finished >= target {
            return Pass::ByAnother;
        }
    }
    if book.passes_finished >= target {
        return Pass::ByAnother;
    }
    book.pass_running = true;
    book.passes_started += 1;
    let running = Running {
        number: book.passes_started,
    };
    drop(book);
    let pass = one_pass();
    drop(running);
    pass
}

/// One pass (DCF35R-105, -302, -401).
fn one_pass() -> Pass {
    let me = getpid();
    let own = me.as_raw_pid().unsigned_abs();
    // 1. The main thread's children (the adopted orphans and the children of threads that exited are there, F3).
    let Ok(listed) = std::fs::read_to_string(format!("/proc/self/task/{own}/children")) else {
        return Pass::NoCandidate;
    };
    let registered: Vec<u32> = book().entries.iter().map(|e| e.pid).collect();
    let mut candidates: Vec<(u32, OwnedFd)> = Vec::new();
    for pid in listed
        .split_whitespace()
        .filter_map(|p| p.parse::<u32>().ok())
    {
        if registered.contains(&pid) {
            continue;
        }
        let Some(seen) = stat(pid).filter(|s| s.ppid == own && s.ended) else {
            continue;
        };
        let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
            continue;
        };
        let Ok(pidfd) = pidfd_open(raw, rustix::process::PidfdFlags::empty()) else {
            continue;
        };
        if stat(pid).is_some_and(|s| s.start == seen.start && s.ended && s.ppid == own) {
            candidates.push((pid, pidfd));
        }
    }
    if candidates.is_empty() {
        return Pass::NoCandidate;
    }
    // 2. Wait for the main thread's starts in flight, at most REAPER_WAIT.
    let mut book = book();
    book.reapers_waiting += 1;
    let mut waiting = Waiting(Some(book));
    let end = Instant::now() + REAPER_WAIT;
    loop {
        let Some(book) = waiting.0.take() else {
            return Pass::Skipped;
        };
        if book.in_flight_main == 0 {
            waiting.0 = Some(book);
            break;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            waiting.0 = Some(book);
            return Pass::Skipped;
        }
        let (book, _) = CHANGED
            .wait_timeout(book, left)
            .unwrap_or_else(PoisonError::into_inner);
        waiting.0 = Some(book);
    }
    // 3. Each candidate still without a registration, reaped by its pidfd in the lock: it is a zombie, its pid is its
    // own. Any failure only reaps nothing.
    let mut reaped = 0;
    if let Some(book) = waiting.0.as_ref() {
        for (pid, pidfd) in &candidates {
            if book.entries.iter().any(|e| e.pid == *pid) {
                continue;
            }
            if let Ok(Some(_)) = waitid(
                WaitId::PidFd(pidfd.as_fd()),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
            ) {
                reaped += 1;
            }
        }
    }
    drop(waiting);
    Pass::Reaped(reaped)
}

/// Debug builds and this crate's unit tests only: hold points of the spawn path for the tests of the ledger and its
/// reaper (DCF35R-600, -601), so each step of a race is reached deterministically. A test sets a hook, called at each
/// point; the product's release build never calls it.
#[doc(hidden)]
pub mod hold {
    use super::{Arc, Mutex, PoisonError};

    /// Where a hook is called.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Point {
        /// A start counted in flight, before its spawn.
        Counted,
        /// A start's child spawned, before its registration.
        Unregistered,
        /// A child whose pidfd could not be had: its reaper thread saw it exit, before the wait that consumes it.
        ChildSeen,
        /// A leader handed over: its reaper thread saw it exit, before the wait that consumes it.
        LeaderSeen,
    }

    /// A hook called at each point.
    pub type Hook = Arc<dyn Fn(Point) + Send + Sync>;

    static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

    /// Set (or clear) the hook: only debug builds and this crate's unit tests ever call it.
    pub fn set(hook: Option<Hook>) {
        *HOOK.lock().unwrap_or_else(PoisonError::into_inner) = hook;
    }

    pub(crate) fn at(point: Point) {
        #[cfg(any(test, debug_assertions))]
        {
            let hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(hook) = hook {
                hook(point);
            }
        }
        #[cfg(not(any(test, debug_assertions)))]
        let _ = point;
    }
}
