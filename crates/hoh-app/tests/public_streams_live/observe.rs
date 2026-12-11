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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the watcher reads the root's exe before its first K1 exe (S2D2-RCA-001: the identity at exec time,
/// before the agent's code can rewrite its arguments).
pub const EXEC_POLL: Duration = Duration::from_millis(1);
/// The least time between two closure samples of the watcher (S2D2-RCA-008: short processes; one sample reads every
/// `/proc/<pid>/stat` and the observation set's maps).
pub const CLOSURE_EVERY: Duration = Duration::from_millis(20);

/// `(ppid, starttime)` of `pid` from `/proc/<pid>/stat`, or none when it is gone.
pub fn stat(pid: u32) -> Option<(u32, u64)> {
    let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let rest = hoh_agents::identity::after_command_name(&raw)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the command name: state(0) ppid(1) ... starttime is field 22 of the line, index 19 here.
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

/// Whether `pid` with `start` is alive and not a zombie.
pub fn alive(pid: u32, start: u64) -> bool {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(rest) = hoh_agents::identity::after_command_name(&raw) else {
        return false;
    };
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields.first().is_some_and(|s| *s != "Z")
        && fields.get(19).and_then(|s| s.parse::<u64>().ok()) == Some(start)
}

/// `root` and every process descending from it, from one scan of /proc.
pub fn tree(root: u32) -> Vec<u32> {
    tree_parents(root).into_iter().map(|(pid, _)| pid).collect()
}

/// [`tree`] with each process's parent (`root`'s own included).
pub fn tree_parents(root: u32) -> Vec<(u32, u32)> {
    let mut parent = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for e in entries.flatten() {
            if let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok())
                && let Some((ppid, _)) = stat(pid)
            {
                parent.insert(pid, ppid);
            }
        }
    }
    let mut out = vec![root];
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
    out.into_iter()
        .map(|pid| (pid, parent.get(&pid).copied().unwrap_or(0)))
        .collect()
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

/// What a sample makes of its read of `/proc/<pid>/maps` (S2D1-R-200): the kernel's bytes; none when the process has
/// gone, its maps with it (its /proc entry gone, ENOENT; the process gone, ESRCH; or its pid no process any more); any
/// other error is a problem of the observation, never a skip.
fn maps_read(pid: u32, read: std::io::Result<Vec<u8>>) -> Result<Option<Vec<u8>>, String> {
    const ESRCH: i32 = 3;
    match read {
        Ok(maps) => Ok(Some(maps)),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(ESRCH)
                || stat(pid).is_none() =>
        {
            Ok(None)
        }
        Err(e) => Err(format!(
            "process_observation: /proc/{pid}/maps unreadable: {e}"
        )),
    }
}

/// One process of the observation set as the samples saw it (S2D2-RCA-007).
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub ppid: u32,
    /// The process, its parent, ... up to `attempts.pid`.
    pub chain: Vec<u32>,
    /// Every argv[0] it showed, in order (an exec or a title rewrite changes it).
    pub argv0: Vec<String>,
}

/// What an observation keeps of one image: its sha256, row ④'s directory for a K4a image, the pids it was seen in.
pub type ImageFacts = (String, Option<PathBuf>, Vec<u32>);

/// One attempt's observation over its RUNNING time.
#[derive(Debug, Default)]
pub struct Observation {
    pub samples: usize,
    /// (realpath (or, deleted, the path as named), class) -> its facts. The class is part of the key: anonymous code is
    /// classed by its process (CR-061), so one memfd name may have two classes.
    pub images: BTreeMap<(Mapped, String), ImageFacts>,
    /// Every process of the observation set (S2D2-RCA-007).
    pub procs: BTreeMap<u32, Proc>,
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

/// The names (and, for the two claude switches only, whether the value is `1`) of `pid`'s environment.
fn environ_facts(pid: u32) -> Option<(Vec<String>, BTreeMap<&'static str, bool>)> {
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let mut names = Vec::new();
    let mut switches = BTreeMap::new();
    for entry in raw.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let (name, value) = match entry.iter().position(|b| *b == b'=') {
            Some(i) => (&entry[..i], &entry[i + 1..]),
            None => (entry, &b""[..]),
        };
        let name = String::from_utf8_lossy(name).into_owned();
        for switch in ["DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
            if name == switch {
                switches.insert(switch, value == b"1");
            }
        }
        names.push(name);
    }
    Some((names, switches))
}

impl Observation {
    /// One sample of `root`'s tree. `agent` selects the neutralisation facts read; `gate` is the hoh binary under test
    /// (`canonicalize(CARGO_BIN_EXE_hoh)`, never the host's own exe, S2D-R-401).
    pub fn sample(&mut self, root: u32, agent: &str, classes: &Classes, gate: &Path) {
        let family = tree_parents(root);
        let parents: BTreeMap<u32, u32> = family.iter().copied().collect();
        let mut any = false;
        for (pid, ppid) in family {
            let Ok(link) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
                continue;
            };
            any = true;
            let argv0 = std::fs::read(format!("/proc/{pid}/cmdline")).ok().map(|c| {
                String::from_utf8_lossy(c.split(|b| *b == 0).next().unwrap_or_default())
                    .into_owned()
            });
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
            if let Some(argv0) = argv0
                && !process.argv0.contains(&argv0)
            {
                process.argv0.push(argv0);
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
                if exe_class == Ok(ExeClass::K1) && !self.k1_seen && !self.exec_time {
                    self.k1_seen = true;
                    self.identity = Some(Identity::read(pid, exe.clone(), "sample"));
                }
                if exe_class == Ok(ExeClass::K1)
                    && let Some((names, switches)) = environ_facts(pid)
                {
                    if agent == "claude" {
                        let both = switches.len() == 2 && switches.values().all(|v| *v);
                        self.switches = Some(self.switches.unwrap_or(true) && both);
                    }
                    if agent == "pi" && names.iter().any(|n| n == "PI_MANAGED_INSTALL_ROOT") {
                        self.managed_root_seen = true;
                    }
                    let node_env = names
                        .iter()
                        .any(|n| n == "NODE_OPTIONS" || n == "NODE_PATH");
                    self.node_env = Some(self.node_env.unwrap_or(false) || node_env);
                }
            }
            let mut images = vec![(exe_image, exe_class.clone())];
            match maps_read(pid, std::fs::read(format!("/proc/{pid}/maps"))) {
                Ok(maps) => images.extend(
                    executable_maps(maps.unwrap_or_default())
                        .into_iter()
                        .map(|m| {
                            let m = resolved(m);
                            let class = image_class(classes, agent, &m, Some(exe_class.clone()));
                            (m, class)
                        }),
                ),
                Err(problem) => {
                    if !self.problems.contains(&problem) {
                        self.problems.push(problem);
                    }
                }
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
        let Ok(link) = std::fs::read_link(format!("/proc/{root}/exe")) else {
            return;
        };
        let image = resolved(image_name(&link));
        if image.deleted
            || image.path == gate
            || image_class(classes, agent, &image, None) != Ok(ExeClass::K1)
        {
            return;
        }
        self.exec_identity(Identity::read(root, image.path, "watcher"));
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

    /// Row ④'s records of this observation for `family`: one per K4a image (path and sha256), with its configuration
    /// directory and its processes (S2D2-RCA-007).
    pub fn user_config_derived(&self, family: &str) -> Vec<Value> {
        self.images
            .iter()
            .filter(|((_, class), _)| class == "K4a")
            .map(|((image, _), (sha256, config_dir, pids))| {
                json!({"family": family, "path": image.path, "deleted": image.deleted, "sha256": sha256,
                    "config_dir": config_dir, "processes": self.processes(pids)})
            })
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
        let Some(identity) = &self.identity else {
            return Err("no identity sample".to_owned());
        };
        let argv1 = identity
            .field(1)
            .map(|a| PathBuf::from(String::from_utf8_lossy(a).into_owned()));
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
            "images": self.images.iter().map(|((m, c), (s, _, pids))| json!({"path": m.path, "deleted": m.deleted, "class": c, "sha256": s, "processes": self.processes(pids)}))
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
    /// `pid`'s cmdline and start time now, its exe `exe` as just read.
    pub fn read(pid: u32, exe: PathBuf, by: &'static str) -> Identity {
        Identity {
            by,
            pid,
            start: stat(pid).map(|(_, s)| s),
            exe,
            cmdline: std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default(),
        }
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
        json!({"by": self.by, "pid": self.pid, "start": self.start, "exe": self.exe,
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
                let implementation_record = &record["implementation"];
                if implementation_record["path"].as_str().map(Path::new) != Some(implementation) {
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
            while !flag.load(Ordering::SeqCst) && alive(root, start) {
                if !o.k1_seen {
                    o.exec_poll(root, &agent, &classes, &gate);
                }
                if Instant::now() >= next {
                    o.sample(root, &agent, &classes, &gate);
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
        o.user_config_derived(family)
            .into_iter()
            .map(|row| ((*attempt).to_owned(), row))
    }))
}

/// Row ④'s `(attempt, record)`s merged per family: one record per (family, path, sha256), its processes from every
/// attempt, each naming its attempt (S2D2-RCA-007).
pub fn merge_user_config_derived(rows: impl IntoIterator<Item = (String, Value)>) -> Value {
    let mut merged: BTreeMap<(String, String, String), Value> = BTreeMap::new();
    for (attempt, mut row) in rows {
        let processes: Vec<Value> = row["processes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let mut p = p.clone();
                p["attempt"] = json!(attempt);
                p
            })
            .collect();
        let key = (
            row["family"].as_str().unwrap_or_default().to_owned(),
            row["path"].to_string(),
            row["sha256"].to_string(),
        );
        match merged.get_mut(&key) {
            Some(kept) => {
                if let Some(kept) = kept["processes"].as_array_mut() {
                    kept.extend(processes);
                }
            }
            None => {
                row["processes"] = json!(processes);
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
            rows.push(row);
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    /// maps went with it); never a silent skip.
    #[test]
    fn s2d1_fix1_200_a_maps_read_error_is_a_problem_unless_the_process_has_gone() {
        use std::io::{Error, ErrorKind};
        let me = std::process::id();
        let denied = maps_read(me, Err(Error::from(ErrorKind::PermissionDenied)));
        assert!(
            denied
                .as_ref()
                .is_err_and(|p| p.starts_with("process_observation: ")
                    && p.contains(&format!("/proc/{me}/maps"))),
            "{denied:?}"
        );
        assert!(maps_read(me, Err(Error::other("a read cut short"))).is_err());
        // The process gone: its /proc entry (ENOENT) or the process (ESRCH), or any error once its pid is no process.
        assert_eq!(
            maps_read(me, Err(Error::from(ErrorKind::NotFound))),
            Ok(None)
        );
        assert_eq!(maps_read(me, Err(Error::from_raw_os_error(3))), Ok(None));
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = ended.id();
        ended.wait().unwrap();
        assert_eq!(
            maps_read(gone, Err(Error::from(ErrorKind::PermissionDenied))),
            Ok(None)
        );
        assert_eq!(maps_read(me, Ok(b"x".to_vec())), Ok(Some(b"x".to_vec())));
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
}
