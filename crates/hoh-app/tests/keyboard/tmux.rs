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

/// The tmux pane's own rows (`capture-pane -p -N`), trailing blanks removed. `Ok(None)` when this
/// path has no pane. A tmux path with no capture, or an empty one, is an error.
///
/// Only the S3 clauses call this, and that module is itself behind `tui-acceptance`. `tui_pty`
/// compiles this file without the feature, so the function is not there for that target.
#[cfg(feature = "tui-acceptance")]
pub(crate) fn capture_pane(client: &super::Client) -> R<Option<Vec<String>>> {
    if !super::transport::active_kind().tmux() {
        return Ok(None);
    }
    let sup = client
        .supervision
        .as_ref()
        .ok_or("a tmux path has no supervision")?;
    let text = sup
        .tmux(&["capture-pane", "-p", "-N", "-t", "s3b:0.0"])?
        .ok_or("capture-pane returned nothing on a tmux path")?;
    let rows: Vec<String> = text
        .lines()
        .map(|line| line.trim_end().to_owned())
        .collect();
    if rows.iter().all(|row| row.is_empty()) {
        return Err("capture-pane rows are empty on a tmux path".into());
    }
    Ok(Some(rows))
}
