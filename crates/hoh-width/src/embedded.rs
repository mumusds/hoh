//! Committed per-platform four-path width tables embedded into the binary at build time
//! (CR-028 §4 rule 3, CR-048 decision 3).
//!
//! No `build.rs` is used (the workspace forbids build scripts under AC-062-05). Instead, the
//! committed canonical JSON tables are embedded directly via `include_bytes!` into `const` slices
//! (keeping every allocation visible to the MIR UI glyph inventory, and preserving one single
//! source of truth with `tests/fixtures/terminal-width/`). Production always takes the complete
//! intersection across every embedded platform and every path, with zero runtime path detection.
//! `Intersection::embedded` rebuilds this intersection on each call. This crate is
//! `no_std` and does not cache it.

use super::{ADOPTS_LAST_COLUMN_EXCEPTION, Intersection, PathTable, TableError, TerminalPath};
use alloc::vec::Vec;

/// Every platform whose four path tables are embedded in this binary.
pub const EMBEDDED_PLATFORMS: &[&str] = &["ubuntu-26.04-x86_64"];

const UBUNTU_26_04_X86_64_DIRECT: &[u8] =
    include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json");
const UBUNTU_26_04_X86_64_SSH: &[u8] =
    include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json");
const UBUNTU_26_04_X86_64_TMUX: &[u8] =
    include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json");
const UBUNTU_26_04_X86_64_SSH_TMUX: &[u8] =
    include_bytes!("../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json");

/// Raw bytes of every embedded `(platform, path, json_bytes)` table.
pub fn embedded_table_bytes() -> [(&'static str, TerminalPath, &'static [u8]); 4] {
    [
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Direct,
            UBUNTU_26_04_X86_64_DIRECT,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Ssh,
            UBUNTU_26_04_X86_64_SSH,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Tmux,
            UBUNTU_26_04_X86_64_TMUX,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::SshTmux,
            UBUNTU_26_04_X86_64_SSH_TMUX,
        ),
    ]
}

/// Parse and validate every embedded table into `PathTable`s.
pub fn load_embedded_tables() -> Result<Vec<PathTable>, TableError> {
    let mut out = Vec::with_capacity(embedded_table_bytes().len());
    for (_, _, bytes) in embedded_table_bytes() {
        out.push(PathTable::from_measurements_json(bytes)?);
    }
    Ok(out)
}

// `pub(crate)` const-generic builder. A private const generic stays legal under W13.
// Client tests live outside this module: the no_std guard mounts only production width,
// and `cargo clippy --all-targets` still type-checks `#[cfg(test)]` (T1, T4).
pub(crate) fn build_intersection<const ADOPT_LAST_COLUMN: bool>() -> Result<Intersection, TableError>
{
    let tables = load_embedded_tables()?;
    Intersection::build::<ADOPT_LAST_COLUMN>(EMBEDDED_PLATFORMS, &tables)
}

/// The one production builder. Uses `ADOPTS_LAST_COLUMN_EXCEPTION` and nothing else.
/// `Intersection::embedded` calls this on every request. A process-wide `OnceLock`
/// cannot live in this `no_std` crate (W0 cache sentence stopped; see the report).
pub fn build_production_intersection() -> Result<Intersection, TableError> {
    build_intersection::<ADOPTS_LAST_COLUMN_EXCEPTION>()
}

/// Test-only seam. Production code uses [`build_production_intersection`].
/// W9 locks production edges so a non-test body outside this crate cannot call
/// this function. The `<true>` value is what the oracle comparison checks.
pub fn build_intersection_adopting(adopt: bool) -> Result<Intersection, TableError> {
    if adopt {
        build_intersection::<true>()
    } else {
        build_intersection::<false>()
    }
}
