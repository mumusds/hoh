//! Four-path keyboard matrix for AC-015-02 (M4-T07 S3b). Gated by the crate-level
//! `#![cfg(feature = "tui-acceptance")]` (CR-057): without the feature this test crate is empty, so
//! no TEST id exists and the integration check's `--test '*'` still resolves (cargo refuses that glob
//! for a target with `required-features`). The first act of every test that opens a fixture is
//! the platform gate (`enforce`), which panics unless `HOH_CHECK_ID=tui-pty` and this machine's
//! manifest lists all four paths. It never returns ok and never skips.
//!
//! Each path test is `test_015_02_<path>`: the S1 keyboard set on that path; on the direct path
//! also the raw SGR clauses (written into the application PTY); on the tmux paths a second variant
//! with tmux's mouse on, which adds the mouse-capture clause. Each finished variant is recorded in
//! `HOH_TUI_MATRIX_RECORD`; the tui-pty script requires each name to have run and every variant to
//! be recorded (scripts/product/tui_matrix_gate.py).
//!
//! `test_015_01_<path>` (M4-T07 S4b-2 2b-1) is the last column and the exact fit at 80, 120 and 180 columns on that
//! path (`keyboard/width.rs`; CR-048 decision 2 proof 2, CR048-001), one record per width for the same gate.
//! `test_015_01_tables_<path>` draws the four synthetic disagreements and their committed controls.
//! `test_015_01_corpus_<path>` (2b-2 S2) is every item of the corpus drawn and judged on that path
//! (`keyboard/corpus.rs`), one record for the same gate.
//! `test_015_01_reports_<path>` (2b-2 S4), on the two tmux paths, is what tmux itself reports directly behind the cluster
//! of each last-column and exact-fit case (`keyboard/pane_report.rs`), one record per width.
//! `test_015_01_<clause>_<path>` (2b-2 S3) is one of AC-015-01's seven other then-clauses on that path
//! (`keyboard/clauses.rs`, `clause_test!` below), one record for the same gate. The four are parts of AC-015-01, each of
//! them not the whole of it. A test that opens no terminal, or that is about the tests themselves, is a `t07s4b2c_` one:
//! only what ran on a real path writes a TEST-015-01 row.

#![cfg(feature = "tui-acceptance")]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod keyboard;
mod pty;
mod world;

use keyboard::transport::{self, Kind};
use pty::R;

fn mouse_variant(kind: Kind) -> Option<Kind> {
    match kind {
        Kind::Tmux { .. } => Some(Kind::Tmux { mouse: true }),
        Kind::SshTmux { .. } => Some(Kind::SshTmux { mouse: true }),
        Kind::Direct | Kind::Ssh => None,
    }
}

/// One variant: its delivery table, the keyboard set, the raw SGR clauses on the direct path, the
/// tmux mouse-capture clause with tmux's mouse on. A variant counts only once every required case
/// reached its end; it is then recorded for the gate (T07S3B-R-206, R-207).
fn run_variant(kind: Kind) -> R {
    transport::clear_ran();
    transport::install(kind)?;
    keyboard::run_keyboard_set()?;
    if matches!(kind, Kind::Direct) {
        keyboard::sgr::run_sgr_clauses()?;
    }
    if matches!(
        kind,
        Kind::Tmux { mouse: true } | Kind::SshTmux { mouse: true }
    ) {
        keyboard::tmux::mouse_capture_exit_pairing()?;
    }
    transport::record_variant(kind)
}

fn run_path(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    run_variant(kind)?;
    if let Some(mouse) = mouse_variant(kind) {
        run_variant(mouse)?;
    }
    Ok(())
}

#[test]
fn test_015_02_direct() -> R {
    run_path(Kind::Direct)
}

#[test]
fn test_015_02_tmux() -> R {
    run_path(Kind::Tmux { mouse: false })
}

#[test]
fn test_015_02_ssh() -> R {
    run_path(Kind::Ssh)
}

#[test]
fn test_015_02_ssh_tmux() -> R {
    run_path(Kind::SshTmux { mouse: false })
}

/// The delivery table and the path's identity first (`install`), as the keyboard set does.
fn run_width(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::install(kind)?;
    keyboard::width::run_last_column()
}

#[test]
fn test_015_01_direct() -> R {
    run_width(Kind::Direct)
}

#[test]
fn test_015_01_tmux() -> R {
    run_width(Kind::Tmux { mouse: false })
}

#[test]
fn test_015_01_ssh() -> R {
    run_width(Kind::Ssh)
}

#[test]
fn test_015_01_ssh_tmux() -> R {
    run_width(Kind::SshTmux { mouse: false })
}

/// The direct measurement starts no foreman, so its owned directory waits for none and goes at once: it was kept, after
/// 5 s, in every run (T07B1-R-152).
#[test]
fn t07s4b2b_the_direct_measurement_leaves_no_directory() -> R {
    transport::enforce();
    let owned = || -> R<usize> {
        let mine = std::process::id();
        let mut dirs = 0;
        for entry in std::fs::read_dir(std::env::temp_dir())? {
            let owner = std::fs::read(entry?.path().join("owner.json")).unwrap_or_default();
            let owner: serde_json::Value = serde_json::from_slice(&owner).unwrap_or_default();
            dirs += usize::from(owner["task"] == "M4-T07-s3b" && owner["pid"] == mine);
        }
        Ok(dirs)
    };
    let before = owned()?;
    transport::measure(Kind::Direct)?;
    assert_eq!(owned()?, before, "owned directories of this process");
    Ok(())
}

/// A disagreement is visible only if the product actually paints under the synthetic intersection.
fn run_tables(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::install(kind)?;
    keyboard::corpus::table_cases::run()
}

#[test]
fn test_015_01_tables_direct() -> R {
    run_tables(Kind::Direct)
}

#[test]
fn test_015_01_tables_ssh() -> R {
    run_tables(Kind::Ssh)
}

#[test]
fn test_015_01_tables_tmux() -> R {
    run_tables(Kind::Tmux { mouse: false })
}

#[test]
fn test_015_01_tables_ssh_tmux() -> R {
    run_tables(Kind::SshTmux { mouse: false })
}

/// Every item of the corpus on `kind`, after the path's identity and delivery table (`install`), as the tests above.
fn run_corpus(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::install(kind)?;
    keyboard::corpus::run_corpus()
}

#[test]
fn test_015_01_corpus_direct() -> R {
    run_corpus(Kind::Direct)
}

#[test]
fn test_015_01_corpus_ssh() -> R {
    run_corpus(Kind::Ssh)
}

#[test]
fn test_015_01_corpus_tmux() -> R {
    run_corpus(Kind::Tmux { mouse: false })
}

#[test]
fn test_015_01_corpus_ssh_tmux() -> R {
    run_corpus(Kind::SshTmux { mouse: false })
}

/// tmux's own report behind the cluster of every last-column and exact-fit case; the path's identity comes first (`install`).
fn run_reports(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::install(kind)?;
    keyboard::pane_report::run_reports()
}

#[test]
fn test_015_01_reports_tmux() -> R {
    run_reports(Kind::Tmux { mouse: false })
}

#[test]
fn test_015_01_reports_ssh_tmux() -> R {
    run_reports(Kind::SshTmux { mouse: false })
}

/// AC-015-01 clauses that the last column does not cover (M4-T07 S4b-2 2b-2 S3). One test per clause
/// and path. The committed delivery table is loaded, not measured again.
fn run_clause(kind: Kind, clause: &str) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::activate_committed(kind)?;
    keyboard::clauses::run(clause)?;
    transport::record_clause(kind.id(), clause)
}

macro_rules! clause_test {
    ($name:ident, $kind:expr, $clause:literal) => {
        #[test]
        fn $name() -> R {
            run_clause($kind, $clause)
        }
    };
}

clause_test!(test_015_01_docs03_direct, Kind::Direct, "docs03");
clause_test!(test_015_01_docs03_ssh, Kind::Ssh, "docs03");
clause_test!(
    test_015_01_docs03_tmux,
    Kind::Tmux { mouse: false },
    "docs03"
);
clause_test!(
    test_015_01_docs03_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "docs03"
);
clause_test!(
    test_015_01_paste_two_crlf_direct,
    Kind::Direct,
    "paste_two_crlf"
);
clause_test!(test_015_01_paste_two_crlf_ssh, Kind::Ssh, "paste_two_crlf");
clause_test!(
    test_015_01_paste_two_crlf_tmux,
    Kind::Tmux { mouse: false },
    "paste_two_crlf"
);
clause_test!(
    test_015_01_paste_two_crlf_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "paste_two_crlf"
);
clause_test!(
    test_015_01_backspace_wide_direct,
    Kind::Direct,
    "backspace_wide"
);
clause_test!(test_015_01_backspace_wide_ssh, Kind::Ssh, "backspace_wide");
clause_test!(
    test_015_01_backspace_wide_tmux,
    Kind::Tmux { mouse: false },
    "backspace_wide"
);
clause_test!(
    test_015_01_backspace_wide_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "backspace_wide"
);
clause_test!(
    test_015_01_submit_bytes_direct,
    Kind::Direct,
    "submit_bytes"
);
clause_test!(test_015_01_submit_bytes_ssh, Kind::Ssh, "submit_bytes");
clause_test!(
    test_015_01_submit_bytes_tmux,
    Kind::Tmux { mouse: false },
    "submit_bytes"
);
clause_test!(
    test_015_01_submit_bytes_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "submit_bytes"
);
clause_test!(test_015_01_move_resize_direct, Kind::Direct, "move_resize");
clause_test!(test_015_01_move_resize_ssh, Kind::Ssh, "move_resize");
clause_test!(
    test_015_01_move_resize_tmux,
    Kind::Tmux { mouse: false },
    "move_resize"
);
clause_test!(
    test_015_01_move_resize_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "move_resize"
);
clause_test!(test_015_01_panic_exit_direct, Kind::Direct, "panic_exit");
clause_test!(test_015_01_panic_exit_ssh, Kind::Ssh, "panic_exit");
clause_test!(
    test_015_01_panic_exit_tmux,
    Kind::Tmux { mouse: false },
    "panic_exit"
);
clause_test!(
    test_015_01_panic_exit_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "panic_exit"
);
clause_test!(
    test_015_01_stty_while_alive_direct,
    Kind::Direct,
    "stty_while_alive"
);
clause_test!(
    test_015_01_stty_while_alive_ssh,
    Kind::Ssh,
    "stty_while_alive"
);
clause_test!(
    test_015_01_stty_while_alive_tmux,
    Kind::Tmux { mouse: false },
    "stty_while_alive"
);
clause_test!(
    test_015_01_stty_while_alive_ssh_tmux,
    Kind::SshTmux { mouse: false },
    "stty_while_alive"
);

/// What `world::Team::holding` starts for the keyboard fixture's one Attempt, and its child.
const AGENT: [&str; 2] = ["sh -c read -r go || exit 1; sleep 600 ", "sleep 600 "];

/// S3-1 (T07S3-R-150). One clause runs in a process of its own (this binary again) and is killed by SIGKILL at `moment`,
/// so that nothing of it is dropped. What it had started is noted before the kill, each process by pid and start time,
/// and is only looked at after it: within ten seconds none of them is left, nothing new of its project has come up, and
/// neither is a directory of it. The clause's temporary files are all under one directory of this test's.
fn killed(clause: &str, moment: &str, want: &[&str]) -> R {
    use std::time::{Duration, Instant};
    transport::enforce();
    let temp = tempfile::Builder::new().prefix("t07s3k-").tempdir()?;
    let said = temp.path().join("said");
    let out = std::fs::File::create(&said)?;
    // A runner may have started the tests with SIGHUP ignored (`nohup`), and then the terminal's hangup ends nothing. A
    // process passes that on, so on the direct path, where nothing else stands between the shell and the terminal, it is
    // so here whoever runs this.
    let ignored = if transport::is_direct(clause) {
        "trap '' HUP; exec \"$@\""
    } else {
        "exec \"$@\""
    };
    let mut child = pty::Hoh(
        std::process::Command::new("/bin/sh")
            .args(["-c", ignored, "sh"])
            .arg(std::env::current_exe()?)
            .args(["--exact", clause, "--nocapture", "--test-threads=1"])
            .env("TMPDIR", temp.path())
            .env("HOH_T07S3_HOLD", moment)
            .env_remove("HOH_TUI_MATRIX_RECORD")
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .spawn()?,
    );
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let held = temp.path().join("held").exists();
        // Behind the limit it is late, however it looks then (S3-31).
        if child.0.try_wait()?.is_some() || Instant::now() >= end {
            let said = std::fs::read_to_string(&said)?;
            return Err(format!("{clause} never got to {moment:?}:\n{said}").into());
        }
        if held {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let of = child.0.id();
    let own = || -> R<Vec<transport::Noted>> {
        let mut all = transport::belonging(of, temp.path())?;
        all.retain(|p| !AGENT.contains(&p.command.as_str()));
        Ok(all)
    };
    let noted = own()?;
    eprintln!("S3_KILLED {clause} at {moment}, before: {noted:#?}");
    for name in want {
        if !noted.iter().any(|p| p.command.contains(name)) {
            return Err(format!("no {name} at {moment:?}: {noted:#?}").into());
        }
    }
    child.0.kill()?;
    child.0.wait()?;
    let end = Instant::now() + Duration::from_secs(10);
    let left = loop {
        let mut left = own()?;
        left.extend(noted.iter().filter(|p| p.lives()).cloned());
        let mut dirs = Vec::new();
        for entry in std::fs::read_dir(temp.path())? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                dirs.push(entry.file_name());
            }
        }
        // On the direct path no foreman follows the test: the shell ends itself, and the directory of a test that died
        // stays, as with every other test of that path.
        if transport::is_direct(clause) {
            dirs.clear();
        }
        let in_time = Instant::now() < end;
        if left.is_empty() && dirs.is_empty() && in_time {
            break None;
        }
        if !in_time {
            break Some(format!("processes {left:#?}, directories {dirs:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if let Some(left) = left {
        // Never ended from here: whoever reads this ends exactly these.
        let kept = temp.keep();
        return Err(format!(
            "ten seconds after {clause} was killed at {moment:?}, under {}: {left}",
            kept.display()
        )
        .into());
    }
    eprintln!("S3_KILLED {clause} at {moment}, after: nothing is left");
    Ok(())
}

#[test]
fn t07s4b2c_a_killed_ssh_tmux_clause_leaves_nothing_while_hoh_runs() -> R {
    let want = [
        "new-session",
        "pane.sh",
        "foreman.py",
        "attach",
        "sshd.conf",
    ];
    killed("test_015_01_stty_while_alive_ssh_tmux", "running", &want)
}

#[test]
fn t07s4b2c_a_killed_ssh_tmux_clause_leaves_nothing_while_the_shell_waits() -> R {
    let want = ["new-session", "pane.sh", "sshd.conf"];
    killed("test_015_01_stty_while_alive_ssh_tmux", "waiting", &want)
}

#[test]
fn t07s4b2c_a_killed_tmux_clause_leaves_nothing_while_the_shell_waits() -> R {
    let want = ["new-session", "pane.sh"];
    killed("test_015_01_stty_while_alive_tmux", "waiting", &want)
}

#[test]
fn t07s4b2c_a_killed_ssh_clause_leaves_nothing_while_the_shell_waits() -> R {
    let want = ["pane.sh", "sshd.conf"];
    killed("test_015_01_stty_while_alive_ssh", "waiting", &want)
}

/// On the direct path the shell looks for its test itself (S3-1, corrected): the terminal's hangup, which ends it elsewhere, is
/// ignored here, as under a runner started with `nohup`.
#[test]
fn t07s4b2c_a_killed_direct_clause_leaves_no_process_while_the_shell_waits() -> R {
    killed(
        "test_015_01_stty_while_alive_direct",
        "waiting",
        &["retain.sh"],
    )
}

#[test]
fn t07s4b2c_a_failing_clause_ends_its_shell() -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::activate_committed(Kind::SshTmux { mouse: false })?;
    keyboard::clauses::failing_clause_ends_its_shell()
}

/// Amendment 15, S3-14: no wait proves that nothing is under way; the same run without `y` does.
#[test]
fn t07s4b2c_nothing_is_copied_without_its_key() -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::activate_committed(Kind::Direct)?;
    keyboard::clauses::nothing_is_copied_without_its_key()
}

/// Amendment 16, S3-26: in the small frame every row of what the host records behind the input is due. On direct, once.
#[test]
fn t07s4b2c_a_late_row_is_missed_in_the_small_frame() -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::activate_committed(Kind::Direct)?;
    keyboard::clauses::a_late_row_is_missed()
}
