//! `m4_measure tui`: the release TUI driver (M4-T10 S2-B; plan §4 P1; docs/adr/ADR-042.md decision 1, the TUI row).
//! S2-B red: not implemented yet; it exits with an error before it writes `D/ready.json`.

pub type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// `tui --dir D --project P --run RUN --hoh HOH --tui-unit U --slice S ...`.
pub fn run(_argv: &[String]) -> R<i32> {
    Err("not implemented (M4-T10 S2-B red)".into())
}
