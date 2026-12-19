//! Per-test diagnostic files (T07S4B2-R-457, R-406).
//!
//! E1, E2 and the mirror rules T1–T6 retired with `tools/width-nostd` (Amendment 7 W6).
//! Their intents are the crate boundary (W0), the committed crate rules (W1), the resolved
//! feature pin (W2) and the compiler dep-info (W3). No W rule places a diagnostic file, so
//! this test stays.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::fs;
use std::path::PathBuf;

/// Where an E1 temp directory is created when the caller did not name a parent.
fn e1_fallback_parent() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("e1-tmp");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// One diagnostic file for the calling test. Distinct threads do not share it.
fn e1_diag_file() -> PathBuf {
    let current = std::thread::current();
    let raw = current.name().unwrap_or("unnamed");
    let name: String = raw
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    let id: String = format!("{:?}", current.id())
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("e1-diag");
    let _ = fs::create_dir_all(&dir);
    dir.join(format!("{name}-{id}.txt"))
}

/// Diagnostics are per-test files outside the repo evidence tree (T07S4B2-R-457, R-406).
#[test]
fn test_015_r457_diagnostics_are_per_test_files() {
    let path = e1_diag_file();
    assert!(
        !path.components().any(|c| c.as_os_str() == ".hoh-dev"),
        "rule=R457 file=width_boundary item=self-tests"
    );
    let fallback = e1_fallback_parent();
    assert!(
        !fallback.components().any(|c| c.as_os_str() == ".hoh-dev"),
        "rule=R406 file=width_boundary item=fallback"
    );
    let left = std::thread::Builder::new()
        .name("r457-left".to_owned())
        .spawn(e1_diag_file)
        .expect("spawn")
        .join()
        .expect("join");
    let right = std::thread::Builder::new()
        .name("r457-right".to_owned())
        .spawn(e1_diag_file)
        .expect("spawn")
        .join()
        .expect("join");
    assert_ne!(left, right, "rule=R457 file=width_boundary item=shared");
}
