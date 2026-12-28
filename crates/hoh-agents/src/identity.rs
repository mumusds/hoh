//! Process identity (REQ-041 b3, docs/adr/ADR-019.md decision 4). A recorded pid names an attempt's process only
//! together with the boot it ran in (`/proc/sys/kernel/random/boot_id`) and its start time (field 22 of
//! `/proc/<pid>/stat`, clock ticks since boot): a reused pid, or one from before a reboot, is another process and gets
//! no signal. A process found to be ours is held by a pidfd opened before its start time is read again, so the check
//! and every later signal to it name the same process.
//!
//! Its process group (id = its pid) is the attempt's for as long as that number stays in use (decision 8, design
//! correction 4): the kernel frees a number only when no process uses it as a pid, process group or session id, so
//! while the leader is unreaped it holds the number itself and after its reap the members left in its group hold it.
//! Whether the group is empty is asked of the kernel (`kill(-pgid, 0)` gives ESRCH), never read from a scan of
//! `/proc`, which is no atomic snapshot (M2T05R-300).
//!
//! This is for processes this host did not start (an old host's agents after a kill -9); [`crate::process`]
//! supervises the ones it starts.

use rustix::process::{
    Pid, PidfdFlags, Signal, kill_process_group, pidfd_open, pidfd_send_signal,
    test_kill_process_group,
};
use std::cell::Cell;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

/// What names one process: its pid within one boot, started at one time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub pid: u32,
    pub boot_id: String,
    /// The start time in clock ticks since boot, as decimal text (`attempts.process_start_id`).
    pub start_id: String,
}

/// This machine's current boot.
pub fn boot_id() -> io::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

/// The fields of a `/proc/<pid>/stat` after its parenthesised command name, from field 3 (state) on. The command name
/// is any bytes but NUL (not necessarily UTF-8, and it may hold `)`), so the file is read as bytes and only what follows
/// its last `)` is taken, which is ASCII (M2T06R-500).
pub fn after_command_name(stat: &[u8]) -> Option<&str> {
    let at = stat.iter().rposition(|&b| b == b')')?;
    std::str::from_utf8(&stat[at + 1..]).ok()
}

/// The start time of process `pid`, `None` when /proc has no entry for it (which alone proves nothing: /proc can hide
/// a live process, M2T06R-800): no entry by the lookup (`ENOENT`), or none by the read (`ESRCH`: the lookup found the
/// entry, then the kernel released the task before the read, so `proc_single_show`, reading the open dentry, finds no
/// task of that pid: a read racing a reap, FLAKE-33. The number may be a thread's, released while its process lives;
/// the callers pass none but a thread group leader's). What `None` proves is the kernel's to say, never this read's:
/// [`find_with_open`] asks the pidfd it holds ([`unread_start`]).
pub fn start_id(pid: u32) -> io::Result<Option<String>> {
    start_id_from(std::fs::read(format!("/proc/{pid}/stat")), pid)
}

/// [`start_id`] of one read of `/proc/<pid>/stat`.
fn start_id_from(read: io::Result<Vec<u8>>, pid: u32) -> io::Result<Option<String>> {
    let stat = match read {
        Ok(stat) => stat,
        Err(e) if no_entry(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    // After the parenthesised command name the fields start at field 3 (state); the start time is field 22.
    let rest = after_command_name(&stat)
        .ok_or_else(|| io::Error::other(format!("/proc/{pid}/stat has no command name")))?;
    rest.split_whitespace()
        .nth(19)
        .map(|field| Some(field.to_owned()))
        .ok_or_else(|| io::Error::other(format!("/proc/{pid}/stat has no start time")))
}

/// Whether a failed read of `/proc/<pid>/stat` says the process has no entry there: `ENOENT`, or `ESRCH`, the read's
/// answer once its lookup found the entry and the kernel released the task before the read (FLAKE-33). Any other
/// failure says nothing and stays an error.
fn no_entry(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

/// Whether process `pid` has ended as a whole, judged from outside: a process that is no child of this one, or a child
/// that other code of this process reaps (ADR-022 decision 10, the convention for observing processes in tests,
/// version 2 as revised after review rounds 3 and 4; a child this code waits for itself is judged by [`child_ended`]): no process has the number (`pidfd_open`
/// gives no process); or, when `start` is given, the start time read once the pidfd is held is another (the recorded
/// process is gone, its number another's, whatever that one's state: CIR-101); or the pidfd is readable, which the
/// kernel makes it once the thread group's leader has exited and no other thread of it is left (`pidfd_poll`). A
/// stat's state letter is never read for it: Z or X tells of the task read, which can be a leader gone before its
/// threads (CIR-002) or the old leader being released (CIR-100). Exact for a process that execs, if at all, from its
/// main thread; while a thread other than the main one execs, the kernel's lockless pidfd_poll can still meet the old
/// leader and read as ended (CIR-200: 9 early answers in about 350 million polls, .hoh-dev/evidence/
/// ci-reliability-r3-kernel/), and no unprivileged lookup closes that window. For a child of this process the parent's
/// own view is exact: [`child_ended`]. Any other failed look is an error, never "ended" (M2T07R-1151).
pub fn ended(pid: u32, start: Option<&str>) -> io::Result<bool> {
    let raw = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other(format!("{pid} is no process id")))?;
    let pidfd = match pidfd_open(raw, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(e) if no_process(e) => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    // Read once the pidfd is held: the same start time then names the process the pidfd holds (a number goes to
    // another process only once its holder is reaped, and a start time is never one's twice).
    if let Some(start) = start
        && start_differs_in(std::path::Path::new("/proc"), pid, start)?
    {
        return Ok(true);
    }
    exited(&pidfd)
}

/// Whether `pid`, a child of this process not yet reaped, has ended as a whole: the parent's own view
/// (`waitid(P_PID, WEXITED | WNOHANG | WNOWAIT)`, which leaves it unreaped). The kernel reports a child's exit to its
/// parent under the tasklist lock and only once its thread group is empty, so a thread's exec never reads as an end
/// (0 early answers in about 94 million looks while 350 million pidfd polls gave 9; CIR-200). A child already reaped,
/// or a process that is no child of this one, is an error (ECHILD), never "ended".
pub fn child_ended(pid: u32) -> io::Result<bool> {
    let raw = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other(format!("{pid} is no process id")))?;
    let options = rustix::process::WaitIdOptions::EXITED
        | rustix::process::WaitIdOptions::NOHANG
        | rustix::process::WaitIdOptions::NOWAIT;
    // Only an end counts: a tracer of the child can be told of a ptrace stop too (CLD_TRAPPED) without asking for
    // stops (CIR-300).
    Ok(
        rustix::process::waitid(rustix::process::WaitId::Pid(raw), options)?
            .is_some_and(|status| status.exited() || status.killed() || status.dumped()),
    )
}

/// Whether the process `pidfd` holds (opened while it was `pid`'s, unreaped) has been reaped: its fdinfo shows no pid
/// any more. Pinned to that process, so a number taken again since reads as reaped all the same, never as alive; an
/// fdinfo that cannot be read or tells nothing is an error (CIR-201).
pub fn reaped_held(pidfd: &OwnedFd, pid: u32) -> io::Result<bool> {
    match pidfd_leader(pidfd, pid) {
        Leader::Reaped => Ok(true),
        Leader::Unreaped => Ok(false),
        Leader::Unknown => Err(io::Error::other(format!(
            "the pidfd of process {pid} tells nothing of it"
        ))),
    }
}

/// Whether the process `pidfd` holds has ended as a whole: the pidfd is readable once its thread group's leader has
/// exited and no other thread is left (a zombie counts as ended; see [`ended`]).
pub fn exited(pidfd: &OwnedFd) -> io::Result<bool> {
    let mut fds = [rustix::event::PollFd::new(
        pidfd,
        rustix::event::PollFlags::IN,
    )];
    let now = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    Ok(rustix::event::poll(&mut fds, Some(&now))? > 0)
}

/// Whether the process with number `pid` under the /proc at `proc` has a start time other than `start`, or none (its
/// stat gone: ENOENT, or ESRCH while it is being reaped). A stat that cannot be read for another reason, or read
/// without its start time, is an error. Read as bytes; only the fields after the command name are taken.
fn start_differs_in(proc: &std::path::Path, pid: u32, start: &str) -> io::Result<bool> {
    let path = proc.join(pid.to_string()).join("stat");
    let stat = match std::fs::read(&path) {
        Ok(stat) => stat,
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            return Ok(true);
        }
        Err(e) => return Err(e),
    };
    // Fields after the parenthesised command name: field 3 (state) on; the start time is field 22.
    let now = after_command_name(&stat)
        .and_then(|rest| rest.split_whitespace().nth(19))
        .ok_or_else(|| {
            io::Error::other(format!(
                "{} cannot be read as a stat: {:?}",
                path.display(),
                String::from_utf8_lossy(&stat[..stat.len().min(512)])
            ))
        })?;
    Ok(now != start)
}

/// Send `signal` to process `pid` only while it is still the one started at `start` (for tests): the pidfd is opened
/// first and the start time read after it, so the signal goes to the process checked and never to a number taken
/// again since (ADR-022 decision 10, v2; CIR-103, -152). Whether it was sent; a process gone, or another's number, gets
/// nothing.
pub fn signal_if_same(pid: u32, start: &str, signal: Signal) -> io::Result<bool> {
    let raw = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other(format!("{pid} is no process id")))?;
    let pidfd = match pidfd_open(raw, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(e) if no_process(e) => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if start_differs_in(std::path::Path::new("/proc"), pid, start)? {
        return Ok(false);
    }
    match pidfd_send_signal(pidfd.as_fd(), signal) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Whether process `pid` is reaped: /proc has no entry for it (a zombie still has one). A look that fails for any
/// other reason than the entry's absence is an error, never "reaped" (ADR-022 decision 10, convention v2; CIR-003).
/// The entry's absence is `ENOENT`; `ESRCH` is mapped with it as the same class of answer (a task released between a
/// lookup and the look, as a stat read's gives, FLAKE-33), a closed mapping and not one observed here: on this kernel
/// the look itself (`lstat`) answers `ENOENT` once the process is reaped. A number taken again reads as not reaped,
/// which can only fail a test, never pass it.
pub fn reaped(pid: u32) -> io::Result<bool> {
    reaped_from(std::fs::symlink_metadata(format!("/proc/{pid}")))
}

/// [`reaped`] of one look at `/proc/<pid>`.
fn reaped_from(look: io::Result<std::fs::Metadata>) -> io::Result<bool> {
    match look {
        Ok(_) => Ok(false),
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// The processes whose command line `matches`, less any copy forked and not yet exec'd: such a copy shows the command
/// line of the process it was forked from until it execs (a host forks one to start git or its WAL probe), and is no
/// second process of it. The kernel tells it: `PF_FORKNOEXEC` (0x40) in its stat's flags (field 9), set at fork and
/// cleared by exec; a child that has exec'd the same command line is a second process and is counted (ADR-022
/// decision 10, v2; CIR-102, -154). The flags are read before the command line, so a copy that execs between the two
/// reads is left out, never taken for what it was forked from. For test evidence: a listing of /proc that fails is an
/// error, never "none"; a process that has gone, or whose command line cannot be read (another user's), is left out;
/// a stat that cannot be read for another reason, or read without its flags, is an error.
pub fn running_with(matches: impl Fn(&[u8]) -> bool) -> io::Result<Vec<u32>> {
    const PF_FORKNOEXEC: u32 = 0x40;
    let gone = |e: &io::Error| {
        e.kind() == io::ErrorKind::NotFound
            || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
    };
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
        };
        let flags: u32 = after_command_name(&stat)
            .and_then(|fields| fields.split_whitespace().nth(6))
            .and_then(|flags| flags.parse().ok())
            .ok_or_else(|| io::Error::other(format!("/proc/{pid}/stat has no flags")))?;
        if flags & PF_FORKNOEXEC == 0
            && std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| matches(&c))
        {
            found.push(pid);
        }
    }
    Ok(found)
}

/// The identity of process `pid` now, `None` when /proc has no entry for it (see [`start_id`]).
pub fn of(pid: u32) -> io::Result<Option<Identity>> {
    let Some(start_id) = start_id(pid)? else {
        return Ok(None);
    };
    Ok(Some(Identity {
        pid,
        boot_id: boot_id()?,
        start_id,
    }))
}

/// The facts of an attempt's move to RUNNING for its process: the whole identity that names it (REQ-041 b3). Only a
/// complete identity is recorded; one that cannot be read leaves the process at its gate (M2T05R-100).
pub fn running(identity: &Identity) -> hoh_core::persistence::AttemptFacts {
    hoh_core::persistence::AttemptFacts {
        pid: Some(i64::from(identity.pid)),
        boot_id: Some(identity.boot_id.clone()),
        process_start_id: Some(identity.start_id.clone()),
        ..hoh_core::persistence::AttemptFacts::default()
    }
}

/// The facts of a move to RUNNING by an adapter that starts its process itself (no start gate before M2-T07): the pid
/// and, when it can be read, the rest of its identity; a record left incomplete is uncertain to every reconcile.
pub fn running_pid(pid: u32) -> hoh_core::persistence::AttemptFacts {
    match of(pid).ok().flatten() {
        Some(identity) => running(&identity),
        None => hoh_core::persistence::AttemptFacts {
            pid: Some(i64::from(pid)),
            ..hoh_core::persistence::AttemptFacts::default()
        },
    }
}

/// Why a recorded process is not ours (the reconcile event records it, AC-041-03).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gone {
    /// No pid was recorded: the process never started, or its start was not recorded.
    NoPid,
    /// The pid was recorded in another boot (or with no boot id): whatever has that pid now is another process.
    OtherBoot {
        recorded: Option<String>,
        current: String,
    },
    /// No process has that pid now.
    NoProcess,
    /// The process with that pid started at another time (or no start time was recorded): a reused pid.
    OtherStart {
        recorded: Option<String>,
        current: String,
    },
}

impl Gone {
    /// The basis as a short name ("no_pid", "boot_id_differs", "no_process", "start_time_differs").
    pub fn basis(&self) -> &'static str {
        match self {
            Gone::NoPid => "no_pid",
            Gone::OtherBoot { .. } => "boot_id_differs",
            Gone::NoProcess => "no_process",
            Gone::OtherStart { .. } => "start_time_differs",
        }
    }
}

/// A recorded leader that is gone while processes are left in its process group (the group id is its pid and is not
/// reused while the group has members): whether they are the attempt's descendants or a later process's that reused
/// the pid and left its own group behind cannot be told, so they get no signal and the attempt's slot stays held
/// (REQ-041 failure mode 5; M2T05R-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaderless {
    pub pgid: u32,
}

/// What a record names now.
#[derive(Debug)]
pub enum Presence {
    /// Its process, held by its pidfd.
    Ours(Found),
    /// Its leader gone, its number still in use (members left in its group, or the number taken as a pid since).
    Leaderless(Leaderless),
    /// A pid recorded without the boot or the start time that would tell it apart: nothing can be confirmed
    /// (M2T05R-100).
    Unverifiable,
    /// Nothing of it is left (or never was): why.
    Gone(Gone),
}

/// What a record names now: [`find`], and for a leader that is gone, whether its number is free ([`number_free`]: no
/// process uses it as its pid or as its group, by the kernel's answers, M2T06R-700, -800).
pub fn presence(pid: Option<i64>, boot: Option<&str>, start: Option<&str>) -> io::Result<Presence> {
    presence_with(pid, boot, start, || find(pid, boot, start))
}

fn presence_with(
    pid: Option<i64>,
    boot: Option<&str>,
    start: Option<&str>,
    inspect: impl FnOnce() -> io::Result<Result<Found, Gone>>,
) -> io::Result<Presence> {
    if pid.is_some() && (boot.is_none() || start.is_none()) {
        return Ok(Presence::Unverifiable);
    }
    Ok(match inspect()? {
        Ok(found) => Presence::Ours(found),
        Err(Gone::NoProcess) => {
            let pgid = pid.and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
            // The number unused as pid and as group, by the kernel's answers (M2T06R-700, -800).
            if number_free(pgid) {
                Presence::Gone(Gone::NoProcess)
            } else {
                Presence::Leaderless(Leaderless { pgid })
            }
        }
        Err(gone) => Presence::Gone(gone),
    })
}

/// Whether no process (zombies included) is in process group `pgid`: the kernel's own look-up of the group
/// (`kill(-pgid, 0)` gives ESRCH), not a scan (M2T05R-300). Any other answer, EPERM included, means something is
/// still in it.
pub fn group_empty(pgid: u32) -> bool {
    match i32::try_from(pgid).ok().and_then(Pid::from_raw) {
        Some(pgid) => test_kill_process_group(pgid) == Err(rustix::io::Errno::SRCH),
        None => false,
    }
}

/// Whether no process uses `n` at all, neither as its pid nor as its process group: `pidfd_open(n)` finds no process
/// of that number ([`no_process`]; a thread's id is no process's, and a thread cannot make a group of its id) and
/// `kill(-n, 0)` gives ESRCH. Only then can no process of a group numbered `n` come back: while a process `n` lives,
/// or is a zombie, in whatever group, it can make group `n` again (`setpgid(0, 0)`), so an empty group alone proves
/// nothing (docs/adr/ADR-021.md decision 8d v7, M2T06R-700). The kernel's answers only, never /proc's view, which
/// can hide a live process (M2T06R-800). Any other answer means the number is in use.
pub fn number_free(n: u32) -> bool {
    let pid_gone = match i32::try_from(n).ok().and_then(Pid::from_raw) {
        Some(pid) => matches!(pidfd_open(pid, PidfdFlags::empty()), Err(e) if no_process(e)),
        None => false,
    };
    pid_gone && group_empty(n)
}

/// The processes in process group `pgid` other than `leader`, zombies included, from a whole scan of `/proc`: for
/// diagnostics and test evidence only, since a scan is no atomic snapshot ([`group_empty`] tells whether a group is
/// empty). A scan that fails anywhere (an unreadable `/proc`, a stat that cannot be read for another reason than the
/// process having gone) is an error, never an empty group (M2T05R-200).
pub fn group_left(pgid: u32, leader: u32) -> io::Result<Vec<u32>> {
    group_left_in(std::path::Path::new("/proc"), pgid, leader)
}

fn group_left_in(proc: &std::path::Path, pgid: u32, leader: u32) -> io::Result<Vec<u32>> {
    let mut left = Vec::new();
    for entry in std::fs::read_dir(proc)? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let stat = match std::fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            // It ended while the scan ran.
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
                continue;
            }
            Err(e) => return Err(e),
        };
        // Fields after the parenthesised command name: state, ppid, pgrp, a pid_t. The kernel prints -1 for a process
        // being released (do_task_stat keeps its initial -1 when lock_task_sighand fails, and __exit_signal took the
        // process out of its group before it cleared its signal handlers) and 0 for a group outside this pid
        // namespace: neither is group `pgid` (M2T07R-1100, seen as "X 0 -1 -1"). Anything else that is no pid_t
        // the kernel prints is an error, carrying what was read, escaped and bounded.
        let group = after_command_name(&stat)
            .and_then(|rest| rest.split_whitespace().nth(2)?.parse::<i32>().ok())
            .filter(|&group| group >= -1)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "{} has no process group (read {} bytes: {:?})",
                    entry.path().join("stat").display(),
                    stat.len(),
                    String::from_utf8_lossy(&stat[..stat.len().min(512)])
                ))
            })?;
        if i64::from(group) == i64::from(pgid) && pid != leader {
            left.push(pid);
        }
    }
    Ok(left)
}

/// A process found to be the recorded one, held by its pidfd.
#[derive(Debug)]
pub struct Found {
    pub identity: Identity,
    pidfd: OwnedFd,
    /// When its group was last seen to be the attempt's ([`Group::Held`]).
    held: Cell<Instant>,
    /// Its group was seen empty: it gave its number back, so whatever has it now is not the attempt's (FL14-R-200).
    ended: Cell<bool>,
}

/// How long a sight of a group as the attempt's lasts once its leader is reaped (ADR-019 decision 8, design
/// correction 4): its members hold its number, but only a group watched this closely can be told not to have emptied
/// and had its number handed out again in between.
pub const HELD_FOR: Duration = Duration::from_millis(100);

/// How often a stop looks at the group.
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// What one look at a found process's group shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Still the attempt's: its leader unreaped (it holds the number itself), or its leader reaped, processes left in
    /// it and the previous `Held` no longer than [`HELD_FOR`] ago. Only now may it be signalled.
    Held,
    /// Nothing is left in it: its leader was reaped and no process has its group id ([`group_empty`]).
    Empty,
    /// Whether it is still the attempt's cannot be told: its leader's state could not be read (M2T05R-400), or
    /// processes are left in it but it was not watched closely enough since its leader's reap to know they are the
    /// attempt's. No signal, and its stop is not reaped.
    Lost,
}

/// What a process `pid` whose pidfd opened but whose start time cannot be read is (no /proc entry, or a stat read that
/// found the process released since, FLAKE-33): gone only when its pidfd says it was reaped; alive, a zombie, or nothing
/// told (an fdinfo that cannot be read, another pid namespace's view), it cannot be confirmed (M2T06R-800, -951).
fn unread_start(leader: Leader, pid: u32) -> io::Result<Gone> {
    match leader {
        Leader::Reaped => Ok(Gone::NoProcess),
        Leader::Unreaped | Leader::Unknown => Err(io::Error::other(format!(
            "process {pid} is not known to be gone but /proc/{pid}/stat cannot be read"
        ))),
    }
}

/// What `pidfd`'s fdinfo says of its process `pid` (this process's own /proc, never hidden from it).
fn pidfd_leader(pidfd: &OwnedFd, pid: u32) -> Leader {
    use std::os::fd::AsRawFd as _;
    let shown = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd()))
        .ok()
        .and_then(|info| {
            info.lines()
                .find_map(|l| l.strip_prefix("Pid:").map(|v| v.trim().to_owned()))
        });
    leader_shown(shown.as_deref(), pid)
}

/// What a pidfd's fdinfo `Pid:` field (`None`: unreadable or missing) says of leader `pid`.
fn leader_shown(shown: Option<&str>, pid: u32) -> Leader {
    match shown {
        Some(shown) if shown == pid.to_string() => Leader::Unreaped,
        Some("-1") => Leader::Reaped,
        _ => Leader::Unknown,
    }
}

/// What its pidfd's fdinfo says of a found leader (-1 once it is reaped: seen on Linux 7.0, and pinned on every
/// kernel the tests run on by `a_zombie_leader_holds_its_group_until_it_is_reaped`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leader {
    /// Alive or a zombie: it holds its pid, so its group's number is in use.
    Unreaped,
    /// Reaped.
    Reaped,
    /// Not readable, or not one of those (another pid namespace's view, a missing field): nothing is told by it.
    Unknown,
}

/// The process a record names, if it is still there, without signalling anything (REQ-041 b3).
pub fn find(
    pid: Option<i64>,
    boot: Option<&str>,
    start: Option<&str>,
) -> io::Result<Result<Found, Gone>> {
    find_with(pid, boot, start, start_id)
}

/// [`find`] with the read of the start time given (a test seam for a pause inside that read, M2T05R-401, -551).
fn find_with(
    pid: Option<i64>,
    boot: Option<&str>,
    start: Option<&str>,
    read_start: impl FnOnce(u32) -> io::Result<Option<String>>,
) -> io::Result<Result<Found, Gone>> {
    find_with_open(pid, boot, start, read_start, |pid| {
        pidfd_open(pid, PidfdFlags::empty())
    })
}

/// The kernel lookup is injectable too: resource/permission errors must remain inspection failures (M2T05R-750).
fn find_with_open(
    pid: Option<i64>,
    boot: Option<&str>,
    start: Option<&str>,
    read_start: impl FnOnce(u32) -> io::Result<Option<String>>,
    open_pidfd: impl FnOnce(Pid) -> rustix::io::Result<OwnedFd>,
) -> io::Result<Result<Found, Gone>> {
    let Some(pid) = pid.and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 0) else {
        return Ok(Err(Gone::NoPid));
    };
    let current = boot_id()?;
    if boot != Some(current.as_str()) {
        return Ok(Err(Gone::OtherBoot {
            recorded: boot.map(str::to_owned),
            current,
        }));
    }
    let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return Ok(Err(Gone::NoPid));
    };
    // The pidfd first: from here on it names one process, whatever happens to the pid.
    let pidfd = match open_pidfd(raw) {
        Ok(fd) => fd,
        Err(e) if no_process(e) => return Ok(Err(Gone::NoProcess)),
        Err(e) => return Err(e.into()),
    };
    // Its start time, read next, shows it holding its pid at some moment after this one: the moment its group is
    // known to be the attempt's is taken before the read, never after it (M2T05R-401).
    let seen = Instant::now();
    let Some(now) = read_start(pid)? else {
        // No /proc entry is no proof, nor a read that found the task released since (ESRCH, FLAKE-33): /proc can
        // hide a live process (hidepid, a mount over it). Only the kernel's answer through the pidfd tells it is gone
        // (reaped); alive or a zombie, it cannot be confirmed (M2T06R-800).
        return unread_start(pidfd_leader(&pidfd, pid), pid).map(Err);
    };
    if start != Some(now.as_str()) {
        return Ok(Err(Gone::OtherStart {
            recorded: start.map(str::to_owned),
            current: now,
        }));
    }
    Ok(Ok(Found {
        identity: Identity {
            pid,
            boot_id: current,
            start_id: now,
        },
        pidfd,
        held: Cell::new(seen),
        ended: Cell::new(false),
    }))
}

/// Whether `pidfd_open` (no flags, a pid above 0) failing with `e` means no process has that pid as its own: ESRCH
/// (no such number); for a number with a task but no thread-group leader of that number, Linux 6.8 to 6.15 give EINVAL
/// both for one held only as a process group id by the members left after its leader's reap and for a live thread's
/// id, while 6.16 and later give ESRCH for the former and ENOENT for the latter (M2T05R-553, -600, -650). The
/// recorded process is gone either way; its group is then asked about by number.
fn no_process(e: rustix::io::Errno) -> bool {
    e == rustix::io::Errno::SRCH || e == rustix::io::Errno::INVAL || e == rustix::io::Errno::NOENT
}

/// One step of a stop, for the events (AC-041-02's order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopStep {
    /// SIGTERM was sent to the group.
    Term,
    /// SIGKILL was sent to the group and its leader.
    Kill,
    /// The leader was reaped and no process is left in its group.
    Reaped,
    /// The group was lost track of ([`Group::Lost`]): nothing more was sent.
    Lost,
}

/// How a stop went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub steps: Vec<StopStep>,
    /// Whether its group was seen empty within the graces.
    pub reaped: bool,
}

impl Found {
    /// Its leader's state by its pidfd's fdinfo: its pid while it is unreaped, -1 once it is reaped (a pidfd keeps
    /// the process, not its number). A read that fails or shows anything else tells nothing (M2T05R-400).
    fn leader(&self) -> Leader {
        pidfd_leader(&self.pidfd, self.identity.pid)
    }

    /// Whether its leader is unreaped (alive or a zombie).
    #[cfg(test)]
    fn unreaped(&self) -> bool {
        self.leader() == Leader::Unreaped
    }

    /// Look at its group once (ADR-019 decision 8, design corrections 4 and 5). Empty only when its leader is known
    /// reaped and nothing is left in its group, and from then on; the moment kept for the next look is taken before this
    /// one's reads.
    pub fn look(&self) -> Group {
        if self.ended.get() {
            return Group::Empty;
        }
        let at = Instant::now();
        match self.leader() {
            Leader::Unreaped => {
                self.held.set(at);
                Group::Held
            }
            Leader::Unknown => Group::Lost,
            Leader::Reaped if group_empty(self.identity.pid) => {
                self.ended.set(true);
                Group::Empty
            }
            Leader::Reaped => {
                if Instant::now().saturating_duration_since(self.held.get()) <= HELD_FOR {
                    self.held.set(at);
                    Group::Held
                } else {
                    Group::Lost
                }
            }
        }
    }

    /// Look at its group every 10 ms until it is not [`Group::Held`] or `grace` is over; what was seen last.
    pub fn wait(&self, grace: Duration) -> Group {
        let end = Instant::now() + grace;
        loop {
            let group = self.look();
            if group != Group::Held || Instant::now() >= end {
                return group;
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }

    /// Send `signal` to its group (and a SIGKILL to its leader through its pidfd too), only right after a look that
    /// shows the group still the attempt's; whether the group signal went.
    fn signal(&self, signal: Signal) -> bool {
        if self.look() != Group::Held {
            return false;
        }
        let Some(pgid) = i32::try_from(self.identity.pid)
            .ok()
            .and_then(Pid::from_raw)
        else {
            return false;
        };
        let sent = kill_process_group(pgid, signal).is_ok();
        if signal == Signal::KILL {
            let _ = pidfd_send_signal(self.pidfd.as_fd(), signal);
        }
        sent
    }

    /// SIGTERM to its group, only right after a look that shows the group still the attempt's (a cancel's step,
    /// docs/adr/ADR-021.md decision 8c); whether it went.
    pub fn terminate(&self) -> bool {
        self.signal(Signal::TERM)
    }

    /// SIGKILL to its group and leader, under the same rule as [`Found::terminate`]; whether the group signal went.
    pub fn kill(&self) -> bool {
        self.signal(Signal::KILL)
    }

    /// SIGTERM to its group, SIGKILL to its group and leader after `term_grace`, then up to `kill_grace` for the
    /// group to empty (an orphan is reaped by its new parent). A group already empty gets no signal (M2T05R-259); a
    /// step is recorded only for a signal that went (M2T05R-355); a group lost track of gets nothing more.
    pub fn stop(&self, term_grace: Duration, kill_grace: Duration) -> Stopped {
        let mut steps = Vec::new();
        if self.signal(Signal::TERM) {
            steps.push(StopStep::Term);
        }
        let mut group = self.wait(term_grace);
        if group == Group::Held {
            if self.signal(Signal::KILL) {
                steps.push(StopStep::Kill);
            }
            group = self.wait(kill_grace);
        }
        match group {
            Group::Empty => steps.push(StopStep::Reaped),
            Group::Lost => steps.push(StopStep::Lost),
            Group::Held => {}
        }
        Stopped {
            steps,
            reaped: group == Group::Empty,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pidfd_resource_error_fails_find_and_presence_instead_of_proving_absence() -> io::Result<()>
    {
        let pid = Some(i64::from(std::process::id()));
        let boot = boot_id()?;
        for error in [
            rustix::io::Errno::MFILE,
            rustix::io::Errno::NOMEM,
            rustix::io::Errno::PERM,
        ] {
            let inspect = || {
                find_with_open(
                    pid,
                    Some(&boot),
                    Some("1"),
                    |_| panic!("a failed pidfd lookup must not read the start time"),
                    |_| Err(error),
                )
            };
            assert_eq!(
                inspect().expect_err("cannot inspect").raw_os_error(),
                Some(error.raw_os_error())
            );
            assert_eq!(
                presence_with(pid, Some(&boot), Some("1"), inspect)
                    .expect_err("cannot inspect")
                    .raw_os_error(),
                Some(error.raw_os_error())
            );
        }
        for error in [
            rustix::io::Errno::SRCH,
            rustix::io::Errno::INVAL,
            rustix::io::Errno::NOENT,
        ] {
            assert!(matches!(
                find_with_open(
                    pid,
                    Some(&boot),
                    Some("1"),
                    |_| panic!("no process"),
                    |_| Err(error)
                )?,
                Err(Gone::NoProcess)
            ));
        }
        Ok(())
    }

    #[test]
    fn this_process_is_itself_and_any_other_record_names_another() -> io::Result<()> {
        let me = of(std::process::id())?.ok_or_else(|| io::Error::other("no identity"))?;
        let pid = Some(i64::from(me.pid));
        let found = find(pid, Some(&me.boot_id), Some(&me.start_id))?;
        assert_eq!(found.map(|f| f.identity).ok(), Some(me.clone()));
        let other_start = find(pid, Some(&me.boot_id), Some("1"))?;
        assert_eq!(
            other_start.err().map(|g| g.basis()),
            Some("start_time_differs")
        );
        let other_boot = find(pid, Some("another-boot"), Some(&me.start_id))?;
        assert_eq!(other_boot.err().map(|g| g.basis()), Some("boot_id_differs"));
        assert_eq!(find(None, None, None)?.err(), Some(Gone::NoPid));
        Ok(())
    }

    #[test]
    fn a_number_is_free_only_when_no_process_has_it_as_its_pid_or_its_group() -> io::Result<()> {
        // M2T06R-700: a live process N that moved into another group leaves group N empty, yet it can make group N
        // again (setpgid(0, 0)) at any time: the number is free only when neither a pid nor a group uses it.
        use std::os::unix::process::CommandExt as _;
        let mine = rustix::process::getpgrp();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r x"])
            .stdin(std::process::Stdio::piped())
            .process_group(mine.as_raw_pid())
            .spawn()?;
        let n = child.id();
        let alive = (group_empty(n), number_free(n));
        drop(child.stdin.take());
        child.wait()?;
        assert_eq!(alive, (true, false), "its group is empty, its pid is not");
        assert!(number_free(n), "both free once it is reaped");
        assert!(
            !number_free(mine.as_raw_pid().unsigned_abs()),
            "this test's own group"
        );
        Ok(())
    }

    #[test]
    fn the_fields_after_a_command_name_start_after_its_last_parenthesis() {
        // M2T06R-650: a command name may hold ") " and bytes that are not UTF-8; the fields are what follows its last
        // `)` (with the first one, the start time would be read from the wrong field: another process, never ours).
        let stat = b"42 (x) a b\xff) S 7 42 42 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 12345 0";
        let rest = after_command_name(stat).map(str::split_whitespace);
        assert_eq!(rest.and_then(|mut f| f.nth(19)), Some("12345"));
        assert_eq!(
            after_command_name(stat).and_then(|r| r.split_whitespace().nth(2)),
            Some("42")
        );
        assert_eq!(after_command_name(b"44 no name"), None);
    }

    #[test]
    fn a_process_whose_command_name_is_not_utf8_has_an_identity_and_a_group() -> io::Result<()> {
        // M2T06R-500: a command name is any bytes but NUL; reading /proc/<pid>/stat as text failed on one that is not
        // UTF-8, and the cancel took the failure for a group it could not inspect.
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::process::CommandExt as _;
        let dir = tempfile::tempdir()?;
        let link = dir.path().join(std::ffi::OsStr::from_bytes(b"w\xffr"));
        // dash, not sleep: this platform's sleep is a multi-call program that picks its tool by its name.
        std::os::unix::fs::symlink("/usr/bin/dash", &link)?;
        let mut child = std::process::Command::new(&link)
            .args(["-c", "read -r x"])
            .stdin(std::process::Stdio::piped())
            .process_group(0)
            .spawn()?;
        let pid = child.id();
        // The kernel names it after its exec only after the spawn has returned (seen in CI): wait for the name.
        let comm = format!("/proc/{pid}/comm");
        let end = Instant::now() + Duration::from_secs(5);
        while std::fs::read(&comm)? != b"w\xffr\n" && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let seen = (std::fs::read(&comm)?, of(pid), group_left(pid, 0));
        drop(child.stdin.take());
        child.wait()?;
        let (comm, me, left) = seen;
        assert_eq!(comm, b"w\xffr\n", "the precondition: its name is not UTF-8");
        let me = me?.ok_or_else(|| io::Error::other("no identity"))?;
        assert_eq!(me.pid, pid);
        assert_eq!(left?, vec![pid]);
        Ok(())
    }

    /// An orphan leading its own session and group that ignores SIGTERM: the test's shell starts it and exits, so
    /// it is reparented and reaped by another process, as an old host's agent is after a kill -9.
    fn orphan_ignoring_term() -> io::Result<u32> {
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "setsid sh -c 'trap \"\" TERM; sleep 1000 & while :; do sleep 0.05; done' </dev/null >/dev/null 2>&1 & echo $!",
            ])
            .output()?;
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(io::Error::other)
    }

    /// Ends what a test started however the test ends (M2T05R-252), never by a number that may have been handed out
    /// again (ADR-022 decision 10; CIR-302: it KILLed the group by its number after the test had seen the group
    /// empty). Each process is recorded while it is known to be the test's, by its start time. At the end, the group
    /// of each recorded leader still the process recorded gets SIGKILL ([`find`], then [`Found::kill`], which signals
    /// the group only right after a look that shows it held), so members it made after the record go too (SIGS-02);
    /// then each recorded process gets SIGKILL only if it is still that process ([`signal_if_same`]), which ends the
    /// members of a group whose leader is gone. The relaying groups are ended by [`Relay`].
    #[derive(Default)]
    struct Guard {
        leaders: Vec<(u32, String)>,
        members: Vec<(u32, String)>,
    }

    impl Guard {
        /// The group leaders `pids`, each the test's at this moment (its own unreaped child, or a process that runs
        /// until it is stopped; never one that may have ended already); one whose start time cannot be read is not
        /// recorded.
        fn of(pids: &[u32]) -> Guard {
            Guard {
                leaders: pids
                    .iter()
                    .filter_map(|&pid| Some((pid, start_id(pid).ok().flatten()?)))
                    .collect(),
                members: Vec::new(),
            }
        }

        /// Also record the processes in group `pgid` now, its leader aside: each found by the scan and recorded only if
        /// its own stat, read next, still shows it in the group (a number handed to a stranger in between does not).
        fn and_members_of(&mut self, pgid: u32) -> io::Result<()> {
            for pid in group_left(pgid, pgid)? {
                let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
                    continue;
                };
                let fields: Vec<&str> = after_command_name(&stat)
                    .map(|rest| rest.split_whitespace().collect())
                    .unwrap_or_default();
                if fields.get(2) == Some(&pgid.to_string().as_str())
                    && let Some(start) = fields.get(19)
                {
                    self.members.push((pid, (*start).to_owned()));
                }
            }
            Ok(())
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Ok(boot) = boot_id() {
                for (pid, start) in &self.leaders {
                    if let Ok(Ok(found)) = find(Some(i64::from(*pid)), Some(&boot), Some(start)) {
                        found.kill();
                    }
                }
            }
            for (pid, start) in self.leaders.iter().chain(&self.members) {
                let _ = signal_if_same(*pid, start, Signal::KILL);
            }
        }
    }

    /// A relaying group (M2T05R-300): its leader, a shell in a group of its own and this test's unreaped child, waits
    /// for a line on its stdin, then starts members that relay (each starts the next, then exits) for as long as its
    /// marker exists. The relay owns the leader, its start input and the marker's directory. Dropped, however the
    /// test ends, it removes the marker, then lets the start go (stdin closed), then waits, at most 5 s each, for the
    /// leader to end (reaping it) and for the group to be empty; it sends no signal (SIGS-01). The marker's absence is
    /// the stop: a leader or a member run late, past those waits or once the directory is gone, finds it absent and
    /// starts nothing, and nothing makes it again.
    struct Relay {
        leader: std::process::Child,
        running: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Relay {
        fn start() -> io::Result<Relay> {
            use std::os::unix::process::CommandExt as _;
            let dir = tempfile::tempdir()?;
            let running = dir.path().join("running");
            std::fs::write(&running, "")?;
            let leader = std::process::Command::new("sh")
                .args([
                    "-c",
                    "read -r go; relay() { if [ -e \"$1\" ]; then (sleep 0.002; relay \"$1\") & fi; }; relay \"$1\"; exit 0",
                    "sh",
                ])
                .arg(&running)
                .process_group(0)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            Ok(Relay {
                leader,
                running,
                _dir: dir,
            })
        }

        /// The leader's pid, its group's number.
        fn pid(&self) -> u32 {
            self.leader.id()
        }

        /// Let it start: the line its leader waits for.
        fn go(&mut self) -> io::Result<()> {
            use std::io::Write as _;
            self.leader
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("its start was let go already"))?
                .write_all(b"go\n")
        }

        /// Wait for the leader, which ends once it started the relay, and reap it.
        fn leader_ended(&mut self) -> io::Result<()> {
            self.leader.wait().map(|_| ())
        }
    }

    impl Drop for Relay {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.running);
            drop(self.leader.stdin.take());
            let pgid = self.leader.id();
            let leader = &mut self.leader;
            wait_until(|| !matches!(leader.try_wait(), Ok(None)));
            wait_until(|| group_empty(pgid));
        }
    }

    /// Wait up to 5 s for `until`.
    fn wait_until(mut until: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while !until() {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Whether process `pid` ignores SIGTERM (bit 15 of its `SigIgn` mask).
    fn ignores_term(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|status| {
                status.lines().find_map(|l| {
                    l.strip_prefix("SigIgn:")
                        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
                })
            })
            .is_some_and(|mask| mask & (1 << (15 - 1)) != 0)
    }

    /// A leader leading its own session whose one member ignores SIGTERM while the leader itself does not; started
    /// by a shell that exits at once, so the leader is reaped by another process. Its pid, once the member ignores
    /// SIGTERM (M2T05R-353).
    fn leader_with_a_member_ignoring_term() -> io::Result<u32> {
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "setsid sh -c '(trap \"\" TERM; exec sleep 1000) </dev/null >/dev/null 2>&1 & wait' </dev/null >/dev/null 2>&1 & echo $!",
            ])
            .output()?;
        let leader: u32 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        let ready = wait_until(|| {
            group_left(leader, leader)
                .is_ok_and(|left| left.len() == 1 && left.iter().all(|&m| ignores_term(m)))
        });
        if !ready {
            // It waits for its member, so it is still the test's; its member, if it came, is recorded with it.
            let mut guard = Guard::of(&[leader]);
            let _ = guard.and_members_of(leader);
            return Err(io::Error::other("its member never came to ignore SIGTERM"));
        }
        Ok(leader)
    }

    fn found(pid: u32) -> io::Result<Found> {
        let me = of(pid)?.ok_or_else(|| io::Error::other("it is not running"))?;
        find(Some(i64::from(pid)), Some(&me.boot_id), Some(&me.start_id))?
            .map_err(|g| io::Error::other(format!("{g:?}")))
    }

    #[test]
    fn a_found_orphan_that_ignores_sigterm_is_killed_with_its_group_and_reaped() -> io::Result<()> {
        let pid = orphan_ignoring_term()?;
        // It loops until it is stopped, so it is still the test's.
        let mut guard = Guard::of(&[pid]);
        let end = Instant::now() + Duration::from_secs(5);
        // Until its shell has set its trap and started its member (the member comes after the trap).
        while group_left(pid, pid).map_or(0, |l| l.len()) < 1 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        guard.and_members_of(pid)?;
        let me = of(pid)?.ok_or_else(|| io::Error::other("the orphan is gone"))?;
        let found = find(Some(i64::from(pid)), Some(&me.boot_id), Some(&me.start_id))?
            .map_err(|g| io::Error::other(format!("{g:?}")))?;
        let stopped = found.stop(Duration::from_millis(300), Duration::from_secs(10));
        assert_eq!(
            stopped,
            Stopped {
                steps: vec![StopStep::Term, StopStep::Kill, StopStep::Reaped],
                reaped: true
            }
        );
        assert!(group_empty(pid));
        assert_eq!(start_id(pid)?.filter(|s| *s == me.start_id), None);
        Ok(())
    }

    #[test]
    fn a_gone_leader_with_members_left_in_its_group_is_not_gone() -> io::Result<()> {
        // The leader (a shell) starts a child in its group and exits; the child stays.
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "setsid sh -c 'sleep 30 >/dev/null 2>&1 & echo $$; exit 0' </dev/null 2>/dev/null & wait",
            ])
            .output()?;
        let leader: u32 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        // Its leader has exited (the shell waited for it); its member, started before the leader said its number, is
        // in the group.
        let mut guard = Guard::default();
        guard.and_members_of(leader)?;
        let end = Instant::now() + Duration::from_secs(5);
        while start_id(leader)?.is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let boot = boot_id()?;
        let found = presence(Some(i64::from(leader)), Some(&boot), Some("1"))?;
        assert!(
            matches!(&found, Presence::Leaderless(l) if l.pgid == leader),
            "{found:?}"
        );
        assert!(!group_left(leader, leader)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_group_whose_leader_was_reaped_is_still_killed_while_it_is_watched() -> io::Result<()> {
        // M2T05R-351: the leader dies of SIGTERM and is reaped by its new parent while its member, which ignores
        // SIGTERM, stays in its group and so keeps its number in use: the stop, watching the group all along, still
        // SIGKILLs it and sees the group empty.
        let leader = leader_with_a_member_ignoring_term()?;
        let mut guard = Guard::of(&[leader]);
        guard.and_members_of(leader)?;
        let found = found(leader)?;
        let stopped = found.stop(Duration::from_millis(500), Duration::from_secs(5));
        assert!(!found.unreaped());
        assert_eq!(
            stopped,
            Stopped {
                steps: vec![StopStep::Term, StopStep::Kill, StopStep::Reaped],
                reaped: true
            }
        );
        assert!(group_empty(leader));
        Ok(())
    }

    #[test]
    fn a_group_seen_empty_once_is_never_the_attempts_again() -> io::Result<()> {
        // FL14-R-200: a group seen empty has given its number back. Another that comes to have it within HELD_FOR of the
        // last sight of this one was taken for it, and got its signals.
        use std::os::unix::process::CommandExt as _;
        let group = || {
            std::process::Command::new("sleep")
                .arg("60")
                .process_group(0)
                .spawn()
        };
        let (mut ended, mut other) = (group()?, group()?);
        let mut found = found(ended.id())?;
        assert_eq!(found.look(), Group::Held);
        ended.kill()?;
        ended.wait()?;
        let empty = found.look();
        // The number given out again, as if to the other group: the pidfd still says that the leader is reaped.
        found.identity.pid = other.id();
        let (again, sent) = (found.look(), found.terminate());
        other.kill()?;
        other.wait()?;
        assert_eq!((empty, again, sent), (Group::Empty, Group::Empty, false));
        Ok(())
    }

    #[test]
    fn a_group_not_watched_since_its_leader_was_reaped_gets_no_signal() -> io::Result<()> {
        // ADR-019 decision 8, design correction 4: once the leader is reaped, a group not looked at within HELD_FOR
        // cannot be told from one that emptied and had its number handed out again; it gets nothing and its stop is
        // not reaped. The member lives on (killed by the guard).
        let leader = leader_with_a_member_ignoring_term()?;
        let mut guard = Guard::of(&[leader]);
        guard.and_members_of(leader)?;
        let found = found(leader)?;
        if let Some(pid) = i32::try_from(leader).ok().and_then(Pid::from_raw) {
            rustix::process::kill_process(pid, Signal::TERM)?;
        }
        assert!(wait_until(|| !found.unreaped()));
        std::thread::sleep(HELD_FOR + Duration::from_millis(50));
        let stopped = found.stop(Duration::from_millis(100), Duration::from_millis(100));
        assert_eq!(
            stopped,
            Stopped {
                steps: vec![StopStep::Lost],
                reaped: false
            }
        );
        assert!(!group_empty(leader));
        let left = group_left(leader, leader)?;
        assert!(left.len() == 1 && ignores_term(left[0]), "{left:?}");
        Ok(())
    }

    /// Stop process `pid`, this test's own unreaped child (so its number is its own), and wait until it is stopped.
    fn stopped(pid: u32) -> io::Result<()> {
        let raw = i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("no pid"))?;
        rustix::process::kill_process(raw, Signal::STOP)?;
        rustix::process::waitid(
            rustix::process::WaitId::Pid(raw),
            rustix::process::WaitIdOptions::STOPPED | rustix::process::WaitIdOptions::NOWAIT,
        )?;
        Ok(())
    }

    #[test]
    fn a_relay_given_up_before_its_start_and_run_late_starts_nothing() -> io::Result<()> {
        // SIGS-01 (Codex's reproduction): a test that returns an error before it releases the relay's start (as
        // `found(leader)?` can), its leader run only after the cleanup (held stopped here, as a scheduling delay would
        // hold it): once it runs, no member relays. Its number stays its own, an unreaped child of this test, until the
        // end.
        let relay = Relay::start()?;
        let leader = relay.pid();
        let raw = i32::try_from(leader)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("no pid"))?;
        stopped(leader)?;
        // The error return, the relay dropped before its start was let go; its leader runs only 200 ms into the drop
        // (the relay waits for it, still unreaped, so its number is its own when it is continued).
        let cleanup = std::thread::spawn(move || drop(relay));
        std::thread::sleep(Duration::from_millis(200));
        rustix::process::kill_process(raw, Signal::CONT)?;
        cleanup
            .join()
            .map_err(|_| io::Error::other("the cleanup panicked"))?;
        let mut seen = Vec::new();
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(200));
            seen.extend(group_left(leader, leader)?);
        }
        assert!(
            seen.is_empty(),
            "members relayed after the cleanup: {seen:?}"
        );
        assert!(group_empty(leader), "the relay's group did not end");
        Ok(())
    }

    #[test]
    fn a_relay_whose_leader_runs_only_after_its_cleanup_gave_up_starts_nothing() -> io::Result<()> {
        // SIGS-01: the same, its leader held stopped past the drop's 5 s wait, so the drop gives up and its directory
        // goes; continued then, the leader finds no marker and relays nothing. It stays this test's unreaped child
        // until the test reaps it here, so its number is its own when it is continued.
        let relay = Relay::start()?;
        let leader = relay.pid();
        let raw = i32::try_from(leader)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("no pid"))?;
        stopped(leader)?;
        drop(relay);
        rustix::process::kill_process(raw, Signal::CONT)?;
        let mut seen = Vec::new();
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(200));
            seen.extend(group_left(leader, leader)?);
        }
        let ended = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty());
        assert!(
            seen.is_empty(),
            "members relayed after the cleanup: {seen:?}"
        );
        assert!(ended.is_ok(), "{ended:?}");
        assert!(
            wait_until(|| group_empty(leader)),
            "the relay's group did not end"
        );
        Ok(())
    }

    #[test]
    fn a_guard_ends_the_members_its_leader_made_after_the_record() -> io::Result<()> {
        // SIGS-02: a group whose leader goes on making members (as orphan_ignoring_term's loop does); a member made after
        // the guard's record is ended with the group while the leader is still the recorded process. The leader is
        // this test's own child, so the test's own cleanup below may use its number until it reaps it.
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 20 ]; do sleep 1000 & i=$((i+1)); sleep 0.05; done; wait",
            ])
            .process_group(0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let leader = child.id();
        let raw = i32::try_from(leader)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("no pid"))?;
        let outcome = (|| {
            if !wait_until(|| group_left(leader, leader).is_ok_and(|left| !left.is_empty())) {
                return Err(io::Error::other("no member came"));
            }
            let mut guard = Guard::of(&[leader]);
            guard.and_members_of(leader)?;
            let recorded = group_left(leader, leader)?;
            // A member made after the record, by its pid and start time.
            let mut later = None;
            wait_until(|| {
                later = group_left(leader, leader).ok().and_then(|left| {
                    left.into_iter()
                        .filter(|pid| !recorded.contains(pid))
                        .find_map(|pid| Some((pid, start_id(pid).ok()??)))
                });
                later.is_some()
            });
            let (pid, start) = later.ok_or_else(|| io::Error::other("no later member"))?;
            drop(guard);
            let ended = wait_until(|| matches!(ended(pid, Some(&start)), Ok(true)));
            let _ = signal_if_same(pid, &start, Signal::KILL);
            Ok::<_, io::Error>((pid, ended))
        })();
        // The test's own end: its child's group by its number while the child is unreaped, then the child reaped.
        let _ = kill_process_group(raw, Signal::KILL);
        let _ = child.wait();
        let (pid, ended) = outcome?;
        assert!(
            ended,
            "member {pid}, made after the guard's record, outlived the guard"
        );
        Ok(())
    }

    #[test]
    fn a_group_that_churns_is_never_seen_empty_until_it_is() -> io::Result<()> {
        // M2T05R-300: its members relay (each starts the next, then exits), so at every instant one is in the group
        // while no pid lasts: a scan of /proc can miss them all, the kernel's look-up of the group cannot.
        // A machine that runs this thread less often than every HELD_FOR loses track of the group, as decision 8 of
        // ADR-019 means it to: such a try, measured here, says nothing and is made again.
        for _ in 0..10 {
            if looks_at_a_churning_group()? {
                return Ok(());
            }
        }
        panic!("ten tries, in each this thread was not run for longer than HELD_FOR");
    }

    /// Whether this thread was run often enough to say something.
    fn looks_at_a_churning_group() -> io::Result<bool> {
        let mut relay = Relay::start()?;
        let leader = relay.pid();
        let mut seen = Instant::now();
        let found = found(leader)?;
        relay.go()?;
        relay.leader_ended()?;
        assert!(!found.unreaped());
        let (mut looks, mut scans_empty) = (0, 0);
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            let before = Instant::now();
            let group = found.look();
            if group == Group::Lost && seen.elapsed() > HELD_FOR {
                return Ok(false);
            }
            assert_eq!(group, Group::Held);
            seen = before;
            looks += 1;
            if group_left(leader, leader).is_ok_and(|left| left.is_empty()) {
                scans_empty += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // How often a whole scan read it as empty meanwhile (shown, not asserted: it depends on the scheduling).
        eprintln!("{looks} looks, all held; {scans_empty} scans read the group as empty");
        let stopped = found.stop(Duration::from_secs(2), Duration::from_secs(5));
        assert!(stopped.reaped, "{stopped:?}");
        assert_eq!(found.look(), Group::Empty);
        Ok(true)
    }

    #[test]
    fn a_leader_whose_state_cannot_be_read_is_not_taken_for_reaped() {
        // M2T05R-400: only its own pid (unreaped) and -1 (reaped) tell anything; an unreadable fdinfo, a missing
        // field, another namespace's 0 or any other number leave the group lost track of, never empty.
        assert_eq!(leader_shown(Some("42"), 42), Leader::Unreaped);
        assert_eq!(leader_shown(Some("-1"), 42), Leader::Reaped);
        for shown in [None, Some("0"), Some("43"), Some(""), Some("-2")] {
            assert_eq!(leader_shown(shown, 42), Leader::Unknown, "{shown:?}");
        }
        // A look whose fdinfo tells nothing (here no pidfd at all, so no Pid: field) for a group that is empty.
        let found = Found {
            identity: Identity {
                pid: 1 << 23,
                boot_id: String::new(),
                start_id: String::new(),
            },
            pidfd: OwnedFd::from(std::fs::File::open("/dev/null").expect("/dev/null")),
            held: Cell::new(Instant::now()),
            ended: Cell::new(false),
        };
        assert!(group_empty(found.identity.pid));
        assert_eq!(found.look(), Group::Lost);
        assert_eq!(
            found.stop(Duration::from_millis(10), Duration::from_millis(10)),
            Stopped {
                steps: vec![StopStep::Lost],
                reaped: false
            }
        );
    }

    #[test]
    fn a_zombie_leader_holds_its_group_until_it_is_reaped() -> io::Result<()> {
        // M2T05R-451: the first leg of Held. A leader that exited but is not reaped holds its number, however long
        // ago it was last looked at; once reaped, with nothing left in its group, the group is empty. This pins the
        // fdinfo reading on whatever kernel runs the tests.
        assert_eq!(HELD_FOR, Duration::from_millis(100));
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r go; exit 0"])
            .process_group(0)
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let leader = child.id();
        let _guard = Guard::of(&[leader]);
        let found = found(leader)?;
        drop(child.stdin.take());
        // A zombie by the parent's own view (ADR-022 decision 10, v2; CIR-350), not by its stat's state letter.
        assert!(wait_until(
            || found.leader() == Leader::Unreaped && matches!(child_ended(leader), Ok(true))
        ));
        std::thread::sleep(HELD_FOR + Duration::from_millis(50));
        assert_eq!(found.look(), Group::Held);
        child.wait()?;
        assert_eq!(found.leader(), Leader::Reaped);
        assert_eq!(found.look(), Group::Empty);
        Ok(())
    }

    #[test]
    fn a_pause_inside_the_identity_read_is_not_taken_for_a_fresh_look() -> io::Result<()> {
        // M2T05R-401, -551: the moment its group is known to be the attempt's is taken before the start time is read.
        // Here that read returns its (matching) value only after the leader has died and been reaped and HELD_FOR
        // has passed: its member, left in the group, gets nothing.
        let leader = leader_with_a_member_ignoring_term()?;
        let mut guard = Guard::of(&[leader]);
        guard.and_members_of(leader)?;
        let me = of(leader)?.ok_or_else(|| io::Error::other("it is not running"))?;
        let found = find_with(
            Some(i64::from(leader)),
            Some(&me.boot_id),
            Some(&me.start_id),
            |pid| {
                let read = start_id(pid);
                if let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
                    let _ = rustix::process::kill_process(pid, Signal::TERM);
                }
                wait_until(|| start_id(leader).is_ok_and(|s| s.is_none()));
                std::thread::sleep(HELD_FOR + Duration::from_millis(50));
                read
            },
        )?
        .map_err(|g| io::Error::other(format!("{g:?}")))?;
        assert_eq!(found.leader(), Leader::Reaped);
        assert_eq!(found.look(), Group::Lost);
        assert!(!group_empty(leader));
        Ok(())
    }

    #[test]
    fn a_number_used_only_as_another_users_pid_is_not_free() -> io::Result<()> {
        // M2T06R-850: the pid half of number_free on its own: a process of another user that leads no group (a kernel
        // thread, or a daemon in its parent's group) has its pid in use while no group has that number.
        let mine = rustix::process::getuid().as_raw();
        let other = std::fs::read_dir("/proc")?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|&pid| pid > 1)
            .find(|&pid| {
                let group = std::fs::read(format!("/proc/{pid}/stat"))
                    .ok()
                    .and_then(|stat| {
                        after_command_name(&stat)?
                            .split_whitespace()
                            .nth(2)?
                            .parse::<u32>()
                            .ok()
                    });
                let owner = std::fs::read_to_string(format!("/proc/{pid}/status"))
                    .ok()
                    .and_then(|s| {
                        s.lines()
                            .find_map(|l| l.strip_prefix("Uid:"))?
                            .split_whitespace()
                            .next()?
                            .parse::<u32>()
                            .ok()
                    });
                group.is_some_and(|g| g != pid)
                    && owner.is_some_and(|uid| uid != mine)
                    && group_empty(pid)
            });
        if let Some(other) = other {
            assert!(!number_free(other), "{other}");
        }
        // CLN1S-a: whether such a process of another user is visible depends on the machine (none in a pid namespace
        // of its own), so the same case is always made here as well: a child of this test, in this test's group, so
        // that no group has its pid as its number (the kernel does not ask whose the process is).
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r x"])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let leads_no_group = group_empty(pid);
        let free = number_free(pid);
        drop(child.stdin.take());
        let _ = child.wait();
        assert!(leads_no_group, "{pid} leads a group");
        assert!(!free, "{pid}");
        Ok(())
    }

    #[test]
    fn a_start_time_that_cannot_be_read_is_gone_only_when_the_pidfd_says_reaped() {
        // M2T06R-951: the mapping on its own: a pidfd whose fdinfo cannot be read (Unknown) proves nothing.
        assert_eq!(unread_start(Leader::Reaped, 7).ok(), Some(Gone::NoProcess));
        assert!(unread_start(Leader::Unreaped, 7).is_err());
        assert!(unread_start(Leader::Unknown, 7).is_err());
    }

    #[test]
    fn a_live_process_whose_proc_entry_cannot_be_seen_is_not_gone() -> io::Result<()> {
        // M2T06R-800: /proc can hide a live process (hidepid, a mount over it); only the kernel's answer for the
        // pid tells it is gone. The pidfd held a live process when its start time could not be read: an error (the
        // record cannot be confirmed), never NoProcess. Once the pidfd's process is reaped, NoProcess.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r x"])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let me = of(pid)?.ok_or_else(|| io::Error::other("it is not running"))?;
        let hidden = find_with(
            Some(i64::from(pid)),
            Some(&me.boot_id),
            Some(&me.start_id),
            |_| Ok(None),
        );
        let mut stdin = child.stdin.take();
        let ended = find_with(
            Some(i64::from(pid)),
            Some(&me.boot_id),
            Some(&me.start_id),
            |_| {
                drop(stdin.take());
                let _ = child.wait();
                Ok(None)
            },
        );
        assert!(
            hidden.is_err(),
            "{:?}",
            hidden.map(|f| f.map(|f| f.identity))
        );
        assert_eq!(ended?.err(), Some(Gone::NoProcess));
        Ok(())
    }

    #[test]
    fn a_stat_read_racing_a_reap_is_no_entry_and_the_pidfd_decides() -> io::Result<()> {
        // FLAKE-33 (REQ-041 b3): a read of /proc/<pid>/stat gives ESRCH, not ENOENT, when its lookup found the entry
        // and the kernel released the task before the read (proc_single_show, reading the open dentry, finds no task
        // of that pid) while its dentry lived: a reap racing the read, as when doctor's stop kills an orphan it adopted
        // and init reaps it as doctor ends. start_id took that for an inspection error. It is no entry (which proves
        // nothing alone, M2T06R-800), and the pidfd decides: its process still alive, the same read is an error (the
        // record cannot be confirmed); its process reaped, NoProcess. The raw error goes through start_id's own
        // mapping at the seam where `find` reads the start time (read_start is start_id there). The child ends once
        // its pipe is closed, so an early error leaves none behind.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r x"])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let me = of(pid)?.ok_or_else(|| io::Error::other("it is not running"))?;
        fn open(pid: Pid) -> rustix::io::Result<OwnedFd> {
            pidfd_open(pid, PidfdFlags::empty())
        }
        let esrch = |pid: u32| {
            start_id_from(
                Err(io::Error::from_raw_os_error(
                    rustix::io::Errno::SRCH.raw_os_error(),
                )),
                pid,
            )
        };
        let alive = find_with_open(
            Some(i64::from(pid)),
            Some(&me.boot_id),
            Some(&me.start_id),
            esrch,
            open,
        );
        // The pidfd is opened on the live child; the child is killed and reaped inside the read, which then tells
        // ESRCH as the kernel's read does once its task is released: the same order as the racing read.
        let reaped_read = find_with_open(
            Some(i64::from(pid)),
            Some(&me.boot_id),
            Some(&me.start_id),
            |_| {
                child.kill()?;
                child.wait()?;
                esrch(pid)
            },
            open,
        );
        // The record's own error (the pidfd's process not known gone), never the raw ESRCH of a read left unmapped.
        let unread = alive.expect_err("a live process read as gone");
        assert!(
            unread.raw_os_error().is_none(),
            "the read's ESRCH escaped start_id's mapping: {unread:?}"
        );
        assert!(
            reaped_read.is_ok(),
            "a reaped process read as an inspection error: {reaped_read:?}"
        );
        assert_eq!(reaped_read?.err(), Some(Gone::NoProcess));
        Ok(())
    }

    #[test]
    fn an_esrch_from_a_stat_read_is_no_entry_and_no_other_failure_is() {
        // FLAKE-33: start_id's mapping of one read on its own. ESRCH (the process released between its lookup and
        // the read) and ENOENT are no entry; any other failed read is that error, never "no entry"; a stat read is
        // its start time, and one without it an error.
        let raw = |e: rustix::io::Errno| Err(io::Error::from_raw_os_error(e.raw_os_error()));
        assert_eq!(
            start_id_from(raw(rustix::io::Errno::SRCH), 7).unwrap(),
            None,
            "ESRCH: the process was released before the read"
        );
        assert_eq!(
            start_id_from(raw(rustix::io::Errno::NOENT), 7).unwrap(),
            None
        );
        for e in [
            rustix::io::Errno::PERM,
            rustix::io::Errno::ACCESS,
            rustix::io::Errno::MFILE,
            rustix::io::Errno::NOMEM,
            rustix::io::Errno::INTR,
            rustix::io::Errno::IO,
        ] {
            let error = start_id_from(raw(e), 7).expect_err("a failed read is an error");
            assert_eq!(error.raw_os_error(), Some(e.raw_os_error()), "{e:?}");
        }
        let stat = b"7 (a b) c) S 1 7 7 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 500 0".to_vec();
        assert_eq!(start_id_from(Ok(stat), 7).unwrap(), Some("500".to_owned()));
        for stat in [&b"7 (sleep"[..], b"7 (sleep) S 1", b"7 (x) \xff\xfe 1 7 7"] {
            assert!(start_id_from(Ok(stat.to_vec()), 7).is_err(), "{stat:?}");
        }
    }

    #[test]
    fn an_esrch_from_a_look_at_procs_entry_says_reaped_as_no_entry_does() {
        // FLAKE-33: a look at /proc/<pid> that answers ESRCH is taken as the same class as a stat read that does (a
        // task released between a lookup and the look, as the read's open dentry gives). This kernel answers `ENOENT`
        // for the look itself once the process is reaped, so the arm is a closed mapping, not an observed behaviour:
        // reaped, as no entry is. Any other failed look is an error, never "reaped" (CIR-003); an entry that is
        // there, not reaped.
        let raw = |e: rustix::io::Errno| Err(io::Error::from_raw_os_error(e.raw_os_error()));
        assert!(
            reaped_from(raw(rustix::io::Errno::SRCH)).unwrap(),
            "ESRCH: the process was released before the look"
        );
        assert!(reaped_from(raw(rustix::io::Errno::NOENT)).unwrap());
        for e in [
            rustix::io::Errno::PERM,
            rustix::io::Errno::ACCESS,
            rustix::io::Errno::MFILE,
            rustix::io::Errno::NOMEM,
            rustix::io::Errno::INTR,
            rustix::io::Errno::IO,
        ] {
            let error = reaped_from(raw(e)).expect_err("a failed look is an error");
            assert_eq!(error.raw_os_error(), Some(e.raw_os_error()), "{e:?}");
        }
        let here = std::fs::symlink_metadata("/proc/self").expect("this process's entry");
        assert!(!reaped_from(Ok(here)).unwrap());
    }

    #[test]
    fn a_pid_with_no_process_by_either_answer_is_gone() {
        // M2T05R-553, -650: the kernels' answers for a number that is no process's own (see `no_process`).
        assert!(no_process(rustix::io::Errno::SRCH));
        assert!(no_process(rustix::io::Errno::INVAL));
        assert!(no_process(rustix::io::Errno::NOENT));
        assert!(!no_process(rustix::io::Errno::PERM));
        assert!(!no_process(rustix::io::Errno::MFILE));
    }

    #[test]
    fn a_pid_that_is_now_a_thread_of_another_process_is_gone() -> io::Result<()> {
        // M2T05R-650 (REQ-041 failure mode 2): a recorded pid that is now a live thread's id (here one of this test's
        // own) names no process of the attempt; pidfd_open refuses it (EINVAL up to 6.15, ENOENT from 6.16) and no
        // process group has that number, so the record is Gone, not uncertain.
        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            // `/proc/thread-self` links to `<pid>/task/<tid>`.
            let tid = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|link| {
                    link.file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.parse::<u32>().ok())
                });
            let _ = tid_tx.send(tid);
            let _ = stop_rx.recv();
        });
        let tid = tid_rx
            .recv()
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("no thread id"))?;
        assert_ne!(tid, std::process::id());
        let boot = boot_id()?;
        let seen = presence(Some(i64::from(tid)), Some(&boot), Some("1"));
        let _ = stop_tx.send(());
        let _ = thread.join();
        assert!(
            matches!(&seen, Ok(Presence::Gone(Gone::NoProcess))),
            "{seen:?}"
        );
        Ok(())
    }

    #[test]
    fn a_churning_group_whose_leader_is_gone_is_never_read_as_gone() -> io::Result<()> {
        // M2T05R-450: the reconcile's view of a record whose leader is gone (no pidfd of it): its relaying members
        // keep the group, so every inspection is Leaderless (no signal, slot kept), never Gone.
        let mut relay = Relay::start()?;
        let leader = relay.pid();
        let me = of(leader)?.ok_or_else(|| io::Error::other("it is not running"))?;
        relay.go()?;
        relay.leader_ended()?;
        let mut looks = 0;
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            let seen = presence(
                Some(i64::from(leader)),
                Some(&me.boot_id),
                Some(&me.start_id),
            )?;
            assert!(
                matches!(&seen, Presence::Leaderless(l) if l.pgid == leader),
                "after {looks}: {seen:?}"
            );
            looks += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(looks > 100);
        Ok(())
    }

    #[test]
    fn a_group_scan_that_fails_is_an_error_not_an_empty_group() -> io::Result<()> {
        // M2T05R-200: an unreadable /proc, or a stat that cannot be read for another reason than the process having
        // gone, never reads as an empty group.
        assert!(group_left_in(std::path::Path::new("/nonexistent-proc"), 1, 1).is_err());
        let fake = tempfile::tempdir()?;
        std::fs::create_dir(fake.path().join("42"))?;
        std::fs::create_dir(fake.path().join("42/stat"))?;
        assert!(group_left_in(fake.path(), 7, 7).is_err());
        // A process that ended while the scan ran (its directory without a stat) is skipped, not an error
        // (M2T05R-356).
        let only = tempfile::tempdir()?;
        std::fs::create_dir(only.path().join("43"))?;
        std::fs::create_dir(only.path().join("9"))?;
        std::fs::write(only.path().join("9/stat"), "9 (sh) S 1 7 7 0")?;
        std::fs::create_dir(only.path().join("7"))?;
        std::fs::write(only.path().join("7/stat"), "7 (sh) S 1 7 7 0")?;
        std::fs::write(only.path().join("self"), "")?;
        assert_eq!(group_left_in(only.path(), 7, 7)?, [9]);
        Ok(())
    }

    #[test]
    fn a_stat_that_cannot_be_read_as_one_is_an_error_naming_what_was_read() -> io::Result<()> {
        // M2T07R-1100: an unparsable stat stays an error (M2T05R-200), and the error carries the bytes read, escaped
        // and bounded, so a failure seen once tells its cause.
        for stat in [
            &b""[..],
            b"12 (sh",
            b"12 (sh) S 1",
            b"12 (x) \xff\xfe 1 7 7",
        ] {
            let fake = tempfile::tempdir()?;
            std::fs::create_dir(fake.path().join("12"))?;
            std::fs::write(fake.path().join("12/stat"), stat)?;
            let error =
                group_left_in(fake.path(), 7, 7).expect_err("an unparsable stat is an error");
            let text = error.to_string();
            assert!(text.contains("/12/stat has no process group"), "{text}");
            let shown = format!("{:?}", String::from_utf8_lossy(stat));
            assert!(text.contains(&shown), "{text} lacks {shown}");
        }
        let fake = tempfile::tempdir()?;
        std::fs::create_dir(fake.path().join("12"))?;
        std::fs::write(fake.path().join("12/stat"), "x".repeat(10_000))?;
        let text = group_left_in(fake.path(), 7, 7)
            .expect_err("unparsable")
            .to_string();
        assert!(text.len() < 1_000, "bounded: {} bytes", text.len());
        Ok(())
    }

    #[test]
    fn a_start_time_is_read_as_bytes_and_a_failed_read_is_an_error() -> io::Result<()> {
        // ADR-022 decision 10, v2: the start time names the process; a stat gone is no process of that start; any
        // other failed read, or a stat read without its fields, is an error, never "another process" (M2T07R-1151).
        let fake = tempfile::tempdir()?;
        let stat = |pid: &str, state: &str, start: &str| {
            format!(
                "{pid} (a b) c) {state} 1 {pid} {pid} 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0 0"
            )
        };
        for (pid, state) in [("10", "Z"), ("11", "X"), ("12", "S")] {
            std::fs::create_dir(fake.path().join(pid))?;
            std::fs::write(fake.path().join(pid).join("stat"), stat(pid, state, "500"))?;
        }
        let differs = |pid: u32, start: &str| start_differs_in(fake.path(), pid, start);
        assert!(differs(9, "500")?, "gone");
        for pid in 10..=12 {
            // Whatever the state: the state letter decides nothing (CIR-100, -101).
            assert!(!differs(pid, "500")?, "{pid} the same process");
            assert!(differs(pid, "400")?, "{pid} its number another process's");
        }
        std::fs::create_dir_all(fake.path().join("16/stat"))?;
        assert!(differs(16, "500").is_err(), "a stat that is a directory");
        std::fs::create_dir(fake.path().join("17"))?;
        std::fs::write(fake.path().join("17/stat"), "17 (sh")?;
        assert!(differs(17, "500").is_err(), "no command name");
        std::fs::create_dir(fake.path().join("18"))?;
        std::fs::write(fake.path().join("18/stat"), "18 (sh) S 1")?;
        assert!(differs(18, "500").is_err(), "no start time");
        Ok(())
    }

    /// Wait (at most 10 s) until `until` holds.
    fn within(mut until: impl FnMut() -> io::Result<bool>, what: &str) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(10);
        while !until()? {
            if Instant::now() >= end {
                return Err(io::Error::other(format!("not {what} within 10 s")));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    #[test]
    fn a_leader_gone_before_its_threads_is_a_live_process_whose_identity_still_counts()
    -> io::Result<()> {
        // ADR-022 decision 10, v2 (CIR-002, -101): the main thread calls pthread_exit while a worker runs on, so the
        // leader shows Z with the process alive until the worker ends; a start time other than its own still says the
        // recorded process is gone, whatever the state.
        let dir = tempfile::tempdir()?;
        let (beat, go) = (dir.path().join("beat"), dir.path().join("go"));
        let mut child = std::process::Command::new("python3")
            .args([
                "-c",
                "import ctypes, os, sys, threading, time\n\
                 def work():\n    open(sys.argv[1], 'w').close()\n    end = time.monotonic() + 30\n    \
                 while not os.path.exists(sys.argv[2]) and time.monotonic() < end:\n        time.sleep(0.01)\n\
                 threading.Thread(target=work).start()\nctypes.CDLL(None).pthread_exit(None)\n",
            ])
            .arg(&beat)
            .arg(&go)
            .spawn()?;
        let pid = child.id();
        let start = start_id(pid)?.ok_or_else(|| io::Error::other("no start time"))?;
        let state = || -> io::Result<String> {
            let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
            Ok(after_command_name(&stat)
                .and_then(|f| f.split_whitespace().next())
                .unwrap_or_default()
                .to_owned())
        };
        let looked = (|| {
            within(|| Ok(beat.exists()), "working")?;
            within(|| Ok(state()? == "Z"), "a zombie leader")?;
            assert!(!ended(pid, Some(&start))?, "a Z leader whose worker runs");
            assert!(!ended(pid, None)?, "a Z leader whose worker runs");
            assert!(
                ended(pid, Some("0"))?,
                "another start time: the recorded process is gone"
            );
            std::fs::write(&go, "")?;
            within(|| ended(pid, Some(&start)), "ended once its worker ended")
        })();
        let _ = child.kill();
        child.wait()?;
        looked
    }

    #[test]
    fn a_child_whose_thread_execs_is_never_read_as_ended_by_its_parent() -> io::Result<()> {
        // ADR-022 decision 10, v2 (CIR-100, -200): a thread other than the main one execs, 200 times, the kernel's
        // de_thread giving it the leader's number and start time while a lockless look can meet the old leader being
        // released; once with the main thread gone by pthread_exit, once with it asleep and killed by the exec. Until
        // the last image says it is the last, the parent's view (child_ended) never says ended.
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("again.py");
        std::fs::write(
            &script,
            "import ctypes, os, sys, threading, time\n\
             n, last, mode = int(sys.argv[1]), sys.argv[2], sys.argv[3]\n\
             if n >= 200:\n    open(last, 'w').close()\n    sys.exit(0)\n\
             def again():\n    os.execv(sys.executable, [sys.executable, sys.argv[0], str(n + 1), last, mode])\n\
             threading.Thread(target=again).start()\n\
             if mode == 'exit':\n    ctypes.CDLL(None).pthread_exit(None)\ntime.sleep(30)\n",
        )?;
        for mode in ["exit", "sleep"] {
            let last = dir.path().join(format!("last-{mode}"));
            let mut child = std::process::Command::new("python3")
                .arg(&script)
                .arg("0")
                .arg(&last)
                .arg(mode)
                .spawn()?;
            let pid = child.id();
            let (mut looks, mut early) = (0u32, 0u32);
            let end = Instant::now() + Duration::from_secs(60);
            let watched = (|| {
                while child.try_wait()?.is_none() && Instant::now() < end {
                    looks += 1;
                    // The marker is read after the look: an end seen before the last image made it is a wrong end.
                    if child_ended(pid)? && !last.exists() {
                        early += 1;
                    }
                }
                Ok::<(), io::Error>(())
            })();
            let _ = child.kill();
            let status = child.wait()?;
            watched?;
            assert!(
                last.exists(),
                "{mode}: the last image never ran: {status:?}"
            );
            assert_eq!(early, 0, "{mode}: ended before the end, in {looks} looks");
        }
        Ok(())
    }

    /// The processes running `python3 <script> <ready>`, once the child it forks (and, when `exec`, that child exec'd as
    /// the same command line) has written its pid to `ready`, its own event: what [`running_with`] finds, the
    /// parent's pid and the child's.
    fn scanned(dir: &std::path::Path, exec: bool) -> io::Result<(Vec<u32>, u32, u32)> {
        use std::os::unix::process::CommandExt as _;
        let script = dir.join("fork.py");
        std::fs::write(
            &script,
            "import os, sys, time\n\
             if os.environ.pop('HOH_CHILD', None):\n    open(sys.argv[1], 'w').write(str(os.getpid()))\n    \
             time.sleep(30)\n    sys.exit(0)\n\
             if os.fork() == 0:\n    \
             if os.environ.get('HOH_EXEC'):\n        os.environ['HOH_CHILD'] = '1'\n        \
             os.execv(sys.executable, ['python3'] + sys.argv)\n    \
             open(sys.argv[1], 'w').write(str(os.getpid()))\n    time.sleep(30)\n    os._exit(0)\n\
             time.sleep(30)\n",
        )?;
        let ready = dir.join(if exec { "exec-ready" } else { "fork-ready" });
        let mut parent = std::process::Command::new("python3");
        parent
            .arg(&script)
            .arg(&ready)
            .env_remove("HOH_CHILD")
            .process_group(0);
        if exec {
            parent.env("HOH_EXEC", "1");
        } else {
            parent.env_remove("HOH_EXEC");
        }
        let mut parent = parent.spawn()?;
        let wanted = [
            b"python3\0".as_slice(),
            script.as_os_str().as_encoded_bytes(),
            b"\0",
            ready.as_os_str().as_encoded_bytes(),
            b"\0",
        ]
        .concat();
        let looked = (|| {
            within(
                || Ok(std::fs::read_to_string(&ready).is_ok_and(|r| !r.is_empty())),
                "a child ready",
            )?;
            let child: u32 = std::fs::read_to_string(&ready)?
                .parse()
                .map_err(|_| io::Error::other("no child pid"))?;
            Ok::<_, io::Error>((running_with(|c| c == wanted.as_slice())?, child))
        })();
        if let Some(group) = i32::try_from(parent.id()).ok().and_then(Pid::from_raw) {
            let _ = kill_process_group(group, Signal::KILL);
        }
        parent.wait()?;
        let (found, child) = looked?;
        Ok((found, parent.id(), child))
    }

    #[test]
    fn a_copy_forked_before_its_exec_is_no_second_process_of_its_command_line() -> io::Result<()> {
        // Two "hosts" were seen at once in a local run of test_005_02: a host's copy forked to start a command shows
        // the host's command line until it execs (ADR-022 decision 10, v2).
        let dir = tempfile::tempdir()?;
        let (found, parent, _) = scanned(dir.path(), false)?;
        assert_eq!(found, [parent]);
        Ok(())
    }

    #[test]
    fn a_child_execd_as_the_same_command_line_is_a_second_process() -> io::Result<()> {
        // CIR-102: whose parent is a match proves nothing; only the kernel's PF_FORKNOEXEC tells a copy not exec'd.
        let dir = tempfile::tempdir()?;
        let (mut found, parent, child) = scanned(dir.path(), true)?;
        found.sort_unstable();
        let mut want = [parent, child];
        want.sort_unstable();
        assert_eq!(found, want);
        Ok(())
    }

    #[test]
    fn a_kill_reaches_only_the_process_of_its_start_time() -> io::Result<()> {
        // ADR-022 decision 10, v2 (CIR-103, -152): another start time for the number gets no signal; its own does.
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let pid = child.id();
        let start = start_id(pid)?.ok_or_else(|| io::Error::other("no start time"))?;
        let looked = (|| {
            assert!(
                !signal_if_same(pid, "0", Signal::KILL)?,
                "another start time"
            );
            assert!(!ended(pid, Some(&start))?, "still running");
            assert!(
                signal_if_same(pid, &start, Signal::KILL)?,
                "its own start time"
            );
            within(|| ended(pid, Some(&start)), "killed")
        })();
        let _ = child.kill();
        child.wait()?;
        looked?;
        assert!(!signal_if_same(pid, &start, Signal::KILL)?, "reaped");
        Ok(())
    }

    #[test]
    fn a_parent_sees_its_child_end_and_a_held_pidfd_its_reap() -> io::Result<()> {
        // CIR-200, -201: alive, the child is neither ended nor reaped; killed, it is ended (a zombie) but not reaped;
        // waited for, it is reaped through the pidfd held, and no child any more (ECHILD, an error).
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let pid = child.id();
        let raw = Pid::from_raw(i32::try_from(pid).map_err(io::Error::other)?)
            .ok_or_else(|| io::Error::other("no pid"))?;
        let held = pidfd_open(raw, PidfdFlags::empty())?;
        let looked = (|| {
            assert!(!child_ended(pid)?);
            assert!(!reaped_held(&held, pid)?);
            pidfd_send_signal(held.as_fd(), Signal::KILL)?;
            within(|| child_ended(pid), "ended")?;
            assert!(!reaped_held(&held, pid)?, "a zombie is not reaped");
            Ok::<(), io::Error>(())
        })();
        let _ = child.kill();
        child.wait()?;
        looked?;
        assert!(reaped_held(&held, pid)?);
        assert!(
            child_ended(pid).is_err(),
            "no child of this process any more"
        );
        Ok(())
    }

    #[test]
    fn a_child_stopped_for_this_process_as_its_tracer_is_not_ended() -> io::Result<()> {
        // CIR-300: the child asks to be traced by this process (PTRACE_TRACEME) and execs, so it stops with SIGTRAP; a
        // tracer's waitid reports that stop (CLD_TRAPPED) even when only ends are asked for, and a stop is no end. Once
        // killed, the same child is ended.
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                "import ctypes, os, sys\n\
                 libc = ctypes.CDLL(None, use_errno=True)\n\
                 if libc.ptrace(0, 0, None, None) != 0:\n    \
                 sys.exit(os.strerror(ctypes.get_errno()))\n\
                 os.execv('/bin/sleep', ['sleep', '60'])\n",
            )
            .spawn()?;
        let pid = child.id();
        let raw = Pid::from_raw(i32::try_from(pid).map_err(io::Error::other)?)
            .ok_or_else(|| io::Error::other("no pid"))?;
        // Every look is taken and kept before the child is killed and reaped; the assertions come after, so none of
        // them leaves the traced child behind (CIR-401).
        let looked = (|| {
            let stops = rustix::process::WaitIdOptions::STOPPED
                | rustix::process::WaitIdOptions::EXITED
                | rustix::process::WaitIdOptions::NOHANG
                | rustix::process::WaitIdOptions::NOWAIT;
            let mut status = None;
            within(
                || {
                    status = rustix::process::waitid(rustix::process::WaitId::Pid(raw), stops)?;
                    Ok(status.is_some())
                },
                "stopped",
            )?;
            let status = status.ok_or_else(|| io::Error::other("no status"))?;
            let stopped = (status.trapped(), status.exited(), status.killed());
            Ok::<_, io::Error>((stopped, child_ended(pid)?))
        })();
        let _ = child.kill();
        let ended_once_killed = within(|| child_ended(pid), "ended once killed");
        let reaped = within(|| Ok(child.try_wait()?.is_some()), "reaped");
        let ((trapped, exited, killed), ended_while_stopped) = looked?;
        assert!(
            trapped,
            "the child never stopped for its tracer: exited {exited}, killed {killed}"
        );
        assert!(!ended_while_stopped, "a ptrace stop read as an end");
        ended_once_killed?;
        reaped
    }

    #[test]
    fn a_child_is_alive_until_it_is_reaped_or_a_zombie() -> io::Result<()> {
        // The same through the real /proc: a sleeping child is alive with its own start time; once it ends it is a
        // zombie, and once reaped it is gone.
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let pid = child.id();
        let start = start_id(pid)?.ok_or_else(|| io::Error::other("no start time"))?;
        assert!(!ended(pid, Some(&start))?);
        child.kill()?;
        let end = Instant::now() + Duration::from_secs(10);
        while !ended(pid, Some(&start))? {
            assert!(Instant::now() < end, "never a zombie");
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait()?;
        assert!(ended(pid, Some(&start))?);
        Ok(())
    }

    #[test]
    fn a_process_is_reaped_only_when_proc_has_no_entry_for_it() -> io::Result<()> {
        // ADR-022 decision 10, convention v2: alive or a zombie, its entry is there; reaped, it is not. A zombie is
        // awaited by the child's own state (ended), never by a sleep.
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let pid = child.id();
        let start = start_id(pid)?.ok_or_else(|| io::Error::other("no start time"))?;
        assert!(!reaped(pid)?);
        child.kill()?;
        let end = Instant::now() + Duration::from_secs(10);
        while !ended(pid, Some(&start))? {
            assert!(Instant::now() < end, "never a zombie");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!reaped(pid)?, "a zombie is not reaped");
        child.wait()?;
        assert!(reaped(pid)?);
        Ok(())
    }

    #[test]
    fn a_process_already_released_is_in_no_group() -> io::Result<()> {
        // M2T07R-1100's cause: a process being released (state X, its signal handlers gone) shows pgrp -1, the
        // kernel's value for a task whose group it has already left; a group outside this pid namespace shows 0.
        // Neither is in the group scanned, and neither is an error. Seen: "306724 (sleep) X 0 -1 -1 ...".
        let fake = tempfile::tempdir()?;
        for (pid, stat) in [
            ("306724", "306724 (sleep) X 0 -1 -1 0 -1 4210764 0 0"),
            ("13", "13 (sh) Z 1 0 0 0"),
            ("9", "9 (sh) S 1 7 7 0"),
            // The rule is the value, not the state (M2T07R-1200): the kernel reads the state before it takes the lock,
            // so a task being reaped can show Z with -1, and an X task before __exit_signal still shows its group.
            ("15", "15 (sh) Z 1 -1 -1 0"),
            ("16", "16 (sleep) X 1 7 7 0"),
        ] {
            std::fs::create_dir(fake.path().join(pid))?;
            std::fs::write(fake.path().join(pid).join("stat"), stat)?;
        }
        let mut left = group_left_in(fake.path(), 7, 7)?;
        left.sort_unstable();
        assert_eq!(left, [9, 16]);
        // Only the kernel's values are taken: a group below -1, or one past a pid_t, stays an error (M2T05R-200).
        for stat in ["14 (sh) S 1 -2 -2 0", "14 (sh) S 1 4294967303 7 0"] {
            let fake = tempfile::tempdir()?;
            std::fs::create_dir(fake.path().join("14"))?;
            std::fs::write(fake.path().join("14/stat"), stat)?;
            let text = group_left_in(fake.path(), 7, 7)
                .expect_err(stat)
                .to_string();
            assert!(text.contains("/14/stat has no process group"), "{text}");
        }
        Ok(())
    }

    #[test]
    fn a_pid_no_process_has_is_gone() -> io::Result<()> {
        // pid_max is at most 2^22: a larger pid never names a process.
        let boot = boot_id()?;
        assert_eq!(
            find(Some(1 << 23), Some(&boot), Some("1"))?.err(),
            Some(Gone::NoProcess)
        );
        Ok(())
    }
}
