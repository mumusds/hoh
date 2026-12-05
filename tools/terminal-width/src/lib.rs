//! Fixed parameters of the development-only terminal measurement protocol. The example is not a shipped UI.
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

pub const ROWS: u16 = 8;
pub const COLUMNS: u16 = 128;
pub const RULER: &str = "0123456789";
pub const PATHS: [&str; 4] = ["direct", "ssh", "tmux", "ssh-tmux"];

/// The tmux client configuration shared by the width measurer and the TUI matrix (mouse stays off).
pub const TMUX_CONFIG: &str = "set -g status off\nset -g default-terminal tmux-256color\nset -g history-limit 0\nset -g escape-time 0\nset -g allow-passthrough on\nset -g set-titles off\nset -g automatic-rename off\nset -g focus-events off\nset -g mouse off\nset -g remain-on-exit off\nset -g exit-empty on\nset -g default-shell /bin/sh\nset -g update-environment ''\n";

/// sshd config for an unprivileged loopback listener. Helper paths are omitted when that build has none.
pub fn sshd_config(
    port: u16,
    host_key: &str,
    pid_file: &str,
    authorized_keys: &str,
    session_path: Option<&str>,
    auth_path: Option<&str>,
) -> String {
    let mut cfg = format!(
        "ListenAddress 127.0.0.1\nPort {port}\nHostKey {host_key}\nPidFile {pid_file}\nAuthorizedKeysFile {authorized_keys}\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nPermitUserRC no\nPermitUserEnvironment no\nPrintMotd no\nPrintLastLog no\nUseDNS no\nLogLevel ERROR\n"
    );
    if let Some(path) = session_path {
        cfg.push_str(&format!("SshdSessionPath {path}\n"));
    }
    if let Some(path) = auth_path {
        cfg.push_str(&format!("SshdAuthPath {path}\n"));
    }
    cfg
}
