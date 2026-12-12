//! `m4_measure proxy`: the counting proxy on the TUI's host socket (M4-T10 S2-B; lead ruling Q5 (i); plan §4 P3).
//! S2-B red: not implemented yet; it exits with an error before it is ready.

use crate::tui::R;

/// `proxy --project P --log L --ready F --parent PID`.
pub fn run(_argv: &[String]) -> R<i32> {
    Err("not implemented (M4-T10 S2-B red)".into())
}
