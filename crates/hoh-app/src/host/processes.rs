//! An attempt's processes outside its process group, found by the /proc scan (docs/adr/ADR-021.md decision 8d): the
//! degraded tracking when the host has no delegated cgroup, and the marker scan that is part of the proof with one.
//! Every path that ends an attempt or releases its writer lease (the cancel, the executor's report of its leader's
//! end, the settle of an expired lease or a lost executor, a host's start reconcile) first proves none of them alive.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod lineage;
mod source;

#[cfg(test)]
pub(super) use lineage::Unread;
pub(super) use lineage::{Launcher, Lineage, LineageSource, Me, Reason, Verdict, floor_now};
pub(super) use source::HostSource;

/// The lineage of attempt `attempt_id` of project `project_id` as this process `me` judges it (DC-FLAKE35): its
/// launcher record `launcher` (filled in later when not known yet), the live `source` of the other owners' roots, held
/// by pidfds. `None` when this process's identity is not known: then no rule is used, the process counts as before.
pub(super) fn lineage_for(
    me: Option<&Me>,
    project_id: &str,
    attempt_id: &str,
    launcher: Option<Launcher>,
    source: std::sync::Arc<dyn lineage::LineageSource>,
) -> Option<Lineage> {
    let mut lineage = Lineage::new(
        project_id,
        attempt_id,
        me?.identity.clone(),
        source,
        std::sync::Arc::new(lineage::Pidfds),
    );
    lineage.set_launcher(launcher);
    Some(lineage)
}

/// The environment variable an executor starts an attempt's leader with, its value [`super::Work::marker`] (the
/// project's id and the attempt's). Every descendant inherits it, so the attempt's processes are found wherever they
/// went: another group, another session, another parent.
pub const ATTEMPT_ENV: &str = "HOH_ATTEMPT_ID";

/// How often a look scans for them while the group lives.
pub(super) const RESCAN: Duration = Duration::from_millis(100);

/// How often what a scan's caller watches is looked at while the scan runs, well within `identity::HELD_FOR`.
const BESIDE_EVERY: Duration = Duration::from_millis(20);

/// What the caller of a scan watches meanwhile: its attempt's group, which must be looked at again within
/// `identity::HELD_FOR` once its leader is reaped (docs/adr/ADR-019.md decision 8). A scan reads every process of the
/// machine and may wait [`SETTLE_WITHIN`] for the ending ones, so between two looks it was too long a gap (FLAKE-14).
struct Beside<'a> {
    look: &'a mut dyn FnMut(),
    at: Instant,
    /// [`BESIDE_EVERY`] (a test counts every place that looks).
    every: Duration,
}

impl Beside<'_> {
    /// Look if the last look, or the scan's start, is `every` ago.
    fn tick(&mut self) {
        if self.at.elapsed() >= self.every {
            (self.look)();
            self.at = Instant::now();
        }
    }
}

/// How often a stop looks again.
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// A process as `/proc/<pid>/stat` shows it: its parent and its start time (fields 4 and 22), whether it is a zombie
/// (field 3, Z or X), whether it is exiting (PF_EXITING in its flags, field 9), and its thread count (field 20, taken
/// in the same read).
pub(super) struct Proc {
    pub(super) pid: u32,
    pub(super) ppid: u32,
    pub(super) start: u64,
    pub(super) zombie: bool,
    pub(super) exiting: bool,
    pub(super) threads: u64,
}

/// The kernel's PF_EXITING in a `stat`'s flags (include/linux/sched.h): the task is in its exit.
const PF_EXITING: u64 = 0x4;

/// What reading one process's `stat` gave.
enum Stat {
    Read(Proc),
    /// It is gone (it exited between the listing and the read).
    Gone,
    /// It could not be read or understood: whether it is the attempt's cannot be told.
    Unreadable,
}

/// `<root>/<pid>/stat` (root `/proc`) read as bytes (a process's name need not be UTF-8, M2T06R-101).
fn stat(root: &Path, pid: u32) -> Stat {
    let bytes = match std::fs::read(root.join(pid.to_string()).join("stat")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
            return Stat::Gone;
        }
        // Another user's process under a /proc mounted with hidepid: not one of the attempt's, which run as the host's
        // user (an agent's descendant that changed user keeps a readable stat on a usual /proc).
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Stat::Gone,
        Err(_) => return Stat::Unreadable,
    };
    parse_stat(pid, &bytes).map_or(Stat::Unreadable, Stat::Read)
}

/// The fields after the name, which ends at the last `") "` (the name may hold anything, a `)` too).
fn parse_stat(pid: u32, bytes: &[u8]) -> Option<Proc> {
    let end = bytes.windows(2).rposition(|w| w == b") ")?;
    let fields: Vec<&[u8]> = bytes.get(end + 2..)?.split(|b| *b == b' ').collect();
    let number = |i: usize| -> Option<u64> {
        std::str::from_utf8(fields.get(i)?)
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    Some(Proc {
        pid,
        ppid: u32::try_from(number(1)?).ok()?,
        start: number(19)?,
        zombie: fields.first().is_some_and(|f| matches!(f, [b'Z' | b'X'])),
        exiting: number(6)? & PF_EXITING != 0,
        threads: number(17)?,
    })
}

/// Every process `root` (/proc) shows, and whether each was read (or had gone): a scan with one that could not be read
/// proves nothing.
fn processes(root: &Path) -> (Vec<Proc>, bool) {
    processes_beside(root, &mut || {})
}

/// [`processes`], calling `beside` before each one.
fn processes_beside(root: &Path, beside: &mut dyn FnMut()) -> (Vec<Proc>, bool) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return (Vec::new(), false);
    };
    let mut complete = true;
    let mut all = Vec::new();
    for entry in entries {
        beside();
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        match stat(root, pid) {
            Stat::Read(process) => all.push(process),
            Stat::Gone => {}
            Stat::Unreadable => complete = false,
        }
    }
    (all, complete)
}

/// The pid most recently allocated in this pid namespace (`<root>/sys/kernel/ns_last_pid`).
fn last_pid(root: &Path) -> Option<u32> {
    std::fs::read_to_string(root.join("sys/kernel/ns_last_pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// How many pids a scan looks at one by one at most for one span of allocations: more (a wrap of the pid space, a fork
/// storm) leaves the scan incomplete.
const SWEEP_SPAN: u32 = 65_536;

/// How many spans a scan sweeps before it gives up (allocations that never stop while it looks).
const SWEEPS: usize = 64;

/// The pids allocated after `from` up to `to`, in allocation order (cyclic below `pid_max`), if not too many.
fn allocated(root: &Path, from: u32, to: u32) -> Option<Vec<u32>> {
    if to > from {
        return (to - from <= SWEEP_SPAN).then(|| (from + 1..=to).collect());
    }
    let max: u32 = std::fs::read_to_string(root.join("sys/kernel/pid_max"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let span = max.checked_sub(from)?.saturating_add(to);
    (span <= SWEEP_SPAN).then(|| (from + 1..max).chain(1..=to).collect())
}

/// `pid` as a process (its thread group's leader) if it is one: a pid allocated during a scan may name a thread.
fn stat_process(root: &Path, pid: u32) -> Stat {
    let status = match std::fs::read(root.join(pid.to_string()).join("status")) {
        Ok(status) => status,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
            return Stat::Gone;
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Stat::Gone,
        Err(_) => return Stat::Unreadable,
    };
    let tgid = status
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(b"Tgid:"))
        .and_then(|v| std::str::from_utf8(v).ok()?.trim().parse::<u32>().ok());
    match tgid {
        Some(tgid) if tgid == pid => stat(root, pid),
        // A thread: its process is listed or swept on its own.
        Some(_) => Stat::Gone,
        None => Stat::Unreadable,
    }
}

/// Whether a process of an attempt other than its leader runs, a tool (docs/adr/ADR-022.md decision 19 item 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tools {
    Running,
    Absent,
    /// A process could not be read and none was found: whether one runs cannot be told.
    Unknown,
}

/// What the scan of one [`tools`] call met, before any answer is made of it: for a test to work out from it what the
/// answer may be (AC-011-05); nothing of the product reads it.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolScan {
    /// Every process was listed and its `stat` read (or it had gone).
    pub complete: bool,
    /// How many that may be the attempt's stayed unreadable.
    pub unreadable: usize,
    /// How many were found to be the attempt's (the scan ends at the first).
    pub found: usize,
}

#[cfg(debug_assertions)]
std::thread_local! {
    static SCANNED: std::cell::Cell<Option<ToolScan>> = const { std::cell::Cell::new(None) };
}

/// What the last [`tools`] call of this thread met, once.
#[cfg(debug_assertions)]
pub(super) fn scanned() -> Option<ToolScan> {
    SCANNED.take()
}

/// Add to what the running [`tools`] call of this thread met.
#[cfg(debug_assertions)]
fn met(unreadable: usize, found: usize) {
    SCANNED.set(SCANNED.get().map(|s| ToolScan {
        complete: s.complete,
        unreadable: s.unreadable + unreadable,
        found: s.found + found,
    }));
}

/// Whether a process of the attempt marked `marker` other than its leader (`leader`, pid and start time) runs, as `root`
/// (/proc) shows them now: a child of the leader, or a process with the marker in its environment or in a thread's. A
/// process runs while any of its threads does: one whose main thread ended (a zombie in its `stat`) may run on in
/// another (WD-02). Read only: nothing is pinned or signalled. What cannot be read and cannot be shown unrelated
/// leaves it unknown, which the watchdog takes as a tool (docs/adr/ADR-022.md decision 19 item 4, WD-03). Unrelated:
/// a process started before the leader (all of the attempt's descend from it), another user's (the attempt's run as
/// the host's user, and a set-user-id tool keeps its real user), or one that has ended by [`ended`]. One that cannot
/// be read and is a zombie or exiting without that proof is let end within [`SETTLE_WITHIN`] (decision 19's design
/// correction of 2026-11-17, WDF-100: an exiting process refuses its environment, and unrelated ones exit all the time).
///
/// With the attempt's [`Lineage`] the bound is its launcher record's `floor` (the leader's start time without one), and
/// an unreadable process its rules show not to be the attempt's is no tool (DC-FLAKE35): each call is one observation,
/// which reads the lineage's live source afresh.
pub(super) fn tools(
    root: &Path,
    leader: (u32, Option<u64>),
    marker: &str,
    lineage: Option<&Lineage>,
) -> Tools {
    tools_with(root, leader, marker, lineage, &mut std::thread::sleep)
}

/// How long a look lets the unreadable processes that are zombies or exiting end, how often it looks at them again,
/// and how many it waits for at most.
const SETTLE_WITHIN: Duration = Duration::from_millis(100);
const SETTLE_STEP: Duration = Duration::from_millis(10);
const SETTLE_AT_MOST: usize = 64;

/// [`tools`], `wait` its pause between looks at the processes it lets end (a test's seam).
fn tools_with(
    root: &Path,
    leader: (u32, Option<u64>),
    marker: &str,
    lineage: Option<&Lineage>,
    wait: &mut dyn FnMut(Duration),
) -> Tools {
    let (all, complete) = processes(root);
    #[cfg(debug_assertions)]
    SCANNED.set(Some(ToolScan {
        complete,
        ..ToolScan::default()
    }));
    let mut unknown = !complete;
    let is_leader = |p: &Proc| p.pid == leader.0 && leader.1.is_none_or(|start| start == p.start);
    let leads = all.iter().any(is_leader);
    let marker = format!("{ATTEMPT_ENV}={marker}").into_bytes();
    let me = rustix::process::getuid().as_raw();
    // Every process of the attempt starts no earlier than its floor (F4); a record without one keeps the leader's start.
    let bound = lineage.and_then(Lineage::floor).or(leader.1);
    let mut look = lineage.map(Lineage::look);
    let mut ending = Vec::new();
    for process in all.iter().filter(|p| !is_leader(p)) {
        if bound.is_some_and(|start| process.start < start) || has_ended(process) {
            continue;
        }
        if leads && process.ppid == leader.0 {
            #[cfg(debug_assertions)]
            met(0, 1);
            return Tools::Running;
        }
        match marked_tri(root, process, &marker, me, &mut || {}) {
            Some(true) => {
                #[cfg(debug_assertions)]
                met(0, 1);
                return Tools::Running;
            }
            Some(false) => {}
            // Refused by a process of this user: an exiting one refuses too. Let it end if it is ending, as listed
            // or read again now; one that runs stays unknown.
            None if process.zombie || process.exiting => ending.push(process),
            None => match stat(root, process.pid) {
                Stat::Gone => {}
                Stat::Read(now) if now.start != process.start || has_ended(&now) => {}
                Stat::Read(now) if now.zombie || now.exiting => ending.push(process),
                // Running: unknown unless the rules show it is not the attempt's (DC-FLAKE35).
                Stat::Read(_) => {
                    if !look.as_mut().is_some_and(|l| {
                        l.judge(root, process, &mut || {}) == Verdict::NotTheAttempts
                    }) {
                        #[cfg(debug_assertions)]
                        met(1, 0);
                        unknown = true;
                    }
                }
                Stat::Unreadable => {
                    #[cfg(debug_assertions)]
                    met(1, 0);
                    unknown = true;
                }
            },
        }
    }
    // One look, one budget.
    let mut budget = SETTLE_WITHIN;
    if !unknown && !ending.is_empty() && !settled(root, &mut ending, wait, &mut budget) {
        #[cfg(debug_assertions)]
        met(ending.len(), 0);
        unknown = true;
    }
    if unknown {
        Tools::Unknown
    } else {
        Tools::Absent
    }
}

/// Whether `process`, as one `stat` read showed it, has ended: a zombie (Z or X) with one thread. The state and the
/// count come from the same task in the same read, the count under the sighand lock its release takes (released, it
/// reads 0); so the count of 1 is the zombie itself, no other thread of its group is left, and none can run or be
/// started again: a zombie never runs, and only a running thread starts a thread or execs (decision 19's design
/// correction of 2026-11-17; Linux fs/proc/array.c `do_task_stat`, kernel/exit.c `__exit_signal`).
fn has_ended(process: &Proc) -> bool {
    process.zombie && process.threads == 1
}

/// Whether `process` (as listed) has ended by one `stat` read now: gone, or its pid another process's (another start
/// time), so released, which happens only once every thread of it has ended (a non-leader exec hands the leader's pid
/// and start time to the execing thread and releases the old leader, so its /proc/<pid> stays); or [`has_ended`].
fn ended(root: &Path, process: &Proc) -> bool {
    match stat(root, process.pid) {
        Stat::Gone => true,
        Stat::Read(now) => now.start != process.start || has_ended(&now),
        Stat::Unreadable => false,
    }
}

/// Whether every process of `ending` ends by [`ended`] within what is left of `budget` (taken from it), looked at every
/// [`SETTLE_STEP`]; those that did not stay in `ending`. At most [`SETTLE_AT_MOST`] of them are waited for. One
/// observation's waits share one budget of [`SETTLE_WITHIN`] (WDF-100, FLK07-101).
fn settled(
    root: &Path,
    ending: &mut Vec<&Proc>,
    wait: &mut dyn FnMut(Duration),
    budget: &mut Duration,
) -> bool {
    if ending.len() > SETTLE_AT_MOST {
        return false;
    }
    while *budget >= SETTLE_STEP {
        wait(SETTLE_STEP);
        *budget -= SETTLE_STEP;
        ending.retain(|process| !ended(root, process));
        if ending.is_empty() {
            return true;
        }
    }
    false
}

/// Whether a read failed because what it read is gone (the process or thread exited).
fn gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3)
}

/// Whether `process` has `marker` in its environment or a thread's: `None` when neither can be read and it cannot be
/// shown to be another user's (`me` is the host's user).
///
/// It calls `beside` before each thread's.
fn marked_tri(
    root: &Path,
    process: &Proc,
    marker: &[u8],
    me: u32,
    beside: &mut dyn FnMut(),
) -> Option<bool> {
    let has = |env: &[u8]| env.split(|b| *b == 0).any(|entry| entry == marker);
    let dir = root.join(process.pid.to_string());
    match std::fs::read(dir.join("environ")) {
        Ok(env) if has(&env) => return Some(true),
        // Readable and without it; a zombie main thread's may say nothing of its threads.
        Ok(_) if !process.zombie => return Some(false),
        Err(e) if gone(&e) => return Some(false),
        Ok(_) | Err(_) => {}
    }
    // Its threads' environments (the main thread's may have ended, or be refused): one readable settles it.
    let mut readable = false;
    if let Ok(tasks) = std::fs::read_dir(dir.join("task")) {
        for task in tasks.flatten() {
            beside();
            if let Ok(env) = std::fs::read(task.path().join("environ")) {
                if has(&env) {
                    return Some(true);
                }
                readable = true;
            }
        }
    }
    if readable {
        return Some(false);
    }
    match std::fs::read(dir.join("status")) {
        Ok(status) => {
            let uid = status_value(&status, "Uid:")
                .and_then(|v| v.split_whitespace().next()?.parse::<u32>().ok());
            match uid {
                Some(uid) if uid != me => Some(false),
                _ => None,
            }
        }
        Err(e) if gone(&e) => Some(false),
        Err(_) => None,
    }
}

/// The descendants of `parents` among `processes` (their places in it).
fn descendants(
    mut parents: Vec<u32>,
    processes: &[Proc],
    beside: &mut Beside<'_>,
) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    while let Some(parent) = parents.pop() {
        beside.tick();
        for (at, process) in processes.iter().enumerate() {
            if process.ppid == parent && found.insert(at) {
                parents.push(process.pid);
            }
        }
    }
    found
}

/// The value after `key` (`Uid:`, `NSpid:`) on a line of a `/proc/<pid>/status` read as bytes: its `Name:` line is the
/// process's own name, copied unescaped and not necessarily UTF-8 (FLAKE-52, FLK5152-R-200); the lines read here are
/// ASCII, and a value that is not UTF-8 is not read.
fn status_value<'a>(status: &'a [u8], key: &str) -> Option<&'a str> {
    status
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(key.as_bytes()))
        .and_then(|value| std::str::from_utf8(value).ok())
}

/// Whether `pid`'s cgroup (`<root>/<pid>/cgroup`, readable even for a non-dumpable process) could hold a process of an
/// attempt tracked by a cgroup: inside the user's manager (a `user@<me>.service` component), where the attempt's
/// cgroup is and where its processes can move themselves; never a login session's scope or another system-owned cgroup,
/// which this user may not move a process into. What cannot be told counts: a cgroup that cannot be read, a path with no
/// cgroup v2 line, or a host whose own cgroup (`<root>/self/cgroup`) does not show its user's manager (another cgroup
/// namespace's view).
fn in_users_manager(root: &Path, pid: u32, me: u32) -> bool {
    let unit = format!("user@{me}.service");
    let inside = |text: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix("0::"))
            .map(|path| path.split('/').any(|part| part == unit))
    };
    if std::fs::read_to_string(root.join("self/cgroup"))
        .ok()
        .and_then(|own| inside(&own))
        != Some(true)
    {
        return true;
    }
    match std::fs::read_to_string(root.join(pid.to_string()).join("cgroup")) {
        Ok(text) => inside(&text) != Some(false),
        Err(e) if gone(&e) => false,
        Err(_) => true,
    }
}

/// A process of an attempt outside its group, pinned by a pidfd.
pub(super) struct Pinned {
    pid: u32,
    start: u64,
    pidfd: rustix::fd::OwnedFd,
}

impl Pinned {
    /// `pid` pinned if it is still the process that started at `start` once its pidfd is open.
    fn open(pid: u32, start: u64) -> Option<Pinned> {
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)?;
        let pidfd = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty()).ok()?;
        matches!(stat(Path::new("/proc"), pid), Stat::Read(p) if p.start == start)
            .then_some(Pinned { pid, start, pidfd })
    }

    /// Whether it has not exited (its pidfd is not readable yet).
    fn alive(&self) -> bool {
        let mut fds = [rustix::event::PollFd::new(
            &self.pidfd,
            rustix::event::PollFlags::IN,
        )];
        let none = rustix::event::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        !matches!(rustix::event::poll(&mut fds, Some(&none)), Ok(n) if n > 0)
    }

    fn signal(&self, signal: rustix::process::Signal) -> bool {
        self.alive() && rustix::process::pidfd_send_signal(&self.pidfd, signal).is_ok()
    }
}

/// Two proofs together: done only when both are; incomplete when either is.
pub(super) fn both(a: Proof, b: Proof) -> Proof {
    match (a, b) {
        (Proof::Done, Proof::Done) => Proof::Done,
        (Proof::Incomplete, _) | (_, Proof::Incomplete) => Proof::Incomplete,
        _ => Proof::Pending,
    }
}

/// Where the proof stands after a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Proof {
    /// Two complete scans in a row found none alive: none is left.
    Done,
    /// One is alive, or the last scan found none but is the first in a row.
    Pending,
    /// The last scan could not read every process: nothing can be concluded from it.
    Incomplete,
}

/// How many holders an attempt lists at most; the rest are counted in [`Holders::more`].
const HOLDERS_AT_MOST: usize = 8;

/// What held an incomplete scan (DC-FLAKE35, option 3): the processes, at most [`HOLDERS_AT_MOST`], and how many more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Holders {
    pub(super) list: Vec<Holder>,
    pub(super) more: usize,
}

impl Holders {
    /// The holders of an incomplete scan: the processes it counted, each once (by pid and start time), or, with none,
    /// one `scan_incomplete` (/proc not read whole, the allocations not swept, the wait budget spent).
    fn held(processes: Vec<Holder>) -> Holders {
        let mut list: Vec<Holder> = Vec::new();
        for holder in processes {
            if !list.iter().any(|h| h.same(&holder)) {
                list.push(holder);
            }
        }
        if list.is_empty() {
            list.push(Holder::ScanIncomplete);
        }
        let more = list.len().saturating_sub(HOLDERS_AT_MOST);
        list.truncate(HOLDERS_AT_MOST);
        Holders { list, more }
    }

    /// `[{pid, comm, start_ticks, started_at, reason} | {reason: "scan_incomplete"}]`.
    pub(super) fn json(&self) -> serde_json::Value {
        serde_json::Value::Array(self.list.iter().map(Holder::json).collect())
    }

    /// Whether nothing held the proof (the last scan was complete, or none was made).
    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty() && self.more == 0
    }

    /// As a cancel's pass records them (`cancel.diagnostic` PROOF_HELD): each listed one with who it is (pid and start
    /// time; none for an incomplete scan), which is what tells two sets apart.
    pub(super) fn for_cancel(&self) -> hoh_core::cancel::Held {
        hoh_core::cancel::Held {
            holders: self.list.iter().map(Holder::json).collect(),
            more: self.more,
            who: self.list.iter().map(Holder::who).collect(),
        }
    }

    /// `{holders, more}`, as an unreaped disposition's event carries them.
    pub(super) fn payload(&self) -> serde_json::Value {
        serde_json::json!({"holders": self.json(), "more": self.more})
    }
}

/// One holder of an incomplete scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Holder {
    /// An unreadable process that counts: its pid, its cleaned name, its start time (clock ticks after boot, and as a
    /// time when the boot time is known), and why. Never its command line or environment.
    Process {
        pid: u32,
        comm: String,
        start_ticks: u64,
        started_at: Option<String>,
        reason: Reason,
    },
    /// No process in particular.
    ScanIncomplete,
}

impl Holder {
    fn of(root: &Path, process: &Proc, reason: Reason) -> Holder {
        Holder::Process {
            pid: process.pid,
            comm: clean_name(&name_of(root, process.pid)),
            start_ticks: process.start,
            started_at: started_at(root, process.start),
            reason,
        }
    }

    fn same(&self, other: &Holder) -> bool {
        match (self, other) {
            (
                Holder::Process {
                    pid, start_ticks, ..
                },
                Holder::Process {
                    pid: p,
                    start_ticks: s,
                    ..
                },
            ) => pid == p && start_ticks == s,
            (Holder::ScanIncomplete, Holder::ScanIncomplete) => true,
            _ => false,
        }
    }

    /// Who it is: its pid and start time (none: no process in particular).
    fn who(&self) -> Option<(u32, u64)> {
        match self {
            Holder::Process {
                pid, start_ticks, ..
            } => Some((*pid, *start_ticks)),
            Holder::ScanIncomplete => None,
        }
    }

    fn json(&self) -> serde_json::Value {
        match self {
            Holder::Process {
                pid,
                comm,
                start_ticks,
                started_at,
                reason,
            } => serde_json::json!({
                "pid": pid, "comm": comm, "start_ticks": start_ticks, "started_at": started_at,
                "reason": reason.name(),
            }),
            Holder::ScanIncomplete => serde_json::json!({"reason": "scan_incomplete"}),
        }
    }
}

/// A process's name as its `stat` shows it (between the first `(` and the last `) `), empty when it cannot be read.
fn name_of(root: &Path, pid: u32) -> Vec<u8> {
    let Ok(bytes) = std::fs::read(root.join(pid.to_string()).join("stat")) else {
        return Vec::new();
    };
    let (Some(open), Some(close)) = (
        bytes.iter().position(|b| *b == b'('),
        bytes.windows(2).rposition(|w| w == b") "),
    ) else {
        return Vec::new();
    };
    bytes
        .get(open + 1..close)
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

/// How many characters of a holder's name are shown at most (a name is at most 15 bytes).
const NAME_AT_MOST: usize = 16;

/// What a holder's name shows instead of a character it cannot show: ASCII `?`, not U+FFFD, which the UI glyph inventory
/// (REQ-015) does not list (the lead's decision on Q1, 2026-12-02; docs/adr/ADR-021.md decision 8d, DC-FLAKE35).
const UNSHOWN: char = '?';

/// A name a process set itself, safe to show: each sequence of bytes that is not UTF-8, every control character (C0,
/// DEL, C1) and every other character that shows nothing (format and separator characters, noncharacters) replaced by
/// [`UNSHOWN`], at most [`NAME_AT_MOST`] characters.
fn clean_name(bytes: &[u8]) -> String {
    let mut name = String::new();
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            name.push(if shows(c) { c } else { UNSHOWN });
        }
        if !chunk.invalid().is_empty() {
            name.push(UNSHOWN);
        }
    }
    name.chars().take(NAME_AT_MOST).collect()
}

/// Whether `c` shows something. The characters that do not are named by their code points: they are never drawn.
fn shows(c: char) -> bool {
    !c.is_control()
        && !matches!(
            u32::from(c),
            0x00AD
                | 0x061C
                | 0x180E
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0xFFFE
                | 0xFFFF
        )
}

/// When a process that started `ticks` clock ticks after boot started (`btime` of `<root>/stat`), if known.
fn started_at(root: &Path, ticks: u64) -> Option<String> {
    let text = std::fs::read_to_string(root.join("stat")).ok()?;
    let boot: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    let per_second = rustix::param::clock_ticks_per_second();
    if per_second == 0 {
        return None;
    }
    let at = std::time::UNIX_EPOCH + Duration::from_secs(boot.checked_add(ticks / per_second)?);
    Some(hoh_core::time::rfc3339_utc(at))
}

/// What held each attempt's termination proof at its latest incomplete scan that counted for it, as getRun shows it
/// (`projection.proof_held`, DC-FLAKE35 option 3): kept in this host's memory, removed once a scan completes the proof
/// or the attempt ends (getRun drops one whose attempt no longer starts or runs at its watermark, read in its one read
/// transaction: DCF35-INT-1). A host that starts again begins with none; its reconcile's scans give them again. What
/// the host sees when asked, not part of getRun's snapshot.
#[derive(Debug, Default)]
pub(super) struct HeldBook(std::sync::Mutex<BTreeMap<String, Held>>);

/// One attempt's entry in the [`HeldBook`].
#[derive(Debug, Clone)]
struct Held {
    run_id: String,
    /// Since when it is held, without a complete scan in between.
    since: std::time::SystemTime,
    /// When it was last seen held.
    observed_at: std::time::SystemTime,
    holders: Holders,
}

impl HeldBook {
    /// Attempt `attempt` of run `run` after a scan that counted for its proof: held by `holders`, or, when they are
    /// none, no longer held.
    pub(super) fn saw(&self, run: &str, attempt: &str, holders: &Holders) {
        let mut book = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if holders.is_empty() {
            book.remove(attempt);
            return;
        }
        let now = std::time::SystemTime::now();
        let since = book.get(attempt).map_or(now, |held| held.since);
        book.insert(
            attempt.to_owned(),
            Held {
                run_id: run.to_owned(),
                since,
                observed_at: now,
                holders: holders.clone(),
            },
        );
    }

    /// Run `run`'s attempts held now, in attempt order, those `live` does not keep (no longer starting or running)
    /// removed: `[{attempt_id, since, observed_at, holders, more}]`.
    pub(super) fn of_run(&self, run: &str, live: impl Fn(&str) -> bool) -> serde_json::Value {
        let mut book = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        book.retain(|attempt, held| held.run_id != run || live(attempt));
        serde_json::Value::Array(
            book.iter()
                .filter(|(_, held)| held.run_id == run)
                .map(|(attempt, held)| {
                    serde_json::json!({
                        "attempt_id": attempt,
                        "since": hoh_core::time::rfc3339_utc(held.since),
                        "observed_at": hoh_core::time::rfc3339_utc(held.observed_at),
                        "holders": held.holders.json(),
                        "more": held.holders.more,
                    })
                })
                .collect(),
        )
    }

    /// Debug builds only (DCF35-INT-1): attempt `attempt` of run `run` held as after an incomplete scan that named no
    /// process, for a test of getRun whose attempts the host never ran (no scan of it can hold).
    #[cfg(debug_assertions)]
    pub(super) fn debug_hold(&self, run: &str, attempt: &str) {
        self.saw(run, attempt, &Holders::held(Vec::new()));
    }
}

/// An attempt's processes outside its group: found by the /proc parent chain from its leader (while it is known) and
/// from every pinned one, and by its marker in their environment; pinned, signalled through their pidfds.
pub(super) struct Outside {
    /// The leader, pinned as recorded (pid and start time): a root of the parent chain only while it lives, so a pid
    /// reused after its reap names no root (M2T06R-151).
    leader: Option<Pinned>,
    /// `ATTEMPT_ENV=<marker>` as it appears in an environment.
    marker: Vec<u8>,
    /// The leader's start time as recorded, kept when the leader is no longer pinned: every process of the attempt
    /// descends from the leader, so one started before it is not the attempt's (M2R-500, as WD-03). The bound only of a
    /// record without a launcher `floor`, which is kept apart in the lineage: setting the leader never touches it
    /// (DCF35R-500).
    born: Option<u64>,
    /// Whose an unreadable process is (DC-FLAKE35): without one, every unreadable process after the bound counts.
    lineage: Option<Lineage>,
    /// What held the proof in the last scan, when it was incomplete.
    holders: Holders,
    /// Whether the attempt is tracked by its delegated cgroup: then an unreadable environment counts only inside the
    /// user's manager (see [`Outside::by_cgroup`]).
    by_cgroup: bool,
    pins: Vec<Pinned>,
    /// The strongest signal sent so far: one found later gets it at once.
    sent: Option<rustix::process::Signal>,
    /// Complete scans in a row that found none alive.
    quiet: u8,
    scanned: Option<Instant>,
    /// Where processes are listed: `/proc` (a test gives a tree of its own).
    root: PathBuf,
    /// Runs between a scan's listing and its first reads of environments (a test makes a process fork and exit there).
    #[cfg(test)]
    after_listing: Option<Box<dyn FnMut() + Send>>,
    /// Runs after a scan found the attempt's processes and before it pins them (a test makes one go there).
    #[cfg(test)]
    after_finding: Option<Box<dyn FnMut() + Send>>,
}

/// What one pass of [`Outside::scan`] saw.
struct Pass {
    /// Every process looked at, in the order looked at (a pid may name two of them, one after the other).
    processes: Vec<Proc>,
    /// The ones found by their marker (their places in `processes`).
    by_marker: BTreeSet<usize>,
    /// The unreadable ones that are ending, to be let end (their places in `processes`).
    ending: Vec<usize>,
    /// The unreadable ones that count, and why.
    holders: Vec<Holder>,
    /// Whether every process was read and the sweep of the allocations settled.
    complete: bool,
}

impl Outside {
    pub(super) fn new(marker: &str) -> Outside {
        Outside {
            leader: None,
            marker: format!("{ATTEMPT_ENV}={marker}").into_bytes(),
            born: None,
            lineage: None,
            holders: Holders::default(),
            by_cgroup: false,
            pins: Vec::new(),
            sent: None,
            quiet: 0,
            scanned: None,
            root: PathBuf::from("/proc"),
            #[cfg(test)]
            after_listing: None,
            #[cfg(test)]
            after_finding: None,
        }
    }

    /// Where processes are listed instead of `/proc` (a test's fault hook gives a tree of its own).
    pub(super) fn with_root(mut self, root: Option<PathBuf>) -> Outside {
        if let Some(root) = root {
            self.root = root;
        }
        self
    }

    /// The leader's start time as recorded (`attempts.process_start_id`), if known: what tells an older process whose
    /// environment cannot be read not to be the attempt's.
    pub(super) fn born(mut self, start_id: Option<&str>) -> Outside {
        self.born = start_id.and_then(|s| s.parse::<u64>().ok()).or(self.born);
        self
    }

    /// Whose an unreadable process is (DC-FLAKE35): the rules its launcher record chooses, the bound its `floor`.
    pub(super) fn lineage(mut self, lineage: Option<Lineage>) -> Outside {
        self.lineage = lineage;
        self
    }

    /// The attempt's launcher record, once known (an attempt may still be STARTING with none when its cancel begins):
    /// kept from then on (DCF35R-501).
    pub(super) fn set_launcher(&mut self, launcher: Option<Launcher>) {
        if let Some(lineage) = self.lineage.as_mut() {
            lineage.set_launcher(launcher);
        }
    }

    /// What held the proof in the last scan, when it was incomplete (none otherwise).
    pub(super) fn holders(&self) -> &Holders {
        &self.holders
    }

    /// The lower bound of the attempt's processes: its launcher record's `floor`, else the leader's start as recorded
    /// (lead decision on FIX1-03, DCF35R-409).
    fn bound(&self) -> Option<u64> {
        self.lineage.as_ref().and_then(Lineage::floor).or(self.born)
    }

    /// Whether the attempt is tracked by its delegated cgroup (`Tracking::Cgroup`). The rule of M2R-500 (an unreadable
    /// environment of this user's process started after the leader leaves the scan incomplete) then holds only for a
    /// process that could have moved there from the attempt's cgroup: one inside the user's manager (CTO decision,
    /// 2026-11-21; [`in_users_manager`]). A later login's sshd session (in its session scope) or another process in a
    /// system-owned cgroup cannot hold every attempt's proof, and its writer lease, until it ends. In /proc tracking
    /// every such process counts: that cost is ADR-021 8d's stated residual.
    pub(super) fn by_cgroup(mut self, by_cgroup: bool) -> Outside {
        self.by_cgroup = by_cgroup;
        self
    }

    /// The group was seen alive: the scans that count for the proof start again after it (M2T06R-252).
    pub(super) fn group_alive(&mut self) {
        self.quiet = 0;
    }

    /// Its leader as recorded (`attempts.pid` and `process_start_id`), pinned for the parent chain if it is still that
    /// process; kept if it is already pinned.
    pub(super) fn set_leader(&mut self, pid: Option<i64>, start_id: Option<&str>) {
        let wanted = pid
            .and_then(|p| u32::try_from(p).ok())
            .zip(start_id.and_then(|s| s.parse::<u64>().ok()));
        if let Some((_, start)) = wanted {
            self.born = Some(start);
        }
        if self
            .leader
            .as_ref()
            .is_some_and(|l| Some((l.pid, l.start)) == wanted)
        {
            return;
        }
        self.leader = wanted.and_then(|(pid, start)| Pinned::open(pid, start));
    }

    /// Look for them now: pin the new ones (sending them the strongest signal so far) and say where the proof stands.
    pub(super) fn scan(&mut self) -> Proof {
        self.scan_beside(&mut || {})
    }

    /// [`Outside::scan`] while the caller watches the attempt's group: `look` looks at it, often enough for it to stay
    /// known however long the scan takes ([`Beside`]).
    pub(super) fn scan_beside(&mut self, look: &mut dyn FnMut()) -> Proof {
        self.scan_by(&mut std::thread::sleep, look)
    }

    /// [`Outside::scan`], `wait` its pause between looks at the processes it lets end (a test's seam).
    #[cfg(test)]
    fn scan_with(&mut self, wait: &mut dyn FnMut(Duration)) -> Proof {
        self.scan_by(wait, &mut || {})
    }

    fn scan_by(&mut self, wait: &mut dyn FnMut(Duration), look: &mut dyn FnMut()) -> Proof {
        let started = Instant::now();
        self.scanned = Some(started);
        let mut beside = Beside {
            look,
            at: started,
            every: BESIDE_EVERY,
        };
        // A full pass (the listing and the allocations swept after it); when it met unreadable processes that are
        // ending, they are let end and the pass is thrown away for a full one from a new listing (DC-FLK07): what they
        // or anything else forked while the scan waited is in that listing, whatever the pid cursor did meanwhile
        // (FLK07-01, FLK07-100). All the waits of one scan come out of one budget (WDF-100, FLK07-101): once it is
        // spent, a pass that still meets one ending proves nothing.
        let mut budget = SETTLE_WITHIN;
        let (processes, by_marker, holders, mut complete) = loop {
            let Some(pass) = self.pass(&mut beside) else {
                self.quiet = 0;
                self.holders = Holders::held(Vec::new());
                return Proof::Incomplete;
            };
            // Nothing is waited for when the pass is incomplete anyway.
            if !pass.complete || pass.ending.is_empty() {
                break (pass.processes, pass.by_marker, pass.holders, pass.complete);
            }
            let mut ending = pass.ending.iter().map(|at| &pass.processes[*at]).collect();
            let mut wait = |step| {
                wait(step);
                beside.tick();
            };
            if !settled(&self.root, &mut ending, &mut wait, &mut budget) {
                break (pass.processes, pass.by_marker, pass.holders, false);
            }
        };
        // The processes found (their places in `processes`: a pid may name two of them, one after the other).
        let parents = self
            .leader
            .iter()
            .chain(self.pins.iter())
            .filter(|p| p.alive())
            .map(|p| p.pid)
            .collect();
        let mut found = descendants(parents, &processes, &mut beside);
        found.extend(by_marker);
        #[cfg(test)]
        if let Some(hook) = self.after_finding.as_mut() {
            hook();
        }
        for process in found.iter().map(|at| &processes[*at]) {
            beside.tick();
            if self
                .leader
                .as_ref()
                .is_some_and(|l| l.pid == process.pid && l.start == process.start)
                || self
                    .pins
                    .iter()
                    .any(|q| q.pid == process.pid && q.start == process.start)
            {
                continue;
            }
            match Pinned::open(process.pid, process.start) {
                Some(pin) => {
                    if let Some(signal) = self.sent {
                        let _ = pin.signal(signal);
                    }
                    self.pins.push(pin);
                }
                // Gone since the listing, or another process now: looked at again next time.
                None => complete = complete && matches!(stat(&self.root, process.pid), Stat::Gone),
            }
        }
        self.pins.retain(Pinned::alive);
        if !complete {
            self.quiet = 0;
            self.holders = Holders::held(holders);
            return Proof::Incomplete;
        }
        self.holders = Holders::default();
        // A scan that found any process of the attempt is not quiet, even if it is gone by now: it may have forked
        // after the last look at the allocations (M2T06R-300, -350).
        if !found.is_empty() {
            self.quiet = 0;
            return Proof::Pending;
        }
        if !self.pins.is_empty() {
            self.quiet = 0;
            return Proof::Pending;
        }
        self.quiet = self.quiet.saturating_add(1);
        if self.quiet >= 2 {
            Proof::Done
        } else {
            Proof::Pending
        }
    }

    /// One pass of a scan: the listing, then every pid allocated since it began, each batch's environments read before
    /// the next look at the allocations, until none was allocated meanwhile (decision 8d v4, M2T06R-200): a marked
    /// process alive at its end was either looked at here or forked by a marked process looked at here, unless one
    /// it let pass as ending (in [`Pass::ending`]) forked it. `None` when the allocations cannot be read.
    fn pass(&mut self, beside: &mut Beside<'_>) -> Option<Pass> {
        let mut last = last_pid(&self.root)?;
        let (mut processes, mut complete) = processes_beside(&self.root, &mut || beside.tick());
        #[cfg(test)]
        if let Some(hook) = self.after_listing.as_mut() {
            hook();
        }
        // Each pid looked at, with the start time of the process last looked at there: a pid allocated again during the
        // pass (pid_max wrapped) names another process, looked at in its turn.
        let mut seen: BTreeMap<u32, u64> = processes.iter().map(|p| (p.pid, p.start)).collect();
        let mut by_marker: BTreeSet<usize> = BTreeSet::new();
        let mut batch: Vec<usize> = (0..processes.len()).collect();
        let mut settled = false;
        let mut ending: Vec<usize> = Vec::new();
        let mut holders: Vec<Holder> = Vec::new();
        let me = rustix::process::getuid().as_raw();
        let bound = self.bound();
        // The lineage's live source is read once in this pass, at its first judgement (DCF35R-300).
        let mut look = self.lineage.as_ref().map(Lineage::look);
        for _ in 0..=SWEEPS {
            for at in batch.drain(..) {
                beside.tick();
                let process = &processes[at];
                match marked_tri(&self.root, process, &self.marker, me, &mut || beside.tick()) {
                    Some(true) => {
                        by_marker.insert(at);
                    }
                    Some(false) => {}
                    // Neither its environment nor a thread's could be read, and it is this user's (a non-dumpable or
                    // set-user-id process refuses its environment, M2R-500): unrelated only if it started before the
                    // leader or has ended; else it may be the attempt's, and the scan proves nothing (as WD-03). With
                    // no leader start recorded nothing bounds it (the user's own service manager refuses its
                    // environment too): not counted, the stated residual of such a record (a STARTING attempt with no
                    // process, held at its gate, has none outside; a pid recorded without a start is a legacy row).
                    // The bound is the launcher record's floor when it has one (DC-FLAKE35), else the leader's
                    // start.
                    None if bound.is_none_or(|born| process.start < born) || has_ended(process) => {
                    }
                    // With the attempt's cgroup, only one that could have moved there from it ([`Outside::by_cgroup`]).
                    None if self.by_cgroup && !in_users_manager(&self.root, process.pid, me) => {}
                    // Exiting or a zombie, as listed or as read again now: it refused because it is ending (an
                    // exiting process refuses its environment, and this user's unrelated processes exit all the
                    // time), and it is let end as the watchdog lets it (WD-03's rule with its corrections of
                    // 2026-11-17, docs/adr/ADR-022.md decision 19, WDF-100; FLK-07). One that runs stays unknown.
                    None if process.zombie || process.exiting => ending.push(at),
                    None => match stat(&self.root, process.pid) {
                        Stat::Gone => {}
                        Stat::Read(now) if now.start != process.start || has_ended(&now) => {}
                        Stat::Read(now) if now.zombie || now.exiting => ending.push(at),
                        // Running: it counts unless the rules show it is not the attempt's (DC-FLAKE35).
                        Stat::Read(_) => {
                            let verdict = look
                                .as_mut()
                                .map_or(Verdict::Counts(Reason::NotExcluded), |l| {
                                    l.judge(&self.root, process, &mut || beside.tick())
                                });
                            if let Verdict::Counts(reason) = verdict {
                                complete = false;
                                holders.push(Holder::of(&self.root, process, reason));
                            }
                        }
                        Stat::Unreadable => {
                            complete = false;
                            holders.push(Holder::of(&self.root, process, Reason::Unverified));
                        }
                    },
                }
            }
            let Some(now) = last_pid(&self.root) else {
                break;
            };
            if now == last {
                settled = true;
                break;
            }
            let Some(pids) = allocated(&self.root, last, now) else {
                break;
            };
            for pid in pids {
                beside.tick();
                match stat_process(&self.root, pid) {
                    Stat::Read(process) if seen.get(&pid) == Some(&process.start) => {}
                    Stat::Read(process) => {
                        seen.insert(pid, process.start);
                        batch.push(processes.len());
                        processes.push(process);
                    }
                    Stat::Gone => {}
                    Stat::Unreadable => complete = false,
                }
            }
            last = now;
        }
        Some(Pass {
            processes,
            by_marker,
            ending,
            holders,
            complete: complete && settled,
        })
    }

    /// Scan ([`Outside::scan_beside`]) if the last scan is older than [`RESCAN`]; whether a pinned one lives.
    pub(super) fn keep_up(&mut self, look: &mut dyn FnMut()) -> bool {
        if self.scanned.is_none_or(|at| at.elapsed() >= RESCAN) {
            let _ = self.scan_beside(look);
        }
        self.pins.iter().any(Pinned::alive)
    }

    /// Send `signal` to every pinned one alive; whether any got it. Later ones get it too, at once.
    pub(super) fn signal(&mut self, signal: rustix::process::Signal) -> bool {
        if self.sent != Some(rustix::process::Signal::KILL) {
            self.sent = Some(signal);
        }
        self.pins
            .iter()
            .map(|p| p.signal(signal))
            .fold(false, |a, b| a | b)
    }

    /// Stop them as a group is stopped (SIGTERM, `term_grace`, SIGKILL, `kill_grace`), the attempt's group already
    /// stopped or gone (blocking): the steps taken and where the proof ended.
    pub(super) fn stop(
        &mut self,
        term_grace: Duration,
        kill_grace: Duration,
    ) -> (Vec<hoh_core::reconcile::SettleStep>, Proof) {
        use hoh_core::reconcile::SettleStep;
        // Only scans made after the group was stopped count for the proof (M2T06R-252).
        self.group_alive();
        let mut steps = Vec::new();
        let mut proof = self.scan();
        for (signal, step, grace) in [
            (
                rustix::process::Signal::TERM,
                SettleStep::OutsideSigterm,
                term_grace,
            ),
            (
                rustix::process::Signal::KILL,
                SettleStep::OutsideSigkill,
                kill_grace,
            ),
        ] {
            if proof == Proof::Done {
                break;
            }
            if self.signal(signal) {
                steps.push(step);
            }
            let end = Instant::now() + grace;
            loop {
                std::thread::sleep(LOOK_EVERY);
                proof = self.scan();
                if proof == Proof::Done || Instant::now() >= end {
                    break;
                }
            }
        }
        if proof == Proof::Done && !steps.is_empty() {
            steps.push(SettleStep::OutsideReaped);
        }
        if proof == Proof::Incomplete {
            steps.push(SettleStep::OutsideUnreadable);
        }
        (steps, proof)
    }
}

/// A group whose leader is reaped, and a scan longer than such a group stays known unlooked at (FLAKE-14).
#[cfg(test)]
pub(super) mod leaderless {
    use hoh_agents::identity::{self, Found, Presence};
    use std::io::{BufRead as _, Error, Result};
    use std::os::unix::process::CommandExt as _;

    /// A member that ignores SIGTERM, alone in its group; killed at the end if it is still that process.
    pub(crate) struct Member(u32, String);

    impl Drop for Member {
        fn drop(&mut self) {
            let _ = identity::signal_if_same(self.0, &self.1, rustix::process::Signal::KILL);
        }
    }

    /// The group as found by its leader, which is then killed and reaped, and what is left in it.
    pub(crate) fn group() -> Result<(Found, Member)> {
        let mut leader = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 60 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()?;
        let mut line = String::new();
        if let Some(out) = leader.stdout.take() {
            std::io::BufReader::new(out).read_line(&mut line)?;
        }
        let started = |pid| identity::start_id(pid)?.ok_or_else(|| Error::other("no start time"));
        let pid = line.trim().parse().map_err(Error::other)?;
        let member = Member(pid, started(pid)?);
        let (pid, start) = (leader.id(), started(leader.id())?);
        let presence =
            identity::presence(Some(pid.into()), Some(&identity::boot_id()?), Some(&start))?;
        leader.kill()?;
        leader.wait()?;
        match presence {
            Presence::Ours(found) => Ok((found, member)),
            other => Err(Error::other(format!("not found: {other:?}"))),
        }
    }

    /// A leader's start time before that of [`slow_tree`]'s process, which so may be the attempt's.
    pub(crate) const BORN: &str = "500";

    /// A /proc tree with one unreadable process that is ending and never ends: every scan of it for an attempt whose
    /// leader started at [`BORN`] waits the whole of [`super::SETTLE_WITHIN`], which is no less than `HELD_FOR`.
    pub(crate) fn slow_tree() -> Result<tempfile::TempDir> {
        assert!(super::SETTLE_WITHIN >= identity::HELD_FOR);
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
        let dir = root.path().join("250");
        std::fs::create_dir_all(dir.join("environ"))?;
        std::fs::write(
            dir.join("stat"),
            "250 (probe) Z 1 250 250 0 -1 4227084 0 0 0 0 0 0 0 0 20 0 2 0 750 0",
        )?;
        let me = rustix::process::getuid().as_raw();
        std::fs::write(
            dir.join("status"),
            format!("Name:\tprobe\nTgid:\t250\nUid:\t{me}\t{me}\t{me}\t{me}\nThreads:\t2\n"),
        )?;
        Ok(root)
    }
}

#[cfg(test)]
mod dumpable_scan {
    //! DC-FLAKE35: a test that makes a process non-dumpable makes a process whose environment cannot be read, which
    //! may hold the proof of an attempt of another test in the same binary. Every source under `crates/` that can do
    //! so (the prctl by name or number, rustix's safe call, DCF35R-610) is on [`LISTED`] with its reason; a new one
    //! fails this scan, and so does an entry that no longer matches.

    use std::path::{Path, PathBuf};

    /// What makes a process non-dumpable in a source.
    const PATTERNS: &[&str] = &[
        "PR_SET_DUMPABLE",
        "prctl(4",
        "set_dumpable_behavior",
        "DumpableBehavior",
    ];

    /// (file under `crates/`, why).
    const LISTED: &[(&str, &str)] = &[
        (
            "hoh-app/src/host/processes.rs",
            "the M2R-500 and WD-03 unit tests start their own non-dumpable python3 (an Outside without a lineage); \
             this scan's patterns",
        ),
        (
            "hoh-app/src/host/origin/tests.rs",
            "a non-dumpable parent of sudo, to prove the origin probe reads no environment it cannot",
        ),
        (
            "hoh-app/tests/product.rs",
            "a comment on the watchdog test's residual; it starts no non-dumpable process",
        ),
        (
            "hoh-app/tests/proof_holders.rs",
            "DC-FLAKE35's decoys and an attempt's own non-dumpable orphan, each test holding the binary-wide lock \
             (DCF35R-403) and ending them by pid and start time (DCF35R-606)",
        ),
        (
            "hoh-app/tests/public_streams_live/observe.rs",
            "DC-S2D1-PROCREAD's non-dumpable fixtures (S2D1-R-300, R-401, the leak and leftover tests), each holding \
             observe::LOOKS exclusively while it lives and ended by closing its stdin and waiting",
        ),
    ];

    fn sources(dir: &Path, into: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, into);
            } else if path.extension().is_some_and(|e| e == "rs") {
                into.push(path);
            }
        }
    }

    #[test]
    fn test_sources_that_make_a_process_non_dumpable_are_listed_with_their_reason() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the crates directory");
        let mut files = Vec::new();
        sources(crates, &mut files);
        files.sort();
        assert!(
            files.len() > 100,
            "the scan lost its files: {}",
            files.len()
        );
        let found: Vec<String> = files
            .iter()
            .filter(|file| {
                std::fs::read_to_string(file)
                    .is_ok_and(|text| PATTERNS.iter().any(|p| text.contains(p)))
            })
            .map(|file| {
                file.strip_prefix(crates)
                    .expect("under crates")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let unlisted: Vec<&String> = found
            .iter()
            .filter(|f| !LISTED.iter().any(|(l, _)| l == f))
            .collect();
        let stale: Vec<&str> = LISTED
            .iter()
            .map(|(l, _)| *l)
            .filter(|l| !found.iter().any(|f| f == l))
            .collect();
        assert!(
            unlisted.is_empty() && stale.is_empty(),
            "sources that make a process non-dumpable, not listed: {unlisted:?}; listed, no longer matching: {stale:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_book_keeps_when_a_hold_began_until_a_scan_completes_and_drops_what_ended() {
        // DC-FLAKE35 option 3 (getRun's `proof_held`): an attempt's entry keeps `since` across the scans that find it
        // held, with the latest holders and `observed_at`; a scan that holds nothing removes it; a read lists only its
        // run's and drops an attempt that no longer starts or runs; an incomplete scan with no process is one
        // `scan_incomplete`.
        let book = HeldBook::default();
        let one = |pid| {
            Holders::held(vec![Holder::Process {
                pid,
                comm: "x".to_owned(),
                start_ticks: 7,
                started_at: None,
                reason: Reason::NotExcluded,
            }])
        };
        book.saw("R", "A1", &one(1));
        let first = book.of_run("R", |_| true);
        std::thread::sleep(Duration::from_millis(1100));
        book.saw("R", "A1", &one(2));
        book.saw("S", "B1", &one(3));
        let second = book.of_run("R", |_| true);
        assert_eq!(second.as_array().map(Vec::len), Some(1), "{second}");
        assert_eq!(second[0]["attempt_id"], "A1");
        assert_eq!(second[0]["since"], first[0]["since"], "{first} {second}");
        assert_ne!(second[0]["observed_at"], first[0]["observed_at"]);
        assert_eq!(second[0]["holders"][0]["pid"], 2);
        assert_eq!(second[0]["more"], 0);
        book.saw("R", "A1", &Holders::default());
        assert_eq!(book.of_run("R", |_| true), serde_json::json!([]));
        book.saw("R", "A2", &Holders::held(Vec::new()));
        assert_eq!(
            book.of_run("R", |_| true)[0]["holders"],
            serde_json::json!([{"reason": "scan_incomplete"}])
        );
        assert_eq!(book.of_run("R", |a| a != "A2"), serde_json::json!([]));
        assert_eq!(book.of_run("R", |_| true), serde_json::json!([]));
        let other = book.of_run("S", |_| true);
        assert_eq!(other.as_array().map(Vec::len), Some(1), "{other}");
        assert_eq!(other[0]["attempt_id"], "B1");
    }

    #[test]
    fn two_proofs_together_are_done_only_when_both_are() {
        // M2T06R-550 (decision 8d v6): the cgroup's proof and the marker scan's, on paths 2-4.
        use Proof::*;
        for (a, b, both_) in [
            (Done, Done, Done),
            (Done, Pending, Pending),
            (Pending, Done, Pending),
            (Pending, Pending, Pending),
            (Done, Incomplete, Incomplete),
            (Incomplete, Done, Incomplete),
            (Pending, Incomplete, Incomplete),
            (Incomplete, Pending, Incomplete),
            (Incomplete, Incomplete, Incomplete),
        ] {
            assert_eq!(both(a, b), both_, "{a:?} and {b:?}");
        }
    }

    #[test]
    fn a_stat_is_read_as_bytes_up_to_the_last_parenthesis() {
        // M2T06R-101: a name that is not UTF-8, and one with ") " in it.
        let mut line =
            b"42 (w\xffr) S 7 42 42 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 12345 0".to_vec();
        let p = parse_stat(42, &line).map(|p| (p.ppid, p.start));
        assert_eq!(p, Some((7, 12345)));
        line = b"43 (a) b) S 9 43 43 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 777 0".to_vec();
        assert_eq!(
            parse_stat(43, &line).map(|p| (p.ppid, p.start)),
            Some((9, 777))
        );
        assert!(parse_stat(44, b"44 no name").is_none());
    }

    /// Kills and reaps a process this test spawned. `group` signals the process group, so a shell and the child it
    /// backgrounded both end. Drop covers every return, including `?` and an early `Err`.
    struct Reap {
        child: std::process::Child,
        group: bool,
    }

    impl Reap {
        fn process(child: std::process::Child) -> Self {
            Self {
                child,
                group: false,
            }
        }

        fn group(child: std::process::Child) -> Self {
            Self { child, group: true }
        }

        fn id(&self) -> u32 {
            self.child.id()
        }
    }

    impl Drop for Reap {
        fn drop(&mut self) {
            let pid = self.child.id();
            if let Some(raw) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let signal = rustix::process::Signal::KILL;
                if self.group {
                    let _ = rustix::process::kill_process_group(raw, signal);
                } else {
                    let _ = rustix::process::kill_process(raw, signal);
                }
            }
            let _ = self.child.wait();
        }
    }

    fn same_process(pid: u32, start: u64) -> bool {
        match stat(Path::new("/proc"), pid) {
            Stat::Read(p) => p.start == start,
            _ => false,
        }
    }

    /// The start time of `pid` once `/proc` shows it, or an error when it never does.
    fn start_of(pid: u32) -> Result<u64, String> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Stat::Read(p) = stat(Path::new("/proc"), pid) {
                return Ok(p.start);
            }
            if Instant::now() > end {
                return Err(format!("pid {pid} had no stat"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_drop_guard_kills_and_waits_the_decoy_and_the_parent_group()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK34-52 / FLK34-01: letting the guard go, with no later kill, ends the decoy and the parent group and
        // reaps the children this process spawned. A zombie still has its start time, so a kill without a wait fails.
        use std::os::unix::process::CommandExt as _;
        let parent = Reap::group(
            std::process::Command::new("sh")
                .args(["-c", "sleep 30 & wait"])
                .process_group(0)
                .spawn()?,
        );
        let parent_pid = parent.id();
        let parent_start = start_of(parent_pid)?;
        let end = Instant::now() + Duration::from_secs(5);
        let child_pid = loop {
            let (all, _) = processes(Path::new("/proc"));
            if let Some(child) = all.iter().find(|p| p.ppid == parent_pid) {
                break child.pid;
            }
            if Instant::now() > end {
                return Err(format!("parent {parent_pid} grew no child").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let child_start = start_of(child_pid)?;
        let decoy = Reap::process(std::process::Command::new("sleep").args(["60"]).spawn()?);
        let decoy_pid = decoy.id();
        let decoy_start = start_of(decoy_pid)?;
        drop(decoy);
        drop(parent);
        // The shell and the decoy are this process's children: `wait` in the guard has reaped them. The shell's
        // sleep is not; the group signal has it exiting, and init reaps it. A kill that missed it leaves it running.
        let parent_alive = same_process(parent_pid, parent_start);
        let decoy_alive = same_process(decoy_pid, decoy_start);
        let child_by = Instant::now() + Duration::from_secs(2);
        let mut child_alive = same_process(child_pid, child_start);
        while child_alive && Instant::now() < child_by {
            std::thread::sleep(Duration::from_millis(10));
            child_alive = same_process(child_pid, child_start);
        }
        // The assertion is about the guard. If it did not reap, kill these exact pids so the red leaves nothing.
        for (pid, start, group) in [
            (parent_pid, parent_start, true),
            (child_pid, child_start, false),
            (decoy_pid, decoy_start, false),
        ] {
            if !same_process(pid, start) {
                continue;
            }
            if let Some(raw) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                if group {
                    let _ = rustix::process::kill_process_group(raw, rustix::process::Signal::KILL);
                } else {
                    let _ = rustix::process::kill_process(raw, rustix::process::Signal::KILL);
                }
                let _ = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty());
            }
        }
        assert!(
            !parent_alive && !child_alive && !decoy_alive,
            "drop left parent {parent_pid} alive={parent_alive} child {child_pid} alive={child_alive} decoy {decoy_pid} alive={decoy_alive}"
        );
        Ok(())
    }

    #[test]
    fn the_leader_roots_the_parent_chain_only_as_the_process_recorded()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-151: a process with a child, unmarked. Named as the leader with another start time (a pid reused), it
        // roots nothing; named with its own, its child is found and pinned.
        // FLK-03: the marker is this test's own. A fixed `p/A1` is what the adapter gates put on live processes
        // (`HOH_ATTEMPT_ID=p/A1`); a scan of real /proc then pins those too (one such process turned (0, 1) into
        // (1, 2); two, the (2, 3) seen under a full parallel run). The decoy keeps that fixed marker and must not
        // be pinned.
        use std::os::unix::process::CommandExt as _;
        let parent = Reap::group(
            std::process::Command::new("sh")
                .args(["-c", "sleep 30 & wait"])
                .process_group(0)
                .spawn()?,
        );
        let pid = parent.id();
        let end = Instant::now() + Duration::from_secs(5);
        let has_child = || {
            let (all, _) = processes(Path::new("/proc"));
            all.iter().any(|p| p.ppid == pid)
        };
        while !has_child() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let start = match stat(Path::new("/proc"), pid) {
            Stat::Read(p) => p.start,
            _ => 0,
        };
        // Held until its environment shows the foreign marker, then for the whole scan.
        let decoy = Reap::process(
            std::process::Command::new("sleep")
                .args(["60"])
                .env(ATTEMPT_ENV, "p/A1")
                .spawn()?,
        );
        let decoy_pid = decoy.id();
        let needle = format!("{ATTEMPT_ENV}=p/A1").into_bytes();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut visible = false;
        while Instant::now() < deadline {
            if std::fs::read(format!("/proc/{decoy_pid}/environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|e| e == needle))
            {
                visible = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !visible {
            return Err(format!("decoy {decoy_pid} never showed {ATTEMPT_ENV}=p/A1").into());
        }
        let marker = format!("flk03-{}-{pid}", std::process::id());
        let mut reused = Outside::new(&marker);
        reused.set_leader(Some(i64::from(pid)), Some(&(start + 1).to_string()));
        let _ = reused.scan();
        let mut recorded = Outside::new(&marker);
        recorded.set_leader(Some(i64::from(pid)), Some(&start.to_string()));
        let _ = recorded.scan();
        let pinned = (reused.pins.len(), recorded.pins.len());
        let reused_pids: Vec<u32> = reused.pins.iter().map(|p| p.pid).collect();
        let recorded_pids: Vec<u32> = recorded.pins.iter().map(|p| p.pid).collect();
        // `parent` and `decoy` are reaped by their drop guard, on this path and on every earlier return.
        drop(decoy);
        drop(parent);
        assert!(
            !reused_pids.contains(&decoy_pid) && !recorded_pids.contains(&decoy_pid),
            "the foreign p/A1 process {decoy_pid} was pinned: reused {reused_pids:?} recorded {recorded_pids:?}"
        );
        assert_eq!(
            pinned,
            (0, 1),
            "decoy {decoy_pid} reused {reused_pids:?} recorded {recorded_pids:?}"
        );
        Ok(())
    }

    #[test]
    fn a_marked_process_that_forks_and_exits_during_a_scan_leaves_its_child_found()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-200 (decision 8d v4): between the scan's listing and its reads of environments, the marked process
        // forks a child and exits, reaped. The child was not listed and its parent's environment is gone; the sweep of
        // the pids allocated meanwhile finds the child by its marker.
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        let marker = format!("test-{}/A2", std::process::id());
        let mut hopper = std::process::Command::new("python3")
            .args([
                "-c",
                "import os, signal, time\n\
                 def hop(*_):\n    if os.fork() == 0:\n        time.sleep(30)\n        os._exit(0)\n    os._exit(0)\n\
                 signal.signal(signal.SIGUSR1, hop)\nprint('ready', flush=True)\ntime.sleep(30)\n",
            ])
            .env(ATTEMPT_ENV, &marker)
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()?;
        let pid = hopper.id();
        let mut ready = String::new();
        std::io::BufReader::new(hopper.stdout.take().ok_or("no stdout")?).read_line(&mut ready)?;
        let child_of_hopper = std::sync::Arc::new(std::sync::Mutex::new(None::<u32>));
        let seen = child_of_hopper.clone();
        let mut outside = Outside::new(&marker);
        outside.after_listing = Some(Box::new(move || {
            if let Some(p) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(p, rustix::process::Signal::USR1);
            }
            let _ = hopper.wait();
            // Its child, found without the scan: in the hopper's group, which outlives it.
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                let (all, _) = processes(Path::new("/proc"));
                let found = all.iter().find(|p| {
                    p.pid != pid
                        && std::fs::read(format!("/proc/{}/stat", p.pid))
                            .is_ok_and(|s| parse_group(&s) == Some(pid))
                });
                if let Some(child) = found {
                    if let Ok(mut c) = seen.lock() {
                        *c = Some(child.pid);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }));
        let proof = outside.scan();
        let pinned: Vec<u32> = outside.pins.iter().map(|p| p.pid).collect();
        if let Some(group) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let child = child_of_hopper
            .lock()
            .map(|c| *c)
            .unwrap_or(None)
            .ok_or("no child")?;
        assert_eq!(pinned, [child], "the child forked during the scan");
        assert_eq!(proof, Proof::Pending);
        Ok(())
    }

    /// A process's group (`stat` field 5).
    fn parse_group(stat: &[u8]) -> Option<u32> {
        let end = stat.windows(2).rposition(|w| w == b") ")?;
        let fields: Vec<&[u8]> = stat.get(end + 2..)?.split(|b| *b == b' ').collect();
        std::str::from_utf8(fields.get(2)?).ok()?.parse().ok()
    }

    #[test]
    fn a_marked_process_that_cannot_be_pinned_makes_the_scan_incomplete()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-251: a marked process is listed but its pidfd cannot be opened (it is no real process here) while its
        // stat still reads: nothing is concluded.
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"1000\n")?;
        let dir = root.path().join("4000000");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("stat"),
            b"4000000 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9 0",
        )?;
        std::fs::write(dir.join("environ"), format!("{ATTEMPT_ENV}=p/A1\0"))?;
        let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
        assert_eq!(outside.scan(), Proof::Incomplete);
        assert_eq!(outside.scan(), Proof::Incomplete);
        Ok(())
    }

    #[test]
    fn a_stop_counts_only_its_own_scans_for_the_proof() -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-252: a scan before the group's stop found nothing; the stop still needs two scans of its own.
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"1000\n")?;
        let scans = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = scans.clone();
        let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
        outside.after_listing = Some(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        assert_eq!(outside.scan(), Proof::Pending);
        scans.store(0, std::sync::atomic::Ordering::SeqCst);
        let (steps, proof) = outside.stop(Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(
            (steps, proof),
            (Vec::<hoh_core::reconcile::SettleStep>::new(), Proof::Done)
        );
        assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn a_sweep_that_does_not_settle_leaves_the_scan_incomplete()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-351 (decision 8d step 3): between the listing and the sweep the allocations jump past the span limit,
        // or wrap around with too many pids; either way the scan proves nothing.
        for (jump, pid_max) in [(70_000_u64, 4_194_304_u64), (99_050, 100_000)] {
            let root = tempfile::tempdir()?;
            std::fs::create_dir_all(root.path().join("sys/kernel"))?;
            std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"1000\n")?;
            std::fs::write(root.path().join("sys/kernel/pid_max"), pid_max.to_string())?;
            let last = root.path().join("sys/kernel/ns_last_pid");
            let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
            // Each scan, `jump` pids are allocated after the first look (the second case wraps below pid_max).
            outside.after_listing = Some(Box::new(move || {
                let now: u64 = std::fs::read_to_string(&last)
                    .ok()
                    .and_then(|t| t.trim().parse().ok())
                    .unwrap_or(1000);
                let _ = std::fs::write(&last, ((now + jump) % pid_max).to_string());
            }));
            assert_eq!(outside.scan(), Proof::Incomplete, "{pid_max}");
            assert_eq!(outside.scan(), Proof::Incomplete, "{pid_max}");
        }
        Ok(())
    }

    #[test]
    fn a_scan_that_found_a_process_of_the_attempt_is_not_quiet_even_if_it_is_gone_by_its_end()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-300 (degraded proc mode): a marked process is found, then gone before it can be pinned (it may have
        // forked after the last look at the allocations); that scan does not count, so the next one is only the first.
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"1000\n")?;
        let dir = root.path().join("4000000");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("stat"),
            b"4000000 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9 0",
        )?;
        std::fs::write(dir.join("environ"), format!("{ATTEMPT_ENV}=p/A1\0"))?;
        let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
        let gone = dir.clone();
        outside.after_finding = Some(Box::new(move || {
            let _ = std::fs::remove_dir_all(&gone);
        }));
        assert_eq!(outside.scan(), Proof::Pending);
        assert_eq!(
            outside.scan(),
            Proof::Pending,
            "the scan that found it counted as quiet"
        );
        assert_eq!(outside.scan(), Proof::Done);
        Ok(())
    }

    #[test]
    fn a_process_whose_environment_cannot_be_read_is_read_by_its_threads()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-456 (M2T06R-301 in the degraded proc mode): its main thread exited, so its environ is refused; a
        // thread still running has the marker.
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir()?;
        let dir = root.path().join("500");
        std::fs::create_dir_all(dir.join("task/501"))?;
        std::fs::write(dir.join("environ"), b"")?;
        std::fs::set_permissions(dir.join("environ"), std::fs::Permissions::from_mode(0o000))?;
        std::fs::write(
            dir.join("task/501/environ"),
            format!("{ATTEMPT_ENV}=p/A1\0"),
        )?;
        let marker = format!("{ATTEMPT_ENV}=p/A1").into_bytes();
        let me = rustix::process::getuid().as_raw();
        let process = parse_stat(
            500,
            b"500 (tool) S 1 500 500 0 -1 0 0 0 0 0 0 0 0 0 20 0 2 0 900 0",
        )
        .ok_or("no stat")?;
        let found = marked_tri(root.path(), &process, &marker, me, &mut || {});
        let other = marked_tri(
            root.path(),
            &process,
            b"HOH_ATTEMPT_ID=other/A9",
            me,
            &mut || {},
        );
        std::fs::set_permissions(dir.join("environ"), std::fs::Permissions::from_mode(0o600))?;
        assert_eq!(found, Some(true));
        assert_eq!(other, Some(false));
        Ok(())
    }

    #[test]
    fn flake52_a_status_whose_name_is_not_utf8_still_gives_the_real_user()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK5152-R-200: the kernel copies a process's own name into `status` unescaped, and a name need not be UTF-8.
        // A process whose environment and threads' cannot be read (directories here: reads that fail) is shown another
        // user's by its `Uid:` line; its name must not make that line unreadable (it stayed unknown, so the tools scan
        // never proved the attempt's processes gone).
        let me = rustix::process::getuid().as_raw();
        let root = tree(&[(100, LEADER, MARKED)])?;
        let dir = root.path().join("300");
        std::fs::create_dir_all(dir.join("environ"))?;
        std::fs::create_dir_all(dir.join("task/300/environ"))?;
        let stat = b"300 (w\xffr) S 1 300 300 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0";
        std::fs::write(dir.join("stat"), stat)?;
        std::fs::write(dir.join("task/300/stat"), stat)?;
        let process = parse_stat(300, stat).ok_or("no stat")?;
        let marker = format!("{ATTEMPT_ENV}=p/A1").into_bytes();
        let status = |uid: u32| {
            [
                b"Name:\tw\xffr\nTgid:\t300\n".as_slice(),
                format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n").as_bytes(),
            ]
            .concat()
        };
        std::fs::write(dir.join("status"), status(me.wrapping_add(1)))?;
        assert_eq!(
            marked_tri(root.path(), &process, &marker, me, &mut || {}),
            Some(false),
            "another user's"
        );
        assert_eq!(
            tools(root.path(), (100, Some(500)), "p/A1", None),
            Tools::Absent
        );
        std::fs::write(dir.join("status"), status(me))?;
        assert_eq!(
            marked_tri(root.path(), &process, &marker, me, &mut || {}),
            None,
            "the host user's stays unknown"
        );
        assert_eq!(
            tools(root.path(), (100, Some(500)), "p/A1", None),
            Tools::Unknown
        );
        Ok(())
    }

    /// A /proc tree of its own: `(pid, stat after the pid, environment)` each.
    fn tree(processes: &[(u32, &str, &[u8])]) -> std::io::Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        for (pid, stat, environ) in processes {
            let dir = root.path().join(pid.to_string());
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("stat"), format!("{pid} {stat}"))?;
            std::fs::write(dir.join("environ"), environ)?;
        }
        Ok(root)
    }

    const MARKED: &[u8] = b"PATH=/bin\0HOH_ATTEMPT_ID=p/A1\0";
    const LEADER: &str = "(agent) S 1 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0";

    #[test]
    fn a_child_of_the_leader_is_a_tool_and_the_leader_alone_is_none()
    -> Result<(), Box<dyn std::error::Error>> {
        // Decision 19 item 4: the leader (pid 100, started at 500) carries the marker itself; a child of it runs.
        let alone = tree(&[
            (100, LEADER, MARKED),
            (7, "(init) S 0 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0", b""),
        ])?;
        assert_eq!(
            tools(alone.path(), (100, Some(500)), "p/A1", None),
            Tools::Absent
        );
        let child = "(sleep) S 100 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0";
        let with = tree(&[(100, LEADER, MARKED), (101, child, b"PATH=/bin\0")])?;
        assert_eq!(
            tools(with.path(), (100, Some(500)), "p/A1", None),
            Tools::Running
        );
        // A pid reused: the process at 100 is not the leader recorded, so its child is no tool of the attempt.
        assert_eq!(
            tools(with.path(), (100, Some(499)), "p/A2", None),
            Tools::Absent
        );
        Ok(())
    }

    #[test]
    fn a_marked_process_outside_the_leaders_tree_is_a_tool_and_a_zombie_is_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let moved = "(tool) S 1 300 300 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 800 0";
        let away = tree(&[(100, LEADER, MARKED), (300, moved, MARKED)])?;
        assert_eq!(
            tools(away.path(), (100, Some(500)), "p/A1", None),
            Tools::Running
        );
        // Another attempt's marker is not this one's.
        assert_eq!(
            tools(away.path(), (100, Some(500)), "p/A11", None),
            Tools::Absent
        );
        let zombie = "(sleep) Z 100 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0";
        let dead = tree(&[
            (100, LEADER, MARKED),
            (101, zombie, b""),
            (102, &zombie.replace("100 100 100", "1 102 102"), MARKED),
        ])?;
        assert_eq!(
            tools(dead.path(), (100, Some(500)), "p/A1", None),
            Tools::Absent
        );
        Ok(())
    }

    #[test]
    fn a_process_that_cannot_be_read_leaves_the_tools_unknown_unless_one_was_found()
    -> Result<(), Box<dyn std::error::Error>> {
        let unread = tree(&[(100, LEADER, MARKED), (200, "garbage", b"")])?;
        assert_eq!(
            tools(unread.path(), (100, Some(500)), "p/A1", None),
            Tools::Unknown
        );
        let child = "(sleep) S 100 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0";
        let found = tree(&[
            (100, LEADER, MARKED),
            (101, child, b""),
            (200, "garbage", b""),
        ])?;
        assert_eq!(
            tools(found.path(), (100, Some(500)), "p/A1", None),
            Tools::Running
        );
        Ok(())
    }

    /// A python3 process with `marker` (if any) in its environment running `code`, once it printed its first line.
    /// Started through the host's spawn ledger (no owner unless `marker`): a real attempt's proof in this test binary
    /// does not count its non-dumpable ones by (b1) (DC-FLAKE35); the `Outside` these tests build has no lineage, so it
    /// counts them as before.
    fn python(
        code: &str,
        marker: Option<&str>,
    ) -> std::io::Result<(hoh_core::spawn::Owned, String)> {
        let mut command = std::process::Command::new("python3");
        command.args(["-c", code]).env_remove(ATTEMPT_ENV);
        if let Some(marker) = marker {
            command.env(ATTEMPT_ENV, marker);
        }
        let mut child = hoh_core::spawn::Direct::plain().child(
            command
                .stdout(std::process::Stdio::piped())
                .stdin(std::process::Stdio::null()),
        )?;
        let mut line = String::new();
        if let Some(out) = child.stdout.take() {
            std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line)?;
        }
        Ok((child, line.trim().to_owned()))
    }

    /// A tool whose main thread has ended (a raw `exit` of that thread alone) while another of its threads runs; it
    /// says `running` once the main thread is gone.
    const THREAD_LIVES_ON: &str = "import ctypes, platform, threading, time
def work():
    time.sleep(0.3)
    print('running', flush=True)
    time.sleep(60)
threading.Thread(target=work).start()
ctypes.CDLL(None).syscall(ctypes.c_long({'x86_64': 60, 'aarch64': 93}[platform.machine()]), ctypes.c_long(0))";

    fn leader_of(pid: u32) -> (u32, Option<u64>) {
        match stat(Path::new("/proc"), pid) {
            Stat::Read(p) => (pid, Some(p.start)),
            _ => (pid, None),
        }
    }

    fn zombie(pid: u32) -> bool {
        matches!(stat(Path::new("/proc"), pid), Stat::Read(p) if p.zombie)
    }

    #[test]
    fn a_tool_whose_main_thread_ended_while_another_thread_runs_is_running()
    -> Result<(), Box<dyn std::error::Error>> {
        // WD-02: its thread group's leader is a zombie, its other thread runs the tool; found by its marker (it left
        // the leader's tree) and as a child of the leader.
        let marker = format!("p/WD02-{}", std::process::id());
        let (mut leader, _) = python(
            "print('up', flush=True); import time; time.sleep(60)",
            Some(&marker),
        )?;
        let (mut tool, said) = python(THREAD_LIVES_ON, Some(&marker))?;
        let marked = (
            said.clone(),
            zombie(tool.id()),
            tools(Path::new("/proc"), leader_of(leader.id()), &marker, None),
        );
        let _ = tool.kill();
        let _ = tool.wait();
        let spawn = format!(
            "import subprocess, sys; c = subprocess.Popen([sys.executable, '-c', {THREAD_LIVES_ON:?}], \
             stdout=subprocess.PIPE, text=True); print(c.stdout.readline().strip(), c.pid, flush=True); c.wait()"
        );
        let (mut parent, said) = python(&spawn, None)?;
        let child: u32 = said.split(' ').nth(1).unwrap_or_default().parse()?;
        let as_child = (
            said.split(' ').next().unwrap_or_default().to_owned(),
            zombie(child),
            tools(Path::new("/proc"), leader_of(parent.id()), &marker, None),
        );
        if let Some(pid) = rustix::process::Pid::from_raw(i32::try_from(child)?) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        let _ = parent.kill();
        let _ = parent.wait();
        let _ = leader.kill();
        let _ = leader.wait();
        assert_eq!(marked, ("running".to_owned(), true, Tools::Running));
        assert_eq!(as_child, ("running".to_owned(), true, Tools::Running));
        Ok(())
    }

    #[test]
    fn a_tool_of_the_same_user_whose_environment_cannot_be_read_is_unknown()
    -> Result<(), Box<dyn std::error::Error>> {
        // WD-03: PR_SET_DUMPABLE 0 makes its environment unreadable (EACCES); started after the leader by the same
        // user, it cannot be shown not to be the attempt's.
        let marker = format!("p/WD03-{}", std::process::id());
        let (mut leader, _) = python(
            "print('up', flush=True); import time; time.sleep(60)",
            Some(&marker),
        )?;
        let (mut tool, said) = python(
            "import ctypes, time; assert ctypes.CDLL(None).prctl(4, 0, 0, 0, 0) == 0; print('hidden', flush=True); \
             time.sleep(60)",
            Some(&marker),
        )?;
        let unreadable = std::fs::read(format!("/proc/{}/environ", tool.id()))
            .err()
            .map(|e| e.kind());
        let found = tools(Path::new("/proc"), leader_of(leader.id()), &marker, None);
        let _ = tool.kill();
        let _ = tool.wait();
        let _ = leader.kill();
        let _ = leader.wait();
        assert_eq!(said, "hidden");
        assert_eq!(unreadable, Some(std::io::ErrorKind::PermissionDenied));
        assert_eq!(found, Tools::Unknown);
        Ok(())
    }

    #[test]
    fn a_non_dumpable_orphan_of_the_attempt_leaves_the_outside_scan_incomplete()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2R-500 (the scan's side of WD-03): its leader ended, a process of the attempt, marked, outside its leader's
        // tree (a child of another parent here, as one re-parented to init), makes itself non-dumpable (PR_SET_DUMPABLE 0), so its
        // environment is refused (EACCES) though it is this user's and started after the leader. Its marker cannot be
        // read, so no scan may prove the attempt's processes gone while it runs: every scan is incomplete. Before, the
        // refusal read as "unmarked" and two scans gave Done while it ran.
        let marker = format!("p/M2R500-{}", std::process::id());
        let (mut leader, _) = python(
            "print('up', flush=True); import time; time.sleep(60)",
            Some(&marker),
        )?;
        let (mut orphan, said) = python(
            "import ctypes, time; assert ctypes.CDLL(None).prctl(4, 0, 0, 0, 0) == 0; print('hidden', flush=True); \
             time.sleep(60)",
            Some(&marker),
        )?;
        let unreadable = std::fs::read(format!("/proc/{}/environ", orphan.id()))
            .err()
            .map(|e| e.kind());
        let start = match stat(Path::new("/proc"), leader.id()) {
            Stat::Read(p) => Some(p.start.to_string()),
            _ => None,
        };
        // The leader has ended (the settle after its end), as recorded.
        let _ = leader.kill();
        let _ = leader.wait();
        let mut outside = Outside::new(&marker);
        outside.set_leader(Some(i64::from(leader.id())), start.as_deref());
        let proofs: Vec<Proof> = (0..3).map(|_| outside.scan()).collect();
        let _ = orphan.kill();
        let _ = orphan.wait();
        assert_eq!(said, "hidden");
        assert_eq!(unreadable, Some(std::io::ErrorKind::PermissionDenied));
        assert!(start.is_some(), "the leader's start was not read");
        assert_eq!(proofs, [Proof::Incomplete; 3]);
        Ok(())
    }

    #[test]
    fn a_later_unrelated_non_dumpable_process_of_this_user_holds_the_proof_in_proc_tracking()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2R-500's cost, measured: a process of this user unrelated to the attempt (unmarked, as a later login's sshd
        // session or a later ssh-agent), started after the leader and non-dumpable, cannot be told apart from one of
        // the attempt's that hid its marker. In /proc tracking every scan is incomplete while it runs (with a cgroup it
        // counts only inside the user's manager: the fake /proc test above, as where this one runs depends on the host).
        let marker = format!("p/M2R500-cost-{}", std::process::id());
        let (mut leader, _) = python(
            "print('up', flush=True); import time; time.sleep(60)",
            Some(&marker),
        )?;
        let (mut later, said) = python(
            "import ctypes, time; assert ctypes.CDLL(None).prctl(4, 0, 0, 0, 0) == 0; print('hidden', flush=True); \
             time.sleep(60)",
            None,
        )?;
        let start = match stat(Path::new("/proc"), leader.id()) {
            Stat::Read(p) => Some(p.start.to_string()),
            _ => None,
        };
        let _ = leader.kill();
        let _ = leader.wait();
        let mut outside = Outside::new(&marker);
        outside.set_leader(Some(i64::from(leader.id())), start.as_deref());
        let proc_mode = [outside.scan(), outside.scan()];
        let _ = later.kill();
        let _ = later.wait();
        assert_eq!(said, "hidden");
        assert!(start.is_some(), "the leader's start was not read");
        assert_eq!(proc_mode, [Proof::Incomplete; 2]);
        Ok(())
    }

    #[test]
    fn with_a_cgroup_an_unreadable_process_holds_the_proof_only_inside_the_users_manager()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2R-500 with the attempt's delegated cgroup (CTO decision, 2026-11-21): an unreadable process of this user
        // started after the leader could be one of the attempt's only inside the user's manager (user@<uid>.service),
        // where an attempt's process can move itself; one in a login session's scope (a later SSH login's sshd
        // session) or another system-owned cgroup is not counted. One whose cgroup cannot be read is counted, and so is
        // every one when the host's own cgroup does not show its user's manager. In /proc tracking each is counted. Its environment here is a directory: a read that fails.
        let me = rustix::process::getuid().as_raw();
        let host =
            format!("0::/user.slice/user-{me}.slice/user@{me}.service/app.slice/hoh.scope\n");
        let unreadable = |cgroup: Option<&str>| -> std::io::Result<tempfile::TempDir> {
            let root = tree(&[])?;
            std::fs::create_dir_all(root.path().join("sys/kernel"))?;
            std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
            std::fs::create_dir_all(root.path().join("self"))?;
            std::fs::write(root.path().join("self/cgroup"), &host)?;
            let dir = root.path().join("300");
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::create_dir_all(dir.join("task/300/environ"))?;
            let stat = "300 (sshd) S 1 300 300 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0";
            std::fs::write(dir.join("stat"), stat)?;
            std::fs::write(dir.join("task/300/stat"), stat)?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\tsshd\nTgid:\t300\nUid:\t{me}\t{me}\t{me}\t{me}\n"),
            )?;
            match cgroup {
                Some(cgroup) => std::fs::write(dir.join("cgroup"), cgroup)?,
                // A cgroup file that cannot be read.
                None => std::fs::create_dir_all(dir.join("cgroup"))?,
            }
            Ok(root)
        };
        let proofs = |root: &tempfile::TempDir, by_cgroup: bool| {
            let mut outside = Outside::new("p/A1")
                .by_cgroup(by_cgroup)
                .with_root(Some(root.path().to_owned()));
            outside.set_leader(Some(100), Some("500"));
            [outside.scan(), outside.scan()]
        };
        let session = unreadable(Some(&format!(
            "0::/user.slice/user-{me}.slice/session-3.scope\n"
        )))?;
        let system = unreadable(Some("0::/system.slice/ssh.service\n"))?;
        let manager = unreadable(Some(&format!(
            "0::/user.slice/user-{me}.slice/user@{me}.service/app.slice/x.scope\n"
        )))?;
        let unknown = unreadable(None)?;
        let done = [Proof::Pending, Proof::Done];
        assert_eq!(proofs(&session, true), done);
        assert_eq!(proofs(&system, true), done);
        assert_eq!(proofs(&manager, true), [Proof::Incomplete; 2]);
        assert_eq!(proofs(&unknown, true), [Proof::Incomplete; 2]);
        assert_eq!(proofs(&session, false), [Proof::Incomplete; 2]);
        // A host whose own view does not show its user's manager (another cgroup namespace's): nothing can be told.
        std::fs::write(
            session.path().join("self/cgroup"),
            "0::/app.slice/hoh.scope\n",
        )?;
        assert_eq!(proofs(&session, true), [Proof::Incomplete; 2]);
        Ok(())
    }

    #[test]
    fn an_unreadable_process_leaves_the_outside_scan_incomplete_unless_older_than_the_leader_or_another_users()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2R-500, as WD-03: a process whose environment and threads' cannot be read is unrelated to the attempt only
        // when it started before the leader as recorded (even once the leader is gone and no longer pinned), or its
        // real user is another; then two scans prove the attempt's processes gone. Else every scan is incomplete. With
        // no start recorded it is not counted (the stated residual of such a record). Its environment here is a
        // directory: a read that fails.
        let me = rustix::process::getuid().as_raw();
        let unreadable = |start: u32, uid: u32| -> std::io::Result<tempfile::TempDir> {
            let root = tree(&[])?;
            std::fs::create_dir_all(root.path().join("sys/kernel"))?;
            std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
            let dir = root.path().join("300");
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::create_dir_all(dir.join("task/300/environ"))?;
            let stat = format!("300 (tool) S 1 300 300 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0");
            std::fs::write(dir.join("stat"), &stat)?;
            std::fs::write(dir.join("task/300/stat"), &stat)?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\ttool\nTgid:\t300\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )?;
            Ok(root)
        };
        let proofs = |root: &tempfile::TempDir, leader: Option<&str>| {
            let mut outside = Outside::new("p/A1")
                .born(leader)
                .with_root(Some(root.path().to_owned()));
            // The leader recorded (pid 100) is gone: no pin, its start time kept.
            outside.set_leader(Some(100), leader);
            [outside.scan(), outside.scan()]
        };
        let (older, other, same) = (
            unreadable(400, me)?,
            unreadable(900, me.wrapping_add(1))?,
            unreadable(900, me)?,
        );
        assert_eq!(proofs(&older, Some("500")), [Proof::Pending, Proof::Done]);
        assert_eq!(proofs(&other, Some("500")), [Proof::Pending, Proof::Done]);
        assert_eq!(proofs(&same, Some("500")), [Proof::Incomplete; 2]);
        assert_eq!(proofs(&same, None), [Proof::Pending, Proof::Done]);
        Ok(())
    }

    #[test]
    fn an_unreadable_process_is_not_the_attempts_when_older_than_its_leader_or_another_users()
    -> Result<(), Box<dyn std::error::Error>> {
        // WD-03: what shows an unreadable process unrelated: it started before the leader (every process of the
        // attempt descends from it), or its real user is another (the attempt's run as the host's user; a set-user-id
        // tool keeps it). Else it is unknown. Its environment here is a directory: a read that fails.
        let me = rustix::process::getuid().as_raw();
        let unreadable = |start: u32, uid: u32| -> std::io::Result<tempfile::TempDir> {
            let root = tree(&[(100, LEADER, MARKED)])?;
            let dir = root.path().join("300");
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::create_dir_all(dir.join("task/300/environ"))?;
            let stat = format!("300 (tool) S 1 300 300 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0");
            std::fs::write(dir.join("stat"), &stat)?;
            std::fs::write(dir.join("task/300/stat"), &stat)?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\ttool\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )?;
            Ok(root)
        };
        let older = unreadable(400, me)?;
        let other = unreadable(900, me.wrapping_add(1))?;
        let same = unreadable(900, me)?;
        assert_eq!(
            [older.path(), other.path(), same.path()].map(|r| tools(
                r,
                (100, Some(500)),
                "p/A1",
                None
            )),
            [Tools::Absent, Tools::Absent, Tools::Unknown]
        );
        Ok(())
    }

    /// A process 300 of the host's user started after the leader whose environment cannot be read (a directory): its
    /// `stat` says `state` with `threads` threads and the flags `flags`; its threads' `(tid, stat state, flags)` are
    /// listed under task/, and its status counts `counted` threads.
    fn frozen(
        (state, flags, threads): (&str, u64, u32),
        listed: &[(u32, &str, u64)],
        counted: u32,
    ) -> std::io::Result<tempfile::TempDir> {
        let me = rustix::process::getuid().as_raw();
        let line = |tid: u32, state: &str, flags: u64, threads: u32| {
            format!(
                "{tid} (probe) {state} 1 300 300 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 {threads} 0 900 0"
            )
        };
        let root = tree(&[(100, LEADER, MARKED)])?;
        let dir = root.path().join("300");
        std::fs::create_dir_all(dir.join("environ"))?;
        std::fs::write(dir.join("stat"), line(300, state, flags, threads))?;
        for (tid, state, flags) in listed {
            std::fs::create_dir_all(dir.join(format!("task/{tid}/environ")))?;
            std::fs::write(
                dir.join(format!("task/{tid}/stat")),
                line(*tid, state, *flags, 1),
            )?;
        }
        std::fs::write(
            dir.join("status"),
            format!("Name:\tprobe\nUid:\t{me}\t{me}\t{me}\t{me}\nThreads:\t{counted}\n"),
        )?;
        Ok(root)
    }

    #[test]
    fn a_takeover_by_exec_or_an_exit_still_running_is_not_taken_for_an_end()
    -> Result<(), Box<dyn std::error::Error>> {
        // WDF-100: a non-leader exec (de_thread) hands the zombie leader's tid and start time to the execing thread.
        // Frozen at the moment Codex's schedule reached: the listing's stat said zombie with 2 threads (the leader and
        // the worker it started), the leader's task stat was read as Z, and by the count the worker had taken over
        // (Threads: 1, the same tid listed). Then a single-threaded process still exiting (PF_EXITING, not yet a
        // zombie). Neither has ended by one read; a zombie with one thread has.
        let exiting = 0x40_000C;
        let cases = [
            frozen(("Z", 0x40_800C, 2), &[(300, "Z", 0x40_800C)], 1)?,
            frozen(("R", exiting, 1), &[(300, "R", exiting)], 1)?,
            frozen(("Z", 0x40_800C, 1), &[(300, "Z", 0x40_800C)], 1)?,
        ];
        assert_eq!(
            cases
                .each_ref()
                .map(|r| tools(r.path(), (100, Some(500)), "p/A1", None)),
            [Tools::Unknown, Tools::Unknown, Tools::Absent]
        );
        Ok(())
    }

    /// The `stat` line of process 300 in [`frozen`]'s tree: `state`, `flags`, `threads` threads, started at `start`.
    fn stat_of(state: &str, flags: u64, threads: u32, start: u64) -> String {
        format!(
            "300 (probe) {state} 1 300 300 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 {threads} 0 {start} 0"
        )
    }

    /// [`tools_with`] on `root`, its pauses counted and the first one running `then` (what happened meanwhile).
    fn looked(root: &Path, then: impl FnOnce(&Path)) -> (Tools, usize) {
        let mut waits = 0;
        let mut then = Some(then);
        let found = tools_with(root, (100, Some(500)), "p/A1", None, &mut |_| {
            waits += 1;
            if let Some(then) = then.take() {
                then(&root.join("300"));
            }
        });
        (found, waits)
    }

    #[test]
    fn a_process_forked_while_the_scan_lets_an_exiting_one_end_is_looked_at_before_the_round_counts()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK07-01 (FLK-07 review round 1): a process whose environment cannot be read and whose main thread is a
        // zombie may run on in another thread (Z with 2 threads, as a real one showed with every thread's environment
        // refused).
        // The scan lets it end after its last look at the allocations; while it waits, the live thread forks a marked
        // child and the group ends. The child must be looked at before the round counts as quiet: else two such rounds
        // in a row (the child doing the same) say Done while a marked descendant lives. Covered here: the reviewer's
        // two-round chain, a child given a pid the scan listed before (pid_max wraps: another identity at a seen pid),
        // and a control where only an unrelated process is allocated during the wait (the round stays quiet, as the
        // load that FLK-07 fixed needs). A marked process of a tree of its own is found but cannot be pinned (no real
        // process has its pid and start), so a round that found one is Incomplete here: never Done.
        // The reviewer's chain: 300 ending forks marked 301 and ends; 301, ending in its turn, forks marked 302 and
        // ends.
        let (chain, root) = rounds(vec![
            (ending(300, 1200), fork(300, 301, MARKED)),
            (ending(301, 2301), fork(301, 302, MARKED)),
            (None, None),
        ])?;
        let alive = std::fs::read(root.path().join("302/environ"))? == MARKED;
        // A quiet round, then 300 ending forks its marked child at a fresh pid (301) and ends.
        let (fresh, _root) = rounds(vec![
            (None, None),
            (ending(300, 1200), fork(300, 301, MARKED)),
        ])?;
        // As above, but the child's pid is 250, one the listing showed as an unrelated process that has exited since
        // (pid_max 400: the allocations wrap from 300 to 250).
        let (reused, _root) = rounds(vec![
            (None, None),
            (ending(300, 1200), fork(300, 250, MARKED)),
        ])?;
        // Control: during the wait an unrelated process (no marker) is allocated and 300 ends: the round is quiet.
        let (unrelated, _root) = rounds(vec![
            (None, None),
            (ending(300, 1200), fork(300, 301, b"PATH=/bin\0")),
        ])?;
        // In order: the chain (and whether its marked descendant lives), a child forked during the wait, a child at a
        // pid listed before, an unrelated allocation during the wait.
        assert_eq!(
            ((chain, alive), fresh, reused, unrelated),
            (
                (vec![Proof::Incomplete; 3], true),
                vec![Proof::Pending, Proof::Incomplete],
                vec![Proof::Pending, Proof::Incomplete],
                vec![Proof::Pending, Proof::Done],
            )
        );
        Ok(())
    }

    #[test]
    fn a_process_forked_while_the_scan_waits_is_looked_at_whatever_the_pid_cursor_did_meanwhile()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK07-100 (FLK-07 review round 2): ns_last_pid is a cyclic allocation cursor. While a scan lets an ending
        // process end, the allocator may wrap round pid_max back to the same value (no change seen) or past it (only
        // the span since the old value looked at), and a marked child forked meanwhile sits outside what any reasoning
        // about the cursor looks at. After a wait the scan starts again from the listing (DC-FLK07), so the child is
        // looked at whatever the cursor did. The reviewer's two-round chains: 300 (ending) forks marked 290 and ends,
        // then 290 (ending in its turn) forks marked 291 and ends; the cursor stays at 300, or moves past it to 305,
        // then 310 (pid_max 400). Never Done while 291 lives (found but not pinnable in a tree of its own: Incomplete).
        let chain = |first: u32, second: u32| -> std::io::Result<(Vec<Proof>, bool)> {
            let (proofs, root) = rounds(vec![
                (ending(300, 1200), fork_to(300, 290, first, MARKED)),
                (ending(290, 2290), fork_to(290, 291, second, MARKED)),
                (None, None),
            ])?;
            let alive = std::fs::read(root.path().join("291/environ"))? == MARKED;
            Ok((proofs, alive))
        };
        let same = chain(300, 300)?;
        let past = chain(305, 310)?;
        // One round: a quiet round, then 300 forks marked 290 while the cursor wraps back to 300.
        let (once, _root) = rounds(vec![
            (None, None),
            (ending(300, 1200), fork_to(300, 290, 300, MARKED)),
        ])?;
        assert_eq!(
            (same, past, once),
            (
                (vec![Proof::Incomplete; 3], true),
                (vec![Proof::Incomplete; 3], true),
                vec![Proof::Pending, Proof::Incomplete],
            )
        );
        Ok(())
    }

    #[test]
    fn the_waits_of_one_scan_share_one_settle_budget_however_many_times_it_starts_again()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK07-101 (FLK-07 review round 2): the waits for ending processes are bounded per observation (100 ms,
        // docs/adr/ADR-022.md decision 19, WDF-100), not per batch. Here each ending process, at every `every`-th
        // pause, forks another unrelated ending one and ends, `generations` times; the last one then ends. Every wait
        // of the scan comes out of one budget: once it is spent and a pass still meets one ending, the scan is
        // Incomplete (as before FLK-07), never quiet. Gives the proof and the time waited in all.
        let scan = |generations: u32, every: u32| -> std::io::Result<(Proof, Duration)> {
            let root = tempfile::tempdir()?;
            std::fs::create_dir_all(root.path().join("sys/kernel"))?;
            std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
            std::fs::write(root.path().join("sys/kernel/pid_max"), b"4000\n")?;
            put(root.path(), 300, 1200, true, b"")?;
            let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
            outside.set_leader(Some(100), Some("500"));
            let (mut current, mut pauses, mut waited) = (300, 0, Duration::ZERO);
            let mut failed = Ok(());
            let proof = outside.scan_with(&mut |step| {
                waited += step;
                pauses += 1;
                if pauses % every != 0 || current == 0 {
                    return;
                }
                let next = || -> std::io::Result<u32> {
                    std::fs::remove_dir_all(root.path().join(current.to_string()))?;
                    if current - 300 >= generations {
                        return Ok(0);
                    }
                    let child = current + 1;
                    put(root.path(), child, 2000 + u64::from(child), true, b"")?;
                    std::fs::write(
                        root.path().join("sys/kernel/ns_last_pid"),
                        format!("{child}\n"),
                    )?;
                    Ok(child)
                };
                match next() {
                    Ok(child) => current = child,
                    Err(e) => failed = Err(e),
                }
            });
            failed?;
            Ok((proof, waited))
        };
        let step = SETTLE_STEP;
        assert_eq!(
            [scan(3, 1)?, scan(32, 1)?, scan(3, 10)?],
            [
                // Four waits of one step each, then a pass that meets none ending: the first quiet scan.
                (Proof::Pending, 4 * step),
                // The budget is spent after ten passes; the eleventh still meets one ending.
                (Proof::Incomplete, SETTLE_WITHIN),
                // The first one ends at the budget's last step; the pass after it meets the next one.
                (Proof::Incomplete, SETTLE_WITHIN),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_pass_looks_beside_itself_at_every_process_it_lists_reads_or_sweeps()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLAKE-14: on a machine with many processes any of the three can be the long one.
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
        for pid in [201, 202, 203] {
            put(root.path(), pid, 750, false, b"PATH=/bin\0")?;
        }
        let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
        let tree = root.path().to_owned();
        // Five pids are allocated after the listing; none is a process.
        outside.after_listing = Some(Box::new(move || {
            let _ = std::fs::write(tree.join("sys/kernel/ns_last_pid"), b"305\n");
        }));
        let mut looks = 0;
        let pass = outside.pass(&mut Beside {
            look: &mut || looks += 1,
            at: Instant::now(),
            every: Duration::ZERO,
        });
        assert!(pass.is_some_and(|p| p.complete && p.processes.len() == 3));
        // Listed: the three and `sys`; read: the three; swept: the five.
        assert_eq!(looks, 4 + 3 + 5);
        // One process with many threads, and one with many descendants, can be long too (FL14-R-201).
        put(root.path(), 201, 750, true, b"")?;
        for task in 1..=6 {
            std::fs::create_dir_all(root.path().join(format!("201/task/{task}")))?;
        }
        let (all, _) = processes(root.path());
        let me = rustix::process::getuid().as_raw();
        let mut looks = 0;
        if let Some(process) = all.iter().find(|p| p.pid == 201) {
            marked_tri(root.path(), process, b"X=1", me, &mut || looks += 1);
        }
        assert_eq!(looks, 6, "a thread each");
        let mut looks = 0;
        let mut beside = Beside {
            look: &mut || looks += 1,
            at: Instant::now(),
            every: Duration::ZERO,
        };
        assert_eq!(descendants(vec![1], &all, &mut beside).len(), 3);
        assert_eq!(looks, 4, "a parent each: 1 and its three");
        // And what it finds is pinned one by one (FL14-R-300): the one it finds here took longer than that to find.
        put(root.path(), 202, 750, false, b"HOH_ATTEMPT_ID=p/A1\0")?;
        let late = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let set = late.clone();
        outside.after_listing = None;
        outside.after_finding = Some(Box::new(move || {
            std::thread::sleep(2 * BESIDE_EVERY);
            set.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let mut looks = 0;
        outside.scan_by(&mut |_| {}, &mut || {
            looks += u32::from(late.load(std::sync::atomic::Ordering::SeqCst));
        });
        assert_eq!(looks, 1, "before it is pinned");
        Ok(())
    }

    /// A change to a /proc tree, made before a scan or at its first pause.
    type Step = Box<dyn FnOnce(&Path) -> std::io::Result<()>>;

    /// Scans of a tree holding an unrelated process (250; ns_last_pid 300, pid_max 400) for the attempt with leader 100
    /// started at 500, each `(before, during)`: what happens before the scan and at its first pause; their proofs, and
    /// the tree.
    fn rounds(
        plan: Vec<(Option<Step>, Option<Step>)>,
    ) -> std::io::Result<(Vec<Proof>, tempfile::TempDir)> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
        std::fs::write(root.path().join("sys/kernel/pid_max"), b"400\n")?;
        put(root.path(), 250, 750, false, b"PATH=/bin\0")?;
        let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
        outside.set_leader(Some(100), Some("500"));
        let mut proofs = Vec::new();
        for (before, during) in plan {
            if let Some(before) = before {
                before(root.path())?;
            }
            let mut during = during;
            let mut failed = Ok(());
            proofs.push(outside.scan_with(&mut |_| {
                if let Some(during) = during.take() {
                    failed = during(root.path());
                }
            }));
            failed?;
        }
        Ok((proofs, root))
    }

    /// `pid`, started at `start`, ending: its main thread a zombie, another thread running, no environment readable.
    fn ending(pid: u32, start: u64) -> Option<Step> {
        Some(Box::new(move |root: &Path| {
            put(root, pid, start, true, b"")
        }))
    }

    /// `parent` forks `child` with `environ` (the allocation shows in ns_last_pid) and ends.
    fn fork(parent: u32, child: u32, environ: &'static [u8]) -> Option<Step> {
        fork_to(parent, child, child, environ)
    }

    /// [`fork`], ns_last_pid reading `cursor` afterwards: the allocator may have wrapped round pid_max meanwhile, to the
    /// same value or past it (FLK07-100).
    fn fork_to(parent: u32, child: u32, cursor: u32, environ: &'static [u8]) -> Option<Step> {
        Some(Box::new(move |root: &Path| {
            put(root, child, 2000 + u64::from(child), false, environ)?;
            std::fs::write(root.join("sys/kernel/ns_last_pid"), format!("{cursor}\n"))?;
            std::fs::remove_dir_all(root.join(parent.to_string()))
        }))
    }

    /// `pid` started at `start` in the /proc tree `root`, the host's user's: ending (its main thread a zombie, another
    /// thread running, no environment readable) or running with `environ`.
    fn put(root: &Path, pid: u32, start: u64, ending: bool, environ: &[u8]) -> std::io::Result<()> {
        let me = rustix::process::getuid().as_raw();
        let dir = root.join(pid.to_string());
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let (state, flags, threads) = if ending {
            ("Z", 0x40_800C, 2)
        } else {
            ("S", 0x40_0000, 1)
        };
        std::fs::write(
            dir.join("stat"),
            format!(
                "{pid} (probe) {state} 1 {pid} {pid} 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 {threads} 0 {start} 0"
            ),
        )?;
        std::fs::write(
            dir.join("status"),
            format!(
                "Name:\tprobe\nTgid:\t{pid}\nUid:\t{me}\t{me}\t{me}\t{me}\nThreads:\t{threads}\n"
            ),
        )?;
        if ending {
            std::fs::create_dir_all(dir.join("environ"))
        } else {
            std::fs::write(dir.join("environ"), environ)
        }
    }

    #[test]
    fn an_exiting_process_that_cannot_be_read_holds_no_proof_once_one_read_shows_it_ended_within_the_settle_time()
    -> Result<(), Box<dyn std::error::Error>> {
        // FLK-07 (docs/adr/ADR-021.md decision 8d, M2R-500: "the same rule as the watchdog's WD-03"; its corrections of
        // 2026-11-17 in docs/adr/ADR-022.md decision 19, WDF-100): a process of the host's user started after the
        // leader that is exiting (PF_EXITING, 0x4 in its stat's flags; past its memory, not yet a zombie) refuses
        // /proc/<pid>/environ, and unrelated processes of that user exit all the time: under load every scan of a
        // product test run met one, so the attempt's proof stayed incomplete through its stop, the runner recorded
        // runner.unreaped and the attempt stayed RUNNING with its slot (product.rs cases that never settled). Such a
        // process is let end as the watchdog lets it: no part of the proof once one stat read shows it gone, its pid
        // another's, or a zombie with one thread, within the settle time; else the scan proves nothing, as before.
        // Process 300 here, started at 900, after the leader recorded at 500; the settle wait is the hold point.
        let me = rustix::process::getuid().as_raw();
        let exiting = 0x40_000C;
        const ZOMBIE: u64 = 0x40_800C;
        let proofs = |(state, flags, threads): (&str, u64, u32),
                      then: fn(&Path)|
         -> std::io::Result<([Proof; 2], usize)> {
            let root = tree(&[])?;
            std::fs::create_dir_all(root.path().join("sys/kernel"))?;
            std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"300\n")?;
            let dir = root.path().join("300");
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::write(dir.join("stat"), stat_of(state, flags, threads, 900))?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\tprobe\nUid:\t{me}\t{me}\t{me}\t{me}\nThreads:\t{threads}\n"),
            )?;
            let mut outside = Outside::new("p/A1").with_root(Some(root.path().to_owned()));
            outside.set_leader(Some(100), Some("500"));
            let mut waits = 0;
            let mut then = Some(then);
            let first = outside.scan_with(&mut |_| {
                waits += 1;
                if let Some(then) = then.take() {
                    then(&dir);
                }
            });
            let second = outside.scan_with(&mut |_| waits += 1);
            Ok(([first, second], waits))
        };
        let cases = [
            // Exiting, then a zombie with one thread.
            proofs(("R", exiting, 1), |d| {
                let _ = std::fs::write(d.join("stat"), stat_of("Z", ZOMBIE, 1, 900));
            })?,
            // Exiting, then reaped.
            proofs(("R", exiting, 1), |d| {
                let _ = std::fs::remove_dir_all(d);
            })?,
            // Exiting, then reaped and its pid given to another process, one whose environment reads.
            proofs(("R", exiting, 1), |d| {
                let _ = std::fs::remove_dir_all(d.join("environ"));
                let _ = std::fs::write(d.join("environ"), b"PATH=/bin\0");
                let _ = std::fs::write(d.join("stat"), stat_of("S", 0, 1, 950));
            })?,
            // Its main thread exiting while another thread runs on: never ends within the settle time.
            proofs(("R", exiting, 2), |_| {})?,
            // Not exiting at all (PR_SET_DUMPABLE=0 refuses the same way): incomplete at once, no wait.
            proofs(("S", 0x40_0000, 1), |_| {})?,
        ];
        let steps = (SETTLE_WITHIN.as_millis() / SETTLE_STEP.as_millis()) as usize;
        assert_eq!(
            cases,
            [
                ([Proof::Pending, Proof::Done], 1),
                ([Proof::Pending, Proof::Done], 1),
                ([Proof::Pending, Proof::Done], 1),
                ([Proof::Incomplete, Proof::Incomplete], 2 * steps),
                ([Proof::Incomplete, Proof::Incomplete], 0),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_process_that_is_exiting_is_no_tool_once_one_read_shows_it_ended_within_the_settle_time()
    -> Result<(), Box<dyn std::error::Error>> {
        // Decision 19's corrections of 2026-11-17: on Linux a process that is exiting (PF_EXITING, 0x4 in its stat's
        // flags; past its memory, not yet a zombie) refuses /proc/<pid>/environ, and unrelated processes of the host's
        // user exit all the time. One that cannot be read and is exiting or a zombie is let end: it is no tool once one
        // stat read shows it gone, its pid another's, or a zombie with one thread; else, after the settle time, it is
        // unknown. The flags are what a real exiting process showed (0x40000C).
        let exiting = 0x40_000C;
        let zombie = 0x40_800C;
        let write = |dir: &Path, line: String| {
            let _ = std::fs::write(dir.join("stat"), line);
        };
        let cases = [
            // Exiting, then a zombie with one thread.
            looked(frozen(("R", exiting, 1), &[], 1)?.path(), |d| {
                write(d, stat_of("Z", zombie, 1, 900));
            }),
            // Exiting, then reaped.
            looked(frozen(("R", exiting, 1), &[], 1)?.path(), |d| {
                let _ = std::fs::remove_dir_all(d);
            }),
            // Exiting, then reaped and its pid given to another process.
            looked(frozen(("R", exiting, 1), &[], 1)?.path(), |d| {
                write(d, stat_of("S", 0, 1, 950));
            }),
            // A zombie main thread whose other thread then ends too.
            looked(frozen(("Z", zombie, 2), &[], 2)?.path(), |d| {
                write(d, stat_of("Z", zombie, 1, 900));
            }),
            // Its main thread exiting while another thread runs on: never ends within the settle time.
            looked(frozen(("R", exiting, 2), &[], 2)?.path(), |_| {}),
            // Not exiting at all (PR_SET_DUMPABLE=0 refuses the same way): unknown at once, no wait.
            looked(frozen(("S", 0x40_0000, 1), &[], 1)?.path(), |_| {}),
        ];
        let steps = (SETTLE_WITHIN.as_millis() / SETTLE_STEP.as_millis()) as usize;
        assert_eq!(
            cases,
            [
                (Tools::Absent, 1),
                (Tools::Absent, 1),
                (Tools::Absent, 1),
                (Tools::Absent, 1),
                (Tools::Unknown, steps),
                (Tools::Unknown, 0)
            ]
        );
        Ok(())
    }

    #[test]
    fn too_many_processes_to_let_end_or_a_look_already_unknown_waits_for_none()
    -> Result<(), Box<dyn std::error::Error>> {
        // WDF-250: the settle set's bound and its skip are pinned. One more exiting, unreadable process of the host's
        // user than SETTLE_AT_MOST is unknown at once, with no wait; and a look already unknown (here a live process
        // that cannot be read) does not wait for the exiting one beside it.
        let me = rustix::process::getuid().as_raw();
        let exiting = |root: &Path, pid: u32, state: &str, flags: u64| -> std::io::Result<()> {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::write(
                dir.join("stat"),
                format!(
                    "{pid} (probe) {state} 1 {pid} {pid} 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 1 0 900 0"
                ),
            )?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\tprobe\nUid:\t{me}\t{me}\t{me}\t{me}\n"),
            )
        };
        let many = tree(&[(100, LEADER, MARKED)])?;
        for i in 0..=SETTLE_AT_MOST {
            exiting(many.path(), 300 + u32::try_from(i)?, "R", 0x40_000C)?;
        }
        let beside = tree(&[(100, LEADER, MARKED)])?;
        exiting(beside.path(), 300, "R", 0x40_000C)?;
        exiting(beside.path(), 301, "S", 0x40_0000)?;
        let count = |root: &Path| {
            let mut waits = 0;
            let found = tools_with(root, (100, Some(500)), "p/A1", None, &mut |_| waits += 1);
            (found, waits)
        };
        assert_eq!(
            (count(many.path()), count(beside.path())),
            ((Tools::Unknown, 0), (Tools::Unknown, 0))
        );
        Ok(())
    }

    #[test]
    fn what_a_look_met_counts_the_processes_that_did_not_end()
    -> Result<(), Box<dyn std::error::Error>> {
        // T04GB1-R-250: of two unreadable processes that are let end, one ends at the first pause. The look cannot tell
        // because of the other, and that one alone is what it met.
        let me = rustix::process::getuid().as_raw();
        let stat = |pid: u32, state: &str, threads: u32| {
            format!(
                "{pid} (probe) {state} 1 {pid} {pid} 0 -1 {} 0 0 0 0 0 0 0 0 20 0 {threads} 0 900 0",
                0x40_000C
            )
        };
        let tree = tree(&[(100, LEADER, MARKED)])?;
        for pid in [300, 301] {
            let dir = tree.path().join(pid.to_string());
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::write(dir.join("stat"), stat(pid, "R", 1))?;
            std::fs::write(
                dir.join("status"),
                format!("Name:\tprobe\nUid:\t{me}\t{me}\t{me}\t{me}\n"),
            )?;
        }
        let ends = tree.path().join("300/stat");
        let found = tools_with(tree.path(), (100, Some(500)), "p/A1", None, &mut |_| {
            let _ = std::fs::write(&ends, stat(300, "Z", 1));
        });
        assert_eq!(found, Tools::Unknown);
        #[cfg(debug_assertions)]
        assert_eq!(
            scanned(),
            Some(ToolScan {
                complete: true,
                unreadable: 1,
                found: 0
            })
        );
        Ok(())
    }

    #[test]
    fn a_zombie_whose_worker_takes_it_over_by_exec_is_never_taken_for_ended()
    -> Result<(), Box<dyn std::error::Error>> {
        // WDF-100, Codex's two phases through the settle seam. Phase one, the listing: the main thread has exited (a
        // zombie) after starting a worker, so the stat shows 2 threads. Phase two, while it is let end: the worker
        // execs, taking over the pid and its start time (de_thread), and runs alone (one thread, not a zombie). No
        // read ever shows an end, so it stays unknown; had the worker ended instead, it is no tool.
        let zombie = 0x40_800C;
        let takeover = looked(frozen(("Z", zombie, 2), &[], 2)?.path(), |d| {
            let _ = std::fs::write(d.join("stat"), stat_of("S", 0x40_0000, 1, 900));
        });
        let ends = looked(frozen(("Z", zombie, 2), &[], 2)?.path(), |d| {
            let _ = std::fs::write(d.join("stat"), stat_of("Z", zombie, 1, 900));
        });
        let steps = (SETTLE_WITHIN.as_millis() / SETTLE_STEP.as_millis()) as usize;
        assert_eq!(
            (takeover, ends),
            ((Tools::Unknown, steps), (Tools::Absent, 1))
        );
        Ok(())
    }

    #[test]
    fn a_scan_that_could_not_read_a_process_proves_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-101 (decision 8d): a /proc tree with a process whose stat cannot be understood; however often it is
        // scanned, nothing is concluded (no Done), and once that process is gone two scans prove it.
        let root = tempfile::tempdir()?;
        let write = |pid: &str, stat: &[u8]| -> std::io::Result<()> {
            std::fs::create_dir_all(root.path().join(pid))?;
            std::fs::write(root.path().join(pid).join("stat"), stat)?;
            std::fs::write(root.path().join(pid).join("environ"), b"PATH=/bin\0")
        };
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"101\n")?;
        write(
            "100",
            b"100 (sh) S 1 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0",
        )?;
        write("101", b"garbage")?;
        let mut outside = Outside::new("p/A1");
        outside.root = root.path().to_owned();
        for _ in 0..3 {
            assert_eq!(outside.scan(), Proof::Incomplete);
        }
        std::fs::remove_dir_all(root.path().join("101"))?;
        assert_eq!(outside.scan(), Proof::Pending);
        assert_eq!(outside.scan(), Proof::Done);
        Ok(())
    }

    #[test]
    fn a_process_whose_name_is_not_utf8_is_read_and_found_by_its_marker()
    -> Result<(), Box<dyn std::error::Error>> {
        // M2T06R-101: a script named with a byte 0xff (its process is named after it); before, its stat could not be
        // read as text and the scan skipped it.
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::process::CommandExt as _;
        // A link to /bin/sh named w\xffr (the process is named after the path it was started by); no file is written and
        // then executed, so a parallel test's fork cannot make it busy (M2T06R-354).
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(std::ffi::OsStr::from_bytes(b"w\xffr"));
        std::os::unix::fs::symlink("/bin/sh", &path)?;
        let marker = format!("test-{}/A1", std::process::id());
        let mut child = std::process::Command::new(&path)
            .args(["-c", "while :; do sleep 1; done"])
            .env(ATTEMPT_ENV, &marker)
            .process_group(0)
            .spawn()?;
        let pid = child.id();
        let end = Instant::now() + Duration::from_secs(5);
        while !std::fs::read(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.windows(3).any(|w| w == b"w\xffr"))
        {
            if Instant::now() > end {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let named = std::fs::read(format!("/proc/{pid}/stat"))?;
        let mut outside = Outside::new(&marker);
        let proof = outside.scan();
        let pinned: Vec<u32> = outside.pins.iter().map(|p| p.pid).collect();
        if let Some(group) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.wait();
        assert!(
            std::str::from_utf8(&named).is_err(),
            "the precondition: a name that is not UTF-8"
        );
        assert!(pinned.contains(&pid), "{pinned:?} lacks {pid}");
        assert_eq!(proof, Proof::Pending);
        Ok(())
    }
}
