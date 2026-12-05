//! Four-path keyboard matrix for AC-015-02 (M4-T07 S3b). Registered with
//! `required-features = ["tui-acceptance"]`. The first act of every test that opens a fixture is
//! the platform gate (`enforce`), which panics unless `HOH_CHECK_ID=tui-pty` and this machine's
//! manifest lists all four paths. It never returns ok and never skips.
//!
//! Each path test is `test_015_02_<path>`: the S1 keyboard set, and for tmux the mouse-on
//! rerun, has passed on all four paths. The tui-pty script requires each of these names to have run.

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

fn run_path(kind: Kind) -> R {
    let _scope = transport::PathScope::enter();
    transport::enforce();
    transport::install(kind)?;
    keyboard::run_keyboard_set()?;
    if let Some(mouse) = mouse_variant(kind) {
        transport::clear_ran();
        transport::install(mouse)?;
        keyboard::run_keyboard_set()?;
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
