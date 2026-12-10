//! doctor's descendants (docs/adr/ADR-031.md, 设计修正 2, B): doctor is its children's subreaper, so a process one of
//! its helpers set apart (left its process group, `setsid`) and then orphaned is re-parented to doctor, and every
//! process doctor's helpers started is found by /proc's parent links from doctor down. The stop kills each one found
//! alive, by pidfd once its start time showed the pidfd holds the process seen, and scans again until one whole and
//! complete scan finds none alive (a /proc read or a pidfd that fails leaves a scan incomplete, never clean): a process
//! has ended only when its pidfd is readable, its whole thread group gone (a Z in /proc is no proof: CLT-1300), and only
//! on a scan after the one that first saw it, whose table shows what it forked as it exited (CLT-1451). So too one a scan
//! sees reaped as it reads its start time: its later table is read before the sweep ends (FLAKE-33). Nothing is
//! reaped here (no `P_ALL`, no ECHILD taken for proof): a registered helper is reaped through its handle, an adopted
//! orphan by init once doctor has ended.

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

/// A process as /proc showed it.
struct Seen {
    pid: u32,
    parent: u32,
    start: String,
}

/// What the sweep reads of /proc (a test's seam): the pids it lists and a process's stat.
trait Proc {
    fn pids(&self) -> std::io::Result<Vec<std::io::Result<u32>>>;
    fn stat(&self, pid: u32) -> std::io::Result<Vec<u8>>;
}

/// The real /proc.
struct RealProc;

impl Proc for RealProc {
    fn pids(&self) -> std::io::Result<Vec<std::io::Result<u32>>> {
        Ok(std::fs::read_dir("/proc")?
            .filter_map(|entry| match entry {
                Err(e) => Some(Err(e)),
                Ok(entry) => entry.file_name().to_str()?.parse::<u32>().ok().map(Ok),
            })
            .collect())
    }

    fn stat(&self, pid: u32) -> std::io::Result<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/stat"))
    }
}

/// Every process the /proc `proc` shows, and whether it was read whole: a /proc that cannot be listed, or a process's
/// stat that cannot be read for another reason than its being gone, leaves the table incomplete (CLT-1200). A refused
/// stat (a /proc mounted with hidepid) is such a reason, whoever owns the process: a setuid descendant's directory is
/// root's, yet doctor may signal it (CLT-1353, CLN4-150).
fn table_with(proc: &dyn Proc) -> (Vec<Seen>, bool) {
    let Ok(pids) = proc.pids() else {
        return (Vec::new(), false);
    };
    let mut complete = true;
    let mut seen = Vec::new();
    for pid in pids {
        let Ok(pid) = pid else {
            complete = false;
            continue;
        };
        let stat = match proc.stat(pid) {
            Ok(stat) => stat,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
                continue;
            }
            Err(_) => {
                complete = false;
                continue;
            }
        };
        // After the parenthesised command name: state (field 3), parent (4), ..., start time (22).
        let fields: Option<Vec<&str>> = hoh_agents::identity::after_command_name(&stat)
            .map(|rest| rest.split_whitespace().collect());
        let parsed = fields.and_then(|fields| {
            Some(Seen {
                pid,
                parent: fields.get(1)?.parse().ok()?,
                start: (*fields.get(19)?).to_owned(),
            })
        });
        match parsed {
            Some(one) => seen.push(one),
            None => complete = false,
        }
    }
    (seen, complete)
}

/// The descendants of `root` in `table`: its children, theirs, and so on.
fn under(root: u32, table: &[Seen]) -> Vec<&Seen> {
    let mut found: Vec<&Seen> = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for seen in table.iter().filter(|s| s.parent == parent && s.pid != root) {
            if !found.iter().any(|f| f.pid == seen.pid) {
                found.push(seen);
                parents.push(seen.pid);
            }
        }
    }
    found
}

/// Whether the process `pidfd` holds has exited (its pidfd readable).
fn exited(pidfd: &OwnedFd) -> bool {
    hoh_agents::identity::exited(pidfd).unwrap_or(false)
}

/// How many new pidfds one scan opens at most: the rest wait for the next scan, when those of the processes seen
/// ended are let go (CLT-1200).
const BATCH: usize = 32;

/// What a sweep left: the pids still alive at its last scan, and whether that scan was incomplete (a table not read
/// whole, a pidfd or a start time that could not be had, a descendant the scan saw reaped, whose later table is not
/// read yet, or more descendants than one scan takes on).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Swept {
    pub alive: Vec<u32>,
    pub incomplete: bool,
}

/// Kill every descendant of `root` found alive, scanning again until one whole, complete scan finds none alive or `end`
/// has come.
pub fn sweep(root: u32, end: Instant) -> Swept {
    sweep_with(root, end, &RealProc, hoh_agents::identity::start_id)
}

/// [`sweep`] over the /proc `proc` shows, each held process's start time read by `start_id` (a test's seam: a read
/// during which the process is reaped).
fn sweep_with(
    root: u32,
    end: Instant,
    proc: &dyn Proc,
    start_id: impl Fn(u32) -> std::io::Result<Option<String>>,
) -> Swept {
    // Those killed, by the pidfd the kill went through while it has not ended: one whose pidfd is readable has ended,
    // its pidfd is let go at once, and its number seen again belongs to another process.
    let mut killed: Vec<(u32, String, Option<OwnedFd>)> = Vec::new();
    loop {
        // Those killed that have ended let their pidfds go before the scan opens any (a killed orphan is a zombie the
        // scan skips, so it would never be looked at again).
        for (_, _, pidfd) in &mut killed {
            if pidfd.as_ref().is_some_and(exited) {
                *pidfd = None;
            }
        }
        let (table, mut complete) = table_with(proc);
        // Where a test holds a scan between its table and its looks at the processes in it (debug builds only).
        crate::debug_hold::at("sweep-scanned");
        let mut alive = Vec::new();
        let mut opened = 0;
        for seen in under(root, &table) {
            // A Z or X in /proc is no proof: a thread-group leader that called pthread_exit shows Z while its other
            // threads run (CLT-1300). Only its pidfd, readable once the whole thread group has exited, is.
            if let Some((_, _, pidfd)) = killed
                .iter_mut()
                .find(|(pid, start, _)| *pid == seen.pid && *start == seen.start)
            {
                match pidfd {
                    Some(fd) if exited(fd) => *pidfd = None,
                    Some(_) => alive.push(seen.pid),
                    None => {}
                }
                continue;
            }
            if opened >= BATCH {
                complete = false;
                alive.push(seen.pid);
                continue;
            }
            let Some(pid) = i32::try_from(seen.pid).ok().and_then(Pid::from_raw) else {
                continue;
            };
            let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
                Ok(pidfd) => pidfd,
                // Gone since the scan: the next scan tells.
                Err(rustix::io::Errno::SRCH) => continue,
                // No descriptor for it (EMFILE, ENOMEM, ...): not confirmed, tried again.
                Err(_) => {
                    complete = false;
                    alive.push(seen.pid);
                    continue;
                }
            };
            opened += 1;
            // Its start time read once the pidfd is held: the same one names the process seen (a number goes to
            // another process only once its holder is reaped). Another one is left to the next scan; one that cannot
            // be read leaves this scan incomplete. None (no entry: `ENOENT`, or `ESRCH` from a read that found the task
            // released since its lookup, FLAKE-33) proves nothing by itself (/proc can hide a live process, M2T06R-800),
            // so the pidfd held is asked: its process reaped, the scan saw it go, and as it may have forked as it exited
            // that scan is not left to end the sweep (CLT-1451); alive, a zombie, or nothing told, it cannot be
            // confirmed, as little as one whose start time cannot be read.
            match start_id(seen.pid) {
                Ok(Some(start)) if start == seen.start => {}
                Ok(Some(_)) => continue,
                Ok(None) => {
                    complete = false;
                    if !matches!(
                        hoh_agents::identity::reaped_held(&pidfd, seen.pid),
                        Ok(true)
                    ) {
                        alive.push(seen.pid);
                    }
                    continue;
                }
                Err(_) => {
                    complete = false;
                    alive.push(seen.pid);
                    continue;
                }
            }
            // Never confirmed on the scan that first saw it, even when its pidfd is readable already: it may have
            // forked as it exited (a daemonizing double fork), and only a later scan's table shows that child, re-parented
            // here (CLT-1451). SIGKILL ends the whole thread group (on one that ended it does nothing).
            let _ = pidfd_send_signal(&pidfd, Signal::KILL);
            alive.push(seen.pid);
            killed.push((seen.pid, seen.start.clone(), Some(pidfd)));
        }
        if (alive.is_empty() && complete) || Instant::now() >= end {
            return Swept {
                alive,
                incomplete: !complete,
            };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::io;
    use std::process::{Child, Command, Stdio};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// A /proc that lists the pids in `rows` as children of `root`, each with its real stat but that parent. The rows
    /// are changed between scans, as a later table shows what a process forked as it exited; the scans are counted.
    struct Under {
        root: u32,
        rows: RefCell<Vec<u32>>,
        scans: Cell<u32>,
    }

    impl Proc for Under {
        fn pids(&self) -> io::Result<Vec<io::Result<u32>>> {
            self.scans.set(self.scans.get() + 1);
            Ok(self.rows.borrow().iter().map(|pid| Ok(*pid)).collect())
        }

        fn stat(&self, pid: u32) -> io::Result<Vec<u8>> {
            let real = std::fs::read(format!("/proc/{pid}/stat"))?;
            let at = real
                .iter()
                .rposition(|&b| b == b')')
                .map(|at| at + 1)
                .ok_or_else(|| io::Error::other("no command name"))?;
            let mut fields: Vec<String> = std::str::from_utf8(&real[at..])
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            fields[1] = self.root.to_string();
            let mut line = real[..at].to_vec();
            line.push(b' ');
            line.extend(fields.join(" ").as_bytes());
            Ok(line)
        }
    }

    /// A child of this process that ends once the pipe is closed (its handle dropped: on an early error too).
    fn piped() -> io::Result<Child> {
        Command::new("sh")
            .args(["-c", "read -r x"])
            .stdin(Stdio::piped())
            .spawn()
    }

    /// Whether process `pid` has ended: gone from /proc, or a zombie there.
    fn ended(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .is_some_and(|state| state == "Z" || state == "X")
        })
    }

    #[test]
    fn a_descendant_reaped_as_its_start_time_was_read_keeps_the_sweep_open_for_what_it_forked() -> R
    {
        // FLAKE33-R-100 (CLT-1451, FLAKE-33): the scan's table shows the descendant D alone. During the read of its
        // start time (its pidfd already held) another process, its parent, reaps it, so the read finds no entry (ESRCH:
        // the task was released since the lookup), and the child G it forked as it exited, re-parented to the root, is in
        // no table but a later one. The scan saw D go, so it is not the one to end the sweep: the next scan finds G and
        // ends it. Before, no entry was left to "the next scan", which never came: the sweep ended clean and G outlived it.
        let d = piped()?;
        let mut g = piped()?;
        let (d_pid, g_pid) = (d.id(), g.id());
        let root = std::process::id();
        let under = Under {
            root,
            rows: RefCell::new(vec![d_pid]),
            scans: Cell::new(0),
        };
        let d = RefCell::new(d);
        let left = sweep_with(
            root,
            Instant::now() + Duration::from_secs(5),
            &under,
            |pid| {
                if pid == d_pid {
                    let mut d = d.borrow_mut();
                    d.kill()?;
                    d.wait()?;
                    // The later table: G, whose parent D was, is the root's now.
                    *under.rows.borrow_mut() = vec![g_pid];
                }
                hoh_agents::identity::start_id(pid)
            },
        );
        let ended = ended(g_pid);
        let _ = g.kill();
        let _ = g.wait();
        assert!(
            ended,
            "what the reaped descendant forked after its table was read outlived the sweep: {left:?}"
        );
        assert_eq!(left, Swept::default());
        assert!(
            under.scans.get() >= 2,
            "the scan that saw the reap ended the sweep: {} scans",
            under.scans.get()
        );
        Ok(())
    }

    #[test]
    fn a_live_descendant_proc_has_no_entry_for_is_not_confirmed_and_gets_no_signal() -> R {
        // M2T06R-800 through the sweep (FLAKE33-R-100): no entry alone proves nothing (/proc can hide a live process).
        // The pidfd held says its process not reaped, so the descendant cannot be confirmed: the scan is incomplete and
        // names it alive, as a start time that cannot be read leaves it, and it gets no signal.
        let mut d = piped()?;
        let pid = d.id();
        let root = std::process::id();
        let under = Under {
            root,
            rows: RefCell::new(vec![pid]),
            scans: Cell::new(0),
        };
        let left = sweep_with(root, Instant::now(), &under, |_| Ok(None));
        let alive = !ended(pid);
        let _ = d.kill();
        let _ = d.wait();
        assert!(
            alive,
            "a descendant that could not be confirmed was signalled"
        );
        assert_eq!(
            left,
            Swept {
                alive: vec![pid],
                incomplete: true,
            },
            "no entry was left to the next scan to tell"
        );
        Ok(())
    }

    /// A /proc of a few processes, `(pid, parent, owner uid)` each (the uid names the case; the sweep does not read it); the stat of each pid in `denied` is refused with
    /// its error number (EPERM or EACCES, as a /proc mounted with hidepid answers for another user's process).
    struct Fake {
        processes: Vec<(u32, u32, u32)>,
        denied: Vec<(u32, i32)>,
    }

    impl Proc for Fake {
        fn pids(&self) -> std::io::Result<Vec<std::io::Result<u32>>> {
            Ok(self.processes.iter().map(|(pid, _, _)| Ok(*pid)).collect())
        }

        fn stat(&self, pid: u32) -> std::io::Result<Vec<u8>> {
            if let Some((_, errno)) = self.denied.iter().find(|(p, _)| *p == pid) {
                return Err(std::io::Error::from_raw_os_error(*errno));
            }
            let (_, parent, _) = self
                .processes
                .iter()
                .find(|(p, _, _)| *p == pid)
                .ok_or_else(|| std::io::Error::from_raw_os_error(2))?;
            Ok(format!("{pid} (x) S {parent} {}{pid}0", "0 ".repeat(17)).into_bytes())
        }
    }

    #[test]
    fn an_unreadable_process_leaves_the_scan_incomplete_whoever_owns_its_directory() {
        // ADR-031, 设计修正 2, B (CLT-1353, CLN4-150): a process whose stat is refused (EPERM or EACCES, as on a /proc
        // mounted with hidepid) leaves the scan incomplete, whatever uid owns its directory: a setuid descendant's is
        // root's, yet doctor may signal it, and its own children hang below it. So the sweep says it could not
        // confirm; it never calls such a scan complete. The processes it could read are still seen.
        for (uid, errno) in [(0, 1), (0, 13), (1000, 1), (1000, 13)] {
            let fake = Fake {
                processes: vec![(10, 1, 1000), (11, 10, 1000), (12, 11, uid), (13, 12, 1000)],
                denied: vec![(12, errno)],
            };
            let (seen, complete) = table_with(&fake);
            let mut pids: Vec<u32> = seen.iter().map(|s| s.pid).collect();
            pids.sort_unstable();
            assert_eq!(pids, [10, 11, 13]);
            assert!(
                !complete,
                "a refused stat (errno {errno}) of a process whose directory is uid {uid}'s left the scan complete"
            );
        }
    }
}
