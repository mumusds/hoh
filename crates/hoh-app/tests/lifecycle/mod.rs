//! AC-015-04 / TEST-015-04, M4-T07 S2. The outer terminal is this process's vt100 parse of the PTY
//! byte stream. The baseline is the stream before `hoh` is spawned. The round-trip snapshot is that
//! stream truncated at the end of this instance's teardown (the single `1049l` and the CSI/CAN that
//! follow it), before any diagnostic or a later shell write.

use super::pty::{self, Hoh, Pty, R, exit_within, spawn_in};
use super::{Project, hoh_out, hosts_of};
use rustix::process::Signal;
use std::path::Path;
use std::time::{Duration, Instant};

const ROWS: u16 = 30;
const COLS: u16 = 100;
const WAIT: Duration = Duration::from_secs(20);
/// 1-based cursor the seed leaves on the primary screen. Different from [`SAVED_CUP_ROW`].
const CURSOR_CUP_ROW: u16 = 12;
const CURSOR_CUP_COL: u16 = 8;
/// 1-based DECSC position, not the live cursor.
const SAVED_CUP_ROW: u16 = 4;
const SAVED_CUP_COL: u16 = 2;
const SENTINEL: &str = "SENTINEL-01504";

/// One private-mode CSI that was fully carried out: mode number, true when the final byte is `h`.
#[derive(Debug, PartialEq, Eq)]
struct Mode {
    mode: u16,
    high: bool,
    end: usize,
}

fn modes_of(bytes: &[u8]) -> Vec<Mode> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b || bytes.get(i + 1) != Some(&b'[') {
            i += 1;
            continue;
        }
        let start = i;
        i += 2;
        let private = bytes.get(i) == Some(&b'?');
        if private {
            i += 1;
        }
        let param_at = i;
        while i < bytes.len() && !matches!(bytes[i], 0x40..=0x7e) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let final_byte = bytes[i];
        let end = i + 1;
        if private && matches!(final_byte, b'h' | b'l') {
            let params = &bytes[param_at..i];
            for piece in params.split(|b| *b == b';') {
                if piece.is_empty() {
                    continue;
                }
                if let Ok(text) = std::str::from_utf8(piece)
                    && let Ok(mode) = text.parse::<u16>()
                {
                    out.push(Mode {
                        mode,
                        high: final_byte == b'h',
                        end: end.max(start),
                    });
                }
            }
        }
        i = end;
    }
    out
}

fn count_mode(modes: &[Mode], mode: u16, high: bool) -> usize {
    modes
        .iter()
        .filter(|m| m.mode == mode && m.high == high)
        .count()
}

/// Bytes of `hoh` up to and including the teardown CSIs that follow its `1049l`.
fn through_teardown(hoh: &[u8]) -> R<&[u8]> {
    let modes = modes_of(hoh);
    let entered = modes
        .iter()
        .find(|m| m.mode == 1049 && m.high)
        .ok_or("this instance never sent 1049h")?;
    let left = modes
        .iter()
        .find(|m| m.mode == 1049 && !m.high && m.end > entered.end)
        .ok_or("this instance never sent 1049l")?;
    let mut i = left.end;
    while i < hoh.len() {
        if hoh[i] == 0x18 {
            i += 1;
            continue;
        }
        if hoh[i] != 0x1b {
            break;
        }
        let next = i + 1;
        if hoh.get(next) != Some(&b'[') {
            // A two-byte escape (DECSC/DECRC would be one). Stop before it: teardown is CSI.
            break;
        }
        i += 2;
        while i < hoh.len() && !matches!(hoh[i], 0x40..=0x7e) {
            i += 1;
        }
        if i >= hoh.len() {
            break;
        }
        i += 1;
    }
    Ok(&hoh[..i])
}

fn parser(bytes: &[u8]) -> R<vt100::Parser> {
    let rows = std::num::NonZeroU16::new(ROWS).ok_or("rows")?;
    let cols = std::num::NonZeroU16::new(COLS).ok_or("cols")?;
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(bytes);
    Ok(parser)
}

fn row_text(screen: &vt100::Screen, row: u16) -> String {
    let mut line = String::new();
    let mut col = 0u16;
    while col < COLS {
        let Some(cell) = screen.cell(row, col) else {
            break;
        };
        if cell.is_wide_continuation() {
            col += 1;
            continue;
        }
        let text = cell.contents();
        if text.is_empty() {
            line.push(' ');
        } else {
            line.push_str(text);
        }
        col += 1;
    }
    line
}

fn grid(screen: &vt100::Screen) -> Vec<String> {
    (0..ROWS).map(|row| row_text(screen, row)).collect()
}

/// Markers on fixed rows, then the live cursor. `decsc` saves a different row first.
fn seed_bytes(decsc: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1b[H\x1b[2J");
    for (row, text) in [
        (2u16, "S2ROW02-ALPHA"),
        (5, "S2ROW05-BRAVO"),
        (9, "S2ROW09-CHARLIE"),
        (14, "S2ROW14-DELTA"),
        (20, "S2ROW20-ECHO"),
    ] {
        out.extend_from_slice(format!("\x1b[{row};1H{text}").as_bytes());
    }
    if decsc {
        out.extend_from_slice(format!("\x1b[{SAVED_CUP_ROW};{SAVED_CUP_COL}H\x1b7").as_bytes());
    }
    out.extend_from_slice(format!("\x1b[{CURSOR_CUP_ROW};{CURSOR_CUP_COL}H").as_bytes());
    out
}

fn leftover_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1b[H\x1b[2J\x1b[2;1HPRIMARY-BEFORE-LEFTOVER");
    // Previous process: alternate screen, mouse, any-motion, SGR, bracketed paste, cursor hidden.
    out.extend_from_slice(
        b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?2004h\x1b[?25l",
    );
    out.extend_from_slice(b"\x1b[1;1HALT-LEFTOVER-NOT-A-PROMISE");
    out
}

fn write_seed(pty: &Pty, bytes: &[u8], echo_off: bool) -> R {
    let script = if echo_off {
        "import os,sys,termios\nfd=1\na=termios.tcgetattr(fd)\na[3]&=~termios.ECHO\ntermios.tcsetattr(fd,termios.TCSANOW,a)\nos.write(fd,os.environ['HOH_SEED'].encode('latin1'))\n"
    } else {
        "import os\nos.write(1,os.environ['HOH_SEED'].encode('latin1'))\n"
    };
    let mut child = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .env("HOH_SEED", std::str::from_utf8(bytes)?)
        .stdin(pty.stdio()?)
        .stdout(pty.stdio()?)
        .stderr(pty.stdio()?)
        .spawn()?;
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("seed writer exited {status}").into());
    }
    Ok(())
}

fn wait_marker(pty: &Pty, marker: &str) -> R<usize> {
    let end = Instant::now() + WAIT;
    let needle = marker.as_bytes();
    while Instant::now() < end {
        let out = pty.output();
        if out.windows(needle.len()).any(|w| w == needle) {
            return Ok(out.len());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("seed marker {marker:?} was not on the PTY").into())
}

fn mouse_config(project: &Path) -> R {
    let dir = project.join(".hoh");
    std::fs::create_dir_all(&dir)?;
    // A present file must name this release. `mouse = true` is also the default; the file makes
    // the pairing depend on the setting the shell reads, not on the absence of a file.
    std::fs::write(
        dir.join("config.toml"),
        "config_version = \"1.0\"\n\n[ui]\nmouse = true\n",
    )?;
    Ok(())
}

struct Held {
    child: Hoh,
    pty: Pty,
    /// `stty -g` after the seed and before `hoh`.
    entry_stty: String,
    /// `stty -g` before the seed, when the seed itself changes termios.
    original_stty: String,
    seed_len: usize,
    project: Project,
    _home: tempfile::TempDir,
}

impl Held {
    fn open(bytes: &[u8], marker: &str, echo_off: bool, env: &[(&str, &str)]) -> R<Held> {
        let home = tempfile::tempdir()?;
        let project = Project::bare()?;
        mouse_config(project.path())?;
        let pty = Pty::new(ROWS, COLS)?;
        let original_stty = pty.stty()?;
        write_seed(&pty, bytes, echo_off)?;
        wait_marker(&pty, marker)?;
        let seed_len = pty.output().len();
        let entry_stty = pty.stty()?;
        let child = spawn_in(&pty, project.path(), home.path(), &[], env)?;
        Ok(Held {
            child,
            pty,
            entry_stty,
            original_stty,
            seed_len,
            project,
            _home: home,
        })
    }
}

fn hoh_bytes(held: &Held) -> Vec<u8> {
    let out = held.pty.output();
    out.get(held.seed_len..).unwrap_or_default().to_vec()
}

fn assert_one_leave(hoh: &[u8]) -> R<Vec<Mode>> {
    let modes = modes_of(hoh);
    let enters = count_mode(&modes, 1049, true);
    let leaves = count_mode(&modes, 1049, false);
    if enters != 1 || leaves != 1 {
        return Err(format!("1049h={enters} 1049l={leaves}, want one pair").into());
    }
    if count_mode(&modes, 1047, true) != 0 || count_mode(&modes, 1047, false) != 0 {
        return Err("1047 was sent".into());
    }
    let first_enter = modes
        .iter()
        .find(|m| m.mode == 1049 && m.high)
        .ok_or("1049h")?;
    if modes
        .iter()
        .any(|m| m.mode == 1049 && !m.high && m.end <= first_enter.end)
    {
        return Err("1049l was sent before this instance's 1049h".into());
    }
    Ok(modes)
}

fn assert_start_reset(modes: &[Mode]) -> R<()> {
    let enter = modes
        .iter()
        .position(|m| m.mode == 1049 && m.high)
        .ok_or("1049h")?;
    let prefix: Vec<(u16, bool)> = modes[..enter].iter().map(|m| (m.mode, m.high)).collect();
    let want = [
        (1000u16, false),
        (1002, false),
        (1003, false),
        (1006, false),
        (2004, false),
        (25, true),
    ];
    if prefix.as_slice() != want {
        return Err(format!("start reset before 1049h was {prefix:?}, want {want:?}").into());
    }
    Ok(())
}

fn assert_mouse_paired(modes: &[Mode]) -> R<()> {
    if count_mode(modes, 1003, true) != 0 {
        return Err("1003h was enabled".into());
    }
    for (mode, high, n) in [
        (1000u16, true, 1usize),
        (1002, true, 1),
        (1006, true, 1),
        (1000, false, 2),
        (1002, false, 2),
        (1003, false, 1),
        (1006, false, 2),
        (2004, true, 1),
        (2004, false, 2),
    ] {
        let got = count_mode(modes, mode, high);
        if got != n {
            return Err(format!(
                "mode {mode}{} count {got}, want {n}",
                if high { "h" } else { "l" }
            )
            .into());
        }
    }
    let enter = modes
        .iter()
        .find(|m| m.mode == 1049 && m.high)
        .ok_or("1049h")?;
    for mode in [1000u16, 1002, 1006] {
        let on = modes
            .iter()
            .find(|m| m.mode == mode && m.high)
            .ok_or(format!("{mode}h missing"))?;
        if on.end <= enter.end {
            return Err(format!("{mode}h was not after 1049h").into());
        }
        let off_after = modes
            .iter()
            .any(|m| m.mode == mode && !m.high && m.end > on.end);
        if !off_after {
            return Err(format!("{mode}h has no later {mode}l").into());
        }
    }
    Ok(())
}

fn assert_terminal_idle(bytes: &[u8]) -> R<()> {
    let screen = parser(bytes)?.screen().clone();
    if screen.hide_cursor() {
        return Err("the cursor is hidden".into());
    }
    if screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None {
        return Err(format!("mouse mode {:?}", screen.mouse_protocol_mode()).into());
    }
    if screen.mouse_protocol_encoding() != vt100::MouseProtocolEncoding::Default {
        return Err(format!("mouse encoding {:?}", screen.mouse_protocol_encoding()).into());
    }
    if screen.bracketed_paste() {
        return Err("bracketed paste is still on".into());
    }
    if screen.alternate_screen() {
        return Err("still on the alternate screen at the teardown cutoff".into());
    }
    Ok(())
}

fn assert_round_trip(full: &[u8], seed_len: usize, hoh: &[u8]) -> R<()> {
    let teardown = through_teardown(hoh)?;
    let mut joined = full[..seed_len].to_vec();
    joined.extend_from_slice(teardown);
    let before = parser(&full[..seed_len])?;
    let after = parser(&joined)?;
    let (brow, bcol) = before.screen().cursor_position();
    let (arow, acol) = after.screen().cursor_position();
    if (brow, bcol) != (CURSOR_CUP_ROW - 1, CURSOR_CUP_COL - 1) {
        return Err(format!("baseline cursor {brow},{bcol} is not row r col c").into());
    }
    if (arow, acol) != (brow, bcol) {
        return Err(
            format!("cursor after teardown is {arow},{acol}, baseline {brow},{bcol}").into(),
        );
    }
    let left = grid(before.screen());
    let right = grid(after.screen());
    if left != right {
        return Err(format!("primary rows differ\nbefore:\n{left:?}\nafter:\n{right:?}").into());
    }
    Ok(())
}

fn assert_stty(held: &Held) -> R<()> {
    let now = held.pty.stty()?;
    if now != held.entry_stty {
        return Err(format!(
            "stty after exit differs from entry\nentry {}\nnow   {now}",
            held.entry_stty
        )
        .into());
    }
    Ok(())
}

fn release_hosts(project: &Project) -> R<()> {
    let path = project.path().to_path_buf();
    // Drop is the owner's stop. Calling it twice is idempotent; do it explicitly so a success
    // path checks the listing after the stop, not only from Drop.
    super::stop_hosts(&path);
    let left = hosts_of(&path)?;
    if !left.is_empty() {
        return Err(format!("hoh __host leaked after stop: {left:?}").into());
    }
    Ok(())
}

fn detach_and_wait(held: &mut Held) -> R<i32> {
    let from = held.pty.output().len();
    held.pty.wait_for("host 已连接", held.seed_len, WAIT)?;
    pty::in_poll(&held.child, WAIT)?;
    held.pty.send(b"\x03")?;
    held.pty.wait_for("脱离", from, WAIT).map_err(|e| {
        let screen = pty::snapshot(&held.pty.output(), ROWS, COLS).unwrap_or_default();
        format!("{e}\n{screen}")
    })?;
    held.pty.send(b"\r")?;
    let status = exit_within(&mut held.child, WAIT)?;
    held.pty.drained(Duration::from_secs(2))?;
    status
        .code()
        .ok_or_else(|| "hoh exited from a signal".into())
}

fn wait_exit(held: &mut Held) -> R<i32> {
    let status = exit_within(&mut held.child, WAIT)?;
    held.pty.drained(Duration::from_secs(2))?;
    status
        .code()
        .ok_or_else(|| "hoh exited from a signal".into())
}

fn paint_sentinel(pty: &Pty) -> R<()> {
    write_seed(pty, format!("{SENTINEL}\r\n").as_bytes(), false)?;
    wait_marker(pty, SENTINEL)?;
    Ok(())
}

fn assert_sentinel_visible(bytes: &[u8]) -> R<()> {
    let screen = parser(bytes)?.screen().clone();
    let text = screen.contents();
    if !text.contains(SENTINEL) {
        return Err(format!("the sentinel was swallowed\n{text}").into());
    }
    Ok(())
}

fn finish_clean(decsc: bool) -> R<()> {
    let bytes = seed_bytes(decsc);
    let mut held = Held::open(&bytes, "S2ROW20-ECHO", false, &[])?;
    let code = detach_and_wait(&mut held)?;
    if code != 0 {
        return Err(format!("exit {code}, want 0").into());
    }
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    assert_mouse_paired(&modes)?;
    assert_round_trip(&full, held.seed_len, &hoh)?;
    assert_terminal_idle(through_teardown(&hoh)?)?;
    // The idle check above is hoh-only. Re-check the joined stream the outer terminal saw.
    let teardown = through_teardown(&hoh)?;
    let mut joined = full[..held.seed_len].to_vec();
    joined.extend_from_slice(teardown);
    assert_terminal_idle(&joined)?;
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    release_hosts(&held.project)?;
    Ok(())
}

#[test]
fn test_015_04_clean_round_trip_resets_modes_before_alt_and_pairs_mouse() -> R {
    finish_clean(false)
}

#[test]
fn test_015_04_decsc_round_trip_keeps_row_r_and_column() -> R {
    // The saved row is not r. A start-reset `1049l` restores that saved cursor before our `1049h`
    // overwrites it, so the teardown cursor is no longer row r.
    if SAVED_CUP_ROW == CURSOR_CUP_ROW {
        return Err("the fixture saved the live row".into());
    }
    finish_clean(true)
}

#[test]
fn test_015_04_leftover_alt_resets_mouse_and_paste_only() -> R {
    let mut held = Held::open(&leftover_bytes(), "ALT-LEFTOVER-NOT-A-PROMISE", true, &[])?;
    if held.entry_stty == held.original_stty {
        return Err("the leftover seed did not change termios".into());
    }
    let code = detach_and_wait(&mut held)?;
    if code != 0 {
        return Err(format!("exit {code}, want 0").into());
    }
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    assert_mouse_paired(&modes)?;
    let teardown = through_teardown(&hoh)?;
    let mut joined = held.pty.output()[..held.seed_len].to_vec();
    joined.extend_from_slice(teardown);
    assert_terminal_idle(&joined)?;
    // Entry termios, not the termios from before the leftover process.
    assert_stty(&held)?;
    if held.pty.stty()? == held.original_stty {
        return Err("exit restored termios from before the leftover process".into());
    }
    let text = parser(&joined)?.screen().contents();
    if text.contains("ALT-LEFTOVER-NOT-A-PROMISE") {
        return Err("the leftover alt text was treated as the restored primary screen".into());
    }
    release_hosts(&held.project)?;
    Ok(())
}

fn signal_exit(signal: Signal, want: i32) -> R<()> {
    let bytes = seed_bytes(false);
    let mut held = Held::open(&bytes, "S2ROW20-ECHO", false, &[])?;
    held.pty.wait_for("host 已连接", held.seed_len, WAIT)?;
    pty::in_poll(&held.child, WAIT)?;
    pty::signal(&held.child, signal)?;
    let status = exit_within(&mut held.child, WAIT)?;
    held.pty.drained(Duration::from_secs(2))?;
    if status.code() != Some(want) {
        return Err(format!("{signal:?} exit {:?}, want {want}", status.code()).into());
    }
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    assert_mouse_paired(&modes)?;
    assert_round_trip(&full, held.seed_len, &hoh)?;
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    release_hosts(&held.project)?;
    Ok(())
}

#[test]
fn test_015_04_exit_codes_for_detach_signals_panic_and_io() -> R {
    // Detach is exit 0 inside the clean round-trip. Here: signals, panic 101, I/O 74.
    signal_exit(Signal::INT, 130)?;
    signal_exit(Signal::TERM, 143)?;
    signal_exit(Signal::HUP, 129)?;

    let bytes = seed_bytes(false);
    let mut held = Held::open(
        &bytes,
        "S2ROW20-ECHO",
        false,
        &[("HOH_DEBUG_TUI_PANIC", "1")],
    )?;
    held.pty
        .wait_for("HOH_DEBUG_TUI_PANIC", held.seed_len, WAIT)?;
    let code = wait_exit(&mut held)?;
    if code != 101 {
        return Err(format!("panic exit {code}, want 101").into());
    }
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    let left = modes
        .iter()
        .find(|m| m.mode == 1049 && !m.high)
        .ok_or("1049l")?;
    let message = hoh
        .windows(b"HOH_DEBUG_TUI_PANIC".len())
        .position(|w| w == b"HOH_DEBUG_TUI_PANIC")
        .ok_or("panic text missing")?;
    if message < left.end {
        return Err("panic text was written before 1049l".into());
    }
    assert_round_trip(&full, held.seed_len, &hoh)?;
    let screen = parser(&full)?.screen().contents();
    if !screen.contains("HOH_DEBUG_TUI_PANIC") {
        return Err(format!("panic text was swallowed\n{screen}").into());
    }
    assert_stty(&held)?;
    release_hosts(&held.project)?;

    let bytes = seed_bytes(false);
    let mut held = Held::open(
        &bytes,
        "S2ROW20-ECHO",
        false,
        &[("HOH_DEBUG_TUI_INIT_FAIL", "1")],
    )?;
    let code = wait_exit(&mut held)?;
    if code != 74 {
        let bytes = held.pty.output();
        let shown = String::from_utf8_lossy(&bytes);
        return Err(format!("init-fail exit {code}, want 74\n{shown}").into());
    }
    let hoh = hoh_bytes(&held);
    if pty::squash(&hoh).contains("host已连接") {
        return Err("init failed after the workspace was drawn".into());
    }
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    assert_mouse_paired(&modes)?;
    let full = held.pty.output();
    assert_round_trip(&full, held.seed_len, &hoh)?;
    let screen = parser(&full)?.screen().contents();
    if !screen.contains("HOH_DEBUG_TUI_INIT_FAIL") {
        return Err(format!("init-fail diagnostic was swallowed\n{screen}").into());
    }
    assert_stty(&held)?;
    release_hosts(&held.project)?;

    let bytes = seed_bytes(false);
    let mut held = Held::open(
        &bytes,
        "S2ROW20-ECHO",
        false,
        &[("HOH_DEBUG_TUI_PARTIAL_OUTPUT", "1")],
    )?;
    let code = wait_exit(&mut held)?;
    if code != 74 {
        let bytes = held.pty.output();
        let shown = String::from_utf8_lossy(&bytes);
        return Err(format!("partial-output exit {code}, want 74\n{shown}").into());
    }
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    assert_round_trip(&full, held.seed_len, &hoh)?;
    let screen = parser(&full)?.screen().contents();
    if !screen.contains("HOH_DEBUG_TUI_PARTIAL_OUTPUT") {
        return Err(format!("partial-output diagnostic was swallowed\n{screen}").into());
    }
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    assert_stty(&held)?;
    release_hosts(&held.project)?;
    Ok(())
}

#[test]
fn test_015_04_signal_plus_io_keeps_the_signal_code() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    mouse_config(project.path())?;
    let marker = home.path().join("io-and-signal");
    let marker_s = marker.to_str().ok_or("marker path")?;
    let bytes = seed_bytes(false);
    let pty = Pty::new(ROWS, COLS)?;
    let entry = pty.stty()?;
    write_seed(&pty, &bytes, false)?;
    wait_marker(&pty, "S2ROW20-ECHO")?;
    let seed_len = pty.output().len();
    let mut child = spawn_in(
        &pty,
        project.path(),
        home.path(),
        &[],
        &[("HOH_DEBUG_TUI_IO_AND_SIGNAL", marker_s)],
    )?;
    pty.wait_for("host 已连接", seed_len, WAIT)?;
    pty::in_poll(&child, WAIT)?;
    pty::signal(&child, Signal::TERM)?;
    let status = exit_within(&mut child, WAIT)?;
    pty.drained(Duration::from_secs(2))?;
    if status.code() != Some(143) {
        return Err(format!(
            "signal+I/O exit {:?}, want 143 (signal wins over 74)",
            status.code()
        )
        .into());
    }
    if !marker.is_file() {
        return Err("the I/O fault did not run; only the signal was observed".into());
    }
    // `State::exit` also reports a received signal, so the process status alone hides an
    // `outcome` that preferred the I/O error. That path says the I/O failure; the signal path
    // does not.
    let hoh_now = pty.output().get(seed_len..).unwrap_or_default().to_vec();
    if pty::squash(&hoh_now).contains("终端读写失败") {
        return Err("the I/O error was reported; the signal did not win".into());
    }
    let hoh = pty.output().get(seed_len..).unwrap_or_default().to_vec();
    let modes = assert_one_leave(&hoh)?;
    assert_start_reset(&modes)?;
    if pty.stty()? != entry {
        return Err("stty changed".into());
    }
    release_hosts(&project)?;
    Ok(())
}

fn get_run(project: &Path, run_id: &str) -> R<String> {
    use std::io::{Read as _, Write as _};
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
    let mut stream =
        std::os::unix::net::UnixStream::connect(info["socket"].as_str().ok_or("no socket")?)?;
    stream.set_read_timeout(Some(WAIT))?;
    write!(
        stream,
        "GET /v1/runs/{run_id} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-HoH-Token: {}\r\n\r\n",
        info["token"].as_str().ok_or("no token")?
    )?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

#[test]
fn test_015_04_background_run_has_no_pause_or_cancel_and_a_new_client_can_query() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    mouse_config(project.path())?;
    let started = hoh_out(
        project.path(),
        home.path(),
        &["-p", "bg-01504", "--detach", "--output", "json"],
    )?;
    if started.status.code() != Some(0) {
        return Err(format!(
            "detach start {:?}\n{}",
            started.status.code(),
            String::from_utf8_lossy(&started.stderr)
        )
        .into());
    }
    let accepted: serde_json::Value = serde_json::from_slice(&started.stdout)?;
    let run_id = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    if run_id.len() != 36 || !run_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Err(format!("run id {run_id}").into());
    }
    let state_sql = format!("SELECT state FROM runs WHERE run_id = '{run_id}'");
    let before_state = super::scalar(project.path(), &state_sql)?;
    let pauses = super::scalar(
        project.path(),
        "SELECT count(*) FROM commands WHERE kind = 'PauseRun'",
    )?;
    let cancels = super::scalar(
        project.path(),
        "SELECT count(*) FROM commands WHERE kind = 'CancelRun'",
    )?;
    if pauses != "0" || cancels != "0" {
        return Err(format!("commands before the TUI pause={pauses} cancel={cancels}").into());
    }
    let mut pty = Pty::new(ROWS, COLS)?;
    let entry = pty.stty()?;
    let mut child = spawn_in(&pty, project.path(), home.path(), &[], &[])?;
    pty.wait_for("host 已连接", 0, WAIT)?;
    let from = pty.output().len();
    pty.send(b"\x03")?;
    pty.wait_for("脱离", from, WAIT)?;
    pty.send(b"\r")?;
    let status = exit_within(&mut child, WAIT)?;
    pty.drained(Duration::from_secs(2))?;
    if status.code() != Some(0) {
        return Err(format!("TUI exit {:?}", status.code()).into());
    }
    if pty.stty()? != entry {
        return Err("stty changed".into());
    }
    let hoh = pty.output();
    assert_one_leave(&hoh)?;
    assert_start_reset(&modes_of(&hoh))?;
    let after_state = super::scalar(project.path(), &state_sql)?;
    let pauses = super::scalar(
        project.path(),
        "SELECT count(*) FROM commands WHERE kind = 'PauseRun'",
    )?;
    let cancels = super::scalar(
        project.path(),
        "SELECT count(*) FROM commands WHERE kind = 'CancelRun'",
    )?;
    if pauses != "0" || cancels != "0" {
        return Err(format!("TUI sent pause={pauses} cancel={cancels}").into());
    }
    if after_state != before_state {
        return Err(format!("run state {before_state} -> {after_state}").into());
    }
    let reply = get_run(project.path(), &run_id)?;
    let status_line = reply.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") {
        return Err(format!("new client query: {status_line}").into());
    }
    if !reply.contains(&run_id) {
        return Err(format!("query body has no run id\n{reply}").into());
    }
    release_hosts(&project)?;
    Ok(())
}
