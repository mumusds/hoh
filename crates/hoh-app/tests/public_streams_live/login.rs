//! The run-before login-status records (ADR-045 decision 6, "运行前登录状态探针与原始帧"): written by
//! scripts/product/live_login_status.py from the snapshot's status commands and copied by adapter-live.sh into the
//! scenario's `login-status/`. The driver reads only those records (never `hoh_agents::login`, the code under test,
//! S2D-R-355) and checks each one's stdout/stderr files against the digests it names.
#![allow(dead_code, unused_imports, unused_mut, unused_variables)] // red: stubbed bodies
#![allow(dead_code)]

use super::verdict::Probe;
use serde_json::Value;
use std::path::Path;

/// One agent's record: its conclusion, and the record itself for the verdict's evidence.
#[derive(Debug, Clone)]
pub struct Record {
    pub probe: Probe,
    pub record: Value,
    /// Why the record cannot be used (then the probe is UNKNOWN).
    pub problem: Option<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    <sha2::Sha256 as sha2::Digest>::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `login-status/<agent>.json` in `dir` (the scenario directory), with its two output files.
pub fn read(dir: &Path, agent: &str) -> Record {
    let _ = (dir, agent);
    Record {
        probe: Probe::Unknown,
        record: Value::Null,
        problem: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(dir: &Path, agent: &str, conclusion: &str, out: &[u8], tamper: bool) {
        let base = dir.join("login-status");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join(format!("{agent}.stdout")), out).unwrap();
        std::fs::write(base.join(format!("{agent}.stderr")), b"").unwrap();
        let mut record = json!({"agent": agent, "ran": true, "conclusion": conclusion,
                                "stdout_sha256": sha256_hex(out), "stderr_sha256": sha256_hex(b"")});
        if tamper {
            record["stdout_sha256"] = json!("0".repeat(64));
        }
        std::fs::write(base.join(format!("{agent}.json")), record.to_string()).unwrap();
    }

    #[test]
    fn login_records_are_read_with_their_output_digests() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "codex",
            "LOGGED_IN",
            b"Logged in using ChatGPT\n",
            false,
        );
        write(
            dir.path(),
            "claude",
            "MISSING",
            b"{\"loggedIn\":false}",
            false,
        );
        write(dir.path(), "pi", "LOGGED_IN", b"{}", true);
        assert_eq!(read(dir.path(), "codex").probe, Probe::LoggedIn);
        assert_eq!(read(dir.path(), "claude").probe, Probe::Missing);
        let tampered = read(dir.path(), "pi");
        assert_eq!(
            tampered.probe,
            Probe::Unknown,
            "output not the bytes its record names"
        );
        assert!(tampered.problem.is_some_and(|p| p.contains("pi.stdout")));
        let absent = tempfile::tempdir().unwrap();
        assert_eq!(read(absent.path(), "codex").probe, Probe::Unknown);
    }
}
