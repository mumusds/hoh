//! Whose an unreadable process is (DC-FLAKE35, docs/adr/ADR-021.md decision 8d; docs/adr/ADR-022.md decision 19).
//!
//! A process of the host's user, started no earlier than the attempt's lower bound, still running, whose environment
//! and every thread's cannot be read (M2R-500) may be one of the attempt's that hid its marker, so it holds the proof.
//! Its verified parent chain shows it is not the attempt's when one of three rules holds, each chosen only by the
//! attempt's launcher record (who started its leader), never by the state of the process scanning:
//! - (a) the launcher is this process, a subreaper since before it started any root of the attempt, and the chain
//!   reaches its root without meeting it;
//! - (b) a link before the launcher is a root the launcher started for another owner: (b1) a current registration of
//!   this process's spawn ledger whose owner is not the attempt (only when the launcher is this process), or (b2)
//!   another STARTING or RUNNING attempt's recorded leader of the same launcher;
//! - (c) a link (up to the launcher when the chain meets it) started strictly before the attempt's `floor` and is
//!   neither the launcher nor one of its recorded ancestors.
//!
//! What cannot be verified counts, as before.

use std::path::Path;
use std::sync::Arc;

use super::{Proc, Stat, stat};

/// A process: its pid and its start time in clock ticks after boot (`stat` field 22).
pub(in crate::host) type Link = (u32, u64);

/// The process that launched an attempt's leader, as its `attempt.tracking` records it (`launcher`): its identity
/// (pid, start time, boot), the ancestors it verified when the host started (`None`: not verified), whether it was a
/// verified subreaper before its first registered start, and the attempt's lower bound `floor` (`CLOCK_BOOTTIME` in
/// clock ticks, rounded down, read before any start for the attempt).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host) struct Launcher {
    pub(in crate::host) pid: u32,
    pub(in crate::host) start: u64,
    pub(in crate::host) boot_id: String,
    pub(in crate::host) ancestors: Option<Vec<Link>>,
    pub(in crate::host) subreaper: bool,
    pub(in crate::host) floor: Option<u64>,
}

impl Launcher {
    /// As `attempt.tracking` records it.
    pub(in crate::host) fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "pid": self.pid,
            "start": self.start,
            "boot_id": self.boot_id,
            "ancestors": self.ancestors.as_ref().map(|a| a.iter().map(|(p, s)| [u64::from(*p), *s]).collect::<Vec<_>>()),
            "subreaper": self.subreaper,
            "floor": self.floor,
        })
    }

    /// From an `attempt.tracking` event's `launcher`: `None` when it has none or it is not whole (a record of an
    /// earlier host version uses none of the rules).
    pub(in crate::host) fn of(event: Option<&serde_json::Value>) -> Option<Launcher> {
        let record = event?.get("launcher")?;
        let ancestors = match record.get("ancestors")? {
            serde_json::Value::Null => None,
            list => Some(
                list.as_array()?
                    .iter()
                    .map(|pair| {
                        Some((
                            u32::try_from(pair.get(0)?.as_u64()?).ok()?,
                            pair.get(1)?.as_u64()?,
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        let floor = match record.get("floor")? {
            serde_json::Value::Null => None,
            floor => Some(floor.as_u64()?),
        };
        Some(Launcher {
            pid: u32::try_from(record.get("pid")?.as_u64()?).ok()?,
            start: record.get("start")?.as_u64()?,
            boot_id: record.get("boot_id")?.as_str()?.to_owned(),
            ancestors,
            subreaper: record.get("subreaper")?.as_bool()?,
            floor,
        })
    }

    fn is(&self, who: &Identity) -> bool {
        self.pid == who.pid && self.start == who.start && self.boot_id == who.boot_id
    }
}

/// A process by its pid, start time and boot (`/proc/sys/kernel/random/boot_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host) struct Identity {
    pub(in crate::host) pid: u32,
    pub(in crate::host) start: u64,
    pub(in crate::host) boot_id: String,
}

/// This process as the launcher of the attempts it starts (DC-FLAKE35, "拉起者记录"): its identity, the ancestors it
/// verified when the host started (`None`: not verified), and whether it became a verified subreaper before its first
/// registered start (only the product host, `HostConfig::subreaper`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host) struct Me {
    pub(in crate::host) identity: Identity,
    pub(in crate::host) ancestors: Option<Vec<Link>>,
    pub(in crate::host) subreaper: bool,
}

impl Me {
    /// This process now, read on `/proc`: `None` when its identity cannot be read (its attempts then have no launcher
    /// record and use none of the rules).
    pub(in crate::host) fn now(subreaper: bool) -> Option<Me> {
        let root = Path::new("/proc");
        let pid = std::process::id();
        let Stat::Read(me) = stat(root, pid) else {
            return None;
        };
        let identity = Identity {
            pid,
            start: me.start,
            boot_id: boot_id()?,
        };
        // Its chain is verified only in its own pid namespace, as an unreadable process's is.
        let ancestors = (ns_pids(&root.join("self/status")) == Some(vec![pid]))
            .then(|| walk(root, &me, &Pidfds, &mut || {}))
            .flatten()
            .map(|chain| chain.into_iter().skip(1).collect());
        Some(Me {
            identity,
            ancestors,
            subreaper,
        })
    }

    /// The launcher record of an attempt this process launches, its lower bound `floor`.
    pub(in crate::host) fn launcher(&self, floor: Option<u64>) -> Launcher {
        Launcher {
            pid: self.identity.pid,
            start: self.identity.start,
            boot_id: self.identity.boot_id.clone(),
            ancestors: self.ancestors.clone(),
            subreaper: self.subreaper,
            floor,
        }
    }
}

/// This boot's id (`/proc/sys/kernel/random/boot_id`), if it can be read.
pub(in crate::host) fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
}

/// An attempt's lower bound read now: `CLOCK_BOOTTIME` in clock ticks, rounded down. Every process forked after this
/// read starts no earlier (F4); `None` when the clock tick rate is unknown.
pub(in crate::host) fn floor_now() -> Option<u64> {
    let per_second = rustix::param::clock_ticks_per_second();
    if per_second == 0 {
        return None;
    }
    let now = hoh_core::delivery::boot_time();
    now.as_secs()
        .checked_mul(per_second)?
        .checked_add(u64::from(now.subsec_nanos()) * per_second / 1_000_000_000)
}

/// A current registration of this process's spawn ledger: a child it started, with the start time read once it was
/// spawned (`None`: not read, it never matches), and its owner (the `HOH_ATTEMPT_ID` it was started with, `None`: none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host) struct Registered {
    pub(in crate::host) pid: u32,
    pub(in crate::host) start: Option<u64>,
    pub(in crate::host) owner: Option<String>,
}

/// A STARTING or RUNNING attempt of the project with a recorded leader, and its launcher (`None`: none recorded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host) struct Leader {
    pub(in crate::host) attempt_id: String,
    pub(in crate::host) pid: u32,
    pub(in crate::host) start: u64,
    pub(in crate::host) boot_id: String,
    pub(in crate::host) launcher: Option<Identity>,
}

/// Where the rules read the other owners' roots, live (DCF35R-300): never copied when an [`super::Outside`] is built;
/// each pass reads it once, at its first judgement. `None`: it could not be read, and that pass does without (b1) or
/// (b2) (fail closed: the process counts).
pub(in crate::host) trait LineageSource: Send + Sync {
    /// This process's spawn ledger, its current registrations.
    fn registrations(&self) -> Option<Vec<Registered>>;
    /// The project's STARTING and RUNNING attempts with a recorded leader.
    fn leaders(&self) -> Option<Vec<Leader>>;
}

/// A source that can never be read (unit tests of the paths that take one and judge no unreadable process).
#[cfg(test)]
pub(in crate::host) struct Unread;

#[cfg(test)]
impl LineageSource for Unread {
    fn registrations(&self) -> Option<Vec<Registered>> {
        None
    }

    fn leaders(&self) -> Option<Vec<Leader>> {
        None
    }
}

/// A process held so its pid names no other while held: whether it has not exited (a pidfd not readable yet).
pub(in crate::host) trait Pin: Send {
    fn alive(&self) -> bool;
}

/// Why a process could not be held.
pub(in crate::host) enum Unpinned {
    /// It is not there (ESRCH).
    Gone,
    /// Anything else: nothing is verified.
    Failed,
}

/// How processes are held while a chain is walked: pidfds on the real /proc; a test's table on a tree of its own.
pub(in crate::host) trait Pinner: Send + Sync {
    fn pin(&self, pid: u32) -> Result<Box<dyn Pin>, Unpinned>;
}

/// Pidfds (`pidfd_open`), for `/proc`.
pub(in crate::host) struct Pidfds;

struct Pidfd(rustix::fd::OwnedFd);

impl Pin for Pidfd {
    fn alive(&self) -> bool {
        let mut fds = [rustix::event::PollFd::new(
            &self.0,
            rustix::event::PollFlags::IN,
        )];
        let none = rustix::event::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        confirmed(rustix::event::poll(&mut fds, Some(&none)))
    }
}

/// Whether a zero-timeout poll of a held process's pidfd for readability confirms it has not exited: only a poll that
/// ran and found it not readable does. A failed poll confirms nothing (fail closed, DCF35I-201): the link is not
/// counted and the walk goes again.
fn confirmed(polled: rustix::io::Result<usize>) -> bool {
    matches!(polled, Ok(0))
}

impl Pinner for Pidfds {
    fn pin(&self, pid: u32) -> Result<Box<dyn Pin>, Unpinned> {
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or(Unpinned::Failed)?;
        match rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty()) {
            Ok(fd) => Ok(Box::new(Pidfd(fd))),
            Err(rustix::io::Errno::SRCH) => Err(Unpinned::Gone),
            Err(_) => Err(Unpinned::Failed),
        }
    }
}

/// Why an unreadable process holds the proof (the user-visible reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host) enum Reason {
    /// Its chain was verified (or no rule is usable for the attempt) and no rule excludes it: it may be the attempt's.
    NotExcluded,
    /// Its chain could not be verified, it is in a nested pid namespace, or the host's view is not its own.
    Unverified,
}

impl Reason {
    pub(in crate::host) fn name(self) -> &'static str {
        match self {
            Reason::NotExcluded => "unreadable_not_excluded",
            Reason::Unverified => "unreadable_unverified",
        }
    }
}

/// What the rules say of one unreadable process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host) enum Verdict {
    /// Not the attempt's: it does not count.
    NotTheAttempts,
    /// It counts, as before.
    Counts(Reason),
}

/// The links a chain is walked through at most.
const LINKS_AT_MOST: usize = 4096;
/// The walks of one chain at most: a chain that changed under each counts.
const WALKS_AT_MOST: usize = 3;

/// What the rules for one attempt need: its launcher record (filled in once known, never changed after), the identity
/// of the process scanning, the live source of other owners' roots, and how processes are held.
pub(in crate::host) struct Lineage {
    attempt_id: String,
    /// `<project_id>/<attempt_id>`: the owner a registration of the attempt's has.
    owner: String,
    launcher: Option<Launcher>,
    me: Identity,
    source: Arc<dyn LineageSource>,
    pinner: Arc<dyn Pinner>,
}

impl Lineage {
    pub(in crate::host) fn new(
        project_id: &str,
        attempt_id: &str,
        me: Identity,
        source: Arc<dyn LineageSource>,
        pinner: Arc<dyn Pinner>,
    ) -> Lineage {
        Lineage {
            attempt_id: attempt_id.to_owned(),
            owner: format!("{project_id}/{attempt_id}"),
            launcher: None,
            me,
            source,
            pinner,
        }
    }

    /// The attempt's launcher record, once known: kept from then on (a later `None` or another record changes nothing).
    pub(in crate::host) fn set_launcher(&mut self, launcher: Option<Launcher>) {
        if self.launcher.is_none() {
            self.launcher = launcher;
        }
    }

    /// The attempt's lower bound, when its launcher record has one.
    pub(in crate::host) fn floor(&self) -> Option<u64> {
        self.launcher.as_ref().and_then(|l| l.floor)
    }

    /// A view for one pass (or one watchdog look): the source is read once, at the first judgement.
    pub(in crate::host) fn look(&self) -> Look<'_> {
        Look {
            lineage: self,
            registrations: None,
            leaders: None,
        }
    }
}

/// One pass's view of a [`Lineage`]: what the source said, read once.
pub(in crate::host) struct Look<'a> {
    lineage: &'a Lineage,
    registrations: Option<Option<Vec<Registered>>>,
    leaders: Option<Option<Vec<Leader>>>,
}

impl Look<'_> {
    /// Whose `process` is: an unreadable process of this user, running, not before the bound (as the caller found it).
    /// `beside` is called at every link of its chain and before the store is read (FL14-R-400).
    pub(in crate::host) fn judge(
        &mut self,
        root: &Path,
        process: &Proc,
        beside: &mut dyn FnMut(),
    ) -> Verdict {
        let lineage = self.lineage;
        // No record, or one of another boot: no rule is usable, the process counts as before.
        let Some(launcher) = lineage
            .launcher
            .as_ref()
            .filter(|l| l.boot_id == lineage.me.boot_id)
        else {
            return Verdict::Counts(Reason::NotExcluded);
        };
        // The chain is read in this host's pid namespace, and only one whose every process is in it can be verified
        // (E8: a process that setns'd into a nested namespace and forked has more than one NSpid).
        if ns_pids(&root.join("self/status")) != Some(vec![lineage.me.pid])
            || ns_pids(&root.join(process.pid.to_string()).join("status"))
                .is_none_or(|ns| ns.len() != 1)
        {
            return Verdict::Counts(Reason::Unverified);
        }
        let Some(chain) = walk(root, process, lineage.pinner.as_ref(), beside) else {
            return Verdict::Counts(Reason::Unverified);
        };
        let is_me = launcher.is(&lineage.me);
        let at = (launcher.pid, launcher.start);
        let met = chain.iter().position(|link| *link == at);
        let before = &chain[..met.unwrap_or(chain.len())];
        // (a) A live subreaper since before it started any root of the attempt adopts every orphan of the attempt at
        // the farthest: each of the attempt's processes stays in its subtree while it lives.
        if is_me && launcher.subreaper && met.is_none() {
            return Verdict::NotTheAttempts;
        }
        // (b1) Under a root this process started for another owner (or none): its subtree has none of the attempt's.
        if is_me
            && let Some(registrations) = self.registrations()
            && before.iter().any(|(pid, start)| {
                registrations.iter().any(|r| {
                    r.pid == *pid
                        && r.start == Some(*start)
                        && r.owner.as_deref() != Some(lineage.owner.as_str())
                })
            })
        {
            return Verdict::NotTheAttempts;
        }
        // (b2) Under another live attempt's leader started by the same launcher.
        let same = Identity {
            pid: launcher.pid,
            start: launcher.start,
            boot_id: launcher.boot_id.clone(),
        };
        beside();
        if let Some(leaders) = self.leaders()
            && before.iter().any(|(pid, start)| {
                leaders.iter().any(|b| {
                    b.attempt_id != lineage.attempt_id
                        && b.pid == *pid
                        && b.start == *start
                        && b.boot_id == lineage.me.boot_id
                        && b.launcher.as_ref() == Some(&same)
                })
            })
        {
            return Verdict::NotTheAttempts;
        }
        // (c) Under a process older than the floor that is neither the launcher nor one of its recorded ancestors.
        if let (Some(floor), Some(ancestors)) = (launcher.floor, launcher.ancestors.as_ref())
            && before
                .iter()
                .any(|link| link.1 < floor && !ancestors.contains(link))
        {
            return Verdict::NotTheAttempts;
        }
        Verdict::Counts(Reason::NotExcluded)
    }

    fn registrations(&mut self) -> Option<&Vec<Registered>> {
        let source = &self.lineage.source;
        self.registrations
            .get_or_insert_with(|| source.registrations())
            .as_ref()
    }

    fn leaders(&mut self) -> Option<&Vec<Leader>> {
        let source = &self.lineage.source;
        self.leaders
            .get_or_insert_with(|| source.leaders())
            .as_ref()
    }
}

/// The pids of a `status`'s `NSpid:` line, innermost last; `None` when it cannot be read or has none.
fn ns_pids(status: &Path) -> Option<Vec<u32>> {
    let status = std::fs::read(status).ok()?;
    let line = super::status_value(&status, "NSpid:")?;
    let pids = line
        .split_whitespace()
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    (!pids.is_empty()).then_some(pids)
}

/// One walk's outcome.
enum Walk {
    Chain(Vec<Link>),
    /// A link changed or went: walk again from the process.
    Again,
    /// Something could not be read or held: nothing is verified.
    Fail,
}

/// `process`'s verified parent chain, from itself (link 0) to its root (a process whose parent is 0): `None` when it
/// cannot be verified (fail closed). See [`walk_once`]; `beside` is called at every link.
fn walk(
    root: &Path,
    process: &Proc,
    pinner: &dyn Pinner,
    beside: &mut dyn FnMut(),
) -> Option<Vec<Link>> {
    for _ in 0..WALKS_AT_MOST {
        match walk_once(root, process, pinner, beside) {
            Walk::Chain(chain) => return Some(chain),
            Walk::Again => {}
            Walk::Fail => return None,
        }
    }
    None
}

/// One walk (DCF35R-106, -206, -107). The process is held first, then its `stat` read: the same start as listed pins
/// it. Each link: the held `c`'s `stat` gives its parent `p`; `p` is held; `p`'s `stat` read; `c`'s read again, and
/// `c`'s hold shows it has not exited. Only when `c`'s start and parent are unchanged and `p` started no later than
/// `c` does the link count, and `p` with its hold becomes the next `c`: the next link's first read is of that held
/// process, whose pid no other can take while it has not exited, so the identity across links does not rest on the
/// 10 ms tick (E1.3: an unchanged parent has not finished exiting, so it is the parent read). At most two holds at
/// once.
fn walk_once(root: &Path, process: &Proc, pinner: &dyn Pinner, beside: &mut dyn FnMut()) -> Walk {
    let held = match pinner.pin(process.pid) {
        Ok(pin) => pin,
        Err(Unpinned::Gone) => return Walk::Again,
        Err(Unpinned::Failed) => return Walk::Fail,
    };
    let mut c: (Link, Box<dyn Pin>) = ((process.pid, process.start), held);
    let mut chain = vec![c.0];
    loop {
        beside();
        if chain.len() > LINKS_AT_MOST {
            return Walk::Fail;
        }
        let (pid, start) = c.0;
        let ppid = match stat(root, pid) {
            Stat::Read(now) if now.start == start => now.ppid,
            Stat::Read(_) | Stat::Gone => return Walk::Again,
            Stat::Unreadable => return Walk::Fail,
        };
        if ppid == 0 {
            return Walk::Chain(chain);
        }
        let parent = match pinner.pin(ppid) {
            Ok(pin) => pin,
            Err(Unpinned::Gone) => return Walk::Again,
            Err(Unpinned::Failed) => return Walk::Fail,
        };
        let parent_start = match stat(root, ppid) {
            Stat::Read(p) => p.start,
            Stat::Gone => return Walk::Again,
            Stat::Unreadable => return Walk::Fail,
        };
        match stat(root, pid) {
            Stat::Read(now) if now.start == start && now.ppid == ppid => {}
            Stat::Read(_) | Stat::Gone => return Walk::Again,
            Stat::Unreadable => return Walk::Fail,
        }
        if !c.1.alive() || parent_start > start {
            return Walk::Again;
        }
        chain.push((ppid, parent_start));
        c = ((ppid, parent_start), parent);
    }
}

#[cfg(test)]
mod tests {
    //! Fake /proc trees (no real process): the launcher record, this process's identity and the holds come from the
    //! injected [`Lineage`]; the ledger and the store's leaders from a [`LineageSource`] table the test may change
    //! between passes. Each rule's test makes the other two unable to hold by construction.
    use super::super::{Outside, Proof, Tools, tools};
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn flake52_ns_pids_of_a_status_whose_name_is_not_utf8() -> R {
        // FLK5152-R-200: the `Name:` line is the process's own name, which need not be UTF-8; the `NSpid:` line is
        // ASCII and still read. A value that is not ASCII is not read.
        let dir = tempfile::tempdir()?;
        let status = dir.path().join("status");
        std::fs::write(&status, b"Name:\tw\xffr\nTgid:\t300\nNSpid:\t300\t7\n")?;
        assert_eq!(ns_pids(&status), Some(vec![300, 7]));
        std::fs::write(&status, b"Name:\tw\xffr\nNSpid:\t3\xff0\n")?;
        assert_eq!(ns_pids(&status), None);
        Ok(())
    }

    const BOOT: &str = "boot-1";
    /// This process, as the lineage sees it: pid 50, started at tick 40.
    const ME: (u32, u64) = (50, 40);
    /// A launcher that is not this process (a host that has died).
    const OTHER: (u32, u64) = (60, 30);
    const FLOOR: u64 = 600;
    const LEADER_START: &str = "800";

    fn me() -> Identity {
        Identity {
            pid: ME.0,
            start: ME.1,
            boot_id: BOOT.to_owned(),
        }
    }

    fn launcher(at: (u32, u64), subreaper: bool, ancestors: Option<Vec<Link>>) -> Launcher {
        Launcher {
            pid: at.0,
            start: at.1,
            boot_id: BOOT.to_owned(),
            ancestors,
            subreaper,
            floor: Some(FLOOR),
        }
    }

    /// One process of a fake tree: pid, parent, start, name, and whether its environment can be read.
    #[derive(Clone)]
    struct P {
        pid: u32,
        ppid: u32,
        start: u64,
        name: Vec<u8>,
        readable: bool,
        ns: String,
    }

    fn p(pid: u32, ppid: u32, start: u64) -> P {
        P {
            pid,
            ppid,
            start,
            name: b"proc".to_vec(),
            readable: true,
            ns: pid.to_string(),
        }
    }

    /// The process the scans meet: unreadable, this user's, running.
    fn hidden(pid: u32, ppid: u32, start: u64) -> P {
        P {
            readable: false,
            name: b"codex".to_vec(),
            ..p(pid, ppid, start)
        }
    }

    fn write(root: &Path, process: &P) -> std::io::Result<()> {
        let me = rustix::process::getuid().as_raw();
        let dir = root.join(process.pid.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let mut line = format!("{} (", process.pid).into_bytes();
        line.extend_from_slice(&process.name);
        line.extend_from_slice(
            format!(
                ") S {} {} {} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {} 0",
                process.ppid, process.pid, process.pid, process.start
            )
            .as_bytes(),
        );
        std::fs::write(dir.join("stat"), &line)?;
        if process.readable {
            std::fs::write(dir.join("environ"), b"PATH=/bin\0")?;
        } else {
            // A read that fails, as EACCES does: a directory.
            std::fs::create_dir_all(dir.join("environ"))?;
            std::fs::create_dir_all(dir.join(format!("task/{}/environ", process.pid)))?;
        }
        std::fs::write(
            dir.join("status"),
            format!(
                "Name:\tproc\nTgid:\t{}\nUid:\t{me}\t{me}\t{me}\t{me}\nNSpid:\t{}\n",
                process.pid, process.ns
            ),
        )?;
        Ok(())
    }

    /// A fake /proc with `processes`, this process's own status (NSpid `self_ns`), the pid cursor and a boot time.
    fn tree_with(processes: &[P], self_ns: &str) -> std::io::Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("sys/kernel"))?;
        std::fs::write(root.path().join("sys/kernel/ns_last_pid"), b"1000\n")?;
        std::fs::create_dir_all(root.path().join("self"))?;
        std::fs::write(
            root.path().join("self/status"),
            format!("Name:\thoh\nNSpid:\t{self_ns}\n"),
        )?;
        std::fs::write(root.path().join("stat"), b"cpu 0 0 0 0\nbtime 1764633600\n")?;
        for process in processes {
            write(root.path(), process)?;
        }
        Ok(root)
    }

    fn tree(processes: &[P]) -> std::io::Result<tempfile::TempDir> {
        tree_with(processes, &ME.0.to_string())
    }

    /// Holds on a fake tree: a pid is there while its directory is; a hold taken at one generation of a pid reports
    /// it exited once the pid's generation moved on (it exited, and its pid may name another process now). `hook`
    /// runs after each hold is taken, before the walk's next read: where a test changes the tree.
    struct Table {
        root: PathBuf,
        generations: Arc<Mutex<BTreeMap<u32, u64>>>,
        hook: Mutex<Option<Hook>>,
        fail: Mutex<Vec<u32>>,
    }

    use std::path::PathBuf;

    /// What runs after a hold is taken.
    type Hook = Box<dyn FnMut(u32) + Send>;

    struct Held {
        pid: u32,
        generation: u64,
        generations: Arc<Mutex<BTreeMap<u32, u64>>>,
    }

    impl Pin for Held {
        fn alive(&self) -> bool {
            self.generations
                .lock()
                .map(|g| g.get(&self.pid).copied().unwrap_or(0) == self.generation)
                .unwrap_or(false)
        }
    }

    impl Table {
        fn on(root: &Path) -> Arc<Table> {
            Arc::new(Table {
                root: root.to_owned(),
                generations: Arc::new(Mutex::new(BTreeMap::new())),
                hook: Mutex::new(None),
                fail: Mutex::new(Vec::new()),
            })
        }

        fn hook(&self, hook: impl FnMut(u32) + Send + 'static) {
            if let Ok(mut h) = self.hook.lock() {
                *h = Some(Box::new(hook));
            }
        }
    }

    impl Pinner for Table {
        fn pin(&self, pid: u32) -> Result<Box<dyn Pin>, Unpinned> {
            if self.fail.lock().map(|f| f.contains(&pid)).unwrap_or(true) {
                return Err(Unpinned::Failed);
            }
            if !self.root.join(pid.to_string()).exists() {
                return Err(Unpinned::Gone);
            }
            let generation = self
                .generations
                .lock()
                .map(|g| g.get(&pid).copied().unwrap_or(0))
                .map_err(|_| Unpinned::Failed)?;
            if let Ok(mut hook) = self.hook.lock()
                && let Some(hook) = hook.as_mut()
            {
                hook(pid);
            }
            Ok(Box::new(Held {
                pid,
                generation,
                generations: self.generations.clone(),
            }))
        }
    }

    /// The other owners' roots, as a table the test may change between passes; how often it was read.
    #[derive(Default)]
    struct Roots {
        registrations: Mutex<Option<Vec<Registered>>>,
        leaders: Mutex<Option<Vec<Leader>>>,
        reads: Mutex<usize>,
    }

    impl Roots {
        fn with(registrations: Vec<Registered>, leaders: Vec<Leader>) -> Arc<Roots> {
            Arc::new(Roots {
                registrations: Mutex::new(Some(registrations)),
                leaders: Mutex::new(Some(leaders)),
                reads: Mutex::new(0),
            })
        }

        fn empty() -> Arc<Roots> {
            Roots::with(Vec::new(), Vec::new())
        }

        fn register(&self, registered: Registered) {
            if let Ok(mut r) = self.registrations.lock() {
                r.get_or_insert_with(Vec::new).push(registered);
            }
        }

        fn lead(&self, leader: Leader) {
            if let Ok(mut l) = self.leaders.lock() {
                l.get_or_insert_with(Vec::new).push(leader);
            }
        }
    }

    impl LineageSource for Roots {
        fn registrations(&self) -> Option<Vec<Registered>> {
            if let Ok(mut reads) = self.reads.lock() {
                *reads += 1;
            }
            self.registrations.lock().ok()?.clone()
        }

        fn leaders(&self) -> Option<Vec<Leader>> {
            self.leaders.lock().ok()?.clone()
        }
    }

    fn registered(pid: u32, start: u64, owner: Option<&str>) -> Registered {
        Registered {
            pid,
            start: Some(start),
            owner: owner.map(str::to_owned),
        }
    }

    fn leader_of_b(pid: u32, start: u64, launched_by: (u32, u64), boot: &str) -> Leader {
        Leader {
            attempt_id: "B1".to_owned(),
            pid,
            start,
            boot_id: boot.to_owned(),
            launcher: Some(Identity {
                pid: launched_by.0,
                start: launched_by.1,
                boot_id: BOOT.to_owned(),
            }),
        }
    }

    fn lineage(roots: &Arc<Roots>, pins: &Arc<Table>, launcher: Option<Launcher>) -> Lineage {
        let mut lineage = Lineage::new("p", "A1", me(), roots.clone(), pins.clone());
        lineage.set_launcher(launcher);
        lineage
    }

    /// An outside of attempt p/A1 on `root` with `lineage`, its leader (pid 100, start 800) recorded and gone.
    fn outside(root: &Path, lineage: Option<Lineage>) -> Outside {
        let mut outside = Outside::new("p/A1")
            .born(Some(LEADER_START))
            .lineage(lineage)
            .with_root(Some(root.to_owned()));
        // DCF35R-500: setting the leader (as the cancel and the reconcile do) never moves the bound off the floor.
        outside.set_leader(Some(100), Some(LEADER_START));
        outside
    }

    fn two(root: &Path, lineage: Option<Lineage>) -> [Proof; 2] {
        let mut outside = outside(root, lineage);
        [outside.scan(), outside.scan()]
    }

    const DONE: [Proof; 2] = [Proof::Pending, Proof::Done];
    const HELD: [Proof; 2] = [Proof::Incomplete, Proof::Incomplete];
    /// Counted by the first scan, which met the changes; excluded by the second, which did not.
    const COUNTED_ONCE: [Proof; 2] = [Proof::Incomplete, Proof::Pending];

    #[test]
    fn a_judgement_looks_beside_itself_at_every_link_and_before_it_reads_the_store() -> R {
        // FL14-R-400: a chain may have LINKS_AT_MOST links and be walked WALKS_AT_MOST times, longer than what a scan's
        // caller watches may stay unlooked at.
        let processes = [
            hidden(300, 250, 900),
            p(250, 200, 800),
            p(200, 1, 700),
            p(1, 0, 650),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let (all, _) = super::super::processes(root.path());
        let process = all.iter().find(|p| p.pid == 300).ok_or("not listed")?;
        let lineage = lineage(&Roots::empty(), &pins, Some(launcher(ME, false, None)));
        let mut looks = 0;
        let verdict = lineage
            .look()
            .judge(root.path(), process, &mut || looks += 1);
        assert_eq!(verdict, Verdict::Counts(Reason::NotExcluded));
        assert_eq!(looks, 4 + 1);
        // Walked again when a link changed: the second link's process went and came back at the first walk.
        let generations = pins.generations.clone();
        let mut first = true;
        pins.hook(move |pid| {
            if pid == 200
                && std::mem::take(&mut first)
                && let Ok(mut g) = generations.lock()
            {
                g.insert(250, 1);
            }
        });
        let mut looks = 0;
        let _ = lineage
            .look()
            .judge(root.path(), process, &mut || looks += 1);
        assert_eq!(looks, 2 + 4 + 1);
        // And a pass hands its own look on: 7 listed, 4 read, a thread of the hidden one, and the judgement's 5.
        let mut looks = 0;
        let pass = outside(root.path(), Some(lineage)).pass(&mut super::super::Beside {
            look: &mut || looks += 1,
            at: std::time::Instant::now(),
            every: std::time::Duration::ZERO,
        });
        assert_eq!(pass.map(|p| p.holders.len()), Some(1));
        assert_eq!(looks, 7 + 4 + 1 + 5);
        Ok(())
    }

    #[test]
    fn an_unreadable_process_whose_chain_reaches_a_root_without_the_subreaper_launcher_is_not_the_attempts()
    -> R {
        // (a): P -> Y -> Z -> init. Y is not older than the floor and Z is a recorded ancestor, so (c) cannot hold; no
        // registration or leader is on the chain, so (b) cannot either.
        let ancestors = Some(vec![(200, 100), (1, 1)]);
        let processes = [
            hidden(300, 250, 900),
            p(250, 200, 800),
            p(200, 1, 100),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let roots = Roots::empty();
        let subreaper = launcher(ME, true, ancestors.clone());
        assert_eq!(
            two(
                root.path(),
                Some(lineage(&roots, &pins, Some(subreaper.clone())))
            ),
            DONE
        );
        // Recorded as no subreaper, or launched by another process: it counts.
        let not_subreaper = launcher(ME, false, ancestors.clone());
        assert_eq!(
            two(
                root.path(),
                Some(lineage(&roots, &pins, Some(not_subreaper)))
            ),
            HELD
        );
        let other = launcher(OTHER, true, ancestors.clone());
        assert_eq!(
            two(root.path(), Some(lineage(&roots, &pins, Some(other)))),
            HELD
        );
        // With the attempt's cgroup, P inside the user's manager (counted by the manager's range alone).
        let uid = rustix::process::getuid().as_raw();
        let manager =
            format!("0::/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/x.scope\n");
        std::fs::write(root.path().join("300/cgroup"), &manager)?;
        std::fs::write(root.path().join("self/cgroup"), &manager)?;
        let by_cgroup = |launcher: Launcher| {
            let mut outside = Outside::new("p/A1")
                .born(Some(LEADER_START))
                .by_cgroup(true)
                .lineage(Some(lineage(&roots, &pins, Some(launcher))))
                .with_root(Some(root.path().to_owned()));
            outside.set_leader(Some(100), Some(LEADER_START));
            [outside.scan(), outside.scan()]
        };
        assert_eq!(by_cgroup(subreaper), DONE);
        assert_eq!(by_cgroup(launcher(ME, false, ancestors)), HELD);
        Ok(())
    }

    #[test]
    fn an_unreadable_process_under_a_root_the_launcher_started_for_another_owner_is_not_the_attempts()
    -> R {
        // (b1): P -> X -> launcher (this process) -> init. X is not older than the floor, so (c) cannot hold; the chain
        // meets the launcher, so (a) cannot.
        let ancestors = Some(vec![(1, 1)]);
        let processes = [
            hidden(300, 250, 900),
            p(250, ME.0, 800),
            p(ME.0, 1, ME.1),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let record = launcher(ME, true, ancestors);
        let with = |registrations: Vec<Registered>| {
            two(
                root.path(),
                Some(lineage(
                    &Roots::with(registrations, Vec::new()),
                    &pins,
                    Some(record.clone()),
                )),
            )
        };
        assert_eq!(
            with(vec![registered(250, 800, Some("p/B1"))]),
            DONE,
            "owner B"
        );
        assert_eq!(
            with(vec![registered(250, 800, None)]),
            DONE,
            "no owner (a probe)"
        );
        assert_eq!(
            with(vec![registered(250, 800, Some("p/A1"))]),
            HELD,
            "owner A (its check or git)"
        );
        assert_eq!(
            with(Vec::new()),
            HELD,
            "no registration (an adopted orphan)"
        );
        let unread = Registered {
            pid: 250,
            start: None,
            owner: Some("p/B1".to_owned()),
        };
        assert_eq!(
            with(vec![unread]),
            HELD,
            "a registration without a start never matches"
        );
        assert_eq!(
            with(vec![registered(250, 801, Some("p/B1"))]),
            HELD,
            "another start"
        );
        // P is that root itself (a non-dumpable leader of B, DCF35R-107).
        assert_eq!(
            with(vec![registered(300, 900, Some("p/B1"))]),
            DONE,
            "P is B's root"
        );
        Ok(())
    }

    #[test]
    fn an_unreadable_process_under_another_attempts_leader_of_the_same_launcher_is_not_the_attempts()
    -> R {
        // (b2): the launcher has died; P -> L_B -> S -> init. L_B is not older than the floor and S is a recorded
        // ancestor, so (c) cannot hold; the launcher is not this process, so neither (a) nor (b1) is used.
        let ancestors = Some(vec![(200, 100), (1, 1)]);
        let processes = [
            hidden(300, 250, 900),
            p(250, 200, 800),
            p(200, 1, 100),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let record = launcher(OTHER, false, ancestors);
        let with = |leaders: Vec<Leader>| {
            two(
                root.path(),
                Some(lineage(
                    &Roots::with(Vec::new(), leaders),
                    &pins,
                    Some(record.clone()),
                )),
            )
        };
        assert_eq!(
            with(vec![leader_of_b(250, 800, OTHER, BOOT)]),
            DONE,
            "B of the same launcher"
        );
        assert_eq!(
            with(vec![leader_of_b(250, 800, (61, 30), BOOT)]),
            HELD,
            "B of another launcher (DCF35R-101)"
        );
        assert_eq!(
            with(vec![leader_of_b(250, 800, OTHER, "boot-0")]),
            HELD,
            "B's leader of another boot"
        );
        let mut itself = leader_of_b(250, 800, OTHER, BOOT);
        itself.attempt_id = "A1".to_owned();
        assert_eq!(with(vec![itself]), HELD, "the attempt's own leader");
        assert_eq!(
            with(vec![leader_of_b(300, 900, OTHER, BOOT)]),
            DONE,
            "P is L_B"
        );
        Ok(())
    }

    #[test]
    fn an_unreadable_process_under_a_process_older_than_the_floor_and_not_the_launchers_ancestor_is_not_the_attempts()
    -> R {
        // (c): the launcher is not this process ((a), (b1) unusable), no leader on the chain ((b2)); P -> K -> init.
        let roots = Roots::empty();
        let with = |k_start: u64, ancestors: Option<Vec<Link>>| -> R<[Proof; 2]> {
            let root = tree(&[hidden(300, 250, 900), p(250, 1, k_start), p(1, 0, 1)])?;
            let pins = Table::on(root.path());
            let ancestors = ancestors.map(|mut a| {
                a.push((1, 1));
                a
            });
            Ok(two(
                root.path(),
                Some(lineage(
                    &roots,
                    &pins,
                    Some(launcher(OTHER, false, ancestors)),
                )),
            ))
        };
        assert_eq!(
            with(500, Some(Vec::new()))?,
            DONE,
            "K older than the floor, not an ancestor"
        );
        assert_eq!(
            with(500, Some(vec![(250, 500)]))?,
            HELD,
            "K a recorded ancestor"
        );
        assert_eq!(
            with(FLOOR, Some(Vec::new()))?,
            HELD,
            "K in the floor's own tick"
        );
        // The attempt's git before its leader: older than the leader (800), not older than the floor. An
        // implementation judging by the leader's start would take it for an outsider.
        assert_eq!(
            with(700, Some(Vec::new()))?,
            HELD,
            "K the attempt's pre-leader git"
        );
        assert_eq!(with(500, None)?, HELD, "no ancestors recorded");
        Ok(())
    }

    #[test]
    fn a_registration_or_leader_recorded_after_the_outside_was_built_is_seen_by_the_next_pass() -> R
    {
        // DCF35R-300: the source is live, read once per pass, never copied when the outside is built.
        let ancestors = Some(vec![(200, 100), (1, 1)]);
        let in_process = [
            hidden(300, 250, 900),
            p(250, ME.0, 800),
            p(ME.0, 1, ME.1),
            p(1, 0, 1),
        ];
        let root = tree(&in_process)?;
        let pins = Table::on(root.path());
        let roots = Roots::empty();
        let mut early = outside(
            root.path(),
            Some(lineage(
                &roots,
                &pins,
                Some(launcher(ME, false, ancestors.clone())),
            )),
        );
        assert_eq!(early.scan(), Proof::Incomplete);
        roots.register(registered(250, 800, Some("p/B1")));
        assert_eq!([early.scan(), early.scan()], DONE, "B's registration");
        // B's leader recorded later, for a launcher that has died.
        let dead = tree(&[
            hidden(300, 250, 900),
            p(250, 200, 800),
            p(200, 1, 100),
            p(1, 0, 1),
        ])?;
        let pins = Table::on(dead.path());
        let roots = Roots::empty();
        let mut late = outside(
            dead.path(),
            Some(lineage(
                &roots,
                &pins,
                Some(launcher(OTHER, false, ancestors.clone())),
            )),
        );
        assert_eq!(late.scan(), Proof::Incomplete);
        roots.lead(leader_of_b(250, 800, OTHER, BOOT));
        assert_eq!([late.scan(), late.scan()], DONE, "B's leader");
        // The attempt's own launcher record filled in after the outside was built (it was STARTING): the rules from
        // the next pass on.
        let roots = Roots::with(vec![registered(250, 800, Some("p/B1"))], Vec::new());
        let pins = Table::on(root.path());
        let mut unrecorded = outside(root.path(), Some(lineage(&roots, &pins, None)));
        assert_eq!(unrecorded.scan(), Proof::Incomplete);
        unrecorded.set_launcher(Some(launcher(ME, false, ancestors.clone())));
        assert_eq!(
            [unrecorded.scan(), unrecorded.scan()],
            DONE,
            "the record filled in"
        );
        // Once recorded it stays: a later None changes nothing.
        unrecorded.set_launcher(None);
        assert_eq!(unrecorded.scan(), Proof::Done);
        // One read of the source per pass, however many processes it judges.
        let reads = roots.reads.lock().map(|r| *r).unwrap_or(0);
        assert!(reads <= 4, "the source was read {reads} times in 4 passes");
        Ok(())
    }

    #[test]
    fn an_unreadable_process_started_between_the_floor_and_the_leader_counts_unless_a_rule_excludes_it()
    -> R {
        // DCF35R-409, FIX1-03, DCF35R-500: P started at 700, after the floor (600) and before the leader (800). The
        // bound is the floor however the leader is set: no rule, it counts; (b1), it does not; with no floor recorded
        // the bound is the leader's start, and it does not count.
        let processes = [
            hidden(300, 250, 700),
            p(250, ME.0, 650),
            p(ME.0, 1, ME.1),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let record = launcher(ME, false, Some(vec![(1, 1)]));
        assert_eq!(
            two(
                root.path(),
                Some(lineage(&Roots::empty(), &pins, Some(record.clone())))
            ),
            HELD
        );
        let b1 = Roots::with(vec![registered(250, 650, None)], Vec::new());
        assert_eq!(
            two(root.path(), Some(lineage(&b1, &pins, Some(record.clone())))),
            DONE
        );
        let unfloored = Launcher {
            floor: None,
            ..record.clone()
        };
        assert_eq!(
            two(
                root.path(),
                Some(lineage(&Roots::empty(), &pins, Some(unfloored.clone())))
            ),
            DONE
        );
        // The watchdog's look: the leader (pid 100) lives, started at 800.
        let mut leader = p(100, 1, 800);
        leader.name = b"agent".to_vec();
        let mut with_leader = processes.to_vec();
        with_leader.push(leader);
        let watched = tree(&with_leader)?;
        let pins = Table::on(watched.path());
        let look = |roots: &Arc<Roots>, record: &Launcher| {
            tools(
                watched.path(),
                (100, Some(800)),
                "p/A1",
                Some(&lineage(roots, &pins, Some(record.clone()))),
            )
        };
        assert_eq!(look(&Roots::empty(), &record), Tools::Unknown);
        assert_eq!(look(&b1, &record), Tools::Absent);
        assert_eq!(look(&Roots::empty(), &unfloored), Tools::Absent);
        Ok(())
    }

    #[test]
    fn the_rules_follow_the_attempts_launcher_record_not_the_scanning_host() -> R {
        // DCF35R-101: an attempt launched by a host that has died. That record says subreaper; this process holds a
        // registration of owner B on the chain. Neither (a) nor (b1) is used for it.
        let ancestors = Some(vec![(220, 100), (1, 1)]);
        let processes = [
            hidden(300, 250, 900),
            p(250, 220, 800),
            p(220, 1, 100),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let roots = Roots::with(vec![registered(250, 800, Some("p/B1"))], Vec::new());
        assert_eq!(
            two(
                root.path(),
                Some(lineage(
                    &roots,
                    &pins,
                    Some(launcher(OTHER, true, ancestors.clone()))
                ))
            ),
            HELD
        );
        // (c) with the record's ancestors, not this process's: A's orphan adopted by S1 (220), the old host's
        // subreaper ancestor, recorded by it. It counts.
        assert_eq!(
            two(
                root.path(),
                Some(lineage(
                    &Roots::empty(),
                    &pins,
                    Some(launcher(OTHER, false, ancestors))
                ))
            ),
            HELD
        );
        Ok(())
    }

    #[test]
    fn without_a_launcher_record_an_unreadable_process_counts_as_before() -> R {
        let processes = [
            hidden(300, 250, 900),
            p(250, ME.0, 800),
            p(ME.0, 1, ME.1),
            p(1, 0, 1),
        ];
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let roots = Roots::with(vec![registered(250, 800, Some("p/B1"))], Vec::new());
        assert_eq!(two(root.path(), Some(lineage(&roots, &pins, None))), HELD);
        assert_eq!(two(root.path(), None), HELD);
        Ok(())
    }

    /// The (c) chain P -> K(older than the floor, not an ancestor) -> init, with a second parent K' of the same kind.
    fn changing() -> std::io::Result<tempfile::TempDir> {
        tree(&[
            hidden(300, 250, 900),
            p(250, 1, 500),
            p(251, 1, 501),
            p(1, 0, 1),
        ])
    }

    fn of_c(roots: &Arc<Roots>, pins: &Arc<Table>) -> Lineage {
        lineage(
            roots,
            pins,
            Some(launcher(OTHER, false, Some(vec![(1, 1)]))),
        )
    }

    #[test]
    fn a_link_that_changes_while_the_chain_is_walked_is_walked_again_and_three_changes_count_the_process()
    -> R {
        let roots = Roots::empty();
        // P's parent changes between the reads of a link, `changes` times in a row.
        for (changes, proofs) in [(1, DONE), (2, DONE), (3, COUNTED_ONCE)] {
            let root = changing()?;
            let pins = Table::on(root.path());
            let at = root.path().to_owned();
            let mut left = changes;
            let mut parent = 250;
            pins.hook(move |pid| {
                if (pid == 250 || pid == 251) && left > 0 {
                    left -= 1;
                    parent = if parent == 250 { 251 } else { 250 };
                    let _ = write(&at, &hidden(300, parent, 900));
                }
            });
            let mut outside = outside(root.path(), Some(of_c(&roots, &pins)));
            // Only the first scan's judgement meets the changes.
            assert_eq!(
                [outside.scan(), outside.scan()],
                proofs,
                "{changes} changes"
            );
        }
        // A link deleted between its hold and its read (it exited and was reaped), back for the next walk.
        let root = changing()?;
        let pins = Table::on(root.path());
        let at = root.path().to_owned();
        let mut step = 0;
        pins.hook(move |pid| {
            step += 1;
            match (pid, step) {
                (250, 2) => {
                    let _ = std::fs::remove_dir_all(at.join("250"));
                }
                (300, 3) => {
                    let _ = write(&at, &p(250, 1, 500));
                }
                _ => {}
            }
        });
        assert_eq!(
            two(root.path(), Some(of_c(&roots, &pins))),
            DONE,
            "a link gone"
        );
        // P exits once held and its pid is taken by a process started in the same tick, with the same parent: only
        // its hold tells (DCF35R-206).
        let root = changing()?;
        let pins = Table::on(root.path());
        let generations = pins.generations.clone();
        let mut reused = 0;
        pins.hook(move |pid| {
            if pid == 250 && reused < 3 {
                reused += 1;
                if let Ok(mut g) = generations.lock() {
                    *g.entry(300).or_insert(0) += 1;
                }
            }
        });
        assert_eq!(
            two(root.path(), Some(of_c(&roots, &pins))),
            COUNTED_ONCE,
            "reused three times"
        );
        Ok(())
    }

    #[test]
    fn a_link_that_cannot_be_read_counts_the_process() -> R {
        let roots = Roots::empty();
        let unverified =
            |outside: &Outside| {
                outside.holders().list.iter().any(|h| {
                    h.json()["pid"] == 300 && h.json()["reason"] == "unreadable_unverified"
                })
            };
        // A link's stat not understood once the walk reads it (after the listing).
        let root = changing()?;
        let pins = Table::on(root.path());
        let at = root.path().to_owned();
        pins.hook(move |pid| {
            if pid == 250 {
                let _ = std::fs::write(at.join("250/stat"), b"250 garbage");
            }
        });
        let mut garbled = outside(root.path(), Some(of_c(&roots, &pins)));
        assert_eq!(garbled.scan(), Proof::Incomplete, "a stat not understood");
        assert!(unverified(&garbled));
        let root = changing()?;
        let pins = Table::on(root.path());
        if let Ok(mut fail) = pins.fail.lock() {
            fail.push(250);
        }
        assert_eq!(
            two(root.path(), Some(of_c(&roots, &pins))),
            HELD,
            "a hold that fails"
        );
        // P's status without its NSpid line.
        let root = changing()?;
        let uid = rustix::process::getuid().as_raw();
        std::fs::write(
            root.path().join("300/status"),
            format!("Name:\tcodex\nTgid:\t300\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )?;
        let pins = Table::on(root.path());
        assert_eq!(
            two(root.path(), Some(of_c(&roots, &pins))),
            HELD,
            "P's NSpid not read"
        );
        // Over 4096 links: a chain of 4200 processes each started no earlier than its parent.
        let mut long: Vec<P> = (0..4200).map(|i| p(10_000 + i, 10_001 + i, 900)).collect();
        long.push(p(14_200, 250, 900));
        long.extend([hidden(300, 10_000, 900), p(250, 1, 500), p(1, 0, 1)]);
        let root = tree(&long)?;
        let pins = Table::on(root.path());
        let mut deep = outside(root.path(), Some(of_c(&roots, &pins)));
        assert_eq!(deep.scan(), Proof::Incomplete, "a chain too long");
        Ok(())
    }

    #[test]
    fn an_unreadable_process_in_a_nested_pid_namespace_counts() -> R {
        let roots = Roots::empty();
        let mut nested = hidden(300, 250, 900);
        nested.ns = "300\t5".to_owned();
        let root = tree(&[nested, p(250, 1, 500), p(1, 0, 1)])?;
        let pins = Table::on(root.path());
        let mut outside = outside(root.path(), Some(of_c(&roots, &pins)));
        assert_eq!([outside.scan(), outside.scan()], HELD);
        assert_eq!(
            outside
                .holders()
                .list
                .first()
                .map(|h| h.json()["reason"].clone()),
            Some(serde_json::json!("unreadable_unverified"))
        );
        Ok(())
    }

    #[test]
    fn a_host_whose_proc_is_not_its_own_pid_namespace_counts_every_unreadable_process() -> R {
        let roots = Roots::empty();
        for self_ns in [format!("{}\t3", ME.0), "51".to_owned()] {
            let root = tree_with(
                &[hidden(300, 250, 900), p(250, 1, 500), p(1, 0, 1)],
                &self_ns,
            )?;
            let pins = Table::on(root.path());
            assert_eq!(
                two(root.path(), Some(of_c(&roots, &pins))),
                HELD,
                "{self_ns:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_watchdog_takes_an_unreadable_process_outside_the_attempt_for_no_tool() -> R {
        // Each rule once; the leader (pid 100, started at 800) lives; without the lineage each is unknown.
        let leader = |ppid: u32| p(100, ppid, 800);
        let ancestors = Some(vec![(200, 100), (1, 1)]);
        let cases: [(&str, Vec<P>, Launcher, Arc<Roots>); 3] = [
            (
                "(a)",
                vec![
                    hidden(300, 250, 900),
                    p(250, 200, 800),
                    p(200, 1, 100),
                    p(1, 0, 1),
                    leader(ME.0),
                    p(ME.0, 1, ME.1),
                ],
                launcher(ME, true, ancestors.clone()),
                Roots::empty(),
            ),
            (
                "(b1)",
                vec![
                    hidden(300, 250, 900),
                    p(250, ME.0, 800),
                    p(ME.0, 1, ME.1),
                    p(1, 0, 1),
                    leader(ME.0),
                ],
                launcher(ME, false, ancestors.clone()),
                Roots::with(vec![registered(250, 800, Some("p/B1"))], Vec::new()),
            ),
            (
                "(c)",
                vec![
                    hidden(300, 250, 900),
                    p(250, 1, 500),
                    p(1, 0, 1),
                    leader(OTHER.0),
                ],
                launcher(OTHER, false, Some(vec![(1, 1)])),
                Roots::empty(),
            ),
        ];
        for (rule, processes, record, roots) in cases {
            let root = tree(&processes)?;
            let pins = Table::on(root.path());
            let with = lineage(&roots, &pins, Some(record));
            assert_eq!(
                tools(root.path(), (100, Some(800)), "p/A1", Some(&with)),
                Tools::Absent,
                "{rule}"
            );
            assert_eq!(
                tools(root.path(), (100, Some(800)), "p/A1", None),
                Tools::Unknown,
                "{rule} without"
            );
        }
        Ok(())
    }

    #[test]
    fn an_incomplete_scan_names_its_holders() -> R {
        let roots = Roots::empty();
        let named = |outside: &Outside| -> Vec<serde_json::Value> {
            outside.holders().list.iter().map(Holder::json).collect()
        };
        use super::super::Holder;
        // Its chain through the launcher, no rule excludes it.
        let through = tree(&[
            hidden(300, 250, 900),
            p(250, ME.0, 800),
            p(ME.0, 1, ME.1),
            p(1, 0, 1),
        ])?;
        let pins = Table::on(through.path());
        let mut outside_ = outside(
            through.path(),
            Some(lineage(
                &roots,
                &pins,
                Some(launcher(ME, false, Some(vec![(1, 1)]))),
            )),
        );
        assert_eq!(outside_.scan(), Proof::Incomplete);
        let ticks = rustix::param::clock_ticks_per_second();
        let at = hoh_core::time::rfc3339_utc(
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_764_633_600 + 900 / ticks),
        );
        assert_eq!(
            named(&outside_),
            [
                serde_json::json!({"pid": 300, "comm": "codex", "start_ticks": 900, "started_at": at,
                "reason": "unreadable_not_excluded"})
            ]
        );
        assert_eq!(outside_.holders().more, 0);
        // An orphan adopted by init: its chain does not pass the launcher (no (a) without a subreaper record).
        let orphan = tree(&[hidden(300, 1, 900), p(1, 0, 1), p(ME.0, 1, ME.1)])?;
        let pins = Table::on(orphan.path());
        let mut adopted = outside(
            orphan.path(),
            Some(lineage(
                &roots,
                &pins,
                Some(launcher(ME, false, Some(vec![(1, 1)]))),
            )),
        );
        assert_eq!(adopted.scan(), Proof::Incomplete);
        assert_eq!(named(&adopted)[0]["reason"], "unreadable_not_excluded");
        // Its chain cannot be verified.
        let unverified = changing()?;
        let pins = Table::on(unverified.path());
        if let Ok(mut fail) = pins.fail.lock() {
            fail.push(250);
        }
        let mut unread = outside(unverified.path(), Some(of_c(&roots, &pins)));
        assert_eq!(unread.scan(), Proof::Incomplete);
        let holders = named(&unread);
        assert!(
            holders
                .iter()
                .any(|h| h["pid"] == 300 && h["reason"] == "unreadable_unverified"),
            "{holders:?}"
        );
        // No process in particular: the allocations cannot be read.
        let cursorless = changing()?;
        std::fs::remove_file(cursorless.path().join("sys/kernel/ns_last_pid"))?;
        let pins = Table::on(cursorless.path());
        let mut blind = outside(cursorless.path(), Some(of_c(&roots, &pins)));
        assert_eq!(blind.scan(), Proof::Incomplete);
        assert_eq!(
            named(&blind),
            [serde_json::json!({"reason": "scan_incomplete"})]
        );
        // A complete scan has none.
        let clear = tree(&[p(1, 0, 1)])?;
        let pins = Table::on(clear.path());
        let mut quiet = outside(clear.path(), Some(of_c(&roots, &pins)));
        assert_eq!(quiet.scan(), Proof::Pending);
        assert!(quiet.holders().list.is_empty());
        Ok(())
    }

    #[test]
    fn a_holders_name_is_cleaned_and_the_list_capped() -> R {
        // Nine holders, names with ESC, a newline, bytes not UTF-8 and a bidi override; at most 8 listed, 1 more.
        let mut processes = vec![p(1, 0, 1), p(ME.0, 1, ME.1)];
        let names: [&[u8]; 9] = [
            b"\x1b[31mred",
            b"two\nlines",
            b"bad\xff\xfe",
            "rtl\u{202e}txt".as_bytes(),
            b"\x7fdel",
            b"a(b) c",
            b"0123456789abcde",
            b"plain",
            b"ninth",
        ];
        for (i, name) in names.iter().enumerate() {
            let mut holder = hidden(300 + u32::try_from(i)?, ME.0, 900);
            holder.name = name.to_vec();
            processes.push(holder);
        }
        let root = tree(&processes)?;
        let pins = Table::on(root.path());
        let mut outside = outside(
            root.path(),
            Some(lineage(
                &Roots::empty(),
                &pins,
                Some(launcher(ME, false, Some(vec![(1, 1)]))),
            )),
        );
        assert_eq!(outside.scan(), Proof::Incomplete);
        let holders = outside.holders();
        let mut comms: Vec<String> = holders
            .list
            .iter()
            .map(|h| h.json()["comm"].as_str().unwrap_or("?").to_owned())
            .collect();
        comms.sort();
        assert_eq!(holders.list.len(), 8);
        assert_eq!(holders.more, 1);
        let mut every = [
            "?[31mred",
            "two?lines",
            "bad??",
            "rtl?txt",
            "?del",
            "a(b) c",
            "0123456789abcde",
            "plain",
            "ninth",
        ]
        .map(str::to_owned)
        .to_vec();
        every.sort();
        assert!(comms.iter().all(|c| every.contains(c)), "{comms:?}");
        assert!(
            comms
                .iter()
                .all(|c| !c.chars().any(char::is_control) && c.chars().count() <= 16)
        );
        Ok(())
    }

    #[test]
    fn a_hold_confirms_its_process_alive_only_by_a_poll_that_ran_and_found_its_pidfd_not_readable()
    {
        // DCF35I-201: a link counts only when the child's hold shows it has not exited. A poll that failed shows
        // nothing: the link is not confirmed, so the walk goes again (and fails closed after WALKS_AT_MOST), as no
        // error ever accepts a link.
        assert!(confirmed(Ok(0)));
        assert!(!confirmed(Ok(1)));
        for errno in [
            rustix::io::Errno::INTR,
            rustix::io::Errno::NOMEM,
            rustix::io::Errno::INVAL,
            rustix::io::Errno::FAULT,
        ] {
            assert!(!confirmed(Err(errno)), "{errno:?} confirmed the link");
        }
    }

    #[test]
    fn a_pidfd_hold_says_alive_until_its_process_exits() -> R {
        // The real hold's wiring ([`Pidfds`]): a child of this test, alive, then killed and waited for.
        let mut child = std::process::Command::new("sleep").arg("60").spawn()?;
        let held = Pidfds.pin(child.id());
        let before = held.as_ref().map(|h| h.alive()).ok();
        child.kill()?;
        child.wait()?;
        let after = held.as_ref().map(|h| h.alive()).ok();
        assert_eq!((before, after), (Some(true), Some(false)));
        Ok(())
    }
}
