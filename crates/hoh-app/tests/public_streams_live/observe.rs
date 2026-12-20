//! The shared live observation helper (ADR-045 decision 1 "闭包完整性的证明方式", decision 6 item 7): an attempt's
//! observation set is `attempts.pid` itself and all its descendants (S2D-R-305); each sample records every pid's
//! `/proc/<pid>/exe` and the path-named executable mappings of its `/proc/<pid>/maps` with their sha256, classed by
//! decision 1's table (first match). The environment is read only for the names the neutralisation needs: claude's
//! two update switches (their value must be `1`; no other value is kept) and pi's `PI_MANAGED_INSTALL_ROOT` (its name
//! only). Nothing else of any environment is read or recorded. The gate's own image (`hoh __gate` before its exec) is
//! allowed only before the first K1 exe.

#![allow(dead_code)]

use super::judge::{
    Classes, ExeClass, Mapped, anonymous, executable_maps, image_class, image_name,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// How often the watcher reads the root's exe before its first K1 exe (S2D2-RCA-001: the identity at exec time,
/// before the agent's code can rewrite its arguments).
pub const EXEC_POLL: Duration = Duration::from_millis(1);
/// The least time between two closure samples of the watcher (S2D2-RCA-008: short processes; one sample reads every
/// `/proc/<pid>/stat` and the observation set's maps).
pub const CLOSURE_EVERY: Duration = Duration::from_millis(20);

/// The leftover and leak looks (`procs::processes_in`, `driver::marked`) hold this shared, one look at a time. A test of
/// this binary that makes a non-dumpable process of this uid (a problem of any look that meets it, DC-S2D1-PROCREAD)
/// holds it exclusively while that process lives, so no look of another test meets it. Nothing of the live check takes
/// it exclusively.
static LOOKS: RwLock<()> = RwLock::new(());

/// A shared hold of [`LOOKS`] for one look.
pub fn look() -> RwLockReadGuard<'static, ()> {
    LOOKS.read().unwrap_or_else(PoisonError::into_inner)
}

/// The observer's reads of `/proc` (DC-S2D1-PROCREAD): a seam, so that a test can make any one of them fail;
/// [`Procfs`] reads the kernel's.
pub trait Reads {
    /// The pids `/proc` lists (`Err`: the listing, or one of its entries, could not be read).
    fn pids(&self) -> Result<Vec<u32>, String>;
    /// The bytes of `/proc/<pid>/<file>` (stat, status, cmdline, environ, maps).
    fn read(&self, pid: u32, file: &str) -> io::Result<Vec<u8>>;
    /// The target of the link `/proc/<pid>/<link>` (exe, cwd).
    fn link(&self, pid: u32, link: &str) -> io::Result<PathBuf>;
}

/// The kernel's `/proc`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Procfs;

impl Reads for Procfs {
    fn pids(&self) -> Result<Vec<u32>, String> {
        let mut pids = Vec::new();
        for entry in std::fs::read_dir("/proc")
            .map_err(|e| format!("process_observation: /proc unreadable: {e}"))?
        {
            let entry = entry
                .map_err(|e| format!("process_observation: an entry of /proc unreadable: {e}"))?;
            if let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
                pids.push(pid);
            }
        }
        Ok(pids)
    }

    fn read(&self, pid: u32, file: &str) -> io::Result<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/{file}"))
    }

    fn link(&self, pid: u32, link: &str) -> io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/{link}"))
    }
}

/// The fields of `/proc/<pid>/stat` the observer uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub state: char,
    pub ppid: u32,
    /// The kernel's per-process flags (`PF_*`).
    pub flags: u32,
    pub start: u64,
}

/// `PF_EXITING`: the process is in `do_exit` (set before its memory is released).
const PF_EXITING: u32 = 0x4;

/// Whether a read of `/proc/<pid>/...` failed because the process has gone (DC-S2D1-PROCREAD P1, S2D1-R-401): ENOENT
/// (reaped) or ESRCH (a read racing the reap). Nothing else is: EACCES, EPERM or EIO hit a process that was there.
fn gone(e: &io::Error) -> bool {
    const ESRCH: i32 = 3;
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH)
}

/// The problem of a read of `/proc/<pid>/<what>` that failed other than [`gone`]: the pid, the file, the error kind.
fn unreadable(pid: u32, what: &str, e: &io::Error) -> String {
    format!(
        "process_observation: /proc/{pid}/{what} unreadable ({:?}): {e}",
        e.kind()
    )
}

/// `pid`'s stat by `reads` (P1): `Ok(None)` only when it has gone ([`gone`]); a read that fails otherwise, or a stat
/// without its state, ppid and start time, is the problem.
pub fn stat_by(reads: &impl Reads, pid: u32) -> Result<Option<Stat>, String> {
    let raw = match reads.read(pid, "stat") {
        Ok(raw) => raw,
        Err(e) if gone(&e) => return Ok(None),
        Err(e) => return Err(unreadable(pid, "stat", &e)),
    };
    let parsed = hoh_agents::identity::after_command_name(&raw).and_then(|rest| {
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // After the command name: state(0) ppid(1) pgrp(2) session(3) tty_nr(4) tpgid(5) flags(6) ... starttime is
        // field 22 of the line, index 19 here.
        Some(Stat {
            state: fields.first()?.chars().next()?,
            ppid: fields.get(1)?.parse().ok()?,
            flags: fields.get(6)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
        })
    });
    parsed.map(Some).ok_or_else(|| {
        format!(
            "process_observation: /proc/{pid}/stat has no state, ppid and start time: {:?}",
            String::from_utf8_lossy(&raw)
        )
    })
}

/// [`stat_by`] of the kernel's `/proc`.
pub fn stat_read(pid: u32) -> Result<Option<Stat>, String> {
    stat_by(&Procfs, pid)
}

/// `(ppid, starttime)` of `pid` from `/proc/<pid>/stat`, or none when it is gone or its stat cannot be read. Harness
/// only (audit row 1: e2e/reach.rs's wait loop, which fails at its own deadline, and tests): every verdict-feeding read
/// is [`stat_read`].
pub fn stat(pid: u32) -> Option<(u32, u64)> {
    stat_read(pid).ok().flatten().map(|s| (s.ppid, s.start))
}

/// Whether `pid` with `start` is alive and neither a zombie (`Z`) nor exit-dead (`X`), by `reads` (P1, P2):
/// `Ok(false)` when it has gone or another process holds the pid; a stat that cannot be read is the problem, never
/// "not alive". `X` is gone the same way `Z` is (rss_poll.py accepts both).
pub fn alive_by(reads: &impl Reads, pid: u32, start: u64) -> Result<bool, String> {
    Ok(stat_by(reads, pid)?.is_some_and(|s| s.state != 'Z' && s.state != 'X' && s.start == start))
}

/// [`alive_by`] of the kernel's `/proc`.
pub fn alive_read(pid: u32, start: u64) -> Result<bool, String> {
    alive_by(&Procfs, pid, start)
}

/// Whether `pid` with `start` is alive and not a zombie; a stat that cannot be read is "no". Tests only: every
/// verdict-feeding read is [`alive_read`].
pub fn alive(pid: u32, start: u64) -> bool {
    alive_read(pid, start) == Ok(true)
}

/// The one classifier of a read `read` of `/proc/<pid>/<what>` of the process `pid` started at `start`
/// (DC-S2D1-PROCREAD P1, P2). `Ok(Some)`: the value. `Ok(None)`, GONE: the read failed with ENOENT or ESRCH
/// ([`gone`]), or the stat read after it shows another start time (another process holds the pid: neither its value
/// nor its error is this process's). `Err` naming the pid, the file and the error kind otherwise: an EACCES, EPERM or
/// EIO stays a problem when the process has no stat right after it (the read hit a live process it could not see,
/// S2D1-R-401), and a stat read after it that fails is the problem. A value read before the process ended (no stat
/// right after it) is its value: the scan saw that pid with `start`.
pub fn proc_read<T>(
    reads: &impl Reads,
    pid: u32,
    start: u64,
    what: &str,
    read: io::Result<T>,
) -> Result<Option<T>, String> {
    if read.as_ref().is_err_and(gone) {
        return Ok(None);
    }
    if stat_by(reads, pid)?.is_some_and(|s| s.start != start) {
        return Ok(None);
    }
    read.map(Some).map_err(|e| unreadable(pid, what, &e))
}

/// Parse a strict ASCII decimal `u32` field from raw `/proc` bytes (no sign, no non-digits, no overflow).
fn parse_ascii_u32(field: &[u8]) -> Option<u32> {
    if field.is_empty() {
        return None;
    }
    field.iter().try_fold(0u32, |acc, &b| {
        b.is_ascii_digit()
            .then(|| acc.checked_mul(10)?.checked_add(u32::from(b - b'0')))
            .flatten()
    })
}

/// The real uid of `pid` (started at `start`) from `/proc/<pid>/status` (readable for any process), through
/// [`proc_read`], validating the whole `Uid:` line strictly from raw OS bytes: exactly four fields (real, effective,
/// saved set, filesystem), each a strict ASCII decimal `u32` (no lossy UTF-8 conversion on the ownership decision
/// path); `None` when it has gone. Any missing, duplicate, truncated, extra-field, non-numeric or overflowing `Uid:`
/// line fails closed with an `Err` naming `/proc/<pid>/status` and the line.
fn real_uid_by(reads: &impl Reads, pid: u32, start: u64) -> Result<Option<u32>, String> {
    let Some(status) = proc_read(reads, pid, start, "status", reads.read(pid, "status"))? else {
        return Ok(None);
    };
    let mut uid_lines = status
        .split(|b| *b == b'\n')
        .filter(|line| line.starts_with(b"Uid:"));
    let Some(line) = uid_lines.next() else {
        return Err(format!(
            "process_observation: /proc/{pid}/status has no Uid line"
        ));
    };
    if let Some(extra) = uid_lines.next() {
        return Err(format!(
            "process_observation: /proc/{pid}/status has duplicate Uid line: {:?}",
            String::from_utf8_lossy(extra)
        ));
    }
    let ids = line.strip_prefix(b"Uid:").unwrap_or_default();
    let fields: Vec<&[u8]> = ids
        .split(u8::is_ascii_whitespace)
        .filter(|tok| !tok.is_empty())
        .collect();
    let parsed: Option<[u32; 4]> = (fields.len() == 4)
        .then(|| {
            Some([
                parse_ascii_u32(fields[0])?,
                parse_ascii_u32(fields[1])?,
                parse_ascii_u32(fields[2])?,
                parse_ascii_u32(fields[3])?,
            ])
        })
        .flatten();
    parsed.map(|[real, _, _, _]| Some(real)).ok_or_else(|| {
        format!(
            "process_observation: /proc/{pid}/status has invalid Uid line: {:?}",
            String::from_utf8_lossy(line)
        )
    })
}

/// [`real_uid_by`] of the kernel's `/proc`.
fn real_uid(pid: u32, start: u64) -> Result<Option<u32>, String> {
    real_uid_by(&Procfs, pid, start)
}

/// [`may_be_ours`] by `reads`, with `me` as this test process's pid. Any [`real_uid_by`] error propagates as `Err`
/// rather than silently excluding the process as `Ok(false)`.
fn may_be_ours_by(reads: &impl Reads, me: u32, pid: u32, start: u64) -> Result<bool, String> {
    let mine = stat_by(reads, me)?
        .ok_or_else(|| format!("process_observation: /proc/{me}/stat (this test) has gone"))?;
    if start < mine.start {
        return Ok(false);
    }
    let ours = real_uid_by(reads, me, mine.start)?
        .ok_or_else(|| format!("process_observation: /proc/{me}/status (this test) has gone"))?;
    Ok(real_uid_by(reads, pid, start)?.is_none_or(|uid| uid == ours))
}

/// Whether `pid` (started at `start`), one of whose `/proc` reads was refused, may be one of this test's turns'
/// processes (the audit's note A): not when it provably is not, that is, it started before this test process (no turn's
/// process is older than the test that made its project) or its real uid is not this process's (the turns run as this
/// uid; a setuid program keeps the real uid, so it stays a candidate). Its own reads go through [`proc_read`]: one that
/// fails is the problem; gone is "may be" (the refused read hit a live process).
pub fn may_be_ours(pid: u32, start: u64) -> Result<bool, String> {
    may_be_ours_by(&Procfs, std::process::id(), pid, start)
}

/// `root` and every process descending from it, from one scan of /proc.
#[cfg(test)]
fn tree(root: u32) -> Vec<u32> {
    family_by(&Procfs, root)
        .0
        .into_iter()
        .map(|(pid, _)| pid)
        .collect()
}

/// One scan of `/proc` by `reads`: `root` (while it has a stat) and every process descending from it, each with the
/// stat the scan read (its start time is its identity for P2), and the problems of the scan (P1): a listing that fails
/// (then `root` is read on its own), a stat that fails other than gone (that process may be a descendant).
fn family_by(reads: &impl Reads, root: u32) -> (Vec<(u32, Stat)>, Vec<String>) {
    let mut problems = Vec::new();
    let pids = reads.pids().unwrap_or_else(|problem| {
        problems.push(problem);
        vec![root]
    });
    let mut stats = BTreeMap::new();
    for pid in pids {
        match stat_by(reads, pid) {
            Ok(Some(s)) => {
                stats.insert(pid, s);
            }
            Ok(None) => {}
            Err(problem) => problems.push(problem),
        }
    }
    let parent: BTreeMap<u32, u32> = stats.iter().map(|(pid, s)| (*pid, s.ppid)).collect();
    let mut out: Vec<u32> = stats
        .contains_key(&root)
        .then_some(root)
        .into_iter()
        .collect();
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, ppid) in &parent {
            if out.contains(ppid) && !out.contains(pid) {
                out.push(*pid);
                grew = true;
            }
        }
    }
    let family = out
        .into_iter()
        .filter_map(|pid| Some((pid, *stats.get(&pid)?)))
        .collect();
    (family, problems)
}

/// `pid`, its parent, its parent's parent, ... up to `root` (S2D2-RCA-007: the derivation chain). `Err` with the part
/// found when it does not end at `root` (a parent missing from the scan, or a loop): no chain, a problem of the
/// observation, never taken as a whole one (S2D1-R-202).
fn chain(parents: &BTreeMap<u32, u32>, root: u32, pid: u32) -> Result<Vec<u32>, Vec<u32>> {
    let mut out = vec![pid];
    let mut at = pid;
    while at != root {
        match parents.get(&at) {
            Some(up) if !out.contains(up) => {
                out.push(*up);
                at = *up;
            }
            _ => return Err(out),
        }
    }
    Ok(out)
}

/// The least bytes of `agent`'s complete argument area at its exec (S2D1-R-101): pi's (E2, a script run by node)
/// holds at least `[node, implementation]`, each NUL-ended; an E1 family's identity takes nothing from its arguments.
pub fn argument_area(agent: &str, node: &Path, implementation: &Path) -> Option<usize> {
    use std::os::unix::ffi::OsStrExt as _;
    (agent == "pi").then(|| {
        node.as_os_str().as_bytes().len() + 1 + implementation.as_os_str().as_bytes().len() + 1
    })
}

/// Whether `cmdline` is a complete argument area (S2D1-R-101): its first field is not empty and, with `area` (pi's
/// [`argument_area`]), argv[1] is not empty (the kernel's `[node, implementation, ...]`) or the cmdline has the title
/// rewrite's shape, NUL only after its first field, over at least `area` bytes. Without `area` (an E1 family, whose
/// identity is its exe) a non-empty first field is complete.
fn complete(cmdline: &[u8], area: Option<usize>) -> bool {
    let mut fields = cmdline.split(|b| *b == 0);
    let first = fields.next().unwrap_or_default();
    if first.is_empty() {
        return false;
    }
    let Some(least) = area else {
        return true;
    };
    fields.next().is_some_and(|argv1| !argv1.is_empty())
        || (cmdline[first.len()..].iter().all(|b| *b == 0) && cmdline.len() >= least)
}

/// What a sample makes of its read of `/proc/<pid>/maps` (S2D1-R-200): [`proc_read`]'s.
fn maps_read(
    reads: &impl Reads,
    pid: u32,
    start: u64,
    read: io::Result<Vec<u8>>,
) -> Result<Option<Vec<u8>>, String> {
    proc_read(reads, pid, start, "maps", read)
}

/// One observed `argv[0]` or cmdline read error on a process, keyed on raw OS bytes before lossy rendering
/// (DC-LOW21-OWN-FRAME O1).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Argv0 {
    Raw(Vec<u8>),
    Unreadable(String),
}

impl Argv0 {
    fn render(&self) -> String {
        match self {
            Argv0::Raw(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Argv0::Unreadable(msg) => msg.clone(),
        }
    }
}

/// One process of the observation set as the samples saw it (S2D2-RCA-007).
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub ppid: u32,
    /// The process, its parent, ... up to `attempts.pid`.
    pub chain: Vec<u32>,
    /// Every argv[0] it showed, in order (an exec or a title rewrite changes it), rendered lossily on output.
    pub argv0: Vec<String>,
}

/// What an observation keeps of one image: its sha256, row ④'s directory for a K4a image, the pids it was seen in.
pub type ImageFacts = (String, Option<PathBuf>, Vec<u32>);

/// One raw row ④ (K4a) record before JSON rendering (CR-061, LOW22-R-100, DC-LOW21-OWN-FRAME O1): keeps the OS path
/// bytes so cross-attempt merging keys on `(family, path.as_os_str().as_bytes(), sha256)` and renders lossily only on
/// output.
#[derive(Debug, Clone)]
pub struct UserConfigDerived {
    pub family: String,
    pub path: PathBuf,
    pub deleted: bool,
    pub sha256: String,
    pub config_dir: Option<PathBuf>,
    pub processes: Vec<Value>,
}

impl UserConfigDerived {
    /// Render this K4a record to JSON, converting OS paths lossily only on output (ADR-045 P5).
    pub fn json(&self) -> Value {
        json!({
            "family": self.family,
            "path": self.path.to_string_lossy(),
            "deleted": self.deleted,
            "sha256": self.sha256,
            "config_dir": self.config_dir.as_deref().map(Path::to_string_lossy),
            "processes": self.processes,
        })
    }
}

/// One attempt's observation over its RUNNING time.
#[derive(Debug, Default)]
pub struct Observation {
    pub samples: usize,
    /// (realpath (or, deleted, the path as named), class) -> its facts. The class is part of the key: anonymous code is
    /// classed by its process (CR-061), so one memfd name may have two classes.
    pub images: BTreeMap<(Mapped, String), ImageFacts>,
    /// Every process of the observation set (S2D2-RCA-007).
    pub procs: BTreeMap<u32, Proc>,
    /// Raw OS-byte (or unreadable-error) dedup keys for each process's `argv0` list (DC-LOW21-OWN-FRAME O1).
    argv0_seen: BTreeMap<u32, Vec<Argv0>>,
    pub problems: Vec<String>,
    /// The first sample whose root exe was K1.
    pub k1_seen: bool,
    /// The kernel's view of the root at its first K1 exe (E1/E2, S2D2-RCA-001).
    pub identity: Option<Identity>,
    /// `attempts.pid` and its start time when the driver first saw it (E2' clause ①).
    pub expected: Option<(u32, u64)>,
    /// Whether NODE_OPTIONS or NODE_PATH was among the names of the root's environment at a K1 sample (`None`: never
    /// read; E2' clause ④).
    pub node_env: Option<bool>,
    /// A watcher's observation: the identity comes from the exec-time read ([`Observation::exec_poll`]) only.
    pub exec_time: bool,
    /// The least bytes of a complete argument area of the root's exec ([`argument_area`]; S2D1-R-101).
    pub area: Option<usize>,
    /// claude: both switches read as `1` at least once, never otherwise.
    pub switches: Option<bool>,
    /// pi: `PI_MANAGED_INSTALL_ROOT` was among the names of a K1 sample.
    pub managed_root_seen: bool,
}

fn sha256_file(path: &Path) -> String {
    hoh_core::objects::hash_file(path).map_or_else(|e| format!("unreadable: {e}"), |(sha, _)| sha)
}

/// The sha256 recorded for an image: a deleted one is not hashed (its path now holds another file or none,
/// S2D2-RCA-010).
pub fn image_sha256(image: &Mapped) -> String {
    if image.deleted {
        "deleted: not hashed".to_owned()
    } else {
        sha256_file(&image.path)
    }
}

/// An image's realpath, unless deleted (then the path as the kernel named it: another file may be there now).
fn resolved(image: Mapped) -> Mapped {
    if image.deleted {
        image
    } else {
        Mapped::new(
            std::fs::canonicalize(&image.path).unwrap_or(image.path),
            false,
        )
    }
}

/// The raw OS-byte names of an environment and, for the two claude switches only, whether the value is `1`.
type EnvironFacts = (Vec<Vec<u8>>, BTreeMap<&'static str, bool>);

/// The names (and, for the two claude switches only, whether the value is `1`) of `pid`'s environment, by `reads`
/// through [`proc_read`]. Its content is required: an empty environment of a process still running is a problem, never
/// "no NODE_OPTIONS"; a zombie's or an exit-dead process's (`Z` or `X`), or an exiting process's after its memory went
/// (`PF_EXITING`), reads empty: GONE.
fn environ_by(reads: &impl Reads, pid: u32, start: u64) -> Result<Option<EnvironFacts>, String> {
    let Some(raw) = proc_read(reads, pid, start, "environ", reads.read(pid, "environ"))? else {
        return Ok(None);
    };
    if raw.is_empty() {
        let running = stat_by(reads, pid)?.is_some_and(|s| {
            s.start == start && s.state != 'Z' && s.state != 'X' && s.flags & PF_EXITING == 0
        });
        return if running {
            Err(format!(
                "process_observation: /proc/{pid}/environ is empty while the process runs"
            ))
        } else {
            Ok(None)
        };
    }
    let mut names = Vec::new();
    let mut switches = BTreeMap::new();
    for entry in raw.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let (name, value) = match entry.iter().position(|b| *b == b'=') {
            Some(i) => (&entry[..i], &entry[i + 1..]),
            None => (entry, &b""[..]),
        };
        for switch in ["DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
            if name == switch.as_bytes() {
                switches.insert(switch, value == b"1");
            }
        }
        names.push(name.to_vec());
    }
    Ok(Some((names, switches)))
}

impl Observation {
    /// One sample of `root`'s tree. `agent` selects the neutralisation facts read; `gate` is the hoh binary under test
    /// (`canonicalize(CARGO_BIN_EXE_hoh)`, never the host's own exe, S2D-R-401).
    pub fn sample(&mut self, root: u32, agent: &str, classes: &Classes, gate: &Path) {
        self.sample_by(&Procfs, root, agent, classes, gate);
    }

    /// [`Observation::sample`] by `reads`.
    pub fn sample_by(
        &mut self,
        reads: &impl Reads,
        root: u32,
        agent: &str,
        classes: &Classes,
        gate: &Path,
    ) {
        let (family, scan) = family_by(reads, root);
        for problem in scan {
            self.problem(problem);
        }
        let parents: BTreeMap<u32, u32> = family.iter().map(|(pid, s)| (*pid, s.ppid)).collect();
        let mut any = false;
        for (pid, Stat { ppid, start, .. }) in family {
            // R-300: an exe that cannot be read is a problem naming the pid, never a process left out in silence.
            let link = match proc_read(reads, pid, start, "exe", reads.link(pid, "exe")) {
                Ok(Some(link)) => link,
                Ok(None) => continue,
                Err(problem) => {
                    self.problem(problem);
                    continue;
                }
            };
            any = true;
            // A diagnostic field: an unreadable cmdline is recorded as such and is a problem. Deduplicate on the raw
            // OS bytes (distinct from read errors) and render lossily only when populating `process.argv0` for output.
            let cmdline = reads.read(pid, "cmdline");
            let kind = cmdline.as_ref().err().map(io::Error::kind);
            let argv0 = match proc_read(reads, pid, start, "cmdline", cmdline) {
                Ok(c) => {
                    c.map(|c| Argv0::Raw(c.split(|b| *b == 0).next().unwrap_or_default().to_vec()))
                }
                Err(problem) => {
                    self.problem(problem);
                    Some(Argv0::Unreadable(kind.map_or_else(
                        || "unreadable: its stat".to_owned(),
                        |k| format!("unreadable: {k:?}"),
                    )))
                }
            };
            let problems = &mut self.problems;
            let process = self.procs.entry(pid).or_insert_with(|| Proc {
                ppid,
                chain: chain(&parents, root, pid).unwrap_or_else(|partial| {
                    problems.push(format!(
                        "process_observation: pid {pid}'s chain {partial:?} does not end at attempts.pid {root}"
                    ));
                    partial
                }),
                argv0: Vec::new(),
            });
            if let Some(argv0) = argv0 {
                let seen = self.argv0_seen.entry(pid).or_default();
                if !seen.contains(&argv0) {
                    process.argv0.push(argv0.render());
                    seen.push(argv0);
                }
            }
            let exe_image = resolved(image_name(&link));
            let exe_class = image_class(classes, agent, &exe_image, None);
            // A deleted exe is named as the kernel names it: it is never the implementation or the gate.
            let exe = if exe_image.deleted {
                link
            } else {
                exe_image.path.clone()
            };
            if pid == root {
                if exe == gate {
                    if self.k1_seen {
                        self.problems.push(format!(
                            "gate_after_exec: pid {pid} shows the gate's image after a K1 exe"
                        ));
                    }
                    continue;
                }
                // Outside a watcher the first K1 sample takes the identity; inside one only its exec-time read does (a
                // closure sample that reaches the K1 exe first would take it under another name, S2D2-RCA-001).
                // K1 is seen with its identity only: a root gone before it was read is not seen yet.
                if exe_class == Ok(ExeClass::K1) && !self.k1_seen && !self.exec_time {
                    match Identity::read_by(reads, pid, start, exe.clone(), "sample") {
                        Ok(Some(identity)) => {
                            self.k1_seen = true;
                            self.identity = Some(identity);
                        }
                        Ok(None) => {}
                        Err(problem) => self.problem(problem),
                    }
                }
                let environ = if exe_class == Ok(ExeClass::K1) {
                    environ_by(reads, pid, start).unwrap_or_else(|problem| {
                        self.problem(problem);
                        None
                    })
                } else {
                    None
                };
                if let Some((names, switches)) = environ {
                    if agent == "claude" {
                        let both = switches.len() == 2 && switches.values().all(|v| *v);
                        self.switches = Some(self.switches.unwrap_or(true) && both);
                    }
                    if agent == "pi"
                        && names
                            .iter()
                            .any(|n| n.as_slice() == b"PI_MANAGED_INSTALL_ROOT")
                    {
                        self.managed_root_seen = true;
                    }
                    let node_env = names
                        .iter()
                        .any(|n| n.as_slice() == b"NODE_OPTIONS" || n.as_slice() == b"NODE_PATH");
                    self.node_env = Some(self.node_env.unwrap_or(false) || node_env);
                }
            }
            let mut images = vec![(exe_image, exe_class.clone())];
            match maps_read(reads, pid, start, reads.read(pid, "maps")) {
                Ok(Some(maps)) => images.extend(executable_maps(maps).into_iter().map(|m| {
                    let m = resolved(m);
                    let class = image_class(classes, agent, &m, Some(exe_class.clone()));
                    (m, class)
                })),
                Ok(None) => {}
                Err(problem) => self.problem(problem),
            }
            for (image, class) in images {
                if !image.deleted && image.path == gate {
                    continue;
                }
                let label = class
                    .as_ref()
                    .map_or_else(|why| format!("unclassified: {why}"), |c| format!("{c:?}"));
                // Row ④'s directory: anonymous code's is its process's exe's (it is K4a only by that exe).
                let config_dir = (class == Ok(ExeClass::K4a))
                    .then(|| {
                        classes
                            .config_dir(agent, if anonymous(&image) { &exe } else { &image.path })
                    })
                    .flatten();
                let entry = self
                    .images
                    .entry((image.clone(), label))
                    .or_insert_with(|| (image_sha256(&image), config_dir, Vec::new()));
                if !entry.2.contains(&pid) {
                    entry.2.push(pid);
                }
            }
        }
        if any {
            self.samples += 1;
        }
    }

    /// One exec-time read of the root (S2D2-RCA-001): at its first K1 exe, the identity with the cmdline as the kernel
    /// shows it then, before the program can rewrite its title. The gate's own image is not K1.
    pub fn exec_poll(&mut self, root: u32, agent: &str, classes: &Classes, gate: &Path) {
        self.exec_poll_by(&Procfs, root, agent, classes, gate);
    }

    /// [`Observation::exec_poll`] by `reads`.
    pub fn exec_poll_by(
        &mut self,
        reads: &impl Reads,
        root: u32,
        agent: &str,
        classes: &Classes,
        gate: &Path,
    ) {
        let start = match self.expected {
            Some((pid, start)) if pid == root => start,
            _ => match stat_by(reads, root) {
                Ok(Some(s)) => s.start,
                Ok(None) => return,
                Err(problem) => return self.problem(problem),
            },
        };
        let link = match proc_read(reads, root, start, "exe", reads.link(root, "exe")) {
            Ok(Some(link)) => link,
            Ok(None) => return,
            Err(problem) => return self.problem(problem),
        };
        let image = resolved(image_name(&link));
        if image.deleted
            || image.path == gate
            || image_class(classes, agent, &image, None) != Ok(ExeClass::K1)
        {
            return;
        }
        match Identity::read_by(reads, root, start, image.path, "watcher") {
            Ok(Some(identity)) => self.exec_identity(identity),
            Ok(None) => {}
            Err(problem) => self.problem(problem),
        }
    }

    /// Push `problem` unless the observation has it already (a sample every 20 ms meets the same one again).
    fn problem(&mut self, problem: String) {
        if !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }

    /// The exec-time read's identity of the root's first K1 exe, taken only from a complete argument area
    /// ([`complete`]). An empty cmdline is the moment of the execve when the kernel shows the new exe before it has set
    /// the new argument area; any other incomplete one (S2D1-R-101) is no identity either: the next read takes it.
    fn exec_identity(&mut self, identity: Identity) {
        if !complete(&identity.cmdline, self.area) {
            return;
        }
        self.k1_seen = true;
        self.identity = Some(identity);
    }

    /// Decision 1's verdict inputs: K0/K3/K4b executable mappings, no sample, no K1 exe, the implementation identity
    /// (E1: exe == implementation; E2: exe == C' node and argv[1] == implementation), claude's switches, pi's root.
    pub fn problems(
        &self,
        agent: &str,
        snapshot: &Path,
        implementation: &Path,
        node: &Path,
        gate: &GateFacts,
    ) -> Vec<String> {
        let mut out = self.problems.clone();
        if self.samples == 0 {
            out.push("process_observation: no sample during the live turn".to_owned());
        }
        if !self.k1_seen {
            out.push("implementation_not_observed: no exe inside the snapshot".to_owned());
        }
        for ((image, class), (_, _, pids)) in &self.images {
            let path = format!(
                "{}{}",
                image.path.display(),
                if image.deleted { " (deleted)" } else { "" }
            );
            match class.as_str() {
                "K0" | "K4b" => out.push(format!("exe_unclassified: {path} in {pids:?} ({class})")),
                "K3" => out.push(format!("agent_snapshot_escape: {path} in {pids:?}")),
                c if c.starts_with("unclassified") => {
                    out.push(format!("exe_unclassified: {path} in {pids:?} ({class})"));
                }
                _ => {}
            }
        }
        if self.identity.is_some()
            && let Err(why) = self.proof(agent, implementation, node, gate)
        {
            out.push(format!(
                "implementation_outside_snapshot: {why} (snapshot {})",
                snapshot.display()
            ));
        }
        if agent == "claude" && self.switches != Some(true) {
            out.push(
                "neutralisation: claude's DISABLE_AUTOUPDATER and DISABLE_UPDATES are not both 1"
                    .to_owned(),
            );
        }
        if agent == "pi" && self.managed_root_seen {
            out.push("neutralisation: PI_MANAGED_INSTALL_ROOT is in pi's environment".to_owned());
        }
        out
    }

    /// The process facts of `pids` (pid, ppid, argv[0], the chain up to `attempts.pid`).
    fn processes(&self, pids: &[u32]) -> Vec<Value> {
        pids.iter()
            .map(|pid| {
                let p = self.procs.get(pid).cloned().unwrap_or_default();
                json!({"pid": pid, "ppid": p.ppid, "argv0": p.argv0, "chain": p.chain})
            })
            .collect()
    }

    /// Row ④'s raw records of this observation for `family`, keeping OS path bytes unrendered for cross-attempt
    /// merging (CR-061, LOW22-R-100).
    pub fn user_config_derived_raw(&self, family: &str) -> Vec<UserConfigDerived> {
        self.images
            .iter()
            .filter(|((_, class), _)| class == "K4a")
            .map(
                |((image, _), (sha256, config_dir, pids))| UserConfigDerived {
                    family: family.to_owned(),
                    path: image.path.clone(),
                    deleted: image.deleted,
                    sha256: sha256.clone(),
                    config_dir: config_dir.clone(),
                    processes: self.processes(pids),
                },
            )
            .collect()
    }

    /// Row ④'s records of this observation for `family`: one per K4a image (path and sha256), with its configuration
    /// directory and its processes (S2D2-RCA-007), rendered lossily on output (ADR-045 P5).
    pub fn user_config_derived(&self, family: &str) -> Vec<Value> {
        self.user_config_derived_raw(family)
            .iter()
            .map(UserConfigDerived::json)
            .collect()
    }

    /// Which proof of the implementation identity held (decision 1 row ① as CR-061 amends it): E1 (`exe` is the
    /// implementation), E2-kernel (exe C''s node, argv[1] the implementation, as the kernel shows them), else E2' (pi
    /// only, [`e2_prime`]). `Err` with what was seen and every E2' clause that does not hold otherwise.
    pub fn proof(
        &self,
        agent: &str,
        implementation: &Path,
        node: &Path,
        gate: &GateFacts,
    ) -> Result<Proof, String> {
        use std::os::unix::ffi::OsStrExt as _;
        let Some(identity) = &self.identity else {
            return Err("no identity sample".to_owned());
        };
        let argv1 = identity
            .field(1)
            .map(|a| PathBuf::from(std::ffi::OsStr::from_bytes(a)));
        let seen = format!("exe {} argv[1] {:?}", identity.exe.display(), argv1);
        if agent != "pi" {
            return if identity.exe == implementation {
                Ok(Proof::E1)
            } else {
                Err(seen)
            };
        }
        if identity.exe == node
            && argv1.and_then(|a| std::fs::canonicalize(a).ok()).as_deref() == Some(implementation)
        {
            return Ok(Proof::E2Kernel);
        }
        e2_prime(
            identity,
            self.expected,
            self.node_env,
            gate,
            implementation,
            node,
        )
        .map(|()| Proof::E2GateRecord)
        .map_err(|clauses| {
            format!(
                "{seen}: not E2-kernel, and E2' does not hold: {}",
                clauses.join("; ")
            )
        })
    }

    /// The identity record the verdict keeps: the proof that held (or none and why), and every input of both proofs.
    pub fn identity_json(
        &self,
        agent: &str,
        implementation: &Path,
        node: &Path,
        gate: &GateFacts,
    ) -> Value {
        let proof = self.proof(agent, implementation, node, gate);
        json!({"proof": proof.as_ref().ok().map(|p| p.as_str()), "not_held": proof.err(),
            "sample": self.identity.as_ref().map(Identity::json),
            "attempts_pid": self.expected.map(|(pid, start)| json!({"pid": pid, "start": start})),
            "node_options_or_node_path": self.node_env, "gate": gate.json()})
    }

    pub fn json(&self) -> Value {
        json!({
            "samples": self.samples,
            "images": self.images.iter().map(|((m, c), (s, _, pids))| json!({"path": m.path.to_string_lossy(), "deleted": m.deleted, "class": c, "sha256": s, "processes": self.processes(pids)}))
                .collect::<Vec<_>>(),
            "k1_seen": self.k1_seen,
            "identity": self.identity.as_ref().map(Identity::json),
            "switches_are_1": self.switches,
            "pi_managed_install_root_in_env": self.managed_root_seen,
            "problems": self.problems,
        })
    }
}

/// The kernel's view of `attempts.pid` at its first K1 exe sample (S2D2-RCA-001): who took it (`watcher`: the
/// exec-time watcher, `sample`: a closure sample), the pid and its start time then, its exe and its whole cmdline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub by: &'static str,
    pub pid: u32,
    pub start: Option<u64>,
    pub exe: PathBuf,
    pub cmdline: Vec<u8>,
}

impl Identity {
    /// `pid`'s cmdline now through [`proc_read`] (P1, P2: the start time `start` checked after it is the identity's),
    /// its exe `exe` as just read, by `reads`: `Ok(None)` when it has gone, a cmdline that cannot be read the problem.
    pub fn read_by(
        reads: &impl Reads,
        pid: u32,
        start: u64,
        exe: PathBuf,
        by: &'static str,
    ) -> Result<Option<Identity>, String> {
        let cmdline = proc_read(reads, pid, start, "cmdline", reads.read(pid, "cmdline"))?;
        Ok(cmdline.map(|cmdline| Identity {
            by,
            pid,
            start: Some(start),
            exe,
            cmdline,
        }))
    }

    /// The cmdline's NUL-separated fields (the kernel ends the last with a NUL).
    fn field(&self, n: usize) -> Option<&[u8]> {
        self.cmdline.split(|b| *b == 0).nth(n)
    }

    /// The facts the verdict keeps of it (no argument past argv[1]): exe, argv[0], argv[1], the cmdline's length and
    /// whether every byte after its first field is NUL.
    pub fn json(&self) -> Value {
        let text = |b: Option<&[u8]>| b.map(|b| String::from_utf8_lossy(b).into_owned());
        let first = self.field(0).map_or(0, <[u8]>::len);
        json!({"by": self.by, "pid": self.pid, "start": self.start, "exe": self.exe.to_string_lossy(),
               "argv0": text(self.field(0)), "argv1": text(self.field(1)), "cmdline_bytes": self.cmdline.len(),
               "nul_after_first_field": self.cmdline.get(first..).is_some_and(|rest| rest.iter().all(|b| *b == 0))})
    }
}

/// The attempt's `gate.jsonl` (the product's gate record, crates/hoh-app/src/gate.rs `Verified::record`, read only)
/// and the driver's own stat of the read-only C' implementation: E2''s gate-record inputs (CR-061).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GateFacts {
    /// Every line of the file, parsed (`None` for a line that is no JSON object).
    pub records: Vec<Option<Value>>,
    /// Why the file could not be read, if it could not.
    pub unreadable: Option<String>,
    /// `(dev, ino, ctime_sec, ctime_nsec)` of `<C'>/<implementation_relpath>` as the driver stats it.
    pub stamp: Option<(u64, u64, i64, i64)>,
}

impl GateFacts {
    /// Read `gate` (the attempt's `gate.jsonl`) and stat `implementation`.
    pub fn read(gate: &Path, implementation: &Path) -> GateFacts {
        use std::os::unix::fs::MetadataExt as _;
        let (records, unreadable) = match std::fs::read(gate) {
            Ok(bytes) => (
                bytes
                    .split(|b| *b == b'\n')
                    .filter(|line| !line.is_empty())
                    .map(|line| {
                        serde_json::from_slice::<Value>(line)
                            .ok()
                            .filter(Value::is_object)
                    })
                    .collect(),
                None,
            ),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        let stamp = std::fs::metadata(implementation)
            .ok()
            .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()));
        GateFacts {
            records,
            unreadable,
            stamp,
        }
    }

    /// The gate verified `implementation` under `plan` and exec'd nothing else: exactly one `verified` record, with
    /// that plan and `implementation.path`, its dev/ino/ctime the driver's own stat, no `exec_failed` record, every
    /// line a record. Otherwise every clause that does not hold.
    pub fn verified(&self, plan: &str, implementation: &Path) -> Result<(), Vec<String>> {
        let mut out = Vec::new();
        if let Some(why) = &self.unreadable {
            out.push(format!("gate.jsonl unreadable: {why}"));
        }
        if self.records.iter().any(Option::is_none) {
            out.push("gate.jsonl has a line that is no record".to_owned());
        }
        let outcome = |r: &Value, o: &str| r["outcome"] == o;
        let verified: Vec<&Value> = self
            .records
            .iter()
            .flatten()
            .filter(|r| outcome(r, "verified"))
            .collect();
        if self
            .records
            .iter()
            .flatten()
            .any(|r| outcome(r, "exec_failed"))
        {
            out.push("gate.jsonl has an exec_failed record".to_owned());
        }
        match verified.as_slice() {
            [record] => {
                if record["plan"] != plan {
                    out.push(format!(
                        "the verified record's plan is {} (not {plan})",
                        record["plan"]
                    ));
                }
                use std::os::unix::ffi::OsStrExt as _;
                let implementation_record = &record["implementation"];
                if implementation_record["path"].as_str().map(str::as_bytes)
                    != Some(implementation.as_os_str().as_bytes())
                {
                    out.push(format!(
                        "the verified record's implementation.path is {} (not {})",
                        implementation_record["path"],
                        implementation.display()
                    ));
                }
                let recorded = (
                    implementation_record["dev"].as_u64(),
                    implementation_record["ino"].as_u64(),
                    implementation_record["ctime_sec"].as_i64(),
                    implementation_record["ctime_nsec"].as_i64(),
                );
                match self.stamp {
                    Some((dev, ino, sec, nsec)) if recorded == (Some(dev), Some(ino), Some(sec), Some(nsec)) => {}
                    stamp => out.push(format!(
                        "the verified record's dev/ino/ctime {recorded:?} are not the driver's stat {stamp:?}"
                    )),
                }
            }
            many => out.push(format!(
                "gate.jsonl has {} verified records (not exactly one)",
                many.len()
            )),
        }
        if out.is_empty() { Ok(()) } else { Err(out) }
    }

    pub fn json(&self) -> Value {
        json!({"records": self.records, "unreadable": self.unreadable,
               "driver_stat": self.stamp.map(|(dev, ino, sec, nsec)| json!({"dev": dev, "ino": ino, "ctime_sec": sec, "ctime_nsec": nsec}))})
    }
}

/// Which proof of the implementation identity held (decision 1 row ① as CR-061 amends it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    /// `/proc/<pid>/exe` == `<C'>/<implementation_relpath>`.
    E1,
    /// The kernel's own: exe == `<C'>/<node.relpath>` and argv[1] == `<C'>/<implementation_relpath>`.
    E2Kernel,
    /// E2': the rewritten title of a kernel-checked node, the gate's verified E2 record cross-checked against the C'
    /// file's stamp, no NODE_OPTIONS/NODE_PATH (owner decision 1, 2026-12-11).
    E2GateRecord,
}

impl Proof {
    pub fn as_str(self) -> &'static str {
        match self {
            Proof::E1 => "E1",
            Proof::E2Kernel => "E2-kernel",
            Proof::E2GateRecord => "E2-gate-record",
        }
    }
}

/// The inputs of E2' besides the gate's: the identity sample, `attempts.pid` and its start time when the driver first
/// saw it, and whether NODE_OPTIONS or NODE_PATH was among the names of the root's environment at a K1 sample (`None`:
/// never read).
pub fn e2_prime(
    identity: &Identity,
    expected: Option<(u32, u64)>,
    node_env: Option<bool>,
    gate: &GateFacts,
    implementation: &Path,
    node: &Path,
) -> Result<(), Vec<String>> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut out = Vec::new();
    match expected {
        None => out.push("attempts.pid is not known".to_owned()),
        Some((pid, start)) => {
            if identity.pid != pid {
                out.push(format!(
                    "the sample's pid {} is not attempts.pid {pid}",
                    identity.pid
                ));
            }
            if identity.start != Some(start) {
                out.push(format!(
                    "the sample's start time {:?} is not {start}, attempts.pid's when the driver first saw it",
                    identity.start
                ));
            }
        }
    }
    if identity.exe != node {
        out.push(format!(
            "exe {} is not {}",
            identity.exe.display(),
            node.display()
        ));
    }
    // The title rewrite's shape: a non-empty first field, then NUL bytes only, over at least the original
    // [node, implementation] area (Pi 1.8.0's process.title zero-fills the whole argument area).
    let first = identity.cmdline.iter().position(|b| *b == 0);
    let least =
        node.as_os_str().as_bytes().len() + 1 + implementation.as_os_str().as_bytes().len() + 1;
    if first.is_none_or(|at| at == 0) {
        out.push("the cmdline's first field is empty".to_owned());
    }
    if first.is_some_and(|at| identity.cmdline[at..].iter().any(|b| *b != 0)) {
        out.push("the cmdline has a byte other than NUL after its first field".to_owned());
    }
    if identity.cmdline.len() < least {
        out.push(format!(
            "the cmdline has {} bytes, fewer than the {least} of [node, implementation]",
            identity.cmdline.len()
        ));
    }
    if let Err(gate) = gate.verified("E2", implementation) {
        out.extend(gate);
    }
    match node_env {
        Some(false) => {}
        Some(true) => out.push("NODE_OPTIONS or NODE_PATH is in the root's environment".to_owned()),
        None => out.push("the root's environment names were never read at a K1 sample".to_owned()),
    }
    if out.is_empty() { Ok(()) } else { Err(out) }
}

/// One attempt's observer (S2D2-RCA-001, -008): a thread that, from the moment `attempts.pid` is known, reads the
/// root's exe every [`EXEC_POLL`] until its first K1 exe (taking the identity there, with the cmdline as the kernel
/// shows it then) and samples the observation set every [`CLOSURE_EVERY`], until it is stopped or the root (pid and
/// start time) is gone. No ptrace, no signal: reads of `/proc` only. Its limit (ADR-045 decision 1): a process that
/// starts and ends between two samples is not seen; a PASS of the closure is "no escape observed".
#[derive(Debug)]
pub struct Watcher {
    stop: Arc<AtomicBool>,
    /// Set by the thread as its last act (S2D1-R-103: its end is observable, a stop or the root's end is bounded).
    ended: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<Observation>>,
}

impl Watcher {
    /// Start watching `root` (`attempts.pid`, started at `start`) of a turn of `agent`, whose exec's complete argument
    /// area holds at least `area` bytes ([`argument_area`]).
    pub fn start(
        root: u32,
        start: u64,
        agent: &str,
        classes: &Classes,
        gate: &Path,
        area: Option<usize>,
    ) -> Watcher {
        Watcher::start_by(Procfs, root, start, agent, classes, gate, area)
    }

    /// [`Watcher::start`] by `reads`.
    pub fn start_by(
        reads: impl Reads + Send + 'static,
        root: u32,
        start: u64,
        agent: &str,
        classes: &Classes,
        gate: &Path,
        area: Option<usize>,
    ) -> Watcher {
        let stop = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let (flag, done, agent, classes, gate) = (
            stop.clone(),
            ended.clone(),
            agent.to_owned(),
            classes.clone(),
            gate.to_owned(),
        );
        let handle = std::thread::spawn(move || {
            let mut o = Observation {
                expected: Some((root, start)),
                exec_time: true,
                area,
                ..Observation::default()
            };
            let mut next = Instant::now();
            while !flag.load(Ordering::SeqCst) {
                // A root whose stat cannot be read ends the watch with that problem, never as if it had ended.
                match alive_by(&reads, root, start) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(problem) => {
                        o.problem(problem);
                        break;
                    }
                }
                if !o.k1_seen {
                    o.exec_poll_by(&reads, root, &agent, &classes, &gate);
                }
                if Instant::now() >= next {
                    o.sample_by(&reads, root, &agent, &classes, &gate);
                    next = Instant::now() + CLOSURE_EVERY;
                }
                std::thread::sleep(if o.k1_seen { CLOSURE_EVERY } else { EXEC_POLL });
            }
            done.store(true, Ordering::SeqCst);
            o
        });
        Watcher {
            stop,
            ended,
            handle: Some(handle),
        }
    }

    /// The flag the thread sets as its last act: whether it has ended (it outlives a dropped watcher).
    pub fn ended(&self) -> Arc<AtomicBool> {
        self.ended.clone()
    }

    /// Ask the thread to stop after its current read.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Stop the thread and take its observation (a panicked thread is a problem of the observation).
    pub fn join(mut self) -> Observation {
        self.stop();
        match self.handle.take().map(std::thread::JoinHandle::join) {
            Some(Ok(o)) => o,
            _ => Observation {
                problems: vec!["process_observation: the watcher thread panicked".to_owned()],
                ..Observation::default()
            },
        }
    }
}

impl Drop for Watcher {
    /// A watcher dropped unjoined (an error path) stops its thread.
    fn drop(&mut self) {
        self.stop();
    }
}

/// The attempt's gate record (the product's `gate.jsonl` in its log directory, crates/hoh-app/src/host/product.rs).
pub fn gate_record(project: &Path, attempt: &str) -> PathBuf {
    hoh_core::layout::attempt_logs(project, attempt).join("gate.jsonl")
}

/// `observations.processes.user_config_derived`: row ④'s records of every `(attempt, family, observation)`, per family.
pub fn user_config_derived_by_family(observed: &[(&str, &str, &Observation)]) -> Value {
    merge_user_config_derived(observed.iter().flat_map(|(attempt, family, o)| {
        o.user_config_derived_raw(family)
            .into_iter()
            .map(|row| ((*attempt).to_owned(), row))
    }))
}

/// Row ④'s `(attempt, record)`s merged per family: one record per `(family, raw path bytes, sha256)` (CR-061,
/// LOW22-R-100, DC-LOW21-OWN-FRAME O1), its processes from every attempt, each naming its attempt (S2D2-RCA-007).
/// Paths are rendered lossily only when writing output JSON (ADR-045 P5).
pub fn merge_user_config_derived(
    rows: impl IntoIterator<Item = (String, UserConfigDerived)>,
) -> Value {
    use std::os::unix::ffi::OsStrExt as _;
    let mut merged: BTreeMap<(String, Vec<u8>, String), UserConfigDerived> = BTreeMap::new();
    for (attempt, mut row) in rows {
        // Hash failures have no digest. Keep the full error against the attempt that
        // saw it, without grouping by a rendered path or an OS error message.
        let error = row
            .sha256
            .starts_with("unreadable: ")
            .then(|| std::mem::replace(&mut row.sha256, "unreadable".to_owned()));
        let processes: Vec<Value> = row
            .processes
            .into_iter()
            .map(|mut p| {
                p["attempt"] = json!(attempt);
                if let Some(why) = &error {
                    p["hash_error"] = json!(why);
                }
                p
            })
            .collect();
        let key = (
            row.family.clone(),
            row.path.as_os_str().as_bytes().to_vec(),
            row.sha256.clone(),
        );
        match merged.get_mut(&key) {
            Some(kept) => kept.processes.extend(processes),
            None => {
                row.processes = processes;
                merged.insert(key, row);
            }
        }
    }
    let mut out = serde_json::Map::new();
    for ((family, _, _), row) in merged {
        if let Some(rows) = out
            .entry(family)
            .or_insert_with(|| json!([]))
            .as_array_mut()
        {
            rows.push(row.json());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn pk4b_row(attempt: &str, sha: &str) -> (String, UserConfigDerived) {
        (
            attempt.into(),
            UserConfigDerived {
                family: "pi".into(),
                path: PathBuf::from("/example/image"),
                deleted: false,
                sha256: sha.into(),
                config_dir: None,
                processes: vec![json!({"pid":7})],
            },
        )
    }

    #[test]
    fn pk4b_digest_groups_a_b_a_across_attempts() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let rows =
            merge_user_config_derived([pk4b_row("1", &a), pk4b_row("2", &b), pk4b_row("3", &a)]);
        let rows = rows["pi"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "two distinct digests");
        for (sha, attempts) in [(a, vec!["1", "3"]), (b, vec!["2"])] {
            let row = rows.iter().find(|r| r["sha256"] == sha).unwrap();
            assert_eq!(
                row["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p["attempt"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                attempts
            );
        }
    }

    #[test]
    fn pk4b_hash_errors_are_evidence_not_digests() {
        let a = "unreadable: missing";
        let b = "unreadable: not regular";
        let mut deleted = pk4b_row("4", "deleted: not hashed");
        deleted.1.deleted = true;
        let rows = merge_user_config_derived([
            pk4b_row("1", a),
            pk4b_row("2", b),
            pk4b_row("3", &"a".repeat(64)),
            deleted,
        ]);
        let rows = rows["pi"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "one unreadable, one digest, one deleted");
        let row = rows
            .iter()
            .find(|r| r["processes"].as_array().unwrap().len() == 2)
            .unwrap();
        for (p, reason) in row["processes"].as_array().unwrap().iter().zip([a, b]) {
            assert_eq!(p["hash_error"], reason);
        }
    }

    /// A `/proc` seam whose `stat` and `environ` are the bytes given (FLAKE-77's X audit).
    struct FixedProc {
        stat: Vec<u8>,
        environ: Vec<u8>,
    }

    impl Reads for FixedProc {
        fn pids(&self) -> Result<Vec<u32>, String> {
            Ok(vec![7])
        }

        fn read(&self, _pid: u32, file: &str) -> io::Result<Vec<u8>> {
            Ok(match file {
                "stat" => self.stat.clone(),
                "environ" => self.environ.clone(),
                _ => Vec::new(),
            })
        }

        fn link(&self, _pid: u32, _link: &str) -> io::Result<PathBuf> {
            Err(io::Error::new(io::ErrorKind::NotFound, "no link"))
        }
    }

    /// State `X` (EXIT_DEAD) is gone, the same as `Z`: not alive, and an empty environ is not an
    /// error. `alive_by` / `environ_by` currently treat only `Z` as dead.
    #[test]
    fn flake75_exit_dead_is_not_alive_and_an_empty_environ_is_gone() {
        // After ") ": state, ppid, pgrp, session, tty, tpgid, flags, 12 more, starttime (index 19).
        // 20 fields after ") ": index 6 is flags 0, index 19 is starttime 7.
        let stat = b"7 (cmd) X 1 0 0 0 -1 0 0 0 0 0 0 0 0 0 0 0 0 0 7\n".to_vec();
        let reads = FixedProc {
            stat,
            environ: Vec::new(),
        };
        let alive = alive_by(&reads, 7, 7);
        let env = environ_by(&reads, 7, 7);
        assert_eq!(
            (
                alive.as_ref().ok().copied(),
                env.as_ref().ok().map(|value| value.is_none()),
            ),
            (Some(false), Some(true)),
            "state X is exit-dead like Z: alive={alive:?} environ={env:?}"
        );
    }

    /// S2D2-RCA-010: a deleted image is recorded as deleted, never hashed at whatever its path holds now.
    #[test]
    fn s2d1_010_a_deleted_image_is_not_hashed_at_its_paths_current_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib now.so");
        std::fs::write(&file, b"the file at the path now").unwrap();
        let now = image_sha256(&Mapped::new(&file, false));
        let gone = image_sha256(&Mapped::new(&file, true));
        assert_eq!(now.len(), 64, "{now}");
        assert_eq!(gone, "deleted: not hashed");
    }

    /// Owner decision 2 (CR-061; S2D2-RCA-005): a sample classes a real anonymous executable mapping
    /// (`/memfd:<name> (deleted)`) by the process that maps it: inside a K1 process FAIL, inside a K2 one K2.
    #[test]
    fn s2d1_005_a_sample_classes_a_memfd_mapping_by_its_owning_process() {
        use std::io::{BufRead as _, BufReader};
        let script = "import os, mmap, sys\n\
                      fd = os.memfd_create('s2d1-005')\n\
                      os.write(fd, bytes(4096))\n\
                      m = mmap.mmap(fd, 4096, prot=mmap.PROT_READ | mmap.PROT_EXEC)\n\
                      print('ready', flush=True)\n\
                      sys.stdin.read()\n";
        let mut child = std::process::Command::new("/usr/bin/python3")
            .args(["-I", "-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        let classes = |snapshot: &str| Classes {
            snapshot: PathBuf::from(snapshot),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        let gate = Path::new("/nonexistent-gate");
        // python3 under the "snapshot" (/usr): a K1 process.
        let mut k1 = Observation::default();
        k1.sample(child.id(), "codex", &classes("/usr"), gate);
        // python3 a system binary: a K2 process.
        let mut k2 = Observation::default();
        k2.sample(child.id(), "codex", &classes("/nonexistent-snapshot"), gate);
        drop(child.stdin.take());
        child.wait().unwrap();
        let memfd = |o: &Observation| -> Vec<String> {
            o.problems(
                "codex",
                Path::new("/usr"),
                Path::new("/x"),
                Path::new("/y"),
                &GateFacts::default(),
            )
            .into_iter()
            .filter(|p| p.contains("/memfd:s2d1-005"))
            .collect()
        };
        let in_k1 = memfd(&k1);
        assert!(
            in_k1.len() == 1
                && in_k1[0].starts_with("exe_unclassified: /memfd:s2d1-005 (deleted)")
                && in_k1[0].contains("inside a K1 process"),
            "{in_k1:?}"
        );
        assert_eq!(memfd(&k2), Vec::<String>::new());
    }

    /// A perl that forks a child which execs perl again under the argv[0] `s2d1-007-child`; `ready` once the child
    /// runs. Both end when the test closes their stdin.
    fn s2d1_007_tree() -> (std::process::Child, u32) {
        use std::io::{BufRead as _, BufReader};
        let script = r#"$| = 1; my $p = fork; die "fork" unless defined $p;
            if ($p == 0) { exec { "/usr/bin/perl" } "s2d1-007-child", "-e", q{$| = 1; print "ready $$\n"; <STDIN>}; die "exec" }
            waitpid($p, 0)"#;
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let grandchild = ready
            .trim()
            .strip_prefix("ready ")
            .unwrap()
            .parse()
            .unwrap();
        (child, grandchild)
    }

    /// Row ④ (S2D2-RCA-007): `/usr/bin/perl` is K4a here (the config directory stands at `/usr/bin`).
    fn s2d1_007_classes() -> Classes {
        Classes {
            snapshot: PathBuf::from("/nonexistent-snapshot"),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/usr/bin"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        }
    }

    fn s2d1_007_observed(samples: usize) -> (Observation, u32, u32) {
        let (mut child, grandchild) = s2d1_007_tree();
        let mut o = Observation::default();
        for _ in 0..samples {
            o.sample(
                child.id(),
                "pi",
                &s2d1_007_classes(),
                Path::new("/nonexistent-gate"),
            );
        }
        let root = child.id();
        drop(child.stdin.take());
        child.wait().unwrap();
        (o, root, grandchild)
    }

    /// S2D2-RCA-007: one K4a row per (family, path, sha256) however many samples saw it, with its sha256, its config
    /// directory and every process it ran in (pid, ppid, argv[0], the chain up to `attempts.pid`); and every classified
    /// image of the observation carries the same process facts.
    #[test]
    fn s2d1_007_k4a_is_one_row_per_path_and_sha256_with_its_processes() {
        let (o, root, grandchild) = s2d1_007_observed(3);
        let rows = o.user_config_derived("pi");
        assert_eq!(rows.len(), 1, "{rows:#?}");
        let row = &rows[0];
        assert_eq!(row["family"], "pi", "{row:#}");
        assert_eq!(row["path"], "/usr/bin/perl", "{row:#}");
        assert_eq!(row["deleted"], false, "{row:#}");
        assert_eq!(row["config_dir"], "/usr/bin", "{row:#}");
        assert_eq!(
            row["sha256"],
            json!(sha256_file(Path::new("/usr/bin/perl"))),
            "{row:#}"
        );
        let processes = row["processes"].as_array().cloned().unwrap_or_default();
        let of = |pid: u32| {
            processes
                .iter()
                .find(|p| p["pid"] == pid)
                .cloned()
                .unwrap_or(Value::Null)
        };
        assert_eq!(processes.len(), 2, "{row:#}");
        assert_eq!(of(root)["chain"], json!([root]), "{row:#}");
        assert_eq!(of(root)["argv0"], json!(["/usr/bin/perl"]), "{row:#}");
        assert_eq!(of(grandchild)["ppid"], json!(root), "{row:#}");
        assert_eq!(
            of(grandchild)["chain"],
            json!([grandchild, root]),
            "{row:#}"
        );
        assert_eq!(
            of(grandchild)["argv0"],
            json!(["s2d1-007-child"]),
            "{row:#}"
        );
        // Every classified image (libc, K2, included) names its processes with the same facts.
        let images = o.json()["images"].as_array().cloned().unwrap_or_default();
        assert!(images.len() > 1, "{images:#?}");
        for image in &images {
            let processes = image["processes"].as_array().cloned().unwrap_or_default();
            assert!(
                !processes.is_empty()
                    && processes.iter().all(|p| p["pid"].is_u64()
                        && p["ppid"].is_u64()
                        && p["argv0"].as_array().is_some_and(|a| !a.is_empty())
                        && p["chain"]
                            .as_array()
                            .is_some_and(|c| c.last() == Some(&json!(root)))),
                "{image:#}"
            );
        }
        // Row ④'s records are no longer part of each turn's observation.
        assert!(o.json().get("user_config_derived").is_none());
    }

    /// S2D2-RCA-007: `observations.processes.user_config_derived` is per family, one row per (path, sha256) across the
    /// family's attempts, each process naming its attempt.
    #[test]
    fn s2d1_007_user_config_derived_is_per_family_across_attempts() {
        let (first, root1, _) = s2d1_007_observed(2);
        let (second, root2, _) = s2d1_007_observed(1);
        let all = user_config_derived_by_family(&[
            ("a-1", "pi", &first),
            ("a-2", "pi", &second),
            ("a-3", "claude", &first),
        ]);
        let pi = all["pi"].as_array().cloned().unwrap_or_default();
        assert_eq!(pi.len(), 1, "{all:#}");
        let processes = pi[0]["processes"].as_array().cloned().unwrap_or_default();
        assert_eq!(processes.len(), 4, "{all:#}");
        assert!(
            processes
                .iter()
                .any(|p| p["attempt"] == "a-1" && p["pid"] == root1),
            "{all:#}"
        );
        assert!(
            processes
                .iter()
                .any(|p| p["attempt"] == "a-2" && p["pid"] == root2),
            "{all:#}"
        );
        let claude = all["claude"].as_array().cloned().unwrap_or_default();
        assert_eq!(claude.len(), 1, "{all:#}");
        assert_eq!(claude[0]["family"], "claude", "{all:#}");
        assert_eq!(
            all.as_object().map(serde_json::Map::len),
            Some(2),
            "{all:#}"
        );
    }

    /// A perl (`attempts.pid`) whose child forks a grandchild that execs perl under the argv[0] `s2d1-202-leaf`: root ->
    /// mid -> leaf, `(root, mid, leaf)`; the leaf answers `ready <leaf> <mid>` once it runs. All end when the test closes
    /// the root's stdin (the leaf reads it; the mid waits for the leaf, the root for the mid).
    fn s2d1_fix1_202_tree() -> (std::process::Child, u32, u32, u32) {
        use std::io::{BufRead as _, BufReader};
        let script = r#"$| = 1; my $mid = fork; die "fork" unless defined $mid;
            if ($mid == 0) {
                my $leaf = fork; die "fork" unless defined $leaf;
                if ($leaf == 0) { exec { "/usr/bin/perl" } "s2d1-202-leaf", "-e", q{$| = 1; print "ready $$ ", getppid(), "\n"; <STDIN>}; die "exec" }
                waitpid($leaf, 0); exit 0
            }
            waitpid($mid, 0)"#;
        let mut root = std::process::Command::new("/usr/bin/perl")
            .args(["-e", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(root.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let pids: Vec<u32> = ready
            .split_whitespace()
            .skip(1)
            .map(|p| p.parse().unwrap())
            .collect();
        assert_eq!(
            (ready.starts_with("ready "), pids.len()),
            (true, 2),
            "{ready:?}"
        );
        let id = root.id();
        (root, id, pids[1], pids[0])
    }

    /// S2D1-R-202 (RM-B4: a chain of one step survived the one-hop tree): in a real two-hop tree every process's chain
    /// is whole, from the process up to `attempts.pid`, in the observation and in row ④'s records.
    #[test]
    fn s2d1_fix1_202_a_two_hop_descendants_chain_goes_up_to_the_root() {
        let (mut child, root, mid, leaf) = s2d1_fix1_202_tree();
        let mut o = Observation::default();
        o.sample(
            root,
            "pi",
            &s2d1_007_classes(),
            Path::new("/nonexistent-gate"),
        );
        drop(child.stdin.take());
        child.wait().unwrap();
        let chain_of = |pid: u32| o.procs.get(&pid).map(|p| p.chain.clone());
        assert_eq!(chain_of(leaf), Some(vec![leaf, mid, root]), "{:?}", o.procs);
        assert_eq!(chain_of(mid), Some(vec![mid, root]), "{:?}", o.procs);
        assert_eq!(chain_of(root), Some(vec![root]), "{:?}", o.procs);
        assert_eq!(o.procs.get(&leaf).map(|p| p.ppid), Some(mid));
        assert!(o.problems.is_empty(), "{:?}", o.problems);
        let rows = o.user_config_derived("pi");
        let leaf_row = rows
            .iter()
            .flat_map(|r| r["processes"].as_array().cloned().unwrap_or_default())
            .find(|p| p["pid"] == leaf);
        assert_eq!(
            leaf_row.map(|p| p["chain"].clone()),
            Some(json!([leaf, mid, root])),
            "{rows:#?}"
        );
    }

    /// S2D1-R-202: a derivation chain that does not end at `attempts.pid` (a parent missing from the scan, or a loop) is
    /// no chain: `Err` with the part found (the sample records it as a problem), never taken as a whole chain.
    #[test]
    fn s2d1_fix1_202_a_chain_that_does_not_end_at_the_root_is_a_problem() {
        let parents = |pairs: &[(u32, u32)]| pairs.iter().copied().collect::<BTreeMap<u32, u32>>();
        assert_eq!(
            chain(&parents(&[(30, 20), (20, 10), (10, 1)]), 10, 30),
            Ok(vec![30, 20, 10])
        );
        assert_eq!(chain(&parents(&[(10, 1)]), 10, 10), Ok(vec![10]));
        assert_eq!(chain(&parents(&[(30, 20)]), 10, 30), Err(vec![30, 20]));
        assert_eq!(
            chain(&parents(&[(30, 20), (20, 30)]), 10, 30),
            Err(vec![30, 20])
        );
        assert_eq!(chain(&parents(&[]), 10, 30), Err(vec![30]));
    }

    /// A python3 that maps, executable, a memfd named `s2d1-200-bad<0xff>name` (no UTF-8), a memfd named
    /// `s2d1-200-good` and the file `lib` (whose name is no UTF-8); `ready` once mapped. It ends when the test closes
    /// its stdin.
    fn s2d1_fix1_200_mapper(lib: &Path) -> std::process::Child {
        use std::io::{BufRead as _, BufReader};
        let script = "import os, mmap, sys\n\
                      a = os.memfd_create(b's2d1-200-bad\\xffname'); os.write(a, bytes(4096))\n\
                      b = os.memfd_create(b's2d1-200-good'); os.write(b, bytes(4096))\n\
                      f = open(sys.argv[1], 'rb')\n\
                      m = [mmap.mmap(fd, 4096, prot=mmap.PROT_READ | mmap.PROT_EXEC) for fd in (a, b, f.fileno())]\n\
                      print('ready', flush=True)\n\
                      sys.stdin.read()\n";
        let mut child = std::process::Command::new("/usr/bin/python3")
            .args(["-I", "-c", script])
            .arg(lib)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        child
    }

    /// One sample of the mapper (python3 a K1 process when `snapshot` is `/usr`, else a K2 one), its observation and
    /// the realpath of `lib`.
    fn s2d1_fix1_200_sampled(snapshot: &str) -> (Observation, u32, PathBuf) {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let lib = std::fs::canonicalize(dir.path())
            .unwrap()
            .join(std::ffi::OsStr::from_bytes(b"lib-\xff.so"));
        std::fs::write(&lib, vec![0u8; 4096]).unwrap();
        let mut child = s2d1_fix1_200_mapper(&lib);
        let classes = Classes {
            snapshot: PathBuf::from(snapshot),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        let mut o = Observation::default();
        o.sample(
            child.id(),
            "codex",
            &classes,
            Path::new("/nonexistent-gate"),
        );
        let pid = child.id();
        drop(child.stdin.take());
        child.wait().unwrap();
        (o, pid, lib)
    }

    fn s2d1_fix1_200_problems(o: &Observation) -> Vec<String> {
        o.problems(
            "codex",
            Path::new("/usr"),
            Path::new("/x"),
            Path::new("/y"),
            &GateFacts::default(),
        )
    }

    /// S2D1-R-200 (the reviewer's probe F2 as a test): a memfd whose name is no UTF-8 inside a K1 process is FAIL like
    /// any anonymous code there, and it does not hide the process's other executable mappings.
    #[test]
    fn s2d1_fix1_200_a_memfd_named_in_no_utf8_inside_a_k1_process_is_fail() {
        use std::os::unix::ffi::OsStrExt as _;
        let (o, pid, _) = s2d1_fix1_200_sampled("/usr");
        let memfd: Vec<String> = s2d1_fix1_200_problems(&o)
            .into_iter()
            .filter(|p| p.contains("/memfd:s2d1-200-"))
            .collect();
        assert_eq!(memfd.len(), 2, "{memfd:?}");
        for name in [
            "/memfd:s2d1-200-bad\u{FFFD}name (deleted)",
            "/memfd:s2d1-200-good (deleted)",
        ] {
            assert!(
                memfd.iter().any(|p| p
                    .starts_with(&format!("exe_unclassified: {name} in [{pid}]"))
                    && p.contains("inside a K1 process")),
                "{name}: {memfd:?}"
            );
        }
        // The image is the kernel's bytes, not a lossy copy.
        assert!(
            o.images.keys().any(|(m, _)| m.deleted
                && m.path.as_os_str().as_bytes() == b"/memfd:s2d1-200-bad\xffname"),
            "{:?}",
            o.images.keys()
        );
    }

    /// S2D1-R-200 (the reviewer's probe F2 as a test): a mapped file whose path is no UTF-8 is classified by that path
    /// (here K4b: a temporary directory), named by its bytes.
    #[test]
    fn s2d1_fix1_200_a_mapped_path_in_no_utf8_is_classified() {
        let (o, pid, lib) = s2d1_fix1_200_sampled("/nonexistent-snapshot");
        assert!(
            o.images
                .contains_key(&(Mapped::new(&lib, false), "K4b".to_owned())),
            "{:?}",
            o.images.keys()
        );
        let problems = s2d1_fix1_200_problems(&o);
        let named = format!("exe_unclassified: {} in [{pid}] (K4b)", lib.display());
        assert!(problems.contains(&named), "{named}: {problems:?}");
        // python3 is K2 here, so its memfds take its class: no problem of theirs.
        assert!(
            !problems.iter().any(|p| p.contains("/memfd:s2d1-200-")),
            "{problems:?}"
        );
    }

    /// S2D1-R-200: a failed read of a process's maps is a problem of the observation unless the process has gone (its
    /// maps went with it); never a silent skip. Fix round 2 (S2D1-R-401): a pid with no stat after the error is no proof
    /// that the error was the process's end.
    #[test]
    fn s2d1_fix1_200_a_maps_read_error_is_a_problem_unless_the_process_has_gone() {
        use std::io::{Error, ErrorKind};
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        let denied = maps_read(
            &Procfs,
            me,
            start,
            Err(Error::from(ErrorKind::PermissionDenied)),
        );
        assert!(
            denied
                .as_ref()
                .is_err_and(|p| p.starts_with("process_observation: ")
                    && p.contains(&format!("/proc/{me}/maps"))),
            "{denied:?}"
        );
        assert!(maps_read(&Procfs, me, start, Err(Error::other("a read cut short"))).is_err());
        // The process gone: its /proc entry (ENOENT) or the process (ESRCH).
        assert_eq!(
            maps_read(&Procfs, me, start, Err(Error::from(ErrorKind::NotFound))),
            Ok(None)
        );
        assert_eq!(
            maps_read(&Procfs, me, start, Err(Error::from_raw_os_error(3))),
            Ok(None)
        );
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = ended.id();
        let gone_start = stat_read(gone).unwrap().unwrap().start;
        ended.wait().unwrap();
        // Fix round 2 (S2D1-R-401): EACCES of a pid that has no stat afterwards stays a problem (was `Ok(None)`).
        assert!(
            maps_read(
                &Procfs,
                gone,
                gone_start,
                Err(Error::from(ErrorKind::PermissionDenied))
            )
            .is_err()
        );
        assert_eq!(
            maps_read(&Procfs, me, start, Ok(b"x".to_vec())),
            Ok(Some(b"x".to_vec()))
        );
    }

    /// The E2' inputs of the RCA's Pi turn that hold (S2D2-RCA-001): the title-rewritten cmdline of `attempts.pid` (its
    /// start time unchanged, its exe C''s node), one verified E2 record of `<C'>/<implementation_relpath>` whose stamp is
    /// the driver's own, no NODE_OPTIONS/NODE_PATH.
    struct E2Case {
        identity: Identity,
        expected: Option<(u32, u64)>,
        node_env: Option<bool>,
        gate: GateFacts,
    }

    const NODE: &str = "/s/snap-1/node/bin/node";
    const IMPL: &str = "/s/snap-1/pi/releases/1.8.0/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js";

    fn rewritten(len: usize) -> Vec<u8> {
        let mut cmdline = b"pi".to_vec();
        cmdline.resize(len, 0);
        cmdline
    }

    fn e2_case() -> E2Case {
        let record = json!({"outcome": "verified", "plan": "E2", "implementation": {"path": IMPL, "dev": 2050,
            "ino": 1542388, "ctime_sec": 1796489170, "ctime_nsec": 595708683}});
        E2Case {
            identity: Identity {
                by: "sample",
                pid: 3068301,
                start: Some(777),
                exe: PathBuf::from(NODE),
                // [node, cli.js, --mode, rpc] zero-filled after "pi" by process.title.
                cmdline: rewritten(NODE.len() + 1 + IMPL.len() + 1 + 11),
            },
            expected: Some((3068301, 777)),
            node_env: Some(false),
            gate: GateFacts {
                records: vec![Some(record)],
                unreadable: None,
                stamp: Some((2050, 1542388, 1796489170, 595708683)),
            },
        }
    }

    fn e2(case: &E2Case) -> Result<(), Vec<String>> {
        e2_prime(
            &case.identity,
            case.expected,
            case.node_env,
            &case.gate,
            Path::new(IMPL),
            Path::new(NODE),
        )
    }

    /// The clause `needle` names fails, alone.
    fn fails_alone(case: &E2Case, needle: &str) {
        match e2(case) {
            Err(clauses) => {
                assert_eq!(clauses.len(), 1, "{clauses:?}");
                assert!(clauses[0].contains(needle), "{needle}: {clauses:?}");
            }
            Ok(()) => panic!("E2' held without its clause {needle:?}"),
        }
    }

    #[test]
    fn s2d1_001_e2_prime_holds_on_the_rcas_pi_turn() {
        assert_eq!(e2(&e2_case()), Ok(()));
        // The shortest rewritten area that can hold [node, implementation].
        let mut case = e2_case();
        case.identity.cmdline = rewritten(NODE.len() + 1 + IMPL.len() + 1);
        assert_eq!(e2(&case), Ok(()));
    }

    #[test]
    fn s2d1_001_e2_prime_needs_attempts_pid() {
        let mut case = e2_case();
        case.identity.pid = 3068302;
        fails_alone(&case, "attempts.pid");
        let mut case = e2_case();
        case.expected = None;
        fails_alone(&case, "attempts.pid");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_an_unchanged_start_time() {
        let mut case = e2_case();
        case.identity.start = Some(778);
        fails_alone(&case, "start time");
        let mut case = e2_case();
        case.identity.start = None;
        fails_alone(&case, "start time");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_the_snapshots_node_as_exe() {
        let mut case = e2_case();
        case.identity.exe = PathBuf::from("/h/.nvm/versions/node/v26/bin/node");
        fails_alone(&case, "exe");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_a_non_empty_first_field() {
        let mut case = e2_case();
        case.identity.cmdline[..2].copy_from_slice(b"\0\0");
        fails_alone(&case, "first field is empty");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_only_nul_after_the_first_field() {
        let mut case = e2_case();
        let last = case.identity.cmdline.len() - 2;
        case.identity.cmdline[last] = b'x';
        fails_alone(&case, "other than NUL");
        // An unrewritten cmdline with another script is not the rewrite shape either.
        let mut case = e2_case();
        case.identity.cmdline = [NODE, "/tmp/other.js", "--mode", "rpc"]
            .join("\0")
            .into_bytes();
        case.identity
            .cmdline
            .resize(NODE.len() + 1 + IMPL.len() + 1, 0);
        case.identity.cmdline.push(0);
        assert!(e2(&case).is_err_and(|c| c.iter().any(|c| c.contains("other than NUL"))));
    }

    #[test]
    fn s2d1_001_e2_prime_needs_room_for_node_and_the_implementation() {
        let mut case = e2_case();
        case.identity.cmdline = rewritten(NODE.len() + 1 + IMPL.len());
        fails_alone(&case, "fewer than");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_exactly_one_verified_record() {
        let mut case = e2_case();
        case.gate.records.clear();
        fails_alone(&case, "0 verified records");
        let mut case = e2_case();
        let again = case.gate.records[0].clone();
        case.gate.records.push(again);
        fails_alone(&case, "2 verified records");
        let mut case = e2_case();
        case.gate.records = Vec::new();
        case.gate.unreadable = Some("No such file or directory".into());
        assert!(e2(&case).is_err_and(|c| c.iter().any(|c| c.contains("unreadable"))));
    }

    #[test]
    fn s2d1_001_e2_prime_needs_the_e2_plan() {
        let mut case = e2_case();
        case.gate.records[0].as_mut().unwrap()["plan"] = json!("E1");
        fails_alone(&case, "plan");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_the_snapshots_implementation_path() {
        let mut case = e2_case();
        case.gate.records[0].as_mut().unwrap()["implementation"]["path"] = json!(
            "/h/.pi/agent/install/releases/1.8.0/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"
        );
        fails_alone(&case, "implementation.path");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_no_exec_failed_record() {
        let mut case = e2_case();
        case.gate
            .records
            .push(Some(json!({"outcome": "exec_failed", "errno": 2})));
        fails_alone(&case, "exec_failed");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_every_line_a_record() {
        let mut case = e2_case();
        case.gate.records.push(None);
        fails_alone(&case, "no record");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_the_drivers_own_stamp() {
        for field in ["dev", "ino", "ctime_sec", "ctime_nsec"] {
            let mut case = e2_case();
            let value = case.gate.records[0].as_ref().unwrap()["implementation"][field]
                .as_i64()
                .unwrap();
            case.gate.records[0].as_mut().unwrap()["implementation"][field] = json!(value + 1);
            fails_alone(&case, "driver's stat");
        }
        let mut case = e2_case();
        case.gate.stamp = None;
        fails_alone(&case, "driver's stat");
    }

    #[test]
    fn s2d1_001_e2_prime_needs_no_node_options_or_node_path() {
        let mut case = e2_case();
        case.node_env = Some(true);
        fails_alone(&case, "NODE_OPTIONS or NODE_PATH");
        let mut case = e2_case();
        case.node_env = None;
        fails_alone(&case, "never read");
    }

    /// The verdict names the proof that held (CR-061: E1, E2-kernel or E2-gate-record) and keeps both proofs' inputs;
    /// when none held, it lists the E2' clauses that do not.
    #[test]
    fn s2d1_001_the_verdict_names_the_proof_that_held() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let node = root.join("node/bin/node");
        let implementation = root.join("pi/dist/bundle/cli.js");
        for file in [&node, &implementation] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"#").unwrap();
        }
        let m = std::fs::metadata(&implementation).unwrap();
        let stamp = (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
        let gate = GateFacts {
            records: vec![Some(
                json!({"outcome": "verified", "plan": "E2", "implementation": {"path": implementation,
                "dev": stamp.0, "ino": stamp.1, "ctime_sec": stamp.2, "ctime_nsec": stamp.3}}),
            )],
            unreadable: None,
            stamp: Some(stamp),
        };
        let fields = |args: &[&str]| -> Vec<u8> {
            let mut out = args.join("\0").into_bytes();
            out.push(0);
            out
        };
        let observed = |exe: &Path, cmdline: Vec<u8>| Observation {
            samples: 1,
            k1_seen: true,
            identity: Some(Identity {
                by: "watcher",
                pid: 41,
                start: Some(7),
                exe: exe.to_path_buf(),
                cmdline,
            }),
            expected: Some((41, 7)),
            node_env: Some(false),
            ..Observation::default()
        };
        let (n, i) = (node.to_str().unwrap(), implementation.to_str().unwrap());
        let none = GateFacts::default();
        // E2-kernel: the kernel shows argv[1]; no gate record is needed.
        let kernel = observed(&node, fields(&[n, i, "--mode", "rpc"]));
        assert_eq!(
            kernel.proof("pi", &implementation, &node, &none),
            Ok(Proof::E2Kernel)
        );
        // E2': the title rewritten over the whole area, the gate's record holding.
        let mut rewritten = b"pi".to_vec();
        rewritten.resize(n.len() + 1 + i.len() + 1 + 11, 0);
        let prime = observed(&node, rewritten.clone());
        assert_eq!(
            prime.proof("pi", &implementation, &node, &gate),
            Ok(Proof::E2GateRecord)
        );
        let problems = prime.problems("pi", &root, &implementation, &node, &gate);
        assert!(
            !problems
                .iter()
                .any(|p| p.starts_with("implementation_outside_snapshot")),
            "{problems:?}"
        );
        let record = prime.identity_json("pi", &implementation, &node, &gate);
        assert_eq!(record["proof"], "E2-gate-record", "{record:#}");
        assert_eq!(record["sample"]["argv0"], "pi", "{record:#}");
        assert_eq!(
            record["sample"]["cmdline_bytes"],
            rewritten.len(),
            "{record:#}"
        );
        assert_eq!(
            record["sample"]["nul_after_first_field"], true,
            "{record:#}"
        );
        assert_eq!(
            record["attempts_pid"],
            json!({"pid": 41, "start": 7}),
            "{record:#}"
        );
        assert_eq!(record["node_options_or_node_path"], false, "{record:#}");
        assert_eq!(record["gate"]["records"][0]["plan"], "E2", "{record:#}");
        assert_eq!(record["gate"]["driver_stat"]["ino"], stamp.1, "{record:#}");
        // Neither held: implementation_outside_snapshot lists every E2' clause that does not hold.
        let problems = prime.problems("pi", &root, &implementation, &node, &none);
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("implementation_outside_snapshot")
                    && p.contains("0 verified records")),
            "{problems:?}"
        );
        let mut wrong = gate.clone();
        wrong.records[0].as_mut().unwrap()["plan"] = json!("E1");
        wrong.stamp = None;
        let problems = prime.problems("pi", &root, &implementation, &node, &wrong);
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("implementation_outside_snapshot")
                    && p.contains("plan")
                    && p.contains("driver's stat")),
            "{problems:?}"
        );
        assert_eq!(
            prime.identity_json("pi", &implementation, &node, &none)["proof"],
            Value::Null
        );
        // E1 unchanged, and never E2' (an E1 family's exe is its implementation, whatever the gate recorded).
        let e1 = observed(&implementation, fields(&[i]));
        assert_eq!(
            e1.proof("claude", &implementation, &node, &none),
            Ok(Proof::E1)
        );
        assert!(
            prime
                .proof("claude", &implementation, &node, &gate)
                .is_err()
        );
    }

    /// S2D2-RCA-001, -008: from `attempts.pid` on, the watcher reads the root's exe every millisecond until its first K1
    /// exe and takes the identity there, before the program can rewrite its title (here perl's `$0`, 2 s after its exec,
    /// as Pi 1.8.0's `process.title` is: a margin a loaded machine keeps, S2D1-R-101); it samples the observation set far
    /// more often than the follow loop.
    #[test]
    fn s2d1_001_the_watcher_takes_the_identity_at_exec_time_and_samples_often() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = std::fs::canonicalize(dir.path()).unwrap().join("impl.pl");
        std::fs::write(
            &script,
            "select(undef, undef, undef, 2); $0 = \"pi\"; $| = 1; print \"ready\\n\"; <STDIN>;\n",
        )
        .unwrap();
        // The gate's stage (dash, waiting for `go`), then the exec of the "node" (perl) with the implementation.
        let mut child = std::process::Command::new("/usr/bin/dash")
            .args(["-c", "read go; exec /usr/bin/perl \"$0\" --mode rpc"])
            .arg(&script)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let (_, start) = stat(pid).unwrap();
        let classes = Classes {
            snapshot: PathBuf::from("/usr/bin"),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        let began = std::time::Instant::now();
        let area = argument_area("pi", Path::new("/usr/bin/perl"), &script);
        let watcher = Watcher::start(pid, start, "pi", &classes, Path::new("/usr/bin/dash"), area);
        std::thread::sleep(Duration::from_millis(100));
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"go\n").unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let now = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        std::thread::sleep(Duration::from_millis(200));
        let o = watcher.join();
        let elapsed = began.elapsed();
        drop(stdin);
        child.wait().unwrap();
        assert_eq!(ready, "ready\n");
        // The scenario: the title was rewritten during the turn (argv[1] no longer in the cmdline).
        assert!(now.starts_with(b"pi\0"), "{now:?}");
        let identity = o.identity.clone().expect("an identity");
        assert_eq!(
            (
                identity.by,
                identity.pid,
                identity.start,
                identity.exe.as_path()
            ),
            ("watcher", pid, Some(start), Path::new("/usr/bin/perl"))
        );
        assert_eq!(identity.field(1), Some(script.as_os_str().as_bytes()));
        assert_eq!(o.expected, Some((pid, start)));
        assert_eq!(o.node_env, Some(false));
        assert!(o.problems.is_empty(), "{:?}", o.problems);
        assert!(
            o.samples as f64 >= elapsed.as_secs_f64() * 10.0,
            "{} samples in {elapsed:?}",
            o.samples
        );
    }

    /// S2D2-RCA-001 (slot2's whole run 2: the watcher's own closure sample reached the first K1 exe before its exec-time
    /// read and took the identity, `by` "sample"): in a watcher only the exec-time read takes the identity; a closure
    /// sample of a K1 root takes none and does not mark the first K1 exe.
    #[test]
    fn s2d1_001_in_a_watcher_only_the_exec_time_read_takes_the_identity() {
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let (_, start) = stat(pid).unwrap();
        let classes = Classes {
            snapshot: PathBuf::from("/usr/bin"),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        let gate = Path::new("/nonexistent-gate");
        let mut o = Observation {
            expected: Some((pid, start)),
            exec_time: true,
            ..Observation::default()
        };
        o.sample(pid, "pi", &classes, gate);
        let after_sample = (o.identity.clone(), o.k1_seen, o.samples);
        o.exec_poll(pid, "pi", &classes, gate);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(
            (after_sample.0.map(|i| i.by), after_sample.1, after_sample.2),
            (None, false, 1)
        );
        let identity = o.identity.expect("the exec-time read's identity");
        assert_eq!(
            (identity.by, identity.pid, identity.exe.as_path()),
            ("watcher", pid, Path::new("/usr/bin/perl"))
        );
        assert!(o.k1_seen);
    }

    /// S2D2-RCA-001 (slot3's repeat 10: an identity with no argv[1]): right after an execve the kernel shows the new exe
    /// before it has set the new argument area, so `/proc/<pid>/cmdline` reads empty for a moment; the exec-time read
    /// takes no identity then and reads again.
    #[test]
    fn s2d1_001_the_exec_time_read_takes_no_identity_from_an_empty_cmdline() {
        let identity = |cmdline: &[u8]| Identity {
            by: "watcher",
            pid: 7,
            start: Some(9),
            exe: PathBuf::from("/s/snap-1/node/bin/node"),
            cmdline: cmdline.to_vec(),
        };
        let mut o = Observation {
            exec_time: true,
            ..Observation::default()
        };
        o.exec_identity(identity(b""));
        assert_eq!((o.identity.is_none(), o.k1_seen), (true, false));
        o.exec_identity(identity(b"/s/snap-1/node/bin/node\0/s/snap-1/pi/cli.js\0"));
        assert_eq!(
            o.identity,
            Some(identity(b"/s/snap-1/node/bin/node\0/s/snap-1/pi/cli.js\0"))
        );
        assert!(o.k1_seen);
    }

    /// S2D1-R-101: the exec-time read takes the identity only from a complete argument area: a non-empty first field
    /// and, for pi, a non-empty argv[1] (the kernel's `[node, implementation, ...]`) or the title rewrite's shape over the
    /// whole `[node, implementation]` area; never a cmdline whose first field is empty (the execve window, all NUL) nor
    /// `<argv[0]>` with nothing after it. An E1 family's identity is its exe: a non-empty first field is complete.
    #[test]
    fn s2d1_fix1_101_the_exec_time_read_takes_the_identity_only_from_a_complete_argument_area() {
        let (node, implementation) = ("/s/snap-1/node/bin/node", "/s/snap-1/pi/cli.js");
        let pi = argument_area("pi", Path::new(node), Path::new(implementation));
        assert_eq!(pi, Some(node.len() + 1 + implementation.len() + 1));
        for agent in ["claude", "codex"] {
            assert_eq!(
                argument_area(agent, Path::new(node), Path::new(implementation)),
                None
            );
        }
        let least = pi.unwrap_or_default();
        let taken = |area: Option<usize>, cmdline: &[u8]| {
            let mut o = Observation {
                exec_time: true,
                area,
                ..Observation::default()
            };
            o.exec_identity(Identity {
                by: "watcher",
                pid: 7,
                start: Some(9),
                exe: PathBuf::from(node),
                cmdline: cmdline.to_vec(),
            });
            assert_eq!(o.identity.is_some(), o.k1_seen, "{cmdline:?}");
            o.k1_seen
        };
        let fields = |args: &[&str]| {
            let mut out = args.join("\0").into_bytes();
            out.push(0);
            out
        };
        let padded = |head: &[u8], len: usize| {
            let mut out = head.to_vec();
            out.resize(len, 0);
            out
        };
        let argv0 = fields(&[node]);
        for (cmdline, complete) in [
            (fields(&[node, implementation, "--mode", "rpc"]), true),
            (padded(b"pi", least + 11), true),
            (padded(b"pi", least), true),
            (Vec::new(), false),
            (argv0.clone(), false),
            (padded(&argv0, argv0.len() + 3), false),
            (padded(b"", least + 11), false),
            (padded(b"pi", least - 1), false),
        ] {
            assert_eq!(taken(pi, &cmdline), complete, "pi: {cmdline:?}");
        }
        for (cmdline, complete) in [
            (argv0, true),
            (fields(&["claude", "-p"]), true),
            (Vec::new(), false),
            (padded(b"", 40), false),
        ] {
            assert_eq!(taken(None, &cmdline), complete, "E1: {cmdline:?}");
        }
    }

    /// A perl that waits on its stdin (it ends when the test closes it): the root of S2D1-R-103's watchers, with its pid
    /// and start time, and classes under which it is K1.
    fn s2d1_fix1_103_root() -> (std::process::Child, u32, u64, Classes) {
        let child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let (_, start) = stat(pid).unwrap();
        let classes = Classes {
            snapshot: PathBuf::from("/usr/bin"),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        (child, pid, start, classes)
    }

    /// Whether `flag` is set within `bound` (read every 10 ms).
    fn set_within(flag: &AtomicBool, bound: Duration) -> bool {
        let until = Instant::now() + bound;
        while !flag.load(Ordering::SeqCst) {
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// S2D1-R-103 (RA1b: a watcher dropped unjoined no longer stopped its thread, and no test saw it): a watcher dropped
    /// on an error path ends its thread within a bound while its root still runs.
    #[test]
    fn s2d1_fix1_103_a_watcher_dropped_unjoined_ends_its_thread_within_a_bound() {
        let (mut child, pid, start, classes) = s2d1_fix1_103_root();
        let watcher = Watcher::start(
            pid,
            start,
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
            None,
        );
        let ended = watcher.ended();
        std::thread::sleep(Duration::from_millis(100));
        let ran = !ended.load(Ordering::SeqCst);
        drop(watcher);
        let stopped = set_within(&ended, Duration::from_secs(5));
        let root_alive = alive(pid, start);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(ran, "the watcher of a live root runs");
        assert!(root_alive, "the root still ran when the thread ended");
        assert!(
            stopped,
            "a watcher dropped unjoined ends its thread within 5 s"
        );
    }

    /// S2D1-R-103 (RA1 was caught only by a hang): a stopped watcher's thread ends within a bound while its root still
    /// runs, and the join returns its observation.
    #[test]
    fn s2d1_fix1_103_a_stopped_watcher_ends_within_a_bound() {
        let (mut child, pid, start, classes) = s2d1_fix1_103_root();
        let watcher = Watcher::start(
            pid,
            start,
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
            None,
        );
        let ended = watcher.ended();
        std::thread::sleep(Duration::from_millis(100));
        watcher.stop();
        let stopped = set_within(&ended, Duration::from_secs(5));
        let root_alive = alive(pid, start);
        // The root ends before the join, so a thread that ignores its stop flag still ends (no hang).
        drop(child.stdin.take());
        child.wait().unwrap();
        let o = watcher.join();
        assert!(root_alive, "the root still ran when the thread ended");
        assert!(stopped, "a stopped watcher ends its thread within 5 s");
        assert!(o.samples > 0, "{o:?}");
    }

    /// S2D1-R-103 (RA2: a loop that checked only that the pid exists survived): a watcher ends by itself when its root
    /// is gone: another process under the root's pid (another start time), or the root ended and not yet reaped (a
    /// zombie, whose /proc entry is still there).
    #[test]
    fn s2d1_fix1_103_a_watcher_ends_by_itself_when_its_root_is_gone() {
        let (mut child, pid, start, classes) = s2d1_fix1_103_root();
        let gate = Path::new("/nonexistent-gate");
        let other = Watcher::start(pid, start + 1, "claude", &classes, gate, None);
        let other_ended = set_within(&other.ended(), Duration::from_secs(5));
        let watcher = Watcher::start(pid, start, "claude", &classes, gate, None);
        let ended = watcher.ended();
        std::thread::sleep(Duration::from_millis(100));
        let ran = !ended.load(Ordering::SeqCst);
        // The root reads EOF and exits; this test, its parent, has not reaped it yet.
        drop(child.stdin.take());
        let zombie_ended = set_within(&ended, Duration::from_secs(5));
        let zombie = stat(pid).is_some_and(|(_, s)| s == start) && !alive(pid, start);
        child.wait().unwrap();
        assert!(
            other_ended,
            "another start time is another process: the watcher ends at once"
        );
        assert!(ran, "the watcher of a live root runs");
        assert!(zombie, "the root was a zombie, its /proc entry still there");
        assert!(
            zombie_ended,
            "the watcher of a root that ended ends within 5 s, unjoined and unstopped"
        );
    }

    #[test]
    fn observe_this_process_is_its_own_tree_root_and_alive() {
        let me = std::process::id();
        let (_, start) = stat(me).unwrap();
        assert!(alive(me, start));
        assert!(
            !alive(me, start + 1),
            "another start time is another process"
        );
        assert_eq!(tree(me).first(), Some(&me));
    }

    #[test]
    fn observe_a_sample_classes_its_images_and_names_no_value() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let classes = Classes {
            snapshot: PathBuf::from("/nonexistent-snapshot"),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        };
        let mut o = Observation::default();
        o.sample(
            child.id(),
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
        );
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(o.samples, 1);
        assert!(!o.k1_seen);
        let problems = o.problems(
            "claude",
            &classes.snapshot,
            Path::new("/x"),
            Path::new("/y"),
            &GateFacts::default(),
        );
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("implementation_not_observed")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("neutralisation: claude")),
            "{problems:?}"
        );
        assert!(
            o.images.keys().all(|(_, c)| c == "K2" || c == "K4b"),
            "{:?}",
            o.images
        );
    }

    /// The kernel's /proc but for the reads named here (DC-S2D1-PROCREAD's reader seam): `(pid, file)` -> the errno
    /// it answers instead, or the bytes; `listing` makes the listing of /proc fail with that problem.
    #[derive(Debug, Default)]
    struct Faulty {
        errors: BTreeMap<(u32, String), i32>,
        bytes: BTreeMap<(u32, String), Vec<u8>>,
        listing: Option<String>,
    }

    impl Faulty {
        fn error(pid: u32, file: &str, errno: i32) -> Faulty {
            Faulty {
                errors: [((pid, file.to_owned()), errno)].into(),
                ..Faulty::default()
            }
        }

        fn bytes(pid: u32, file: &str, bytes: &[u8]) -> Faulty {
            Faulty {
                bytes: [((pid, file.to_owned()), bytes.to_vec())].into(),
                ..Faulty::default()
            }
        }
    }

    impl Reads for Faulty {
        fn pids(&self) -> Result<Vec<u32>, String> {
            match &self.listing {
                Some(problem) => Err(problem.clone()),
                None => Procfs.pids(),
            }
        }

        fn read(&self, pid: u32, file: &str) -> io::Result<Vec<u8>> {
            if let Some(errno) = self.errors.get(&(pid, file.to_owned())) {
                return Err(io::Error::from_raw_os_error(*errno));
            }
            if let Some(bytes) = self.bytes.get(&(pid, file.to_owned())) {
                return Ok(bytes.clone());
            }
            Procfs.read(pid, file)
        }

        fn link(&self, pid: u32, link: &str) -> io::Result<PathBuf> {
            if let Some(errno) = self.errors.get(&(pid, link.to_owned())) {
                return Err(io::Error::from_raw_os_error(*errno));
            }
            Procfs.link(pid, link)
        }
    }

    const EPERM: i32 = 1;
    const ENOENT: i32 = 2;
    const ESRCH: i32 = 3;
    const EIO: i32 = 5;
    const EACCES: i32 = 13;

    /// The python3 that makes itself non-dumpable (`prctl(PR_SET_DUMPABLE, 0)`: its /proc exe, maps, environ and cwd
    /// answer EACCES to this uid, as ssh-agent's do), says `ready <prctl's result>` and waits on its stdin.
    const NONDUMPABLE: &str = "import ctypes, sys\n\
                               rc = ctypes.CDLL(None, use_errno=True).prctl(4, 0, 0, 0, 0)\n\
                               print('ready', rc, flush=True)\n\
                               sys.stdin.read()\n";

    /// [`LOOKS`] held exclusively: no look of another test runs while this test's non-dumpable process lives (drop
    /// it after the process is reaped).
    pub type Unseen = std::sync::RwLockWriteGuard<'static, ()>;

    /// RAII guard for a non-dumpable child fixture and its exclusive [`LOOKS`] lock.
    ///
    /// Field order is load-bearing: `child` is declared before `_unseen`, and [`Drop::drop`] closes `child`'s stdin and
    /// waits for `child` to exit and be reaped before `_unseen` drops and releases [`LOOKS`].
    pub struct NonDumpable {
        child: std::process::Child,
        _unseen: Unseen,
    }

    impl NonDumpable {
        pub fn id(&self) -> u32 {
            self.child.id()
        }
    }

    impl Drop for NonDumpable {
        fn drop(&mut self) {
            drop(self.child.stdin.take());
            finish_wait(self.child.wait());
        }
    }

    fn finish_wait(result: io::Result<std::process::ExitStatus>) {
        if !std::thread::panicking() {
            result.expect("wait for the non-dumpable test child");
        }
    }

    #[test]
    fn pk4b_a_wait_error_is_visible_outside_unwinding() {
        let failure = std::panic::catch_unwind(|| {
            finish_wait(Err(io::Error::other("injected wait failure")))
        });
        assert!(failure.is_err(), "a wait error disappeared");
    }

    fn unseen() -> Unseen {
        LOOKS.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// A non-dumpable python3 ([`NONDUMPABLE`]) with `env` added to its environment, working in `cwd`; it ends when
    /// the returned [`NonDumpable`] guard drops. Its pid is checked unreadable (EACCES on its exe), the premise of
    /// every test using it. [`LOOKS`] is held from before its start until after the child is reaped.
    pub fn nondumpable(env: &[(&str, &str)], cwd: &Path) -> NonDumpable {
        use std::io::{BufRead as _, BufReader};
        let unseen = unseen();
        let mut child = std::process::Command::new("/usr/bin/python3")
            .args(["-I", "-c", NONDUMPABLE])
            .envs(env.iter().copied())
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let guard = NonDumpable {
            child,
            _unseen: unseen,
        };
        let mut ready = String::new();
        BufReader::new(stdout).read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready 0\n", "prctl(PR_SET_DUMPABLE, 0) failed");
        let exe = std::fs::read_link(format!("/proc/{}/exe", guard.id()));
        assert_eq!(
            exe.as_ref().map_err(io::Error::raw_os_error),
            Err(Some(EACCES)),
            "premise: a non-dumpable process's exe is unreadable to this uid"
        );
        guard
    }

    /// A python3 (dumpable, `attempts.pid` of the test) whose child is a non-dumpable python3 ([`NONDUMPABLE`]):
    /// `(guard, root pid, child pid)`. Both end and are reaped when the guard drops, before [`LOOKS`] is released.
    fn nondumpable_descendant() -> (NonDumpable, u32, u32) {
        use std::io::{BufRead as _, BufReader};
        let unseen = unseen();
        let script = "import subprocess, sys\n\
                      c = subprocess.Popen(['/usr/bin/python3', '-I', '-c', sys.argv[1]], stdin=subprocess.PIPE, \
                      stdout=subprocess.PIPE)\n\
                      rc = c.stdout.readline().split()[1].decode()\n\
                      print('ready', c.pid, rc, flush=True)\n\
                      sys.stdin.read()\n\
                      c.stdin.close(); c.wait()\n";
        let mut root = std::process::Command::new("/usr/bin/python3")
            .args(["-I", "-c", script, NONDUMPABLE])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = root.stdout.take().unwrap();
        let guard = NonDumpable {
            child: root,
            _unseen: unseen,
        };
        let mut ready = String::new();
        BufReader::new(stdout).read_line(&mut ready).unwrap();
        let fields: Vec<&str> = ready.split_whitespace().collect();
        assert_eq!(
            (fields.first(), fields.get(2)),
            (Some(&"ready"), Some(&"0")),
            "{ready:?}"
        );
        let child: u32 = fields[1].parse().unwrap();
        let exe = std::fs::read_link(format!("/proc/{child}/exe"));
        assert_eq!(
            exe.as_ref().map_err(io::Error::raw_os_error),
            Err(Some(EACCES)),
            "premise: a non-dumpable process's exe is unreadable to this uid"
        );
        let id = guard.id();
        (guard, id, child)
    }

    /// Classes under which python3 is K2 and perl is K4b (no snapshot).
    fn s2d1_fix2_classes(snapshot: &str) -> Classes {
        Classes {
            snapshot: PathBuf::from(snapshot),
            owned: Vec::new(),
            home: PathBuf::from("/nonexistent-home"),
            xdg_config: PathBuf::from("/nonexistent-home/.config"),
            xdg_cache: PathBuf::from("/nonexistent-home/.cache"),
            extensions: Vec::new(),
        }
    }

    fn s2d1_fix2_verdict_problems(o: &Observation) -> Vec<String> {
        o.problems(
            "codex",
            Path::new("/nonexistent-snapshot"),
            Path::new("/x"),
            Path::new("/y"),
            &GateFacts::default(),
        )
    }

    /// S2D1-R-300 (DC-S2D1-PROCREAD test 1): a live descendant that made itself non-dumpable answers EACCES on its exe;
    /// the sample reports a problem naming its pid and `exe`, never drops it in silence.
    #[test]
    fn s2d1_fix2_300_a_non_dumpable_descendant_is_a_problem_naming_its_pid_and_exe() {
        let (root, pid, child) = nondumpable_descendant();
        let mut o = Observation::default();
        o.sample(
            pid,
            "codex",
            &s2d1_fix2_classes("/nonexistent-snapshot"),
            Path::new("/nonexistent-gate"),
        );
        drop(root);
        let named = |p: &String| p.contains(&format!("/proc/{child}/exe"));
        assert!(o.problems.iter().any(named), "{:?}", o.problems);
        assert!(
            s2d1_fix2_verdict_problems(&o).iter().any(named),
            "the verdict's problems: {:?}",
            s2d1_fix2_verdict_problems(&o)
        );
        // The root itself, readable, is sampled as before.
        assert_eq!(o.samples, 1);
        assert!(o.procs.contains_key(&pid), "{:?}", o.procs);
    }

    /// DC-S2D1-PROCREAD test 2 (P1, P2; S2D1-R-401): the classifier's GONE is ENOENT or ESRCH, or another start time
    /// read after the read (another process holds the pid); EACCES, EPERM, EIO are problems naming the pid, the file and
    /// the error, also when the process has no stat right after; the stat read after it failing is that problem.
    #[test]
    fn s2d1_fix2_401_the_classifier_takes_only_enoent_esrch_or_another_start_time_for_gone() {
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        let read = |errno: i32| -> io::Result<Vec<u8>> { Err(io::Error::from_raw_os_error(errno)) };
        assert_eq!(
            proc_read(&Procfs, me, start, "maps", read(ENOENT)),
            Ok(None)
        );
        assert_eq!(proc_read(&Procfs, me, start, "maps", read(ESRCH)), Ok(None));
        for errno in [EACCES, EPERM, EIO] {
            let got = proc_read(&Procfs, me, start, "maps", read(errno));
            assert!(
                got.as_ref()
                    .is_err_and(|p| p.starts_with("process_observation: ")
                        && p.contains(&format!("/proc/{me}/maps"))
                        && p.contains(&format!("os error {errno}"))),
                "errno {errno}: {got:?}"
            );
        }
        // P2: another start time after the read is another process: GONE, its error or its value not this one's.
        assert_eq!(
            proc_read(&Procfs, me, start + 1, "maps", read(EACCES)),
            Ok(None)
        );
        assert_eq!(
            proc_read(&Procfs, me, start + 1, "maps", Ok(b"x".to_vec())),
            Ok(None)
        );
        assert_eq!(
            proc_read(&Procfs, me, start, "maps", Ok(b"x".to_vec())),
            Ok(Some(b"x".to_vec()))
        );
        // EACCES and then no stat (the process ended and was reaped): still a problem.
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = ended.id();
        let gone_start = stat_read(gone).unwrap().unwrap().start;
        ended.wait().unwrap();
        let after = proc_read(&Procfs, gone, gone_start, "maps", read(EACCES));
        assert!(
            after
                .as_ref()
                .is_err_and(|p| p.contains(&format!("/proc/{gone}/maps"))),
            "{after:?}"
        );
        // The stat read after it fails (EIO): that is the problem, for an error and for a value alike.
        let faulty = Faulty::error(me, "stat", EIO);
        for got in [
            proc_read(&faulty, me, start, "maps", read(EACCES)),
            proc_read(&faulty, me, start, "maps", Ok(b"x".to_vec())),
        ] {
            assert!(
                got.as_ref()
                    .is_err_and(|p| p.contains(&format!("/proc/{me}/stat"))),
                "{got:?}"
            );
        }
    }

    /// DC-S2D1-PROCREAD test 3, audit rows 1-4 and 12: a stat read that fails other than gone, or a stat without its
    /// fields, is a problem; `alive_by` says so instead of "not alive"; a sample whose scan cannot read the listing of
    /// /proc or another process's stat (it may be a descendant) has that problem.
    #[test]
    fn s2d1_fix2_p3_a_stat_or_a_listing_that_cannot_be_read_is_a_problem() {
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        assert_eq!(stat_by(&Faulty::error(me, "stat", ENOENT), me), Ok(None));
        assert_eq!(stat_by(&Faulty::error(me, "stat", ESRCH), me), Ok(None));
        for faulty in [
            Faulty::error(me, "stat", EIO),
            Faulty::error(me, "stat", EACCES),
            Faulty::bytes(me, "stat", b"1 (x) R"),
            Faulty::bytes(me, "stat", b""),
        ] {
            let got = stat_by(&faulty, me);
            assert!(
                got.as_ref()
                    .is_err_and(|p| p.contains(&format!("/proc/{me}/stat"))),
                "{faulty:?}: {got:?}"
            );
        }
        assert_eq!(alive_by(&Procfs, me, start), Ok(true));
        assert_eq!(alive_by(&Procfs, me, start + 1), Ok(false));
        assert!(alive_by(&Faulty::error(me, "stat", EIO), me, start).is_err());
        // The scan: an unreadable listing, an unreadable stat of another process.
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let classes = s2d1_fix2_classes("/nonexistent-snapshot");
        let gate = Path::new("/nonexistent-gate");
        let mut listing = Observation::default();
        listing.sample_by(
            &Faulty {
                listing: Some("process_observation: /proc unreadable: injected".into()),
                ..Faulty::default()
            },
            pid,
            "codex",
            &classes,
            gate,
        );
        let mut other = Observation::default();
        other.sample_by(&Faulty::error(1, "stat", EIO), pid, "codex", &classes, gate);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(
            listing
                .problems
                .iter()
                .any(|p| p.contains("/proc unreadable: injected")),
            "{:?}",
            listing.problems
        );
        assert!(
            other.problems.iter().any(|p| p.contains("/proc/1/stat")),
            "{:?}",
            other.problems
        );
    }

    /// A perl waiting on its stdin, K1 under the snapshot /usr/bin, and its start time.
    fn s2d1_fix2_k1_root() -> (std::process::Child, u32, u64, Classes) {
        let child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = stat_read(pid).unwrap().unwrap().start;
        (child, pid, start, s2d1_fix2_classes("/usr/bin"))
    }

    /// DC-S2D1-PROCREAD test 3, audit rows 5, 7, 9, 10, 11: the K1 root's environ unreadable, or empty while it runs,
    /// is a problem (no switch, no NODE_OPTIONS fact from it); its cmdline unreadable records `unreadable: <kind>` as
    /// argv0 and is a problem, so is it for the identity; the exec-time read's exe or cmdline unreadable is a problem
    /// and takes no identity.
    #[test]
    fn s2d1_fix2_p3_the_roots_environ_cmdline_and_exec_time_reads_are_problems_when_unreadable() {
        let (mut child, pid, start, classes) = s2d1_fix2_k1_root();
        let gate = Path::new("/nonexistent-gate");
        let sampled = |reads: &Faulty| {
            let mut o = Observation::default();
            o.sample_by(reads, pid, "claude", &classes, gate);
            o
        };
        let denied = sampled(&Faulty::error(pid, "environ", EACCES));
        let empty = sampled(&Faulty::bytes(pid, "environ", b""));
        let cmdline = sampled(&Faulty::error(pid, "cmdline", EIO));
        let polled = |reads: &Faulty| {
            let mut o = Observation {
                expected: Some((pid, start)),
                exec_time: true,
                ..Observation::default()
            };
            o.exec_poll_by(reads, pid, "claude", &classes, gate);
            o
        };
        let exe = polled(&Faulty::error(pid, "exe", EACCES));
        let identity = polled(&Faulty::error(pid, "cmdline", EIO));
        let whole = polled(&Faulty::default());
        drop(child.stdin.take());
        child.wait().unwrap();
        let has = |o: &Observation, file: &str| {
            o.problems
                .iter()
                .any(|p| p.contains(&format!("/proc/{pid}/{file}")))
        };
        assert!(has(&denied, "environ"), "{:?}", denied.problems);
        assert_eq!((denied.switches, denied.node_env), (None, None));
        assert!(has(&empty, "environ"), "{:?}", empty.problems);
        assert_eq!((empty.switches, empty.node_env), (None, None));
        assert!(has(&cmdline, "cmdline"), "{:?}", cmdline.problems);
        let argv0 = cmdline.procs.get(&pid).map(|p| p.argv0.clone());
        assert!(
            argv0
                .as_ref()
                .is_some_and(|a| a.len() == 1 && a[0].starts_with("unreadable: ")),
            "{argv0:?}"
        );
        assert!(has(&exe, "exe"), "{:?}", exe.problems);
        assert!(exe.identity.is_none() && !exe.k1_seen);
        assert!(has(&identity, "cmdline"), "{:?}", identity.problems);
        assert!(identity.identity.is_none() && !identity.k1_seen);
        // The same reads without a failure: the identity, no problem.
        assert!(whole.problems.is_empty(), "{:?}", whole.problems);
        assert_eq!(whole.identity.as_ref().map(|i| i.start), Some(Some(start)));
    }

    /// Audit row 5's exit window: a process in `do_exit` (`PF_EXITING`) whose memory went reads an empty environ while
    /// its state is not yet `Z`; that empty read is GONE, not a problem (a running one's is, see the test above).
    #[test]
    fn s2d1_fix2_p3_an_exiting_roots_empty_environ_is_gone() {
        let (mut child, pid, start, classes) = s2d1_fix2_k1_root();
        let stat = std::fs::read(format!("/proc/{pid}/stat")).unwrap();
        let close = stat.iter().rposition(|b| *b == b')').unwrap();
        let mut fields: Vec<String> = String::from_utf8_lossy(&stat[close + 2..])
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        fields[6] = (fields[6].parse::<u32>().unwrap() | PF_EXITING).to_string();
        let exiting = [&stat[..close + 2], fields.join(" ").as_bytes()].concat();
        let reads = Faulty {
            bytes: [
                ((pid, "environ".to_owned()), Vec::new()),
                ((pid, "stat".to_owned()), exiting),
            ]
            .into(),
            ..Faulty::default()
        };
        let got = environ_by(&reads, pid, start);
        let mut o = Observation::default();
        o.sample_by(
            &reads,
            pid,
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
        );
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(got, Ok(None));
        assert!(
            !o.problems.iter().any(|p| p.contains("environ")),
            "{:?}",
            o.problems
        );
    }

    /// DC-S2D1-PROCREAD test 3, audit row 12: a watcher whose root's stat cannot be read ends with that problem, never
    /// as if the root had ended.
    #[test]
    fn s2d1_fix2_p3_a_watcher_whose_roots_stat_cannot_be_read_ends_with_the_problem() {
        let (mut child, pid, start, classes) = s2d1_fix2_k1_root();
        let watcher = Watcher::start_by(
            Faulty::error(pid, "stat", EIO),
            pid,
            start,
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
            None,
        );
        let ended = set_within(&watcher.ended(), Duration::from_secs(5));
        let o = watcher.join();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(ended, "the watcher ends");
        assert!(
            o.problems
                .iter()
                .any(|p| p.contains(&format!("/proc/{pid}/stat"))),
            "{:?}",
            o.problems
        );
    }

    /// S2D1-R-400 (DC-S2D1-PROCREAD test 5, P5): a K2 or K4b process with a non-UTF-8 mapping, a K4a image and
    /// config dir that are no UTF-8, an identity whose exe is no UTF-8: `json()`, `user_config_derived()` and
    /// `Identity::json()` return the paths rendered lossy, never panic.
    #[test]
    fn s2d1_fix2_400_paths_that_are_no_utf8_render_lossy_in_every_record() {
        use std::os::unix::ffi::OsStrExt as _;
        let (sampled, _, lib) = s2d1_fix1_200_sampled("/nonexistent-snapshot");
        let bad = |p: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(p));
        let mut k4a = Observation::default();
        k4a.images.insert(
            (
                Mapped::new(bad(b"/h/.pi/agent/x-\xff.so"), false),
                "K4a".to_owned(),
            ),
            ("0".repeat(64), Some(bad(b"/h/.pi/agent-\xfe")), vec![7]),
        );
        let identity = Identity {
            by: "watcher",
            pid: 7,
            start: Some(9),
            exe: bad(b"/s/snap-\xff/bin/node"),
            cmdline: b"node\0".to_vec(),
        };
        let attempt = |what: &'static str, f: &dyn Fn() -> Value| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| what)
        };
        let records = [
            attempt("Observation::json", &|| sampled.json()),
            attempt("Observation::user_config_derived", &|| {
                json!(k4a.user_config_derived("pi"))
            }),
            attempt("Identity::json", &|| identity.json()),
        ];
        let panicked: Vec<&str> = records
            .iter()
            .filter_map(|r| r.as_ref().err().copied())
            .collect();
        assert!(panicked.is_empty(), "panicked: {panicked:?}");
        let [Ok(images), Ok(rows), Ok(identity)] = records else {
            unreachable!()
        };
        let lossy = lib.to_string_lossy().into_owned();
        assert!(
            images["images"]
                .as_array()
                .is_some_and(|i| i.iter().any(|m| m["path"] == lossy.as_str())),
            "{lossy}: {images:#}"
        );
        assert_eq!(rows[0]["path"], "/h/.pi/agent/x-\u{FFFD}.so", "{rows:#}");
        assert_eq!(rows[0]["config_dir"], "/h/.pi/agent-\u{FFFD}", "{rows:#}");
        assert_eq!(identity["exe"], "/s/snap-\u{FFFD}/bin/node", "{identity:#}");
    }

    /// S2D1-R-401 (DC-S2D1-PROCREAD test 6; agy's probe `maps_after_exit_is_ok_none=true`): a non-dumpable child's maps
    /// read answers EACCES; the child then exits and is reaped; that read is still a problem, not "gone".
    #[test]
    fn s2d1_fix2_401_a_maps_read_refused_before_the_process_exits_stays_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        let child = nondumpable(&[], dir.path());
        let pid = child.id();
        let start = stat_read(pid).unwrap().unwrap().start;
        let refused = std::fs::read(format!("/proc/{pid}/maps"));
        drop(child);
        assert_eq!(
            refused.as_ref().map_err(io::Error::raw_os_error).err(),
            Some(Some(EACCES)),
            "premise: the maps read is refused"
        );
        let got = maps_read(&Procfs, pid, start, refused);
        assert!(
            got.as_ref()
                .is_err_and(|p| p.contains(&format!("/proc/{pid}/maps"))),
            "{got:?}"
        );
    }

    /// S2D1-R-402 (DC-S2D1-PROCREAD test 7, P6; kills RM2-B1, sample() dropping maps_read's Err): a maps read that
    /// fails with EIO reaches the observation's problems and the verdict's.
    #[test]
    fn s2d1_fix2_402_sample_pushes_a_maps_read_problem_into_the_observation() {
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut o = Observation::default();
        o.sample_by(
            &Faulty::error(pid, "maps", EIO),
            pid,
            "codex",
            &s2d1_fix2_classes("/nonexistent-snapshot"),
            Path::new("/nonexistent-gate"),
        );
        drop(child.stdin.take());
        child.wait().unwrap();
        let named = |p: &String| p.contains(&format!("/proc/{pid}/maps"));
        assert_eq!(
            o.problems.iter().filter(|p| named(p)).count(),
            1,
            "{:?}",
            o.problems
        );
        assert!(
            s2d1_fix2_verdict_problems(&o).iter().any(named),
            "{:?}",
            s2d1_fix2_verdict_problems(&o)
        );
    }

    /// S2D1-R-500 (fix round 3): a panic while a non-dumpable fixture is held must still close stdin, wait for the
    /// child to exit and be reaped, and only then release [`LOOKS`].
    #[test]
    fn s2d1_fix3_500_a_nondumpable_fixture_is_reaped_before_looks_is_released_on_panic() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let pid_in = pid.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = None;
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let child = nondumpable(&[], dir.path());
            let id = child.id();
            pid_in.store(id, std::sync::atomic::Ordering::SeqCst);
            watcher = Some(std::thread::spawn(move || {
                let _ = tx.send(());
                let _guard = LOOKS.read().unwrap_or_else(PoisonError::into_inner);
                stat_read(id)
            }));
            rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(10));
            panic!("simulated panic while non-dumpable fixture is held");
        }));
        assert!(panicked.is_err(), "premise: closure panicked");
        let id = pid.load(std::sync::atomic::Ordering::SeqCst);
        assert_ne!(id, 0);
        let seen_on_unlock = watcher.unwrap().join().unwrap();
        let after_unwind = stat_read(id);
        assert!(
            seen_on_unlock.as_ref().is_ok_and(Option::is_none),
            "LOOKS was released before child {id} was reaped: {seen_on_unlock:?}"
        );
        assert!(
            after_unwind.as_ref().is_ok_and(Option::is_none),
            "child {id} was still present (live or zombie) after unwind: {after_unwind:?}"
        );
    }

    /// S2D1-R-500 (fix round 3): a panic while a non-dumpable descendant fixture is held must reap both root and child.
    #[test]
    fn s2d1_fix3_500_a_nondumpable_descendant_is_reaped_on_panic() {
        let root_pid = std::sync::atomic::AtomicU32::new(0);
        let child_pid = std::sync::atomic::AtomicU32::new(0);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (_root, rpid, cpid) = nondumpable_descendant();
            root_pid.store(rpid, std::sync::atomic::Ordering::SeqCst);
            child_pid.store(cpid, std::sync::atomic::Ordering::SeqCst);
            panic!("simulated panic while non-dumpable descendant fixture is held");
        }));
        assert!(panicked.is_err(), "premise: closure panicked");
        let rpid = root_pid.load(std::sync::atomic::Ordering::SeqCst);
        let cpid = child_pid.load(std::sync::atomic::Ordering::SeqCst);
        assert_ne!(rpid, 0);
        assert_ne!(cpid, 0);
        let root_stat = stat_read(rpid);
        let child_stat = stat_read(cpid);
        assert!(
            root_stat.as_ref().is_ok_and(Option::is_none),
            "root {rpid} was still present (live or zombie) after unwind: {root_stat:?}"
        );
        assert!(
            child_stat.as_ref().is_ok_and(Option::is_none),
            "child {cpid} was still present (live or zombie) after unwind: {child_stat:?}"
        );
    }

    /// S2D1-R-603 (DC-LOW21-OWN-FRAME O1): `Observation::proof` builds and compares `argv[1]` on raw OS bytes
    /// (`OsStr::from_bytes`, then `canonicalize`), never through `String::from_utf8_lossy`: a raw `0xFF` byte and
    /// `U+FFFD` in its place are distinct sibling files and must never alias each other for `Proof::E2Kernel`.
    #[test]
    fn s2d1_low22_r603_proof_compares_argv1_on_raw_bytes_without_lossy_aliasing() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let node = root.join("node");
        let raw_impl = root.join(OsStr::from_bytes(b"cli-\xff.js"));
        let fffd_impl = root.join("cli-\u{FFFD}.js");
        for file in [&node, &raw_impl, &fffd_impl] {
            std::fs::write(file, b"#").unwrap();
        }
        let node = std::fs::canonicalize(&node).unwrap();
        let raw_impl = std::fs::canonicalize(&raw_impl).unwrap();
        let fffd_impl = std::fs::canonicalize(&fffd_impl).unwrap();
        assert_ne!(raw_impl, fffd_impl, "premise: distinct canonical paths");
        assert_ne!(
            std::fs::metadata(&raw_impl).unwrap().ino(),
            std::fs::metadata(&fffd_impl).unwrap().ino(),
            "premise: distinct files on disk"
        );
        let observed = |argv1: &Path| {
            let mut cmdline = node.as_os_str().as_bytes().to_vec();
            cmdline.push(0);
            cmdline.extend_from_slice(argv1.as_os_str().as_bytes());
            cmdline.push(0);
            Observation {
                samples: 1,
                k1_seen: true,
                identity: Some(Identity {
                    by: "watcher",
                    pid: 41,
                    start: Some(7),
                    exe: node.clone(),
                    cmdline,
                }),
                expected: Some((41, 7)),
                node_env: Some(false),
                ..Observation::default()
            }
        };
        let none = GateFacts::default();
        let with_fffd_argv1 = observed(&fffd_impl);
        let with_raw_argv1 = observed(&raw_impl);
        // Cross cases: U+FFFD argv[1] does NOT prove E2-kernel against the 0xFF implementation, and vice versa.
        assert!(
            with_fffd_argv1
                .proof("pi", &raw_impl, &node, &none)
                .is_err(),
            "U+FFFD argv[1] must not prove E2-kernel against raw-0xFF implementation"
        );
        assert!(
            with_raw_argv1
                .proof("pi", &fffd_impl, &node, &none)
                .is_err(),
            "raw-0xFF argv[1] must not prove E2-kernel against U+FFFD implementation"
        );
        let cross_problems = with_raw_argv1.problems("pi", &root, &fffd_impl, &node, &none);
        assert!(
            cross_problems
                .iter()
                .any(|p| p.starts_with("implementation_outside_snapshot")),
            "{cross_problems:?}"
        );
        // Exact byte matches prove E2-kernel.
        assert_eq!(
            with_raw_argv1.proof("pi", &raw_impl, &node, &none),
            Ok(Proof::E2Kernel)
        );
        assert_eq!(
            with_fffd_argv1.proof("pi", &fffd_impl, &node, &none),
            Ok(Proof::E2Kernel)
        );
    }

    /// Audit (2) / DC-LOW21-OWN-FRAME O1 (observe.rs:418): `environ_by` enters neutralisation and E2' clause ④ proof
    /// decisions (`switches`, `managed_root_seen`, `node_env`); it keeps raw OS bytes and never folds a raw `0xFF`
    /// variable name onto `U+FFFD` through `String::from_utf8_lossy`.
    #[test]
    fn s2d1_low22_environ_by_keeps_raw_os_bytes_without_lossy_aliasing() {
        let (mut child, pid, start, classes) = s2d1_fix2_k1_root();
        let raw = b"X\xff=1\0X\xef\xbf\xbd=1\0DISABLE_AUTOUPDATER=1\0DISABLE_UPDATES=1\0\
                    NODE_OPTIONS=--inspect\0PI_MANAGED_INSTALL_ROOT=/x\0";
        let reads = Faulty::bytes(pid, "environ", raw);
        let (names, switches) = environ_by(&reads, pid, start).unwrap().unwrap();
        let mut claude = Observation::default();
        claude.sample_by(
            &reads,
            pid,
            "claude",
            &classes,
            Path::new("/nonexistent-gate"),
        );
        let mut pi = Observation::default();
        pi.sample_by(&reads, pid, "pi", &classes, Path::new("/nonexistent-gate"));
        let mut non_matching = Observation::default();
        non_matching.sample_by(
            &Faulty::bytes(
                pid,
                "environ",
                b"NODE_OPTIONS\xff=1\0PI_MANAGED_INSTALL_ROOT\xff=1\0",
            ),
            pid,
            "pi",
            &classes,
            Path::new("/nonexistent-gate"),
        );
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(names.len(), 6, "{names:?}");
        assert_ne!(
            names[0], names[1],
            "raw 0xFF and U+FFFD environment variable names must not alias"
        );
        assert_eq!(switches.get("DISABLE_AUTOUPDATER"), Some(&true));
        assert_eq!(switches.get("DISABLE_UPDATES"), Some(&true));
        assert_eq!(claude.switches, Some(true));
        assert_eq!(claude.node_env, Some(true));
        assert!(pi.managed_root_seen);
        assert_eq!(pi.node_env, Some(true));
        assert!(!non_matching.managed_root_seen);
        assert_eq!(non_matching.node_env, Some(false));
    }

    /// S2D1-R-600 (kills RB1): `sample_by`'s diagnostic `argv0` read records a `cmdline` read error as a problem even
    /// when `Identity::read_by` does not run (a non-K1 process, or a watcher's `exec_time = true` closure sample).
    #[test]
    fn s2d1_low22_r600_sample_argv0_records_cmdline_read_error_without_identity_read() {
        let (mut child, pid, _start, k1_classes) = s2d1_fix2_k1_root();
        let non_k1_classes = s2d1_fix2_classes("/nonexistent-snapshot");
        let gate = Path::new("/nonexistent-gate");
        let faulty = Faulty::error(pid, "cmdline", EIO);

        let mut non_k1 = Observation::default();
        non_k1.sample_by(&faulty, pid, "claude", &non_k1_classes, gate);

        let mut watcher_sample = Observation {
            exec_time: true,
            ..Observation::default()
        };
        watcher_sample.sample_by(&faulty, pid, "claude", &k1_classes, gate);

        drop(child.stdin.take());
        child.wait().unwrap();

        let needle = format!("/proc/{pid}/cmdline");
        for (label, o) in [("non-K1", &non_k1), ("exec_time", &watcher_sample)] {
            assert!(
                o.problems.iter().any(|p| p.contains(&needle)),
                "{label}: expected {needle} problem, got {:?}",
                o.problems
            );
            let verdict = s2d1_fix2_verdict_problems(o);
            assert!(
                verdict.iter().any(|p| p.contains(&needle)),
                "{label}: expected {needle} in verdict problems, got {verdict:?}"
            );
            let argv0 = o.procs.get(&pid).map(|p| p.argv0.clone());
            assert!(
                argv0
                    .as_ref()
                    .is_some_and(|a| a.len() == 1 && a[0].starts_with("unreadable: ")),
                "{label}: {argv0:?}"
            );
            assert!(o.identity.is_none() && !o.k1_seen, "{label}");
        }
    }

    /// S2D1-R-601 (kills RB8): on the non-watcher `sample_by` path (`!exec_time`), `k1_seen` is set only when
    /// `Identity::read_by` yields `Ok(Some(identity))`; both a `cmdline` read error (`Err`) and a vanished root
    /// (`Ok(None)` via ENOENT) keep `!k1_seen && identity.is_none()` and report `implementation_not_observed`.
    #[test]
    fn s2d1_low22_r601_sample_by_does_not_mark_k1_seen_without_identity() {
        let (mut child, pid, _start, classes) = s2d1_fix2_k1_root();
        let gate = Path::new("/nonexistent-gate");

        let mut on_err = Observation::default();
        on_err.sample_by(
            &Faulty::error(pid, "cmdline", EIO),
            pid,
            "claude",
            &classes,
            gate,
        );

        let mut on_gone = Observation::default();
        on_gone.sample_by(
            &Faulty::error(pid, "cmdline", ENOENT),
            pid,
            "claude",
            &classes,
            gate,
        );

        let mut on_ok = Observation::default();
        on_ok.sample_by(&Faulty::default(), pid, "claude", &classes, gate);

        drop(child.stdin.take());
        child.wait().unwrap();

        for (label, o) in [("cmdline EIO", &on_err), ("cmdline ENOENT", &on_gone)] {
            assert!(
                o.identity.is_none() && !o.k1_seen,
                "{label}: k1_seen={} identity={:?}",
                o.k1_seen,
                o.identity
            );
            let problems = o.problems(
                "claude",
                &classes.snapshot,
                Path::new("/usr/bin/perl"),
                Path::new("/y"),
                &GateFacts::default(),
            );
            assert!(
                problems
                    .iter()
                    .any(|p| p.starts_with("implementation_not_observed")),
                "{label}: {problems:?}"
            );
        }
        assert!(
            on_err
                .problems
                .iter()
                .any(|p| p.contains(&format!("/proc/{pid}/cmdline"))),
            "{:?}",
            on_err.problems
        );
        assert!(on_ok.k1_seen && on_ok.identity.as_ref().is_some_and(|i| i.by == "sample"));
    }

    /// S2D1-R-604 (kills RB4; DC-LOW21-OWN-FRAME O1): `Classes::of` compares paths on raw OS bytes, so a raw `0xFF`
    /// byte in any configured root (`snapshot`, `owned`, `home`, `xdg_config`, `xdg_cache`, `extensions`) never aliases
    /// a sibling path holding `U+FFFD` in its place, and vice versa.
    #[test]
    fn s2d1_low22_r604_classes_of_compares_paths_on_raw_bytes_without_lossy_aliasing() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let p = |b: &[u8]| PathBuf::from(OsStr::from_bytes(b));
        let raw_classes = Classes {
            snapshot: p(b"/s/snap-\xff"),
            owned: vec![p(b"/o/own-\xff")],
            home: p(b"/h/user-\xff"),
            xdg_config: p(b"/c/cfg-\xff"),
            xdg_cache: p(b"/k/cache-\xff"),
            extensions: vec![("pi".to_owned(), p(b"/e/ext-\xff"))],
        };
        let fffd_classes = Classes {
            snapshot: PathBuf::from("/s/snap-\u{FFFD}"),
            owned: vec![PathBuf::from("/o/own-\u{FFFD}")],
            home: PathBuf::from("/h/user-\u{FFFD}"),
            xdg_config: PathBuf::from("/c/cfg-\u{FFFD}"),
            xdg_cache: PathBuf::from("/k/cache-\u{FFFD}"),
            extensions: vec![("pi".to_owned(), PathBuf::from("/e/ext-\u{FFFD}"))],
        };
        let cases: [(&str, PathBuf, PathBuf, ExeClass); 6] = [
            (
                "K1 snapshot",
                p(b"/s/snap-\xff/bin/claude"),
                PathBuf::from("/s/snap-\u{FFFD}/bin/claude"),
                ExeClass::K1,
            ),
            (
                "K0 owned",
                p(b"/o/own-\xff/tmp/tool"),
                PathBuf::from("/o/own-\u{FFFD}/tmp/tool"),
                ExeClass::K0,
            ),
            (
                "K3 user install",
                p(b"/h/user-\xff/.local/bin/claude"),
                PathBuf::from("/h/user-\u{FFFD}/.local/bin/claude"),
                ExeClass::K3,
            ),
            (
                "K4a xdg_config",
                p(b"/c/cfg-\xff/tool"),
                PathBuf::from("/c/cfg-\u{FFFD}/tool"),
                ExeClass::K4a,
            ),
            (
                "K4a xdg_cache",
                p(b"/k/cache-\xff/tool"),
                PathBuf::from("/k/cache-\u{FFFD}/tool"),
                ExeClass::K4a,
            ),
            (
                "K4a extension",
                p(b"/e/ext-\xff/helper"),
                PathBuf::from("/e/ext-\u{FFFD}/helper"),
                ExeClass::K4a,
            ),
        ];
        for (label, raw_path, fffd_path, expected) in cases {
            assert_eq!(
                raw_classes.of("pi", &raw_path),
                expected,
                "{label}: exact raw 0xFF match"
            );
            assert_eq!(
                fffd_classes.of("pi", &fffd_path),
                expected,
                "{label}: exact U+FFFD match"
            );
            assert_eq!(
                raw_classes.of("pi", &fffd_path),
                ExeClass::K4b,
                "{label}: U+FFFD path must not alias raw-0xFF root"
            );
            assert_eq!(
                fffd_classes.of("pi", &raw_path),
                ExeClass::K4b,
                "{label}: raw-0xFF path must not alias U+FFFD root"
            );
        }
    }

    /// Audit (2) / DC-LOW21-OWN-FRAME O1 (observe.rs:192): `real_uid_by` enters the `may_be_ours` ownership decision;
    /// it parses `/proc/<pid>/status` strictly from raw OS bytes as an ASCII decimal `u32` (never via
    /// `String::from_utf8_lossy`), tolerating non-UTF-8 bytes in `Name:` while rejecting non-numeric or lossy `Uid:`
    /// values.
    #[test]
    fn s2d1_low22_real_uid_parses_raw_status_bytes_without_lossy_conversion() {
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        assert_eq!(
            real_uid_by(
                &Faulty::bytes(
                    me,
                    "status",
                    b"Name:\tw\xffr\nUid:\t1000\t1000\t1000\t1000\n"
                ),
                me,
                start
            ),
            Ok(Some(1000))
        );
        assert_eq!(
            real_uid_by(
                &Faulty::bytes(
                    me,
                    "status",
                    b"Name:\tUid:\t0\nUid:\t2042\t2042\t2042\t2042\n"
                ),
                me,
                start
            ),
            Ok(Some(2042))
        );
        for bad in [
            &b"Name:\tx\nUid:\t1000\xff\t1000\t1000\t1000\n"[..],
            &b"Name:\tx\nUid:\t1000\xef\xbf\xbd\t1000\t1000\t1000\n"[..],
            &b"Name:\tx\nUid:\t\n"[..],
            &b"Name:\tx\n"[..],
        ] {
            let got = real_uid_by(&Faulty::bytes(me, "status", bad), me, start);
            assert!(
                got.as_ref()
                    .is_err_and(|p| p.contains(&format!("/proc/{me}/status"))),
                "{bad:?}: {got:?}"
            );
        }
        assert!(real_uid(me, start).unwrap().is_some());
        assert_eq!(may_be_ours(me, start), Ok(true));
    }

    /// LOW22-R-101: `real_uid_by` fails closed on the whole `Uid:` line — exactly four fields, each a strict ASCII
    /// decimal `u32`, returning the real (first) UID; any truncated, malformed, extra-field, overflowing, duplicate or
    /// missing `Uid:` line is an `Err` naming the line, never `Ok(Some(_))`.
    #[test]
    fn s2d1_low22_fix1_r101_real_uid_by_validates_whole_four_field_uid_line() {
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        let check = |status: &[u8]| real_uid_by(&Faulty::bytes(me, "status", status), me, start);

        // Valid four-field lines where real and effective UIDs differ: the REAL (first) UID is returned.
        for (label, status, expected) in [
            (
                "real != effective (setuid root)",
                &b"Name:\tx\xff\nUid:\t1000\t0\t2000\t3000\n"[..],
                1000u32,
            ),
            (
                "real 0 != effective 123",
                &b"Name:\tx\xff\nUid:\t0\t123\t9\t12\n"[..],
                0u32,
            ),
            (
                "real u32::MAX != effective",
                &b"Uid:\t4294967295\t1000\t0\t65534\n"[..],
                u32::MAX,
            ),
        ] {
            assert_eq!(check(status), Ok(Some(expected)), "{label}");
        }

        // Reviewer matrix + whole-line boundary matrix: every malformed Uid: line fails closed and names the line.
        let malformed: &[(&str, &[u8], &str)] = &[
            (
                "truncated one-field line",
                b"Name:\tx\nUid:\t11\n",
                "Uid:\t11",
            ),
            (
                "truncated two-field line",
                b"Name:\tx\nUid:\t11\t12\n",
                "Uid:\t11\t12",
            ),
            (
                "truncated three-field line",
                b"Name:\tx\nUid:\t11\t12\t13\n",
                "Uid:\t11\t12\t13",
            ),
            (
                "non-numeric second field",
                b"Name:\tx\nUid:\t12\tX\t3\t4\n",
                "Uid:\t12\tX\t3\t4",
            ),
            (
                "non-numeric third field",
                b"Name:\tx\nUid:\t12\t13\tX\t4\n",
                "Uid:\t12\t13\tX\t4",
            ),
            (
                "non-numeric fourth field",
                b"Name:\tx\nUid:\t12\t13\t14\tX\n",
                "Uid:\t12\t13\t14\tX",
            ),
            (
                "non-UTF-8 byte in second field",
                b"Name:\tx\nUid:\t12\t13\xff\t14\t15\n",
                "Uid:\t12\t13\u{fffd}\t14\t15",
            ),
            (
                "five fields",
                b"Name:\tx\nUid:\t1\t2\t3\t4\t5\n",
                "Uid:\t1\t2\t3\t4\t5",
            ),
            (
                "overflow 4294967296 in first field",
                b"Name:\tx\nUid:\t4294967296\t0\t0\t0\n",
                "Uid:\t4294967296\t0\t0\t0",
            ),
            (
                "overflow 4294967296 in fourth field",
                b"Name:\tx\nUid:\t1\t2\t3\t4294967296\n",
                "Uid:\t1\t2\t3\t4294967296",
            ),
            (
                "signed plus first field",
                b"Uid:\t+1\t0\t0\t0\n",
                "Uid:\t+1\t0\t0\t0",
            ),
            (
                "negative second field",
                b"Uid:\t1\t-2\t0\t0\n",
                "Uid:\t1\t-2\t0\t0",
            ),
            (
                "non-ASCII whitespace U+00A0",
                b"Uid:\t1\xc2\xa02\t3\t4\n",
                "Uid:\t1\u{a0}2\t3\t4",
            ),
            ("empty Uid line", b"Name:\tx\nUid:\t\t\n", "Uid:\t\t"),
            (
                "duplicate Uid line",
                b"Uid:\t1\t2\t3\t4\nUid:\t5\t6\t7\t8\n",
                "Uid:\t5\t6\t7\t8",
            ),
        ];
        let proc_path = format!("/proc/{me}/status");
        for &(label, status, expected_line) in malformed {
            let got = check(status);
            let err = got.expect_err(&format!("{label}: expected Err, got Ok"));
            assert!(
                err.contains(&proc_path),
                "{label}: error must name {proc_path}: {err}"
            );
            let quoted = format!("{expected_line:?}");
            assert!(
                err.contains(&quoted),
                "{label}: error must name offending Uid line {quoted}: {err}"
            );
        }

        let missing = check(b"Name:\tx\n");
        let missing_err = missing.expect_err("missing Uid line must be Err");
        assert!(
            missing_err.contains(&proc_path) && missing_err.contains("Uid"),
            "missing Uid line error must name status path and Uid: {missing_err}"
        );
    }

    /// LOW22-R-102 (kills V6): `NODE_PATH`-only environment samples set `node_env == Some(true)` (for both `pi` and
    /// `claude`), and `node_env == Some(true)` latches across subsequent clean samples.
    #[test]
    fn s2d1_low22_fix1_r102_environ_node_path_only_and_cross_sample_latch() {
        struct SyntheticEnv<'a> {
            env: &'a [u8],
        }
        impl Reads for SyntheticEnv<'_> {
            fn pids(&self) -> Result<Vec<u32>, String> {
                Ok(vec![41])
            }
            fn read(&self, _pid: u32, file: &str) -> io::Result<Vec<u8>> {
                Ok(match file {
                    "stat" => b"41 (node) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7\n".to_vec(),
                    "cmdline" => b"/low22-fix1/snap/node\0/low22-fix1/snap/cli\0".to_vec(),
                    "maps" => Vec::new(),
                    "environ" => self.env.to_vec(),
                    other => panic!("unexpected proc read: {other}"),
                })
            }
            fn link(&self, _pid: u32, _link: &str) -> io::Result<PathBuf> {
                Ok(PathBuf::from("/low22-fix1/snap/node"))
            }
        }

        let classes = Classes {
            snapshot: PathBuf::from("/low22-fix1/snap"),
            owned: Vec::new(),
            home: PathBuf::from("/low22-fix1/home"),
            xdg_config: PathBuf::from("/low22-fix1/cfg"),
            xdg_cache: PathBuf::from("/low22-fix1/cache"),
            extensions: Vec::new(),
        };
        let gate = Path::new("/low22-fix1/gate");

        // Positive NODE_PATH-only samples (no NODE_OPTIONS present).
        for (label, env) in [
            ("NODE_PATH with value", &b"NODE_PATH=/x\0"[..]),
            (
                "NODE_PATH with raw 0xFF byte value",
                &b"NODE_PATH=\xff\0"[..],
            ),
            ("NODE_PATH bare name", &b"NODE_PATH\0"[..]),
        ] {
            let reads = SyntheticEnv { env };
            for agent in ["pi", "claude"] {
                let mut obs = Observation::default();
                obs.sample_by(&reads, 41, agent, &classes, gate);
                assert!(
                    obs.problems.is_empty() && obs.k1_seen,
                    "{label} ({agent}): problems={:?} k1_seen={}",
                    obs.problems,
                    obs.k1_seen
                );
                assert_eq!(
                    obs.node_env,
                    Some(true),
                    "{label} ({agent}): NODE_PATH-only environ must set node_env=Some(true)"
                );
            }
        }

        // Cross-sample latch: clean -> NODE_PATH-only -> clean stays latched at Some(true).
        let clean = SyntheticEnv {
            env: b"HOME=/tmp\0",
        };
        let node_path_only = SyntheticEnv {
            env: b"NODE_PATH=/x\0",
        };
        for agent in ["pi", "claude"] {
            let mut latched = Observation::default();
            latched.sample_by(&clean, 41, agent, &classes, gate);
            assert_eq!(
                latched.node_env,
                Some(false),
                "{agent}: initial clean sample must be Some(false)"
            );
            latched.sample_by(&node_path_only, 41, agent, &classes, gate);
            assert_eq!(
                latched.node_env,
                Some(true),
                "{agent}: NODE_PATH-only sample must latch node_env to Some(true)"
            );
            latched.sample_by(&clean, 41, agent, &classes, gate);
            assert_eq!(
                latched.node_env,
                Some(true),
                "{agent}: node_env must stay latched Some(true) on later clean sample"
            );
            assert!(
                latched.problems.is_empty(),
                "{agent}: unexpected problems: {:?}",
                latched.problems
            );
        }

        // Non-matching raw/replacement/prefix names do not trigger NODE_PATH.
        let non_matching = SyntheticEnv {
            env: b"NODE_PATH\xff=1\0NODE_PATH\xef\xbf\xbd=1\0NODE_PATH_EXTRA=1\0",
        };
        let mut neg = Observation::default();
        neg.sample_by(&non_matching, 41, "pi", &classes, gate);
        assert!(neg.problems.is_empty(), "{:?}", neg.problems);
        assert_eq!(neg.node_env, Some(false));
    }

    /// LOW22-R-103 (kills V8): `Observation::proof` canonicalizes `argv[1]` so a symlink pointing to a raw non-UTF-8
    /// implementation proves `Proof::E2Kernel` against that implementation, while never aliasing a sibling `U+FFFD`
    /// implementation.
    #[test]
    fn s2d1_low22_fix1_r103_proof_canonicalizes_symlink_to_raw_non_utf8_impl() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let node = root.join("node");
        let raw_impl = root.join(OsStr::from_bytes(b"cli-\xff.js"));
        let fffd_impl = root.join("cli-\u{FFFD}.js");
        for file in [&node, &raw_impl, &fffd_impl] {
            std::fs::write(file, b"#").unwrap();
        }
        let node = std::fs::canonicalize(&node).unwrap();
        let raw_impl = std::fs::canonicalize(&raw_impl).unwrap();
        let fffd_impl = std::fs::canonicalize(&fffd_impl).unwrap();
        let link = root.join("pi-symlink.js");
        symlink(&raw_impl, &link).unwrap();
        assert_ne!(link, raw_impl, "premise: symlink path is uncanonicalized");
        assert_eq!(
            std::fs::canonicalize(&link).unwrap(),
            raw_impl,
            "premise: symlink resolves to raw non-UTF-8 implementation"
        );

        let mut cmdline = node.as_os_str().as_bytes().to_vec();
        cmdline.push(0);
        cmdline.extend_from_slice(link.as_os_str().as_bytes());
        cmdline.push(0);
        let obs = Observation {
            samples: 1,
            k1_seen: true,
            identity: Some(Identity {
                by: "watcher",
                pid: 41,
                start: Some(7),
                exe: node.clone(),
                cmdline,
            }),
            expected: Some((41, 7)),
            node_env: Some(false),
            ..Observation::default()
        };
        let none = GateFacts::default();
        assert_eq!(
            obs.proof("pi", &raw_impl, &node, &none),
            Ok(Proof::E2Kernel),
            "symlink argv[1] to raw non-UTF-8 implementation must prove E2-kernel after canonicalize"
        );
        assert!(
            obs.proof("pi", &fffd_impl, &node, &none).is_err(),
            "symlink to raw-0xFF implementation must not prove U+FFFD implementation"
        );
    }

    /// LOW22-R-104 (kills V9 and V10): `real_uid_by` returns the real (first) UID when real and effective UIDs differ,
    /// accepts `u32::MAX` (`4294967295`), and rejects decimal overflow (`4294967296`) without wrapping.
    #[test]
    fn s2d1_low22_fix1_r104_real_uid_distinct_fields_and_u32_boundary() {
        let me = std::process::id();
        let start = stat_read(me).unwrap().unwrap().start;
        let check = |status: &[u8]| real_uid_by(&Faulty::bytes(me, "status", status), me, start);

        // Distinct real vs effective UIDs (kills V10: returning second field after validating first).
        for (uid, eff) in [
            (0u32, 123u32),
            (1000, 0),
            (65534, 65535),
            (u32::MAX - 1, u32::MAX - 123),
            (u32::MAX, 123),
        ] {
            let mut status = b"Name:\tx\xff\n".to_vec();
            status.extend_from_slice(format!("Uid:\t{uid}\t{eff}\t9\t12\n").as_bytes());
            assert_eq!(
                check(&status),
                Ok(Some(uid)),
                "must return real UID {uid}, not effective UID {eff}"
            );
        }

        // u32 decimal overflow (kills V9: wrapping_mul / wrapping_add).
        let proc_path = format!("/proc/{me}/status");
        for overflow in [
            &b"Name:\tx\nUid:\t4294967296\t0\t0\t0\n"[..],
            &b"Name:\tx\nUid:\t42949672960\t0\t0\t0\n"[..],
        ] {
            let got = check(overflow);
            assert!(
                got.as_ref().is_err_and(|p| p.contains(&proc_path)),
                "overflow Uid must be Err naming {proc_path}: {got:?}"
            );
        }
    }

    /// LOW22-R-101: `may_be_ours_by` surfaces any `real_uid_by` error (malformed `Uid:` line on the target or on `me`)
    /// as `Err` naming the offending line, never silently excluding the process as `Ok(false)`.
    #[test]
    fn s2d1_low22_fix1_r101_may_be_ours_surfaces_real_uid_err() {
        struct PairReads<'a> {
            me_status: &'a [u8],
            target_status: Option<&'a [u8]>,
        }
        impl Reads for PairReads<'_> {
            fn pids(&self) -> Result<Vec<u32>, String> {
                Ok(vec![10, 41])
            }
            fn read(&self, pid: u32, file: &str) -> io::Result<Vec<u8>> {
                match (pid, file) {
                    (10, "stat") => {
                        Ok(b"10 (test) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 5\n".to_vec())
                    }
                    (41, "stat") => {
                        Ok(b"41 (proc) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7\n".to_vec())
                    }
                    (10, "status") => Ok(self.me_status.to_vec()),
                    (41, "status") => match self.target_status {
                        Some(s) => Ok(s.to_vec()),
                        None => Err(io::Error::from_raw_os_error(ENOENT)),
                    },
                    other => panic!("unexpected proc read: {other:?}"),
                }
            }
            fn link(&self, _pid: u32, _link: &str) -> io::Result<PathBuf> {
                panic!("unexpected proc link")
            }
        }

        let valid_me = b"Name:\ttest\nUid:\t1000\t1000\t1000\t1000\n";
        for (label, bad_status, expected_line) in [
            ("truncated one-field line", &b"Uid:\t11\n"[..], "Uid:\t11"),
            (
                "non-numeric second field",
                &b"Uid:\t12\tX\t3\t4\n"[..],
                "Uid:\t12\tX\t3\t4",
            ),
            (
                "five fields",
                &b"Uid:\t1\t2\t3\t4\t5\n"[..],
                "Uid:\t1\t2\t3\t4\t5",
            ),
            (
                "overflow 4294967296",
                &b"Uid:\t4294967296\t0\t0\t0\n"[..],
                "Uid:\t4294967296\t0\t0\t0",
            ),
        ] {
            let reads = PairReads {
                me_status: valid_me,
                target_status: Some(bad_status),
            };
            let err = may_be_ours_by(&reads, 10, 41, 7).expect_err(&format!(
                "{label}: must surface Err, never silently exclude"
            ));
            let quoted = format!("{expected_line:?}");
            assert!(
                err.contains("/proc/41/status") && err.contains(&quoted),
                "{label}: {err}"
            );
        }

        let bad_me = PairReads {
            me_status: b"Uid:\t1000\n",
            target_status: Some(b"Uid:\t1000\t1000\t1000\t1000\n"),
        };
        let me_err = may_be_ours_by(&bad_me, 10, 41, 7).expect_err("bad me status must err");
        assert!(
            me_err.contains("/proc/10/status") && me_err.contains("\"Uid:\\t1000\""),
            "{me_err}"
        );

        // Setuid target (real == ours, effective == 0) stays ours.
        let setuid = PairReads {
            me_status: valid_me,
            target_status: Some(b"Uid:\t1000\t0\t0\t0\n"),
        };
        assert_eq!(may_be_ours_by(&setuid, 10, 41, 7), Ok(true));

        // Different real UID (even if effective == ours) is provably not ours.
        let other_real = PairReads {
            me_status: valid_me,
            target_status: Some(b"Uid:\t2000\t1000\t1000\t1000\n"),
        };
        assert_eq!(may_be_ours_by(&other_real, 10, 41, 7), Ok(false));

        // Gone target status (ENOENT) stays "may be ours".
        let gone_target = PairReads {
            me_status: valid_me,
            target_status: None,
        };
        assert_eq!(may_be_ours_by(&gone_target, 10, 41, 7), Ok(true));
    }

    /// LOW22-R-100 (kills M-R100-LossyKey): K4a records merge across rounds on raw OS path bytes
    /// `(family, path.as_os_str().as_bytes(), sha256)` and render lossily only on output. Two files with identical
    /// content and different inodes, one holding a raw `0xFF` byte and one `U+FFFD` in its place, remain two distinct
    /// records after merging, each with its own process; the same raw `0xFF` path across two attempts merges into one
    /// record carrying both attempts.
    #[test]
    fn s2d1_low25_r100_k4a_merge_keeps_distinct_raw_paths_separate() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let raw = root.join(OsStr::from_bytes(b"cli-\xff.js"));
        let utf = root.join("cli-\u{FFFD}.js");
        for path in [&raw, &utf] {
            std::fs::write(path, b"identical contents").unwrap();
        }
        assert_ne!(
            std::fs::metadata(&raw).unwrap().ino(),
            std::fs::metadata(&utf).unwrap().ino(),
            "premise: distinct inodes"
        );
        assert_ne!(
            std::fs::canonicalize(&raw).unwrap(),
            std::fs::canonicalize(&utf).unwrap(),
            "premise: distinct canonical paths"
        );
        assert_eq!(
            raw.to_string_lossy(),
            utf.to_string_lossy(),
            "premise: both paths render to the same lossy string"
        );

        let classes = Classes {
            snapshot: "/nonexistent-snap".into(),
            owned: Vec::new(),
            home: "/nonexistent-home".into(),
            xdg_config: root.clone(),
            xdg_cache: "/nonexistent-cache".into(),
            extensions: Vec::new(),
        };
        let raw_image = Mapped::new(raw.clone(), false);
        let utf_image = Mapped::new(utf.clone(), false);
        assert_eq!(
            image_class(&classes, "pi", &raw_image, None),
            Ok(ExeClass::K4a)
        );
        assert_eq!(
            image_class(&classes, "pi", &utf_image, None),
            Ok(ExeClass::K4a)
        );
        let sha_raw = image_sha256(&raw_image);
        let sha_utf = image_sha256(&utf_image);
        assert_eq!(sha_raw.len(), 64);
        assert_eq!(sha_raw, sha_utf, "premise: identical file content sha256");

        // Reviewer probe: two distinct raw images in one observation -> two records after merge, each with its own pid.
        let mut o = Observation::default();
        for (pid, image, sha) in [
            (41u32, raw_image.clone(), sha_raw.clone()),
            (42u32, utf_image.clone(), sha_utf.clone()),
        ] {
            o.images.insert(
                (image, "K4a".to_owned()),
                (sha, Some(root.clone()), vec![pid]),
            );
            o.procs.insert(
                pid,
                Proc {
                    ppid: 1,
                    chain: vec![pid],
                    argv0: vec![format!("proc-{pid}")],
                },
            );
        }
        assert_eq!(o.images.len(), 2, "premise: two raw images");
        assert_eq!(
            o.user_config_derived("pi").len(),
            2,
            "premise: two per-observation records"
        );
        let merged = user_config_derived_by_family(&[("a-1", "pi", &o)]);
        let rows = merged["pi"].as_array().unwrap();
        assert_eq!(
            rows.len(),
            2,
            "two distinct raw K4a paths must remain two records after merge: {merged:#}"
        );
        let mut pid_groups: Vec<Vec<u64>> = rows
            .iter()
            .map(|r| {
                assert_eq!(r["path"], raw.to_string_lossy().as_ref());
                assert_eq!(r["sha256"], sha_raw);
                assert_eq!(r["deleted"], false);
                r["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        assert_eq!(p["attempt"], "a-1");
                        p["pid"].as_u64().unwrap()
                    })
                    .collect()
            })
            .collect();
        pid_groups.sort();
        assert_eq!(
            pid_groups,
            vec![vec![41], vec![42]],
            "each merged record must carry only its own process: {merged:#}"
        );

        // Cross-attempt merge: same raw 0xFF path across a-1 and a-3 merges into one record; U+FFFD in a-2 stays separate.
        let make_obs = |image: Mapped, sha: String, pid: u32| {
            let mut obs = Observation::default();
            obs.images.insert(
                (image, "K4a".to_owned()),
                (sha, Some(root.clone()), vec![pid]),
            );
            obs.procs.insert(
                pid,
                Proc {
                    ppid: 1,
                    chain: vec![pid],
                    argv0: vec![format!("proc-{pid}")],
                },
            );
            obs
        };
        let o1 = make_obs(raw_image.clone(), sha_raw.clone(), 41);
        let o2 = make_obs(utf_image, sha_utf, 42);
        let o3 = make_obs(raw_image, sha_raw, 43);
        let cross = user_config_derived_by_family(&[
            ("a-1", "pi", &o1),
            ("a-2", "pi", &o2),
            ("a-3", "pi", &o3),
            ("a-4", "claude", &o1),
        ]);
        let pi_rows = cross["pi"].as_array().unwrap();
        assert_eq!(
            pi_rows.len(),
            2,
            "raw 0xFF across a-1/a-3 merges while U+FFFD in a-2 stays separate: {cross:#}"
        );
        let mut cross_groups: Vec<Vec<(String, u64)>> = pi_rows
            .iter()
            .map(|r| {
                r["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        (
                            p["attempt"].as_str().unwrap().to_owned(),
                            p["pid"].as_u64().unwrap(),
                        )
                    })
                    .collect()
            })
            .collect();
        cross_groups.sort();
        assert_eq!(
            cross_groups,
            vec![
                vec![("a-1".to_owned(), 41), ("a-3".to_owned(), 43)],
                vec![("a-2".to_owned(), 42)],
            ],
            "{cross:#}"
        );
        assert_eq!(
            cross["claude"].as_array().unwrap().len(),
            1,
            "different family must stay in its own bucket: {cross:#}"
        );
    }

    /// LOW22-R-105 (kills M-R105-Components): `GateFacts::verified` compares the recorded `implementation.path`
    /// byte-exactly (`as_os_str().as_bytes()`) against the canonical implementation path the producer writes: interior
    /// `./`, trailing `/`, double slash `//`, lossy `U+FFFD` against raw `0xFF`, and non-strings are all rejected; exact
    /// canonical bytes pass.
    #[test]
    fn s2d1_low25_r105_gate_verified_compares_implementation_path_byte_exact() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let ascii = root.join("cli.js");
        let raw = root.join(OsStr::from_bytes(b"cli-\xff.js"));
        let utf = root.join("cli-\u{FFFD}.js");
        for path in [&ascii, &raw, &utf] {
            std::fs::write(path, b"#!/usr/bin/env node\n").unwrap();
        }
        let verify = |recorded_path: Value, imp: &Path| -> Result<(), Vec<String>> {
            let m = std::fs::metadata(imp).unwrap();
            let rec = json!({
                "outcome": "verified",
                "plan": "E2",
                "implementation": {
                    "path": recorded_path,
                    "dev": m.dev(),
                    "ino": m.ino(),
                    "ctime_sec": m.ctime(),
                    "ctime_nsec": m.ctime_nsec(),
                }
            });
            let file = root.join("gate.jsonl");
            std::fs::write(&file, serde_json::to_vec(&rec).unwrap()).unwrap();
            GateFacts::read(&file, imp).verified("E2", imp)
        };

        // Exact canonical bytes pass.
        assert_eq!(
            verify(json!(ascii.to_str().unwrap()), &ascii),
            Ok(()),
            "exact canonical ASCII bytes must pass"
        );
        assert_eq!(
            verify(json!(utf.to_str().unwrap()), &utf),
            Ok(()),
            "exact canonical UTF-8 bytes must pass"
        );

        // Counterexamples: interior `./`, trailing `/`, double `//`, U+FFFD vs raw 0xFF, non-string.
        let mut wrong = Vec::new();
        for (label, value, imp) in [
            (
                "interior ./ (ASCII)",
                json!(format!("{}/./cli.js", root.display())),
                ascii.as_path(),
            ),
            (
                "interior ./ (UTF-8)",
                json!(format!("{}/./cli-\u{FFFD}.js", root.display())),
                utf.as_path(),
            ),
            (
                "trailing / (ASCII)",
                json!(format!("{}/", ascii.display())),
                ascii.as_path(),
            ),
            (
                "trailing / (UTF-8)",
                json!(format!("{}/", utf.display())),
                utf.as_path(),
            ),
            (
                "double slash //",
                json!(format!("{}//cli.js", root.display())),
                ascii.as_path(),
            ),
            (
                "U+FFFD record against raw 0xFF path",
                json!(utf.to_str().unwrap()),
                raw.as_path(),
            ),
            ("non-string path", json!(51), ascii.as_path()),
        ] {
            match verify(value, imp) {
                Ok(()) => wrong.push(format!("{label}: unexpectedly accepted")),
                Err(err) if !err.iter().any(|m| m.contains("implementation.path")) => {
                    wrong.push(format!(
                        "{label}: expected implementation.path error, got {err:?}"
                    ));
                }
                Err(_) => {}
            }
        }
        assert!(
            wrong.is_empty(),
            "non-exact implementation.path counterexamples failed: {wrong:?}"
        );
    }

    /// Key audit O1 fix (kills M-Audit-Argv0Lossy): `Observation::sample_by` deduplicates `Proc::argv0` on raw OS bytes
    /// (distinct from read errors) and renders lossily only on output, so raw `0xFF` and `U+FFFD` in `argv[0]` are not
    /// collapsed into one entry, while identical raw bytes still deduplicate.
    #[test]
    fn s2d1_low25_audit_argv0_dedups_on_raw_bytes() {
        struct CmdlineReads {
            cmdline: io::Result<Vec<u8>>,
        }
        impl Reads for CmdlineReads {
            fn pids(&self) -> Result<Vec<u32>, String> {
                Ok(vec![41])
            }
            fn read(&self, pid: u32, file: &str) -> io::Result<Vec<u8>> {
                assert_eq!(pid, 41);
                match file {
                    "stat" => Ok(b"41 (tool) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7\n".to_vec()),
                    "cmdline" => match &self.cmdline {
                        Ok(b) => Ok(b.clone()),
                        Err(e) => Err(io::Error::from_raw_os_error(
                            e.raw_os_error().unwrap_or(EACCES),
                        )),
                    },
                    "maps" => Ok(Vec::new()),
                    "environ" => Ok(b"PATH=/usr/bin\0".to_vec()),
                    other => panic!("unexpected read: {other}"),
                }
            }
            fn link(&self, _pid: u32, _link: &str) -> io::Result<PathBuf> {
                Ok(PathBuf::from("/low25/snap/bin/tool"))
            }
        }

        let classes = Classes {
            snapshot: "/low25/snap".into(),
            owned: Vec::new(),
            home: "/low25/home".into(),
            xdg_config: "/low25/cfg".into(),
            xdg_cache: "/low25/cache".into(),
            extensions: Vec::new(),
        };
        let gate = Path::new("/low25/gate");
        let mut o = Observation {
            exec_time: true,
            ..Observation::default()
        };

        // Sample 1: raw 0xFF argv[0].
        o.sample_by(
            &CmdlineReads {
                cmdline: Ok(b"tool-\xff\0--a\0".to_vec()),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        // Sample 2: same raw 0xFF argv[0] -> deduplicated.
        o.sample_by(
            &CmdlineReads {
                cmdline: Ok(b"tool-\xff\0--b\0".to_vec()),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        assert_eq!(o.procs[&41].argv0.len(), 1, "{:?}", o.procs[&41].argv0);

        // Sample 3: U+FFFD argv[0] -> different raw bytes, must NOT collapse with 0xFF.
        o.sample_by(
            &CmdlineReads {
                cmdline: Ok(b"tool-\xef\xbf\xbd\0--a\0".to_vec()),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        assert_eq!(
            o.procs[&41].argv0,
            vec!["tool-\u{FFFD}", "tool-\u{FFFD}"],
            "distinct raw argv[0] bytes (0xFF vs U+FFFD) must not collapse on lossy rendering"
        );

        // Sample 4 & 5: literal "unreadable: PermissionDenied" argv[0] vs actual EACCES read error stay distinct;
        // repeated EACCES still deduplicates.
        o.sample_by(
            &CmdlineReads {
                cmdline: Ok(b"unreadable: PermissionDenied\0".to_vec()),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        o.sample_by(
            &CmdlineReads {
                cmdline: Err(io::Error::from_raw_os_error(EACCES)),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        o.sample_by(
            &CmdlineReads {
                cmdline: Err(io::Error::from_raw_os_error(EACCES)),
            },
            41,
            "pi",
            &classes,
            gate,
        );
        assert_eq!(
            o.procs[&41].argv0,
            vec![
                "tool-\u{FFFD}",
                "tool-\u{FFFD}",
                "unreadable: PermissionDenied",
                "unreadable: PermissionDenied",
            ],
            "literal argv[0] must not collide with unreadable diagnostic marker"
        );
    }
}
