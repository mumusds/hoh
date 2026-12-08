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
