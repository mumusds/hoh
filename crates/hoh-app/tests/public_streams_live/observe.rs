//! The shared live observation helper (ADR-045 decision 1 "闭包完整性的证明方式", decision 6 item 7): an attempt's
//! observation set is `attempts.pid` itself and all its descendants (S2D-R-305); each sample records every pid's
//! `/proc/<pid>/exe` and the path-named executable mappings of its `/proc/<pid>/maps` with their sha256, classed by
//! decision 1's table (first match). The environment is read only for the names the neutralisation needs: claude's
//! two update switches (their value must be `1`; no other value is kept) and pi's `PI_MANAGED_INSTALL_ROOT` (its name
//! only). Nothing else of any environment is read or recorded. The gate's own image (`hoh __gate` before its exec) is
//! allowed only before the first K1 exe.
#![allow(dead_code, unused_imports, unused_mut, unused_variables)] // red: stubbed bodies
#![allow(dead_code)]

use super::judge::{Classes, ExeClass, executable_maps};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `(ppid, starttime)` of `pid` from `/proc/<pid>/stat`, or none when it is gone.
pub fn stat(pid: u32) -> Option<(u32, u64)> {
    let _ = (pid,);
    None
}

/// Whether `pid` with `start` is alive and not a zombie.
pub fn alive(pid: u32, start: u64) -> bool {
    let _ = (pid, start);
    false
}

/// `root` and every process descending from it, from one scan of /proc.
pub fn tree(root: u32) -> Vec<u32> {
    let _ = (root,);
    Vec::new()
}

/// One attempt's observation over its RUNNING time.
#[derive(Debug, Default)]
pub struct Observation {
    pub samples: usize,
    /// realpath -> (class, sha256, the pids it was seen in).
    pub images: BTreeMap<PathBuf, (String, String, Vec<u32>)>,
    pub problems: Vec<String>,
    /// The first sample whose root exe was K1.
    pub k1_seen: bool,
    /// The root's exe and argv[1] at the first K1 sample (E1/E2).
    pub identity: Option<(PathBuf, Option<PathBuf>)>,
    /// claude: both switches read as `1` at least once, never otherwise.
    pub switches: Option<bool>,
    /// pi: `PI_MANAGED_INSTALL_ROOT` was among the names of a K1 sample.
    pub managed_root_seen: bool,
    pub user_config_derived: Vec<Value>,
}

fn sha256_file(path: &Path) -> String {
    hoh_core::objects::hash_file(path).map_or_else(|e| format!("unreadable: {e}"), |(sha, _)| sha)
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
        let _ = (root, agent, classes, gate);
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
        let _ = (agent, snapshot, implementation, node);
        Vec::new()
    }

    pub fn json(&self) -> Value {
        json!({
            "samples": self.samples,
            "images": self.images.iter().map(|(p, (c, s, pids))| json!({"path": p, "class": c, "sha256": s, "pids": pids}))
                .collect::<Vec<_>>(),
            "k1_seen": self.k1_seen,
            "identity": self.identity.as_ref().map(|(e, a)| json!({"exe": e, "argv1": a})),
            "switches_are_1": self.switches,
            "pi_managed_install_root_in_env": self.managed_root_seen,
            "user_config_derived": self.user_config_derived,
            "problems": self.problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            o.images.values().all(|(c, _, _)| c == "K2" || c == "K4b"),
            "{:?}",
            o.images
        );
    }
}
