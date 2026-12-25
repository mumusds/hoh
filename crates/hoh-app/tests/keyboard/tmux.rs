//! M4-T07 S3a: the tmux variant of AC-015-02 that captures the mouse, as a facility probe. A private tmux 3.6 server
//! (own socket and configuration in this test's directory, never the user's) runs `hoh attach` in its only pane
//! with `mouse on`; keys and a click are typed into the tmux client's terminal, never into the pane directly. A click
//! tmux keeps is exempt; the keyboard and the exit pairing are not: a later key still arrives undamaged, Enter still
//! sends exactly once, and the application's own output (tapped with `pipe-pane -O`, before tmux translates it) turns
//! each mouse mode it enabled off exactly once. Only one keyboard case runs here: the whole keyboard set on every path
//! is S3b's matrix, so this test carries no TEST id.

use super::{COLS, Fixture, ROWS, WAIT};
use crate::pty::{self, Pty, R};
use crate::world;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// `tools/terminal-width/examples/measure/transport.rs`'s `TMUX_CONFIG` (the width measurer's tmux path), checked
/// below against that file; this variant changes only `mouse` and keeps the dead pane to read its exit status.
const MEASURER_CONFIG: &str = "set -g status off\nset -g default-terminal tmux-256color\nset -g history-limit 0\nset -g escape-time 0\nset -g allow-passthrough on\nset -g set-titles off\nset -g automatic-rename off\nset -g focus-events off\nset -g mouse off\nset -g remain-on-exit off\nset -g exit-empty on\nset -g default-shell /bin/sh\nset -g update-environment ''\n";

fn config() -> String {
    let changed = MEASURER_CONFIG
        .replace("set -g mouse off\n", "set -g mouse on\n")
        .replace("set -g remain-on-exit off\n", "set -g remain-on-exit on\n");
    assert_ne!(changed, MEASURER_CONFIG);
    changed
}

#[test]
fn s3_tmux_config_is_the_width_measurers_with_mouse_on() -> R {
    super::transport::enforce_if_matrix();
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/terminal-width/examples/measure/transport.rs"),
    )?;
    assert_eq!(
        MEASURER_CONFIG,
        hoh_terminal_width::TMUX_CONFIG,
        "the shared tmux configuration changed: update MEASURER_CONFIG"
    );
    assert!(
        source.contains("pub use hoh_terminal_width::TMUX_CONFIG;"),
        "the measurer must use the shared TMUX_CONFIG, not a private copy"
    );
    let config = config();
    assert!(config.contains("set -g mouse on\n") && !config.contains("set -g mouse off"));
    Ok(())
}

/// tmux from the system: the world's isolated PATH holds only its listed tools, and the test's own PATH is not used.
fn tmux_bin() -> R<PathBuf> {
    Ok(["/usr/bin/tmux", "/bin/tmux"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or("tmux is not installed (/usr/bin/tmux, /bin/tmux)")?)
}

fn sh_quote(path: &OsStr) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// The private server, its client in the test's own terminal and the `hoh` in its pane; each process is stopped on
/// every path by its recorded pid and start time (the client is this test's child).
struct Tmux {
    socket: PathBuf,
    outer: Pty,
    client: Option<pty::Hoh>,
    server: Option<(u32, String)>,
    hoh: Option<(u32, String)>,
}

impl Tmux {
    fn ctl(&self, args: &[&str]) -> R<String> {
        let out = Command::new(tmux_bin()?)
            .arg("-S")
            .arg(&self.socket)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C.UTF-8")
            .output()?;
        if !out.status.success() {
            return Err(format!("tmux {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    fn alive(entry: &Option<(u32, String)>) -> R<bool> {
        Ok(match entry {
            Some((pid, start)) => {
                hoh_agents::identity::start_id(*pid)?.as_deref() == Some(start.as_str())
            }
            None => false,
        })
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = self.ctl(&["kill-server"]);
        let end = Instant::now() + WAIT;
        for entry in [&self.hoh, &self.server] {
            while Self::alive(entry).unwrap_or(false) && Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some((pid, start)) = entry
                && Self::alive(entry).unwrap_or(false)
            {
                let _ = hoh_agents::identity::signal_if_same(
                    *pid,
                    start,
                    rustix::process::Signal::KILL,
                );
            }
        }
        if let Some(mut client) = self.client.take()
            && pty::exit_within(&mut client, WAIT).is_err()
        {
            let _ = client.0.kill();
            let _ = client.0.wait();
        }
    }
}

fn read_json_lines(path: &Path) -> R<Vec<Value>> {
    Ok(match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    })
}

fn draft(path: &Path) -> R<Option<String>> {
    Ok(match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v["draft"].as_str().map(str::to_owned)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    })
}

fn wait_until(what: &str, mut done: impl FnMut() -> R<bool>) -> R {
    let end = Instant::now() + WAIT;
    while !done()? {
        if Instant::now() >= end {
            return Err(format!("tmux variant: {what} timed out").into());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

/// A running child of `parent` whose executable is `exe` (scanned in /proc: its stat's parent pid and its exe link).
fn child_running(parent: u32, exe: &Path) -> R<Option<u32>> {
    for entry in std::fs::read_dir("/proc")? {
        let Ok(pid) = entry?.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let ppid = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').nth(1))
            .and_then(|p| p.parse::<u32>().ok());
        if ppid == Some(parent)
            && std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|e| e == exe)
        {
            return Ok(Some(pid));
        }
    }
    Ok(None)
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

#[test]
fn s3_tmux_capturing_the_mouse_exempts_only_the_click() -> R {
    let f = Fixture::with_ui("[ui]\nmouse = true\n")?;
    let dir = f.world.root().join("tmux-mouse");
    std::fs::create_dir(&dir)?;
    let conf = dir.join("tmux.conf");
    std::fs::write(&conf, config())?;
    let (go, tap, status) = (dir.join("go"), dir.join("tap.bin"), dir.join("hoh-exit"));
    let (draft_file, bound, keys) = (
        dir.join("draft.json"),
        dir.join("commands.jsonl"),
        dir.join("keys.jsonl"),
    );
    // The pane waits for `go` so the tap is in place before hoh writes its first byte; then it runs hoh as its child
    // and writes hoh's exit status to a file itself. The exit code is read there, not from tmux's dead-pane formats,
    // whose bookkeeping differs between tmux versions (PR #189's runners, tmux 3.4: pane_dead=1 with no status, then
    // no recorded status at all; DC-T07S3-TMUXEXIT).
    let pane = format!(
        "while [ ! -e {go} ]; do sleep 0.01; done; env HOH_DEBUG_TUI_DRAFT={d} HOH_DEBUG_TUI_COMMAND_LOG={b} HOH_DEBUG_TUI_KEYS={k} {hoh} attach {run}; printf %s \"$?\" > {st}",
        go = sh_quote(go.as_os_str()),
        st = sh_quote(status.as_os_str()),
        d = sh_quote(draft_file.as_os_str()),
        b = sh_quote(bound.as_os_str()),
        k = sh_quote(keys.as_os_str()),
        hoh = sh_quote(OsStr::new(world::HOH)),
        run = sh_quote(OsStr::new(&f.run)),
    );
    let outer = Pty::new(ROWS, COLS)?;
    let mut tmux = Tmux {
        socket: dir.join("s"),
        outer,
        client: None,
        server: None,
        hoh: None,
    };
    let (cols, rows) = (COLS.to_string(), ROWS.to_string());
    let project = f.world.project();
    let socket = tmux.socket.clone();
    let tmux_path = tmux_bin()?;
    tmux.client = Some(f.world.spawn_pty_with(
        &tmux.outer,
        tmux_path.as_os_str(),
        &[
            "-S",
            socket.to_str().ok_or("socket path")?,
            "-f",
            conf.to_str().ok_or("conf path")?,
            "new-session",
            "-s",
            "s3",
            "-x",
            &cols,
            "-y",
            &rows,
            "-c",
            project.to_str().ok_or("project path")?,
            &pane,
        ],
        true,
        &[("LC_ALL", OsStr::new("C.UTF-8"))],
    )?);
    let mut ids = String::new();
    let started = wait_until("server start", || {
        Ok(
            match tmux.ctl(&[
                "display-message",
                "-p",
                "-t",
                "s3:0.0",
                "#{pid} #{pane_pid}",
            ]) {
                // The session can answer before its pane's process exists (#{pane_pid} still empty on a slow
                // runner, PR #189's CI): wait until both pids are there.
                Ok(out) => {
                    let ready = out.split(' ').filter(|f| f.parse::<u32>().is_ok()).count() == 2;
                    ids = out;
                    ready
                }
                Err(_) => false,
            },
        )
    });
    if let Err(e) = started {
        let shown = pty::squash(&tmux.outer.output());
        return Err(format!("{e}; the tmux client's terminal showed: {shown}").into());
    }
    let mut fields = ids.split(' ').map(str::parse::<u32>);
    let server: u32 = fields.next().ok_or("server pid")??;
    let pane_pid: u32 = fields.next().ok_or("pane pid")??;
    tmux.server = Some((
        server,
        hoh_agents::identity::start_id(server)?.ok_or("server start")?,
    ));
    tmux.ctl(&[
        "pipe-pane",
        "-O",
        "-t",
        "s3:0.0",
        &format!("cat >> {}", sh_quote(tap.as_os_str())),
    ])?;
    std::fs::write(&go, b"")?;
    // hoh is the pane shell's child: found by its parent pid and its executable, then recorded with its start time.
    let mut hoh_pid = 0u32;
    wait_until("hoh in the pane", || {
        hoh_pid = child_running(pane_pid, Path::new(world::HOH))?.unwrap_or(0);
        Ok(hoh_pid != 0)
    })?;
    let hoh_start = hoh_agents::identity::start_id(hoh_pid)?.ok_or("hoh start")?;
    tmux.hoh = Some((hoh_pid, hoh_start.clone()));
    tmux.outer.wait_for(&format!("run {}", f.run), 0, WAIT)?;
    wait_until("first frame", || Ok(draft(&draft_file)?.is_some()))?;

    // Keys typed into tmux's client terminal reach the application.
    tmux.outer.send("甲".as_bytes())?;
    wait_until("甲", || Ok(draft(&draft_file)?.as_deref() == Some("甲")))?;
    // A click on the pane: tmux (mouse on) owns it; whether it forwards it is not asserted (exempt). The next key
    // must still arrive whole, and nothing of the click may become text.
    tmux.outer.send(b"\x1b[<0;10;5M\x1b[<0;10;5m")?;
    tmux.outer.send("乙".as_bytes())?;
    wait_until("乙", || Ok(draft(&draft_file)?.as_deref() == Some("甲乙")))?;
    let clicks: Vec<Value> = read_json_lines(&keys)?
        .into_iter()
        .filter(|v| v.get("mouse").is_some())
        .collect();
    eprintln!("S3 tmux mouse-on: click events that reached hoh (exempt either way): {clicks:?}");
    assert!(
        read_json_lines(&bound)?.is_empty(),
        "the click sent nothing"
    );
    tmux.outer.send(b"\r")?;
    wait_until("one bound SendInput", || {
        Ok(read_json_lines(&bound)?
            .iter()
            .filter(|v| v.get("bound").is_some())
            .count()
            == 1)
    })?;
    f.sent("甲乙", 1)?;

    // Exit: SIGTERM to the verified hoh; the pane shell writes its exit status.
    assert!(hoh_agents::identity::signal_if_same(
        hoh_pid,
        &hoh_start,
        rustix::process::Signal::TERM
    )?);
    let mut code = String::new();
    wait_until("hoh's exit status from the pane shell", || {
        code = std::fs::read_to_string(&status).unwrap_or_default();
        Ok(!code.is_empty())
    })?;
    assert_eq!(code, "143", "hoh's exit status after SIGTERM");
    wait_until("tap closed after the alternate screen left", || {
        Ok(std::fs::read(&tap).is_ok_and(|t| count(&t, b"\x1b[?1049l") == 1))
    })?;
    let tapped = std::fs::read(&tap)?;
    std::fs::write(dir.join("tap.copy.bin"), &tapped)?;
    if let Some(root) = std::env::var_os("HOH_S1_EVIDENCE") {
        let at = PathBuf::from(root).join("tmux-mouse");
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("app-tap.bin"), &tapped)?;
        std::fs::write(at.join("outer.bin"), tmux.outer.output())?;
    }
    // The application's own bytes, before tmux translated them: each mode enabled once and turned off once after.
    for mode in ["1000", "1002", "1006", "2004", "1049"] {
        let on = format!("\x1b[?{mode}h");
        let off = format!("\x1b[?{mode}l");
        assert_eq!(count(&tapped, on.as_bytes()), 1, "{mode} enabled once");
        let at = pty::find(&tapped, on.as_bytes(), 0).ok_or("enable")?;
        assert_eq!(
            count(&tapped[at..], off.as_bytes()),
            1,
            "{mode} turned off exactly once after it was enabled"
        );
    }
    assert_eq!(count(&tapped, b"\x1b[?1003h"), 0, "1003 is never enabled");
    f.untouched_but_sent(1)?;
    drop(tmux);
    Ok(())
}

/// AC-015-02's tmux mouse-capture clause on the active tmux path (tmux and SSH in tmux) with tmux's mouse on, as
/// part of `test_015_02_tmux` / `test_015_02_ssh_tmux` (T07S3B-R-207). hoh runs with `ui.mouse = true` in the
/// path's pane; the pane's output is tapped (`pipe-pane -O`) before hoh starts. Keys typed into the outer terminal
/// arrive whole, a click tmux owns is exempt, nothing of it becomes text or a command, Enter sends exactly once, and
/// hoh's own output turns each mode it enabled off exactly once after enabling it; 1003 is never enabled.
#[allow(dead_code)] // the matrix binary calls this
pub(crate) fn mouse_capture_exit_pairing() -> R {
    let kind = super::transport::active_kind();
    if !matches!(
        kind,
        super::transport::Kind::Tmux { mouse: true }
            | super::transport::Kind::SshTmux { mouse: true }
    ) {
        return Err(
            format!("the mouse-capture clause needs tmux with mouse on, not {kind:?}").into(),
        );
    }
    let f = Fixture::with_ui("[ui]\nmouse = true\n")?;
    let tap = f.world.root().join("mouse-capture.tap");
    let mut c = super::Client::open_tapped(&f.world, &f.run, "mouse-capture", Some(&tap))?;
    c.send("甲".as_bytes())?;
    // A click on the pane: tmux owns it; whether it forwards it is not asserted (exempt either way).
    c.pty.send(b"\x1b[<0;10;5M\x1b[<0;10;5m")?;
    c.send("乙".as_bytes())?;
    assert_eq!(c.draft()?, "甲乙", "{kind:?}: the next key arrived whole");
    c.no_bound_commands()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("甲乙", 1)?;
    c.close()?;
    wait_until("the tap after the alternate screen left", || {
        Ok(std::fs::read(&tap).is_ok_and(|t| count(&t, b"\x1b[?1049l") == 1))
    })?;
    let tapped = std::fs::read(&tap)?;
    for mode in ["1000", "1002", "1006", "2004", "1049"] {
        let on = format!("\x1b[?{mode}h");
        let off = format!("\x1b[?{mode}l");
        assert_eq!(
            count(&tapped, on.as_bytes()),
            1,
            "{kind:?}: {mode} enabled once"
        );
        let at = pty::find(&tapped, on.as_bytes(), 0).ok_or("enable")?;
        assert_eq!(
            count(&tapped[at..], off.as_bytes()),
            1,
            "{kind:?}: {mode} turned off exactly once after it was enabled"
        );
    }
    assert_eq!(
        count(&tapped, b"\x1b[?1003h"),
        0,
        "{kind:?}: 1003 is never enabled"
    );
    f.untouched_but_sent(1)?;
    super::transport::finished(super::transport::MOUSE_CAPTURE);
    Ok(())
}

/// The tmux pane's own rows (`capture-pane -p -N`), written blanks kept. `Ok(None)` when this
/// path has no pane. A tmux path with no capture by `end`, or an empty one, is an error.
///
/// Only the S3 clauses call this, and that module is itself behind `tui-acceptance`. `tui_pty`
/// compiles this file without the feature, so the function is not there for that target.
#[cfg(feature = "tui-acceptance")]
pub(crate) fn capture_pane(client: &super::Client, end: Instant) -> R<Option<Vec<String>>> {
    if !super::transport::active_kind().tmux() {
        return Ok(None);
    }
    let sup = client
        .supervision
        .as_ref()
        .ok_or("a tmux path has no supervision")?;
    let text = sup
        .tmux_by(&["capture-pane", "-p", "-N", "-t", "s3b:0.0"], end)?
        .ok_or("capture-pane returned nothing on a tmux path")?;
    let rows: Vec<String> = text.lines().map(str::to_owned).collect();
    if rows.iter().all(|row| row.trim_end().is_empty()) {
        return Err("capture-pane rows are empty on a tmux path".into());
    }
    Ok(Some(rows))
}

/// What the S3 clauses know of the bytes behind a change of the terminal's size (S3-21); behind the same feature.
#[cfg(feature = "tui-acceptance")]
pub(crate) mod resized {
    /// What a terminal of `rows` rows gets first then, and what is somewhere behind that: from hoh, or from tmux.
    pub(crate) fn redraw(rows: u16) -> (String, &'static str) {
        const RESET: &str =
            "\x1b(B\x1b[m\x1b[?12l\x1b[?25h\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l";
        match super::super::transport::active_kind().tmux() {
            false => ("\x1b[2J".to_owned(), ""),
            true => (format!("{RESET}\x1b[1;1H\x1b[1;{rows}r"), "\x1b[J"),
        }
    }

    /// `new` came while the size changed to `rows` rows. If it is, so far, that redraw, it was written for the new size: whoever
    /// writes there may be faster than the one who changed it. Anything else was written for the old one.
    pub(crate) fn came(rows: u16, new: &str) -> Result<(), String> {
        let (first, _) = redraw(rows);
        if new.starts_with(&first) || first.starts_with(new) {
            return Ok(());
        }
        Err(format!(
            "output came while the size was changed: a test error, run it again: {new:?}"
        ))
    }

    #[test]
    fn t07s4b2c_a_redraw_while_the_size_changes_is_not_old_output() {
        for new in ["", "\x1b[", "\x1b[2J", "\x1b[2J\x1b[H> "] {
            assert_eq!(came(30, new), Ok(()), "{new:?}");
        }
        for old in ["\x1b[29;1H60", "x\x1b[2J"] {
            assert!(came(30, old).is_err(), "accepted: {old:?}");
        }
    }
}

/// How the S3 clauses judge what hoh leaves behind: what its own bytes say of the private modes, in order, that the terminal
/// has none of them on at the end, and that its settings are the ones before. Beside [`capture_pane`], as the clauses read it from the pane's tap; behind the same feature.
#[cfg(feature = "tui-acceptance")]
pub(crate) mod modes {
    /// Every mode vt100 can be asked for is off, and the cursor is shown.
    pub(crate) fn all_off(screen: &vt100::Screen) -> Result<(), String> {
        let mouse = screen.mouse_protocol_mode();
        let encoding = screen.mouse_protocol_encoding();
        let plain = vt100::MouseProtocolEncoding::Default;
        let on = [
            ("the alternate screen", screen.alternate_screen()),
            ("bracketed paste", screen.bracketed_paste()),
            ("the mouse", mouse != vt100::MouseProtocolMode::None),
            ("the mouse encoding", encoding != plain),
            ("application cursor keys", screen.application_cursor()),
            ("the application keypad", screen.application_keypad()),
            ("a hidden cursor", screen.hide_cursor()),
        ];
        let on = on.iter().filter_map(|(name, on)| on.then_some(*name));
        let on: Vec<&str> = on.collect();
        if on.is_empty() {
            return Ok(());
        }
        Err(format!("left on: {on:?}"))
    }

    /// The terminal that got `bytes`.
    fn shown(bytes: &[u8]) -> vt100::Screen {
        let mut parser = vt100::Parser::default();
        parser.process(bytes);
        parser.screen().clone()
    }

    /// The private modes hoh sets with the mouse on, in the order `terminal.rs` `open_with` sets them and `close` takes them back.
    const OPENED: [u16; 5] = [1049, 2004, 1000, 1002, 1006];
    const CLOSED: [u16; 5] = [1006, 1002, 1000, 2004, 1049];
    /// What `reset_private_modes` takes back before the first of them, whoever set it; then it shows the cursor.
    const RESET: [u16; 5] = [1000, 1002, 1003, 1006, 2004];
    const CURSOR: u16 = 25;

    /// The private modes set (`h`) and taken back (`l`) in `bytes`, in order. hoh sends no other kind of control sequence than
    /// these, `H`, `J` and `m`; one that is there would be a mode nobody looks at.
    fn private_modes(bytes: &[u8]) -> Result<Vec<(u16, bool)>, String> {
        let mut modes = Vec::new();
        for part in bytes.split(|b| *b == 0x1b).skip(1) {
            let shown = String::from_utf8_lossy(&part[..part.len().min(12)]);
            let other = || format!("ESC {shown:?} is no sequence of hoh's");
            let rest = part.strip_prefix(b"[").ok_or_else(other)?;
            let end = rest
                .iter()
                .position(|b| (0x40..0x7f).contains(b))
                .ok_or_else(other)?;
            let text = std::str::from_utf8(&rest[..end]).map_err(|_| other())?;
            match (text.strip_prefix('?'), rest[end]) {
                (Some(numbers), b'h' | b'l') => {
                    for n in numbers.split(';') {
                        modes.push((n.parse().map_err(|_| other())?, rest[end] == b'h'));
                    }
                }
                (None, b'H' | b'J' | b'm')
                    if text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b";:".contains(&b)) => {}
                _ => return Err(other()),
            }
        }
        Ok(modes)
    }

    /// The modes over the whole session: the start's reset, each mode opened once while closed and closed once while open, all in
    /// the product's order, and nothing else is said of any; from the opening on every hidden cursor is shown again, the last one
    /// too; and a terminal that got these bytes has every mode off.
    pub(crate) fn modes(bytes: &[u8]) -> Result<(), String> {
        let list = |modes: &[u16], on| modes.iter().map(|mode| (*mode, on)).collect::<Vec<_>>();
        let due = [
            list(&RESET, false),
            list(&[CURSOR], true),
            list(&OPENED, true),
            list(&CLOSED, false),
        ];
        let mut due = due.concat().into_iter().peekable();
        let mut open: Vec<u16> = Vec::new();
        let (mut entered, mut hides, mut shows, mut cursor) = (false, 0, 0, false);
        let name = |(mode, on): (u16, bool)| format!("{mode}{}", if on { 'h' } else { 'l' });
        for (mode, on) in private_modes(bytes)? {
            let next = due.peek().copied();
            if mode == CURSOR && entered {
                cursor = on;
                hides += usize::from(!on);
                shows += usize::from(on && hides > 0);
            } else if next == Some((mode, on)) {
                due.next();
                entered |= mode == OPENED[0];
                open.retain(|other| *other != mode);
                if on && entered {
                    open.push(mode);
                }
            } else {
                let next = next.map_or("nothing".to_owned(), name);
                return Err(format!(
                    "{} where {next} is due; open are {open:?}",
                    name((mode, on))
                ));
            }
        }
        if let Some(next) = due.next() {
            return Err(format!(
                "it ends where {} is due; open are {open:?}",
                name(next)
            ));
        }
        if !cursor {
            return Err("the cursor is not shown at the end".to_owned());
        }
        if hides != shows {
            return Err(format!(
                "the cursor is hidden {hides} times and shown {shows}"
            ));
        }
        all_off(&shown(bytes))
    }

    /// S3-18 (T07S3-R-206), and the others: one mode alone left on is named.
    #[test]
    fn t07s4b2c_judge_negative_a_mode_left_on() {
        assert_eq!(all_off(&shown(b"x")), Ok(()));
        for (on, name) in [
            ("\x1b[?1006h", "the mouse encoding"),
            ("\x1b[?1000h", "the mouse"),
            ("\x1b[?2004h", "bracketed paste"),
            ("\x1b[?25l", "a hidden cursor"),
        ] {
            let err = all_off(&shown(on.as_bytes())).expect_err(name);
            assert_eq!(err, format!("left on: [{name:?}]"));
        }
    }

    /// A session as hoh writes it, `old` replaced by `new`.
    fn session(old: &str, new: &str) -> Vec<u8> {
        let modes = |list: &[u16], end| -> String {
            list.iter()
                .map(|mode| format!("\x1b[?{mode}{end}"))
                .collect()
        };
        let good = [
            "BEFORE\r\n",
            &modes(&RESET, 'l'),
            "\x1b[?25h",
            &modes(&OPENED, 'h'),
            "\x1b[?25l\x1b[H\x1b[1;38;5;6mhoh\x1b[m",
            &modes(&CLOSED, 'l'),
            "\x1b[?25h\r\nAFTER\r\n",
        ]
        .concat();
        assert_eq!(modes_text(&good), Ok(()));
        assert_eq!(good.matches(old).count(), 1, "{old:?}");
        good.replace(old, new).into_bytes()
    }

    fn modes_text(text: &str) -> Result<(), String> {
        modes(text.as_bytes())
    }

    #[test]
    fn t07s4b2c_judge_negative_unclosed_paste() {
        let end = "\x1b[?2004l\x1b[?1049l";
        let wrong = [
            ("\x1b[?1049l", "1049l where 2004l is due"),
            // R-103: a count of openings and closings finds these two in order.
            (
                "\x1b[?2004l\x1b[?2004l\x1b[?2004h\x1b[?1049l",
                "2004l where 1049l is due",
            ),
            (
                "\x1b[?2004l\x1b[?2004h\x1b[?2004l\x1b[?1049l",
                "2004h where 1049l is due",
            ),
            (
                "\x1b[?2004l\x1b[?1049l\x1b[?2004l",
                "2004l where nothing is due",
            ),
            ("\x1b[?2004l", "it ends where 1049l is due"),
        ];
        for (new, why) in wrong {
            let err = modes(&session(end, new)).expect_err(new);
            assert!(err.contains(why), "{new:?}: {err}");
        }
    }

    #[test]
    fn t07s4b2c_judge_negative_nothing_opened() {
        let reset = "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h";
        for (bytes, due) in [("", "1000l"), (reset, "1049h")] {
            let err = modes_text(bytes).expect_err("a session that opened nothing must be refused");
            assert!(
                err.contains(&format!("it ends where {due} is due")),
                "{err}"
            );
        }
        // Opened twice, out of order; the start's reset with one twice, missing, in another order, without the cursor (S3-16); a
        // cursor left hidden, hidden once more than shown; sequences hoh does not send.
        for (old, new, why) in [
            (
                "\x1b[?1049h",
                "\x1b[?1049h\x1b[?1049h",
                "1049h where 2004h is due",
            ),
            ("\x1b[?1002h", "", "1006h where 1002h is due"),
            (
                "\x1b[?1003l",
                "\x1b[?1003l\x1b[?1003l",
                "1003l where 1006l is due",
            ),
            ("\x1b[?1003l", "", "1006l where 1003l is due"),
            (
                "\x1b[?1000l\x1b[?1002l",
                "\x1b[?1002l\x1b[?1000l",
                "1002l where 1000l is due",
            ),
            (
                "\x1b[?25h\x1b[?1049h",
                "\x1b[?1049h",
                "1049h where 25h is due",
            ),
            (
                "\x1b[?25l\x1b[H",
                "\x1b[?25l\x1b[?25l\x1b[H",
                "hidden 2 times and shown 1",
            ),
            (
                "\x1b[?25h\r\nAFTER",
                "\x1b[?25l\r\nAFTER",
                "the cursor is not shown",
            ),
            ("\x1b[H", "\x1b[>1u", "no sequence of hoh's"),
            ("\x1b[H", "\x1b=", "no sequence of hoh's"),
        ] {
            let err = modes(&session(old, new)).expect_err(new);
            assert!(err.contains(why), "{new:?}: {err}");
        }
    }

    #[test]
    fn t07s4b2c_judge_negative_1003_opened() {
        // 1003 is opened and later closed. Pairing alone must not accept it.
        let opened = "\x1b[?1006h\x1b[?25l\x1b[H";
        let wrong = session(opened, "\x1b[?1006h\x1b[?1003h\x1b[H\x1b[?1003l");
        let err = modes(&wrong).expect_err("1003 opened must be refused");
        assert!(err.contains("1003h where 1006l is due"), "{err}");
    }

    pub(crate) fn judge_stty(before: &str, after: &str) -> Result<(), String> {
        let before = before.trim();
        let after = after.trim();
        if before.is_empty() || after.is_empty() {
            return Err(format!(
                "stty -g is empty:\nbefore {before:?}\nafter  {after:?}"
            ));
        }
        if before != after {
            return Err(format!(
                "stty while the session is alive:\nbefore {before}\nafter  {after}"
            ));
        }
        Ok(())
    }

    #[test]
    fn t07s4b2c_judge_negative_empty_stty() {
        let err = judge_stty("", "").expect_err("empty stty -g must be refused");
        assert!(err.contains("stty") || err.contains("empty"), "{err}");
        let blank = judge_stty("  ", "  ").expect_err("blank stty -g must be refused");
        assert!(blank.contains("empty"), "{blank}");
        assert!(judge_stty("500", "500").is_ok());
    }
}
