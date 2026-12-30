//! AC-015-04 / TEST-015-04, M4-T07 S2. The outer terminal is this process's vt100 parse of the PTY
//! byte stream. The baseline is the stream before `hoh` is spawned. A normal exit is the whole
//! drained output written before the sentinel: the emulator reads every byte of it, and the bytes
//! after the final cursor show up to that sentinel are empty (T07S2-300). A failure exit stops at
//! the first byte of the diagnostic the product writes, and refuses anything between the final
//! cursor show and that byte.

use super::keyboard::evidence::{self, fail_if, fail_ne};
use super::pty::{self, Hoh, Pty, R, exit_within, spawn_in};
use super::{Project, hosts_of};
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
/// The only bytes allowed before this instance's first `1049h` (AC-015-04).
const START_RESET: &[u8] = b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h";
const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// One private-mode CSI that was fully carried out: mode number, true when the final byte is `h`.
#[derive(Debug, PartialEq, Eq)]
struct Mode {
    mode: u16,
    high: bool,
    end: usize,
}

/// Private-mode CSI sequences a VT-style parser carries out. ESC restarts a sequence, including one
/// already under way; CAN returns to ground. Same rules as `carried_out` in the client unit tests
/// (T07S2-102): a cut frame `\x1b[` then CAN does not swallow the teardown that follows.
fn modes_of(bytes: &[u8]) -> Vec<Mode> {
    enum Scan {
        Ground,
        Escape,
        Csi(Vec<u8>),
    }
    let mut state = Scan::Ground;
    let mut out = Vec::new();
    for (i, &b) in bytes.iter().enumerate() {
        state = match (state, b) {
            (_, 0x1b) => Scan::Escape,
            (_, 0x18) => Scan::Ground,
            (Scan::Escape, b'[') => Scan::Csi(Vec::new()),
            (Scan::Csi(mut params), b) if (0x40..=0x7e).contains(&b) => {
                if matches!(b, b'h' | b'l') && params.first() == Some(&b'?') {
                    params.remove(0);
                    for piece in params.split(|c| *c == b';') {
                        if piece.is_empty() {
                            continue;
                        }
                        if let Ok(text) = std::str::from_utf8(piece)
                            && let Ok(mode) = text.parse::<u16>()
                        {
                            out.push(Mode {
                                mode,
                                high: b == b'h',
                                end: i + 1,
                            });
                        }
                    }
                }
                Scan::Ground
            }
            (Scan::Csi(mut params), b) => {
                params.push(b);
                Scan::Csi(params)
            }
            _ => Scan::Ground,
        };
    }
    out
}

fn find_slice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn count_mode(modes: &[Mode], mode: u16, high: bool) -> usize {
    modes
        .iter()
        .filter(|m| m.mode == mode && m.high == high)
        .count()
}

/// A normal exit: every byte drained before the sentinel. No control cuts this slice (T07S2-300).
fn whole_before_sentinel(hoh: &[u8]) -> &[u8] {
    match find_slice(hoh, SENTINEL.as_bytes()) {
        Some(at) => &hoh[..at],
        None => hoh,
    }
}

/// A failure exit's sample ends at the first byte of the diagnostic this exit writes.
fn sample_at_diagnostic<'a>(hoh: &'a [u8], marker: &str) -> R<&'a [u8]> {
    let at = find_slice(hoh, marker.as_bytes())
        .ok_or_else(|| format!("diagnostic {marker:?} missing"))?;
    Ok(&hoh[..at])
}

/// The sample boundary is the sentinel or the diagnostic's first byte. The final cursor show is
/// the last byte of that sample: a CR, LF, TAB, plain byte or ESC after it is refused (T07S2-300).
fn assert_show_ends_the_sample(sample: &[u8]) -> R<()> {
    let at = sample
        .windows(SHOW_CURSOR.len())
        .rposition(|w| w == SHOW_CURSOR)
        .ok_or("no final cursor show")?;
    let after = &sample[at + SHOW_CURSOR.len()..];
    if after.is_empty() {
        return Ok(());
    }
    let shown: String = after.iter().map(|b| format!("\\x{b:02x}")).collect();
    Err(format!("bytes between the final cursor show and the sample boundary: {shown}").into())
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
    fail_if!(!status.success(), format!("seed writer exited {status}"));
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
    evidence::input(format!(
        "a project with [ui] mouse = true, a terminal of {ROWS} rows and {COLS} columns"
    ));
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
        evidence::action(format!(
            "hoh started, hooks {:?}",
            env.iter().map(|(name, _)| name).collect::<Vec<_>>()
        ));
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

/// What the case leaves: every byte of the terminal, the seed's first, and its screen then; taken before the host is
/// stopped, whose token must be in no record.
fn keep(pty: &Pty, project: &Path, label: &str, seed_len: usize) -> R {
    if !evidence::recording("") {
        return Ok(());
    }
    if let Ok(info) = std::fs::read(project.join(".hoh/host.json")) {
        let info: serde_json::Value = serde_json::from_slice(&info)?;
        evidence::secret(info["token"].as_str().unwrap_or_default());
    }
    let out = pty.output();
    let screen = parser(&out)?.screen().clone();
    let (row, col) = screen.cursor_position();
    let at =
        serde_json::json!({"cursor": [row, col], "pty_bytes": out.len(), "seed_bytes": seed_len});
    evidence::screen(label, &grid(&screen).join("\n"), at);
    evidence::file(&format!("{label}.pty.bin"), out);
    Ok(())
}

impl Held {
    fn keep(&self, label: &str) -> R {
        keep(&self.pty, self.project.path(), label, self.seed_len)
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
    fail_if!(
        enters != 1 || leaves != 1,
        format!("1049h={enters} 1049l={leaves}, want one pair")
    );
    fail_if!(
        count_mode(&modes, 1047, true) != 0 || count_mode(&modes, 1047, false) != 0,
        "1047 was sent"
    );
    let first_enter = modes
        .iter()
        .find(|m| m.mode == 1049 && m.high)
        .ok_or("1049h")?;
    fail_if!(
        modes
            .iter()
            .any(|m| m.mode == 1049 && !m.high && m.end <= first_enter.end),
        "1049l was sent before this instance's 1049h"
    );
    Ok(modes)
}

/// The bytes before the first `1049h` are exactly [`START_RESET`], including a rejection of a
/// non-private control such as `CSI 4 l` (T07S2-202).
fn assert_exact_start_reset(hoh: &[u8]) -> R<()> {
    let marker = b"\x1b[?1049h";
    let enter = find_slice(hoh, marker).ok_or("this instance never sent 1049h")?;
    fail_ne!(
        &hoh[..enter],
        START_RESET,
        format!(
            "bytes before the first 1049h were {:?}, want exactly {:?}",
            String::from_utf8_lossy(&hoh[..enter]),
            String::from_utf8_lossy(START_RESET)
        )
    );
    Ok(())
}

fn assert_mouse_paired(modes: &[Mode]) -> R<()> {
    fail_ne!(count_mode(modes, 1003, true), 0, "1003h was enabled");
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
        fail_ne!(
            got,
            n,
            format!(
                "mode {mode}{} count {got}, want {n}",
                if high { "h" } else { "l" }
            )
        );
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
        fail_if!(on.end <= enter.end, format!("{mode}h was not after 1049h"));
        let off_after = modes
            .iter()
            .any(|m| m.mode == mode && !m.high && m.end > on.end);
        fail_if!(!off_after, format!("{mode}h has no later {mode}l"));
    }
    Ok(())
}

fn assert_terminal_idle(bytes: &[u8]) -> R<()> {
    let screen = parser(bytes)?.screen().clone();
    fail_if!(screen.hide_cursor(), "the cursor is hidden");
    fail_ne!(
        screen.mouse_protocol_mode(),
        vt100::MouseProtocolMode::None,
        format!("mouse mode {:?}", screen.mouse_protocol_mode())
    );
    fail_ne!(
        screen.mouse_protocol_encoding(),
        vt100::MouseProtocolEncoding::Default,
        format!("mouse encoding {:?}", screen.mouse_protocol_encoding())
    );
    fail_if!(screen.bracketed_paste(), "bracketed paste is still on");
    fail_if!(
        screen.alternate_screen(),
        "still on the alternate screen at the teardown cutoff"
    );
    Ok(())
}

fn assert_round_trip(full: &[u8], seed_len: usize, sample: &[u8]) -> R<()> {
    let mut joined = full[..seed_len].to_vec();
    joined.extend_from_slice(sample);
    let before = parser(&full[..seed_len])?;
    let after = parser(&joined)?;
    let (brow, bcol) = before.screen().cursor_position();
    let (arow, acol) = after.screen().cursor_position();
    fail_ne!(
        (brow, bcol),
        (CURSOR_CUP_ROW - 1, CURSOR_CUP_COL - 1),
        format!("baseline cursor {brow},{bcol} is not row r col c")
    );
    fail_ne!((arow, acol), (brow, bcol), {
        let tail = sample
            .windows(SHOW_CURSOR.len())
            .rposition(|w| w == SHOW_CURSOR)
            .map(|i| &sample[i + SHOW_CURSOR.len()..])
            .unwrap_or(sample);
        let end = &sample[sample.len().saturating_sub(48)..];
        let end_hex: String = end.iter().map(|b| format!("\\x{b:02x}")).collect();
        format!(
            "cursor after teardown is {arow},{acol}, baseline {brow},{bcol}, tail {:?}, end {end_hex}",
            String::from_utf8_lossy(tail)
        )
    });
    let left = grid(before.screen());
    let right = grid(after.screen());
    fail_ne!(
        left,
        right,
        format!("primary rows differ\nbefore:\n{left:?}\nafter:\n{right:?}")
    );
    Ok(())
}

fn assert_stty(held: &Held) -> R<()> {
    let now = held.pty.stty()?;
    fail_ne!(
        now,
        held.entry_stty,
        format!(
            "stty after exit differs from entry\nentry {}\nnow   {now}",
            held.entry_stty
        )
    );
    Ok(())
}

fn release_hosts(project: &Project) -> R<()> {
    let path = project.path().to_path_buf();
    // Drop is the owner's stop. Calling it twice is idempotent; do it explicitly so a success
    // path checks the listing after the stop, not only from Drop.
    super::stop_hosts(&path);
    let left = hosts_of(&path)?;
    fail_if!(
        !left.is_empty(),
        format!("hoh __host leaked after stop: {left:?}")
    );
    Ok(())
}

fn detach_and_wait(held: &mut Held) -> R<i32> {
    let from = held.pty.output().len();
    held.pty.wait_for("host 已连接", held.seed_len, WAIT)?;
    pty::in_poll(&held.child, WAIT)?;
    evidence::bytes_action("keys", b"\x03");
    held.pty.send(b"\x03")?;
    held.pty.wait_for("脱离", from, WAIT).map_err(|e| {
        let screen = pty::snapshot(&held.pty.output(), ROWS, COLS).unwrap_or_default();
        format!("{e}\n{screen}")
    })?;
    evidence::bytes_action("keys", b"\r");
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
    fail_if!(
        !text.contains(SENTINEL),
        format!("the sentinel was swallowed\n{text}")
    );
    Ok(())
}

fn joined<'a>(full: &'a [u8], seed_len: usize, sample: &'a [u8]) -> Vec<u8> {
    let mut out = full[..seed_len].to_vec();
    out.extend_from_slice(sample);
    out
}

/// Mouse pairing, the idle outer terminal, and the round trip, all over the whole `sample`.
///
/// Nothing is cut at the cursor show. The emulator's cursor row, column and modes are that parse,
/// and the bytes after the final show up to the sample boundary are empty (T07S2-300).
fn assert_restored(full: &[u8], seed_len: usize, sample: &[u8]) -> R<()> {
    let modes = assert_one_leave(sample)?;
    assert_exact_start_reset(sample)?;
    assert_mouse_paired(&modes)?;
    assert_round_trip(full, seed_len, sample)?;
    assert_terminal_idle(&joined(full, seed_len, sample))?;
    assert_show_ends_the_sample(sample)?;
    Ok(())
}

fn finish_clean(decsc: bool) -> R<()> {
    let bytes = seed_bytes(decsc);
    let mut held = Held::open(&bytes, "S2ROW20-ECHO", false, &[])?;
    let code = detach_and_wait(&mut held)?;
    fail_ne!(code, 0, format!("exit {code}, want 0"));
    // The sentinel is painted after these bytes, so the sample is the whole stream up to it.
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let sample = whole_before_sentinel(&hoh);
    // Pairing first: a cut frame that also leaves a second CAN still fails on 1006l (T07S2-200).
    assert_restored(&full, held.seed_len, sample)?;
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    held.keep("clean")?;
    release_hosts(&held.project)?;
    Ok(())
}

#[test]
fn test_015_04_clean_round_trip_resets_modes_before_alt_and_pairs_mouse() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "clean_round_trip_resets_modes_before_alt_and_pairs_mouse",
        "product",
    );
    finish_clean(false)?;
    Ok(case.done()?)
}

#[test]
fn test_015_04_decsc_round_trip_keeps_row_r_and_column() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "decsc_round_trip_keeps_row_r_and_column",
        "product",
    );
    // The saved row is not r. A start-reset `1049l` restores that saved cursor before our `1049h`
    // overwrites it, so the teardown cursor is no longer row r.
    fail_if!(
        SAVED_CUP_ROW == CURSOR_CUP_ROW,
        "the fixture saved the live row"
    );
    finish_clean(true)?;
    Ok(case.done()?)
}

#[test]
fn test_015_04_leftover_alt_resets_mouse_and_paste_only() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "leftover_alt_resets_mouse_and_paste_only",
        "product",
    );
    let mut held = Held::open(&leftover_bytes(), "ALT-LEFTOVER-NOT-A-PROMISE", true, &[])?;
    fail_if!(
        held.entry_stty == held.original_stty,
        "the leftover seed did not change termios"
    );
    let code = detach_and_wait(&mut held)?;
    fail_ne!(code, 0, format!("exit {code}, want 0"));
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    // Not the seeded row-r fixture: the primary cursor is wherever the leftover process left it.
    // Pairing, the exact start reset and idle still apply, on the whole pre-sentinel stream,
    // which ends at the final cursor show (T07S2-201, T07S2-202, T07S2-300).
    let sample = whole_before_sentinel(&hoh);
    let modes = assert_one_leave(sample)?;
    assert_exact_start_reset(sample)?;
    assert_mouse_paired(&modes)?;
    assert_show_ends_the_sample(sample)?;
    let joined = joined(&full, held.seed_len, sample);
    assert_terminal_idle(&joined)?;
    // Entry termios, not the termios from before the leftover process.
    assert_stty(&held)?;
    fail_if!(
        held.pty.stty()? == held.original_stty,
        "exit restored termios from before the leftover process"
    );
    let text = parser(&joined)?.screen().contents();
    fail_if!(
        text.contains("ALT-LEFTOVER-NOT-A-PROMISE"),
        "the leftover alt text was treated as the restored primary screen"
    );
    held.keep("leftover")?;
    release_hosts(&held.project)?;
    Ok(case.done()?)
}

fn signal_exit(signal: Signal, want: i32) -> R<()> {
    let bytes = seed_bytes(false);
    let mut held = Held::open(&bytes, "S2ROW20-ECHO", false, &[])?;
    held.pty.wait_for("host 已连接", held.seed_len, WAIT)?;
    pty::in_poll(&held.child, WAIT)?;
    evidence::action(format!("signal {signal:?}"));
    pty::signal(&held.child, signal)?;
    let status = exit_within(&mut held.child, WAIT)?;
    held.pty.drained(Duration::from_secs(2))?;
    fail_ne!(
        status.code(),
        Some(want),
        format!("{signal:?} exit {:?}, want {want}", status.code())
    );
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    // A signal prints no diagnostic. The sample is the whole stream and ends at the cursor show.
    let sample = whole_before_sentinel(&hoh);
    // Pairing first: a cut frame that also leaves a second CAN still fails on 1006l (T07S2-200).
    assert_restored(&full, held.seed_len, sample).map_err(|e| format!("{signal:?}: {e}"))?;
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    held.keep(&format!("{signal:?}"))?;
    release_hosts(&held.project)?;
    Ok(())
}

#[test]
fn test_015_04_exit_codes_for_detach_signals_panic_and_io() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "exit_codes_for_detach_signals_panic_and_io",
        "product",
    );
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
    fail_ne!(code, 101, format!("panic exit {code}, want 101"));
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    let modes = assert_one_leave(&hoh)?;
    let left = modes
        .iter()
        .find(|m| m.mode == 1049 && !m.high)
        .ok_or("1049l")?;
    let message = find_slice(&hoh, b"HOH_DEBUG_TUI_PANIC").ok_or("panic text missing")?;
    fail_if!(message < left.end, "panic text was written before 1049l");
    // The panic hook writes a leading newline, then `thread '`. Raw mode is already off, so the
    // PTY turns that newline into CR LF. That CR is the diagnostic's first byte on the drained
    // stream (T07S2-300), not a byte of the teardown.
    let sample = sample_at_diagnostic(&hoh, "\r\nthread '")?;
    // Pairing first: a cut frame that also leaves a second CAN still fails on 1006l (T07S2-200).
    assert_restored(&full, held.seed_len, sample).map_err(|e| format!("panic: {e}"))?;
    let screen = parser(&full)?.screen().contents();
    fail_if!(
        !screen.contains("HOH_DEBUG_TUI_PANIC"),
        format!("panic text was swallowed\n{screen}")
    );
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    held.keep("panic")?;
    release_hosts(&held.project)?;

    let bytes = seed_bytes(false);
    let mut held = Held::open(
        &bytes,
        "S2ROW20-ECHO",
        false,
        &[("HOH_DEBUG_TUI_INIT_FAIL", "1")],
    )?;
    let code = wait_exit(&mut held)?;
    fail_ne!(code, 74, {
        let bytes = held.pty.output();
        let shown = String::from_utf8_lossy(&bytes);
        format!("init-fail exit {code}, want 74\n{shown}")
    });
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    fail_if!(
        pty::squash(&hoh).contains("host已连接"),
        "init failed after the workspace was drawn"
    );
    let sample = sample_at_diagnostic(&hoh, "hoh：")?;
    // Pairing first: a cut frame that also leaves a second CAN still fails on 1006l (T07S2-200).
    assert_restored(&full, held.seed_len, sample).map_err(|e| format!("init-fail: {e}"))?;
    let screen = parser(&full)?.screen().contents();
    fail_if!(
        !screen.contains("HOH_DEBUG_TUI_INIT_FAIL"),
        format!("init-fail diagnostic was swallowed\n{screen}")
    );
    assert_stty(&held)?;
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    held.keep("init-fail")?;
    release_hosts(&held.project)?;

    let bytes = seed_bytes(false);
    let mut held = Held::open(
        &bytes,
        "S2ROW20-ECHO",
        false,
        &[("HOH_DEBUG_TUI_PARTIAL_OUTPUT", "1")],
    )?;
    let code = wait_exit(&mut held)?;
    fail_ne!(code, 74, {
        let bytes = held.pty.output();
        let shown = String::from_utf8_lossy(&bytes);
        format!("partial-output exit {code}, want 74\n{shown}")
    });
    let full = held.pty.output();
    let hoh = hoh_bytes(&held);
    // Cut-frame teardown is parsed with ESC restart and CAN to ground, then paired (T07S2-200).
    let sample = sample_at_diagnostic(&hoh, "hoh：")?;
    // Pairing first: a cut frame that also leaves a second CAN still fails on 1006l (T07S2-200).
    assert_restored(&full, held.seed_len, sample).map_err(|e| format!("partial: {e}"))?;
    let screen = parser(&full)?.screen().contents();
    fail_if!(
        !screen.contains("HOH_DEBUG_TUI_PARTIAL_OUTPUT"),
        format!("partial-output diagnostic was swallowed\n{screen}")
    );
    paint_sentinel(&held.pty)?;
    assert_sentinel_visible(&held.pty.output())?;
    assert_stty(&held)?;
    held.keep("partial-output")?;
    release_hosts(&held.project)?;
    Ok(case.done()?)
}

#[test]
fn test_015_04_signal_plus_io_keeps_the_signal_code() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "signal_plus_io_keeps_the_signal_code",
        "product",
    );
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
    evidence::action("signal TERM");
    pty::signal(&child, Signal::TERM)?;
    let status = exit_within(&mut child, WAIT)?;
    pty.drained(Duration::from_secs(2))?;
    fail_ne!(
        status.code(),
        Some(143),
        format!(
            "signal+I/O exit {:?}, want 143 (signal wins over 74)",
            status.code()
        )
    );
    fail_if!(
        !marker.is_file(),
        "the I/O fault did not run; only the signal was observed"
    );
    // `State::exit` also reports a received signal, so the process status alone hides an
    // `outcome` that preferred the I/O error. That path says the I/O failure; the signal path
    // does not.
    let hoh_now = pty.output().get(seed_len..).unwrap_or_default().to_vec();
    fail_if!(
        pty::squash(&hoh_now).contains("终端读写失败"),
        "the I/O error was reported; the signal did not win"
    );
    let full = pty.output();
    let hoh = full.get(seed_len..).unwrap_or_default().to_vec();
    let sample = whole_before_sentinel(&hoh);
    assert_restored(&full, seed_len, sample)?;
    fail_ne!(pty.stty()?, entry, "stty changed");
    paint_sentinel(&pty)?;
    assert_sentinel_visible(&pty.output())?;
    keep(&pty, project.path(), "signal-and-io", seed_len)?;
    release_hosts(&project)?;
    Ok(case.done()?)
}

/// `CSI 4 l` is not a private mode. A start-reset check that only lists private modes would
/// accept it; the byte compare must not (T07S2-202).
#[test]
fn start_reset_bytes_reject_a_non_private_csi_4_l() {
    let mut good = START_RESET.to_vec();
    good.extend_from_slice(b"\x1b[?1049h");
    assert!(assert_exact_start_reset(&good).is_ok());
    let mut bad = START_RESET.to_vec();
    bad.extend_from_slice(b"\x1b[4l\x1b[?1049h");
    let err = assert_exact_start_reset(&bad).expect_err("CSI 4 l");
    let text = err.to_string();
    assert!(text.contains("4l"), "{text}");
}

fn get_run(project: &Path, run_id: &str) -> R<String> {
    use std::io::{Read as _, Write as _};
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
    evidence::secret(info["token"].as_str().unwrap_or_default());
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

fn sql_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// One attached exit against a RUNNING run. `diagnostic` is the failure sample's first byte;
/// `None` compares the whole stream. Either way the final cursor show ends the sample.
fn attached_exit(
    world: &super::world::World,
    run: &str,
    env: &[(&str, &str)],
    want: i32,
    diagnostic: Option<&str>,
    drive: impl FnOnce(&mut Pty, &mut Hoh) -> R<()>,
) -> R<()> {
    let mut pty = Pty::new(ROWS, COLS)?;
    let entry = pty.stty()?;
    write_seed(&pty, &seed_bytes(false), false)?;
    wait_marker(&pty, "S2ROW20-ECHO")?;
    let seed_len = pty.output().len();
    let owned: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let more: Vec<(&str, &std::ffi::OsStr)> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), std::ffi::OsStr::new(v.as_str())))
        .collect();
    evidence::action(format!(
        "hoh attach, hooks {:?}",
        env.iter().map(|(name, _)| name).collect::<Vec<_>>()
    ));
    let mut child = world.spawn_pty_with(
        &pty,
        std::ffi::OsStr::new(super::world::HOH),
        &["attach", run],
        true,
        &more,
    )?;
    drive(&mut pty, &mut child)?;
    let status = exit_within(&mut child, WAIT)?;
    pty.drained(Duration::from_secs(2))?;
    fail_ne!(status.code(), Some(want), {
        let bytes = pty.output();
        let shown = String::from_utf8_lossy(&bytes);
        format!("exit {:?}, want {want}\n{shown}", status.code())
    });
    fail_ne!(pty.stty()?, entry, "stty changed");
    let full = pty.output();
    let hoh = full.get(seed_len..).unwrap_or_default();
    let sample = match diagnostic {
        Some(marker) => sample_at_diagnostic(hoh, marker)?,
        None => whole_before_sentinel(hoh),
    };
    assert_restored(&full, seed_len, sample)
        .map_err(|e| format!("attached want {want} diagnostic {diagnostic:?}: {e}"))?;
    paint_sentinel(&pty)?;
    assert_sentinel_visible(&pty.output())?;
    let hook = env.first().map_or("", |(name, _)| *name);
    keep(
        &pty,
        &world.project(),
        &format!("attached-{want}{hook}"),
        seed_len,
    )
}

fn assert_running_untouched(
    world: &super::world::World,
    run: &str,
    attempt: &str,
    label: &str,
) -> R<()> {
    let pauses = world.query("SELECT count(*) FROM commands WHERE kind = 'PauseRun'")?;
    let cancels = world.query("SELECT count(*) FROM commands WHERE kind = 'CancelRun'")?;
    fail_if!(
        pauses != "0" || cancels != "0",
        format!("{label}: pause={pauses} cancel={cancels}")
    );
    let state = world.query(&format!(
        "SELECT state FROM runs WHERE run_id = {}",
        sql_quote(run)
    ))?;
    fail_ne!(
        state,
        "RUNNING",
        format!("{label}: run state {state}, want RUNNING")
    );
    let attempt_state = world.query(&format!(
        "SELECT state FROM attempts WHERE attempt_id = {}",
        sql_quote(attempt)
    ))?;
    fail_ne!(
        attempt_state,
        "RUNNING",
        format!("{label}: attempt {attempt} is {attempt_state}, want RUNNING")
    );
    let reply = get_run(&world.project(), run)?;
    let status_line = reply.lines().next().unwrap_or("");
    let status = status_line.split(' ').nth(1).unwrap_or_default().parse()?;
    let body = reply.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    let body = serde_json::from_str(body).unwrap_or_else(|_| serde_json::json!(body));
    evidence::action(format!("{label}: a new client asks for the run"));
    evidence::http(format!("GET /v1/runs/{run}"), status, &body);
    fail_if!(
        !status_line.contains(" 200 "),
        format!("{label}: new client query: {status_line}")
    );
    fail_if!(
        !reply.contains(run),
        format!("{label}: query body has no run id\n{reply}")
    );
    Ok(())
}

#[test]
fn test_015_04_background_run_has_no_pause_or_cancel_and_a_new_client_can_query() -> R {
    let case = evidence::case(
        "TEST-015-04",
        "direct",
        "background_run_has_no_pause_or_cancel_and_a_new_client_can_query",
        "product",
    );
    use serde_json::json;
    // A scripted team holds one developer attempt in RUNNING. Bare `hoh -p` never reaches that
    // state, so a PauseRun on an attached exit could not fail the old test (T07S2-104).
    let world = super::world::World::named("s2run")?;
    evidence::input("a scripted Team holding one developer attempt in RUNNING, [ui] mouse = true");
    world.configure(&super::world::TEAM, "[ui]\nmouse = true\n")?;
    world.commit_project(&super::world::fixture_spec())?;
    let team = super::world::Team::holding(
        |turn| {
            if turn.state != "CREATED" {
                return Vec::new();
            }
            let mut decided = vec![json!({
                "kind": "record_assumption",
                "statement": "fixture 默认：沿用项目已批准的规格，不另作假设",
                "basis": "assumptions.world",
            })];
            decided.extend(super::world::steps("CREATED", "SPECIFYING"));
            decided.push(json!({
                "kind": "create_tasks",
                "plan": {"tasks": [{
                    "task_id": format!("{}-dev", turn.run_id),
                    "title": "write",
                    "role": "developer",
                    "writer": true,
                    "depends_on": [],
                    "requirement_ids": ["REQ-901"],
                }]},
            }));
            decided.push(super::world::transition("READY"));
            decided.push(super::world::transition("RUNNING"));
            decided
        },
        |_| None,
        Duration::from_secs(600),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    evidence::secret(&host.token);
    world.seed_spec()?;
    let body = json!({"schema_version":"1.0","command_id":"start-01504","idempotency_key":"start-01504",
        "expected_revision":0,"kind":"StartRun","run_id":null,
        "payload":{"goal":"s2 running","mode":"BUILD","interactive":true}});
    let (status, accepted) = runtime.block_on(super::world::exchange(
        &host,
        "POST",
        "/v1/commands",
        Some(&body),
    ))?;
    fail_ne!(status, 202, format!("StartRun {status} {accepted}"));
    let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
    world.staff(&run)?;
    let writer = format!(
        "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
         WHERE t.run_id = {} AND t.role = 'developer' AND a.state = 'RUNNING'",
        sql_quote(&run)
    );
    if let Err(error) = world.wait(&writer, "1", Duration::from_secs(60)) {
        let state = world.query(&format!(
            "SELECT state FROM runs WHERE run_id = {}",
            sql_quote(&run)
        ))?;
        return Err(format!("{error}; run {state}; turns {}", team.turns().len()).into());
    }
    let attempt = world.query(&format!(
        "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
         WHERE t.run_id = {} AND t.role = 'developer' AND a.state = 'RUNNING'",
        sql_quote(&run)
    ))?;
    assert_running_untouched(&world, &run, &attempt, "before")?;

    let detach = |pty: &mut Pty, child: &mut Hoh| {
        // The attached head is wider than this PTY, so `host 已连接` is clipped. `模式BUILD` is
        // on the visible prefix of that same bar.
        pty.wait_for("模式BUILD", 0, WAIT)?;
        pty::in_poll(child, WAIT)?;
        let from = pty.output().len();
        evidence::bytes_action("keys", b"\x03");
        pty.send(b"\x03")?;
        pty.wait_for("脱离", from, WAIT)?;
        evidence::bytes_action("keys", b"\r");
        pty.send(b"\r")?;
        Ok(())
    };
    attached_exit(&world, &run, &[], 0, None, detach)?;
    assert_running_untouched(&world, &run, &attempt, "detach")?;

    for (signal, want, label) in [
        (Signal::INT, 130, "sigint"),
        (Signal::TERM, 143, "sigterm"),
        (Signal::HUP, 129, "sighup"),
    ] {
        attached_exit(&world, &run, &[], want, None, |pty: &mut Pty, child| {
            // The attached head is wider than this PTY, so `host 已连接` is clipped. `模式BUILD` is
            // on the visible prefix of that same bar.
            pty.wait_for("模式BUILD", 0, WAIT)?;
            pty::in_poll(child, WAIT)?;
            evidence::action(format!("signal {signal:?}"));
            pty::signal(child, signal)?;
            Ok(())
        })?;
        assert_running_untouched(&world, &run, &attempt, label)?;
    }

    attached_exit(
        &world,
        &run,
        &[("HOH_DEBUG_TUI_PANIC", "1")],
        101,
        Some("\r\nthread '"),
        |pty: &mut Pty, _child| {
            pty.wait_for("HOH_DEBUG_TUI_PANIC", 0, WAIT)?;
            Ok(())
        },
    )?;
    assert_running_untouched(&world, &run, &attempt, "panic")?;

    attached_exit(
        &world,
        &run,
        &[("HOH_DEBUG_TUI_INIT_FAIL", "1")],
        74,
        Some("hoh："),
        |_pty: &mut Pty, _child| Ok(()),
    )?;
    assert_running_untouched(&world, &run, &attempt, "init-fail")?;

    attached_exit(
        &world,
        &run,
        &[("HOH_DEBUG_TUI_PARTIAL_OUTPUT", "1")],
        74,
        Some("hoh："),
        |_pty: &mut Pty, _child| Ok(()),
    )?;
    assert_running_untouched(&world, &run, &attempt, "partial")?;

    let marker = world.root().join("io-and-signal");
    let marker_s = marker.to_str().ok_or("marker path")?.to_owned();
    attached_exit(
        &world,
        &run,
        &[("HOH_DEBUG_TUI_IO_AND_SIGNAL", marker_s.as_str())],
        143,
        None,
        |pty: &mut Pty, child| {
            // The attached head is wider than this PTY, so `host 已连接` is clipped. `模式BUILD` is
            // on the visible prefix of that same bar.
            pty.wait_for("模式BUILD", 0, WAIT)?;
            pty::in_poll(child, WAIT)?;
            evidence::action("signal TERM");
            pty::signal(child, Signal::TERM)?;
            Ok(())
        },
    )?;
    fail_if!(!marker.is_file(), "the I/O fault did not run");
    assert_running_untouched(&world, &run, &attempt, "signal+io")?;
    drop(host);
    Ok(case.done()?)
}
