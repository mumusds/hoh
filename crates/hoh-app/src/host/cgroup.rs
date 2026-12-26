//! Attempts' cgroups, part of the termination proof when the host runs in a delegated cgroup v2 (docs/adr/ADR-021.md
//! decision 8d v7, CR-011, CR-012): each attempt's leader is moved into a cgroup of its own before its start gate opens,
//! so what it starts stays there through fork, setsid, threads and changes of its environment, though a same-user
//! process can move itself out (M2T06R-400); `cgroup.kill` ends the subtree's members at once and `populated 0` in
//! `cgroup.events` proves none is left in it. The proof also needs the process group empty and the marker scan's
//! proof for what left (control.rs, reconcile.rs, runner.rs).

use super::processes::Proof;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Where cgroup v2 is mounted.
const MOUNT: &str = "/sys/fs/cgroup";

/// How often a stop looks again.
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// How long the SIGTERM step may walk a cgroup's subtree below the cgroup itself: the walk opens each cgroup again from
/// the top, so its time grows with the square of the subtree's depth, which the attempt chooses. Past it the step is
/// incomplete and `cgroup.kill`, which covers the whole subtree, follows as usual (M2T06R-1250).
const TERM_WALK_BUDGET: Duration = Duration::from_secs(1);

/// The host's own cgroup, delegated: it may make cgroups below it and move its children into them.
#[derive(Debug, Clone)]
pub(super) struct Delegated {
    base: PathBuf,
}

impl Delegated {
    /// The cgroup this process is in, if it is delegated to it: cgroup v2 (`0::<path>`), and a cgroup can be made
    /// below it and removed again; else why not (host.json records it, M2T06R-557).
    pub(super) fn detect() -> Result<Delegated, String> {
        let text = std::fs::read_to_string("/proc/self/cgroup")
            .map_err(|e| format!("/proc/self/cgroup cannot be read: {e}"))?;
        let path = text
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .ok_or("it is in no cgroup v2 hierarchy")?;
        let base = Path::new(MOUNT).join(path.trim().trim_start_matches('/'));
        // A name of its own for each look: two hosts of one process may start at once (INTSPD2-R-104).
        static LOOKS: AtomicU64 = AtomicU64::new(0);
        let look = LOOKS.fetch_add(1, Ordering::Relaxed);
        let probe = base.join(format!("hoh-probe-{}-{look}", std::process::id()));
        std::fs::create_dir(&probe).map_err(|e| {
            format!(
                "its own cgroup {} is not delegated to it (no cgroup can be made below it: {e})",
                base.display()
            )
        })?;
        // cgroup.kill (Linux 5.14): without it a member that ignores SIGTERM could not be stopped (M2T06R-457).
        let kills = probe.join("cgroup.kill").exists();
        std::fs::remove_dir(&probe).map_err(|e| {
            format!(
                "its probe cgroup {} cannot be removed: {e}",
                probe.display()
            )
        })?;
        if kills {
            Ok(Delegated { base })
        } else {
            Err("its cgroups have no cgroup.kill (Linux 5.14 or later is needed)".to_owned())
        }
    }

    /// The cgroup of the attempt with `marker` (`<project id>/<attempt id>`): a name of hex digits, unique per
    /// project and attempt.
    pub(super) fn attempt(&self, marker: &str) -> PathBuf {
        let digest: String = Sha256::digest(marker.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        self.base.join(format!("attempt-{digest}"))
    }
}

/// What an attempt's cgroup was when it was made, so a later look knows it sees that cgroup and not whatever is at its
/// path (a mount over it, another cgroup namespace's view, a directory made there later): the boot it was made in and
/// the device and inode of each directory from the mount's root down to it (decision 8d v7, M2T06R-900).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Witness {
    boot: String,
    chain: Vec<(u64, u64)>,
}

impl Witness {
    /// Of the directory `path` at or below `root`, now.
    fn of(root: &Path, path: &Path) -> std::io::Result<Witness> {
        use std::os::unix::fs::MetadataExt as _;
        let rel = path.strip_prefix(root).map_err(std::io::Error::other)?;
        let mut at = root.to_path_buf();
        let meta = std::fs::symlink_metadata(&at)?;
        let mut chain = vec![(meta.dev(), meta.ino())];
        for part in rel.components() {
            at.push(part);
            let meta = std::fs::symlink_metadata(&at)?;
            chain.push((meta.dev(), meta.ino()));
        }
        Ok(Witness {
            boot: hoh_agents::identity::boot_id()?,
            chain,
        })
    }
}

/// One attempt's cgroup.
#[derive(Debug, Clone)]
pub(super) struct AttemptGroup {
    path: PathBuf,
    /// Where its witness's chain starts: the cgroup mount (a test's own directory in tests).
    root: PathBuf,
    witness: Option<Witness>,
}

/// What a directory on a witnessed cgroup's way is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// The one recorded.
    Recorded,
    /// Another of the same file system: the recorded one was removed.
    Replaced,
    /// Of another file system (a mount over the path): nothing is told.
    Other,
}

/// Flags to open a directory of a recorded chain: never through a symbolic link.
fn directory() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// A witnessed cgroup's directory, opened through the recorded chain, and the checked directory above it.
struct Checked {
    above: Option<rustix::fd::OwnedFd>,
    dir: rustix::fd::OwnedFd,
}

/// What a SIGTERM to a cgroup's subtree did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Termed {
    /// Some member got it.
    pub(super) sent: bool,
    /// Every cgroup of the subtree was read: none was skipped for a reason other than its removal.
    pub(super) whole: bool,
}

/// The directory below `top` that `names` lead to, opened one from another (never through a path that may name
/// another cgroup by then), at most two of them open at once; `None` when `spent` says the budget is spent before a
/// step (`top` itself is always opened, M2T06R-1250, CGW-01).
fn open_below(
    top: &rustix::fd::OwnedFd,
    names: &[std::ffi::CString],
    spent: &dyn Fn() -> bool,
) -> rustix::io::Result<Option<rustix::fd::OwnedFd>> {
    let mut dir = rustix::fs::openat(top, ".", directory(), rustix::fs::Mode::empty())?;
    for name in names {
        if spent() {
            return Ok(None);
        }
        dir = rustix::fs::openat(
            &dir,
            name.as_c_str(),
            directory(),
            rustix::fs::Mode::empty(),
        )?;
    }
    Ok(Some(dir))
}

/// `top` and every directory below it, however deep, parents first, each given to `visit` open, with the names that
/// lead to it from `top` (none for `top`): `populated` and `cgroup.kill` cover the whole subtree, and so must SIGTERM
/// (decision 8d v7, M2T06R-501, -651). Each is opened again from `top` by its names, so only a few descriptors are
/// open at once however large or deep the subtree (M2T06R-1101). `top` is always visited; below it, `spent` is looked
/// at before each step of opening a cgroup and each cgroup listed, and `visit` looks at it within one (M2T06R-1250,
/// CGW-01). Whether every one was read: false when one could not be opened or listed for a reason other than its
/// removal (a cgroup goes only once empty, with all below it), or was left once the budget was spent.
fn walk(
    top: &rustix::fd::OwnedFd,
    spent: &dyn Fn() -> bool,
    mut visit: impl FnMut(&[std::ffi::CString], &rustix::fd::OwnedFd),
) -> bool {
    let mut queue = std::collections::VecDeque::from([Vec::new()]);
    let mut whole = true;
    while let Some(names) = queue.pop_front() {
        let dir = match open_below(top, &names, spent) {
            Ok(Some(dir)) => dir,
            Ok(None) => return false,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        visit(&names, &dir);
        let entries = match rustix::fs::Dir::read_from(&dir) {
            Ok(entries) => entries,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let name = entry.file_name();
                    if entry.file_type() == rustix::fs::FileType::Directory
                        && name.to_bytes() != b"."
                        && name.to_bytes() != b".."
                    {
                        if spent() {
                            return false;
                        }
                        let mut below = names.clone();
                        below.push(name.to_owned());
                        queue.push_back(below);
                    }
                }
                Err(_) => {
                    whole = false;
                    break;
                }
            }
        }
    }
    whole
}

/// The pids a cgroup's member list `procs` gives, one per line, each handed to `each` as soon as it is read. The list is
/// read a piece at a time and `spent` is looked at before each piece and each pid, so a long or slow list is left where
/// the budget ran out (CGW-01, CGW-100). Whether it was read whole: false once the budget was spent or the list could
/// not be read.
fn each_member(
    mut procs: impl std::io::Read,
    spent: &dyn Fn() -> bool,
    mut each: impl FnMut(i32),
) -> bool {
    // One line: a pid handed on (false when the budget was spent first), anything else passed over.
    let mut hand = |line: &[u8]| match std::str::from_utf8(line)
        .ok()
        .and_then(|l| l.trim().parse::<i32>().ok())
    {
        Some(_) if spent() => false,
        Some(pid) => {
            each(pid);
            true
        }
        None => true,
    };
    let mut piece = [0u8; 4096];
    // The line read so far, which may go on in the next piece.
    let mut line = Vec::new();
    loop {
        if spent() {
            return false;
        }
        let n = match procs.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        for &byte in &piece[..n] {
            if byte != b'\n' {
                line.push(byte);
                continue;
            }
            if !hand(&line) {
                return false;
            }
            line.clear();
        }
    }
    hand(&line)
}

/// A directory on a removal's way down: what it is, its name in the directory above it, and the directories in it not
/// yet removed.
struct Down {
    id: (u64, u64),
    name: std::ffi::CString,
    left: Vec<std::ffi::CString>,
}

impl Down {
    /// The open directory `dir`, named `name` in the one above it, with the directories it holds now (none when they
    /// cannot be listed: it then stays, as its own removal fails).
    fn of(dir: &rustix::fd::OwnedFd, name: std::ffi::CString) -> rustix::io::Result<Down> {
        let stat = rustix::fs::fstat(dir)?;
        let mut left = Vec::new();
        if let Ok(entries) = rustix::fs::Dir::read_from(dir) {
            for entry in entries {
                let Ok(entry) = entry else { break };
                let name = entry.file_name();
                if entry.file_type() == rustix::fs::FileType::Directory
                    && name.to_bytes() != b"."
                    && name.to_bytes() != b".."
                {
                    left.push(name.to_owned());
                }
            }
        }
        Ok(Down {
            id: (stat.st_dev, stat.st_ino),
            name,
            left,
        })
    }
}

/// Remove every directory below `top`, the deepest first, each by its name in the directory above it (M2T06R-1100):
/// down by name from the open directory into one with directories in it, back up by `..`, which must be the directory
/// it came down from (cgroup v2 has no rename): each is opened once going down by its name, and each one entered costs
/// one more open, of its parent by `..` coming back up (at most twice as many opens as directories); one name is kept
/// for each, and at most three directories are open at a time: time and memory linear in the subtree (M2T06R-1250,
/// CGW-51). Where `..` is not that directory it stops; what is left stays.
fn remove_below(top: rustix::fd::OwnedFd) {
    let Ok(first) = Down::of(&top, std::ffi::CString::default()) else {
        return;
    };
    let mut at = top;
    let mut way = vec![first];
    while let Some(here) = way.last_mut() {
        if let Some(name) = here.left.pop() {
            if let Ok(next) =
                rustix::fs::openat(&at, name.as_c_str(), directory(), rustix::fs::Mode::empty())
                && let Ok(down) = Down::of(&next, name)
            {
                if down.left.is_empty() {
                    // Nothing listed below it: removed from here, not entered.
                    let _ = rustix::fs::unlinkat(
                        &at,
                        down.name.as_c_str(),
                        rustix::fs::AtFlags::REMOVEDIR,
                    );
                } else {
                    at = next;
                    way.push(down);
                }
            }
            continue;
        }
        let (Some(done), Some(above)) = (way.pop(), way.last()) else {
            return;
        };
        let Ok(up) = rustix::fs::openat(&at, "..", directory(), rustix::fs::Mode::empty()) else {
            return;
        };
        if rustix::fs::fstat(&up).map(|stat| (stat.st_dev, stat.st_ino)) != Ok(above.id) {
            return;
        }
        let _ = rustix::fs::unlinkat(&up, done.name.as_c_str(), rustix::fs::AtFlags::REMOVEDIR);
        at = up;
    }
}

impl AttemptGroup {
    /// The cgroup at `path` with no record of what it was: nothing it shows proves anything (M2T06R-900).
    #[cfg(test)]
    pub(super) fn at(path: &Path) -> AttemptGroup {
        AttemptGroup {
            path: path.to_owned(),
            root: PathBuf::from(MOUNT),
            witness: None,
        }
    }

    /// The cgroup at `path`, below `root`, as it is now (the root is the cgroup mount, but a test's own directory in
    /// tests).
    pub(super) fn witnessed(root: &Path, path: &Path) -> std::io::Result<AttemptGroup> {
        Ok(AttemptGroup {
            path: path.to_owned(),
            root: root.to_owned(),
            witness: Some(Witness::of(root, path)?),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Its witness, as its tracking records it.
    pub(super) fn witness(&self) -> Option<&Witness> {
        self.witness.as_ref()
    }

    /// As if it had been made in another boot (tests).
    #[cfg(test)]
    fn another_boot(&mut self) {
        if let Some(w) = self.witness.as_mut() {
            w.boot = "another-boot".to_owned();
        }
    }

    /// Make the cgroup at `path` and move `pid` (the leader, held at its start gate) into it.
    pub(super) fn adopt(path: &Path, pid: u32) -> std::io::Result<AttemptGroup> {
        match std::fs::create_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let group = AttemptGroup::witnessed(Path::new(MOUNT), path)?;
        group.write("cgroup.procs", &pid.to_string())?;
        Ok(group)
    }

    /// Its directory, opened only through the directories its witness recorded, each checked by its device and inode:
    /// `Some` when it is there; `None` when one of them is absent from its checked parent (a cgroup can be removed
    /// only when empty, and whatever was below it with it); an error when anything else is found, or there is no
    /// witness (M2T06R-900).
    fn open_checked(&self) -> Result<Option<rustix::fd::OwnedFd>, String> {
        Ok(self.checked()?.map(|checked| checked.dir))
    }

    /// As `open_checked`, with the checked directory above it (none when it is the mount itself).
    fn checked(&self) -> Result<Option<Checked>, String> {
        let witness = self
            .witness
            .as_ref()
            .ok_or_else(|| format!("{}: no record of what it was", self.path.display()))?;
        let parts: Vec<&std::ffi::OsStr> = self
            .path
            .strip_prefix(&self.root)
            .map_err(|e| format!("{}: {e}", self.path.display()))?
            .components()
            .map(|c| c.as_os_str())
            .collect();
        if parts.len() + 1 != witness.chain.len() {
            return Err(format!(
                "{}: its record does not fit its path",
                self.path.display()
            ));
        }
        // The recorded directory itself, another directory of the same file system in its place, or something else.
        let seen = |fd: &rustix::fd::OwnedFd, at: usize| -> Result<Seen, String> {
            let stat =
                rustix::fs::fstat(fd).map_err(|e| format!("{}: {e}", self.path.display()))?;
            let (dev, ino) = witness.chain[at];
            Ok(if (stat.st_dev, stat.st_ino) == (dev, ino) {
                Seen::Recorded
            } else if stat.st_dev == dev {
                Seen::Replaced
            } else {
                Seen::Other
            })
        };
        let other = || {
            format!(
                "{}: a directory on its way is on another file system than the one recorded",
                self.path.display()
            )
        };
        let mut dir = rustix::fs::open(&self.root, directory(), rustix::fs::Mode::empty())
            .map_err(|e| format!("{}: {e}", self.root.display()))?;
        if seen(&dir, 0)? != Seen::Recorded {
            return Err(format!(
                "{}: not the cgroup mount recorded",
                self.root.display()
            ));
        }
        let mut above = None;
        for (i, part) in parts.iter().enumerate() {
            match rustix::fs::openat(&dir, *part, directory(), rustix::fs::Mode::empty()) {
                Ok(next) => match seen(&next, i + 1)? {
                    Seen::Recorded => above = Some(std::mem::replace(&mut dir, next)),
                    // Another cgroup of the same hierarchy at its path: the recorded one was removed, which a
                    // cgroup can be only when nothing is in it or below it (cgroupfs never gives an inode number
                    // twice in a boot, and cgroup v2 has no rename): gone (M2T06R-1001). Its successor is not it.
                    Seen::Replaced => return Ok(None),
                    Seen::Other => return Err(other()),
                },
                Err(rustix::io::Errno::NOENT) => return Ok(None),
                Err(e) => return Err(format!("{}: {e}", self.path.display())),
            }
        }
        Ok(Some(Checked { above, dir }))
    }

    /// Whether its record is of another boot (its cgroup is then gone, whatever is at its path).
    fn of_another_boot(&self) -> bool {
        self.witness.as_ref().is_some_and(|witness| {
            hoh_agents::identity::boot_id().is_ok_and(|now| now != witness.boot)
        })
    }

    /// Write `text` to its file `name`, through its checked directory, never creating it.
    fn write(&self, name: &str, text: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        let dir = self
            .open_checked()
            .map_err(std::io::Error::other)?
            .ok_or_else(|| std::io::Error::other("it is gone"))?;
        let fd = rustix::fs::openat(
            &dir,
            name,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        std::fs::File::from(fd).write_all(text.as_bytes())
    }

    /// Whether any process is in it: `Ok(false)` once it is empty, removed, or of another boot; an error when that
    /// cannot be told, its events read only through its checked directory (M2T06R-900).
    pub(super) fn populated(&self) -> Result<bool, String> {
        use std::io::Read as _;
        if self.of_another_boot() {
            return Ok(false);
        }
        let Some(dir) = self.open_checked()? else {
            return Ok(false);
        };
        let fd = rustix::fs::openat(
            &dir,
            "cgroup.events",
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|e| format!("{}: cgroup.events: {e}", self.path.display()))?;
        let mut events = String::new();
        std::fs::File::from(fd)
            .read_to_string(&mut events)
            .map_err(|e| format!("{}: cgroup.events: {e}", self.path.display()))?;
        events
            .lines()
            .find_map(|line| line.strip_prefix("populated "))
            .map(|v| v.trim() == "1")
            .ok_or_else(|| format!("{}: no populated line", self.path.display()))
    }

    /// SIGTERM to each process in it or in a cgroup below it, each pinned by a pidfd and checked to be in this subtree
    /// still (a pid that ended and was reused is never signalled). Only the recorded cgroup, read through its checked
    /// directories: a cgroup made later at its path holds another's processes (M2T06R-1000). The subtree is walked
    /// with few descriptors open however large it is, its own members first (M2T06R-1101), for at most
    /// [`TERM_WALK_BUDGET`] below it, the work within each cgroup included (M2T06R-1250, CGW-01).
    pub(super) fn terminate(&self) -> Termed {
        let until = Instant::now() + TERM_WALK_BUDGET;
        self.terminate_by(&|| Instant::now() >= until)
    }

    /// As [`AttemptGroup::terminate`], `spent` saying when its budget is spent (the clock, or a test's stub).
    fn terminate_by(&self, spent: &dyn Fn() -> bool) -> Termed {
        use std::os::unix::ffi::OsStrExt as _;
        let top = match self.open_checked() {
            Ok(Some(top)) => top,
            Ok(None) => {
                return Termed {
                    sent: false,
                    whole: true,
                };
            }
            Err(_) => {
                return Termed {
                    sent: false,
                    whole: false,
                };
            }
        };
        let wanted = self.relative();
        let wanted = wanted.as_os_str().as_bytes();
        let mut sent = false;
        let mut unread = false;
        let walked = walk(&top, spent, |names, cgroup| {
            let fd = match rustix::fs::openat(
                cgroup,
                "cgroup.procs",
                rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            ) {
                Ok(fd) => fd,
                // Removed since it was opened: it was empty.
                Err(rustix::io::Errno::NOENT) => return,
                Err(_) => {
                    unread = true;
                    return;
                }
            };
            // Below the top, members left once the budget is spent are cgroup.kill's (CGW-01); the top's are all read.
            let never = || false;
            let budget: &dyn Fn() -> bool = if names.is_empty() { &never } else { spent };
            let whole = each_member(std::fs::File::from(fd), budget, |pid| {
                let Some(raw) = rustix::process::Pid::from_raw(pid) else {
                    return;
                };
                let Ok(pidfd) =
                    rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty())
                else {
                    return;
                };
                // Its cgroup as bytes (a cgroup's name need not be UTF-8): this one or one below it.
                let here = std::fs::read(format!("/proc/{pid}/cgroup")).is_ok_and(|c| {
                    c.split(|&b| b == b'\n').any(|l| {
                        l.strip_prefix(b"0::").is_some_and(|at| {
                            at == wanted
                                || at.strip_prefix(wanted).is_some_and(|r| r.starts_with(b"/"))
                        })
                    })
                });
                if here {
                    sent |=
                        rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::TERM)
                            .is_ok();
                }
            });
            unread |= !whole;
        });
        Termed {
            sent,
            whole: walked && !unread,
        }
    }

    /// SIGKILL to every process in it at once, by the kernel (`cgroup.kill`, through its checked directory); whether it
    /// was asked.
    pub(super) fn kill(&self) -> bool {
        self.write("cgroup.kill", "1").is_ok()
    }

    /// Remove it, proved empty, with the cgroups below it, the deepest first: each by its name in the directory above
    /// it, reached from its checked directory ([`remove_below`]), and itself by its name in its checked parent once
    /// that still holds the recorded one. Nothing when it is gone (removed, a successor at its path, or of another
    /// boot): what is at its path is not its (M2T06R-1100). A leftover empty directory is harmless.
    pub(super) fn remove(&self) {
        if self.of_another_boot() {
            return;
        }
        let Ok(Some(Checked {
            above: Some(above),
            dir,
        })) = self.checked()
        else {
            return;
        };
        remove_below(dir);
        let (Some(name), Some(witness)) = (self.path.file_name(), self.witness.as_ref()) else {
            return;
        };
        let recorded = witness.chain.last().copied();
        let there = rustix::fs::statat(&above, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .map(|stat| (stat.st_dev, stat.st_ino));
        if there.is_some() && there == recorded {
            let _ = rustix::fs::unlinkat(&above, name, rustix::fs::AtFlags::REMOVEDIR);
        }
    }

    /// Its path as `/proc/<pid>/cgroup` names it.
    fn relative(&self) -> PathBuf {
        let rel = self.path.strip_prefix(MOUNT).unwrap_or(&self.path);
        Path::new("/").join(rel)
    }

    /// Where the proof stands: none left (Done), some left (Pending), or not readable (Incomplete).
    pub(super) fn proof(&self) -> Proof {
        match self.populated() {
            Ok(false) => Proof::Done,
            Ok(true) => Proof::Pending,
            Err(_) => Proof::Incomplete,
        }
    }

    /// Stop what is left in it as a group is stopped (SIGTERM, `term_grace`, `cgroup.kill`, `kill_grace`), the
    /// attempt's group already stopped or gone (blocking): the steps taken and where the proof ended. It is removed
    /// once proved empty.
    pub(super) fn stop(
        &self,
        term_grace: Duration,
        kill_grace: Duration,
    ) -> (Vec<hoh_core::reconcile::SettleStep>, Proof) {
        use hoh_core::reconcile::SettleStep;
        let mut steps = Vec::new();
        let mut proof = self.proof();
        if proof == Proof::Pending {
            let termed = self.terminate();
            if termed.sent {
                steps.push(SettleStep::CgroupSigterm);
            }
            if !termed.whole {
                steps.push(SettleStep::CgroupSigtermIncomplete);
            }
            proof = self.wait(term_grace);
        }
        if proof == Proof::Pending {
            if self.kill() {
                steps.push(SettleStep::CgroupKill);
            }
            proof = self.wait(kill_grace);
        }
        match proof {
            Proof::Done => {
                if !steps.is_empty() {
                    steps.push(SettleStep::CgroupReaped);
                }
                self.remove();
            }
            Proof::Incomplete => steps.push(SettleStep::CgroupUnreadable),
            Proof::Pending => {}
        }
        (steps, proof)
    }

    /// Look until it is empty, unreadable, or `grace` passed.
    fn wait(&self, grace: Duration) -> Proof {
        let end = Instant::now() + grace;
        loop {
            let proof = self.proof();
            if proof != Proof::Pending || Instant::now() >= end {
                return proof;
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }
}

/// Whether a recorded path has the form this host gives an attempt's cgroup: below the cgroup v2 mount, named
/// `attempt-<16 hex digits>` (a record that is not is not trusted with a kill, M2T06R-458).
fn recorded_form(path: &Path) -> bool {
    path.starts_with(MOUNT)
        && path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("attempt-"))
            .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// How an attempt's processes are tracked (decision 8d v5 to v7): by its cgroup with the marker scan, or (degraded) by
/// the /proc scan alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tracking {
    /// Its cgroup, and what it was when it was made (`None` when its record has none: nothing it shows proves
    /// anything).
    Cgroup {
        path: PathBuf,
        witness: Option<Witness>,
    },
    /// Why there is no cgroup.
    Proc(String),
    /// Recorded by a host that saw another world (other pid, mount, cgroup or user namespaces): nothing this host sees of
    /// the attempt's processes, cgroup or records is theirs, so nothing is proved (M2T06R-900); why.
    Foreign(String),
}

/// The namespaces this process sees the system through (`/proc/self/ns/{pid,mnt,cgroup,user}`), as recorded with each
/// attempt's tracking: a later host that sees another world proves nothing of it (decision 8d v7, M2T06R-900).
pub(super) fn world() -> Option<serde_json::Value> {
    let mut seen = serde_json::Map::new();
    for name in ["pid", "mnt", "cgroup", "user"] {
        let link = std::fs::read_link(format!("/proc/self/ns/{name}")).ok()?;
        seen.insert(name.to_owned(), serde_json::json!(link.to_string_lossy()));
    }
    Some(serde_json::Value::Object(seen))
}

impl Tracking {
    /// As recorded in its `attempt.tracking` event.
    pub(super) fn json(&self, attempt_id: &str) -> serde_json::Value {
        match self {
            Tracking::Cgroup { path, witness } => serde_json::json!({
                "attempt_id": attempt_id, "tracking": "cgroup", "cgroup": path.to_string_lossy(),
                "boot_id": witness.as_ref().map(|w| w.boot.clone()),
                "inodes": witness.as_ref().map(|w| w.chain.iter().map(|(d, i)| [*d, *i]).collect::<Vec<_>>()),
                "world": world(),
            }),
            Tracking::Proc(reason) => serde_json::json!({
                "attempt_id": attempt_id, "tracking": "proc", "reason": reason, "world": world(),
            }),
            Tracking::Foreign(why) => serde_json::json!({
                "attempt_id": attempt_id, "tracking": "foreign", "reason": why,
            }),
        }
    }

    /// From its `attempt.tracking` event: none recorded (an attempt of an earlier host version, or one whose start
    /// recorded none) is tracked by the /proc scan.
    pub(super) fn of(event: Option<&serde_json::Value>) -> Tracking {
        Tracking::seen_from(event, world())
    }

    /// [`Tracking::of`] by a host that sees `now`: a record made in another world is foreign.
    fn seen_from(event: Option<&serde_json::Value>, now: Option<serde_json::Value>) -> Tracking {
        if let Some(recorded) = event.map(|e| &e["world"]).filter(|w| !w.is_null())
            && now.as_ref() != Some(recorded)
        {
            return Tracking::Foreign(format!(
                "recorded seeing {recorded}, this host sees {}",
                now.unwrap_or(serde_json::Value::Null)
            ));
        }
        match event {
            Some(e) if e["tracking"] == "cgroup" => e["cgroup"]
                .as_str()
                .filter(|p| recorded_form(Path::new(p)))
                .map_or_else(
                    || Tracking::Proc("no cgroup path recorded".to_owned()),
                    |p| Tracking::Cgroup {
                        path: PathBuf::from(p),
                        witness: witness_of(e),
                    },
                ),
            Some(e) => Tracking::Proc(e["reason"].as_str().unwrap_or("recorded").to_owned()),
            None => Tracking::Proc("no tracking recorded".to_owned()),
        }
    }

    /// Its cgroup, if it has one.
    pub(super) fn cgroup(&self) -> Option<AttemptGroup> {
        match self {
            Tracking::Cgroup { path, witness } => Some(AttemptGroup {
                path: path.clone(),
                root: PathBuf::from(MOUNT),
                witness: witness.clone(),
            }),
            Tracking::Proc(_) | Tracking::Foreign(_) => None,
        }
    }

    /// The tracking of a cgroup just made.
    pub(super) fn of_group(group: &AttemptGroup) -> Tracking {
        Tracking::Cgroup {
            path: group.path().to_owned(),
            witness: group.witness().cloned(),
        }
    }
}

/// The witness an `attempt.tracking` event records, if a whole one.
fn witness_of(event: &serde_json::Value) -> Option<Witness> {
    let boot = event["boot_id"].as_str()?.to_owned();
    let chain = event["inodes"]
        .as_array()?
        .iter()
        .map(|pair| Some((pair.get(0)?.as_u64()?, pair.get(1)?.as_u64()?)))
        .collect::<Option<Vec<_>>>()?;
    (!chain.is_empty()).then_some(Witness { boot, chain })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// 400 looks of this process, eight at a time.
    fn looks_at_once() -> Vec<Result<(), String>> {
        std::thread::scope(|scope| {
            let looks = || {
                (0..50)
                    .map(|_| Delegated::detect().map(drop))
                    .collect::<Vec<_>>()
            };
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(looks)).collect();
            threads
                .into_iter()
                .flat_map(|thread| {
                    thread
                        .join()
                        .unwrap_or_else(|_| vec![Err("a look panicked".to_owned())])
                })
                .collect()
        })
    }

    #[test]
    fn hosts_that_start_at_once_do_not_take_each_others_probe() -> R {
        // INTSPD2-R-104: of two hosts of one process that looked at the same time, one found the other's probe there
        // (File exists) and took its cgroup for one not delegated to it. Where it is delegated every look says so;
        // where these tests run, delegated or not, all say the same.
        in_delegated_scope("host::cgroup::tests::looks_at_once_inside")?;
        let looks = looks_at_once();
        assert_eq!(looks.len(), 400);
        assert!(
            looks.iter().all(|look| look.is_ok() == looks[0].is_ok()
                && !look.as_ref().is_err_and(|why| {
                    why.contains("File exists") || why.contains("cannot be removed")
                })),
            "{looks:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "runs inside a delegated scope, started by hosts_that_start_at_once_do_not_take_each_others_probe"]
    fn looks_at_once_inside() -> R {
        if std::env::var_os(IN_SCOPE).is_none() {
            return Ok(());
        }
        let looks = looks_at_once();
        assert_eq!(looks.len(), 400);
        for look in looks {
            look?;
        }
        Ok(())
    }

    #[test]
    fn a_cgroups_subtree_is_every_cgroup_below_it_and_goes_bottom_up() -> R {
        // M2T06R-651 (decision 8d v7): the walk SIGTERM uses reaches every cgroup below the attempt's, however deep, and
        // a proved cgroup is removed with all of them, the deepest first (M2T06R-1250: by a walk of its own).
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        let deepest = at.join("a").join("b").join("c");
        std::fs::create_dir_all(&deepest)?;
        std::fs::create_dir_all(at.join("d"))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let top = group.open_checked()?.ok_or("not there")?;
        let mut found = Vec::new();
        let whole = walk(&top, &|| false, |names, _| {
            use std::os::unix::ffi::OsStrExt as _;
            found.push(
                at.join(
                    names
                        .iter()
                        .map(|n| std::ffi::OsStr::from_bytes(n.as_bytes()))
                        .collect::<PathBuf>(),
                ),
            );
        });
        drop(top);
        assert!(whole);
        assert_eq!(found.first(), Some(&at), "the cgroup itself first");
        found.sort();
        let mut wanted = vec![
            at.clone(),
            at.join("a"),
            at.join("a").join("b"),
            deepest.clone(),
            at.join("d"),
        ];
        wanted.sort();
        assert_eq!(found, wanted);
        group.remove();
        assert!(
            !at.exists(),
            "left: {:?}",
            std::fs::read_dir(root.path())?.count()
        );
        Ok(())
    }

    #[test]
    fn a_deep_cgroup_is_removed_in_time_linear_in_its_depth() -> R {
        // M2T06R-1250: a removal that opened each cgroup below again from the top by its names, and kept every
        // cgroup's names, took time and memory quadratic in the depth the attempt chose (a chain 4000 deep: 14 s and
        // 380 MB on real cgroups). Each is opened once, and up again by `..`: a chain 4000 deep goes in milliseconds.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        let mut dir = rustix::fs::open(&at, directory(), rustix::fs::Mode::empty())?;
        for _ in 0..4000 {
            rustix::fs::mkdirat(&dir, "d", rustix::fs::Mode::from_raw_mode(0o755))?;
            dir = rustix::fs::openat(&dir, "d", directory(), rustix::fs::Mode::empty())?;
        }
        drop(dir);
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let started = Instant::now();
        group.remove();
        let took = started.elapsed();
        assert!(!at.exists(), "left");
        assert!(took < Duration::from_secs(2), "took {took:?}");
        Ok(())
    }

    #[test]
    fn a_cgroup_below_that_cannot_be_listed_is_not_entered_and_the_others_go() -> R {
        // M2T06R-1250, CGW-53: the removal enters only a directory it could list with directories in it, so it can
        // always go back up. One it cannot list (no search permission: a same-user process may chmod a delegated
        // cgroup) is removed from above when empty (`p/empty`), else stays with what is below it (`shut/in`); the rest
        // of the subtree is removed. Whatever the listing order: `p` goes only after `empty` was dealt with, so a
        // removal that entered `empty`, or stopped at `shut` before, leaves `p`. Both orders of making them, too.
        for names in [["shut", "p", "a", "c"], ["c", "a", "p", "shut"]] {
            let root = tempfile::tempdir()?;
            let at = root.path().join("attempt-0123456789abcdef");
            for name in names {
                let below = match name {
                    "shut" => "in",
                    "p" => "empty",
                    "a" => "b",
                    _ => "",
                };
                std::fs::create_dir_all(at.join(name).join(below))?;
            }
            for unlisted in [at.join("shut"), at.join("p").join("empty")] {
                std::fs::set_permissions(unlisted, std::fs::Permissions::from_mode(0o600))?;
            }
            let group = AttemptGroup::witnessed(root.path(), &at)?;
            group.remove();
            std::fs::set_permissions(at.join("shut"), std::fs::Permissions::from_mode(0o755))?;
            // Whatever a failed removal left, so the temporary directory goes.
            let _ = std::fs::set_permissions(
                at.join("p").join("empty"),
                std::fs::Permissions::from_mode(0o755),
            );
            let mut left: Vec<_> = std::fs::read_dir(&at)?
                .map(|e| e.map(|e| e.file_name()))
                .collect::<Result<_, _>>()?;
            left.sort();
            assert_eq!(left, ["shut"], "made in the order {names:?}");
            assert!(at.join("shut").join("in").is_dir());
        }
        Ok(())
    }

    #[test]
    fn a_removal_touches_nothing_but_the_recorded_cgroup() -> R {
        // M2T06R-1100: a cgroup proved gone is not removed by path: neither a successor made at its path (an empty
        // cgroup someone prepared below it included), nor what is at its path in another boot.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        // The recorded one kept aside, so its inode number cannot come back to the successor.
        std::fs::rename(&at, root.path().join("removed"))?;
        std::fs::create_dir_all(at.join("prepared"))?;
        assert_eq!(group.proof(), Proof::Done, "a successor at its path");
        group.remove();
        assert!(
            at.join("prepared").is_dir(),
            "the successor's cgroup removed"
        );
        let other = root.path().join("attempt-fedcba9876543210");
        std::fs::create_dir_all(other.join("below"))?;
        let mut group = AttemptGroup::witnessed(root.path(), &other)?;
        group.another_boot();
        group.remove();
        assert!(other.join("below").is_dir(), "removed in another boot");
        Ok(())
    }

    #[test]
    fn a_sigterm_walk_that_cannot_read_a_cgroup_of_the_subtree_says_so() -> R {
        // M2T06R-1101: a cgroup of the subtree that cannot be opened, or whose members cannot be read, for a reason
        // other than its removal makes the SIGTERM step incomplete, recorded among the settle's steps; `cgroup.kill`
        // follows as before.
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("shut"))?;
        std::fs::create_dir_all(at.join("open"))?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        std::fs::write(at.join("cgroup.kill"), b"")?;
        for dir in [&at, &at.join("open"), &at.join("shut")] {
            std::fs::write(dir.join("cgroup.procs"), b"")?;
        }
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let whole = group.terminate();
        std::fs::set_permissions(at.join("shut"), std::fs::Permissions::from_mode(0o000))?;
        let shut = group.terminate();
        let stopped = group.stop(Duration::ZERO, Duration::ZERO);
        std::fs::set_permissions(at.join("shut"), std::fs::Permissions::from_mode(0o755))?;
        std::fs::set_permissions(
            at.join("open").join("cgroup.procs"),
            std::fs::Permissions::from_mode(0o000),
        )?;
        let unread = group.terminate();
        std::fs::set_permissions(
            at.join("open").join("cgroup.procs"),
            std::fs::Permissions::from_mode(0o644),
        )?;
        assert_eq!(
            whole,
            Termed {
                sent: false,
                whole: true
            },
            "all read"
        );
        assert_eq!(
            shut,
            Termed {
                sent: false,
                whole: false
            },
            "a cgroup not opened"
        );
        assert_eq!(
            stopped,
            (
                vec![
                    hoh_core::reconcile::SettleStep::CgroupSigtermIncomplete,
                    hoh_core::reconcile::SettleStep::CgroupKill
                ],
                Proof::Pending
            )
        );
        assert_eq!(
            unread,
            Termed {
                sent: false,
                whole: false
            },
            "members not read"
        );
        Ok(())
    }

    #[test]
    fn a_cgroup_removed_during_the_walk_leaves_it_whole() -> R {
        // M2T06R-1251: a cgroup goes only once empty, with all below it, so one removed while the walk goes, a sibling
        // not visited yet or the one just visited before it is listed, leaves nothing unread: the walk is whole.
        use std::os::unix::ffi::OsStrExt as _;
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("x"))?;
        std::fs::create_dir_all(at.join("y"))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let top = group.open_checked()?.ok_or("not there")?;
        let mut visited = 0;
        let whole = walk(&top, &|| false, |names, _| {
            visited += 1;
            if let [name] = names {
                let other = if name.as_bytes() == b"x" { "y" } else { "x" };
                let _ = std::fs::remove_dir(at.join(other));
            }
        });
        assert_eq!((visited, whole), (2, true), "a sibling removed first");
        assert_eq!(std::fs::read_dir(&at)?.count(), 1);
        let mut visited = 0;
        let whole = walk(&top, &|| false, |names, _| {
            visited += 1;
            if let [name] = names {
                let _ = std::fs::remove_dir(at.join(std::ffi::OsStr::from_bytes(name.as_bytes())));
            }
        });
        assert_eq!((visited, whole), (2, true), "removed once visited");
        assert_eq!(std::fs::read_dir(&at)?.count(), 0);
        Ok(())
    }

    #[test]
    fn a_cgroup_opened_but_not_listed_leaves_the_walk_incomplete() -> R {
        // M2T06R-1251: a cgroup the walk opens but cannot list (readable, not searchable: a same-user process may chmod
        // a delegated cgroup) may hold cgroups it never reaches: not whole.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("unlisted").join("below"))?;
        std::fs::set_permissions(at.join("unlisted"), std::fs::Permissions::from_mode(0o400))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let top = group.open_checked()?.ok_or("not there")?;
        let mut visited = 0;
        let whole = walk(&top, &|| false, |_, _| visited += 1);
        std::fs::set_permissions(at.join("unlisted"), std::fs::Permissions::from_mode(0o755))?;
        assert_eq!((visited, whole), (2, false));
        Ok(())
    }

    #[test]
    fn a_sigterm_to_a_cgroup_not_opened_is_incomplete_and_to_a_removed_one_whole() -> R {
        // M2T06R-1251: terminate opens the cgroup through its checked chain first. A directory on the way it cannot open
        // tells nothing: incomplete (in a stop, `cgroup.kill` follows). A removed cgroup has nothing left: whole.
        let root = tempfile::tempdir()?;
        let parent = root.path().join("host.scope");
        let at = parent.join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000))?;
        let shut = group.terminate();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))?;
        std::fs::remove_dir(&at)?;
        let removed = group.terminate();
        assert_eq!(
            shut,
            Termed {
                sent: false,
                whole: false
            },
            "its way not opened"
        );
        assert_eq!(
            removed,
            Termed {
                sent: false,
                whole: true
            },
            "removed"
        );
        Ok(())
    }

    #[test]
    fn a_process_listed_by_a_cgroup_but_not_in_it_gets_no_sigterm() -> R {
        // M2T06R-1152: a member is signalled only when its own /proc/<pid>/cgroup puts it in the subtree (a pid that
        // ended and was reused is not the member it was): a live process listed here, but in another cgroup, lives.
        use std::os::unix::process::CommandExt as _;
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()?;
        std::fs::write(at.join("cgroup.procs"), format!("{}\n", other.id()))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let termed = group.terminate();
        std::thread::sleep(Duration::from_millis(100));
        let lived = other.try_wait()?.is_none();
        let _ = other.kill();
        let _ = other.wait();
        assert_eq!(
            termed,
            Termed {
                sent: false,
                whole: true
            }
        );
        assert!(lived, "a process of another cgroup got SIGTERM");
        Ok(())
    }

    #[test]
    fn a_mount_root_other_than_the_recorded_one_proves_nothing() -> R {
        // M2T06R-1152: the mount root is checked like every directory on the way: another directory of the same file
        // system there is not the recorded mount, and proves nothing (only below the root does a successor prove a
        // removal).
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 0\n")?;
        let mut group = AttemptGroup::witnessed(root.path(), &at)?;
        assert_eq!(group.proof(), Proof::Done, "as recorded");
        if let Some(witness) = group.witness.as_mut() {
            witness.chain[0].1 += 1;
        }
        assert_eq!(group.proof(), Proof::Incomplete);
        Ok(())
    }

    #[test]
    fn a_cgroups_checked_subtree_is_every_directory_below_it_however_deep() -> R {
        // SIGTERM reads the subtree through the checked directory since M2T06R-1000; it must still reach every cgroup
        // below the attempt's, however deep (M2T06R-651), the cgroup itself first, each opened from it (M2T06R-1101).
        use std::os::unix::fs::MetadataExt as _;
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        let deepest = at.join("a").join("b").join("c");
        std::fs::create_dir_all(&deepest)?;
        std::fs::create_dir_all(at.join("d"))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let id = |p: &Path| -> std::io::Result<(u64, u64)> {
            let meta = std::fs::symlink_metadata(p)?;
            Ok((meta.dev(), meta.ino()))
        };
        let top = group.open_checked()?.ok_or("not there")?;
        let mut found = Vec::new();
        let whole = walk(&top, &|| false, |_, dir| {
            found.push(rustix::fs::fstat(dir).map(|s| (s.st_dev, s.st_ino)));
        });
        assert!(whole);
        let mut found = found.into_iter().collect::<Result<Vec<_>, _>>()?;
        assert_eq!(found.first(), Some(&id(&at)?), "the cgroup itself first");
        found.sort();
        let mut wanted = vec![
            id(&at)?,
            id(&at.join("a"))?,
            id(&at.join("a").join("b"))?,
            id(&deepest)?,
            id(&at.join("d"))?,
        ];
        wanted.sort();
        assert_eq!(found, wanted);
        Ok(())
    }

    #[test]
    fn a_sigterm_walk_past_its_budget_stops_below_the_top_and_says_so() -> R {
        // M2T06R-1250: the walk opens each cgroup again from the top by its names, so a deep subtree takes time
        // quadratic in its depth; past its budget it visits no further cgroup below the top and is not whole, and
        // `cgroup.kill`, which covers the whole subtree, follows. The top's own members are always walked.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("a").join("b"))?;
        std::fs::create_dir_all(at.join("c"))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let top = group.open_checked()?.ok_or("not there")?;
        let mut visited = Vec::new();
        let spent = walk(&top, &|| true, |names, _| visited.push(names.len()));
        assert_eq!((visited, spent), (vec![0], false), "past the budget");
        let mut visited = 0;
        let lasting = walk(&top, &|| false, |_, _| visited += 1);
        assert_eq!((visited, lasting), (4, true), "within it");
        let leaf = root.path().join("attempt-fedcba9876543210");
        std::fs::create_dir(&leaf)?;
        let leaf = AttemptGroup::witnessed(root.path(), &leaf)?;
        let top = leaf.open_checked()?.ok_or("not there")?;
        assert!(
            walk(&top, &|| true, |_, _| {}),
            "nothing below the top was left"
        );
        Ok(())
    }

    /// A test's stub of a budget: spent from its `lasts + 1`-th look on.
    fn lasting(lasts: usize) -> impl Fn() -> bool {
        let looks = std::cell::Cell::new(0);
        move || {
            looks.set(looks.get() + 1);
            looks.get() > lasts
        }
    }

    #[test]
    fn a_sigterm_walk_stops_within_a_cgroup_below_the_top_once_its_budget_is_spent() -> R {
        // CGW-01 (M2T06R-1250): the budget bounds the work within a cgroup below the top too, not only the step to the
        // next one: a cgroup taken within the budget whose many members outlast it is left there, the walk incomplete.
        // The stub lasts 50 looks; the work before the member list (the top's listing, the cgroup's opening) takes a
        // few, its 100 members many more. (Its members are pids above any pid_max: no process is signalled.)
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("x"))?;
        std::fs::write(at.join("cgroup.procs"), b"")?;
        let members: String = (0..100).map(|i| format!("{}\n", 5_000_000 + i)).collect();
        std::fs::write(at.join("x").join("cgroup.procs"), members)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        assert_eq!(
            group.terminate_by(&lasting(50)),
            Termed {
                sent: false,
                whole: false
            }
        );
        assert_eq!(
            group.terminate_by(&|| false),
            Termed {
                sent: false,
                whole: true
            },
            "within its budget"
        );
        Ok(())
    }

    #[test]
    fn a_cgroup_below_the_top_is_not_opened_once_the_budget_is_spent_on_its_way() -> R {
        // CGW-01: opening a cgroup below the top takes a step per level; the budget is looked at before each, so a deep
        // one is not opened once it is spent on the way. The top itself is always opened.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir_all(at.join("a").join("b"))?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let top = group.open_checked()?.ok_or("not there")?;
        let names = [c"a".to_owned(), c"b".to_owned()];
        assert!(open_below(&top, &[], &|| true)?.is_some(), "the top");
        assert!(open_below(&top, &names, &|| false)?.is_some(), "within it");
        assert!(
            open_below(&top, &names, &lasting(1))?.is_none(),
            "spent on the way"
        );
        Ok(())
    }

    /// A member list served a few bytes at a time, keeping what its reads saw.
    struct Trickle {
        data: Vec<u8>,
        at: usize,
        step: usize,
        seen: std::rc::Rc<Seen>,
    }

    /// What a [`Trickle`]'s reads saw (CGW-250): the length of each read's buffer, and the reads begun without a look
    /// that found the budget unspent since the read before.
    #[derive(Default)]
    struct Seen {
        lens: std::cell::RefCell<Vec<usize>>,
        let_read: std::cell::Cell<bool>,
        unlooked: std::cell::Cell<usize>,
    }

    impl std::io::Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.seen.lens.borrow_mut().push(buf.len());
            if !self.seen.let_read.replace(false) {
                self.seen.unlooked.set(self.seen.unlooked.get() + 1);
            }
            let n = self.step.min(buf.len()).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    fn trickle(data: &str, step: usize) -> (Trickle, std::rc::Rc<Seen>) {
        let seen = std::rc::Rc::new(Seen::default());
        let stub = Trickle {
            data: data.as_bytes().to_vec(),
            at: 0,
            step,
            seen: seen.clone(),
        };
        (stub, seen)
    }

    /// A budget that lasts `lasts` looks at it (it counts its own looks); each look that finds it unspent lets the
    /// next read of `seen`'s list begin.
    fn looked_at(seen: &std::rc::Rc<Seen>, lasts: usize) -> impl Fn() -> bool {
        let (seen, looks) = (seen.clone(), std::cell::Cell::new(0));
        move || {
            looks.set(looks.get() + 1);
            let spent = looks.get() > lasts;
            if !spent {
                seen.let_read.set(true);
            }
            spent
        }
    }

    #[test]
    fn a_member_list_read_in_pieces_keeps_a_pid_split_between_them_whole() {
        // CGW-100: the list is read a piece at a time; a pid split between pieces is one pid, lines that are no pid
        // are passed over, and the last line needs no newline.
        let (procs, _) = trickle("101\n2002\n30003\n\n x \n4", 3);
        let mut pids = Vec::new();
        assert!(each_member(procs, &|| false, |pid| pids.push(pid)));
        assert_eq!(pids, [101, 2002, 30003, 4]);
    }

    #[test]
    fn a_member_list_below_the_top_is_left_between_its_pieces_once_the_budget_is_spent() {
        // CGW-100, CGW-250: a long or slow list is not read to its end before the budget is looked at. Every piece is
        // asked for as 4 KiB, and a read begins only after a look found the budget unspent, so the list is left at the
        // first look that finds it spent: here the budget lasts one look, so one piece is read (2 bytes, too short for
        // a pid). Read to its end with a budget never spent, every read still asks for 4 KiB.
        let (procs, seen) = trickle(&"5000000\n".repeat(50), 2);
        let mut pids = Vec::new();
        assert!(!each_member(procs, &looked_at(&seen, 1), |pid| pids.push(pid)));
        assert_eq!(
            (seen.lens.borrow().clone(), seen.unlooked.get(), pids),
            (vec![4096], 0, Vec::new())
        );
        let (procs, seen) = trickle(&"5000000\n".repeat(50), 64);
        assert!(each_member(procs, &looked_at(&seen, usize::MAX), |_| {}));
        let lens = seen.lens.borrow();
        assert_eq!((lens.len(), seen.unlooked.get()), (8, 0), "{lens:?}");
        assert!(lens.iter().all(|&len| len == 4096), "{lens:?}");
    }

    #[test]
    fn a_member_list_below_the_top_is_left_between_its_pids_once_the_budget_is_spent() {
        // CGW-01: within a piece, the budget is looked at before each pid.
        let (procs, _) = trickle(&"5000000\n".repeat(10), 4096);
        let handed = std::cell::Cell::new(0);
        let mut pids = Vec::new();
        assert!(!each_member(procs, &|| handed.get() >= 3, |pid| {
            handed.set(handed.get() + 1);
            pids.push(pid);
        }));
        assert_eq!(pids, [5_000_000; 3]);
    }

    #[test]
    fn the_tops_own_members_are_read_whole_past_the_budget() -> R {
        // CGW-01: past the budget the top's own members are still read and signalled whole (only below it is the rest
        // left to cgroup.kill); a top with nothing below it is then whole.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        let members: String = (0..100).map(|i| format!("{}\n", 5_000_000 + i)).collect();
        std::fs::write(at.join("cgroup.procs"), members)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        assert_eq!(
            group.terminate_by(&|| true),
            Termed {
                sent: false,
                whole: true
            }
        );
        Ok(())
    }

    #[test]
    fn the_sigterm_step_on_a_deep_cgroup_ends_within_its_budget() -> R {
        // M2T06R-1250, CGW-52: the SIGTERM step on a chain 4000 deep. Its budget spent (a stub), it reads the top only
        // and is incomplete (`cgroup.kill` follows in a stop), however fast the machine. With the clock it ends within
        // about the budget: only an upper bound, as a fast enough machine walks the whole chain within it (a
        // terminate() without its budget takes seconds on the machine this was written on, and fails the bound).
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        let mut dir = rustix::fs::open(&at, directory(), rustix::fs::Mode::empty())?;
        for _ in 0..4000 {
            rustix::fs::mkdirat(&dir, "d", rustix::fs::Mode::from_raw_mode(0o755))?;
            dir = rustix::fs::openat(&dir, "d", directory(), rustix::fs::Mode::empty())?;
        }
        drop(dir);
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        assert_eq!(
            group.terminate_by(&|| true),
            Termed {
                sent: false,
                whole: false
            },
            "its budget spent"
        );
        let started = Instant::now();
        group.terminate();
        let took = started.elapsed();
        assert!(
            took < TERM_WALK_BUDGET + Duration::from_secs(1),
            "took {took:?}"
        );
        Ok(())
    }

    /// A cgroup of a test's own (a directory with the files a cgroup has), `populated` as given, no members.
    fn fake(populated: u8) -> R<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("cgroup.events"),
            format!("populated {populated}\nfrozen 0\n"),
        )?;
        std::fs::write(dir.path().join("cgroup.procs"), b"")?;
        std::fs::write(dir.path().join("cgroup.kill"), b"")?;
        Ok(dir)
    }

    #[test]
    fn a_cgroup_still_populated_after_its_kill_proves_nothing() -> R {
        // M2T06R-451: SIGKILL asked of the kernel, the grace waited, still populated: Pending, no reaped step, kept.
        let dir = fake(1)?;
        let group = AttemptGroup::witnessed(dir.path(), dir.path())?;
        let (steps, proof) = group.stop(Duration::from_millis(30), Duration::from_millis(30));
        assert_eq!(
            (steps, proof),
            (
                vec![hoh_core::reconcile::SettleStep::CgroupKill],
                Proof::Pending
            )
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("cgroup.kill"))?,
            "1"
        );
        assert!(dir.path().exists());
        Ok(())
    }

    #[test]
    fn a_cgroup_whose_events_cannot_be_read_proves_nothing() -> R {
        // M2T06R-451: cgroup.events unreadable: Incomplete, said so among the steps.
        let dir = fake(0)?;
        std::fs::set_permissions(
            dir.path().join("cgroup.events"),
            std::fs::Permissions::from_mode(0o000),
        )?;
        let group = AttemptGroup::witnessed(dir.path(), dir.path())?;
        assert_eq!(group.proof(), Proof::Incomplete);
        let (steps, proof) = group.stop(Duration::from_millis(30), Duration::from_millis(30));
        std::fs::set_permissions(
            dir.path().join("cgroup.events"),
            std::fs::Permissions::from_mode(0o600),
        )?;
        assert_eq!(
            (steps, proof),
            (
                vec![hoh_core::reconcile::SettleStep::CgroupUnreadable],
                Proof::Incomplete
            )
        );
        Ok(())
    }

    #[test]
    fn an_empty_cgroup_is_proved_at_once_and_a_removed_one_too() -> R {
        let dir = fake(0)?;
        assert_eq!(
            AttemptGroup::witnessed(dir.path(), dir.path())?.stop(Duration::ZERO, Duration::ZERO),
            (Vec::new(), Proof::Done)
        );
        // M2T06R-900: removed means absent from its verified parent.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        std::fs::remove_dir(&at)?;
        assert_eq!(group.proof(), Proof::Done);
        Ok(())
    }

    #[test]
    fn a_cgroup_is_judged_only_through_the_directories_it_was_recorded_in() -> R {
        // M2T06R-900, -1001 (decision 8d v7): what is at a recorded path is not taken for the recorded cgroup.
        // Another directory of the same file system in its place, or in its parent's, means the recorded one was
        // removed (a cgroup goes only when empty; cgroupfs gives no inode number twice in a boot): gone, and the
        // successor is not read (here it says populated 1). A directory of another file system (a mount over the
        // path) tells nothing; nor does a path with no record of what it was.
        let root = tempfile::tempdir()?;
        let parent = root.path().join("host.scope");
        let at = parent.join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        assert_eq!(
            group.proof(),
            Proof::Pending,
            "the recorded cgroup, populated"
        );
        // On another file system: the recorded device is not the one found.
        let mut elsewhere = group.clone();
        if let Some(w) = elsewhere.witness.as_mut()
            && let Some(last) = w.chain.last_mut()
        {
            last.0 ^= 1;
        }
        assert_eq!(elsewhere.proof(), Proof::Incomplete, "another file system");
        // Another directory in its place, populated: the recorded one is gone, its successor not read. The old one
        // is kept (moved away) so the new one cannot get its inode number back, as a file system other than cgroupfs
        // may give a freed number again (seen in CI).
        std::fs::rename(&at, root.path().join("moved"))?;
        std::fs::create_dir(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        assert_eq!(group.proof(), Proof::Done, "replaced at its path");
        // Its parent replaced, a populated successor below it: gone too.
        std::fs::rename(&parent, root.path().join("old-parent"))?;
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        assert_eq!(group.proof(), Proof::Done, "its parent replaced");
        // No record of what it was: an absence proves nothing.
        assert_eq!(
            AttemptGroup::at(&at.join("gone")).proof(),
            Proof::Incomplete
        );
        Ok(())
    }

    #[test]
    fn a_cgroups_tracking_records_what_it_was_and_a_later_host_reads_it_back() -> R {
        // M2T06R-900: the attempt.tracking event carries the witness, so a host after a restart judges the same way.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        let tracking = Tracking::of_group(&group);
        let event = tracking.json("p/A1");
        assert_eq!(event["inodes"].as_array().map(Vec::len), Some(2), "{event}");
        assert_eq!(witness_of(&event).as_ref(), group.witness());
        Ok(())
    }

    #[test]
    fn a_record_made_in_another_world_is_foreign() {
        // M2T06R-900 (decision 8d v7): a host started in other namespaces (a new mount namespace over /proc or the
        // cgroup mount, another pid namespace) sees another world; what it sees proves nothing of an attempt recorded
        // in this one. A record without a world (none is written so) is read as before.
        let now = world();
        assert!(now.is_some(), "this process's namespaces");
        let recorded = Tracking::Proc("p".to_owned()).json("p/A1");
        assert_eq!(
            Tracking::seen_from(Some(&recorded), now.clone()),
            Tracking::Proc("p".to_owned())
        );
        let elsewhere = serde_json::json!({"pid": "pid:[1]", "mnt": "mnt:[1]", "cgroup": "cgroup:[1]", "user": "user:[1]"});
        assert!(matches!(
            Tracking::seen_from(Some(&recorded), Some(elsewhere)),
            Tracking::Foreign(_)
        ));
        assert!(matches!(
            Tracking::seen_from(Some(&recorded), None),
            Tracking::Foreign(_)
        ));
        let mut legacy = recorded.clone();
        legacy["world"] = serde_json::Value::Null;
        assert_eq!(
            Tracking::seen_from(Some(&legacy), None),
            Tracking::Proc("p".to_owned())
        );
    }

    /// Set in this test binary when it runs inside a delegated scope.
    const IN_SCOPE: &str = "HOH_LIB_TEST_IN_DELEGATED_SCOPE";

    /// Run this binary's ignored test `name` inside a delegated scope of the user's systemd manager; it must pass.
    fn in_delegated_scope(name: &str) -> R {
        let out = std::process::Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                "-p",
                "Delegate=yes",
                "--quiet",
                "--collect",
                "--expand-environment=no",
                "--",
            ])
            .arg(std::env::current_exe()?)
            .args([
                name,
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(IN_SCOPE, "1")
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !stdout.contains("1 passed") {
            return Err(format!(
                "{name} in a delegated scope: {}\n{stdout}\n{}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        Ok(())
    }

    #[test]
    fn a_cgroup_made_again_where_an_attempts_was_is_not_the_attempts() -> R {
        in_delegated_scope("host::cgroup::tests::replaced_cgroup_inside")
    }

    #[test]
    #[ignore = "runs inside a delegated scope, started by a_cgroup_made_again_where_an_attempts_was_is_not_the_attempts"]
    fn replaced_cgroup_inside() -> R {
        // M2T06R-1000, -1001 on real cgroups: an attempt's cgroup, recorded, then removed and made again at its path
        // with another process in it. That process gets no SIGTERM (it is not the attempt's), and the recorded cgroup
        // is proved gone; so it is when its parent was removed and made again too.
        use std::os::unix::process::CommandExt as _;
        if std::env::var_os(IN_SCOPE).is_none() {
            return Ok(());
        }
        let delegated = Delegated::detect()?;
        let scope = delegated
            .base
            .join(format!("hoh-replaced-{}", std::process::id()));
        let at = scope.join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        let group = AttemptGroup::witnessed(Path::new(MOUNT), &at)?;
        std::fs::remove_dir(&at)?;
        std::fs::create_dir(&at)?;
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()?;
        std::fs::write(at.join("cgroup.procs"), other.id().to_string())?;
        std::fs::create_dir(at.join("prepared"))?;
        let signalled = group.terminate().sent;
        let lived = other.try_wait()?.is_none();
        let replaced = group.proof();
        let stopped = group.stop(Duration::ZERO, Duration::ZERO);
        let prepared = at.join("prepared").is_dir();
        let _ = other.kill();
        let _ = other.wait();
        let _ = std::fs::remove_dir(at.join("prepared"));
        std::fs::remove_dir(&at)?;
        std::fs::remove_dir(&scope)?;
        std::fs::create_dir_all(&at)?;
        let parent_replaced = group.proof();
        std::fs::remove_dir(&at)?;
        std::fs::remove_dir(&scope)?;
        assert!(
            !signalled && lived,
            "a process of the cgroup made later got SIGTERM"
        );
        assert_eq!(replaced, Proof::Done, "replaced at its path");
        assert_eq!(stopped, (Vec::new(), Proof::Done), "stopped as gone");
        assert!(
            prepared,
            "an empty cgroup of the successor removed (M2T06R-1100)"
        );
        assert_eq!(parent_replaced, Proof::Done, "its parent replaced");
        Ok(())
    }

    #[test]
    fn a_wide_and_deep_cgroup_gets_its_sigterm_with_few_descriptors() -> R {
        in_delegated_scope("host::cgroup::tests::wide_cgroup_inside")
    }

    #[test]
    #[ignore = "runs inside a delegated scope, started by a_wide_and_deep_cgroup_gets_its_sigterm_with_few_descriptors"]
    fn wide_cgroup_inside() -> R {
        // M2T06R-1101 on real cgroups: an attempt's cgroup with a member at its top and many cgroups below it, wide and
        // deep, stopped with 64 descriptors to spare: the member gets SIGTERM (no descriptor held per cgroup of the
        // subtree), and the proved cgroup is removed whole.
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        if std::env::var_os(IN_SCOPE).is_none() {
            return Ok(());
        }
        let delegated = Delegated::detect()?;
        let scope = delegated
            .base
            .join(format!("hoh-wide-{}", std::process::id()));
        let at = scope.join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        for i in 0..100 {
            std::fs::create_dir(at.join(format!("w{i}")))?;
        }
        let mut deep = at.clone();
        for _ in 0..70 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep)?;
        let group = AttemptGroup::witnessed(Path::new(MOUNT), &at)?;
        let mut member = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()?;
        std::fs::write(at.join("cgroup.procs"), member.id().to_string())?;
        let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        rustix::process::setrlimit(
            rustix::process::Resource::Nofile,
            rustix::process::Rlimit {
                current: Some(64),
                maximum: limit.maximum,
            },
        )?;
        let stopped = group.stop(Duration::from_secs(5), Duration::from_secs(5));
        rustix::process::setrlimit(rustix::process::Resource::Nofile, limit)?;
        let _ = member.kill();
        let status = member.wait()?;
        let left = at.exists();
        remove_tree(&scope);
        assert_eq!(
            stopped,
            (
                vec![
                    hoh_core::reconcile::SettleStep::CgroupSigterm,
                    hoh_core::reconcile::SettleStep::CgroupReaped
                ],
                Proof::Done
            )
        );
        assert_eq!(status.signal(), Some(15), "ended by SIGTERM");
        assert!(!left, "the proved cgroup was left");
        Ok(())
    }

    /// Remove a test's directory tree of cgroups, the deepest first (whatever a failed test left).
    fn remove_tree(dir: &Path) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(Result::ok) {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    remove_tree(&entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn a_directory_on_the_way_that_cannot_be_opened_proves_nothing() -> R {
        // M2T06R-1052: only an absence (or a successor) in a checked parent proves removal; a parent this host cannot
        // open (a same-user process may chmod a delegated cgroup) tells nothing.
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir()?;
        let parent = root.path().join("host.scope");
        let at = parent.join("attempt-0123456789abcdef");
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        let group = AttemptGroup::witnessed(root.path(), &at)?;
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000))?;
        let shut = group.proof();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))?;
        assert_eq!(shut, Proof::Incomplete);
        Ok(())
    }

    #[test]
    fn a_witness_is_read_back_whole_and_checked_from_the_mount_on() -> R {
        // M2T06R-1053: the record's own boot is what counts (another boot: gone, whatever is at its path), the mount's
        // root is checked like every other directory, and each of the four namespaces counts.
        let mut event = Tracking::Cgroup {
            path: PathBuf::from("/sys/fs/cgroup/x.scope/attempt-0123456789abcdef"),
            witness: Some(Witness {
                boot: hoh_agents::identity::boot_id()?,
                chain: vec![(1, 2), (1, 3), (1, 4)],
            }),
        }
        .json("p/A1");
        let read = |event: &serde_json::Value| Tracking::seen_from(Some(event), world());
        assert_eq!(
            read(&event).cgroup().map(|g| g.proof()),
            Some(Proof::Incomplete),
            "this boot, the recorded mount root is not the one found"
        );
        event["boot_id"] = serde_json::json!("another-boot");
        assert_eq!(
            read(&event).cgroup().map(|g| g.proof()),
            Some(Proof::Done),
            "the record's own boot is another"
        );
        let now = world().ok_or("no world")?;
        for name in ["pid", "mnt", "cgroup", "user"] {
            assert!(now.get(name).is_some(), "{name}");
            let mut other = now.clone();
            other[name] = serde_json::json!(format!("{name}:[1]"));
            let mut recorded = event.clone();
            recorded["world"] = other;
            assert!(
                matches!(read(&recorded), Tracking::Foreign(_)),
                "{name} alone"
            );
        }
        Ok(())
    }

    #[test]
    fn a_cgroup_of_another_boot_is_gone() -> R {
        // M2T06R-900: whatever is at its path now, nothing of a cgroup made before this boot is left.
        let root = tempfile::tempdir()?;
        let at = root.path().join("attempt-0123456789abcdef");
        std::fs::create_dir(&at)?;
        std::fs::write(at.join("cgroup.events"), b"populated 1\n")?;
        let mut group = AttemptGroup::witnessed(root.path(), &at)?;
        group.another_boot();
        assert_eq!(group.proof(), Proof::Done);
        Ok(())
    }

    #[test]
    fn only_a_recorded_path_of_the_hosts_form_is_trusted() {
        // M2T06R-458: below the cgroup mount, named attempt-<16 hex>; anything else is tracked by the /proc scan.
        let event = |path: &str| serde_json::json!({"tracking": "cgroup", "cgroup": path});
        let good = "/sys/fs/cgroup/user.slice/x.scope/attempt-0123456789abcdef";
        assert_eq!(
            Tracking::of(Some(&event(good))),
            Tracking::Cgroup {
                path: PathBuf::from(good),
                witness: None
            }
        );
        for bad in [
            "/tmp/attempt-0123456789abcdef",
            "/sys/fs/cgroup/user.slice/x.scope",
            "/sys/fs/cgroup/../etc/attempt-0123456789abcdef",
            "/sys/fs/cgroup/x/attempt-0123456789abcdeg",
            "sys/fs/cgroup/x/attempt-0123456789abcdef",
        ] {
            assert!(
                matches!(Tracking::of(Some(&event(bad))), Tracking::Proc(_)),
                "{bad}"
            );
        }
    }
}
