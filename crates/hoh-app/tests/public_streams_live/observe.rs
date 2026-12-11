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

/// `pid`, its parent, its parent's parent, ... up to `root` (S2D2-RCA-007: the derivation chain).
fn chain(parents: &BTreeMap<u32, u32>, root: u32, pid: u32) -> Vec<u32> {
    let mut out = vec![pid];
    let mut at = pid;
    while at != root {
        match parents.get(&at) {
            Some(up) if !out.contains(up) => {
                out.push(*up);
                at = *up;
            }
            _ => break,
        }
    }
    out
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
    /// The root's exe and argv[1] at the first K1 sample (E1/E2).
    pub identity: Option<(PathBuf, Option<PathBuf>)>,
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
            let process = self.procs.entry(pid).or_insert_with(|| Proc {
                ppid,
                chain: chain(&parents, root, pid),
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
                if exe_class == Ok(ExeClass::K1) && !self.k1_seen {
                    self.k1_seen = true;
                    let argv1 = std::fs::read(format!("/proc/{pid}/cmdline"))
                        .ok()
                        .and_then(|c| {
                            c.split(|b| *b == 0)
                                .nth(1)
                                .map(|a| PathBuf::from(String::from_utf8_lossy(a).into_owned()))
                        });
                    self.identity = Some((exe.clone(), argv1));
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
                }
            }
            let mut images = vec![(exe_image, exe_class.clone())];
            if let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) {
                images.extend(executable_maps(&maps).into_iter().map(|m| {
                    let m = resolved(m);
                    let class = image_class(classes, agent, &m, Some(exe_class.clone()));
                    (m, class)
                }));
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

    /// Decision 1's verdict inputs: K0/K3/K4b executable mappings, no sample, no K1 exe, the implementation identity
    /// (E1: exe == implementation; E2: exe == C' node and argv[1] == implementation), claude's switches, pi's root.
    pub fn problems(
        &self,
        agent: &str,
        snapshot: &Path,
        implementation: &Path,
        node: &Path,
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
        if let Some((exe, argv1)) = &self.identity {
            let script = agent == "pi";
            let ok = if script {
                exe == node
                    && argv1
                        .as_ref()
                        .and_then(|a| std::fs::canonicalize(a).ok())
                        .as_deref()
                        == Some(implementation)
            } else {
                exe == implementation
            };
            if !ok {
                out.push(format!(
                    "implementation_outside_snapshot: exe {} argv[1] {:?} (snapshot {})",
                    exe.display(),
                    argv1,
                    snapshot.display()
                ));
            }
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

    pub fn json(&self) -> Value {
        json!({
            "samples": self.samples,
            "images": self.images.iter().map(|((m, c), (s, _, pids))| json!({"path": m.path, "deleted": m.deleted, "class": c, "sha256": s, "processes": self.processes(pids)}))
                .collect::<Vec<_>>(),
            "k1_seen": self.k1_seen,
            "identity": self.identity.as_ref().map(|(e, a)| json!({"exe": e, "argv1": a})),
            "switches_are_1": self.switches,
            "pi_managed_install_root_in_env": self.managed_root_seen,
            "problems": self.problems,
        })
    }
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
            o.problems("codex", Path::new("/usr"), Path::new("/x"), Path::new("/y"))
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
