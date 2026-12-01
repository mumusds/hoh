//! Fixed parameters of the development-only terminal measurement protocol. The example is not a shipped UI.
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

pub const ROWS: u16 = 8;
pub const COLUMNS: u16 = 128;
pub const RULER: &str = "0123456789";
pub const PATHS: [&str; 4] = ["direct", "ssh", "tmux", "ssh-tmux"];
