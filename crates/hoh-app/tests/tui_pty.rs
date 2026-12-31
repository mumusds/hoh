//! The TUI shell in a real pseudo-terminal (check tui-pty; ADR-014). Each test records `stty -g` before `hoh` starts
//! and compares it after `hoh` has exited:
//! - the Workspace opens with the project's host connected (bare `hoh` starts one if none runs; the project owner
//!   stops it on Drop, and `Daemons` is only an explicit early stop), and opening it without pressing Enter writes no row;
//! - an input submitted with Enter is in the project's history and Ctrl+R finds it in the next session, without
//!   sending anything more;
//! - Ctrl+C then "脱离" exits 0;
//! - SIGTERM exits 143, SIGHUP 129 and SIGINT 130; a panic exits 101 with its message after the terminal is restored.
//! - a terminal that is closed under it (its window, an SSH connection) ends it: 129, or 74 when it was not the
//!   controlling terminal.
//!
//! In every case the alternate screen is entered and left, and the terminal attributes are those of before.
//!
//! TEST-001-01, TEST-001-02 and TEST-005-01 (M2-T13, docs/adr/ADR-031.md decisions 12 to 14) run `hoh` in the M2-T13
//! test world (`world`) and read the screen as a vt100 snapshot: the first two against an in-process host whose runner
//! is the world's scripted Team, TEST-005-01 against the host its own detach starts, with the world's fake CLIs.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod direct_names;
mod f13;
mod keyboard;
mod lifecycle;
// M4-T05 S5a: TEST-012-03 in the real terminal (the F13 producers are debug-only).
#[cfg(debug_assertions)]
mod m4t05_s5a;
mod m4t06_s5;
mod prerequisites;
mod pty;
mod s3b_checks;
mod s4;
mod s5;
#[cfg(debug_assertions)]
mod t10tx_pty;
#[cfg(debug_assertions)]
mod width_start;
mod wire;
mod world;

use s4::{
    S4Hold, s4_await_parked, s4_await_quiescent, s4_await_quiescent_tasks,
    s4_await_quiescent_tasks_drains_held, s4_refusals,
};

use pty::{
    Hoh, Pty, R, exit_within, find, in_poll, in_write, signal, spawn_in, spawn_without_ctty_in,
    tree,
};
use rustix::process::Signal;
use std::path::Path;
use std::time::Duration;

const ENTER_ALT: &[u8] = b"\x1b[?1049h";
const LEAVE_ALT: &[u8] = b"\x1b[?1049l";
const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
const WAIT: Duration = Duration::from_secs(10);

/// Fields drop in order: `hoh` is stopped before its PTY is closed.
struct Session {
    child: Hoh,
    pty: Pty,
    baseline: String,
}

/// `hoh` started in a 100x30 PTY in `project`, once its Workspace is drawn (project name, mode, connected host).
fn open(project: &Path, home: &Path, env: &[(&str, &str)]) -> R<Session> {
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    // From here on a failure drops `child`, which stops `hoh`.
    let child = spawn_in(&pty, project, home, &[], env)?;
    let name = project
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("project name")?;
    pty.wait_for(name, 0, WAIT)?;
    pty.wait_for("AUTO", 0, WAIT)?;
    pty.wait_for("host 已连接", 0, WAIT)?;
    Ok(Session {
        child,
        pty,
        baseline,
    })
}

impl Session {
    /// The exit code once `hoh` ends; also checks the terminal was restored (attributes, alternate screen, cursor).
    fn ended(mut self) -> R<Option<i32>> {
        let status = exit_within(&mut self.child, WAIT)?;
        // Its last bytes read before they are looked at (convention v2: a state read after the event that makes it).
        self.pty.drained(WAIT)?;
        let out = self.pty.output();
        let entered = find(&out, ENTER_ALT, 0).ok_or("the alternate screen was never entered")?;
        let left = find(&out, LEAVE_ALT, entered).ok_or("the alternate screen was not left")?;
        // Left exactly once: a second leave would restore the saved cursor over what was printed after the first
        // (the panic message, say).
        assert_eq!(
            find(&out, LEAVE_ALT, left + 1),
            None,
            "the alternate screen was left twice"
        );
        assert!(
            find(&out, SHOW_CURSOR, left).is_some(),
            "the cursor was not shown again after leaving the alternate screen"
        );
        assert_eq!(self.pty.stty()?, self.baseline, "terminal attributes");
        Ok(status.code())
    }

    /// Ctrl+C, then "脱离". A non-empty editor consumes the first Ctrl+C (decision 35);
    /// that clear is waited for, and the next Ctrl+C opens the menu.
    ///
    /// The first Ctrl+C is not judged from the screen taken before it is sent: a paste can
    /// still be in `handle` and fill the editor after that snapshot. Wait until a paint
    /// shows "脱离" or an empty editor, then send a second only in the empty case. Two
    /// Ctrl+C bytes in one read open the menu and close it before "脱离" is drawn.
    fn detach(mut self) -> R<Option<i32>> {
        let from = self.pty.output().len();
        // A Ctrl+C the test already typed (draft clear) has to leave the queue first,
        // or this one shares its read.
        let _ = self.pty.wait_for_queued(0, Duration::from_secs(2));
        self.pty.send(b"\x03")?;
        let opened = self.menu_opened_after_ctrl_c(from)?;
        if !opened {
            let screen = pty::snapshot(&self.pty.output(), 30, 100)?;
            if editor_row(&screen) == ">" {
                let _ = self.pty.wait_for_queued(0, Duration::from_millis(500));
                self.pty.send(b"\x03")?;
            }
        }
        if let Err(err) = self.pty.wait_for("脱离", from, WAIT) {
            let now = pty::snapshot(&self.pty.output(), 30, 100).unwrap_or_default();
            return Err(format!("{err}\nnow:\n{now}").into());
        }
        self.pty.send(b"\r")?;
        self.ended()
    }

    /// True once "脱离" has been drawn since `from`. The wait is long enough for one paint
    /// after the key is read, and short enough that a second Ctrl+C is not required on an
    /// idle empty editor.
    fn menu_opened_after_ctrl_c(&self, from: usize) -> R<bool> {
        let end = std::time::Instant::now() + Duration::from_millis(800);
        loop {
            let out = self.pty.output();
            if pty::squash(&out[from.min(out.len())..]).contains("脱离") {
                return Ok(true);
            }
            if std::time::Instant::now() > end {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A random UUID as text (ADR-021:68, RFC 4122): 8-4-4-4-12 lower-case hex digits, version 4 and the variant's two bits.
fn is_uuid_v4(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .concat()
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && groups[2].as_bytes()[0] == b'4'
        && matches!(groups[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b')
}

/// The ids of `sent`, a command as it went over the wire: a random UUID, and its key the very same one.
fn wire_id(sent: &wire::Exchange) -> String {
    let command = sent.asks();
    let id = command["command_id"].as_str().unwrap_or_default();
    assert!(
        is_uuid_v4(id) && command["idempotency_key"] == id,
        "command_id {} and idempotency_key {} on the wire",
        command["command_id"],
        command["idempotency_key"]
    );
    id.to_owned()
}

/// Resize the terminal to `rows`×`cols` and wait for a frame of that size `shown` accepts: a frame of the size before
/// can show the same words, so the whole clear the first frame of a new size begins with is awaited first.
fn resized(pty: &mut Pty, rows: u16, cols: u16, shown: impl Fn(&str) -> bool) -> R<String> {
    let before = pty.output().len();
    pty.resize(rows, cols)?;
    let deadline = std::time::Instant::now() + WAIT;
    while find(&pty.output()[before..], b"\x1b[2J", 0).is_none() {
        if std::time::Instant::now() > deadline {
            return Err(format!("no frame of {rows}×{cols} after the resize").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    pty::screen_until(pty, rows, cols, WAIT, shown)
}

/// Whether `text` is a row of `screen` from its first word to its last: a piece of a row is not, so nothing stands before
/// it (but a panel's edge and the list marker) or after it.
fn whole_row(screen: &str, text: &str) -> bool {
    screen.lines().any(|row| {
        let row = row.trim().trim_matches('│').trim();
        row.strip_prefix("> ").unwrap_or(row) == text
    })
}

/// The rows of the detail pane beside one main area, `cols` wide: its last 56 cells, without the blanks around the text.
fn detail_rows(screen: &str, cols: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar as _;
    screen
        .lines()
        .map(|row| {
            let mut cell = 0;
            let text: String = row
                .chars()
                .skip_while(|c| {
                    let before = cell < cols - 56;
                    cell += c.width().unwrap_or(0);
                    before
                })
                .collect();
            text.trim().to_owned()
        })
        .collect()
}

/// The cells `from..to` of a row, its text there; `None` when a glyph lies over one of the two edges.
fn cells(row: &str, from: usize, to: usize) -> Option<String> {
    use unicode_width::UnicodeWidthChar as _;
    let (mut cell, mut text) = (0, String::new());
    for c in row.chars() {
        let end = cell + c.width().unwrap_or(0);
        if [from, to].iter().any(|edge| cell < *edge && *edge < end) {
            return None;
        }
        if cell >= from && end <= to {
            text.push(c);
        }
        cell = end;
    }
    Some(text)
}

/// A text without a blank, of which no piece stands twice: where a row of it is cut shows the width it was laid out in.
fn long_text() -> String {
    (0..100).map(|n| format!("c{n:03}")).collect()
}

/// [`pty::frames`] gives every frame, one that ends without a cursor too.
#[test]
fn a_frame_without_a_cursor_is_a_frame() -> R {
    let bytes = b"\x1b[1;1Hone\x1b[?25h\x1b[1;1Htwo\x1b[?25l\x1b[1;1Hsix\x1b[?25l\x1b[1;1Hten\x1b[?25hnot yet";
    assert_eq!(pty::frames(bytes, 0, 2, 20)?, ["one", "two", "six", "ten"]);
    assert_eq!(pty::frames(bytes, 20, 2, 20)?, ["two", "six", "ten"]);
    Ok(())
}

/// [`pty::wrapped`] takes a text for whole only when a wrap explains every blank it does not find.
#[test]
fn a_wrapped_text_is_whole_with_its_blanks() {
    let line = "  kind check，check unit，PASS";
    let whole = |rows: &[&str], text: &str, cols| pty::wrapped(rows, text, cols);
    assert_eq!(whole(&[line, "next"], line, 40), Some(1));
    // A wrap at a blank, and one inside a word wider than the row.
    assert_eq!(
        whole(&["  kind check，check", "unit，PASS"], line, 20),
        Some(2)
    );
    assert_eq!(whole(&["ab", "cdefgh", "ij  "], "ab cdefghij", 6), Some(3));
    // The blanks a list begins its rows with, before a word that does not fit beside them.
    assert_eq!(whole(&["  ", "abcdef", "gh"], "  abcdefgh", 6), Some(3));
    for rows in [
        &["  kind check，check un it，PASS"][..],
        &["  kind check，checkunit，PASS"],
        &["  kind  check，check unit，PASS"],
        &["  kind check，check unit"],
        &["  kind check，check unit，PASS [+]"],
        &[" kind check，check unit，PASS"],
        // It had room on the row before.
        &["  kind check，check", "unit，PASS"],
        &["", "  kind check，check unit，PASS"],
    ] {
        assert_eq!(whole(rows, line, 40), None, "{rows:?}");
    }
}

/// How many columns of the body are drawn on `screen`, `cols` wide: [`columns_by_heading`], and each column by its cells.
/// Every full row of [`long_text`] has the main area's own cells, from its first one to its last, and in the detail the
/// same after the four blanks its rows go on with; the third column holds its heading and nothing else. Together they are
/// the terminal's width: no cell is left for another column.
fn columns_drawn(screen: &str, cols: u16, detail: &str) -> R<usize> {
    let drawn = columns_by_heading(screen, cols, detail)?;
    let cols = usize::from(cols);
    let texts = match drawn {
        1 => vec![(0, cols, "")],
        2 => vec![(0, cols - 56, ""), (cols - 56, cols, "    ")],
        _ => vec![(0, cols - 64, ""), (cols - 64, cols - 8, "    ")],
    };
    let rows: Vec<&str> = screen.lines().collect();
    let long = long_text();
    for (from, to, indent) in texts {
        let width = to - from - indent.len();
        let laid = (0..rows.len()).find_map(|at| {
            let column: Vec<String> = rows[at..]
                .iter()
                .map_while(|row| Some(cells(row, from, to)?.strip_prefix(indent)?.to_owned()))
                .collect();
            let column: Vec<&str> = column.iter().map(String::as_str).collect();
            pty::wrapped(&column, &long, width)
        });
        if laid != Some(long.len().div_ceil(width)) {
            return Err(format!(
                "the cells {from}..{to} of {cols} are no column: the long text does not fill them ({laid:?}):\n{screen}"
            )
            .into());
        }
    }
    let other = |row: &&str| {
        let glyphs: Vec<char> = row.chars().collect();
        glyphs
            .windows(3)
            .any(|w| w[0] == '第' && w[1] != '三' && w[2] == '列')
    };
    // The last four rows are the status line, the input row and the bottom bar, as wide as the terminal.
    let third: Vec<String> = rows[..rows.len().saturating_sub(4)]
        .iter()
        .skip_while(|row| !row.contains("第三列"))
        .map(|row| {
            cells(row, cols - 8, cols).map_or_else(|| "?".to_owned(), |s| s.trim().to_owned())
        })
        .filter(|text| !text.is_empty())
        .collect();
    if rows.iter().any(other) || drawn == 3 && third != ["第三列"] {
        return Err(format!("not the third column alone ({third:?}):\n{screen}").into());
    }
    Ok(drawn)
}

/// How many columns of the body are drawn on `screen`, `cols` wide, by what stands where and not by the label of the top
/// bar: the third column is the last 8 cells and begins with 第三列, the detail is the 56 before it (or the last 56) and
/// begins with `detail`; neither word stands anywhere else. No glyph of the detail's first three rows lies over an edge.
fn columns_by_heading(screen: &str, cols: u16, detail: &str) -> R<usize> {
    use unicode_width::UnicodeWidthStr as _;
    let cols = usize::from(cols);
    // The cell of each row where `text` begins.
    let at = |text: &str| -> Vec<usize> {
        screen
            .lines()
            .flat_map(|row| {
                row.match_indices(text)
                    .map(|(at, _)| row[..at].width())
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let (details, thirds) = (at(detail), at("第三列"));
    let (drawn, edges) = match (&details[..], &thirds[..]) {
        ([0] | [], []) => (1, vec![]),
        ([d], []) if *d == cols - 56 => (2, vec![*d]),
        ([d], [t]) if *d == cols - 64 && *t == cols - 8 => (3, vec![*d, *t]),
        _ => {
            return Err(format!(
                "{detail} at cells {details:?} and 第三列 at {thirds:?} of {cols} are no layout:\n{screen}"
            )
            .into());
        }
    };
    for edge in edges {
        let first = screen
            .lines()
            .position(|row| row.contains(detail))
            .ok_or("detail row")?;
        for row in screen.lines().skip(first).take(3) {
            let mut cell = 0;
            for c in row.chars() {
                let end = cell + c.to_string().width();
                if cell < edge && edge < end {
                    return Err(
                        format!("{c:?} lies over the edge at cell {edge}:\n{screen}").into(),
                    );
                }
                cell = end;
            }
        }
    }
    Ok(drawn)
}

/// The editor prompt row: the status bar is the last line of a 30×100 frame.
fn editor_row(screen: &str) -> &str {
    let mut lines = screen.lines().rev();
    let _status = lines.next();
    lines.next().unwrap_or("")
}

#[test]
fn a_project_whose_host_socket_would_not_fit_is_refused_before_hoh_starts() -> R {
    // M3C-01: with a long TMPDIR the project's `.hoh/host.sock` passes 107 bytes; the helper says so before `hoh` starts
    // instead of a host that never connects.
    let (home, base) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let project = base.path().join("p".repeat(100));
    std::fs::create_dir_all(&project)?;
    let pty = Pty::new(30, 100)?;
    let Err(e) = spawn_in(&pty, &project, home.path(), &[], &[]) else {
        return Err("hoh was started in a project whose socket path does not fit".into());
    };
    assert!(e.to_string().contains("longer than 107 bytes"), "{e}");
    Ok(())
}

#[test]
fn flake87_two_frames_of_one_clock_tick_are_two_records() -> R {
    // FLAKE-87: `hoh` renames a new file over the last record. Both made within one tick have one time; the second is
    // still another frame, and a fence that does not see it waits for a frame that already came.
    let dir = tempfile::tempdir()?;
    let (record, next) = (
        dir.path().join("draft.json"),
        dir.path().join("draft.json.tmp"),
    );
    std::fs::write(&record, "{}")?;
    let first = pty::published(&record);
    assert!(first.is_some());
    std::fs::write(&next, "{}")?;
    let tick = std::fs::metadata(&record)?.modified()?;
    std::fs::File::options()
        .write(true)
        .open(&next)?
        .set_modified(tick)?;
    std::fs::rename(&next, &record)?;
    let second = pty::published(&record);
    assert_eq!(second.map(|r| r.0), first.map(|r| r.0), "one tick");
    assert_ne!(second, first, "the second frame was not seen");
    assert_eq!(pty::published(&next), None);
    Ok(())
}

#[test]
fn the_workspace_opens_connected_and_writes_nothing_until_enter() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let before = tree(project.path())?;
    let mut s = open(project.path(), home.path(), &[])?;
    s.pty.send("草稿 draft".as_bytes())?;
    s.pty.wait_for("草稿draft", 0, WAIT)?;
    // Ctrl+C clears the editor first; the second opens the choice. Keys are taken in order, so once a marker typed
    // after it is drawn, whatever the Ctrl+C drew is in the output (convention v2: an absence read after the event
    // that would make it, not after a fixed sleep; CIR-253).
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.send(b"QZQ")?;
    s.pty.wait_for("QZQ", from, WAIT)?;
    assert!(
        !pty::squash(&s.pty.output()[from..]).contains("脱离"),
        "the first Ctrl+C must only clear a non-empty editor"
    );
    s.pty.send(b"\x03")?; // clears the marker
    assert_eq!(s.detach()?, Some(0));
    // The project held nothing; now only the host's own .hoh/ (whose socket is no file to read). Opening, listing and
    // detaching write no row and record no input (docs/adr/ADR-031.md E11).
    assert!(before.is_empty());
    let names: Vec<std::ffi::OsString> = std::fs::read_dir(project.path())?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names, [".hoh"], "the project changed");
    assert!(!project.path().join(".hoh/input-history.jsonl").exists());
    for table in ["commands", "runs", "tasks", "input_queue"] {
        assert_eq!(
            scalar(project.path(), &format!("SELECT count(*) FROM {table}"))?,
            "0",
            "{table}"
        );
    }
    Ok(())
}

#[test]
fn wide_glyphs_typed_into_the_editor_take_two_cells_and_are_erased_whole() -> R {
    wide_glyphs_editor_roundtrip(None)
}

#[test]
fn wide_glyphs_wait_waits_for_cursor_move_when_frame_arrives_in_two_parts() -> R {
    wide_glyphs_editor_roundtrip(Some(Duration::from_millis(250)))
}

fn wide_glyphs_editor_roundtrip(split_after_show: Option<Duration>) -> R {
    // M2QA-003: Chinese and an emoji typed into the editor are drawn whole, each in two cells, the cursor after them;
    // Backspace erases the emoji as one glyph, both of its cells, and leaves the rest as it was.
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let mut s = open(project.path(), home.path(), &[])?;
    let pause = split_after_show.map(|d| s.pty.pause_after_every(SHOW_CURSOR, d));
    s.pty.send("中文😀ab".as_bytes())?;
    // The editor's row is the cursor's: "> " and then the glyphs, 中 文 😀 two cells each, a and b one each.
    let editor = |screen: &vt100::Screen| {
        let (row, _) = screen.cursor_position();
        screen
            .rows(0, 100)
            .nth(usize::from(row))
            .unwrap_or_default()
    };
    let typed = wide_screen(&s.pty, |screen| {
        editor(screen).trim_end() == "> 中文😀ab" && screen.cursor_position().1 == 10
    })?;
    let (row, col) = typed.cursor_position();
    assert_eq!(col, 10, "the cursor after 2 + 2 + 2 + 2 + 1 + 1 cells");
    for (at, glyph) in [(2, "中"), (4, "文"), (6, "😀")] {
        let cell = typed.cell(row, at).ok_or("no cell")?;
        let next = typed.cell(row, at + 1).ok_or("no cell")?;
        assert_eq!(cell.contents(), glyph);
        assert!(
            cell.is_wide() && next.is_wide_continuation(),
            "{glyph} at {at}"
        );
    }
    assert_eq!(typed.cell(row, 8).ok_or("no cell")?.contents(), "a");
    // Three Backspaces: b, a, then the emoji as one glyph, both of its cells.
    // Ratatui writes a frame's cell diff + SHOW_CURSOR before a second write(2) moves the cursor, so
    // wait for both the erased editor text and the final cursor cell (FLAKE-11).
    s.pty.send(b"\x7f\x7f\x7f")?;
    let erased = wide_screen(&s.pty, |screen| {
        editor(screen).trim_end() == "> 中文" && screen.cursor_position() == (row, 6)
    })?;
    assert_eq!(erased.cursor_position(), (row, 6));
    for at in 6..10 {
        let cell = erased.cell(row, at).ok_or("no cell")?;
        assert!(
            cell.contents().trim().is_empty() && !cell.is_wide() && !cell.is_wide_continuation(),
            "cell {at}: {:?}",
            cell.contents()
        );
    }
    if let Some(pause) = pause {
        assert!(
            pause.hits() > 0,
            "the PTY reader split after SHOW_CURSOR never fired"
        );
    }
    s.pty.send(b"\x03")?; // clears the editor
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// The 30x100 screen of `pty`'s output once `want` holds for it (within WAIT), after the snapshot helper's erase check.
fn wide_screen(pty: &Pty, want: impl Fn(&vt100::Screen) -> bool) -> R<vt100::Screen> {
    pty::erase_check(&pty::screen)?;
    let (rows, cols) = (
        std::num::NonZeroU16::new(30).ok_or("rows")?,
        std::num::NonZeroU16::new(100).ok_or("columns")?,
    );
    let end = std::time::Instant::now() + WAIT;
    loop {
        let mut parser = vt100::Parser::new(rows, cols, 0);
        parser.process(&pty.output());
        if want(parser.screen()) {
            return Ok(parser.screen().clone());
        }
        if std::time::Instant::now() > end {
            return Err(format!(
                "the screen was not as wanted within {WAIT:?} (cursor {:?}):\n{}",
                parser.screen().cursor_position(),
                parser.screen().contents()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn submitted_input_is_kept_and_found_again_in_the_next_session() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let history = project.path().join(".hoh/input-history.jsonl");
    let mut s = open(project.path(), home.path(), &[])?;
    s.pty.send(b"hello\r")?;
    // The input is the goal of a new run, which the Workspace attaches (docs/adr/ADR-031.md decision 13).
    s.pty.wait_for("已附着", 0, WAIT)?;
    assert_eq!(std::fs::read_to_string(&history)?, "{\"text\":\"hello\"}\n");
    assert_eq!(s.detach()?, Some(0));

    let mut s = open(project.path(), home.path(), &[])?;
    let from = s.pty.output().len();
    s.pty.send(b"\x12")?;
    s.pty.send(b"hel")?;
    s.pty.wait_for("hello", from, WAIT)?;
    // Enter ends the search with the match in the editor; it sends nothing. Keys are taken in order, so once a marker
    // typed after it is drawn, whatever Enter drew is in the output (CIR-253).
    let entered = s.pty.output().len();
    s.pty.send(b"\r")?;
    s.pty.send(b"QZQ")?;
    s.pty.wait_for("QZQ", entered, WAIT)?;
    assert!(!pty::squash(&s.pty.output()[from..]).contains("你："));
    assert_eq!(
        scalar(project.path(), "SELECT count(*) FROM commands")?,
        "1",
        "only the first session's StartRun"
    );
    assert_eq!(std::fs::read_to_string(&history)?, "{\"text\":\"hello\"}\n");
    s.pty.send(b"\x03")?; // clears the editor
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

#[test]
fn sigterm_restores_the_terminal_and_exits_143() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let mut s = open(project.path(), home.path(), &[])?;
    s.pty.send(b"draft")?;
    s.pty.wait_for("draft", 0, WAIT)?;
    signal(&s.child, Signal::TERM)?;
    assert_eq!(s.ended()?, Some(143));
    assert!(
        !project.path().join(".hoh/input-history.jsonl").exists(),
        "a draft is not history"
    );
    Ok(())
}

#[test]
fn sighup_restores_the_terminal_and_exits_129() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let s = open(project.path(), home.path(), &[])?;
    signal(&s.child, Signal::HUP)?;
    assert_eq!(s.ended()?, Some(129));
    Ok(())
}

/// A resized window is redrawn at once, without a key: the input reader also hears of a resize while no input
/// comes (M1T08R-12 moved its wait from crossterm to poll(2)).
#[test]
fn a_resize_redraws_the_workspace_without_a_key() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let s = open(project.path(), home.path(), &[])?;
    std::thread::sleep(Duration::from_millis(300));
    let from = s.pty.output().len();
    s.pty.resize(40, 120)?;
    s.pty
        .wait_for("host 已连接", from, Duration::from_secs(2))?;
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// Text typed into the restore window, held open by the debug-build gate (`HOH_DEBUG_TUI_RESTORE_GATE`): the test
/// sees hoh waiting at the gate, types, and only then opens it, so the input is known to come before the restore
/// (M1T08R-15). The exit code and what was left unread on the terminal.
fn type_into_the_restore_window(
    mut s: Session,
    gate: &Path,
    text: &[u8],
) -> R<(Option<i32>, Vec<u8>)> {
    s.pty.wait_for("HOH_DEBUG_TUI_RESTORE_GATE", 0, WAIT)?;
    s.pty.send(text)?;
    // Still at the gate once the input is typed: a gate left shut too long aborts hoh (M1T08R-22).
    assert!(
        s.child.0.try_wait()?.is_none(),
        "hoh left the gate before the input was typed"
    );
    std::fs::write(gate, b"")?;
    let status = exit_within(&mut s.child, WAIT)?;
    assert_eq!(s.pty.stty()?, s.baseline, "terminal attributes");
    Ok((status.code(), s.pty.unread_input(Duration::from_secs(2))?))
}

/// The gate the restore-window tests rely on cannot be outwaited: left shut, it aborts hoh after 10 s, so input typed
/// too late fails those tests instead of passing on a terminal hoh no longer reads (M1T08R-22).
#[test]
fn a_restore_gate_left_shut_aborts_hoh() -> R {
    use std::os::unix::process::ExitStatusExt;
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let gate = home.path().join("gate");
    let gate_env = gate.to_str().ok_or("gate path")?;
    let mut s = open(
        project.path(),
        home.path(),
        &[("HOH_DEBUG_TUI_RESTORE_GATE", gate_env)],
    )?;
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("脱离", from, WAIT)?;
    s.pty.send(b"\r")?;
    s.pty.wait_for("HOH_DEBUG_TUI_RESTORE_GATE", 0, WAIT)?;
    let status = exit_within(&mut s.child, Duration::from_secs(20))?;
    assert_eq!(status.signal(), Some(6), "{status:?}");
    s.pty.wait_for("not opened within 10 s", 0, WAIT)?;
    Ok(())
}

/// What is typed once the user has chosen to leave belongs to the shell: hoh reads nothing once its loop has ended,
/// so input typed while it restores the terminal stays unread (M1T08R-12).
#[test]
fn input_typed_while_the_tui_restores_the_terminal_is_left_for_the_shell() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let gate = home.path().join("gate");
    let gate_env = gate.to_str().ok_or("gate path")?;
    let mut s = open(
        project.path(),
        home.path(),
        &[("HOH_DEBUG_TUI_RESTORE_GATE", gate_env)],
    )?;
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("脱离", from, WAIT)?;
    s.pty.send(b"\r")?;
    let (code, unread) = type_into_the_restore_window(s, &gate, b"echo NEXT\n")?;
    assert_eq!(code, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&unread),
        "echo NEXT\n",
        "hoh read the input typed after leaving"
    );
    Ok(())
}

/// An unfinished escape sequence (`ESC [` and no more) leaves nothing waiting on the terminal: a SIGTERM still ends
/// hoh at once, and what is typed while it restores the terminal stays for the shell (M1T08R-13).
#[test]
fn an_unfinished_escape_sequence_holds_up_neither_the_exit_nor_the_next_input() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let gate = home.path().join("gate");
    let gate_env = gate.to_str().ok_or("gate path")?;
    let mut s = open(
        project.path(),
        home.path(),
        &[("HOH_DEBUG_TUI_RESTORE_GATE", gate_env)],
    )?;
    s.pty.send_and_wait_until_read(&s.child, b"\x1b[", WAIT)?;
    signal(&s.child, Signal::TERM)?;
    let (code, unread) = type_into_the_restore_window(s, &gate, b"echo NEXT\n")?;
    assert_eq!(code, Some(143));
    assert_eq!(
        String::from_utf8_lossy(&unread),
        "echo NEXT\n",
        "hoh read the input typed after the signal"
    );
    Ok(())
}

/// A signal that comes while hoh is held in a write (its terminal's output stopped, as Ctrl+S or a stalled link
/// does) ends it before it reads anything typed after the signal (M1T08R-19).
#[test]
fn a_signal_while_output_is_held_leaves_later_input_for_the_shell() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let mut s = open(project.path(), home.path(), &[])?;
    // `open` returns once "host 已连接" appears from the first write(2) of the initial frame, before ratatui's
    // follow-up cursor-placement write(2) has necessarily returned; wait until the loop is polling stdin so
    // `hold_output(true)` cannot trap the initial frame's write (FLK-16).
    in_poll(&s.child, WAIT)?;
    s.pty.hold_output(true)?;
    // A key to draw, and the draw is held: wait until hoh has read `a` before waiting for its write(2), so
    // `in_write` observes the draw of `a` and SIGTERM cannot arrive while `a` is still queued.
    s.pty.send_and_wait_until_read(&s.child, b"a", WAIT)?;
    in_write(&s.child, WAIT)?;
    signal(&s.child, Signal::TERM)?;
    let later = b"echo NEXT\n";
    s.pty.send(later)?;
    s.pty.wait_for_queued(u64::try_from(later.len())?, WAIT)?;
    s.pty.hold_output(false)?;
    let status = exit_within(&mut s.child, WAIT)?;
    assert_eq!(status.code(), Some(143));
    assert_eq!(s.pty.stty()?, s.baseline, "terminal attributes");
    assert_eq!(
        String::from_utf8_lossy(&s.pty.unread_input(Duration::from_secs(2))?),
        "echo NEXT\n",
        "hoh read the input typed after the signal"
    );
    Ok(())
}

/// A slow link may split a sequence: what follows `ESC [` within half a second still completes it, so Up recalls
/// the last input instead of typing `A`; a paste whose start marker comes in two parts is still one paste, not lines
/// submitted one by one (M1T08R-20). The gap starts once hoh is known to have read the first part, so it is waited
/// for (M1T08R-30, -33).
#[test]
fn a_sequence_split_by_a_slow_link_is_still_one_key() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let history = project.path().join(".hoh/input-history.jsonl");
    let mut s = open(project.path(), home.path(), &[])?;
    s.pty.send(b"one\r")?;
    s.pty.wait_for("已附着", 0, WAIT)?;
    let sequences: [(&[u8], &[u8]); 2] = [
        (b"\x1b[", b"A\r"),
        (b"\x1b[20", b"0~line1\rline2\x1b[201~\r"),
    ];
    for (i, (start, rest)) in sequences.iter().enumerate() {
        s.pty.send_and_wait_until_read(&s.child, start, WAIT)?;
        std::thread::sleep(Duration::from_millis(150));
        // Read before the next step, which starts from an empty queue.
        s.pty.send_and_wait_until_read(&s.child, rest, WAIT)?;
        if i == 0 {
            // Decision 35: Enter while that host submit is in flight is not a new command.
            // The paste must be its own submission, so wait until the recalled line is
            // accepted and the editor is empty. One sample can land after history is
            // synced and before that draft is painted; the empty editor has to stay.
            let wanted = "{\"text\":\"one\"}\n{\"text\":\"one\"}\n";
            let end = std::time::Instant::now() + WAIT;
            let mut stable: Option<std::time::Instant> = None;
            loop {
                let hist = std::fs::read_to_string(&history).unwrap_or_default();
                let screen = pty::snapshot(&s.pty.output(), 30, 100)?;
                let settled = hist == wanted && editor_row(&screen) == ">";
                if settled {
                    let since = *stable.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= Duration::from_millis(100) {
                        break;
                    }
                } else {
                    stable = None;
                }
                if std::time::Instant::now() > end {
                    return Err(format!(
                        "recalled input still in flight; editor={:?} history={hist:?}\n{screen}",
                        editor_row(&screen)
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    assert_eq!(s.detach()?, Some(0));
    assert_eq!(
        std::fs::read_to_string(&history)?,
        "{\"text\":\"one\"}\n{\"text\":\"one\"}\n{\"text\":\"line1\\nline2\"}\n"
    );
    Ok(())
}

/// The read handshake the slow-link test relies on fails when nothing reads the terminal: a process that never
/// reads its input leaves the typed bytes queued (M1T08R-33). Its terminal is not in raw mode, so a whole line is
/// typed: only a finished line counts as queued.
#[test]
fn the_read_handshake_fails_when_nothing_reads() -> R {
    let mut pty = Pty::new(30, 100)?;
    let sleeper = Hoh(std::process::Command::new("sleep")
        .arg("30")
        .stdin(pty.stdio()?)
        .spawn()?);
    let err = pty
        .send_and_wait_until_read(&sleeper, b"ab\n", Duration::from_secs(1))
        .err()
        .ok_or("the handshake passed with nothing reading")?;
    assert!(err.to_string().contains("3 bytes queued, not 0"), "{err}");
    Ok(())
}

/// A panic restores the terminal from its hook, before anything is unwound; by then nothing reads the terminal any
/// more, so what is typed while the hook restores it stays for the shell (M1T08R-14).
#[test]
fn input_typed_while_a_panic_restores_the_terminal_is_left_for_the_shell() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let gate = home.path().join("gate");
    let gate_env = gate.to_str().ok_or("gate path")?;
    let s = open(
        project.path(),
        home.path(),
        &[
            ("HOH_DEBUG_TUI_PANIC", "1"),
            ("HOH_DEBUG_TUI_RESTORE_GATE", gate_env),
        ],
    )?;
    let (code, unread) = type_into_the_restore_window(s, &gate, b"echo NEXT\n")?;
    assert_eq!(code, Some(101));
    assert_eq!(
        String::from_utf8_lossy(&unread),
        "echo NEXT\n",
        "hoh read the input typed during the panic"
    );
    Ok(())
}

/// A lone ESC is the Esc key once no more input follows it: Esc ends the reverse search (ADR-014 decision 1).
#[test]
fn a_lone_esc_is_the_esc_key() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let mut s = open(project.path(), home.path(), &[])?;
    let from = s.pty.output().len();
    s.pty.send(b"\x12")?;
    let from = s.pty.wait_for("反向搜索", from, WAIT)?;
    s.pty.send(b"\x1b")?;
    s.pty.wait_for("Enter 发送", from, WAIT)?;
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// A burst of keys larger than one read (4 KiB) is taken in full: 5000 characters and Enter make one 5000-character
/// line in the history, with nothing left behind waiting for another key (M1T08R-25).
#[test]
fn a_burst_of_keys_is_taken_in_full() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let history = project.path().join(".hoh/input-history.jsonl");
    let mut s = open(project.path(), home.path(), &[])?;
    let line = "x".repeat(5000);
    s.pty.send(format!("{line}\r").as_bytes())?;
    // The message of so long a line fills the screen, so the history file says when it was submitted.
    let want = format!("{{\"text\":\"{line}\"}}\n");
    let end = std::time::Instant::now() + WAIT;
    while std::fs::read_to_string(&history).unwrap_or_default() != want
        && std::time::Instant::now() < end
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&history)?, want);
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// A long paste is drawn at once: 128 KiB in the single-line editor shows its end within seconds (it took minutes
/// when the view was found by dropping graphemes from the front one by one, all that time without looking at the
/// signal flags; M1T08R-31).
#[test]
fn a_long_paste_is_drawn_at_once() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let mut s = open(project.path(), home.path(), &[])?;
    let from = s.pty.output().len();
    s.pty
        .send(format!("\x1b[200~{}PASTE_END\x1b[201~", "x".repeat(128 << 10)).as_bytes())?;
    s.pty.wait_for("PASTE_END", from, WAIT)?;
    // Ctrl+C clears the editor first; the next one offers to leave.
    s.pty.send(b"\x03")?;
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// Closing the terminal hangs it up, and hoh's input then reads end of file. As its controlling terminal the kernel
/// also sends SIGHUP: 129. As only its stdio there is no signal: the terminal failed, 74. Either way hoh ends within
/// a few seconds instead of spinning on the hung-up input (M1QA-01). The terminal is gone, so there is nothing to
/// compare `stty -g` with.
#[test]
fn a_terminal_closed_under_the_tui_ends_it() -> R {
    for ctty in [true, false] {
        let home = tempfile::tempdir()?;
        let project = Project::bare()?;
        let mut pty = Pty::new(30, 100)?;
        // Declared after the PTY, so dropped before it: a failure stops `hoh` first.
        let mut child = if ctty {
            spawn_in(&pty, project.path(), home.path(), &[], &[])?
        } else {
            spawn_without_ctty_in(&pty, project.path(), home.path())?
        };
        pty.wait_for("host 已连接", 0, WAIT)?;
        pty.hang_up()?;
        let status = exit_within(&mut child, Duration::from_secs(3))
            .map_err(|e| format!("ctty={ctty}: {e}"))?;
        assert_eq!(
            status.code(),
            Some(if ctty { 129 } else { 74 }),
            "ctty={ctty}"
        );
    }
    Ok(())
}

#[test]
fn a_panic_restores_the_terminal_before_its_message() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let s = open(project.path(), home.path(), &[("HOH_DEBUG_TUI_PANIC", "1")])?;
    s.pty.wait_for("HOH_DEBUG_TUI_PANIC", 0, WAIT)?;
    let out = s.pty.output();
    let left = find(&out, LEAVE_ALT, 0).ok_or("the alternate screen was not left")?;
    let message = find(&out, b"HOH_DEBUG_TUI_PANIC", 0).ok_or("no panic message")?;
    assert!(
        left < message,
        "the message must come after the terminal is restored"
    );
    assert_eq!(s.ended()?, Some(101));
    Ok(())
}

#[test]
fn sigint_from_outside_restores_the_terminal_and_exits_130() -> R {
    // In raw mode Ctrl+C is a key; a SIGINT can still come from another process.
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let s = open(project.path(), home.path(), &[])?;
    signal(&s.child, Signal::INT)?;
    assert_eq!(s.ended()?, Some(130));
    Ok(())
}

#[test]
fn the_tui_restores_the_terminal_before_it_says_what_its_stop_left_unfinished() -> R {
    // ADR-031, 设计修正 2, D, the TTY order (CLT-454, CLT-955; verification 9): bare `hoh` starts a run and is attached
    // to it; its host is killed, so the link's reader finds the host again and the start probes `systemd-run --version`
    // (a stand-in; a fake runtime directory stands in for the user's manager), held with its ticket taken. SIGTERM: the
    // TUI restores the terminal (attributes, alternate screen), then stops; its exit, held once the stop is done, has
    // written nothing yet; released, it says only that a start had not returned (the TUI never writes rule 2's
    // sentence), after the terminal was restored, and ends with 143.
    let Some(user) = std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .filter(|u| Path::new("/var/lib/systemd/linger").join(u).is_file())
        .filter(|_| Path::new("/sys/fs/cgroup/cgroup.controllers").exists())
    else {
        return prerequisites::missing("no linger record for this user, or no cgroup v2, here");
    };
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    // On the isolated PATH (`<home>/agents`): it knows only --version, so a scope is refused and the host is started
    // directly; the isolated XDG_RUNTIME_DIR (`<home>/run`) gets the manager's socket path.
    let agents = home.path().join("agents");
    std::fs::create_dir_all(&agents)?;
    {
        use std::os::unix::fs::PermissionsExt as _;
        let fake = agents.join("systemd-run");
        std::fs::write(
            &fake,
            "#!/bin/sh\n[ \"$1\" = --version ] && echo 'systemd 259 (stand-in)' && exit 0\nexit 1\n",
        )?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::create_dir_all(home.path().join("run/systemd"))?;
    std::fs::File::create(home.path().join("run/systemd/private"))?;
    let holds = home.path().join("holds");
    std::fs::create_dir_all(&holds)?;
    let holds_env = holds.to_str().ok_or("holds path")?;
    let mut s = open(
        project.path(),
        home.path(),
        &[("USER", &user), ("HOH_DEBUG_HOLD_DIR", holds_env)],
    )?;
    let outcome = (|| -> R<(usize, usize)> {
        let from = s.pty.output().len();
        s.pty.send(b"x\r")?;
        s.pty.wait_for("已附着", from, WAIT)?;
        // The next helper start is held with its ticket taken; the host goes, and the link's reader starts another.
        std::fs::write(holds.join("helper-before-spawn"), "")?;
        std::fs::write(holds.join("exit"), "")?;
        let info: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(
            project.path().join(".hoh/host.json"),
        )?)?;
        let host = info["pid"]
            .as_i64()
            .and_then(|p| i32::try_from(p).ok())
            .and_then(rustix::process::Pid::from_raw)
            .ok_or("no host pid")?;
        rustix::process::kill_process(host, Signal::KILL)?;
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while !holds.join("helper-before-spawn.reached").exists() {
            if std::time::Instant::now() > end {
                return Err("the link's reader never started a helper".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        signal(&s.child, Signal::TERM)?;
        while !holds.join("exit.reached").exists() {
            if std::time::Instant::now() > end {
                return Err("the TUI's exit was never reached".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Held once the stop is done: the terminal is restored, and nothing is said yet.
        s.pty.drained(WAIT)?;
        let out = s.pty.output();
        let left = find(&out, LEAVE_ALT, 0).ok_or("the alternate screen was not left")?;
        assert_eq!(s.pty.stty()?, s.baseline, "terminal attributes at the exit");
        assert_eq!(
            find(&out, "一次启动仍未返回".as_bytes(), 0),
            None,
            "said before the exit"
        );
        std::fs::remove_file(holds.join("exit"))?;
        let said = s.pty.wait_for("一次启动仍未返回", left, WAIT)?;
        Ok((left, said))
    })();
    // Whatever happened, nothing stays held.
    let _ = std::fs::remove_file(holds.join("helper-before-spawn"));
    let _ = std::fs::remove_file(holds.join("exit"));
    let (left, said) = outcome?;
    assert!(left < said, "said before the terminal was restored");
    let out = s.pty.output();
    assert_eq!(
        find(&out, "收到信号".as_bytes(), 0),
        None,
        "rule 2's sentence"
    );
    assert_eq!(s.ended()?, Some(143));
    Ok(())
}

#[test]
fn a_test_that_fails_early_leaves_no_hoh_behind() -> R {
    let home = tempfile::tempdir()?;
    let project = Project::bare()?;
    let s = open(project.path(), home.path(), &[])?;
    let pid = s.child.0.id();
    assert!(
        s.pty
            .wait_for("never drawn", 0, Duration::from_millis(200))
            .is_err()
    );
    drop(s);
    assert!(
        hoh_agents::identity::reaped(pid)?,
        "hoh {pid} is still there"
    );
    Ok(())
}

/// TEST-043-03's world: run R RUNNING with writer task T1, a developer bound with its capabilities.
const ATTACH_WORLD: &str = "
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', :p, printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', :p, 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{\"structured_events\": true, \"command_exec\": true}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES
  ('T1', 'R', 's1', 'READY', 1, 'developer', 1, 1, 1);
";

fn sqlite(db: &Path, script: &str, input: &str) -> R<String> {
    let out = world::python::run(script, &[db.as_os_str()], input)?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// A FakeAgent that works 60 s: the leader of its own process group, held at its start gate; its leader is reaped
/// and its group SIGKILLed when it ends, as the substrate does.
#[derive(Debug)]
struct Sixty;

impl hoh_app::host::Executor for Sixty {
    fn deliver(
        &self,
        _work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (answer, ack) = tokio::sync::oneshot::channel();
        let _ = answer.send(Ok(()));
        ack
    }

    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read -r go; [ \"$go\" = go ] || exit 0; sleep 60"])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            let _ = end.send(hoh_app::host::Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: format!("{status:?}"),
                group_gone: world::group_exit::group_gone_after_reap(pid),
                class: hoh_core::retry::FailureClass::Transient { retry_after: None },
                observed: Default::default(),
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

/// Whether process `pid`, started at `start`, is alive: not ended as a whole by identity::ended. A zombie, which signal
/// 0 still reaches, is not alive, nor is a number taken again since (ADR-022 decision 10, v2; CIR-150's class).
fn alive(pid: u32, start: &str) -> R<bool> {
    // A look that fails is an error, never "alive" nor "gone" (CIR-202, -250).
    Ok(!hoh_agents::identity::ended(pid, Some(start))?)
}

/// `hoh attach R` in a PTY, once the Workspace bound to R is drawn.
fn open_attach(project: &Path, home: &Path) -> R<Session> {
    open_attach_with(project, home, &[])
}

/// [`open_attach`] with extra environment for the child. The test process itself is not modified.
fn open_attach_with(project: &Path, home: &Path, env: &[(&str, &str)]) -> R<Session> {
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    let child = spawn_in(&pty, project, home, &["attach", "R"], env)?;
    pty.wait_for("run R", 0, WAIT)?;
    pty.wait_for("host 已连接", 0, WAIT)?;
    Ok(Session {
        child,
        pty,
        baseline,
    })
}

#[test]
fn test_043_03_the_tui_leaves_on_sighup_sigterm_and_detach_with_the_host_and_agent_alive_and_the_run_unchanged()
-> R {
    // AC-043-03: hoh's TUI attached to run R in a PTY while its FakeAgent works 60 s; the host and Agent pids recorded.
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let config = || {
        let mut config = hoh_app::host::HostConfig::new(&project);
        config.port = 0;
        config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: WAIT,
        });
        config
    };
    let first = runtime.block_on(hoh_app::host::Host::start(config()))?;
    runtime.block_on(first.shutdown());
    let db = project.join(".hoh/state.db");
    sqlite(
        &db,
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        ATTACH_WORLD,
    )?;
    let query = |sql: &str| {
        sqlite(
            &db,
            "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print('' if r is None or r[0] is None else r[0])",
            sql,
        )
    };
    let mut with_runner = config();
    with_runner.runner = Some(hoh_app::host::RunnerConfig {
        executor: std::sync::Arc::new(Sixty),
        context: hoh_core::decision::Context {
            required_capabilities: [(
                "developer".to_owned(),
                ["structured_events", "command_exec"]
                    .map(str::to_owned)
                    .into_iter()
                    .collect(),
            )]
            .into(),
            ..hoh_core::decision::Context::default()
        },
    });
    let host = runtime.block_on(start_when_free(with_runner))?;
    let end = std::time::Instant::now() + WAIT;
    while query("SELECT state FROM attempts WHERE task_id = 'T1'")? != "RUNNING" {
        if std::time::Instant::now() > end {
            return Err("T1 did not run".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let agent: u32 = query("SELECT pid FROM attempts WHERE task_id = 'T1'")?.parse()?;
    let agent_start = hoh_agents::identity::start_id(agent)?.ok_or("the Agent is gone")?;
    let host_pid = std::process::id();
    let host_start = hoh_agents::identity::start_id(host_pid)?.ok_or("no start time")?;
    let run = || query("SELECT state || ' ' || revision FROM runs WHERE run_id = 'R'");
    let before = run()?;
    let unchanged = |step: &str| -> R {
        assert!(
            alive(host_pid, &host_start)? && alive(agent, &agent_start)?,
            "{step}: the host or the Agent is gone"
        );
        assert_eq!(run()?, before, "{step}: the run moved");
        Ok(())
    };
    // SIGHUP: the TUI leaves.
    let s = open_attach(&project, &home)?;
    signal(&s.child, Signal::HUP)?;
    assert_eq!(s.ended()?, Some(129));
    unchanged("SIGHUP")?;
    // SIGTERM: it leaves with the terminal restored (the alternate screen left, the attributes back: icanon, echo).
    let s = open_attach(&project, &home)?;
    signal(&s.child, Signal::TERM)?;
    assert_eq!(s.ended()?, Some(143));
    unchanged("SIGTERM")?;
    // Ctrl+C on the idle top level: only the choice of detach, pause and cancel, and the TUI stays until 脱离.
    let mut s = open_attach(&project, &home)?;
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    for choice in ["脱离", "暂停", "取消任务"] {
        s.pty.wait_for(choice, from, WAIT)?;
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(s.child.0.try_wait()?.is_none(), "the TUI left at Ctrl+C");
    s.pty.send(b"\r")?;
    assert_eq!(s.ended()?, Some(0));
    unchanged("detach")?;
    runtime.block_on(host.shutdown());
    // The Agent's group, only while the Agent is still the process started at `agent_start` (ADR-022 decision 10:
    // identity::find holds it by a pidfd and checks its start time, Found::kill signals the group only right after a
    // look that shows it held); one that ended with the host gets nothing.
    let boot = hoh_agents::identity::boot_id()?;
    if let Ok(found) =
        hoh_agents::identity::find(Some(i64::from(agent)), Some(&boot), Some(&agent_start))?
    {
        found.kill();
    }
    Ok(())
}

/// The `hoh __host <project>` processes of `project`, by their command lines (`identity::running_with`: a failed
/// listing is an error, a copy forked and not exec'd is none; ADR-022 decision 10, v2).
fn hosts_of(project: &Path) -> std::io::Result<Vec<u32>> {
    let wanted = format!(
        "{}\0__host\0{}\0",
        env!("CARGO_BIN_EXE_hoh"),
        project.display()
    );
    hoh_agents::identity::running_with(|c| c == wanted.as_bytes())
}

/// Stops every `hoh __host <project>` found by its command line: SIGTERM, then SIGKILL after 10 s. A failed
/// listing stops nothing and asserts nothing. Idempotent (DC-ATTACH-HOST).
fn stop_hosts(project: &Path) {
    let signal = |pid: u32, signal: Signal| {
        if let Some(pid) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, signal);
        }
    };
    for pid in hosts_of(project).unwrap_or_default() {
        signal(pid, Signal::TERM);
    }
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while hosts_of(project).is_ok_and(|h| !h.is_empty()) && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in hosts_of(project).unwrap_or_default() {
        signal(pid, Signal::KILL);
    }
}

/// An explicit early stop, where a test needs the host gone before the project owner drops. Its Drop is the same
/// [`stop_hosts`] the owner runs.
struct Daemons(std::path::PathBuf);

impl Drop for Daemons {
    fn drop(&mut self) {
        stop_hosts(&self.0);
    }
}

/// Owns a project directory the product may start a host for. Drop stops every `hoh __host <project>` before the
/// directory is removed (DC-ATTACH-HOST). [`Daemons`] is the same stop, earlier, where a test needs the host gone first.
struct Project {
    _dir: tempfile::TempDir,
    at: std::path::PathBuf,
}

impl Project {
    fn path(&self) -> &Path {
        &self.at
    }

    /// The temporary directory is the project (the short path `tempfile` gives the PTY tests).
    fn bare() -> R<Project> {
        let dir = tempfile::tempdir()?;
        let at = dir.path().to_path_buf();
        Ok(Project { _dir: dir, at })
    }

    /// A short `hoh*` root so the host socket path fits: the project is `<root>/p`, the home `<root>/home`.
    fn with_home() -> R<(Project, std::path::PathBuf)> {
        let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
        let at = dir.path().join("p");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&at)?;
        std::fs::create_dir_all(&home)?;
        Ok((Project { _dir: dir, at }, home))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        stop_hosts(&self.at);
    }
}

/// `hoh args…` with the PTY harness's isolated home, no terminal, to its end within 30 s (a host start is at most
/// 10 s). Past that the child is killed and this is an error.
fn hoh_out(project: &Path, home: &Path, args: &[&str]) -> R<std::process::Output> {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hoh"));
    pty::isolate(&mut command, home)?;
    let child = command
        .args(args)
        .current_dir(project)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let (sent, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(child.wait_with_output());
    });
    let limit = Duration::from_secs(30);
    match got.recv_timeout(limit) {
        Ok(out) => Ok(out?),
        Err(_) => {
            if let Some(pid) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(pid, Signal::KILL);
            }
            let _ = got.recv_timeout(Duration::from_secs(5));
            Err(format!("hoh {args:?} did not end within {limit:?}").into())
        }
    }
}

/// `hoh attach` starts the product host of `project`. No [`Daemons`] is constructed.
fn attach_starts_a_host(project: &Project, home: &Path) -> R {
    let out = hoh_out(
        project.path(),
        home,
        &["-p", "x", "--detach", "--output", "json"],
    )?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let run_id = run["run_id"].as_str().ok_or("no run_id")?.to_owned();
    stop_hosts(project.path());
    assert!(
        hosts_of(project.path())?.is_empty(),
        "the detach's host remains"
    );
    let attached = hoh_out(
        project.path(),
        home,
        &["attach", &run_id, "--output", "json"],
    )?;
    assert_eq!(
        attached.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&attached.stderr)
    );
    assert!(
        !hosts_of(project.path())?.is_empty(),
        "attach started no host"
    );
    Ok(())
}

fn assert_no_host_after(project: &Path, how: &str) -> R {
    let left = hosts_of(project)?;
    assert!(
        left.is_empty(),
        "hoh __host {} still running after the project owner dropped ({how}): {left:?}",
        project.display()
    );
    Ok(())
}

#[test]
fn an_error_before_any_daemons_guard_leaves_no_host_after_the_project_owner_drops() -> R {
    // DC-ATTACH-HOST, the PTY harness: `hoh attach` starts the host, then Err before any Daemons. The project
    // owner must stop it. No Daemons is constructed on this path.
    let mut project_path = None;
    let result = (|| -> R {
        let (project, home) = Project::with_home()?;
        project_path = Some(project.path().to_path_buf());
        attach_starts_a_host(&project, &home)?;
        Err("before any Daemons guard".into())
    })();
    match &result {
        Err(error) if error.to_string() == "before any Daemons guard" => {}
        other => return Err(format!("setup failed before a host was started: {other:?}").into()),
    }
    assert_no_host_after(&project_path.ok_or("the project was created")?, "Err")
}

#[test]
fn a_panic_before_any_daemons_guard_leaves_no_host_after_the_project_owner_drops() -> R {
    // The same when the test panics before any Daemons. The owner's Drop runs during unwind.
    let project_path = std::sync::Mutex::new(None);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        let (project, home) = Project::with_home()?;
        *project_path
            .lock()
            .map_err(|e| format!("lock poisoned: {e}"))? = Some(project.path().to_path_buf());
        attach_starts_a_host(&project, &home)?;
        panic!("before any Daemons guard");
    }));
    let message = match panicked {
        Err(message) => message,
        Ok(other) => {
            return Err(format!("the path must panic before a Daemons guard: {other:?}").into());
        }
    };
    let text = message
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| message.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("");
    assert!(
        text.contains("before any Daemons guard"),
        "unexpected panic: {text}"
    );
    assert_no_host_after(
        &project_path
            .lock()
            .map_err(|e| format!("lock poisoned: {e}"))?
            .clone()
            .ok_or("project")?,
        "panic",
    )
}

#[test]
fn a_host_started_by_a_detach_in_a_terminal_outlives_its_hang_up() -> R {
    // CR-010 decision 2 (REQ-005 behaviour 2): supplementary detach evidence, no TEST id (AC-005-01 is M2-T13's).
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    // The host the detach starts is stopped however the test ends, found by its command line (M2T06R-257).
    let mut pty = Pty::new(30, 100)?;
    let mut client = spawn_in(
        &pty,
        &project,
        &home,
        &["-p", "x", "--detach", "--output", "json"],
        &[],
    )?;
    assert_eq!(exit_within(&mut client, WAIT)?.code(), Some(0));
    let host: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
    let pid = u32::try_from(host["pid"].as_u64().ok_or("no pid")?)?;
    let start = hoh_agents::identity::start_id(pid)?.ok_or("the host is gone")?;
    pty.hang_up()?;
    drop(pty);
    std::thread::sleep(Duration::from_millis(500));
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .ok_or("no stat")?
        .1
        .split(' ')
        .collect();
    let (session, tty): (u32, i64) = (fields[3].parse()?, fields[4].parse()?);
    assert!(alive(pid, &start)?, "the host is gone after the hang-up");
    assert_eq!((session, tty), (pid, 0), "its own session, no terminal");
    // To the host of its start time only (CIR-103's rule), and sent (CIR-250).
    assert!(
        hoh_agents::identity::signal_if_same(pid, &start, rustix::process::Signal::TERM)?,
        "the host was gone before its SIGTERM"
    );
    let end = std::time::Instant::now() + WAIT;
    while alive(pid, &start)? && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid, &start)?, "the host did not stop on SIGTERM");
    Ok(())
}

/// The parent of `pid` (`/proc/<pid>/stat` field 4).
fn parent_of(pid: u32) -> R<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = stat.rsplit_once(") ").ok_or("no stat")?.1;
    Ok(after.split(' ').nth(1).ok_or("no parent")?.parse()?)
}

/// Holds the project database's write lock until dropped (a `BEGIN IMMEDIATE` of a python3 of its own): a host that
/// starts meanwhile waits for it at its first write, within its busy timeout (5 s), as a slow start would.
struct WriteLock(std::process::Child);

impl WriteLock {
    fn take(db: &Path) -> R<WriteLock> {
        use std::io::BufRead as _;
        let mut child = std::process::Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], isolation_level=None); c.execute('BEGIN IMMEDIATE'); \
                 print('locked', flush=True); sys.stdin.readline(); c.execute('COMMIT')",
            ])
            .arg(db)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        // Held before anything can fail, so its drop reaps the child on every path (CLT-152).
        let stdout = child.stdout.take();
        let lock = WriteLock(child);
        let mut line = String::new();
        std::io::BufReader::new(stdout.ok_or("no stdout")?).read_line(&mut line)?;
        if line.trim() != "locked" {
            return Err(format!("the write lock was not taken: {line:?}").into());
        }
        Ok(lock)
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        use std::io::Write as _;
        // Its own unreaped child: committed and ended, or killed.
        if let Some(mut stdin) = self.0.stdin.take() {
            let _ = stdin.write_all(b"\n");
        }
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while matches!(self.0.try_wait(), Ok(None)) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// CLT-01 (REQ-004 failure mode 2; REQ-001 failure mode 3): `hoh attach <run>` with a terminal takes `sig` while the
/// host it started is not ready yet (the test holds the database's write lock, so the host waits at its first write): it
/// ends at once with `code`, the terminal as it was (the Workspace never entered), and the host goes on in the
/// background and becomes ready once the lock goes.
fn a_signal_while_the_attachs_host_starts_ends_it(sig: Signal, code: i32) -> R {
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    // A run, and its host stopped: the attach starts the next one.
    let detach_pty = Pty::new(30, 100)?;
    let mut detach = spawn_in(
        &detach_pty,
        &project,
        &home,
        &["-p", "x", "--detach", "--output", "json"],
        &[],
    )?;
    assert_eq!(exit_within(&mut detach, WAIT)?.code(), Some(0));
    drop(Daemons(project.clone()));
    assert!(hosts_of(&project)?.is_empty(), "the detach's host stopped");
    let db = project.join(".hoh/state.db");
    let run = sqlite(
        &db,
        "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT run_id FROM runs').fetchone()[0])",
        "",
    )?;
    let lock = WriteLock::take(&db)?;
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    let mut client = spawn_in(&pty, &project, &home, &["attach", &run], &[])?;
    let attach = client.0.id();
    let end = std::time::Instant::now() + WAIT;
    let host = loop {
        let hosts = hosts_of(&project)?;
        if let [host] = hosts.as_slice()
            && parent_of(*host)? == attach
        {
            break *host;
        }
        if std::time::Instant::now() > end {
            return Err(format!("the attach started no host: {hosts:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        !project.join(".hoh/host.json").exists(),
        "the host was ready before the signal"
    );
    signal(&client, sig)?;
    let status = exit_within(&mut client, Duration::from_secs(2))?;
    pty.drained(WAIT)?;
    assert_eq!(status.code(), Some(code));
    assert_eq!(
        find(&pty.output(), ENTER_ALT, 0),
        None,
        "the Workspace was entered"
    );
    assert_eq!(pty.stty()?, baseline, "terminal attributes");
    // The host it started goes on: ready once the lock goes.
    drop(lock);
    let end = std::time::Instant::now() + WAIT;
    loop {
        let ready = std::fs::read_to_string(project.join(".hoh/host.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|h| h["pid"].as_u64());
        if ready == Some(u64::from(host)) {
            break;
        }
        if std::time::Instant::now() > end {
            return Err(format!("the attach's host did not go on to be ready: {ready:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn a_sigterm_while_the_attachs_host_starts_ends_it_with_143() -> R {
    a_signal_while_the_attachs_host_starts_ends_it(Signal::TERM, 143)
}

#[test]
fn a_sigint_while_the_attachs_host_starts_ends_it_with_130() -> R {
    a_signal_while_the_attachs_host_starts_ends_it(Signal::INT, 130)
}

/// Wait until process `pid` has a handler for `signal` (its /proc status's SigCgt).
fn handles(pid: u32, signal: Signal) -> R {
    let bit = 1u64 << (signal.as_raw() - 1);
    let end = std::time::Instant::now() + WAIT;
    loop {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        let caught = status
            .lines()
            .find_map(|l| l.strip_prefix("SigCgt:"))
            .ok_or("no SigCgt")?;
        if u64::from_str_radix(caught.trim(), 16)? & bit != 0 {
            return Ok(());
        }
        if std::time::Instant::now() > end {
            return Err(format!("{pid} installed no handler for {signal:?}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_signal_while_the_attach_waits_behind_the_start_lock_ends_it_with_the_terminal_untouched() -> R
{
    // ADR-031's design correction (client signals), rules 2 and 3 (CLT-100): `hoh attach <run>` with a terminal, its
    // host's start held behind the project's start lock another client holds, takes SIGTERM: 143 within 2 s, said as
    // REQ-004 says it (nothing was attached), the Workspace never entered, the terminal's attributes as they were.
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let detach_pty = Pty::new(30, 100)?;
    let mut detach = spawn_in(
        &detach_pty,
        &project,
        &home,
        &["-p", "x", "--detach", "--output", "json"],
        &[],
    )?;
    assert_eq!(exit_within(&mut detach, WAIT)?.code(), Some(0));
    drop(Daemons(project.clone()));
    let run = sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT run_id FROM runs').fetchone()[0])",
        "",
    )?;
    let lock = std::fs::File::open(&project)?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    let mut client = spawn_in(&pty, &project, &home, &["attach", &run], &[])?;
    let outcome = (|| -> R {
        handles(client.0.id(), Signal::TERM)?;
        signal(&client, Signal::TERM)?;
        let status = exit_within(&mut client, Duration::from_secs(2))?;
        pty.drained(WAIT)?;
        assert_eq!(status.code(), Some(143));
        let shown = pty.output();
        assert_eq!(
            find(&shown, ENTER_ALT, 0),
            None,
            "the Workspace was entered"
        );
        let said = String::from_utf8_lossy(&shown);
        assert!(
            said.contains("收到信号") && said.contains("没有附着"),
            "{said}"
        );
        assert_eq!(pty.stty()?, baseline, "terminal attributes");
        Ok(())
    })();
    let _ = rustix::fs::flock(&lock, rustix::fs::FlockOperation::Unlock);
    outcome
}

/// POST `body` to the commands of the project's host named by its `host.json`; the response's status line.
fn post_command(project: &Path, body: &str) -> R<String> {
    use std::io::{Read as _, Write as _};
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
    let mut stream =
        std::os::unix::net::UnixStream::connect(info["socket"].as_str().ok_or("no socket")?)?;
    stream.set_read_timeout(Some(WAIT))?;
    write!(
        stream,
        "POST /v1/commands HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-HoH-Token: {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        info["token"].as_str().ok_or("no token")?,
        body.len()
    )?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply.lines().next().unwrap_or_default().to_owned())
}

/// Start a host in a project another host of this process just let go. A process that spawns children (a parallel
/// test's agents, or the WAL self-test's probe) shares every open file with each child until it execs, so a lock just
/// released can still be held for that instant: a refusal (69) is tried again for a moment (as tests/host.rs does).
async fn start_when_free(
    config: hoh_app::host::HostConfig,
) -> Result<hoh_app::host::Host, hoh_app::host::StartError> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match hoh_app::host::Host::start(config.clone()).await {
            Err(e) if e.exit_code == 69 && std::time::Instant::now() < end => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

/// An in-process host's configuration for `project`: an OS-chosen port, the product binary as the WAL probe.
fn in_process(project: &Path) -> hoh_app::host::HostConfig {
    let mut config = hoh_app::host::HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: WAIT,
    });
    config
}

fn scalar(project: &Path, sql: &str) -> R<String> {
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print('' if r is None or r[0] is None else r[0])",
        sql,
    )
}

/// Ctrl+C, then the choice `down` places below 脱离, then Enter; waits for `said`.
fn choose(s: &mut Session, down: usize, said: &str) -> R {
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("取消任务", from, WAIT)?;
    for _ in 0..down {
        s.pty.send(b"\x1b[B")?;
        std::thread::sleep(Duration::from_millis(100));
    }
    s.pty.send(b"\r")?;
    s.pty.wait_for(said, from, Duration::from_secs(20))?;
    Ok(())
}

#[test]
fn the_tuis_pause_and_cancel_choices_send_their_own_commands_and_it_stays_attached() -> R {
    // M2T06R-55 (ADR-021 decision 10): R RUNNING with nothing running. 暂停 sends PauseRun (R reaches PAUSED), then
    // 取消任务 sends CancelRun (R reaches CANCELLED); the TUI stays attached through both and shows the run's events.
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    // The TUI starts a product host if it finds none: stopped however the test ends.
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
    )?;
    let mut s = open_attach(&project, &home)?;
    choose(&mut s, 1, "PauseRun 已受理")?;
    s.pty.wait_for("run.paused", 0, Duration::from_secs(20))?;
    assert_eq!(
        scalar(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
        "PAUSED"
    );
    choose(&mut s, 2, "CancelRun 已受理")?;
    s.pty
        .wait_for("run.cancelled", 0, Duration::from_secs(20))?;
    assert_eq!(
        scalar(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
        "CANCELLED"
    );
    assert_eq!(
        scalar(
            &project,
            "SELECT group_concat(kind, ' ') FROM (SELECT kind FROM commands ORDER BY rowid)"
        )?,
        "PauseRun CancelRun"
    );
    assert!(s.child.0.try_wait()?.is_none(), "the TUI left");
    assert_eq!(s.detach()?, Some(0));
    runtime.block_on(host.shutdown());
    Ok(())
}

#[test]
fn an_attached_tui_goes_on_with_its_run_through_a_host_started_again() -> R {
    // M2T06R-04 (REQ-005 behaviour 3, ADR-021 decisions 4 and 10): the TUI attached to R (PAUSED), its host stopped
    // normally and another started (another token). The TUI shows the run's next event, received from the new host,
    // and its pause is accepted there.
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let config = || {
        let mut config = hoh_app::host::HostConfig::new(&project);
        config.port = 0;
        config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: WAIT,
        });
        config
    };
    // The TUI starts a product host if it finds none (its host stopped): stopped however the test ends.
    let first = runtime.block_on(hoh_app::host::Host::start(config()))?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, resume_state, created_at) VALUES
           ('R', :p, 'PAUSED', 'AUTO', 1, 'CREATED', '2026-11-07T00:00:00Z');",
    )?;
    let token = |p: &Path| -> R<String> {
        let info: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(p.join(".hoh/host.json"))?)?;
        Ok(info["token"].as_str().ok_or("no token")?.to_owned())
    };
    let before = token(&project)?;
    let mut s = open_attach(&project, &home)?;
    runtime.block_on(first.shutdown());
    let second = runtime.block_on(start_when_free(config()))?;
    assert_ne!(
        token(&project)?,
        before,
        "the new host has a token of its own"
    );
    let from = s.pty.output().len();
    let resumed = post_command(
        &project,
        r#"{"schema_version":"1.0","command_id":"00000000-0000-4000-8000-000000000001","idempotency_key":"k-resume","kind":"ResumeRun","run_id":"R","expected_revision":1,"payload":{"reason":"test"}}"#,
    )?;
    assert!(resumed.contains(" 202 "), "{resumed}");
    s.pty
        .wait_for("run.resumed", from, Duration::from_secs(20))?;
    // Ctrl+C, the second choice (暂停), Enter: sent to the new host.
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("暂停", from, WAIT)?;
    s.pty.send(b"\x1b[B")?;
    std::thread::sleep(Duration::from_millis(100));
    s.pty.send(b"\r")?;
    s.pty
        .wait_for("PauseRun 已受理", from, Duration::from_secs(20))?;
    assert_eq!(
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; r=sqlite3.connect(sys.argv[1]).execute(sys.stdin.read()).fetchone(); print(r[0])",
            "SELECT count(*) FROM commands WHERE kind = 'PauseRun'",
        )?,
        "1"
    );
    assert_eq!(s.detach()?, Some(0));
    runtime.block_on(second.shutdown());
    Ok(())
}

/// FLAKE-69 (REQ-005 behaviour 3; M2T06R-04), the ordering CI met, forced: `run.resumed` was not drawn within 20 s
/// and the screen kept 暂不可用：GONE …. The TUI's reader is held before it reads its window; then its host stops,
/// nothing answers the window, and the project is another client's (a host is starting under it), so the reader's one
/// rediscovery waits the client's 10 s and finds no host; another host starts meanwhile (another token), not found
/// until its `host.json` is there. Before the fix the reader ended after that one failed rediscovery (the screen kept
/// the reason; `run.resumed` never came). The TUI goes on with its run: once the new host is found the run's next
/// event is drawn, received from it, and its pause is accepted there.
#[cfg(debug_assertions)]
#[test]
fn an_attached_tui_whose_host_stops_while_its_window_is_read_goes_on_with_its_run() -> R {
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let config = || {
        let mut config = hoh_app::host::HostConfig::new(&project);
        config.port = 0;
        config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: WAIT,
        });
        config
    };
    let first = runtime.block_on(hoh_app::host::Host::start(config()))?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, resume_state, created_at) VALUES \
           ('R', :p, 'PAUSED', 'AUTO', 1, 'CREATED', '2026-11-07T00:00:00Z');",
    )?;
    // The reader is held before it reads its window (debug builds only); the TUI is attached meanwhile.
    let hold = home.join("hold");
    std::fs::create_dir_all(&hold)?;
    std::fs::write(hold.join("tx-snapshot"), b"1")?;
    let reached = hold.join("tx-snapshot.reached");
    let hold_s = hold.display().to_string();
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    let child = spawn_in(
        &pty,
        &project,
        &home,
        &["attach", "R"],
        &[("HOH_DEBUG_HOLD_DIR", &hold_s)],
    )?;
    let mut s = Session {
        child,
        pty,
        baseline,
    };
    let end = std::time::Instant::now() + WAIT;
    while !reached.exists() {
        if std::time::Instant::now() > end {
            return Err("the reader never reached its window".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // The first host stops; nothing answers yet, and the project is this test's as long as a client starting a host
    // would hold it.
    runtime.block_on(first.shutdown());
    let project_lock = std::fs::File::open(&project)?;
    rustix::fs::flock(
        &project_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    // The reader reads its window: no answer, and its one rediscovery waits the client's 10 s and finds no host.
    std::fs::remove_file(hold.join("tx-snapshot"))?;
    // Another host starts meanwhile (another token), not found yet: no `host.json` names it.
    let second = runtime.block_on(start_when_free(config()))?;
    let announced = project.join(".hoh/host.json");
    let named = std::fs::read_to_string(&announced)?;
    std::fs::remove_file(&announced)?;
    pty::screen_until(&s.pty, 30, 100, Duration::from_secs(15), |shown| {
        shown.contains("暂不可用") && shown.contains("did not become ready")
    })?;
    // The new host is found from now on.
    std::fs::write(&announced, &named)?;
    drop(project_lock);
    let resumed = post_command(
        &project,
        r#"{"schema_version":"1.0","command_id":"00000000-0000-4000-8000-000000000001","idempotency_key":"k-resume","kind":"ResumeRun","run_id":"R","expected_revision":1,"payload":{"reason":"test"}}"#,
    )?;
    assert!(resumed.contains(" 202 "), "{resumed}");
    pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |shown| {
        shown.contains("run.resumed")
    })?;
    // Ctrl+C, the second choice (暂停), Enter: sent to the new host.
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("暂停", from, WAIT)?;
    s.pty.send(b"\x1b[B")?;
    std::thread::sleep(Duration::from_millis(100));
    s.pty.send(b"\r")?;
    s.pty
        .wait_for("PauseRun 已受理", from, Duration::from_secs(20))?;
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM commands WHERE kind = 'PauseRun'",
        )?,
        "1"
    );
    assert_eq!(s.detach()?, Some(0));
    runtime.block_on(second.shutdown());
    Ok(())
}

/// FL69-R-100 (DC-FLAKE69-HOST H6, the review's Q1; REQ-005 behaviour 3): the screen CI kept (`暂不可用：GONE the host
/// is stopping; retry with the next host`, `run.resumed` never drawn), with the product's TUI and a real next host. The
/// first host's last answer to the window's inputs page is 503 GONE, given by a stand-in on its socket path that took
/// the request; from before that answer on the next host serves the path (another token, `host.json` names it). Before
/// the fix the reader's next request (200 ms later, with the old token) reached the next host: 403, the reader ended.
/// The TUI goes on with its run: the window is read again from the next host, the run's next event is drawn, received
/// from it, and its pause is accepted there.
#[cfg(debug_assertions)]
#[test]
fn an_attached_tui_whose_window_page_is_answered_503_goes_on_with_its_run_through_the_next_host()
-> R {
    use std::io::{Read as _, Write as _};
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let config = || {
        let mut config = hoh_app::host::HostConfig::new(&project);
        config.port = 0;
        config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: WAIT,
        });
        config
    };
    let first = runtime.block_on(hoh_app::host::Host::start(config()))?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, resume_state, created_at) VALUES \
           ('R', :p, 'PAUSED', 'AUTO', 1, 'CREATED', '2026-11-07T00:00:00Z');",
    )?;
    // The reader is held before it reads its window (debug builds only); the TUI is attached meanwhile.
    let hold = home.join("hold");
    std::fs::create_dir_all(&hold)?;
    std::fs::write(hold.join("tx-snapshot"), b"1")?;
    let reached = hold.join("tx-snapshot.reached");
    let hold_s = hold.display().to_string();
    let pty = Pty::new(30, 100)?;
    let baseline = pty.stty()?;
    let child = spawn_in(
        &pty,
        &project,
        &home,
        &["attach", "R"],
        &[("HOH_DEBUG_HOLD_DIR", &hold_s)],
    )?;
    let mut s = Session {
        child,
        pty,
        baseline,
    };
    let end = std::time::Instant::now() + WAIT;
    while !reached.exists() {
        if std::time::Instant::now() > end {
            return Err("the reader never reached its window".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // The first host stops; no client of the project starts a host of its own meanwhile.
    runtime.block_on(first.shutdown());
    let project_lock = std::fs::File::open(&project)?;
    rustix::fs::flock(
        &project_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    // A stand-in takes the first host's socket path: it answers the window's event pages (nothing in them, the
    // watermark echoed) and holds the inputs page until told, then answers it 503 GONE and leaves.
    let path = project.join(".hoh/host.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    let (asked_tx, asked) = std::sync::mpsc::channel::<String>();
    let (go, go_rx) = std::sync::mpsc::channel::<()>();
    let stand_in = std::thread::spawn(move || -> Vec<String> {
        let mut seen = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while !buf.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                buf.push(byte[0]);
            }
            let line = String::from_utf8_lossy(&buf)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            seen.push(line.clone());
            if line.contains("/inputs?") {
                let _ = asked_tx.send(line);
                let _ = go_rx.recv();
                let body = r#"{"code":"GONE","message":"the host is stopping; retry with the next host","retryable":true,"current_revision":null}"#;
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
                break;
            }
            let h = line
                .split("watermark=")
                .nth(1)
                .and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next())
                .unwrap_or("0")
                .to_owned();
            let body = format!(r#"{{"items":[],"watermark":{h},"next_cursor":null}}"#);
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
        seen
    });
    std::fs::remove_file(hold.join("tx-snapshot"))?;
    asked
        .recv_timeout(WAIT)
        .map_err(|_| "the window's inputs page was never asked")?;
    // The next host serves the socket path from now on (another token; `host.json` names it): the stand-in's
    // listener is the unlinked inode, the path is the next host's.
    let second = runtime.block_on(start_when_free(config()))?;
    // The first host's last answer: 503 GONE.
    go.send(())?;
    let seen = stand_in.join().map_err(|_| "stand-in")?;
    drop(project_lock);
    let resumed = post_command(
        &project,
        r#"{"schema_version":"1.0","command_id":"00000000-0000-4000-8000-000000000001","idempotency_key":"k-resume","kind":"ResumeRun","run_id":"R","expected_revision":1,"payload":{"reason":"test"}}"#,
    )?;
    assert!(resumed.contains(" 202 "), "{resumed}");
    let shown = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |shown| {
        shown.contains("run.resumed")
    })
    .map_err(|why| format!("{why}; the stand-in took {seen:?}"))?;
    println!("R-100 the stand-in took {seen:#?}; the screen:\n{shown}");
    assert!(
        seen.last()
            .is_some_and(|line| line.starts_with("GET /v1/runs/R/inputs?")),
        "the inputs page is the stand-in's last request, answered 503: {seen:?}"
    );
    assert!(
        seen.iter()
            .all(|line| line.starts_with("GET /v1/runs/R/events?")
                || line.starts_with("GET /v1/runs/R/inputs?")),
        "only the window's pages were asked of the stopping host: {seen:?}"
    );
    // Ctrl+C, the second choice (暂停), Enter: sent to the next host.
    let from = s.pty.output().len();
    s.pty.send(b"\x03")?;
    s.pty.wait_for("暂停", from, WAIT)?;
    s.pty.send(b"\x1b[B")?;
    std::thread::sleep(Duration::from_millis(100));
    s.pty.send(b"\r")?;
    s.pty
        .wait_for("PauseRun 已受理", from, Duration::from_secs(20))?;
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM commands WHERE kind = 'PauseRun'",
        )?,
        "1"
    );
    assert_eq!(s.detach()?, Some(0));
    runtime.block_on(second.shutdown());
    Ok(())
}

/// FL69-R-103 (DC-FLAKE69-HOST H5; M4-T05 S5a-2): the screen is stale already (its stream ended when the host
/// stopped) when the connection is refused: the reconnect guidance (`host 认证失效` in the status line, the note
/// naming 重新连接) is drawn at once, though no event came. Before the fix the change of the connection's state did
/// not mark the screen for redraw, and the screen kept `host 已连接`. A stand-in on the stopped host's socket path
/// answers 403 FORBIDDEN to every request (`host.json` names it with the first host's token): the reader's look for
/// the host again is refused by its health check (before the fix, by the reopen with the old token).
#[test]
fn an_attached_tui_on_a_stale_screen_draws_the_reconnect_guidance_once_its_connection_is_refused()
-> R {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (project_owner, home) = Project::with_home()?;
    let project = project_owner.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let config = || {
        let mut config = hoh_app::host::HostConfig::new(&project);
        config.port = 0;
        config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: WAIT,
        });
        config
    };
    let first = runtime.block_on(hoh_app::host::Host::start(config()))?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, resume_state, created_at) VALUES \
           ('R', :p, 'PAUSED', 'AUTO', 1, 'CREATED', '2026-11-07T00:00:00Z');",
    )?;
    let s = open_attach(&project, &home)?;
    let resumed = post_command(
        &project,
        r#"{"schema_version":"1.0","command_id":"00000000-0000-4000-8000-000000000001","idempotency_key":"k-resume","kind":"ResumeRun","run_id":"R","expected_revision":1,"payload":{"reason":"test"}}"#,
    )?;
    assert!(resumed.contains(" 202 "), "{resumed}");
    pty::screen_until(&s.pty, 30, 100, WAIT, |shown| shown.contains("run.resumed"))?;
    // The project is this test's as long as a client starting a host would hold it: the TUI starts none.
    let project_lock = std::fs::File::open(&project)?;
    rustix::fs::flock(
        &project_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    let named = std::fs::read_to_string(project.join(".hoh/host.json"))?;
    // The host stops: its stream ends (the screen goes stale) and its files go.
    runtime.block_on(first.shutdown());
    // A stand-in takes its socket path at once and answers 403 FORBIDDEN to every request: from now on it is the
    // host `host.json` names, with the first host's token.
    let listener = std::os::unix::net::UnixListener::bind(project.join(".hoh/host.sock"))?;
    listener.set_nonblocking(true)?;
    let (refused_tx, refused) = std::sync::mpsc::channel::<String>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_in = stop.clone();
    let stand_in = std::thread::spawn(move || {
        while !stop_in.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(WAIT));
                    let mut buf = Vec::new();
                    let mut byte = [0u8; 1];
                    while !buf.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 {
                            break;
                        }
                        buf.push(byte[0]);
                    }
                    let line = String::from_utf8_lossy(&buf)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    let _ = refused_tx.send(line);
                    let body = r#"{"code":"FORBIDDEN","message":"missing or wrong X-HoH-Token","retryable":false,"current_revision":null}"#;
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    std::fs::write(project.join(".hoh/host.json"), &named)?;
    // The screen is stale already: the stream ended.
    pty::screen_until(&s.pty, 30, 100, WAIT, |shown| shown.contains("stale"))?;
    // The refusal: the stand-in's first answer (the health check of the look for the host again; before the fix
    // the reopen with the old token).
    let line = refused
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "nothing was asked of the stand-in")?;
    println!("R-103 the stand-in's first request: {line}");
    pty::screen_until(&s.pty, 30, 100, Duration::from_secs(15), |shown| {
        shown.contains("认证失效")
    })
    .map_err(|why| format!("{why}; the stand-in was asked {line}"))?;
    let shown = pty::screen(&s.pty.output(), 30, 100)?;
    println!("R-103 the screen:\n{shown}");
    assert!(shown.contains("重新连接"), "{shown}");
    stop.store(true, Ordering::SeqCst);
    let _ = stand_in.join();
    drop(project_lock);
    assert_eq!(s.detach()?, Some(0));
    Ok(())
}

/// TEST-001-01's runs, their ids as a host gives them (UUIDs): A PAUSED at revision 7, B COMPLETED; neither has a
/// specification or a Commander binding, so nothing wakes for them.
const RUN_A: &str = "a1f04c7e-2b9d-4e63-8c5a-7d2e9b13f046";
const RUN_B: &str = "b7c2e815-6d4f-4a90-9e3b-15f8a0c4d272";

/// The rows of the commands, runs, tasks and input_queue tables.
const COUNTS: &str = "SELECT (SELECT count(*) FROM commands) || ' ' || (SELECT count(*) FROM runs) || ' ' || \
    (SELECT count(*) FROM tasks) || ' ' || (SELECT count(*) FROM input_queue)";

#[test]
fn test_001_01_the_workspace_shows_the_runs_and_a_sigterm_changes_nothing() -> R {
    // AC-001-01: the project's store holds run A PAUSED at revision 7 and run B COMPLETED; its host runs (in this
    // process, its runner the world's scripted Team: nothing wakes, it takes no work). `hoh` in a 120x40 PTY
    // (TERM=xterm-256color): once the top bar is drawn (within 10 s), 5 s idle, `draft` typed without Enter, 2 s idle,
    // SIGTERM.
    let name = "hoh-tui-runs";
    let world = world::World::named(name)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(world.init_store())?;
    world.exec(&format!(
        "INSERT INTO runs(run_id, project_id, state, mode, revision, resume_state, created_at) VALUES
           ('{RUN_A}', :p, 'PAUSED', 'AUTO', 7, 'RUNNING', '2026-11-15T00:00:01Z'),
           ('{RUN_B}', :p, 'COMPLETED', 'AUTO', 3, NULL, '2026-11-15T00:00:00Z');"
    ))?;
    let team = world::Team::new(|_| Vec::new());
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    let outcome = (|| -> R {
        // Host readiness precedes the runner's first checkpoint, which brings even PAUSED runs up to the project's
        // team revision. Observe that commit before the baseline: only the TUI and SIGTERM must leave it unchanged.
        let current_revision = world.query(&format!(
            "SELECT max(revision) FROM team_revisions WHERE project_id = '{}' AND state = 'APPLIED'",
            host.project_id
        ))?;
        world.wait(
            &format!("SELECT config_revision FROM runs WHERE run_id = '{RUN_A}'"),
            &current_revision,
            WAIT,
        )?;
        let counts = world.query(COUNTS)?;
        let runs = world.rows("SELECT * FROM runs ORDER BY run_id")?;
        let seq: i64 = world
            .query("SELECT coalesce(max(seq), 0) FROM events")?
            .parse()?;
        let info: serde_json::Value =
            serde_json::from_slice(&std::fs::read(world.project().join(".hoh/host.json"))?)?;
        let host_pid = u32::try_from(info["pid"].as_u64().ok_or("no host pid")?)?;
        let (rows, cols) = (40, 120);
        let mut pty = Pty::new(rows, cols)?;
        let stty = pty.stty()?;
        let mut hoh = world.hoh_pty(&pty, &[])?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines()
                .next()
                .is_some_and(|top| top.contains(name) && top.contains("host 已连接"))
        })?;
        std::thread::sleep(Duration::from_secs(5));
        pty.send(b"draft")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().nth(usize::from(rows) - 2) == Some("> draft")
        })?;
        std::thread::sleep(Duration::from_secs(2));
        // The screen before SIGTERM: everything written so far read first.
        pty.drained(WAIT)?;
        let screen = pty::snapshot(&pty.output(), rows, cols)?;
        signal(&hoh, Signal::TERM)?;
        let status = exit_within(&mut hoh, WAIT)?;
        pty.drained(WAIT)?;
        let out = pty.output();
        // Exit 143.
        assert_eq!(status.code(), Some(143), "{screen}");
        // The screen before SIGTERM shows the project's name (its top bar) and run A by its short id, PAUSED.
        let top = screen.lines().next().unwrap_or_default();
        assert!(top.contains(&format!(" {name} ")), "{screen}");
        let short = &RUN_A[..8];
        assert!(
            screen
                .lines()
                .any(|l| l.starts_with(short) && l.contains("PAUSED")),
            "no line of run A ({short}, PAUSED):\n{screen}"
        );
        // After the last ESC[?1049h come ESC[?1049l and ESC[?25h.
        let entered = out
            .windows(ENTER_ALT.len())
            .rposition(|w| w == ENTER_ALT)
            .ok_or("the alternate screen was never entered")?;
        assert!(
            find(&out, LEAVE_ALT, entered).is_some(),
            "the alternate screen was not left"
        );
        assert!(
            find(&out, SHOW_CURSOR, entered).is_some(),
            "the cursor was not shown again"
        );
        // `stty -g` byte for byte as before.
        assert_eq!(pty.stty()?, stty, "terminal attributes");
        // The host is the one this process runs (its pid is ours, so a look at that pid proves nothing: M2T13R-355); that
        // it lives on is its answer to the next request, and no other host was started.
        assert_eq!(host_pid, std::process::id());
        let (served, _) = runtime.block_on(world::exchange(&host, "GET", "/v1/runs", None))?;
        assert_eq!(served, 200);
        assert!(world.hosts()?.is_empty(), "{:?}", world.hosts());
        // Nothing written: the four tables' rows as before, the runs as they were (A PAUSED at 7, B COMPLETED), and
        // no run or task transition among the events of the time.
        assert_eq!(
            world.query(COUNTS)?,
            counts,
            "commands runs tasks input_queue"
        );
        assert_eq!(world.rows("SELECT * FROM runs ORDER BY run_id")?, runs);
        assert_eq!(
            world.query(&format!(
                "SELECT state || ' ' || revision FROM runs WHERE run_id = '{RUN_A}'"
            ))?,
            "PAUSED 7"
        );
        assert_eq!(
            world.query(&format!("SELECT state FROM runs WHERE run_id = '{RUN_B}'"))?,
            "COMPLETED"
        );
        let moved = world.rows(&format!(
            "SELECT seq, kind FROM events WHERE seq > {seq} AND (kind LIKE 'run.%' OR kind LIKE 'task.%')"
        ))?;
        assert!(moved.is_empty(), "{moved:?}");
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome?;
    assert!(
        team.turns().is_empty() && team.refused().is_empty(),
        "{team:?}"
    );
    Ok(())
}

#[test]
fn test_001_02_enter_starts_one_run_and_a_detach_sends_nothing_more() -> R {
    // AC-001-02: an empty Git repository with no configuration file (docs/adr/ADR-031.md, implementation record S4: its
    // effective default_mode is the built-in AUTO; a file would make the host write a ConfigureTeam of its own), its host
    // running (in this process, its runner the world's scripted Team). `hoh` in a 100x30 PTY: `hello` and Enter, then
    // Ctrl+C on the empty editor and 脱离; `hoh` again: Ctrl+R and `hel`, then it leaves. The new run's state is not
    // the AC's (CREATED, or BLOCKED for no specification once StartRun adopts one, decision 1).
    let world = world::World::named("hoh-tui-enter")?;
    world.unconfigure()?;
    world.git(&["init", "-q"])?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let team = world::Team::new(|_| Vec::new());
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    let outcome = (|| -> R {
        assert!(!world.project().join(".hoh/config.toml").exists());
        assert_eq!(
            world.git(&["rev-parse", "--is-inside-work-tree"])?,
            "true\n"
        );
        assert_eq!(world.query("SELECT count(*) FROM runs")?, "0");
        let commands =
            || world.rows("SELECT kind, run_id, payload_json FROM commands ORDER BY rowid");
        let (rows, cols) = (30, 100);
        let editor = usize::from(rows) - 2;
        let top_shows_auto = |s: &str| {
            s.lines()
                .next()
                .is_some_and(|top| top.contains("模式 AUTO"))
        };
        // First session: the top bar shows AUTO; no command before Enter.
        let mut pty = Pty::new(rows, cols)?;
        let mut hoh = world.hoh_pty(&pty, &[])?;
        pty::screen_until(&pty, rows, cols, WAIT, top_shows_auto)?;
        let before = commands()?;
        assert!(before.is_empty(), "a command before Enter: {before:?}");
        pty.send(b"hello")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().nth(editor) == Some("> hello")
        })?;
        pty.send(b"\r")?;
        // One StartRun, which the Workspace attaches (its status bar counts the run's events).
        world.wait("SELECT count(*) FROM commands", "1", WAIT)?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines()
                .last()
                .is_some_and(|status| status.contains("事件"))
        })?;
        let sent = commands()?;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["kind"], "StartRun");
        let payload: serde_json::Value =
            serde_json::from_str(sent[0]["payload_json"].as_str().ok_or("no payload")?)?;
        assert_eq!(
            payload["goal"].as_str().map(str::as_bytes),
            Some(&b"hello"[..]),
            "{payload}"
        );
        assert_eq!(payload["mode"], "AUTO", "{payload}");
        assert_eq!(payload["interactive"], true, "{payload}");
        let run = sent[0]["run_id"].as_str().ok_or("no run_id")?.to_owned();
        // Ctrl+C on the empty editor, 脱离 chosen: exit 0, the run not cancelled, no command more.
        pty.send(b"\x03")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("> 脱离"))?;
        pty.send(b"\r")?;
        let first = exit_within(&mut hoh, WAIT)?;
        assert_eq!(first.code(), Some(0));
        let state = world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?;
        assert!(
            !["CANCEL_REQUESTED", "CANCELLED"].contains(&state.as_str()),
            "{state}"
        );
        assert_eq!(commands()?, sent, "a command after the detach");
        drop(hoh);
        drop(pty);
        // Second session: Ctrl+R and `hel` give `hello` in the editor; nothing sent; it leaves.
        let mut pty = Pty::new(rows, cols)?;
        let mut hoh = world.hoh_pty(&pty, &[])?;
        pty::screen_until(&pty, rows, cols, WAIT, top_shows_auto)?;
        pty.send(b"\x12")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines()
                .last()
                .is_some_and(|status| status.contains("反向搜索"))
        })?;
        pty.send(b"hel")?;
        let found = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines()
                .last()
                .is_some_and(|status| status.contains("反向搜索：hel "))
        })?;
        assert_eq!(found.lines().nth(editor), Some("> hello"), "{found}");
        assert_eq!(commands()?, sent, "a command from the search");
        // Ctrl+C ends the search (the editor back to its empty draft), Ctrl+C again opens the choice, 脱离.
        pty.send(b"\x03")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().nth(editor) == Some(">")
        })?;
        pty.send(b"\x03")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("> 脱离"))?;
        pty.send(b"\r")?;
        assert_eq!(exit_within(&mut hoh, WAIT)?.code(), Some(0));
        assert_eq!(commands()?, sent, "commands at the second session's end");
        assert_eq!(
            std::fs::read_to_string(world.project().join(".hoh/input-history.jsonl"))?,
            "{\"text\":\"hello\"}\n"
        );
        let state = world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?;
        assert!(
            !["CANCEL_REQUESTED", "CANCELLED"].contains(&state.as_str()),
            "{state}"
        );
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome?;
    assert!(team.refused().is_empty(), "{team:?}");
    Ok(())
}

/// The non-supervision attempts of `run` per task (every work and verification task, excluding Commander supervision
/// trigger turns `t.role = 'commander'`, which run on independent supervision events such as `supervisor.retrigger`
/// or `iteration.completed`) and the fake Developer's starts so far.
fn work_done(world: &world::World, run: &str) -> R<(Vec<serde_json::Value>, usize)> {
    Ok((
        world.rows(&format!(
            "SELECT t.task_id, count(*) AS attempts FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{run}' AND t.role != 'commander' GROUP BY t.task_id ORDER BY t.task_id"
        ))?,
        world.log("calls.jsonl")?.len(),
    ))
}

#[test]
fn test_005_01_a_detached_run_survives_the_hangup_and_attach_sees_what_happened() -> R {
    // AC-005-01: a committed Git project with its specification, no host, HOME and XDG_RUNTIME_DIR of its own; the fake
    // CLIs on its PATH: the pinned Commander (codex) plans a developer task and moves the run to RUNNING, the Developer
    // (claude) works 20 s per attempt and logs each start, QA reports FAIL each round so the work comes back (a budget
    // of 20 iterations). bash in a PTY runs `hoh -p '完成fixture目标' --detach --output json`; the terminal is then hung
    // up (SIGHUP to its foreground process group, its master closed); 60 s later a new PTY attaches the run while one
    // of its developer attempts is in flight, and detaches within it.
    let world = world::World::new()?;
    world.configure(&world::TEAM, "[budget]\nmax_iterations = 20\n")?;
    world.commit_project(&world::fixture_spec())?;
    world.developer(&world::Developer {
        seconds: 20.0,
        ..world::Developer::default()
    })?;
    world.verifier(
        "qa",
        &world::Verifier {
            report: "FAIL".to_owned(),
            checks: vec![world::fixture_spec()[0].criteria[0].check_id()],
            ..world::Verifier::default()
        },
    )?;
    world.register()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(world.init_store())?;
    world.seed_spec()?;
    assert!(world.hosts()?.is_empty(), "a host before the detach");
    // bash in a PTY runs the detach between two markers its own arithmetic makes (so its echo of the line is neither).
    let mut pty = Pty::new(30, 120)?;
    let mut shell = world.spawn_pty(
        &pty,
        std::ffi::OsStr::new("bash"),
        &["--noprofile", "--norc"],
        true,
    )?;
    let shell_pid = shell.0.id();
    let (shell_sid, _) = world::session_and_tty(shell_pid)?;
    let from = pty.output().len();
    pty.send(
        "echo \"B$((6*7))X\"; s=$EPOCHREALTIME; hoh -p '完成fixture目标' --detach --output json; \
         echo \"E$((6*7))X $? $s $EPOCHREALTIME\"\n"
            .as_bytes(),
    )?;
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let (shown, ended) = loop {
        let out = String::from_utf8_lossy(&pty.output()[from..]).into_owned();
        if let Some(at) = out.find("E42X ")
            && let Some(len) = out[at..].find("\r\n")
        {
            break (out.clone(), out[at + 5..at + len].to_owned());
        }
        if std::time::Instant::now() > end {
            return Err(format!("the detach did not end: {out:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let start = shown.find("B42X\r\n").ok_or("no start marker")? + "B42X\r\n".len();
    let stdout = &shown[start..shown.find("E42X ").ok_or("no end marker")?];
    let fields: Vec<&str> = ended.split(' ').collect();
    let (code, began, finished): (i32, f64, f64) =
        (fields[0].parse()?, fields[1].parse()?, fields[2].parse()?);
    // Exit 0 within 10 s; stdout exactly one JSON object with run_id, command_id, revision and status ACCEPTED.
    assert_eq!(code, 0, "{stdout:?}");
    assert!(finished - began <= 10.0, "{} s", finished - began);
    let accepted: serde_json::Value = serde_json::from_str(stdout.trim())?;
    assert!(accepted.is_object(), "{stdout:?}");
    for key in ["run_id", "command_id", "revision"] {
        assert!(accepted.get(key).is_some(), "{key}: {accepted}");
    }
    assert_eq!(accepted["status"], "ACCEPTED", "{accepted}");
    let run = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    // The host it started: its pid, session and terminal, and the events' latest seq S0.
    let info: serde_json::Value =
        serde_json::from_slice(&std::fs::read(world.project().join(".hoh/host.json"))?)?;
    let host = u32::try_from(info["pid"].as_u64().ok_or("no host pid")?)?;
    let host_start = hoh_agents::identity::start_id(host)?.ok_or("the host is gone")?;
    let s0: i64 = world.query("SELECT max(seq) FROM events")?.parse()?;
    // SIGHUP to the terminal's foreground process group, then its master closed.
    let foreground = i32::try_from(pty.foreground()?)?;
    rustix::process::kill_process_group(
        rustix::process::Pid::from_raw(foreground).ok_or("no group")?,
        Signal::HUP,
    )?;
    pty.hang_up()?;
    let _ = exit_within(&mut shell, WAIT);
    std::thread::sleep(Duration::from_secs(60));
    // The host lives on: no terminal (`ps` shows `?`), a session not the shell's; the run went on (seq past S0).
    assert!(
        !hoh_agents::identity::ended(host, Some(&host_start))?,
        "the host is gone"
    );
    let ps = std::process::Command::new("ps")
        .args(["-o", "tty=", "-p", &host.to_string()])
        .output()?;
    assert_eq!(String::from_utf8(ps.stdout)?.trim(), "?");
    let (host_sid, _) = world::session_and_tty(host)?;
    assert_ne!(host_sid, shell_sid);
    let latest: i64 = world.query("SELECT max(seq) FROM events")?.parse()?;
    assert!(latest > s0, "{latest} <= {s0}");
    // A developer attempt that has just started: attach and detach within its 20 s.
    let (_, calls) = work_done(&world, &run)?;
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while work_done(&world, &run)?.1 == calls {
        if std::time::Instant::now() > end {
            return Err("no developer attempt started within 60 s".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let working_rows = world.rows(&format!(
        "SELECT a.attempt_id, a.task_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = '{run}' \
         AND t.role = 'developer' AND a.state = 'RUNNING'"
    ))?;
    assert_eq!(
        working_rows.len(),
        1,
        "expected one developer attempt in flight: {working_rows:?}"
    );
    let working = working_rows[0]["attempt_id"]
        .as_str()
        .ok_or("no working attempt_id")?
        .to_owned();
    let working_task = working_rows[0]["task_id"]
        .as_str()
        .ok_or("no working task_id")?
        .to_owned();
    let before = work_done(&world, &run)?;
    assert!(
        before.0.iter().any(|row| row["task_id"] == working_task),
        "working task {working_task} missing from work_done: {before:?}"
    );
    let watermark: i64 = world
        .query(&format!(
            "SELECT max(seq) FROM events WHERE run_id = '{run}'"
        ))?
        .parse()?;
    let (rows, cols) = (30, 120);
    let mut apty = Pty::new(rows, cols)?;
    let transport = world.root().join("attach-received-seqs");
    let mut attach = world.spawn_pty_with(
        &apty,
        std::ffi::OsStr::new(world::HOH),
        &["attach", &run],
        true,
        &[("HOH_DEBUG_TUI_TRANSPORT", transport.as_os_str())],
    )?;
    let counted = |s: &str| -> Option<(i64, i64)> {
        let status = s.lines().last()?;
        let rest = status.split("事件 ").nth(1)?;
        let (n, rest) = rest.split_once(" · #")?;
        let s = rest.split(' ').next()?;
        Some((n.parse().ok()?, s.parse().ok()?))
    };
    let of_run = |range: &str| -> R<Vec<i64>> {
        let listed = world.query(&format!(
            "SELECT group_concat(seq, ' ') FROM (SELECT seq FROM events WHERE run_id = '{run}' {range} ORDER BY seq)"
        ))?;
        Ok(listed
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?)
    };
    let after_s0 = of_run(&format!("AND seq > {s0} AND seq <= {watermark}"))?;
    assert!(
        !after_s0.is_empty(),
        "no event of the run in (S0, watermark]"
    );

    let screen = pty::screen_until(&apty, rows, cols, Duration::from_secs(15), |s| {
        counted(s).is_some_and(|(_, seq)| seq >= watermark)
            && s.contains("已载入事件")
            && s.contains("已跟到")
    })?;
    let (n, s) = counted(&screen).ok_or("no count")?;
    assert!(
        s >= watermark && watermark > s0,
        "S {s}, watermark {watermark}, S0 {s0}"
    );
    let read = || -> R<(Vec<i64>, Vec<i64>, i64)> {
        let data = std::fs::read_to_string(&transport)?;
        let seqs = |prefix: &str| {
            data.lines()
                .filter_map(|s| s.strip_prefix(prefix))
                .map(str::parse::<i64>)
                .collect::<Result<Vec<_>, _>>()
        };
        let h = data
            .lines()
            .find_map(|s| s.strip_prefix(&format!("GET /v1/events?run_id={run}&after=")))
            .ok_or("no Run stream")?
            .parse()?;
        Ok((seqs("paged ")?, seqs("sse ")?, h))
    };
    let (tail, live, h) = read()?;
    assert_eq!(
        usize::try_from(n)?,
        tail.iter().chain(&live).filter(|q| **q <= s).count(),
        "{screen}"
    );
    let end = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        let (paged, sse, _) = read()?;
        let missing = after_s0
            .iter()
            .filter(|q| !paged.contains(q) && !sse.contains(q))
            .collect::<Vec<_>>();
        if missing.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "unreachable in (S0 {s0}, {watermark}]: {missing:?}"
        );
        apty.send(b"\x1b[5~")?;
        std::thread::sleep(Duration::from_millis(100));
    }
    // Detach: Ctrl+C, 脱离.
    apty.send(b"\x03")?;
    pty::screen_until(&apty, rows, cols, WAIT, |s| s.contains("> 脱离"))?;
    apty.send(b"\r")?;
    assert_eq!(exit_within(&mut attach, WAIT)?.code(), Some(0));
    let (paged, sse, h0) = read()?;
    assert_eq!(h, h0);
    assert!(paged.iter().all(|q| *q <= h0));
    assert!(sse.iter().all(|q| *q > h0));
    assert!(sse.windows(2).all(|pair| pair[0] < pair[1]));
    let mut received = paged;
    received.extend(sse);
    received.sort_unstable();
    assert!(
        received.windows(2).all(|pair| pair[0] < pair[1]),
        "duplicates: {received:?}"
    );
    let all = of_run("")?;
    assert!(received.iter().all(|q| all.contains(q)));
    assert!(received.contains(&s));
    assert!(after_s0.iter().all(|q| received.contains(q)));
    // All within the same attempt, still in flight: no attempt row and no Developer start more or fewer.
    assert_eq!(
        world.query(&format!(
            "SELECT state FROM attempts WHERE attempt_id = '{working}'"
        ))?,
        "RUNNING",
        "the attempt ended during the attach"
    );
    assert_eq!(work_done(&world, &run)?, before);
    Ok(())
}

#[test]
fn test_005_01_attach_allows_independent_commander_trigger_while_developer_work_stays_unchanged()
-> R {
    // FLAKE-13 / AC-005-01: a Commander supervision trigger firing independently during the attach window adds a
    // `<run>/trigger/<seq>/turn/<n>` task/attempt; attach must still keep the Developer's working attempt RUNNING
    // with no Developer attempt row and no fake Developer start more or fewer.
    let world = world::World::new()?;
    world.configure(&world::TEAM, "[budget]\nmax_iterations = 20\n")?;
    world.commit_project(&world::fixture_spec())?;
    world.developer(&world::Developer {
        seconds: 20.0,
        ..world::Developer::default()
    })?;
    world.register()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(world.init_store())?;
    world.seed_spec()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome: R = (|| {
        let run = runtime.block_on(world::start_run(&host, "flake13", "完成fixture目标"))?;
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while world.log("calls.jsonl")?.is_empty() {
            if std::time::Instant::now() > end {
                return Err("no developer attempt started within 60 s".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let working_rows = world.rows(&format!(
            "SELECT a.attempt_id, a.task_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{run}' AND t.role = 'developer' AND a.state = 'RUNNING'"
        ))?;
        assert_eq!(
            working_rows.len(),
            1,
            "expected one developer attempt in flight: {working_rows:?}"
        );
        let working = working_rows[0]["attempt_id"]
            .as_str()
            .ok_or("no working attempt_id")?
            .to_owned();
        let working_task = working_rows[0]["task_id"]
            .as_str()
            .ok_or("no working task_id")?
            .to_owned();
        let before = work_done(&world, &run)?;
        assert!(
            before.0.iter().any(|row| row["task_id"] == working_task),
            "working task {working_task} missing from work_done: {before:?}"
        );
        let watermark: i64 = world
            .query(&format!(
                "SELECT max(seq) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        let (rows, cols) = (30, 120);
        let mut apty = Pty::new(rows, cols)?;
        let mut attach = world.hoh_pty(&apty, &["attach", &run])?;
        let counted = |s: &str| -> Option<(i64, i64)> {
            let status = s.lines().last()?;
            let rest = status.split("事件 ").nth(1)?;
            let (n, rest) = rest.split_once(" · #")?;
            let seq = rest.split(' ').next()?;
            Some((n.parse().ok()?, seq.parse().ok()?))
        };
        pty::screen_until(&apty, rows, cols, Duration::from_secs(15), |s| {
            counted(s).is_some_and(|(_, seq)| seq >= watermark)
        })?;
        // Force an independent Commander supervision trigger inside the attach window using the test world's own
        // HTTP command path (SendInput ASK targeting commander -> input.queued -> QUIET 2 s -> trigger/<seq>/turn/<n>).
        let mut sent = false;
        for attempt in 0..5 {
            let (_, snapshot) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{run}"),
                None,
            ))?;
            let command = serde_json::json!({
                "schema_version": "1.0",
                "command_id": format!("flake13-ask-{attempt}"),
                "idempotency_key": format!("flake13-ask-{attempt}"),
                "expected_revision": snapshot["revision"],
                "kind": "SendInput",
                "run_id": run,
                "payload": {
                    "text": "flake13 supervision wake",
                    "target_role": "commander",
                    "input_kind": "ASK"
                }
            });
            let (status, reply) = runtime.block_on(world::exchange(
                &host,
                "POST",
                "/v1/commands",
                Some(&command),
            ))?;
            if status == 202 {
                sent = true;
                break;
            }
            if status != 409 {
                return Err(format!("SendInput failed: {status} {reply}").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(sent, "SendInput to commander did not return 202");
        // Wait while still attached until the forced user_input Commander trigger turn has been created.
        let trigger_end = std::time::Instant::now() + Duration::from_secs(15);
        let forced_turns = loop {
            let count: i64 = world
                .query(&format!(
                    "SELECT count(*) FROM attempts a \
                     JOIN tasks t ON t.task_id = a.task_id \
                     JOIN supervisor_triggers st ON t.task_id LIKE st.trigger_id || '/turn/%' \
                     WHERE t.run_id = '{run}' AND t.role = 'commander' AND st.fingerprint LIKE 'user_input/%'"
                ))?
                .parse()?;
            if count >= 1 {
                break count;
            }
            if std::time::Instant::now() > trigger_end {
                return Err("forced Commander trigger turn did not start during attach".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(
            forced_turns >= 1,
            "expected the forced user_input Commander trigger turn during attach: {forced_turns}"
        );
        // Detach: Ctrl+C, 脱离.
        apty.send(b"\x03")?;
        pty::screen_until(&apty, rows, cols, WAIT, |s| s.contains("> 脱离"))?;
        apty.send(b"\r")?;
        assert_eq!(exit_within(&mut attach, WAIT)?.code(), Some(0));
        assert_eq!(
            world.query(&format!(
                "SELECT state FROM attempts WHERE attempt_id = '{working}'"
            ))?,
            "RUNNING",
            "the developer attempt ended during the attach"
        );
        assert_eq!(work_done(&world, &run)?, before);
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

#[test]
fn test_047_02_tui_diff_and_restore_default() -> R {
    let world = world::World::named("m3t03-settings")?;
    world.register()?;
    world.commit_project(&world::fixture_spec())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(world.init_store())?;
    let spec = world.seed_spec()?;
    let project = world.project();
    let file = project.join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(file.parent().ok_or("parent")?)?;
    std::fs::write(&file, "CUSTOM SETTINGS CONTRACT\n")?;
    // M3QA-020: observe what the installed product actually uses (the installed `hoh` binary carrying the embedded
    // builtin resources, its embedded resource bundle pin, and the user's global config directory), rather than the
    // checkout's source `resources/prompts` tree that the embedded binary never touches.
    let installed_bin = Path::new(world::HOH);
    let (bin_sha_before, bin_len_before) = hoh_core::objects::hash_file(installed_bin)?;
    let bundle_before = hoh_core::resource_bundle::Bundle::current();
    let bundle_version_before = bundle_before.version();
    let builtin_text = bundle_before
        .files()
        .get("resources/prompts/developer.md")
        .ok_or("missing embedded builtin resources/prompts/developer.md")?
        .clone();
    let builtin_dev_sha: String = {
        use sha2::{Digest as _, Sha256};
        Sha256::digest(builtin_text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let global_config = world.home().join(".config");
    let global_before = if global_config.exists() {
        Some(tree(&global_config)?)
    } else {
        None
    };
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let mut pty = Pty::new(40, 120)?;
        let mut child = world.hoh_pty(&pty, &[])?;
        pty::screen_until(&pty, 40, 120, WAIT, |s| s.contains("host 已连接"))?;
        let first_builtin_line = builtin_text
            .lines()
            .next()
            .ok_or("empty builtin developer.md")?;
        pty.send(b"/settings developer\r")?;
        let shown = pty::screen_until(&pty, 40, 120, WAIT, |s| s.contains("--- builtin"))?;
        assert!(shown.contains("+++ project"), "{shown}");
        assert!(shown.contains("@@ -1,"), "{shown}");
        assert!(
            shown
                .lines()
                .any(|line| line.contains(&format!("-{first_builtin_line}"))),
            "diff must show deleted builtin line '-{first_builtin_line}': {shown}"
        );
        // Scroll down through the deleted builtin contract lines to observe the added project override line.
        let deadline = std::time::Instant::now() + WAIT;
        let mut screen = shown;
        let scrolled = loop {
            let (next, _) = pty::scroll_step_checked(
                &mut pty,
                40,
                120,
                b"\x1b[6~",
                &screen,
                Duration::from_secs(5),
                &|| Ok(()),
            )?;
            screen = next;
            if screen
                .lines()
                .any(|line| line.contains("+CUSTOM SETTINGS CONTRACT"))
            {
                break screen;
            }
            if std::time::Instant::now() >= deadline {
                return Err(
                    format!("added override line not shown after scrolling:\n{screen}").into(),
                );
            }
        };
        assert!(
            scrolled.contains("+CUSTOM SETTINGS CONTRACT"),
            "diff must show added effective override text: {scrolled}"
        );
        pty.send(b"r")?;
        pty::screen_until(&pty, 40, 120, WAIT, |s| s.contains("已恢复默认"))?;
        assert!(!file.exists());
        assert_eq!(
            hoh_core::objects::hash_file(installed_bin)?,
            (bin_sha_before.clone(), bin_len_before),
            "installed hoh binary carrying embedded resources must be unchanged after restore"
        );
        assert_eq!(
            if global_config.exists() {
                Some(tree(&global_config)?)
            } else {
                None
            },
            global_before,
            "global config directory must be unchanged after project restore"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        let run = runtime.block_on(world::start_run(&host, "settings", "settings restore"))?;
        world.exec(&format!("UPDATE runs SET state = 'RUNNING' WHERE run_id = '{run}';
          INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate)
          VALUES ('T-settings', '{run}', '{spec}', 'READY', 1, 'developer', 0, 1, 1);"))?;
        world.wait("SELECT count(*) FROM attempts a JOIN prompt_revisions p ON p.revision_id = a.prompt_revision WHERE a.task_id = 'T-settings' AND p.layer = 'builtin'", "1", Duration::from_secs(45))?;
        assert_eq!(
            world.query("SELECT p.content_sha256 FROM attempts a JOIN prompt_revisions p ON p.revision_id = a.prompt_revision WHERE a.task_id = 'T-settings' AND p.layer = 'builtin'")?,
            builtin_dev_sha,
            "next Attempt must use the exact unchanged embedded builtin developer contract"
        );
        assert_eq!(
            world.query(
                "SELECT resource_bundle_version FROM attempts WHERE task_id = 'T-settings'"
            )?,
            bundle_version_before,
            "next Attempt must record the unchanged embedded resource bundle version"
        );
        assert_eq!(
            hoh_core::objects::hash_file(installed_bin)?,
            (bin_sha_before, bin_len_before),
            "installed hoh binary carrying embedded resources must be unchanged after next Attempt"
        );
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// FLAKE-31: hold the real store while the draw thread consumes a command and marker.
/// The holder releases on stdin EOF, including unwinding, and exits after at most four seconds
/// held: below the writer's five-second busy_timeout, so the product never takes its DB_BUSY
/// retry path, with room for a loaded runner to draw the marker (FLAKE31-R-001).
struct MarkerWriteLock(Option<std::process::Child>);

impl MarkerWriteLock {
    fn take(world: &world::World) -> R<Self> {
        use std::io::BufRead as _;
        let child = std::process::Command::new(world.tools().join("python3"))
            .args([
                "-c",
                "import select,sqlite3,sys\n\
                 c=sqlite3.connect(sys.argv[1], timeout=10, isolation_level=None)\n\
                 c.execute('BEGIN IMMEDIATE')\n\
                 print('held', flush=True)\n\
                 released=bool(select.select([sys.stdin], [], [], 4)[0])\n\
                 c.execute('ROLLBACK')\n\
                 c.close()\n\
                 sys.exit(0 if released else 1)\n",
            ])
            .arg(world.db())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let mut lock = Self(Some(child));
        let stdout = lock.0.as_mut().ok_or("lock holder")?.stdout.take();
        let mut line = String::new();
        std::io::BufReader::new(stdout.ok_or("lock stdout")?).read_line(&mut line)?;
        if line.trim() != "held" {
            let child = lock.0.take().ok_or("lock holder")?;
            let out = child.wait_with_output()?;
            return Err(format!(
                "FLAKE-31: write lock was not acquired: {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )
            .into());
        }
        Ok(lock)
    }

    fn release(mut self) -> R {
        let mut child = self.0.take().ok_or("lock holder")?;
        drop(child.stdin.take());
        let out = child.wait_with_output()?;
        assert!(
            out.status.success(),
            "FLAKE-31: write lock exceeded its four-second hold budget"
        );
        Ok(())
    }
}

impl Drop for MarkerWriteLock {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}

#[test]
fn test_007_01_slash_and_shift_tab_submit_one_setmode_shape() -> R {
    mode_switch_shape(false)
}

#[test]
fn test_007_01_mode_marker_precedes_store_commit() -> R {
    mode_switch_shape(true)
}

/// The marker only fences terminal input. Observe both committed facts in one store snapshot,
/// within the test's WAIT. An extra command is a failure, never a successful catch-up.
fn wait_setmode_effect(
    world: &world::World,
    run: &str,
    expected_count: usize,
    expected_mode: &str,
) -> R {
    let sql = format!(
        "SELECT (SELECT count(*) FROM commands WHERE kind = 'SetMode') AS command_count, \
         mode FROM runs WHERE run_id = '{run}'"
    );
    let end = std::time::Instant::now() + WAIT;
    loop {
        let facts = world.rows(&sql)?;
        let facts = facts.first().ok_or("SetMode run disappeared")?;
        let count = usize::try_from(facts["command_count"].as_u64().ok_or("SetMode count")?)?;
        let mode = facts["mode"].as_str().ok_or("SetMode mode")?;
        if count == expected_count && mode == expected_mode {
            return Ok(());
        }
        if count > expected_count || std::time::Instant::now() >= end {
            return Err(format!(
                "expected exactly {expected_count} SetMode commands and mode {expected_mode} \
                 within {WAIT:?}; got {count} and {mode}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// FLAKE-31 M1 killer: a real second SetMode must not satisfy the first command's wait,
/// even when it leaves the run in the expected mode. No agent is involved.
#[test]
fn test_007_01_mode_effect_wait_rejects_a_second_setmode() -> R {
    let world = world::World::named("mode-extra")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let run = runtime.block_on(world::start_run(&host, "start-extra", "mode"))?;
        for i in 0..2 {
            let revision: i64 = world.query("SELECT revision FROM runs")?.parse()?;
            let body = serde_json::json!({
                "schema_version":"1.0", "command_id":format!("extra-{i}"),
                "idempotency_key":format!("extra-{i}"), "expected_revision":revision,
                "kind":"SetMode", "run_id":run, "payload":{"mode":"PLAN"}
            });
            let (status, reply) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            assert_eq!(status, 202, "{reply}");
        }
        assert_eq!(
            world.query("SELECT count(*) FROM commands WHERE kind = 'SetMode'")?,
            "2"
        );
        assert_eq!(world.query("SELECT mode FROM runs")?, "PLAN");
        let err = wait_setmode_effect(&world, &run, 1, "PLAN")
            .expect_err("two stored SetMode commands must not satisfy an exact count of one");
        assert!(
            err.to_string().contains("expected exactly 1 SetMode"),
            "{err}"
        );
        // The exact count with another mode is no effect either (FLAKE31-R-002).
        let err = wait_setmode_effect(&world, &run, 2, "BUILD")
            .expect_err("two stored SetMode commands in mode PLAN must not satisfy mode BUILD");
        assert!(err.to_string().contains("got 2 and PLAN"), "{err}");
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

fn mode_switch_shape(hold_store: bool) -> R {
    use serde_json::json;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    for (name, cycle, initial, expected) in [
        ("mode-default", None, "AUTO", vec!["PLAN", "BUILD", "AUTO"]),
        (
            "mode-two",
            Some("[ui]\nmode_cycle = [\"PLAN\", \"AUTO\"]"),
            "PLAN",
            vec!["AUTO", "PLAN"],
        ),
    ] {
        let world = world::World::named(name)?;
        world.configure(&[], cycle.unwrap_or(""))?;
        let host = runtime.block_on(world.start_plain_host(None))?;
        let body = json!({"schema_version":"1.0", "command_id":"start-mode", "idempotency_key":"start-mode",
            "expected_revision":0, "kind":"StartRun", "run_id":null, "payload":{"goal":"mode", "mode":initial, "interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?;
        let (rows, cols) = (32, 150);
        let mut pty = Pty::new(rows, cols)?;
        let before = pty.stty()?;
        let mut child = world.hoh_pty(&pty, &["attach", run])?;
        let screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().next().is_some_and(|top| top.contains(run))
        })?;
        assert!(
            screen
                .lines()
                .next()
                .unwrap_or_default()
                .contains(&format!("模式 {initial}")),
            "{screen}"
        );
        for (i, want) in expected.iter().enumerate() {
            let lock = hold_store
                .then(|| MarkerWriteLock::take(&world))
                .transpose()?;
            pty.send(if cycle.is_none() && i == 0 {
                b"/plan\r"
            } else {
                b"\x1b[Z"
            })?;
            let marker = format!("sync{i}");
            pty.send(marker.as_bytes())?;
            let screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.lines().any(|line| line == format!("> {marker}"))
            })?;
            if let Some(lock) = lock {
                // Prove the forced window for every /plan and Shift+Tab: the marker is drawn,
                // but this command has not committed. Release before the writer's busy timeout.
                let count = world.query("SELECT count(*) FROM commands WHERE kind = 'SetMode'")?;
                lock.release()?;
                assert_eq!(
                    count,
                    i.to_string(),
                    "the hold missed the window:\n{screen}"
                );
            }
            wait_setmode_effect(&world, run, i + 1, want)
                .map_err(|e| format!("{e}; marker screen:\n{screen}"))?;
            let screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.lines()
                    .next()
                    .is_some_and(|top| top.contains(&format!("模式 {want}")))
            })?;
            if let Some(evidence) = std::env::var_os("HOH_EVIDENCE_DIR") {
                std::fs::write(
                    Path::new(&evidence).join(format!(
                        "test-007-01-{name}{}-{i}.txt",
                        if hold_store { "-held" } else { "" }
                    )),
                    screen.as_bytes(),
                )?;
            }
            pty.send(b"\x03")?;
        }
        if cycle.is_none() {
            let revision: i64 = world.query("SELECT revision FROM runs")?.parse()?;
            let body = json!({"schema_version":"1.0", "command_id":"http-plan", "idempotency_key":"http-plan",
                "expected_revision":revision, "kind":"SetMode", "run_id":run,"payload":{"mode":"PLAN"}});
            assert_eq!(
                runtime
                    .block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?
                    .0,
                202
            );
            pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.lines()
                    .next()
                    .is_some_and(|top| top.contains("模式 PLAN"))
            })?;
            let commands = world
                .rows("SELECT payload_json FROM commands WHERE kind = 'SetMode' ORDER BY rowid")?;
            assert_eq!(commands.len(), 4);
            assert_eq!(commands[0]["payload_json"], commands[3]["payload_json"]);
        }
        let transitions = world.rows("SELECT json_extract(payload_json,'$.from') AS from_mode, json_extract(payload_json,'$.to') AS to_mode FROM events WHERE kind = 'run.mode_changed' ORDER BY seq")?;
        let wanted = if cycle.is_none() {
            vec![
                ("AUTO", "PLAN"),
                ("PLAN", "BUILD"),
                ("BUILD", "AUTO"),
                ("AUTO", "PLAN"),
            ]
        } else {
            vec![("PLAN", "AUTO"), ("AUTO", "PLAN")]
        };
        assert_eq!(
            transitions,
            wanted
                .into_iter()
                .map(|(from, to)| json!({"from_mode":from,"to_mode":to}))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            world.query("SELECT count(*) FROM input_queue")?,
            "0",
            "mode commands never enter agent input"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        assert_eq!(pty.stty()?, before);
        runtime.block_on(host.shutdown());
    }
    Ok(())
}

#[test]
fn test_008_03_plan_question_is_shown_and_explicit_answer_restores_specifying() -> R {
    use serde_json::json;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let world = world::World::named("m3t04-question")?;
    world.configure(&[], "")?;
    world.commit_project(&[world::Requirement {
        id: "REQ-A".into(),
        title: "待规划需求".into(),
        criteria: Vec::new(),
    }])?;
    let team = world::Team::new(|turn| {
        if turn.state != "CREATED" {
            return Vec::new();
        }
        let mut steps = world::steps("CREATED", "SPECIFYING");
        let mut ask = world::ask("release-choice", "请选择发布方式");
        ask["choices"] = json!([
            {"choice_id":"first","label":"第一种方式"},
            {"choice_id":"second","label":"第二种方式"}]);
        steps.push(ask);
        steps
    });
    let host = runtime.block_on(world.team_host(team, None))?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let body = json!({"schema_version":"1.0", "command_id":"plan-question", "idempotency_key":"plan-question",
            "expected_revision":0, "kind":"StartRun", "run_id":null,
            "payload":{"goal":"规划发布", "mode":"PLAN", "interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?;
        world.staff(run)?;
        world.wait("SELECT count(*) FROM events WHERE kind='question.asked' AND json_extract(payload_json,'$.question')='请选择发布方式'", "1", WAIT)?;
        let mut pty = Pty::new(30, 120)?;
        let mut child = world.hoh_pty(&pty, &["attach", run])?;
        let shown = pty::screen_until(&pty, 30, 120, WAIT, |s| {
            s.contains("请选择发布方式") && s.contains("第二种方式")
        })?;
        assert!(shown.contains("第一种方式"), "{shown}");
        if let Some(evidence) = std::env::var_os("HOH_EVIDENCE_DIR") {
            std::fs::write(Path::new(&evidence).join("test-008-03-question.txt"), shown)?;
        }
        // The acceptance scenario explicitly requires a ten-second unanswered interval.
        std::thread::sleep(Duration::from_secs(10));
        assert_eq!(
            world.query("SELECT state||'/'||blocked_reason||'/'||resume_state FROM runs")?,
            "BLOCKED/NEED_DECISION/SPECIFYING"
        );
        assert_eq!(
            world.query("SELECT count(*) FROM events WHERE kind='question.answered'")?,
            "0"
        );
        let question = world.query("SELECT json_extract(payload_json,'$.question_id') FROM events WHERE kind='question.asked' ORDER BY seq DESC LIMIT 1")?;
        pty.send(b"\t\x1b[B\r")?;
        world.wait(
            "SELECT count(*) FROM events WHERE kind='question.answered'",
            "1",
            WAIT,
        )?;
        assert_eq!(world.query("SELECT state FROM runs")?, "SPECIFYING");
        let answers =
            world.rows("SELECT payload_json FROM events WHERE kind='question.answered'")?;
        let answer: serde_json::Value =
            serde_json::from_str(answers[0]["payload_json"].as_str().ok_or("payload")?)?;
        assert_eq!(answer["question_id"], question);
        assert_eq!(answer["choice_id"], "second");
        assert_eq!(
            world.query("SELECT count(*) FROM commands WHERE kind='AnswerQuestion'")?,
            "1"
        );
        assert_eq!(world.query("SELECT count(*) FROM events WHERE kind='decision.applied' AND json_extract(payload_json,'$.kind')='record_assumption'")?, "0");
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// AC-011-01. The Workspace starts with no role selected. Team then Focus lists every role of the same agent
/// (cto and developer are both claude) with the session getRun reports, and waits for an explicit choice.
/// Width below 100 is one pane, 100–159 is main plus one detail, and 160 or more is three columns only after
/// the user picks 分屏. The anchor is `event:<project_id>:<seq>:0` from the SSE event, not the directory name.
/// The focus picker shows each role's real `role_epoch` next to its session. Draft text and the block anchor
/// survive. Navigation posts nothing.
#[test]
fn test_011_01_focus_waits_for_an_explicit_role_and_layout_follows_width() -> R {
    use serde_json::json;
    use unicode_width::UnicodeWidthStr as _;
    let world = world::World::named("focus-layout")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-focus","idempotency_key":"start-focus",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"focus","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        world.staff(&run)?;
        // The developer said a text longer than any row: the main area and the developer's Focus both show it. The event
        // after it is the block the anchor stands on.
        let epoch: i64 = world
            .query(&format!(
                "SELECT role_epoch FROM role_bindings WHERE run_id = '{run}' AND role = 'developer'"
            ))?
            .parse()?;
        let project = world.query("SELECT project_id FROM projects")?;
        for (kind, payload) in [
            (
                hoh_core::kinds::ProducedEventKind::PublicMessage,
                json!({"text": long_text(), "speaker": "assistant", "role": "developer", "role_epoch": epoch,
                    "session_id": format!("world-{run}-developer")}),
            ),
            (
                hoh_core::kinds::ProducedEventKind::RunWaiting,
                json!({"next_retry_at": "2026-11-30T00:00:00Z", "waiting": []}),
            ),
        ] {
            runtime.block_on(host.store().commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: project.clone(),
                    event_id: format!("focus-layout-{kind:?}"),
                    run_id: Some(run.clone()),
                    kind,
                    payload,
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            }))?;
        }
        let (status, snapshot) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        assert_eq!(status, 200, "{snapshot}");
        let member = |role: &str| -> R<serde_json::Value> {
            snapshot["projection"]["team"]
                .as_array()
                .and_then(|team| team.iter().find(|m| m["role"] == role).cloned())
                .ok_or_else(|| format!("no {role}").into())
        };
        let cto = member("cto")?;
        let developer = member("developer")?;
        let cto_session = cto["session_id"].as_str().ok_or("cto session")?.to_owned();
        let developer_session = developer["session_id"]
            .as_str()
            .ok_or("developer session")?
            .to_owned();
        assert_ne!(cto_session, developer_session);
        assert_eq!(cto["agent"], "claude");
        assert_eq!(developer["agent"], "claude");
        let watermark = snapshot["watermark"].as_i64().ok_or("watermark")?;
        let directory = world
            .project()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("project name")?
            .to_owned();
        let project_id = world.query("SELECT project_id FROM projects")?;
        assert_ne!(
            project_id, directory,
            "the anchor project is not the directory name"
        );
        let cto_epoch = cto["role_epoch"].as_i64().ok_or("cto epoch")?;
        let developer_epoch = developer["role_epoch"].as_i64().ok_or("developer epoch")?;
        // The six positions of the fixture, each once.
        let mut roles: Vec<&str> = snapshot["projection"]["team"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["role"].as_str())
            .collect();
        roles.sort_unstable();
        assert_eq!(
            roles,
            [
                "commander",
                "cto",
                "developer",
                "qa",
                "researcher",
                "reviewer"
            ],
            "{snapshot}"
        );
        let rows = 32u16;
        let counts = || -> R<(String, String, String)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query("SELECT count(*) FROM tasks")?,
                world.query("SELECT count(*) FROM attempts")?,
            ))
        };
        // Counted before the client opens, and every request of it written down: a refused POST leaves no row.
        let before = counts()?;
        let wire = wire::Wire::front(&world.project())?;
        // The default Workspace first where three columns would fit: it does not take them.
        let mut pty = Pty::new(rows, 180)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        let named = |s: &str| {
            s.lines()
                .next()
                .is_some_and(|top| top.contains(&run) && top.contains("布局 "))
        };
        // The history and the Focus are read after the first frame: the message stands in the main area, and in the Focus.
        let told = |s: &str, times: usize| s.matches(&long_text()[..8]).count() == times;
        let asked = |s: &str| named(s) && s.contains("问题：") && told(s, 1);
        let mut widths = vec![(0, 180u16)];
        for cols in [180u16, 160] {
            let screen = if cols == 180 {
                pty::screen_until(&pty, rows, cols, WAIT, asked)?
            } else {
                widths.push((pty.output().len(), cols));
                resized(&mut pty, rows, cols, asked)?
            };
            assert!(
                screen
                    .lines()
                    .next()
                    .is_some_and(|top| top.contains("布局 主区 │")),
                "the default Workspace is not one main area at {cols}:\n{screen}"
            );
            // Drawn so too: no detail and no third column, and the open question, longer than the main area beside them,
            // goes on past the cell where a detail would begin.
            assert_eq!(
                columns_drawn(&screen, cols, "聚焦")?,
                1,
                "{cols}:\n{screen}"
            );
            let question = screen
                .lines()
                .find(|row| row.starts_with("问题："))
                .ok_or("the open question")?;
            assert!(
                question.width() > usize::from(cols) - 56,
                "the main area stops where a detail would begin at {cols}:\n{screen}"
            );
        }
        widths.push((pty.output().len(), 120));
        resized(&mut pty, rows, 120, named)?;
        pty.send("尚未发送".as_bytes())?;
        pty::screen_until(&pty, rows, 120, WAIT, |s| s.contains("尚未发送"))?;
        for _ in 0..12 {
            pty.send(&[0x0e])?;
        }
        let anchor = format!("event:{project_id}:{watermark}:0/12");
        let anchored = pty::screen_until(&pty, rows, 120, WAIT, |s| s.contains(&anchor))?;
        assert!(
            !anchored.contains(&format!("event:{directory}:")),
            "the directory name is not the anchor project:\n{anchored}"
        );
        // 工作区, 团队, 聚焦, 分屏, 状态 — Down once is 团队.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, 120, WAIT, |s| s.contains("commander"))?;
        // commander is first; Down reaches cto, whose agent also holds developer.
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        let open = pty::screen_until(&pty, rows, 120, WAIT, |s| {
            s.contains("聚焦内容为空") && s.contains(&cto_session) && s.contains(&developer_session)
        })?;
        assert!(open.contains("选择聚焦"), "{open}");
        assert!(
            open.contains(&format!("epoch {cto_epoch} · session {cto_session}")),
            "cto epoch next to its session: {open}"
        );
        assert!(
            open.contains(&format!(
                "epoch {developer_epoch} · session {developer_session}"
            )),
            "developer epoch next to its session: {open}"
        );
        // Each row names its own role: the epoch and session above are cto's and developer's, not swapped.
        for (role, epoch, session) in [
            ("cto", cto_epoch, &cto_session),
            ("developer", developer_epoch, &developer_session),
        ] {
            let row = format!("{role} · claude · epoch {epoch} · session {session}");
            assert!(whole_row(&open, &row), "no selector row {row}:\n{open}");
        }
        // Nothing is focused before the choice, whichever role a default would be, on any frame since the client opened
        // (the first ones 180 and 160 cells wide).
        pty.send(b"\x1b[B")?;
        pty::screen_until(&pty, rows, 120, WAIT, |s| {
            s.lines().any(|row| {
                row.trim_start_matches([' ', '│'])
                    .starts_with("> developer · ")
            })
        })?;
        let frames = stretches(&pty.output(), rows, &widths)?;
        never_back(frames.iter().map(String::as_str))?;
        for frame in &frames {
            for role in &roles {
                assert!(
                    !frame.contains(&format!("聚焦 {role}")),
                    "{role} is focused before the choice:\n{frame}"
                );
            }
        }
        pty.send(b"\r")?;
        let chosen = pty::screen_until(&pty, rows, 120, WAIT, |s| s.contains("聚焦 developer"))?;
        assert!(chosen.contains(&developer_session), "{chosen}");
        assert!(
            chosen.contains(&format!("epoch {developer_epoch}")),
            "chosen role shows its epoch next to the session: {chosen}"
        );
        assert!(
            !chosen.contains(&cto_session),
            "cto stays unselected: {chosen}"
        );
        let fits =
            |screen: &str, cols: u16| screen.lines().all(|line| line.width() <= usize::from(cols));
        // What the user chose and wrote stays through every size and view: developer's own identity, K/12, the draft.
        let chosen_kept = |screen: &str, at: &str| {
            assert_eq!(
                editor_row(screen).trim_end(),
                "> 尚未发送",
                "{at} lost the draft:\n{screen}"
            );
            // The Focus begins where its heading stands: its first rows from there, whole.
            let heading = screen
                .lines()
                .enumerate()
                .find_map(|(n, row)| Some((n, row[..row.find("聚焦 developer")?].width())));
            assert!(heading.is_some(), "{at} lost the Focus:\n{screen}");
            let (first, from) = heading.unwrap_or_default();
            let detail: Vec<String> = screen
                .lines()
                .skip(first)
                .take(3)
                .filter_map(|row| cells(row, from, from + 56))
                .map(|text| text.trim_end().to_owned())
                .collect();
            assert_eq!(
                detail,
                [
                    "聚焦 developer".to_owned(),
                    developer_session.clone(),
                    format!("epoch {developer_epoch} · claude"),
                ],
                "{at} lost the chosen role:\n{screen}"
            );
            // At 100 columns the main area beside the detail has 43: the anchor's line ends with `…` there, and the
            // next size shows K/12 whole again. Everywhere else it is whole.
            let line = format!("锚 {anchor}");
            let main = if from == 0 { usize::MAX } else { from };
            let kept = screen
                .lines()
                .filter_map(|row| cells(row, 0, main))
                .any(|row| {
                    let row = row.trim_end();
                    row == line
                        || at == "100 columns"
                            && row.strip_suffix('…').is_some_and(|shown| {
                                shown.len() > "锚 event:".len() && line.starts_with(shown)
                            })
                });
            assert!(kept, "{at} lost {line}:\n{screen}");
            assert!(
                !screen.contains(&cto_session),
                "{at} shows the role not chosen:\n{screen}"
            );
        };
        for (cols, label) in [
            (80u16, "布局 单区"),
            (99, "布局 单区"),
            (100, "布局 主区+详情"),
            (120, "布局 主区+详情"),
            (159, "布局 主区+详情"),
            (160, "布局 主区 │"),
            (180, "布局 主区 │"),
        ] {
            let want = if label.contains("主区+详情") {
                2
            } else {
                1
            };
            widths.push((pty.output().len(), cols));
            let screen = resized(&mut pty, rows, cols, |s| {
                s.lines().next().is_some_and(|top| top.contains(label))
                    && s.contains("尚未发送")
                    && told(s, 2)
            })?;
            assert!(
                !screen.contains("布局 三列"),
                "split was not chosen at {cols}: {screen}"
            );
            if !label.contains("主区+详情") {
                assert!(
                    !screen.contains("布局 主区+详情"),
                    "two panes are only for 100–159: {screen}"
                );
            }
            assert!(fits(&screen, cols), "{cols} {screen}");
            chosen_kept(&screen, &format!("{cols} columns"));
            assert_eq!(
                columns_drawn(&screen, cols, "聚焦 developer")?,
                want,
                "columns drawn at {cols}:\n{screen}"
            );
        }
        // 分屏 is the fourth palette row.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\x1b[B\x1b[B")?;
        pty.send(b"\r")?;
        let split = pty::screen_until(&pty, rows, 180, WAIT, |s| {
            s.contains("布局 三列") && told(s, 2)
        })?;
        assert!(fits(&split, 180), "{split}");
        assert_eq!(columns_drawn(&split, 180, "聚焦 developer")?, 3, "{split}");
        chosen_kept(&split, "分屏 at 180");
        // The same choice at 160, the other width that has three columns.
        widths.push((pty.output().len(), 160));
        let split = resized(&mut pty, rows, 160, |s| {
            s.lines()
                .next()
                .is_some_and(|top| top.contains("布局 三列"))
                && s.contains("尚未发送")
                && told(s, 2)
        })?;
        assert!(fits(&split, 160), "{split}");
        assert_eq!(columns_drawn(&split, 160, "聚焦 developer")?, 3, "{split}");
        chosen_kept(&split, "分屏 at 160");
        widths.push((pty.output().len(), 180));
        resized(&mut pty, rows, 180, |s| s.contains("布局 三列"))?;
        pty.send(&[0x10])?;
        pty.send(b"\r")?;
        let back = pty::screen_until(&pty, rows, 180, WAIT, |s| {
            s.contains("布局 主区 │") && !s.contains("布局 三列") && told(s, 1)
        })?;
        assert_eq!(editor_row(&back).trim_end(), "> 尚未发送", "{back}");
        assert!(whole_row(&back, &format!("锚 {anchor}")), "{back}");
        assert_eq!(columns_drawn(&back, 180, "聚焦")?, 1, "{back}");
        // Focus again (the third palette row): the role chosen before, with no second choice.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\x1b[B")?;
        pty.send(b"\r")?;
        let again = pty::screen_until(&pty, rows, 180, WAIT, |s| {
            s.contains("聚焦 developer") || s.contains("选择聚焦")
        })?;
        chosen_kept(&again, "Focus after the Workspace");
        let frames = stretches(&pty.output(), rows, &widths)?;
        never_back(frames.iter().map(String::as_str))?;
        assert_eq!(counts()?, before, "navigation must not post");
        assert_eq!(
            wire.writes(),
            Vec::<String>::new(),
            "the client posted, refused or not"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// M4T02P-106. After one accepted SendInput, its text is on exactly one body row.
/// The host's speaker=user `public.message` is not a second copy.
#[test]
fn one_accepted_input_appears_once_in_the_body() -> R {
    use serde_json::json;
    let world = world::World::named("once-input")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-once","idempotency_key":"start-once",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"once","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        world.staff(&run)?;
        let text = "once-m4t02p-106";
        let (rows, cols) = (32u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.lines().next().is_some_and(|top| top.contains(&run))
        })?;
        pty.send(text.as_bytes())?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains(text))?;
        pty.send(b"\r")?;
        let seq: i64 = {
            let end = std::time::Instant::now() + WAIT;
            loop {
                let found = world.query(&format!(
                    "SELECT coalesce(max(seq),0) FROM events WHERE run_id='{run}' AND kind='public.message' AND json_extract(payload_json,'$.text')='{text}'"
                ))?;
                let seq: i64 = found.parse()?;
                if seq > 0 {
                    break seq;
                }
                if std::time::Instant::now() > end {
                    return Err("the accepted input wrote no public.message".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let shown = pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            status_seq(screen).is_some_and(|latest| latest >= seq)
                && screen.contains(&format!("你：{text}"))
        })?;
        let copies = shown.lines().filter(|line| line.contains(text)).count();
        assert_eq!(
            copies, 1,
            "the submitted text is on {copies} body rows:\n{shown}"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// The project's files outside `.git/`, `docs/` and `.hoh/` (its product sources) and their sha256.
fn product_digests(root: &Path) -> R<std::collections::BTreeMap<String, String>> {
    let mut digests = std::collections::BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
            if [".git", "docs", ".hoh"].contains(&relative.as_str()) {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else {
                digests.insert(relative, world::sha256_hex(&std::fs::read(&path)?));
            }
        }
    }
    Ok(digests)
}

/// The events that move a run's state (its state event sequence).
const RUN_STATE_EVENTS: &str = "(kind IN ('run.pause_requested','run.paused','run.resumed','run.blocked',\
    'run.cancel_requested','run.cancelled','run.transitioned','run.waiting','run.incomplete') \
    OR (kind='decision.applied' AND json_extract(payload_json,'$.payload.kind')='transition_run'))";

#[test]
fn test_008_01_running_plan_pause_resume_approval_review() -> R {
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };
    struct Release(Arc<AtomicBool>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let world = world::World::named("m3t04-running-plan")?;
    world.configure(&[], "")?;
    world.commit_project(&world::fixture_spec())?;
    runtime.block_on(world.init_store())?;
    let spec = world.seed_spec()?;
    let indexed: serde_json::Value = serde_json::from_slice(&std::fs::read(
        world.project().join("docs/spec/index.json"),
    )?)?;
    let ac = indexed["requirements"][0]["acceptance"][0]
        .to_string()
        .replace('\'', "''");
    world.exec(&format!(
        "UPDATE acceptance_criteria SET body='{ac}' WHERE spec_id='{spec}';"
    ))?;
    let setup = runtime.block_on(world.start_plain_host(None))?;
    let run = runtime.block_on(world::start_run(&setup, "start", "规划边界"))?;
    world.staff(&run)?;
    world.exec(&format!("UPDATE runs SET state='RUNNING',mode='BUILD' WHERE run_id='{run}'; INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,cost_estimate) VALUES('work','{run}','{spec}','READY','developer',1,1,1); INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES('work','REQ-901','{spec}'); INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES(:p,'{run}','s7-plan','plan.imported',json_object('run_id','{run}','tasks',json_array(json_object('task_id','work','paths',json_array('src/lib.rs')))),'2026-11-23T00:00:00Z');"))?;
    runtime.block_on(setup.shutdown());
    let source = hoh_core::specindex::Source {
        path: "docs/spec/fixture.md".into(),
        bytes: std::fs::read_to_string(world.project().join("docs/spec/fixture.md"))?
            .replace("fixture 目标已完成", "fixture 目标与边界已完成")
            .into_bytes(),
    };
    let release = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let drop_release = Release(release.clone());
    let r = release.clone();
    let e = entered.clone();
    let team = world::Team::planning_with_review(
        world.project(),
        source,
        |_| vec![],
        Some(Duration::from_secs(60)),
        Some(("work".into(), world.root().join("writer-release"))),
        move |_| {
            e.store(true, SeqCst);
            while !r.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            world::Verdict::Pass
        },
    );
    let host = runtime.block_on(world.team_host(team, None))?;
    let request = |key: &str, kind: &str, payload: serde_json::Value| -> R {
        for _ in 0..20 {
            let rev: i64 = world
                .query(&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
                .parse()?;
            let body = json!({"schema_version":"1.0","command_id":key,"idempotency_key":key,"expected_revision":rev,"kind":kind,"run_id":run,"payload":payload});
            let (status, reply) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            if status == 409 && reply["code"] == "STALE_REVISION" {
                continue;
            }
            assert_eq!(status, 202, "{reply}");
            return Ok(());
        }
        Err("stale command".into())
    };
    let result = (|| -> R {
        world.wait(
            "SELECT count(*) FROM attempts WHERE task_id='work' AND state='RUNNING'",
            "1",
            Duration::from_secs(20),
        )?;
        let product = std::fs::read(world.project().join("src/lib.rs"))?;
        let mut pty = Pty::new(34, 140)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, 34, 140, WAIT, |s| s.contains("模式 BUILD"))?;
        pty.send(b"/plan\r")?;
        world.wait(
            "SELECT count(*) FROM events WHERE kind='run.mode_change_pending'",
            "1",
            WAIT,
        )?;
        // /plan waits for the safe point: BUILD while the write Attempt runs.
        assert_eq!(world.query("SELECT json_extract(payload_json,'$.from')||'>'||json_extract(payload_json,'$.to') FROM events WHERE kind='run.mode_change_pending'")?, "BUILD>PLAN");
        assert_eq!(world.query("SELECT mode FROM runs")?, "BUILD");
        assert_eq!(
            world.query("SELECT count(*) FROM tasks WHERE kind='spec_draft'")?,
            "0"
        );
        request("pause", "PauseRun", json!({"reason":"规划暂停"}))?;
        // PauseRun while the write Attempt runs: PAUSE_REQUESTED, not yet PAUSED.
        assert_eq!(
            world.query("SELECT state||'/'||(SELECT count(*) FROM attempts WHERE task_id='work' AND state='RUNNING') FROM runs")?,
            "PAUSE_REQUESTED/1"
        );
        std::fs::write(
            world.root().join("writer-release"),
            "release this fixture writer",
        )?;
        world.wait("SELECT state FROM runs", "PAUSED", Duration::from_secs(20))?;
        assert_eq!(
            world.query("SELECT count(*) FROM tasks WHERE kind='spec_draft'")?,
            "0"
        );
        let seq = |sql: &str| -> R<i64> { Ok(world.query(sql)?.parse()?) };
        let writer_end = seq(
            "SELECT min(seq) FROM events WHERE kind='attempt.moved' AND json_extract(payload_json,'$.task_id')='work' AND json_extract(payload_json,'$.from')='RUNNING'",
        )?;
        let pause_requested = seq("SELECT min(seq) FROM events WHERE kind='run.pause_requested'")?;
        let paused = seq("SELECT min(seq) FROM events WHERE kind='run.paused'")?;
        let to_plan = seq(
            "SELECT min(seq) FROM events WHERE kind='run.mode_changed' AND json_extract(payload_json,'$.from')='BUILD' AND json_extract(payload_json,'$.to')='PLAN'",
        )?;
        // PAUSE_REQUESTED, then PAUSED only after the write Attempt ended; the mode becomes PLAN at that safe point.
        assert!(
            pause_requested < writer_end && writer_end < paused,
            "pause_requested={pause_requested} writer_end={writer_end} paused={paused}"
        );
        assert!(
            writer_end < to_plan,
            "writer_end={writer_end} to_plan={to_plan}"
        );
        assert_eq!(
            world.query("SELECT mode||'/'||state||'/'||resume_state FROM runs")?,
            "PLAN/PAUSED/RUNNING"
        );
        // The write set and the product digests are taken from here: nothing but the draft writes after this point.
        let status = || -> R<std::collections::BTreeSet<String>> {
            Ok(world
                .git(&[
                    "status",
                    "--porcelain=v1",
                    "-uall",
                    "--ignored",
                    "--no-renames",
                ])?
                .lines()
                .filter_map(|l| l.get(3..))
                .map(str::to_owned)
                .collect())
        };
        let base = world.git(&["rev-parse", "HEAD"])?.trim().to_owned();
        let status_before = status()?;
        let digests = product_digests(&world.project())?;
        request("resume", "ResumeRun", json!({"reason":"继续规划"}))?;
        world.wait(
            "SELECT count(*) FROM events WHERE kind='spec.draft_completed'",
            "1",
            Duration::from_secs(25),
        )?;
        assert_eq!(
            world.query("SELECT state||'/'||blocked_reason||'/'||resume_state FROM runs")?,
            "BLOCKED/NEED_DECISION/RUNNING"
        );
        // ResumeRun took R back to RUNNING and the draft was dispatched there: the draft's dispatch follows the
        // ResumeRun, the last state event before it returns R to RUNNING, and the next one is the approval question's
        // BLOCKED (whose resume_state is RUNNING).
        let resumed = seq(
            "SELECT min(seq) FROM events WHERE kind='run.resumed' AND json_extract(payload_json,'$.command_id')='resume'",
        )?;
        let dispatched = seq("SELECT min(seq) FROM events WHERE kind='spec.draft_dispatched'")?;
        assert!(
            paused < resumed && resumed < dispatched,
            "paused={paused} resumed={resumed} dispatched={dispatched}"
        );
        let around = |order: &str, cmp: &str| -> R<String> {
            world.query(&format!("SELECT kind||'>'||coalesce(json_extract(payload_json,'$.to'),'') FROM events WHERE run_id='{run}' AND {RUN_STATE_EVENTS} AND seq{cmp}{dispatched} ORDER BY seq {order} LIMIT 1"))
        };
        // The last one is either the ResumeRun's own run.resumed (its payload names the command, not the state: the
        // run returns to its resume_state, RUNNING above, unless a blocker is claimed, and then a run.blocked follows
        // in the same commit) or, when the run was blocked again in between, the release's run.resumed to RUNNING.
        let last = around("DESC", "<")?;
        let last_command = world.query(&format!(
            "SELECT coalesce(json_extract(payload_json,'$.command_id'),'') FROM events WHERE run_id='{run}' \
             AND {RUN_STATE_EVENTS} AND seq<{dispatched} ORDER BY seq DESC LIMIT 1"
        ))?;
        assert!(
            last == "run.resumed>RUNNING" || (last == "run.resumed>" && last_command == "resume"),
            "last run state event before the draft's dispatch: {last} (command {last_command:?})"
        );
        assert_eq!(around("ASC", ">")?, "run.blocked>");
        // The draft's write set as Git records it (its commits, untracked files and deletions): docs/ and .hoh/ only.
        let drafted = world.query("SELECT json_extract(payload_json,'$.git_commit') FROM events WHERE kind='spec.draft_completed'")?;
        assert_eq!(drafted, world.git(&["rev-parse", "HEAD"])?.trim());
        let mut writes: std::collections::BTreeSet<String> = world
            .git(&["diff", "--name-only", "--no-renames", &base, &drafted])?
            .lines()
            .map(str::to_owned)
            .collect();
        writes.extend(status()?.difference(&status_before).cloned());
        assert!(writes.contains("docs/spec/fixture.md"), "{writes:?}");
        assert!(
            writes
                .iter()
                .all(|p| p.starts_with("docs/") || p.starts_with(".hoh/")),
            "{writes:?}"
        );
        assert_eq!(product_digests(&world.project())?, digests);
        assert_eq!(
            world.query("SELECT count(*) FROM change_requests WHERE state='PROPOSED'")?,
            "1"
        );
        pty::screen_until(&pty, 34, 140, WAIT, |s| s.contains("批准规格"))?;
        pty.send(b"\t\r")?;
        if let Err(e) = world.wait("SELECT count(*) FROM specs WHERE revision=2", "1", WAIT) {
            let shown = pty::screen_until(&pty, 34, 140, WAIT, |_| true)?;
            return Err(format!("{e}; screen={shown}; commands={:?}; questions={:?}",world.rows("SELECT kind,payload_json FROM commands")?,world.rows("SELECT kind,payload_json FROM events WHERE kind LIKE 'question.%' OR kind='input.rejected'")?).into());
        }
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !entered.load(SeqCst) {
            if std::time::Instant::now() > end {
                return Err("review not dispatched after approval in RUNNING".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Revision 2's spec_review.opened is written while R is RUNNING: the last state event before it returns R to
        // RUNNING, and R is RUNNING while that review runs.
        let opened = seq(
            "SELECT min(seq) FROM events WHERE kind='spec_review.opened' AND json_extract(payload_json,'$.spec_revision')=2",
        )?;
        assert_eq!(world.query(&format!("SELECT kind||'>'||coalesce(json_extract(payload_json,'$.to'),'') FROM events WHERE run_id='{run}' AND {RUN_STATE_EVENTS} AND seq<{opened} ORDER BY seq DESC LIMIT 1"))?, "run.resumed>RUNNING");
        assert_eq!(world.query("SELECT state FROM runs")?, "RUNNING");
        request("build", "SetMode", json!({"mode":"BUILD"}))?;
        let spec2 = world.query("SELECT spec_id FROM specs WHERE revision=2")?;
        world.exec(&format!("INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,cost_estimate) VALUES('new-work','{run}','{spec2}','READY','developer',1,0,1); INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES('new-work','REQ-901','{spec2}'); INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES(:p,'{run}','s7-new-plan','plan.imported',json_object('run_id','{run}','tasks',json_array(json_object('task_id','new-work','paths',json_array('src/lib.rs')))),'2026-11-23T00:00:00Z');"))?;
        world.wait(
            "SELECT blocked_reason FROM tasks WHERE task_id='new-work'",
            "READINESS_NOT_MET",
            WAIT,
        )?;
        assert_eq!(
            world.query("SELECT count(*) FROM attempts WHERE task_id='new-work'")?,
            "0"
        );
        release.store(true, SeqCst);
        world.wait("SELECT count(*) FROM events WHERE kind='spec_review.reported' AND json_extract(payload_json,'$.spec_revision')=2 AND json_extract(payload_json,'$.state')='CURRENT'","1",Duration::from_secs(20))?;
        world.wait(
            "SELECT count(*) FROM attempts WHERE task_id='new-work' AND state='RUNNING'",
            "1",
            Duration::from_secs(20),
        )?;
        assert_eq!(world.query("SELECT count(*) FROM events WHERE kind='run.transitioned' AND json_extract(payload_json,'$.to')='SPECIFYING'")?,"0");
        assert_eq!(std::fs::read(world.project().join("src/lib.rs"))?, product);
        assert_eq!(product_digests(&world.project())?, digests);
        assert_eq!(
            world
                .git(&["diff", "--name-only", "HEAD~1", "HEAD", "--", "src"])?
                .trim(),
            ""
        );
        request("cancel", "CancelRun", json!({"reason":"fixture done"}))?;
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        Ok(())
    })();
    drop(drop_release);
    runtime.block_on(host.shutdown());
    result
}

/// Expected Workspace line for one `InputStateItem` returned by `GET /v1/runs/{run_id}/inputs`,
/// using the server's reconstructed item directly (no mirrored SQL state machine, inventory §7).
fn input_line_from_item(item: &serde_json::Value, live_delivered_before_reject: bool) -> R<String> {
    let id = item["input_id"].as_str().ok_or("input_id")?;
    let state = item["state"].as_str().ok_or("state")?;
    let path = match state {
        "QUEUED" => "QUEUED",
        "DELIVERED" => "QUEUED→DELIVERED",
        "APPLIED" => "QUEUED→DELIVERED→APPLIED",
        "REJECTED" if live_delivered_before_reject => "QUEUED→DELIVERED→REJECTED",
        "REJECTED" => "QUEUED→REJECTED",
        other => other,
    };
    let role = item["role"].as_str().unwrap_or("无");
    let epoch = item["role_epoch"]
        .as_i64()
        .map(|n| n.to_string())
        .unwrap_or_else(|| "无".to_owned());
    let boundary = item["boundary"].as_str().unwrap_or("无");
    let mut line = format!("输入 {id} {path} role={role} epoch={epoch} boundary={boundary}");
    if let Some(reason) = item["rejection_reason"].as_str() {
        line.push_str(" reason=");
        line.push_str(reason);
    }
    Ok(line)
}

/// Every place of a frame of a terminal wide enough for one status row that says the Run's mode: the top bar's field,
/// the first field of the status line (the row with the snapshot's H) and the first field of the bottom bar.
fn modes_on(frame: &str) -> R<[String; 3]> {
    let first = |row: &str| -> String {
        row.split(" │ ")
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let rows: Vec<&str> = frame.lines().collect();
    let top = rows
        .first()
        .and_then(|top| {
            top.split(" │ ")
                .find_map(|f| f.trim().strip_prefix("模式 "))
        })
        .ok_or_else(|| format!("no mode in the top bar:\n{frame}"))?;
    let status = rows
        .iter()
        .find(|row| watermark_on(row).is_some())
        .ok_or_else(|| format!("no status line:\n{frame}"))?;
    let bottom = rows
        .last()
        .filter(|row| status_seq(row).is_some())
        .ok_or_else(|| format!("no bottom bar:\n{frame}"))?;
    Ok([top.trim().to_owned(), first(status), first(bottom)])
}

/// Over the frames of one interval, in the order they were drawn: the number of the last event read (bottom bar) and the
/// snapshot's H are never lower than on the frame before, and once there they stay.
fn never_back<'a>(frames: impl IntoIterator<Item = &'a str>) -> R {
    let mut last = (None, None);
    for (at, frame) in frames.into_iter().enumerate() {
        let now = (status_seq(frame), watermark_on(frame));
        if now.0 < last.0 || now.1 < last.1 {
            return Err(format!("frame {at} says {now:?} after {last:?}:\n{frame}").into());
        }
        last = now;
    }
    Ok(())
}

/// The frames of `output` in the order they were drawn, each read at the width the terminal had: `widths` gives each width
/// with the byte the output was at when it was set. The client clears the terminal for a new width: what it still drew
/// before that is of the old one.
fn stretches(output: &[u8], rows: u16, widths: &[(usize, u16)]) -> R<Vec<String>> {
    let mut from: Vec<usize> = widths.iter().take(1).map(|(set, _)| *set).collect();
    for &(set, _) in widths.iter().skip(1) {
        from.push(find(output, b"\x1b[2J", set).ok_or("no clear for a width")?);
    }
    let mut frames = Vec::new();
    for (n, &(_, cols)) in widths.iter().enumerate() {
        let to = from.get(n + 1).map_or(output.len(), |at| *at);
        let of = pty::frames(&output[..to], from[n], rows, cols)?;
        if of.is_empty() {
            return Err(format!("no frame at {cols} columns").into());
        }
        frames.extend(of);
    }
    Ok(frames)
}

/// AC-010-02's mode on every one of `frames`, each with the byte it ended before, in every place that says it: BUILD
/// alone until the 202 was passed on (at the byte `accepted`), BUILD and the pending PLAN at the latest once the request's
/// event (#`requested`) is read, PLAN alone from the frame on that has read the committed change (#`changed`) and on
/// none before it. From the first PLAN on it is PLAN, whatever a later frame says it has read, and none has read less.
fn modes_as_read(frames: &[(usize, String)], accepted: usize, requested: i64, changed: i64) -> R {
    let (mut pending, mut effect) = (0, 0);
    for (at, (drawn, frame)) in frames.iter().enumerate() {
        let read_to = status_seq(frame).max(watermark_on(frame));
        let modes = modes_on(frame)?;
        let want = if effect > 0 || read_to >= Some(changed) {
            effect += 1;
            ["PLAN"; 3]
        } else if pending > 0
            || status_seq(frame) >= Some(requested)
            || *drawn > accepted && modes[0] != "BUILD"
        {
            pending += 1;
            ["BUILD · 待 PLAN", "BUILD · 待 PLAN", "BUILD"]
        } else {
            ["BUILD"; 3]
        };
        if modes != want {
            return Err(format!(
                "frame {at} of {}, read to {read_to:?} (requested #{requested}, changed #{changed}), \
                 says {modes:?}, not {want:?}:\n{frame}",
                frames.len()
            )
            .into());
        }
    }
    if pending == 0 || effect == 0 {
        return Err(format!("{pending} frames pending, {effect} in PLAN").into());
    }
    never_back(frames.iter().map(|(_, frame)| frame.as_str()))
}

/// The lines of a client's record, and its frames, each with the byte it ended before.
type OnRecord = (Vec<serde_json::Value>, Vec<(usize, String)>);

/// What the client wrote down of its frames (`HOH_DEBUG_TUI_TIMES`), and the frames themselves from its first on, each
/// with the byte it ended before: it writes one `drawn` line for each, so both are read until there are as many.
fn on_record(pty: &Pty, record: &Path, rows: u16, cols: u16) -> R<OnRecord> {
    let end = std::time::Instant::now() + WAIT;
    loop {
        let output = pty.output();
        let entered = find(&output, b"\x1b[?1049h", 0).ok_or("no alternate screen")?;
        let record: Vec<serde_json::Value> = std::fs::read_to_string(record)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let frames = pty::frames_at(&output, entered, rows, cols)?;
        let lines = record.iter().filter(|line| line["drawn"].is_u64()).count();
        if frames.len() == lines {
            return Ok((record, frames));
        }
        if std::time::Instant::now() > end {
            return Err(format!("{} frames, {lines} of them recorded", frames.len()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The end of an input: the state it came to, the seq of the event that says so, and its row whole, as a client says it
/// that saw the events (`live`) and as one does that was given a page.
struct InputEnd<'a> {
    id: &'a str,
    state: &'a str,
    seq: i64,
    live: Option<&'a str>,
    page: &'a str,
}

/// AC-010-02's input rows on every frame of a client (`record` and `frames` as [`on_record`] gives them). The first row that
/// gives an input's end is right for one of two reasons: the frame has read the event (the live form), or the client had
/// taken in a page that says it, on a line of its record before the frame's, and the frame has that page's H (the page's
/// form). A page is taken in only when it is of the watermark asked for, and it is what the host answered that request
/// about the attached `run` with (`wire`). From the first frame on that gives the end, each one does.
fn ends_as_installed(
    run: &str,
    record: &[serde_json::Value],
    frames: &[(usize, String)],
    wire: &[wire::Exchange],
    ends: &[InputEnd],
) -> R {
    let inputs = format!("/v1/runs/{run}/inputs");
    let answers: Vec<(i64, usize, serde_json::Value)> = wire
        .iter()
        .filter(|e| e.method == "GET" && e.status() == Some(200))
        .filter_map(|e| {
            let (path, query) = e.path.split_once('?')?;
            let asked = query.split('&').find_map(|p| p.strip_prefix("watermark="));
            let asked = asked.filter(|_| path == inputs)?.parse().ok()?;
            Some((asked, e.drawn?, e.says()))
        })
        .collect();
    let mut left = frames.iter();
    let mut installed: Vec<(usize, &serde_json::Value)> = Vec::new();
    let mut shown = vec![false; ends.len()];
    for line in record {
        if let Some(taken) = line["inputs"].as_array() {
            let same = |page: &serde_json::Value| {
                page["watermark"] == line["answered"]
                    && page["items"].as_array().is_some_and(|items| {
                        items.len() == taken.len()
                            && items.iter().zip(taken).all(|(item, taken)| {
                                item["input_id"] == taken[0] && item["state"] == taken[1]
                            })
                    })
            };
            let answer = answers
                .iter()
                .find(|(asked, _, page)| line["asked"] == *asked && same(page));
            let Some((_, sent, _)) = answer.filter(|_| line["asked"] == line["answered"]) else {
                return Err(
                    format!("a page was taken in that the host did not give: {line}").into(),
                );
            };
            installed.push((*sent, line));
        }
        if !line["drawn"].is_u64() {
            continue;
        }
        let (drawn, frame) = left.next().ok_or("a frame was recorded and not drawn")?;
        for (end, shown) in ends.iter().zip(&mut shown) {
            let named = format!("输入 {} ", end.id);
            let told: Vec<&str> = frame
                .lines()
                .map(str::trim_end)
                .filter(|row| row.contains(&named))
                .collect();
            if !told
                .iter()
                .any(|row| row.contains(&format!("→{} ", end.state)))
            {
                if *shown {
                    return Err(format!("{named} had ended, and then {told:?}:\n{frame}").into());
                }
                continue;
            }
            *shown = true;
            let live =
                end.live.is_some_and(|row| told == [row]) && status_seq(frame) >= Some(end.seq);
            let page = told == [end.page]
                && installed.iter().any(|(sent, page)| {
                    sent < drawn
                        && page["answered"].as_i64() <= watermark_on(frame)
                        && page["inputs"].as_array().is_some_and(|inputs| {
                            inputs.contains(&serde_json::json!([end.id, end.state]))
                        })
                });
            if !live && !page {
                return Err(format!(
                    "{told:?} is neither {:?} after #{} nor {:?} of a page taken in before:\n{frame}",
                    end.live, end.seq, end.page
                )
                .into());
            }
        }
    }
    if left.next().is_some() || shown.contains(&false) {
        return Err(format!("frames not recorded, or an end on none of them: {shown:?}").into());
    }
    Ok(())
}

/// [`modes_as_read`] and [`never_back`]: PLAN has taken effect once and for all (T04GA-R-200).
#[test]
fn plan_that_has_taken_effect_is_not_taken_back() {
    const PENDING: &str = "BUILD · 待 PLAN";
    let frame = |(at, (n, mode)): (usize, (i64, &str))| {
        let bottom = mode.split(' ').next().unwrap_or_default();
        let frame = format!(
            " HoH │ 模式 {mode} │ run R\n {mode} │ H{n} │ other\n> hello\n {bottom} │ 事件 {n} · #{n}"
        );
        (at + 1, frame)
    };
    let judged = |fourth: (i64, &'static str)| {
        let said = [
            (42, "BUILD"),
            (43, PENDING),
            (44, "PLAN"),
            fourth,
            (45, "PLAN"),
        ];
        let frames: Vec<_> = said.into_iter().enumerate().map(frame).collect();
        modes_as_read(&frames, 1, 43, 44)
    };
    for healthy in [(44, "PLAN"), (45, "PLAN")] {
        assert!(
            judged(healthy).is_ok(),
            "{healthy:?}: {:?}",
            judged(healthy)
        );
    }
    for wrong in [
        // As if the change had not been read yet: the mode, H and the event number all as before it.
        (43, PENDING),
        (43, "BUILD"),
        (44, PENDING),
        // The mode stays, and what was read does not.
        (43, "PLAN"),
    ] {
        assert!(judged(wrong).is_err(), "{wrong:?} after PLAN passed");
    }
}

/// [`stretches`] with [`never_back`]: what was read does not go back at any width, nor across a resize (T04GA-R-251).
#[test]
fn what_was_read_never_goes_back_across_the_widths() -> R {
    let judged = |read: [[i64; 3]; 3]| -> R {
        let (mut output, mut widths, mut last) = (Vec::new(), Vec::new(), Vec::new());
        for (seqs, cols) in read.into_iter().zip([180u16, 160, 120]) {
            widths.push((output.len(), cols));
            if cols != 180 {
                // One more frame of the old width: it was under way when the terminal was resized.
                output.extend_from_slice(&last);
            }
            for n in seqs {
                // The bottom row's text ends at the last cell: read at another width it wraps or stands alone.
                let end = usize::from(cols) - 20;
                let frame = format!(
                    "\x1b[2J\x1b[H BUILD │ H{n} │ other\r\n BUILD │ 事件 {n} · #{n}\x1b[1;{end}Hend\x1b[?25h"
                );
                output.extend_from_slice(frame.as_bytes());
                last = frame.replace("\x1b[2J", "").into_bytes();
            }
        }
        let frames = stretches(&output, 4, &widths)?;
        assert_eq!(frames.len(), 11, "{frames:#?}");
        never_back(frames.iter().map(String::as_str))
    };
    judged([[43, 44, 44], [44, 44, 45], [45, 46, 47]])?;
    for wrong in [
        // The reviewer's: back inside the first stretch, and inside the second.
        [[44, 43, 45], [45, 45, 45], [45, 46, 47]],
        [[43, 44, 44], [44, 43, 45], [45, 46, 47]],
        // Across either resize.
        [[43, 44, 45], [44, 45, 45], [45, 46, 47]],
        [[43, 44, 44], [44, 44, 46], [45, 46, 47]],
        [[43, 44, 44], [44, 44, 45], [45, 44, 47]],
    ] {
        assert!(judged(wrong).is_err(), "{wrong:?} passed");
    }
    Ok(())
}

/// [`ends_as_installed`]: a page's row is right only after the client had taken that very page in, and an end stays (T04GA-R-201).
#[test]
fn an_input_ends_when_its_page_was_taken_in() -> R {
    use serde_json::json;
    const LIVE: &str = "输入 one QUEUED→DELIVERED→REJECTED role=qa";
    const PAGE: &str = "输入 one QUEUED→REJECTED role=qa";
    const EARLY: &str = "输入 one QUEUED role=qa";
    let now = std::time::Instant::now();
    let answer = |status: u16, id: &str, state: &str, h: i64, drawn: usize| wire::Exchange {
        method: "GET".to_owned(),
        path: "/v1/runs/R/inputs?limit=100&watermark=44".to_owned(),
        body: Vec::new(),
        after: now,
        asked: now,
        answered: Some((now, status)),
        head: Vec::new(),
        answer: json!({"watermark": h, "items": [{"input_id": id, "state": state}]})
            .to_string()
            .into_bytes(),
        drawn: Some(drawn),
    };
    let good = [answer(200, "one", "REJECTED", 44, 0)];
    let page = json!({"inputs": [["one", "REJECTED"]], "asked": 44, "answered": 44});
    let drawn = json!({"drawn": 1});
    // Frames that show `rows`, with the event `seq` read and the snapshot of 44, and the client's record; the rejection
    // is the event 43.
    let judged =
        |wire: &[wire::Exchange], record: &[&serde_json::Value], rows: &[&str], seq: i64| {
            let frames: Vec<(usize, String)> = rows
                .iter()
                .enumerate()
                .map(|(n, row)| {
                    let frame = format!("{row}\nBUILD │ H44 │ other\n>\nBUILD │ 事件 9 · #{seq}");
                    (111 * (n + 1), frame)
                })
                .collect();
            let record: Vec<_> = record.iter().map(|line| (*line).clone()).collect();
            let end = InputEnd {
                id: "one",
                state: "REJECTED",
                seq: 43,
                live: Some(LIVE),
                page: PAGE,
            };
            ends_as_installed("R", &record, &frames, wire, &[end])
        };
    judged(&good, &[&page, &drawn], &[PAGE], 42)?;
    judged(
        &good,
        &[&drawn, &drawn, &page, &drawn],
        &[EARLY, LIVE, PAGE],
        43,
    )?;
    let wrong = |what: &str, judged: R| assert!(judged.is_err(), "{what} passed");
    // On the wire in time, wherever the terminal's reader was then, and never taken in; or only after the frame.
    wrong("a page on the wire", judged(&good, &[&drawn], &[PAGE], 44));
    wrong("a later page", judged(&good, &[&drawn, &page], &[PAGE], 44));
    wrong(
        "the live form unread",
        judged(&good, &[&drawn], &[LIVE], 42),
    );
    // The client says it took in what the host did not give, or a page of another watermark.
    for (what, answer) in [
        ("a page of H43", answer(200, "one", "REJECTED", 43, 0)),
        ("another input", answer(200, "other", "REJECTED", 44, 0)),
        ("another state", answer(200, "one", "QUEUED", 44, 0)),
        ("a refusal", answer(409, "one", "REJECTED", 44, 0)),
        (
            "a page passed on later",
            answer(200, "one", "REJECTED", 44, 111),
        ),
    ] {
        wrong(what, judged(&[answer], &[&page, &drawn], &[PAGE], 44));
    }
    // The same answer to a request about another Run, or to another route (T04GA-R-250).
    for path in [
        "/v1/runs/S/inputs",
        "/other/inputs",
        "/v1/runs/R/issues",
        "/v1/runs/R/x/inputs",
    ] {
        let mut other = answer(200, "one", "REJECTED", 44, 0);
        other.path = format!("{path}?limit=100&watermark=44");
        wrong(path, judged(&[other], &[&page, &drawn], &[PAGE], 44));
    }
    let older = json!({"inputs": [["one", "REJECTED"]], "asked": 44, "answered": 43});
    let gave = [answer(200, "one", "REJECTED", 43, 0)];
    wrong("H43 for H44", judged(&gave, &[&older, &drawn], &[PAGE], 44));
    let record = [&page, &drawn, &drawn, &drawn];
    wrong(
        "back to QUEUED",
        judged(&good, &record, &[PAGE, EARLY, PAGE], 44),
    );
    wrong("gone again", judged(&good, &record, &[PAGE, "", PAGE], 44));
    Ok(())
}

/// [`s5_decisions_exact`]: only an event's own text, and as many rows as it takes, names a decision again (T04GA-R-203).
#[cfg(debug_assertions)]
#[test]
fn a_decision_is_named_again_only_by_an_events_own_text() {
    let expected = ["决策 D-100 · record_assumption · 已应用", "  影响 unknown"].map(str::to_owned);
    let long = format!("#13 decision.applied {} D-100", "x".repeat(118));
    let events = [
        (11, "#11 run.created".to_owned()),
        (12, "#12 decision.applied D-100".to_owned()),
        (13, long.clone()),
    ];
    let judged = |more: &[&str]| {
        let mut document = expected.to_vec();
        document.extend(more.iter().map(|row| (*row).to_owned()));
        let mut failures = Vec::new();
        s5_decisions_exact(&document, &expected, &events, 120, &mut failures);
        failures
    };
    let (first, _) = long.split_at(20);
    let rows = [first, &long[21..139], "D-100"];
    for healthy in [
        &["#12 decision.applied D-100"][..],
        &rows,
        &["#11 run.created"],
    ] {
        assert_eq!(judged(healthy), Vec::<String>::new(), "{healthy:?}");
    }
    for wrong in [
        &["决策 D-100 · record_assumption · PASS"][..],
        &["  另记 D-100 PASS"],
        &["#11 run.created", "  另记 D-100 PASS"],
        &["#11 run.created D-100"],
        &["#12 decision.applied D-100", "  另记 D-100 PASS"],
        &["#14 run.created D-100"],
        &["你：hello", "  另记 D-100 PASS"],
    ] {
        assert!(!judged(wrong).is_empty(), "{wrong:?} passed");
    }
    // The six rows the product breaks `[D-100] PASS` into at 120 columns, by where the id begins (T04GA-R-253).
    let more = "[D-100] PASS";
    for on_first in 1..=6 {
        let first = format!("{}{}", "x".repeat(120 - on_first), &more[..on_first]);
        let rows = ["#11 run.created", &first, &more[on_first..]];
        assert!(!judged(&rows).is_empty(), "{rows:?} passed");
    }
    // A row that is not full ends there: what the next one begins with is another text.
    assert_eq!(
        judged(&["#11 run.created", "  see D-1", "00 rows"]),
        Vec::<String>::new()
    );
}

/// AC-010-02 (TEST-010-02). A writer attempt is running. `/plan` shows BUILD and a pending PLAN,
/// and only PLAN after the safe point. Committed inputs show QUEUED→DELIVERED→APPLIED and
/// QUEUED→REJECTED (or QUEUED→DELIVERED→REJECTED live) with rejection reason and real role/epoch/
/// boundary from `GET /v1/runs/{run_id}/inputs`. SetMode with a stale `expected_revision` hits 409
/// once and does not resubmit or change mode; SendInput with a stale `expected_revision` preserves
/// `client::fresh` semantics (409, re-reads revision, resubmits with a new UUID and succeeds). A
/// re-attached client loads the committed inputs through `projection.ui.input_states`.
#[test]
fn test_010_02_pending_plan_and_input_states_survive_setmode_and_sendinput_conflicts() -> R {
    use serde_json::json;
    use std::time::Instant;
    let world = world::World::named("pending-mode")?;
    world.commit_project(&world::fixture_spec())?;
    let team = world::Team::holding(
        |turn| {
            if turn.state != "CREATED" {
                return Vec::new();
            }
            let mut decided = vec![json!({
                "kind": "record_assumption",
                "statement": "fixture 默认：沿用项目已批准的规格，不另作假设",
                "basis": "assumptions.world",
            })];
            decided.extend(world::steps("CREATED", "SPECIFYING"));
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
            decided.push(world::transition("READY"));
            decided.push(world::transition("RUNNING"));
            decided
        },
        |turn| match turn.summary["user_input"]["text"].as_str() {
            Some("empty-answer") => None,
            Some(text) => Some(format!("收到 {text}")),
            None => None,
        },
        Duration::from_secs(90),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let body = json!({"schema_version":"1.0","command_id":"start-pending","idempotency_key":"start-pending",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"pending mode","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        world.staff(&run)?;
        let writer = format!(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{run}' AND t.role = 'developer' AND a.state = 'RUNNING'"
        );
        if let Err(error) = world.wait(&writer, "1", Duration::from_secs(60)) {
            let state = world.query(&format!(
                "SELECT state || ' mode=' || mode FROM runs WHERE run_id = '{run}'"
            ))?;
            let decisions = world.rows(&format!(
                "SELECT json_extract(payload_json, '$.kind') AS kind, state, \
                 coalesce(reason_code, '') AS reason FROM decisions WHERE run_id = '{run}'"
            ))?;
            return Err(format!(
                "{error}; run {state}; turns {}; decisions {decisions:?}",
                team.turns().len()
            )
            .into());
        }
        let setmode_revision_file = world.root().join("setmode-revision");
        let sendinput_revision_file = world.root().join("sendinput-revision");
        let trace = world.root().join("tui-commands");
        let command_log = world.root().join("tui-command-log.jsonl");
        let times = world.root().join("tui-times");
        std::fs::write(&setmode_revision_file, b"")?;
        std::fs::write(&sendinput_revision_file, b"")?;
        let (rows, cols) = (36, 180);
        let wire = wire::Wire::front(&world.project())?;
        let mut pty = Pty::new(rows, cols)?;
        wire.watch(pty.len_probe());
        let mut child = world.spawn_pty_with(
            &pty,
            std::ffi::OsStr::new(world::HOH),
            &["attach", &run],
            true,
            &[
                (
                    "HOH_DEBUG_TUI_SETMODE_REVISION",
                    setmode_revision_file.as_os_str(),
                ),
                (
                    "HOH_DEBUG_TUI_SENDINPUT_REVISION",
                    sendinput_revision_file.as_os_str(),
                ),
                ("HOH_DEBUG_TUI_COMMANDS", trace.as_os_str()),
                ("HOH_DEBUG_TUI_COMMAND_LOG", command_log.as_os_str()),
                ("HOH_DEBUG_TUI_TIMES", times.as_os_str()),
            ],
        )?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.lines().next().is_some_and(|top| {
                top.contains(&run[..8]) && top.contains("模式 BUILD") && !top.contains("待 PLAN")
            })
        })?;
        let read_command_log = || -> R<Vec<serde_json::Value>> {
            let raw = std::fs::read_to_string(&command_log).unwrap_or_default();
            raw.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| Ok(serde_json::from_str::<serde_json::Value>(line)?))
                .collect()
        };
        let setmodes = || -> R<usize> {
            Ok(std::fs::read_to_string(&trace)
                .unwrap_or_default()
                .lines()
                .filter(|line| *line == "SetMode")
                .count())
        };
        let asked_at = pty.output().len();
        pty.send(b"/plan\r")?;
        let pending = pty::screen_until(&pty, rows, cols, Duration::from_secs(20), |screen| {
            screen
                .lines()
                .next()
                .is_some_and(|top| top.contains("模式 BUILD · 待 PLAN"))
        })?;
        assert!(
            !pending.lines().next().unwrap_or("").contains("模式 PLAN"),
            "{pending}"
        );
        assert_eq!(
            world.query(&format!("SELECT mode FROM runs WHERE run_id = '{run}'"))?,
            "BUILD",
            "pending PLAN must not replace BUILD while the writer runs"
        );
        assert_eq!(
            world.query(&writer)?,
            "1",
            "the writer ended before /plan showed"
        );
        assert_eq!(setmodes()?, 1, "/plan submits one SetMode");

        // 1. Accepted -> APPLIED input and REJECTED input (with reason).
        pty.send(b"apply-me\r")?;
        world.wait(
            &format!(
                "SELECT count(*) FROM input_queue WHERE run_id = '{run}' AND state = 'APPLIED'"
            ),
            "1",
            Duration::from_secs(30),
        )?;
        pty.send(b"empty-answer\r")?;
        world.wait(
            &format!(
                "SELECT count(*) FROM input_queue WHERE run_id = '{run}' AND state = 'REJECTED'"
            ),
            "1",
            Duration::from_secs(30),
        )?;

        // Verify projection.ui at one H and read the committed input items via GET /v1/runs/{run}/inputs.
        let (st_run, run_snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        assert_eq!(st_run, 200, "{run_snap}");
        let h_inputs = run_snap["watermark"].as_i64().ok_or("watermark")?;
        assert_eq!(
            run_snap["projection"]["ui"]["task"]["task_id"],
            format!("{run}-dev"),
            "projection.ui.task must identify the running writer task: {run_snap}"
        );
        assert_eq!(
            run_snap["projection"]["ui"]["index_status"]["state"], "ready",
            "{run_snap}"
        );
        assert_eq!(
            run_snap["projection"]["ui"]["input_states"],
            json!([{"run_id": run, "watermark": h_inputs, "limit": 100, "cursor": null}])
        );
        let (st_inp, inputs_page) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}/inputs?watermark={h_inputs}&limit=100"),
            None,
        ))?;
        assert_eq!(st_inp, 200, "{inputs_page}");
        let items = inputs_page["items"].as_array().ok_or("items")?;
        assert_eq!(items.len(), 2, "{items:?}");
        let applied_item = items
            .iter()
            .find(|i| i["state"] == "APPLIED")
            .ok_or("applied item")?;
        let rejected_item = items
            .iter()
            .find(|i| i["state"] == "REJECTED")
            .ok_or("rejected item")?;
        // Ordinary input goes to the Commander, at the epoch the team really has it.
        let team_page = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}/team?limit=100"),
            None,
        ))?;
        let commander_epoch = team_page.1["items"]
            .as_array()
            .and_then(|items| items.iter().find(|m| m["role"] == "commander"))
            .and_then(|m| m["role_epoch"].as_i64())
            .ok_or("the commander's role_epoch")?;
        for item in [applied_item, rejected_item] {
            assert_eq!(item["role"], "commander", "{item}");
            assert_eq!(item["role_epoch"], commander_epoch, "{item}");
        }
        // The boundary is the committed delivery's own. The host writes none for the Commander, whose turn takes the
        // input itself, and 无 is shown then; step 6 has one with a boundary.
        let delivered: serde_json::Value = serde_json::from_str(&world.query(&format!(
            "SELECT payload_json FROM events WHERE run_id = '{run}' AND kind = 'input.delivered' \
             AND json_extract(payload_json, '$.input_id') = '{}'",
            applied_item["input_id"].as_str().ok_or("input_id")?
        ))?)?;
        assert_eq!(
            applied_item["boundary"], delivered["boundary"],
            "{applied_item}"
        );
        assert!(
            rejected_item["rejection_reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty()),
            "{rejected_item}"
        );
        // Each input's committed transitions by its id, in seq order: accepted and queued, then delivered, then applied. The
        // rejected one is live what its own events say: with a delivery in between, or without.
        let transitions = |item: &serde_json::Value| -> R<Vec<String>> {
            let id = item["input_id"].as_str().ok_or("input_id")?;
            Ok(world
                .rows(&format!(
                    "SELECT kind FROM events WHERE run_id = '{run}' AND kind LIKE 'input.%' \
                     AND json_extract(payload_json, '$.input_id') = '{id}' ORDER BY seq"
                ))?
                .iter()
                .filter_map(|row| row["kind"].as_str().map(str::to_owned))
                .collect())
        };
        assert_eq!(
            transitions(applied_item)?,
            [
                "input.accepted",
                "input.queued",
                "input.delivered",
                "input.applied"
            ]
        );
        let rejected_trail = transitions(rejected_item)?;
        let live_delivered = rejected_trail
            == [
                "input.accepted",
                "input.queued",
                "input.delivered",
                "input.rejected",
            ];
        assert!(
            live_delivered
                || rejected_trail == ["input.accepted", "input.queued", "input.rejected"],
            "{rejected_trail:?}"
        );
        let applied_line = input_line_from_item(applied_item, false)?;
        let rejected_live = input_line_from_item(rejected_item, live_delivered)?;
        let rejected_direct = input_line_from_item(rejected_item, false)?;
        // A client that has read the inputs again since the rejection shows the page's own form, with no delivery in
        // between: which frame may is judged below, on every one of them.
        let rejected_there =
            |screen: &str| whole_row(screen, &rejected_live) || whole_row(screen, &rejected_direct);
        pty::screen_until(&pty, rows, cols, Duration::from_secs(20), |screen| {
            whole_row(screen, &applied_line) && rejected_there(screen)
        })?;
        // The seq of the event each of the two ended with. Its row is judged below on every frame ([`ends_as_installed`]).
        let ended = |item: &serde_json::Value, kind: &str| -> R<i64> {
            let id = item["input_id"].as_str().ok_or("input_id")?;
            Ok(world
                .query(&format!(
                    "SELECT seq FROM events WHERE run_id = '{run}' AND kind = '{kind}' \
                     AND json_extract(payload_json, '$.input_id') = '{id}'"
                ))?
                .parse()?)
        };
        let (applied_at, rejected_at) = (
            ended(applied_item, "input.applied")?,
            ended(rejected_item, "input.rejected")?,
        );
        let ends = |live: bool| -> R<[InputEnd; 2]> {
            Ok([
                InputEnd {
                    id: applied_item["input_id"].as_str().ok_or("input_id")?,
                    state: "APPLIED",
                    seq: applied_at,
                    live: live.then_some(applied_line.as_str()),
                    page: &applied_line,
                },
                InputEnd {
                    id: rejected_item["input_id"].as_str().ok_or("input_id")?,
                    state: "REJECTED",
                    seq: rejected_at,
                    live: live.then_some(rejected_live.as_str()),
                    page: &rejected_direct,
                },
            ])
        };

        // 2. SetMode 409 path: forced stale expected_revision -> exactly 1 attempt (409), no retry, mode unchanged.
        let mode_before = world.query(&format!("SELECT mode FROM runs WHERE run_id = '{run}'"))?;
        let before_setmode_conflict = setmodes()?;
        let log_before_setmode = read_command_log()?.len();
        std::fs::write(&setmode_revision_file, b"0")?;
        pty.send(b"/auto\r")?;
        let end = Instant::now() + Duration::from_secs(5);
        while setmodes()? == before_setmode_conflict {
            if Instant::now() > end {
                return Err(format!(
                    "SetMode was not traced within 5 s (trace {:?})",
                    std::fs::read_to_string(&trace).ok()
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(
            setmodes()?,
            before_setmode_conflict + 1,
            "a stale SetMode must not be submitted again"
        );
        let setmode_entries: Vec<_> = read_command_log()?
            .into_iter()
            .skip(log_before_setmode)
            .filter(|e| e["kind"] == "SetMode")
            .collect();
        assert_eq!(
            setmode_entries.len(),
            1,
            "SetMode 409 must issue exactly one HTTP submission: {setmode_entries:?}"
        );
        // On the wire too: /plan's, accepted, and the stale one, refused, each once and with an id of its own.
        let on_wire = wire.commands("SetMode");
        assert_eq!(
            on_wire.iter().map(|sent| sent.status()).collect::<Vec<_>>(),
            [Some(202), Some(409)]
        );
        assert_ne!(wire_id(&on_wire[0]), wire_id(&on_wire[1]));
        assert_eq!(setmode_entries[0]["status"], 409, "{setmode_entries:?}");
        assert_eq!(
            setmode_entries[0]["code"], "STALE_REVISION",
            "{setmode_entries:?}"
        );
        assert_eq!(
            world.query(&format!("SELECT mode FROM runs WHERE run_id = '{run}'"))?,
            mode_before,
            "a 409 must not change the mode"
        );
        assert_eq!(
            world.query("SELECT count(*) FROM commands WHERE kind = 'SetMode'")?,
            "1",
            "the refused SetMode is not a second accepted command"
        );
        std::fs::write(&setmode_revision_file, b"")?;

        // 3. SendInput 409 path: forced stale expected_revision -> client::fresh re-reads revision
        //    and resubmits with a NEW command UUID (409 then 202), accepted input reaches APPLIED.
        let log_before_sendinput = read_command_log()?.len();
        std::fs::write(&sendinput_revision_file, b"0")?;
        pty.send(b"conflict-retry\r")?;
        world.wait(
            &format!(
                "SELECT count(*) FROM input_queue WHERE run_id = '{run}' AND state = 'APPLIED'"
            ),
            "2",
            Duration::from_secs(30),
        )?;
        let sendinput_entries: Vec<_> = read_command_log()?
            .into_iter()
            .skip(log_before_sendinput)
            .filter(|e| e["kind"] == "SendInput")
            .collect();
        assert_eq!(
            sendinput_entries.len(),
            2,
            "SendInput 409 must retry via client::fresh (409 then 202): {sendinput_entries:?}"
        );
        assert_eq!(
            sendinput_entries[0]["expected_revision"], 0,
            "{sendinput_entries:?}"
        );
        assert_eq!(sendinput_entries[0]["status"], 409, "{sendinput_entries:?}");
        assert_eq!(
            sendinput_entries[0]["code"], "STALE_REVISION",
            "{sendinput_entries:?}"
        );
        assert!(
            sendinput_entries[1]["expected_revision"]
                .as_i64()
                .unwrap_or(0)
                > 0,
            "SendInput retry must use the refreshed revision: {sendinput_entries:?}"
        );
        assert_eq!(sendinput_entries[1]["status"], 202, "{sendinput_entries:?}");
        let id_first = sendinput_entries[0]["command_id"]
            .as_str()
            .ok_or("first command_id")?;
        let id_retry = sendinput_entries[1]["command_id"]
            .as_str()
            .ok_or("retry command_id")?;
        assert_ne!(
            id_first, id_retry,
            "SendInput retry must use a fresh UUID: {sendinput_entries:?}"
        );
        assert!(
            is_uuid_v4(id_first) && is_uuid_v4(id_retry),
            "a command id is a random UUID: {sendinput_entries:?}"
        );
        // Between the 409 and the second submission the client read the run again, and it resubmitted with the
        // revision that answer gave it: not a guess.
        let log = wire.log();
        let at = |id: &str| -> R<usize> {
            Ok(log
                .iter()
                .position(|e| e.asks()["command_id"] == id)
                .ok_or_else(|| format!("no request carried {id}"))?)
        };
        let (first, retry) = (at(id_first)?, at(id_retry)?);
        // Each of the two went out once, with its id as its key.
        let sent: Vec<String> = wire
            .commands("SendInput")
            .iter()
            .filter(|sent| sent.asks()["payload"]["text"] == "conflict-retry")
            .map(wire_id)
            .collect();
        assert_eq!(sent, [id_first, id_retry]);
        assert_eq!(
            (log[first].status(), log[retry].status()),
            (Some(409), Some(202))
        );
        let refused_at = log[first].answered.ok_or("the 409")?.0;
        let read = log[first..retry]
            .iter()
            .filter(|e| e.asked >= refused_at)
            .rfind(|e| e.is("GET", &format!("/v1/runs/{run}")) && e.status() == Some(200))
            .ok_or("no getRun between the 409 and the second SendInput")?
            .says();
        assert!(read["revision"].as_i64().is_some(), "{read}");
        assert_eq!(
            log[retry].asks()["expected_revision"],
            read["revision"],
            "the retry's revision is the one read after the 409"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM commands WHERE command_id = '{id_first}'"
            ))?,
            "0",
            "refused 409 command_id must not be accepted into commands"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM commands WHERE command_id = '{id_retry}'"
            ))?,
            "1",
            "retried 202 command_id must be accepted into commands"
        );

        // 4. Safe point settles pending PLAN -> BUILD becomes PLAN. Until then it is pending: the writer still runs, for
        // the rest of its 90 s, and the change must last as long.
        assert_eq!(world.query(&writer)?, "1", "the writer ended before step 4");
        assert_eq!(
            world.query(&format!("SELECT mode FROM runs WHERE run_id = '{run}'"))?,
            "BUILD"
        );
        let still = pty::snapshot(&pty.output(), rows, cols)?;
        assert!(
            still
                .lines()
                .next()
                .is_some_and(|top| top.contains("模式 BUILD · 待 PLAN")),
            "{still}"
        );
        // The screen is waited for first: when it says PLAN, the run's mode is PLAN already.
        let settled = pty::screen_until(&pty, rows, cols, Duration::from_secs(120), |screen| {
            screen.lines().next().is_some_and(|top| {
                top.contains("模式 PLAN") && !top.contains("待 PLAN") && !top.contains("待 BUILD")
            })
        })?;
        assert_eq!(
            world.query(&format!("SELECT mode FROM runs WHERE run_id = '{run}'"))?,
            "PLAN",
            "PLAN was on screen before the run was in it:\n{settled}"
        );
        // The safe point, by the committed order: the writer attempt's own end, then the change of mode.
        let last_of = |sql: &str| -> R<i64> {
            Ok(world
                .query(&format!(
                    "SELECT coalesce(max(e.seq), 0) FROM events e WHERE e.run_id = '{run}' AND {sql}"
                ))?
                .parse()?)
        };
        let writer_ended = last_of(&format!(
            "e.kind = 'attempt.moved' AND json_extract(e.payload_json, '$.from') = 'RUNNING' \
             AND json_extract(e.payload_json, '$.attempt_id') IN \
             (SELECT attempt_id FROM attempts WHERE task_id = '{run}-dev')"
        ))?;
        let changed = last_of("e.kind = 'run.mode_changed'")?;
        assert!(
            0 < writer_ended && writer_ended < changed,
            "the mode changed at #{changed}, the writer attempt left RUNNING at #{writer_ended}"
        );
        // Every frame from the request on, not two looks at the screen, and on each every place that says the mode.
        let asked_plan = wire.commands("SetMode")[0].drawn.ok_or("no 202")?;
        let requested = last_of("e.kind = 'run.mode_change_pending'")?;
        assert!(
            0 < requested && requested < changed,
            "{requested}, {changed}"
        );
        let (record, frames) = on_record(&pty, &times, rows, cols)?;
        let asked = frames.partition_point(|(drawn, _)| *drawn < asked_at);
        modes_as_read(&frames[asked..], asked_plan, requested, changed)?;
        ends_as_installed(&run, &record, &frames, &wire.log(), &ends(true)?)?;
        assert!(
            whole_row(&settled, &applied_line) && rejected_there(&settled),
            "{settled}"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;

        // 5. Re-attach a second client at H: must load committed inputs via GET /v1/runs/{run}/inputs
        //    and display the exact QUEUED→DELIVERED→APPLIED and QUEUED→REJECTED rows.
        let pty2 = Pty::new(rows, cols)?;
        wire.watch(pty2.len_probe());
        let entered = wire.log().len();
        let times2 = world.root().join("tui-times-2");
        let mut child2 = world.spawn_pty_with(
            &pty2,
            std::ffi::OsStr::new(world::HOH),
            &["attach", &run],
            true,
            &[("HOH_DEBUG_TUI_TIMES", times2.as_os_str())],
        )?;
        let reattached = pty::screen_until(&pty2, rows, cols, Duration::from_secs(20), |screen| {
            whole_row(screen, &applied_line) && whole_row(screen, &rejected_direct)
        })?;
        assert_eq!(modes_on(&reattached)?, ["PLAN"; 3], "{reattached}");
        // It shows inputs paged from GET /v1/runs/{run}/inputs: it was given them by no event.
        let (record, frames) = on_record(&pty2, &times2, rows, cols)?;
        ends_as_installed(
            &run,
            &record,
            &frames,
            &wire.log()[entered..],
            &ends(false)?,
        )?;
        never_back(frames.iter().map(|(_, frame)| frame.as_str()))?;

        // 6. An input with a boundary: a STEER to the developer, whose next Attempt would take it, rejected there when
        // the run is cancelled. Its row says the role, epoch, boundary and reason the host committed.
        let post = |id: &str, kind: &str, payload: serde_json::Value| {
            accept_command(&runtime, &host, &run, (id, kind, payload))
        };
        post(
            "steer-boundary",
            "SendInput",
            json!({"text": "next attempt only", "target_role": "developer", "input_kind": "STEER"}),
        )?;
        let steer = world.query(&format!(
            "SELECT input_id FROM input_queue WHERE run_id = '{run}' AND target_role = 'developer'"
        ))?;
        world.wait(
            &format!(
                "SELECT coalesce(json_extract(payload_json, '$.boundary'), '') FROM input_queue \
                 WHERE input_id = '{steer}'"
            ),
            "next_attempt",
            Duration::from_secs(20),
        )?;
        let developer_epoch = world.query(&format!(
            "SELECT max(role_epoch) FROM role_bindings WHERE run_id = '{run}' AND role = 'developer'"
        ))?;
        post(
            "cancel-boundary",
            "CancelRun",
            json!({"reason": "test_010_02 ends"}),
        )?;
        pty::screen_until(&pty2, rows, cols, Duration::from_secs(20), |screen| {
            whole_row(
                screen,
                &format!(
                    "输入 {steer} QUEUED→REJECTED role=developer epoch={developer_epoch} boundary=next_attempt reason=run_ended"
                ),
            )
        })?;
        signal(&child2, Signal::TERM)?;
        assert_eq!(exit_within(&mut child2, WAIT)?.code(), Some(143));
        pty2.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    drop(team);
    outcome
}

/// The answer to a command of another client, accepted. The host may commit between its getRun and the command: then, as
/// a client does, it reads again and sends a new command; any other answer but 202 fails.
fn accept_command(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    (id, kind, payload): (&str, &str, serde_json::Value),
) -> R<serde_json::Value> {
    let mut id = id.to_owned();
    for _ in 0..5 {
        let path = format!("/v1/runs/{run}");
        let (status, now) = runtime.block_on(world::exchange(host, "GET", &path, None))?;
        assert_eq!(status, 200, "{now}");
        let body = serde_json::json!({
            "schema_version": "1.0", "command_id": id, "idempotency_key": id,
            "expected_revision": now["revision"], "kind": kind, "run_id": run, "payload": payload,
        });
        let (status, answer) =
            runtime.block_on(world::exchange(host, "POST", "/v1/commands", Some(&body)))?;
        if status == 409 && answer["code"] == "STALE_REVISION" {
            id.push_str("-again");
            continue;
        }
        assert_eq!(status, 202, "{kind}: {answer}");
        return Ok(answer);
    }
    Err(format!("{kind}: the revision moved five times").into())
}

/// A Run at BUILD whose one write task runs until the test lets it end: what the scenes of the mode state share
/// (T04GA-R-300, T04GA-R-301). No step waits on a time: the writer ends by a file, the client is held at its debug holds.
#[cfg(debug_assertions)]
struct ModeScene<'a> {
    runtime: &'a tokio::runtime::Runtime,
    host: &'a hoh_app::host::Host,
    world: &'a world::World,
    run: String,
}

/// One client attached to the scene's Run.
#[cfg(debug_assertions)]
struct ModeClient {
    child: pty::Hoh,
    pty: Pty,
    holds: std::path::PathBuf,
    /// Where the output was when its first judged frame was on.
    from: usize,
}

#[cfg(debug_assertions)]
const SCENE: (u16, u16) = (36, 180);

/// Create the hold `name`, or let it go.
#[cfg(debug_assertions)]
fn hold(dir: &std::path::Path, name: &str, on: bool) -> R {
    let file = dir.join(name);
    if on {
        std::fs::write(file, b"1")?;
    } else {
        std::fs::remove_file(file)?;
    }
    Ok(())
}

/// The three places of a screen ([`modes_on`]) where the top bar says `text`: the bottom bar says only the mode in effect.
#[cfg(debug_assertions)]
fn mode_places(text: &str) -> [String; 3] {
    [text, text, text.split(' ').next().unwrap_or(text)].map(str::to_owned)
}

/// How a screen says a mode and the mode that waits.
#[cfg(debug_assertions)]
fn mode_text(mode: &str, waiting: &str) -> String {
    if waiting == mode {
        mode.to_owned()
    } else {
        format!("{mode} · 待 {waiting}")
    }
}

#[cfg(debug_assertions)]
impl ModeScene<'_> {
    /// The Run's mode events, in order: the seq, whether it took effect, the mode.
    fn events(&self) -> R<Vec<(i64, bool, String)>> {
        self.world
            .rows(&format!(
                "SELECT seq, kind, json_extract(payload_json, '$.to') AS new FROM events WHERE run_id = '{}' \
                 AND kind IN ('run.mode_changed', 'run.mode_change_pending') ORDER BY seq",
                self.run
            ))?
            .iter()
            .map(|row| {
                Ok((
                    row["seq"].as_i64().ok_or("seq")?,
                    row["kind"] == "run.mode_changed",
                    row["new"].as_str().ok_or("to")?.to_owned(),
                ))
            })
            .collect()
    }

    /// What a screen says at the beginning and after each mode event.
    fn said(&self) -> R<Vec<String>> {
        let mut mode = "BUILD".to_owned();
        let mut said = vec![mode.clone()];
        for (_, changed, to) in self.events()? {
            said.push(if changed {
                mode = to;
                mode.clone()
            } else {
                mode_text(&mode, &to)
            });
        }
        Ok(said)
    }

    /// getRun's answer, by a client of its own.
    fn answer(&self) -> R<serde_json::Value> {
        let path = format!("/v1/runs/{}", self.run);
        let (status, answer) = self
            .runtime
            .block_on(world::exchange(self.host, "GET", &path, None))?;
        assert_eq!(status, 200, "{answer}");
        Ok(answer)
    }

    /// Another client asks for `mode`; accepted.
    fn set(&self, id: &str, mode: &str) -> R {
        let payload = serde_json::json!({ "mode": mode });
        accept_command(self.runtime, self.host, &self.run, (id, "SetMode", payload))?;
        Ok(())
    }

    /// Whether the write task runs.
    fn writes(&self, count: &str) -> R {
        let running = format!(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{}' AND t.role = 'developer' AND a.state = 'RUNNING'",
            self.run
        );
        self.world.wait(&running, count, Duration::from_secs(20))
    }

    /// The write task ends, the mode that waits takes effect at that safe point, and the next attempt writes again.
    fn safe_point(&self, mode: &str) -> R {
        let release = self.world.root().join("writer-release");
        std::fs::write(&release, b"1")?;
        let now = format!("SELECT mode FROM runs WHERE run_id = '{}'", self.run);
        self.world.wait(&now, mode, Duration::from_secs(20))?;
        std::fs::remove_file(&release)?;
        self.writes("1")
    }

    /// `hoh attach` of the Run in a terminal of its own, with the holds `held` on from the start.
    fn attach(
        &self,
        name: &str,
        held: &[&str],
        more: &[(&str, &std::ffi::OsStr)],
    ) -> R<ModeClient> {
        let holds = self.world.root().join(format!("holds-{name}"));
        std::fs::create_dir(&holds)?;
        for point in held {
            hold(&holds, point, true)?;
        }
        let pty = Pty::new(SCENE.0, SCENE.1)?;
        let revision = holds.join("revision");
        let mut env = vec![
            ("HOH_DEBUG_HOLD_DIR", holds.as_os_str()),
            ("HOH_DEBUG_TUI_SETMODE_REVISION", revision.as_os_str()),
        ];
        env.extend_from_slice(more);
        let child = self.world.spawn_pty_with(
            &pty,
            std::ffi::OsStr::new(world::HOH),
            &["attach", &self.run],
            true,
            &env,
        )?;
        let mut client = ModeClient {
            child,
            pty,
            holds,
            from: 0,
        };
        client.until(|screen| {
            watermark_on(screen).is_some()
                && held
                    .iter()
                    .all(|point| client.holds.join(format!("{point}.reached")).exists())
        })?;
        client.from = client.pty.output().len();
        Ok(client)
    }

    /// Shift+Tab at `client`: the screen of the answer it read, and the mode of the row its command left in the database.
    /// The first command names an older revision: the host refuses it, and that answer is the newest the screen has. The
    /// second is let through.
    fn shift_tab(&self, client: &mut ModeClient) -> R<(String, String)> {
        let before = self.events()?.len();
        let now = self.answer()?;
        let read = now["watermark"].as_i64().ok_or("watermark")?;
        let older = now["revision"].as_i64().ok_or("revision")? - 1;
        let revision = client.holds.join("revision");
        std::fs::write(&revision, older.to_string())?;
        client.pty.send(b"\x1b[Z")?;
        let screen = client.until(|screen| {
            screen.contains("模式未切换：STALE_REVISION") && watermark_on(screen) >= Some(read)
        })?;
        assert_eq!(self.events()?.len(), before, "refused");
        std::fs::remove_file(&revision)?;
        Ok((screen, self.press(client)?))
    }

    /// One Shift+Tab at `client`, and the mode of the row its command left in the database.
    fn press(&self, client: &mut ModeClient) -> R<String> {
        let before = self.events()?.len();
        client.pty.send(b"\x1b[Z")?;
        let more = format!(
            "SELECT count(*) > {before} FROM events WHERE run_id = '{}' \
             AND kind IN ('run.mode_changed', 'run.mode_change_pending')",
            self.run
        );
        self.world.wait(&more, "1", WAIT)?;
        // One command: what it asked for, and that taking effect if the write task has just ended.
        let events = self.events()?;
        let new = &events[before..];
        let submitted = new[0].2.clone();
        assert!(
            matches!(new, [_] | [(_, false, _), (_, true, _)])
                && new.iter().all(|event| event.2 == submitted),
            "one command: {events:?}"
        );
        Ok(submitted)
    }

    /// Once everything has arrived, `client` says what the host does, and no frame before said a mode the Run was not
    /// in or went back to one; then it detaches.
    fn ends(&self, mut client: ModeClient) -> R {
        let last = self.events()?.last().ok_or("a mode event")?.0;
        let end = client.until(|screen| {
            status_seq(screen) >= Some(last)
                && watermark_on(screen) >= Some(last)
                && !screen.contains("载入中")
        })?;
        let said = self.said()?;
        let host = said.last().ok_or("said")?;
        assert_eq!(modes_on(&end)?, mode_places(host), "{end}");
        let mut at = 0;
        for (_, frame) in pty::frames_at(&client.pty.output(), client.from, SCENE.0, SCENE.1)? {
            let shown = modes_on(&frame)?;
            at = (at..said.len())
                .find(|n| shown == mode_places(&said[*n]))
                .ok_or_else(|| format!("{shown:?} after {at} of {said:?}:\n{frame}"))?;
        }
        client.pty.send(b"\x03")?;
        client.until(|screen| screen.contains("脱离"))?;
        client.pty.send(b"\r")?;
        let exit = exit_within(&mut client.child, WAIT)?;
        assert_eq!(exit.code(), Some(0));
        client.pty.drained(WAIT)
    }
}

#[cfg(debug_assertions)]
impl ModeClient {
    fn until(&self, want: impl Fn(&str) -> bool) -> R<String> {
        pty::screen_until(&self.pty, SCENE.0, SCENE.1, WAIT, want)
    }

    /// Wait until the top bar says `text` for the mode.
    fn says(&self, text: &str) -> R<String> {
        self.until(|screen| modes_on(screen).is_ok_and(|modes| modes[0] == text))
    }

    /// Type `line`, whose SetMode the host accepts.
    fn types(&mut self, line: &str) -> R {
        self.pty.send(format!("{line}\r").as_bytes())
    }
}

/// `scene` over a Run at BUILD whose write task runs.
#[cfg(debug_assertions)]
fn mode_scene(name: &str, scene: impl FnOnce(&ModeScene<'_>) -> R) -> R {
    use serde_json::json;
    let world = world::World::named(name)?;
    world.commit_project(&world::fixture_spec())?;
    let source = hoh_core::specindex::Source {
        path: "docs/spec/fixture.md".into(),
        bytes: std::fs::read(world.project().join("docs/spec/fixture.md"))?,
    };
    let team = world::Team::planning_with_review(
        world.project(),
        source,
        |turn| {
            if turn.state != "CREATED" {
                return Vec::new();
            }
            let mut decided = vec![json!({
                "kind": "record_assumption",
                "statement": "fixture 默认：沿用项目已批准的规格，不另作假设",
                "basis": "assumptions.world",
            })];
            decided.extend(world::steps("CREATED", "SPECIFYING"));
            decided.push(json!({
                "kind": "create_tasks",
                "plan": {"tasks": [{
                    "task_id": "held-writer", "title": "write", "role": "developer", "writer": true,
                    "depends_on": [], "requirement_ids": ["REQ-901"],
                }]},
            }));
            decided.push(world::transition("READY"));
            decided.push(world::transition("RUNNING"));
            decided
        },
        Some(Duration::from_secs(60)),
        Some(("held-writer".into(), world.root().join("writer-release"))),
        |_| world::Verdict::Pass,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let body = json!({
            "schema_version": "1.0", "command_id": "start-mode", "idempotency_key": "start-mode",
            "expected_revision": 0, "kind": "StartRun", "run_id": null,
            "payload": {"goal": "mode state", "mode": "BUILD", "interactive": true},
        });
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        world.staff(&run)?;
        let scene_of = ModeScene {
            runtime: &runtime,
            host: &host,
            world: &world,
            run,
        };
        scene_of.writes("1")?;
        assert_eq!(scene_of.answer()?["projection"]["mode"], "BUILD");
        scene(&scene_of)
    })();
    runtime.block_on(host.shutdown());
    drop(team);
    outcome
}

/// AC-010-02, T04GA-R-300. PLAN waits when the client attaches; with its stream held, another client asks for AUTO and
/// AUTO takes effect at the safe point. The answer read at Shift+Tab says so: AUTO, nothing waits, and PLAN is next.
#[cfg(debug_assertions)]
fn a_newer_answer_ends_what_waited(held: &str) -> R {
    mode_scene("mode-answer", |scene| {
        scene.set("first-plan", "PLAN")?;
        let mut client = scene.attach("a", &[held], &[])?;
        client.says("BUILD · 待 PLAN")?;
        scene.set("then-auto", "AUTO")?;
        scene.safe_point("AUTO")?;
        let (screen, submitted) = scene.shift_tab(&mut client)?;
        assert_eq!(
            (modes_on(&screen)?, submitted.as_str()),
            (mode_places("AUTO"), "PLAN"),
            "the screen, and the target Shift+Tab submitted; {:?}\n{screen}",
            scene.events()?
        );
        hold(&client.holds, held, false)?;
        scene.ends(client)
    })
}

/// The window that said PLAN waits is in before the newer answer.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_a_newer_answer_ends_what_the_window_said_waits() -> R {
    a_newer_answer_ends_what_waited("tx-tail")
}

/// The window comes after the newer answer.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_a_window_after_the_newer_answer_brings_nothing_back() -> R {
    a_newer_answer_ends_what_waited("tx-snapshot")
}

/// AC-010-02, T04GA-R-501. The same with no refusal before it: the screen still says BUILD and that PLAN waits when the
/// first Shift+Tab is pressed, and what is asked for is the mode after the host's AUTO.
#[cfg(debug_assertions)]
fn the_first_key_asks_for_the_next_of_the_hosts_mode(held: &str) -> R {
    mode_scene("mode-first", |scene| {
        scene.set("first-plan", "PLAN")?;
        let mut client = scene.attach("a", &[held], &[])?;
        client.says("BUILD · 待 PLAN")?;
        scene.set("then-auto", "AUTO")?;
        scene.safe_point("AUTO")?;
        assert_eq!(scene.press(&mut client)?, "PLAN", "{:?}", scene.events()?);
        client.says("AUTO · 待 PLAN")?;
        hold(&client.holds, held, false)?;
        scene.ends(client)
    })
}

/// The window that said PLAN waits is in before the key.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_the_first_key_after_the_window_goes_on_from_the_hosts_mode() -> R {
    the_first_key_asks_for_the_next_of_the_hosts_mode("tx-tail")
}

/// The window comes after the key.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_the_first_key_before_the_window_goes_on_from_the_hosts_mode() -> R {
    the_first_key_asks_for_the_next_of_the_hosts_mode("tx-snapshot")
}

/// AC-010-02, T04GA-R-301. The client asks for AUTO, then for PLAN, while its stream is held; then the event of the
/// first request arrives alone. PLAN still waits, and BUILD is next.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_a_late_event_of_an_older_request_takes_nothing_back() -> R {
    mode_scene("mode-late", |scene| {
        let gate = scene.world.root().join("link-gate");
        std::fs::write(&gate, b"1")?;
        let read = scene.answer()?["watermark"].as_i64().ok_or("watermark")?;
        let first = (read + 1).to_string();
        let mut client = scene.attach(
            "a",
            &["tx-tail"],
            &[
                ("HOH_DEBUG_TUI_LINK_GATE", gate.as_os_str()),
                ("HOH_DEBUG_TUI_DROP_AFTER_SEQ", first.as_ref()),
            ],
        )?;
        client.types("/auto")?;
        client.says("BUILD · 待 AUTO")?;
        client.types("/plan")?;
        client.says("BUILD · 待 PLAN")?;
        assert_eq!(scene.events()?[0].0, read + 1, "{:?}", scene.events()?);
        hold(&client.holds, "tx-tail", false)?;
        let late = client.until(|screen| status_seq(screen) == Some(read + 1))?;
        let (screen, submitted) = scene.shift_tab(&mut client)?;
        let waits = || mode_places("BUILD · 待 PLAN");
        assert_eq!(
            (modes_on(&late)?, modes_on(&screen)?, submitted.as_str()),
            (waits(), waits(), "BUILD"),
            "the screen of the late event, the one of Shift+Tab, and the target it submitted; {:?}\n{late}",
            scene.events()?
        );
        std::fs::remove_file(&gate)?;
        scene.ends(client)
    })
}

/// AC-010-02. Two clients of one Run, whose write task runs: one asks for PLAN, the other for BUILD again. Both say
/// BUILD and nothing else, and for both AUTO is next, also for the one that has not read an event of either.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_two_clients_go_to_plan_and_back_and_agree_on_the_next() -> R {
    mode_scene("mode-two", |scene| {
        let mut a = scene.attach("a", &["tx-tail"], &[])?;
        let mut b = scene.attach("b", &[], &[])?;
        a.types("/plan")?;
        a.says("BUILD · 待 PLAN")?;
        b.says("BUILD · 待 PLAN")?;
        b.types("/build")?;
        b.says("BUILD")?;
        let (screen, submitted) = scene.shift_tab(&mut a)?;
        assert_eq!(
            (modes_on(&screen)?, submitted.as_str()),
            (mode_places("BUILD"), "AUTO"),
            "the first client; {:?}\n{screen}",
            scene.events()?
        );
        hold(&a.holds, "tx-tail", false)?;
        a.says("BUILD · 待 AUTO")?;
        b.says("BUILD · 待 AUTO")?;
        a.types("/build")?;
        a.says("BUILD")?;
        // This one reads its events: its own request may be on the screen as soon as it is committed.
        let screen = b.says("BUILD")?;
        let (_, submitted) = scene.shift_tab(&mut b)?;
        assert_eq!(
            (modes_on(&screen)?, submitted.as_str()),
            (mode_places("BUILD"), "AUTO"),
            "the second client; {:?}\n{screen}",
            scene.events()?
        );
        a.says("BUILD · 待 AUTO")?;
        b.says("BUILD · 待 AUTO")?;
        scene.ends(a)?;
        scene.ends(b)
    })
}

/// AC-010-02, T04GA-R-400. Two clients of one Run at BUILD, whose write task runs. The first one presses Shift+Tab while
/// its worker is held at the end of a Timeline read; before its command is sent, the second one asks for PLAN. What is
/// next is decided by the one read the command is sent with, which says that PLAN waits: BUILD, not AUTO.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_shift_tab_goes_on_from_what_its_own_read_says() -> R {
    mode_scene("mode-read", |scene| {
        let mut a = scene.attach("a", &[], &[])?;
        let mut b = scene.attach("b", &[], &[])?;
        a.says("BUILD")?;
        b.says("BUILD")?;
        hold(&a.holds, "worker-effect", true)?;
        t010_palette(&mut a.pty, SCENE.0, SCENE.1, "Timeline 时间线")?;
        let reached = a.holds.join("worker-effect.reached");
        a.until(|screen| reached.exists() && screen.contains("Timeline Project"))?;
        a.pty.send(b"\x1b")?;
        a.until(|screen| {
            !screen.contains("Timeline Project")
                && modes_on(screen).is_ok()
                && !screen.contains("载入中")
        })?;
        a.from = a.pty.output().len();
        a.pty.send(b"\x1b[Z")?;
        a.until(|screen| screen.contains("你：切换模式"))?;
        assert_eq!(scene.events()?, [], "the worker is held");
        b.types("/plan")?;
        b.says("BUILD · 待 PLAN")?;
        a.says("BUILD · 待 PLAN")?;
        hold(&a.holds, "worker-effect", false)?;
        let both = format!(
            "SELECT count(*) FROM events WHERE run_id = '{}' AND kind = 'run.mode_change_pending'",
            scene.run
        );
        scene.world.wait(&both, "2", WAIT)?;
        let asked: Vec<_> = scene.events()?.into_iter().map(|event| event.2).collect();
        assert_eq!(
            asked,
            ["PLAN", "BUILD"],
            "the second client's, then Shift+Tab's"
        );
        let screen = a.until(|screen| screen.contains("SetMode BUILD 已受理"))?;
        assert_eq!(modes_on(&screen)?, mode_places("BUILD"), "{screen}");
        b.says("BUILD")?;
        scene.ends(a)?;
        scene.ends(b)
    })
}

/// Column slices of an ASCII fact. The status page wraps a fact on cell width, and a task id is ASCII.
fn task_fact_parts(fact: &str, cols: usize) -> Option<Vec<&str>> {
    if cols == 0 || !fact.is_ascii() {
        return None;
    }
    let mut parts = Vec::new();
    for chunk in fact.as_bytes().chunks(cols) {
        parts.push(std::str::from_utf8(chunk).ok()?);
    }
    Some(parts)
}

/// T06S4201-R-104: the fact's wrapped rows sit next to each other on one raw frame.
/// Deduplicated text drops a line that was already seen, so a seen line between the task's
/// rows is absent from that text and a concatenation of the remaining rows still matches.
fn task_fact_adjacent(screen: &str, fact: &str, cols: usize) -> bool {
    let Some(parts) = task_fact_parts(fact, cols) else {
        return false;
    };
    if parts.is_empty() {
        return false;
    }
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    lines
        .windows(parts.len())
        .any(|window| window.iter().zip(&parts).all(|(row, part)| *row == *part))
}

/// The status reader's deduplicated text, plus every raw frame it accepted.
/// Same open, scroll and close as [`pty::read_status_page_checked`].
fn status_page_with_frames(
    hold: &S4Hold<'_>,
    pty: &mut Pty,
    rows: u16,
    cols: u16,
) -> R<(String, Vec<String>)> {
    let check = || hold.check();
    let wait = Duration::from_secs(15);
    pty.send(&[0x10])?;
    pty::screen_until_checked(pty, rows, cols, wait, &check, |screen| {
        screen.contains("命令面板")
    })?;
    for label in ["> 团队", "> 聚焦", "> 分屏", "> 状态"] {
        pty.send(b"\x1b[B")?;
        pty::screen_until_checked(pty, rows, cols, wait, &check, |screen| {
            screen.contains("命令面板") && screen.contains(label)
        })?;
    }
    pty.send(b"\r")?;
    let mut screen = pty::screen_until_checked(pty, rows, cols, wait, &check, |screen| {
        screen.contains("mode ")
    })?;
    let mut frames = vec![screen.clone()];
    let mut seen: Vec<String> = Vec::new();
    let mut add = |text: &str| {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !seen.iter().any(|existing| existing == trimmed) {
                seen.push(trimmed.to_owned());
            }
        }
    };
    add(&screen);
    let mut reached_end = false;
    for _ in 1..=pty::STATUS_PAGE_MAX_ROWS {
        let (next, changed) = pty::scroll_step_checked(
            pty,
            rows,
            cols,
            b"\x1b[B",
            &screen,
            Duration::from_secs(5),
            &check,
        )?;
        screen = next;
        frames.push(screen.clone());
        add(&screen);
        if !changed {
            reached_end = true;
            break;
        }
    }
    if !reached_end {
        return Err(format!(
            "status page {rows}x{cols}: {} Down presses without reaching the end of the page",
            pty::STATUS_PAGE_MAX_ROWS
        )
        .into());
    }
    let last_status = screen;
    pty.send(b"\x1b")?;
    pty::screen_until_checked(pty, rows, cols, wait, &check, |screen| {
        screen != last_status
    })?;
    check()?;
    Ok((seen.join("\n"), frames))
}

/// M4A-1504 / AC-011-04. Real-producer proof of all four progress fact groups (`requirements`,
/// `blocked`, `open`, `reopened`) in both the 40×8 scrollable status page and the 1×1 ASCII
/// diagnosis, together with small-screen draft/input preservation, 120×32 restoration, removed
/// role marking, Ctrl+C detach, and zero write side effects.
#[test]
fn test_011_04_progress_facts_requirements_blocked_open_reopened() -> R {
    use serde_json::json;
    use std::time::Instant;
    let world = world::World::named("m4t06-01104")?;
    let spec = vec![
        world::Requirement {
            id: "REQ-901".to_owned(),
            title: "核心需求一".to_owned(),
            criteria: vec![world::Criterion {
                id: "AC-901-01".to_owned(),
                body: "核心需求一通过".to_owned(),
                test_id: "TEST-901-01".to_owned(),
                passes: true,
            }],
        },
        world::Requirement {
            id: "REQ-902".to_owned(),
            title: "核心需求二".to_owned(),
            criteria: vec![world::Criterion {
                id: "AC-902-01".to_owned(),
                body: "核心需求二未纳入".to_owned(),
                test_id: "TEST-902-01".to_owned(),
                passes: true,
            }],
        },
    ];
    let spec_sha = world.commit_project(&spec)?;
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "claude"),
            ("qa", "claude"),
            ("researcher", "pi"),
            ("reviewer", "claude"),
        ],
        "",
    )?;
    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix": "d1", "requirement_ids": ["REQ-901"]},
            {"suffix": "d2", "depends_on": ["d1"], "requirement_ids": ["REQ-901"]},
            {"suffix": "blk", "depends_on": ["d2"], "requirement_ids": ["REQ-901"]},
            {"suffix": "work", "depends_on": ["d2"], "requirement_ids": ["REQ-901"]},
        ]),
    )?;
    world.setting(
        &["developer", "tasks", "blk"],
        json!({"status": "BLOCKED", "commit": false}),
    )?;
    world.setting(
        &["developer", "tasks", "work"],
        json!({"hold_gate": "release-01104-work.gate"}),
    )?;
    world.setting(
        &["verifiers", "qa"],
        json!({"checks": ["check-ac-901-01"], "report": "PASS", "scope": ["AC-901-01"]}),
    )?;
    world.setting(
        &["verifiers", "reviewer"],
        json!({
            "report": "PASS",
            "scope": ["AC-901-01"],
            "turns": [
                {
                    "report": "FAIL",
                    "findings": [
                        {"id": "f-reopen", "severity": "high", "summary": "reopen-target-finding"}
                    ]
                },
                {
                    "report": "PASS",
                    "findings": [],
                    "confirmations": [{"issue_id": "$ISSUE:reopen-target-finding", "state": "RESOLVED", "observed": "verified fixed"}]
                },
                {
                    "report": "PASS",
                    "findings": [
                        {"id": "$ISSUE:reopen-target-finding", "severity": "low", "summary": "stay-open-finding"}
                    ]
                }
            ]
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let run = s4_approve_first_and_start_run(&runtime, &host, "s4-01104", "BUILD", &spec_sha)?;
        // Add and remove auditor through real ConfigureTeam + team_checkpoint.
        let team_rev = || -> R<i64> {
            Ok(world
                .query("SELECT coalesce(max(revision),0) FROM team_revisions")?
                .parse()?)
        };
        let configure = |key: &str, rev: i64, bindings: serde_json::Value| {
            json!({"schema_version":"1.0","command_id":key,"idempotency_key":key,
                "expected_revision":rev,"kind":"ConfigureTeam","run_id":null,
                "payload":{"bindings":bindings,"apply_at":"checkpoint"}})
        };
        let (st, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&configure(
                "add-auditor-01104",
                team_rev()?,
                json!({"auditor": {"agent": "pi", "prompt": "builtin:qa"}}),
            )),
        ))?;
        assert_eq!(st, 202, "{reply}");
        runtime.block_on(
            host.store()
                .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
        )?;
        let (st, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&configure(
                "remove-auditor-01104",
                team_rev()?,
                json!({"auditor": null}),
            )),
        ))?;
        assert_eq!(st, 202, "{reply}");
        runtime.block_on(
            host.store()
                .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
        )?;

        // Wait for d1/d2 ACCEPTED (1/2 accepted, open=1, reopened=1), blk BLOCKED (blocked=1),
        // and work RUNNING (parked on hold_gate), then wait for Commander supervision to settle
        // (FLAKE-17 / T06S4-105) before snapshotting revision & commands.
        let expected_task = format!("{run}-work");
        let expected_phase = "implement";
        let _snap = s4_wait_run(&runtime, &host, &run, Duration::from_secs(90), |s| {
            let p = &s["projection"]["progress"];
            let blocked_db = world
                .query(&format!(
                    "SELECT count(*) FROM tasks WHERE run_id='{run}' AND state='BLOCKED'"
                ))
                .unwrap_or_default();
            let running_work = world
                .query(&format!(
                    "SELECT count(*) FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
                     WHERE t.run_id='{run}' AND t.task_id='{expected_task}' \
                       AND t.state='RUNNING' AND a.state='RUNNING'"
                ))
                .unwrap_or_default();
            p["requirements_accepted"].as_i64() == Some(1)
                && p["requirements_total"].as_i64() == Some(2)
                && p["issues_open"].as_i64() == Some(1)
                && p["issues_reopened"].as_i64() == Some(1)
                && blocked_db == "1"
                && running_work == "1"
        })?;
        s4_await_quiescent(&world, &run, Some(&expected_task), 2, false)?;
        // The work gate stays closed through resize, menus, diagnosis and detach.
        let hold = S4Hold::capture(&world, &run)?;
        // Independent producer oracle from SQLite: the sole RUNNING task is <run>-work in phase implement.
        let db_running_task = world.query(&format!(
            "SELECT task_id FROM tasks WHERE run_id = '{run}' AND state = 'RUNNING'"
        ))?;
        assert_eq!(
            db_running_task, expected_task,
            "producer running task identity mismatch"
        );
        let revision = world.query(&format!("SELECT revision FROM runs WHERE run_id = '{run}'"))?;
        let commands = world.query("SELECT count(*) FROM commands")?;

        let watermark: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;

        let mut pty = Pty::new(24, 80)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        hold.screen_until(&pty, 24, 80, Duration::from_secs(20), |screen| {
            status_seq(screen).is_some_and(|seq| seq >= watermark)
        })?;
        pty.send("稿".as_bytes())?;
        hold.screen_until(&pty, 24, 80, WAIT, |screen| screen.contains('稿'))?;
        pty.send(&[0x0e])?;
        let anchored = hold.screen_until(&pty, 24, 80, WAIT, |screen| screen.contains("锚 "))?;
        assert!(
            !anchored.contains("event:m4t06-01104:"),
            "the directory name is not the anchor project:\n{anchored}"
        );
        let anchor = anchored
            .lines()
            .find_map(|line| line.split_once("锚 ").map(|(_, rest)| rest))
            .and_then(|rest| rest.split_whitespace().next())
            .ok_or("anchor")?
            .to_owned();
        assert!(
            anchor.ends_with("/1"),
            "expected anchor offset /1: {anchor}"
        );

        // The role selection of the fixture: developer's Focus, chosen at 80×24 with the draft and the anchor there.
        let focused = hold.focus_role(&mut pty, 24, 80, "developer")?;
        assert!(focused.contains("稿"), "{focused}");

        // 40×8 compact screen: preserve draft, accept input, open status page and verify all 4 real fact groups.
        let at_40x8 = pty.output().len();
        pty.resize(8, 40)?;
        let compact = hold.screen_until(&pty, 8, 40, WAIT, |screen| {
            screen.contains("窗口过小") && screen.contains("输入 / Ctrl+C退出")
        })?;
        assert!(!compact.contains("host 已连接"), "{compact}");
        pty.send(b"a")?;
        hold.screen_until(&pty, 8, 40, WAIT, |screen| screen.contains('a'))?;
        let (status_text, frames) = status_page_with_frames(&hold, &mut pty, 8, 40)?;
        // Each fact is a line of its own, whole: `blocked 1` is not a part of `blocked 12`.
        let says = |fact: &str| status_text.lines().any(|line| line == fact);
        assert!(says("mode BUILD"), "{status_text}");
        assert!(
            says(&format!("phase {expected_phase}")),
            "40x8 status page missing phase {expected_phase}:\n{status_text}"
        );
        let task_fact = format!("task {expected_task}");
        let task_rows = status_text
            .lines()
            .skip_while(|line| !line.starts_with("task "))
            .take(task_fact.len().div_ceil(40))
            .collect::<String>();
        assert_eq!(
            task_rows, task_fact,
            "40x8 status page must show the complete task:\n{status_text}"
        );
        assert!(
            task_fact.is_ascii()
                && frames
                    .iter()
                    .any(|frame| task_fact_adjacent(frame, &task_fact, 40)),
            "40x8 task rows must be adjacent on one raw frame:\n{status_text}"
        );
        assert!(
            says("requirements 1/2 accepted"),
            "AC-011-04 real requirements fact missing:\n{status_text}"
        );
        assert!(
            says("blocked 1"),
            "AC-011-04 real blocked fact missing:\n{status_text}"
        );
        assert!(
            says("open 1"),
            "AC-011-04 real open fact missing:\n{status_text}"
        );
        assert!(
            says("reopened 1"),
            "AC-011-04 real reopened fact missing:\n{status_text}"
        );
        for forbidden in [
            "phase unknown",
            "task unknown",
            "requirements unknown",
            "blocked unknown",
            "open unknown",
            "reopened unknown",
            "acceptance",
        ] {
            assert!(
                !status_text.contains(forbidden),
                "forbidden placeholder {forbidden} in status page:\n{status_text}"
            );
        }
        hold.screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("窗口过小"))?;

        // 1×1 tiny screen: ASCII "!", accept input, scroll full ASCII diagnosis and verify all 4 real groups.
        pty.drained(WAIT)?;
        drawn_within(&pty.output()[at_40x8..], 8, 40)?;
        let at_1x1 = pty.output().len();
        pty.resize(1, 1)?;
        let bang = hold.screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        assert!(bang.is_ascii(), "{bang}");
        pty.send(b"a")?;
        hold.screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        pty.send(&[0x10])?;
        let mut diagnosis = String::new();
        let first = hold.screen_until(&pty, 1, 1, WAIT, |screen| screen != "!")?;
        diagnosis.push(first.chars().next().unwrap_or(' '));
        while !diagnosis.contains("reopened=1") {
            if diagnosis.len() > 400 {
                return Err(format!("1x1 diagnosis did not reach reopened=1: {diagnosis}").into());
            }
            pty.send(b"\x1b[B")?;
            let previous = diagnosis.chars().last().unwrap_or(' ');
            let deadline = Instant::now() + Duration::from_millis(600);
            let shown = loop {
                hold.check()?;
                let shown = pty::snapshot(&pty.output(), 1, 1)?
                    .chars()
                    .next()
                    .unwrap_or(' ');
                if shown != previous || Instant::now() >= deadline {
                    break shown;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            hold.check()?;
            diagnosis.push(shown);
        }
        assert!(
            diagnosis.starts_with("small terminal/input/Ctrl+C exit"),
            "{diagnosis}"
        );
        assert!(diagnosis.is_ascii(), "{diagnosis}");
        // The whole text, from its first glyph to its last.
        assert_eq!(
            diagnosis,
            format!(
                "small terminal/input/Ctrl+C exit mode=BUILD phase={expected_phase} task={expected_task} \
                 requirements=1/2 blocked=1 open=1 reopened=1"
            )
        );
        assert!(
            diagnosis.contains(&format!("phase={expected_phase}")),
            "1x1 diagnosis missing phase={expected_phase} in {diagnosis}"
        );
        assert!(
            diagnosis.contains(&format!("task={expected_task}")),
            "1x1 diagnosis missing task={expected_task} in {diagnosis}"
        );
        for forbidden in [
            "phase=unknown",
            "task=unknown",
            "requirements=unknown",
            "blocked=unknown",
            "open=unknown",
            "reopened=unknown",
        ] {
            assert!(!diagnosis.contains(forbidden), "{forbidden} in {diagnosis}");
        }
        pty.send(b"\x1b")?;
        hold.screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;

        // 120×32 restoration: draft `稿aa`, anchor, the role still selected, then the removed role `auditor`, Ctrl+C
        // detach, zero writes.
        pty.drained(WAIT)?;
        drawn_within(&pty.output()[at_1x1..], 1, 1)?;
        let at_120x32 = pty.output().len();
        pty.resize(32, 120)?;
        let restored = hold.screen_until(&pty, 32, 120, Duration::from_secs(20), |screen| {
            screen.contains("稿aa") && screen.contains(&anchor)
        })?;
        assert!(!restored.contains("窗口过小"), "{restored}");
        assert!(
            restored.contains("聚焦 developer"),
            "the role selected at 80×24 is not the one shown after 40×8 and 1×1:\n{restored}"
        );
        let focused = hold.focus_role(&mut pty, 32, 120, "auditor")?;
        assert!(focused.contains("已移除"), "{focused}");
        assert!(focused.contains(&anchor), "{focused}");
        assert!(focused.contains("稿aa"), "{focused}");
        pty.drained(WAIT)?;
        drawn_within(&pty.output()[at_120x32..], 32, 120)?;

        // The last flow of each small size, to its very end: what it wrote is held to the bounds too.
        let at_40x8 = pty.output().len();
        pty.resize(8, 40)?;
        hold.screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("窗口过小"))?;
        pty.send(&[0x03])?;
        hold.screen_until(&pty, 8, 40, WAIT, |screen| !screen.contains("稿aa"))?;
        pty.send(&[0x03])?;
        hold.screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("脱离"))?;
        pty.send(b"\x1b")?;
        hold.screen_until(&pty, 8, 40, WAIT, |screen| {
            screen.contains("窗口过小") && !screen.contains("脱离")
        })?;
        pty.drained(WAIT)?;
        drawn_within(&pty.output()[at_40x8..], 8, 40)?;
        let at_1x1 = pty.output().len();
        pty.resize(1, 1)?;
        hold.screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        pty.send(&[0x03])?;
        pty.send(b"\r")?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(0));
        // Up to where it leaves the screen it drew on: what comes after is the shell's.
        pty.drained(WAIT)?;
        let output = pty.output();
        let left =
            find(&output, b"\x1b[?1049l", at_1x1).ok_or("the alternate screen was not left")?;
        drawn_within(&output[at_1x1..left], 1, 1)?;
        hold.check()?;
        assert_eq!(
            world.query(&format!("SELECT revision FROM runs WHERE run_id = '{run}'"))?,
            revision,
            "resize, status and detach must not change run revision"
        );
        assert_eq!(
            world.query("SELECT count(*) FROM commands")?,
            commands,
            "the shell must post nothing for resize, status, removed role or detach"
        );
        pty.drained(WAIT)?;
        Ok(())
    })();
    let _ = std::fs::write(world.fakes().join("release-01104-work.gate"), "go\n");
    runtime.block_on(host.shutdown());
    outcome
}

/// Small-terminal shell. A normal 80×24 shell has a draft and an anchor. 40×8 and 1×1 keep that
/// draft, accept one more grapheme each without submitting, and a removed role stays marked.
/// Ctrl+C at 40×8 and at 1×1 still reaches detach, and the status page scrolls. The four progress
/// facts are not asserted here (M4A-1504).
#[test]
fn small_terminal_keeps_draft_and_shows_the_shell() -> R {
    use serde_json::json;
    use std::time::Instant;
    let world = world::World::named("small-sh")?;
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "claude"),
            ("qa", "claude"),
            ("researcher", "claude"),
            ("reviewer", "codex"),
        ],
        "",
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-small","idempotency_key":"start-small",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"small terminal","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        let team_rev = || -> R<i64> {
            Ok(world
                .query("SELECT coalesce(max(revision),0) FROM team_revisions")?
                .parse()?)
        };
        let configure = |key: &str, rev: i64, bindings: serde_json::Value| {
            json!({"schema_version":"1.0","command_id":key,"idempotency_key":key,
                "expected_revision":rev,"kind":"ConfigureTeam","run_id":null,
                "payload":{"bindings":bindings,"apply_at":"checkpoint"}})
        };
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&configure(
                "add-auditor",
                team_rev()?,
                json!({"auditor": {"agent": "pi", "prompt": "builtin:qa"}}),
            )),
        ))?;
        assert_eq!(status, 202, "{reply}");
        runtime.block_on(
            host.store()
                .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
        )?;
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&configure(
                "remove-auditor",
                team_rev()?,
                json!({"auditor": null}),
            )),
        ))?;
        assert_eq!(status, 202, "{reply}");
        runtime.block_on(
            host.store()
                .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
        )?;
        let end = Instant::now() + Duration::from_secs(10);
        let state = loop {
            let (status, snapshot) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{run}"),
                None,
            ))?;
            assert_eq!(status, 200, "{snapshot}");
            let removed = snapshot["projection"]["team"]
                .as_array()
                .and_then(|team| team.iter().find(|member| member["role"] == "auditor"))
                .is_some_and(|member| member["removed"] == true);
            if removed {
                break snapshot["state"].as_str().unwrap_or("unknown").to_owned();
            }
            if Instant::now() > end {
                return Err(format!("auditor was not removed: {snapshot}").into());
            }
            runtime.block_on(
                host.store()
                    .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
            )?;
            std::thread::sleep(Duration::from_millis(50));
        };
        let project_id = world.query("SELECT project_id FROM projects")?;
        assert_ne!(
            project_id, "small-sh",
            "the anchor project is not the directory name"
        );
        let revision = world.query(&format!("SELECT revision FROM runs WHERE run_id = '{run}'"))?;
        let commands = world.query("SELECT count(*) FROM commands")?;
        let (rows, cols) = (24u16, 80u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen
                .lines()
                .next()
                .is_some_and(|top| top.contains("small-sh"))
        })?;
        // Role list, then back to the Workspace before the draft.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.contains("commander")
        })?;
        // A lone Esc. The next bytes must not follow in the same read, or the decoder takes Esc+byte as Alt.
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| !screen.contains("团队 ·"))?;
        pty.send("稿".as_bytes())?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains("稿"))?;
        pty.send(&[0x0e])?;
        let prefix = format!("event:{project_id}:");
        let anchored =
            pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains(&prefix))?;
        assert!(
            !anchored.contains("event:small-sh:"),
            "the directory name is not the anchor project:\n{anchored}"
        );
        let anchor = anchored
            .split_whitespace()
            .find(|word| word.starts_with(&prefix))
            .ok_or("anchor")?
            .to_owned();
        pty.resize(8, 40)?;
        let compact = pty::screen_until(&pty, 8, 40, WAIT, |screen| {
            screen.contains("窗口过小") && screen.contains("输入 / Ctrl+C退出")
        })?;
        assert!(!compact.contains("host 已连接"), "{compact}");
        pty.send(b"a")?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| screen.contains('a'))?;
        pty.send(&[0x10])?;
        for _ in 0..4 {
            pty.send(b"\x1b[B")?;
        }
        pty.send(b"\r")?;
        let status = pty::screen_until(&pty, 8, 40, Duration::from_secs(20), |screen| {
            screen.contains("mode BUILD") && screen.contains(&format!("phase {state}"))
        })?;
        for field in ["mode BUILD", &format!("phase {state}"), "task unknown"] {
            assert!(status.contains(field), "{field} in {status}");
        }
        assert!(
            !status.contains("acceptance"),
            "n/m is not acceptance.accepted/total: {status}"
        );
        // One Down drops the first fact. mode/phase/task are the scroll landmarks; the four
        // progress facts stay unknown and are not a pass (M4A-1504).
        pty.send(b"\x1b[B")?;
        let scrolled = pty::screen_until(&pty, 8, 40, Duration::from_secs(20), |screen| {
            !screen.contains("mode BUILD") && screen.contains(&format!("phase {state}"))
        })?;
        assert!(
            scrolled.contains("task unknown"),
            "scrolling keeps the task fact: {scrolled}"
        );
        pty.send(b"\x1b[A")?;
        pty::screen_until(&pty, 8, 40, Duration::from_secs(20), |screen| {
            screen.contains("mode BUILD") && screen.contains(&format!("phase {state}"))
        })?;
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("窗口过小"))?;
        pty.resize(1, 1)?;
        let bang = pty::screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        assert!(bang.is_ascii(), "{bang}");
        pty.send(b"a")?;
        pty::screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        pty.send(&[0x10])?;
        let mut diagnosis = String::new();
        let first = pty::screen_until(&pty, 1, 1, WAIT, |screen| screen != "!")?;
        diagnosis.push(first.chars().next().unwrap_or(' '));
        while !diagnosis.contains("reopened=0") {
            if diagnosis.len() > 400 {
                return Err(format!("diagnosis did not finish: {diagnosis}").into());
            }
            pty.send(b"\x1b[B")?;
            let previous = diagnosis.chars().last().unwrap_or(' ');
            let deadline = Instant::now() + Duration::from_millis(600);
            let shown = loop {
                let shown = pty::snapshot(&pty.output(), 1, 1)?
                    .chars()
                    .next()
                    .unwrap_or(' ');
                if shown != previous || Instant::now() >= deadline {
                    break shown;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            diagnosis.push(shown);
        }
        assert!(
            diagnosis.starts_with("small terminal/input/Ctrl+C exit"),
            "{diagnosis}"
        );
        assert!(diagnosis.is_ascii(), "{diagnosis}");
        // The scroll stops on the current diagnosis tail. The four progress facts are not
        // asserted here; test_011_04 holds them and stays ignored (M4A-1504).
        for field in ["mode=BUILD", &format!("phase={state}"), "task=unknown"] {
            assert!(diagnosis.contains(field), "{field} in {diagnosis}");
        }
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        pty.resize(32, 120)?;
        let restored = pty::screen_until(&pty, 32, 120, Duration::from_secs(20), |screen| {
            screen.contains("稿aa") && screen.contains(&anchor)
        })?;
        assert!(!restored.contains("窗口过小"), "{restored}");
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        for _ in 0..6 {
            pty.send(b"\x1b[B")?;
        }
        let marked = pty::screen_until(&pty, 32, 120, WAIT, |screen| {
            screen.contains("> auditor") && screen.contains("已移除")
        })?;
        assert!(marked.contains("已移除"), "{marked}");
        pty.send(b"\r")?;
        let focused = pty::screen_until(&pty, 32, 120, WAIT, |screen| {
            screen.contains("聚焦 auditor") && screen.contains("已移除")
        })?;
        assert!(focused.contains(&anchor), "{focused}");
        assert!(focused.contains("稿aa"), "{focused}");
        // Ctrl+C reaches detach at 40×8, not only after the frame is large again.
        pty.resize(8, 40)?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("窗口过小"))?;
        pty.send(&[0x03])?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| !screen.contains("稿aa"))?;
        pty.send(&[0x03])?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| screen.contains("脱离"))?;
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, 8, 40, WAIT, |screen| {
            screen.contains("窗口过小") && !screen.contains("脱离")
        })?;
        // 1×1 still shows only "!". Ctrl+C then Enter confirms detach.
        pty.resize(1, 1)?;
        pty::screen_until(&pty, 1, 1, WAIT, |screen| screen == "!")?;
        pty.send(&[0x03])?;
        pty.send(b"\r")?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(0));
        assert_eq!(
            world.query(&format!("SELECT revision FROM runs WHERE run_id = '{run}'"))?,
            revision,
            "resize, status and detach must not change the run revision"
        );
        assert_eq!(
            world.query("SELECT count(*) FROM commands")?,
            commands,
            "the shell posts nothing for resize, status, the removed role or detach"
        );
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// The seq the status bar is counting (`事件 N · #seq`). None until that bar is drawn.
fn status_seq(screen: &str) -> Option<i64> {
    screen.lines().find_map(|line| {
        let rest = line.split_once("事件 ")?.1;
        let num = rest.split_once(" · #")?.1;
        num.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .ok()
    })
}

/// The snapshot's watermark on the status line (`│ H<n>`).
fn watermark_on(screen: &str) -> Option<i64> {
    screen.lines().find_map(|line| {
        let digits: String = line
            .split_once("│ H")?
            .1
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

/// M4A-001. A 24×120 Workspace body is 21 rows. Thirty accepted inputs are more than that.
/// After they are on the client, the newest message and an unknown-command error stay visible.
#[test]
fn m4a_001_pty_command_error_stays_visible_past_a_screen_of_inputs() -> R {
    use serde_json::json;
    let world = world::World::named("m4a001")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-overflow","idempotency_key":"start-overflow",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"overflow","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        for i in 0..30 {
            let (_, snapshot) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{run}"),
                None,
            ))?;
            let command = json!({"schema_version":"1.0","command_id":format!("input-{i}"),
                "idempotency_key":format!("input-{i}"),"expected_revision":snapshot["revision"],
                "kind":"SendInput","run_id":run,
                "payload":{"text":format!("queued-{i}"),"target_role":null,"input_kind":"ASK"}});
            let (status, reply) = runtime.block_on(world::exchange(
                &host,
                "POST",
                "/v1/commands",
                Some(&command),
            ))?;
            assert_eq!(status, 202, "{reply}");
        }
        let queued = world.query(&format!(
            "SELECT count(*) FROM input_queue WHERE run_id = '{run}'"
        ))?;
        assert_eq!(queued, "30", "the body cannot show thirty input rows");
        let watermark: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        let (rows, cols) = (24u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, Duration::from_secs(20), |screen| {
            status_seq(screen).is_some_and(|seq| seq >= watermark)
        })?;
        pty.send(b"/missing-command\rDRAFT_BARRIER")?;
        let shown = pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.contains("DRAFT_BARRIER")
        })?;
        assert!(
            shown.contains("你：/missing-command"),
            "latest message is not on screen:\n{shown}"
        );
        assert!(
            shown.contains("未知命令"),
            "command error is not on screen:\n{shown}"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// M4A-002. Team draws under the slash menu. `/plan` then Enter submits one SetMode.
#[test]
fn test_007_01_pty_team_slash_enter_submits_setmode() -> R {
    use serde_json::json;
    let world = world::World::named("m4a002")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-slash","idempotency_key":"start-slash",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"team slash","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        let (rows, cols) = (24u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen
                .lines()
                .next()
                .is_some_and(|top| top.contains("模式 BUILD"))
        })?;
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains("团队 ·"))?;
        pty.send(b"/plan")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.contains("> /plan") && screen.contains("Enter 执行")
        })?;
        pty.send(b"\r")?;
        let shown = pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen
                .lines()
                .next()
                .is_some_and(|top| top.contains("模式 PLAN"))
        })?;
        assert_eq!(
            world.query("SELECT count(*) FROM commands WHERE kind = 'SetMode'")?,
            "1",
            "Enter did not run SetMode:\n{shown}"
        );
        assert!(
            !shown.contains("聚焦内容为空"),
            "Enter focused a member:\n{shown}"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// M4A-050. At 26×120 (120×24 before T06 S4: its statusline takes two rows at 120 columns, so 26
/// rows keep the 21-row body) a long wrapped message must not push a later short command error
/// off the body. PageUp reaches the head of that message; PageDown returns to the error.
#[test]
fn m4a_050_pty_wrapped_message_keeps_command_error_visible() -> R {
    use serde_json::json;
    let world = world::World::named("m4a050")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let body = json!({"schema_version":"1.0","command_id":"start-wrap","idempotency_key":"start-wrap",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"wrap","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        for i in 0..30 {
            let (_, snapshot) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{run}"),
                None,
            ))?;
            let command = json!({"schema_version":"1.0","command_id":format!("wrap-input-{i}"),
                "idempotency_key":format!("wrap-input-{i}"),"expected_revision":snapshot["revision"],
                "kind":"SendInput","run_id":run,
                "payload":{"text":format!("queued-{i}"),"target_role":null,"input_kind":"ASK"}});
            let (status, reply) = runtime.block_on(world::exchange(
                &host,
                "POST",
                "/v1/commands",
                Some(&command),
            ))?;
            assert_eq!(status, 202, "{reply}");
        }
        let watermark: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        // 26×120 restores the 21-row body this page arithmetic uses. At 120 columns the S4
        // statusline is two rows (mandatory facts, then budget: the mandatory line is about 110
        // cells and budget does not fit beside it). Chrome is that pair plus the top bar, the
        // editor and the event line: 26 − 5 = 21. No team band below 30 rows (docs/03).
        let (rows, cols) = (26u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, Duration::from_secs(20), |screen| {
            status_seq(screen).is_some_and(|seq| seq >= watermark)
        })?;
        let mut burst = format!("OLD_HEAD{}", "x".repeat(3000)).into_bytes();
        burst.extend_from_slice(b"\r/nope\rDRAFT_BARRIER");
        pty.send(&burst)?;
        let shown = pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen.contains("DRAFT_BARRIER")
        })?;
        assert!(
            shown.contains("未知命令") && !shown.contains("OLD_HEAD"),
            "a wrapped message hid the command error or kept its head on screen:\n{shown}"
        );
        // Exactly two PageUps (M4T02S4-115), computed from the fixture. The run is BLOCKED on
        // its spec question, so the question block (5 rows) and the `/nope` exchange (2 rows)
        // leave 14 of the 21 body rows to scroll: a page is 14 rows. OLD_HEAD's settled block
        // is 26 rows (3012 cells at 120). Below it are R more rows: its receipt, the input rows
        // the cap keeps (31 queued inputs: the fixture's 30 and OLD_HEAD) and OLD_HEAD's live
        // notices, so 3 <= R <= 14 and its first row is 26 + R (29..40) rows above the end.
        // After one PageUp the window holds rows 15..28 from the end, after two rows 29..42.
        let quiet: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            status_seq(screen).is_some_and(|seq| seq >= quiet)
        })?;
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM input_queue WHERE run_id = '{run}'"
            ))?,
            "31",
            "the fixture's input count the page arithmetic uses"
        );
        let x_rows = |s: &str| {
            s.lines()
                .filter(|line| !line.is_empty() && line.chars().all(|c| c == 'x'))
                .count()
        };
        pty.send_and_wait_until_read(&child, b"\x1b[5~", WAIT)?;
        let one = pty::screen_until(&pty, rows, cols, WAIT, |s| x_rows(s) >= 14)?;
        assert!(
            !one.contains("OLD_HEAD"),
            "one PageUp already reached the head, the count is not two:\n{one}"
        );
        pty.send_and_wait_until_read(&child, b"\x1b[5~", WAIT)?;
        let older = pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("OLD_HEAD"))?;
        assert!(
            older.contains("OLD_HEAD"),
            "two PageUps did not reach the wrapped message:\n{older}"
        );
        pty.send_and_wait_until_read(&child, b"\x1b[6~", WAIT)?;
        let tail = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("未知命令") && !s.contains("OLD_HEAD")
        })?;
        assert!(
            tail.contains("未知命令") && !tail.contains("OLD_HEAD"),
            "PageDown did not return to the command error:\n{tail}"
        );
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// M4A-051. `/resume` from Team and from the Focus picker draws the Run picker on top, and that
/// picker owns Down and Enter (attach), not the layer it was opened from.
#[test]
fn test_007_01_pty_resume_picker_owns_enter_from_team_and_focus() -> R {
    use serde_json::json;
    let world = world::World::named("m4a051")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let start = |key: &str, goal: &str| -> R<String> {
            let body = json!({"schema_version":"1.0","command_id":key,"idempotency_key":key,
                "expected_revision":0,"kind":"StartRun","run_id":null,
                "payload":{"goal":goal,"mode":"BUILD","interactive":true}});
            let (status, accepted) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            assert_eq!(status, 202, "{accepted}");
            let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
            world.staff(&run)?;
            Ok(run)
        };
        let first = start("start-older", "older")?;
        let second = start("start-newer", "newer")?;
        let (rows, cols) = (24u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &second])?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| {
            screen
                .lines()
                .next()
                .is_some_and(|top| top.contains(&second))
        })?;
        // Attach whichever run is not current. Down must move the picker; Enter must attach.
        let attach_other = |pty: &mut Pty, current: &str| -> R<String> {
            let other = if current == first {
                second.as_str()
            } else {
                first.as_str()
            };
            let current8 = &current[..8];
            let other8 = &other[..8];
            let opened = pty::screen_until(pty, rows, cols, WAIT, |screen| {
                screen.contains("选择 Run · Enter 附着")
            })?;
            assert!(
                !opened.contains("团队 ·") && !opened.contains("选择聚焦"),
                "the run picker is not the visible layer:\n{opened}"
            );
            if opened.contains(&format!("> {current8}")) {
                pty.send(b"\x1b[B")?;
                let moved = pty::screen_until(pty, rows, cols, WAIT, |screen| {
                    screen.contains(&format!("> {other8}"))
                })?;
                assert!(
                    !moved.contains(&format!("> {current8}")),
                    "Down did not leave the attached run:\n{moved}"
                );
            } else {
                assert!(
                    opened.contains(&format!("> {other8}")),
                    "neither run is selected:\n{opened}"
                );
                pty.send(b"\x1b[B")?;
                pty::screen_until(pty, rows, cols, WAIT, |screen| {
                    screen.contains(&format!("> {current8}"))
                })?;
                pty.send(b"\x1b[A")?;
                let back = pty::screen_until(pty, rows, cols, WAIT, |screen| {
                    screen.contains(&format!("> {other8}"))
                })?;
                assert!(
                    !back.contains(&format!("> {current8}")),
                    "Up did not return to the other run:\n{back}"
                );
            }
            pty.send(b"\r")?;
            let attached = pty::screen_until(pty, rows, cols, WAIT, |screen| {
                screen.lines().next().is_some_and(|top| top.contains(other))
            })?;
            assert!(
                !attached.contains("选择 Run · Enter 附着"),
                "Enter left the picker open:\n{attached}"
            );
            Ok(other.to_owned())
        };
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains("团队 ·"))?;
        pty.send(b"/resume\r")?;
        let current = attach_other(&mut pty, &second)?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains("团队 ·"))?;
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains("选择聚焦"))?;
        pty.send(b"/resume\r")?;
        attach_other(&mut pty, &current)?;
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// Four at a time: these PTY tests share nothing (each has a project, a home and a host of its own), but each keeps a host
/// and a TUI at work and looks at them in bounded times.
#[cfg(debug_assertions)]
fn s4_slot() -> S4Slot {
    let poisoned = std::sync::PoisonError::into_inner;
    let mut taken = S4_TAKEN.lock().unwrap_or_else(poisoned);
    while *taken == 4 {
        taken = S4_FREED.wait(taken).unwrap_or_else(poisoned);
    }
    *taken += 1;
    S4Slot
}

#[cfg(debug_assertions)]
static S4_TAKEN: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
#[cfg(debug_assertions)]
static S4_FREED: std::sync::Condvar = std::sync::Condvar::new();

/// One of the four, given back when dropped, a panic's unwind included.
#[cfg(debug_assertions)]
struct S4Slot;

#[cfg(debug_assertions)]
impl Drop for S4Slot {
    fn drop(&mut self) {
        *S4_TAKEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        S4_FREED.notify_one();
    }
}

#[cfg(debug_assertions)]
fn s4_status_line(screen: &str) -> String {
    screen
        .lines()
        .rev()
        .find(|line| line.contains("事件"))
        .unwrap_or("")
        .to_owned()
}

#[cfg(debug_assertions)]
fn s4_seqs(path: &Path) -> R<Vec<i64>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text
            .lines()
            .filter_map(|line| line.trim().parse::<i64>().ok())
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// AC-010-03 G1/W1/T1/T6. Attach at H=100 with draft「继续核对」, apply 105, drop the stream,
/// let the host reach 110 while the reader is held, then reconnect. 105 is delivered again and
/// drawn once. The reader is held again right after that redelivery: the stream is up and 105
/// is applied, and the status must still say `#105 · stale` (M4T02S4-102). The draft stays.
/// Reconnect and the snapshot read do not POST a user command.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_stale_keeps_the_draft_until_110_and_dedupes_105() -> R {
    s4_stale_scenario(false)
}

/// AC-010-03 T1 with another run (M4T02S4-101, experiment E1). Run R2 commits seq 111 after R's
/// last event 110, so getRun's project-wide watermark is 111. Stale still ends once R's own
/// stream has delivered everything up to the reconnect point: `#110`, not stale.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_stale_clears_at_this_runs_110_when_another_run_commits_111() -> R {
    s4_stale_scenario(true)
}

/// The stale scenario. `other_run_last` commits run R2's event at 111 after R's 110.
#[cfg(debug_assertions)]
fn s4_stale_scenario(other_run_last: bool) -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-stale-")
        .tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(&home)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _daemons = Daemons(project.clone());
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    // An assertion that panics still shuts the in-process host down (M4T02S4-203).
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
            "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
               ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z'),
               ('R2', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
        )?;
        let project_id = scalar(&project, "SELECT project_id FROM projects")?;
        let store = host.store();
        // An idle host can still commit one startup event. Wait until the seq stops moving,
        // then pad to exactly 100 so attach's H is the scenario's watermark.
        let stable_max = |store: &hoh_core::persistence::Store| -> R<i64> {
            let mut last = store.reader()?.max_seq()?;
            let mut still = 0u32;
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(40));
                let now = store.reader()?.max_seq()?;
                if now == last {
                    still += 1;
                    if still >= 5 {
                        return Ok(now);
                    }
                } else {
                    last = now;
                    still = 0;
                }
            }
            Ok(last)
        };
        let mut now = stable_max(store)?;
        let mut n = 0u32;
        while now < 100 {
            n += 1;
            // A registered kind. An unknown kind makes the UI index append runner.diagnostic
            // and the watermark jumps past the scenario's H.
            let committed = runtime.block_on(store.commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: project_id.clone(),
                    event_id: format!("s4-pad-{now}-{n}"),
                    run_id: Some("R".to_owned()),
                    kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                    payload: serde_json::json!({"text": format!("pad-{n}"), "speaker": "system"}),
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            }))?;
            let seq = committed.event_seqs.first().copied().unwrap_or(0);
            now = store.reader()?.max_seq()?;
            if seq > 100 || now > 100 {
                let kinds = scalar(
                    &project,
                    "SELECT group_concat(seq || ':' || kind, ' ') FROM events",
                )?;
                return Err(format!("pad overshot seq={seq} max={now}: {kinds}").into());
            }
        }
        let h = stable_max(store)?;
        if h != 100 {
            let kinds = scalar(
                &project,
                "SELECT group_concat(seq || ':' || kind, ' ') FROM events",
            )?;
            return Err(format!("attach watermark moved to {h}: {kinds}").into());
        }
        let gate = dir.path().join("link.gate");
        std::fs::write(&gate, b"hold")?;
        let replay_gate = dir.path().join("replay.gate");
        let replay_s = replay_gate.display().to_string();
        let seqs = dir.path().join("seqs.txt");
        let commands = dir.path().join("commands.txt");
        let command_log = dir.path().join("command-log.txt");
        let gate_s = gate.display().to_string();
        let seqs_s = seqs.display().to_string();
        let commands_s = commands.display().to_string();
        let log_s = command_log.display().to_string();
        let mut s = open_attach_with(
            &project,
            &home,
            &[
                ("HOH_DEBUG_TUI_DROP_AFTER_SEQ", "105"),
                ("HOH_DEBUG_TUI_LINK_GATE", &gate_s),
                ("HOH_DEBUG_TUI_REPLAY_GATE", &replay_s),
                ("HOH_DEBUG_TUI_SEQS", &seqs_s),
                ("HOH_DEBUG_TUI_COMMANDS", &commands_s),
                ("HOH_DEBUG_TUI_COMMAND_LOG", &log_s),
            ],
        )?;
        // Fresh attach replays seq 1..=H (REQ-005). Wait until that replay has caught H
        // before the draft is typed. Reconnect still must not draw 105 twice.
        let attached = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(30), |screen| {
            s4_status_line(screen).contains("#100")
        })?;
        assert!(
            !s4_status_line(&attached).contains("stale"),
            "attach at H is not stale:\n{attached}"
        );
        s.pty.send("继续核对".as_bytes())?;
        pty::screen_until(&s.pty, 30, 100, WAIT, |screen| screen.contains("继续核对"))?;
        let mark = |next: i64| -> R<i64> {
            let committed = runtime.block_on(store.commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: project_id.clone(),
                    event_id: format!("s4-mark-{next}"),
                    run_id: Some("R".to_owned()),
                    kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                    payload: serde_json::json!({
                        "text": format!("mark-{next}"),
                        "speaker": "system"
                    }),
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            }))?;
            let seq = committed.event_seqs.first().copied().unwrap_or(0);
            if seq != next {
                let kinds = scalar(
                    &project,
                    "SELECT group_concat(seq || ':' || kind, ' ') FROM events WHERE seq > 95",
                )?;
                return Err(format!("wanted mark {next}, committed {seq}: {kinds}").into());
            }
            Ok(seq)
        };
        for next in 101..=105 {
            mark(next)?;
        }
        let dropped = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            let status = s4_status_line(screen);
            screen.contains("mark-105")
                && screen.contains("继续核对")
                && status.contains("#105")
                && status.contains("stale")
        })?;
        assert_eq!(
            dropped.matches("mark-105").count(),
            1,
            "105 drawn once before the replay:\n{dropped}"
        );
        let seen = s4_seqs(&seqs)?;
        assert!(seen.contains(&105), "reader saw 105: {seen:?}");
        assert!(
            seen.iter().all(|seq| *seq <= 105),
            "the gate holds the reader: {seen:?}"
        );
        assert_eq!(
            scalar(&project, "SELECT count(*) FROM commands")?,
            "0",
            "no user command before the gap"
        );
        for next in 106..=110 {
            mark(next)?;
        }
        let top = if other_run_last {
            let committed = runtime.block_on(store.commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: project_id.clone(),
                    event_id: "s4-other-run-111".to_owned(),
                    run_id: Some("R2".to_owned()),
                    kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                    payload: serde_json::json!({"text": "other-111", "speaker": "system"}),
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            }))?;
            assert_eq!(committed.event_seqs.first().copied(), Some(111));
            "111"
        } else {
            "110"
        };
        assert_eq!(
            scalar(&project, "SELECT coalesce(max(seq),0) FROM events")?,
            top
        );
        std::thread::sleep(Duration::from_millis(400));
        let held = pty::snapshot(&s.pty.output(), 30, 100)?;
        let held_status = s4_status_line(&held);
        assert!(
            held_status.contains("stale") && held_status.contains("#105"),
            "110 is committed while the reader is held:\n{held}"
        );
        assert!(
            !held.contains("mark-110"),
            "the held reader has not drawn 110:\n{held}"
        );
        assert!(
            held.contains("继续核对"),
            "draft stays while stale:\n{held}"
        );
        assert!(
            s4_seqs(&seqs)?.iter().all(|seq| *seq <= 105),
            "no seq past 105 until the gate opens"
        );
        // Hold the reconnected reader right after it passes on the redelivered 105.
        std::fs::write(&replay_gate, b"hold")?;
        std::fs::remove_file(&gate)?;
        let redelivered = std::time::Instant::now() + Duration::from_secs(20);
        while s4_seqs(&seqs)?.iter().filter(|seq| **seq == 105).count() < 2 {
            if std::time::Instant::now() >= redelivered {
                return Err(format!("105 was not redelivered: {:?}", s4_seqs(&seqs)?).into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The stream is up and 105 is applied again. Wait a while for any frame that would
        // drop stale on reconnect alone, then require stale at #105 (M4T02S4-102).
        std::thread::sleep(Duration::from_millis(600));
        let replaying = pty::snapshot(&s.pty.output(), 30, 100)?;
        let replaying_status = s4_status_line(&replaying);
        assert!(
            replaying_status.contains("#105 · stale"),
            "stale must stay at the redelivered 105 until 110 is applied:\n{replaying}"
        );
        assert!(
            !replaying.contains("mark-106"),
            "the held reader has not passed on 106:\n{replaying}"
        );
        assert!(
            replaying.contains("继续核对"),
            "draft stays during the replay:\n{replaying}"
        );
        std::fs::remove_file(&replay_gate)?;
        let caught = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            let status = s4_status_line(screen);
            screen.contains("mark-110")
                && screen.contains("继续核对")
                && status.contains("#110")
                && !status.contains("stale")
        })?;
        assert_eq!(
            caught.matches("mark-105").count(),
            1,
            "replayed 105 is not drawn again:\n{caught}"
        );
        assert_eq!(caught.matches("mark-110").count(), 1, "{caught}");
        let replayed = s4_seqs(&seqs)?;
        assert!(
            !replayed.contains(&111),
            "run R2's 111 is not on R's stream: {replayed:?}"
        );
        assert_eq!(
            replayed.iter().filter(|seq| **seq == 105).count(),
            2,
            "105 is delivered again: {replayed:?}"
        );
        for seq in 101..=104 {
            assert_eq!(
                replayed.iter().filter(|got| **got == seq).count(),
                1,
                "{replayed:?}"
            );
        }
        for seq in 106..=110 {
            assert_eq!(
                replayed.iter().filter(|got| **got == seq).count(),
                1,
                "{replayed:?}"
            );
        }
        // Startup seqs that are not on run R are absent from this stream. Require each
        // committed run-R seq at or below 100 once, and do not invent a seq the trace never had.
        let early = scalar(
            &project,
            "SELECT coalesce(group_concat(seq), '') FROM events WHERE run_id='R' AND seq<=100",
        )?;
        let expected: Vec<i64> = early
            .split(',')
            .filter(|seq| !seq.is_empty())
            .map(|seq| seq.parse::<i64>())
            .collect::<Result<_, _>>()?;
        assert!(!expected.is_empty(), "run R has no seq at or below 100");
        for seq in expected {
            assert_eq!(
                replayed.iter().filter(|got| **got == seq).count(),
                1,
                "seq {seq} is replayed once on attach and not again: {replayed:?}"
            );
        }
        assert_eq!(
            scalar(&project, "SELECT count(*) FROM commands")?,
            "0",
            "reconnect and the snapshot read posted no user command"
        );
        assert!(
            !commands.exists() || std::fs::read(&commands)?.is_empty(),
            "command trace"
        );
        assert!(
            !command_log.exists() || std::fs::read(&command_log)?.is_empty(),
            "http command log"
        );
        // A non-empty editor swallows the first Ctrl+C. Clear it, then detach.
        s.pty.send(b"\x03")?;
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    }));
    runtime.block_on(host.shutdown());
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(debug_assertions)]
fn s4_anchor_line(screen: &str) -> Option<String> {
    screen
        .lines()
        .map(str::trim)
        .find_map(|line| line.find("锚 ").map(|at| line[at..].to_owned()))
}

/// AC-010-03 G2/W2/T2/T6. Two inputs and a page size of 1 produce a real cursor at H=109.
/// Seq 110 is committed on another run, so R's stream has nothing new and the cursor stays the
/// one taken at H=109. Ctrl+N pins the folded block. `debug_rebuild_ui_index` expires the
/// cursor. PageUp receives a real 410 whose top-level `snapshot_watermark` is 110: the request
/// was at 109, so 110 can only come from that field (M4T02S4-108/201). The anchor stays. No
/// user command is posted.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_expired_inputs_page_410_refetches_snapshot_and_keeps_anchor() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t02-s4-410-").tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(&home)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _daemons = Daemons(project.clone());
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    // An assertion that panics still shuts the in-process host down (M4T02S4-203).
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
            "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
               ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z'),
               ('PAD', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
        )?;
        let project_id = scalar(&project, "SELECT project_id FROM projects")?;
        let store = host.store();
        let stable_max = |store: &hoh_core::persistence::Store| -> R<i64> {
            let mut last = store.reader()?.max_seq()?;
            let mut still = 0u32;
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(40));
                let now = store.reader()?.max_seq()?;
                if now == last {
                    still += 1;
                    if still >= 5 {
                        return Ok(now);
                    }
                } else {
                    last = now;
                    still = 0;
                }
            }
            Ok(last)
        };
        stable_max(store)?;
        for id in ["s4a", "s4b"] {
            runtime.block_on(store.enqueue_input(hoh_core::persistence::NewInput {
                input_id: id.to_owned(),
                run_id: "R".to_owned(),
                kind: "STEER".to_owned(),
                target_role: Some("developer".to_owned()),
                payload: serde_json::json!({"text": id}),
            }))?;
        }
        // One block on R before H, so Ctrl+N has a folded block to pin. No R event follows H.
        runtime.block_on(store.commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: project_id.clone(),
                event_id: "s4-410-block".to_owned(),
                run_id: Some("R".to_owned()),
                kind: hoh_core::kinds::ProducedEventKind::RunWaiting,
                payload: serde_json::json!({"next_retry_at": "2026-11-30T00:00:00Z", "waiting": []}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        }))?;
        let mut now = stable_max(store)?;
        let mut n = 0u32;
        while now < 109 {
            n += 1;
            let committed = runtime.block_on(store.commit(hoh_core::persistence::Commit {
                events: vec![hoh_core::persistence::NewEvent {
                    project_id: project_id.clone(),
                    event_id: format!("s4-410-pad-{now}-{n}"),
                    // Pads raise the global watermark. They are not on run R, so attach does not
                    // draw them over the page hint and the live `#110` line (SSE filters by run).
                    run_id: Some("PAD".to_owned()),
                    kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                    payload: serde_json::json!({"text": format!("pad-{n}"), "speaker": "system"}),
                    intent: hoh_core::persistence::Intent::Progress,
                }],
                ..Default::default()
            }))?;
            let seq = committed.event_seqs.first().copied().unwrap_or(0);
            now = store.reader()?.max_seq()?;
            if seq > 109 || now > 109 {
                let kinds = scalar(
                    &project,
                    "SELECT group_concat(seq || ':' || kind, ' ') FROM events",
                )?;
                return Err(format!("pad overshot seq={seq} max={now}: {kinds}").into());
            }
        }
        let h = stable_max(store)?;
        if h != 109 {
            let kinds = scalar(
                &project,
                "SELECT group_concat(seq || ':' || kind, ' ') FROM events",
            )?;
            return Err(format!("attach watermark moved to {h}: {kinds}").into());
        }
        let commands = dir.path().join("commands.txt");
        let command_log = dir.path().join("command-log.txt");
        let commands_s = commands.display().to_string();
        let log_s = command_log.display().to_string();
        let wire = wire::Wire::front(&project)?;
        let mut s = open_attach_with(
            &project,
            &home,
            &[
                ("HOH_DEBUG_TUI_INPUTS_LIMIT", "1"),
                ("HOH_DEBUG_TUI_COMMANDS", &commands_s),
                ("HOH_DEBUG_TUI_COMMAND_LOG", &log_s),
            ],
        )?;
        // The first page at the attach-time H=109, with a real cursor, and R's block folded.
        let folded = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            screen.contains("PageUp 加载更多")
                && (screen.contains("s4a") || screen.contains("s4b"))
                && screen.contains("run.waiting")
        })?;
        let committed = runtime.block_on(store.commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: project_id.clone(),
                event_id: "s4-410-other".to_owned(),
                run_id: Some("PAD".to_owned()),
                kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                payload: serde_json::json!({"text": "other-110", "speaker": "system"}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        }))?;
        let live = committed.event_seqs.first().copied().unwrap_or(0);
        if live != 110 {
            let kinds = scalar(
                &project,
                "SELECT group_concat(seq || ':' || kind, ' ') FROM events WHERE seq > 100",
            )?;
            return Err(format!("wanted 110 on PAD, committed {live}: {kinds}").into());
        }
        assert!(
            scalar(
                &project,
                "SELECT coalesce(max(seq),0) FROM events WHERE run_id='R'"
            )?
            .parse::<i64>()?
                <= 109,
            "R has no event past the cursor's H=109"
        );
        s.pty.send(&[0x0e])?;
        let pinned = pty::screen_until(&s.pty, 30, 100, WAIT, |screen| {
            s4_anchor_line(screen).is_some()
        })?;
        let anchor = s4_anchor_line(&pinned).ok_or("anchor line missing after Ctrl+N")?;
        let pinned_at = s.pty.output().len();
        assert!(
            folded.contains("PageUp 加载更多"),
            "the live refetch still has a cursor:\n{folded}"
        );
        let rebuilt = runtime.block_on(store.debug_rebuild_ui_index(true))?;
        if !rebuilt.index_ready || rebuilt.generation <= 1 {
            return Err(format!("rebuild did not switch generation: {rebuilt:?}").into());
        }
        let watermark = scalar(&project, "SELECT coalesce(max(seq),0) FROM events")?;
        if watermark != "110" {
            let kinds = scalar(
                &project,
                "SELECT group_concat(seq || ':' || kind, ' ') FROM events WHERE seq > 100",
            )?;
            return Err(format!("watermark moved to {watermark} before PageUp: {kinds}").into());
        }
        s.pty.send(b"\x1b[5~")?;
        let expired = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            screen.contains("分页已过期，快照水位 110")
                && screen.contains(&anchor)
                && screen.contains("PageUp 加载更多")
        })?;
        assert!(
            expired.contains("分页已过期，快照水位 110"),
            "410 must say the top-level snapshot watermark:\n{expired}"
        );
        assert!(
            expired.contains(&anchor),
            "the pin stays through the expired page and the refetch:\n{expired}"
        );
        // The snapshot was really read again after the 410, at 110, and the inputs from its own H.
        let refetched = |log: &[wire::Exchange], path: &dyn Fn(&str) -> bool| -> Option<usize> {
            let gone = log.iter().position(|e| {
                e.path.starts_with("/v1/runs/R/inputs?") && e.status() == Some(410)
            })?;
            log.iter()
                .skip(gone + 1)
                .position(|e| {
                    path(&e.path) && e.status() == Some(200) && e.says()["watermark"] == 110
                })
                .map(|at| gone + 1 + at)
        };
        let log = wire.until("getRun and the inputs at 110 after the 410", WAIT, |log| {
            refetched(log, &|path| path == "/v1/runs/R").is_some()
                && refetched(log, &|path| path.starts_with("/v1/runs/R/inputs?")).is_some()
        })?;
        assert_eq!(
            log.iter()
                .find(|e| e.status() == Some(410))
                .map(|e| e.says()["snapshot_watermark"].clone()),
            Some(serde_json::json!(110)),
            "the host's own 410 names 110"
        );
        assert!(
            refetched(&log, &|path| path == "/v1/runs/R")
                < refetched(&log, &|path| path.starts_with("/v1/runs/R/inputs?")),
            "the inputs were read before the new snapshot"
        );
        // Its cursor works: the next PageUp loads the input that was not on the first page, and the pin stays.
        s.pty.send(b"\x1b[5~")?;
        pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            screen.contains("输入 s4a ") && screen.contains("输入 s4b ") && screen.contains(&anchor)
        })?;
        // The anchor's line is there whole on every frame from the pin on, over the snapshot at 109 and then the one at
        // 110, never the older one again.
        let mut levels = Vec::new();
        let frames = pty::frames(&s.pty.output(), pinned_at, 30, 100)?;
        never_back(frames.iter().map(String::as_str))?;
        for frame in frames {
            assert_eq!(
                s4_anchor_line(&frame).as_deref(),
                Some(anchor.as_str()),
                "a frame without the pin:\n{frame}"
            );
            let level = watermark_on(&frame);
            if levels.last() != Some(&level) {
                levels.push(level);
            }
        }
        assert!(
            levels == [Some(109), Some(110)] || levels == [Some(110)],
            "the snapshots drawn after the pin: {levels:?}"
        );
        assert_eq!(
            scalar(&project, "SELECT count(*) FROM commands")?,
            "0",
            "the 410 refetch posted no user command"
        );
        assert!(
            !commands.exists() || std::fs::read(&commands)?.is_empty(),
            "command trace"
        );
        assert!(
            !command_log.exists() || std::fs::read(&command_log)?.is_empty(),
            "http command log"
        );
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    }));
    runtime.block_on(host.shutdown());
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// AC-010-03 W3/T3. `after` and `Last-Event-ID` disagree, so the host's stream open is a real
/// 409 CONFLICT and the shell shows it without posting a command. SSE 410 is checked only as
/// the OpenAPI schema plus a stub body passed to `parse_stream_open`. v1 does not expire the
/// event stream, so that stub is not product evidence.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_sse_conflict_is_real_409_and_410_is_static_stub_only() -> R {
    let spec: serde_json::Value = serde_json::from_slice(&std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/openapi.json"),
    )?)?;
    let schema = &spec["paths"]["/v1/events"]["get"]["responses"]["410"]["content"]["application/json"]
        ["schema"];
    let required = schema["required"]
        .as_array()
        .ok_or("streamEvents 410 schema has no required list")?;
    for field in ["code", "message", "snapshot_watermark"] {
        assert!(
            required.iter().any(|item| item == field),
            "SSE 410 must require {field} at the top level: {required:?}"
        );
    }
    assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    assert_eq!(
        schema["properties"]["code"]["const"],
        serde_json::json!("CURSOR_EXPIRED")
    );
    assert_eq!(
        schema["properties"]["snapshot_watermark"]["type"],
        serde_json::json!("integer")
    );
    // Stub. The product path does not produce this body (CR-028: v1 SSE expiry is unreachable).
    let stub = hoh_client::parse_stream_open(
        410,
        br#"{"code":"CURSOR_EXPIRED","message":"stub cursor expired","snapshot_watermark":110}"#,
    );
    assert_eq!(stub.status, 410);
    assert_eq!(stub.code, "CURSOR_EXPIRED");
    assert_eq!(stub.message, "stub cursor expired");
    assert_eq!(stub.snapshot_watermark, Some(110));

    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t02-s4-sse-").tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(&home)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _daemons = Daemons(project.clone());
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    // An assertion that panics still shuts the in-process host down (M4T02S4-203).
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
            "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
               ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
        )?;
        let commands = dir.path().join("commands.txt");
        let command_log = dir.path().join("command-log.txt");
        let commands_s = commands.display().to_string();
        let log_s = command_log.display().to_string();
        let s = open_attach_with(
            &project,
            &home,
            &[
                ("HOH_DEBUG_TUI_SSE_LAST_EVENT_ID", "999999"),
                ("HOH_DEBUG_TUI_COMMANDS", &commands_s),
                ("HOH_DEBUG_TUI_COMMAND_LOG", &log_s),
            ],
        )?;
        let shown = pty::screen_until(&s.pty, 30, 100, Duration::from_secs(20), |screen| {
            screen.contains("SSE 409 CONFLICT") && screen.contains("Last-Event-ID=999999")
        })?;
        assert!(
            shown.contains("disagree"),
            "the 409 body is the host's disagreement, not a stub:\n{shown}"
        );
        assert!(
            !shown.contains("SSE 410"),
            "v1 does not open an expired event stream:\n{shown}"
        );
        assert_eq!(
            scalar(&project, "SELECT count(*) FROM commands")?,
            "0",
            "a stream conflict posted no user command"
        );
        assert!(
            !commands.exists() || std::fs::read(&commands)?.is_empty(),
            "command trace"
        );
        assert!(
            !command_log.exists() || std::fs::read(&command_log)?.is_empty(),
            "http command log"
        );
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    }));
    runtime.block_on(host.shutdown());
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// `hoh __host` with `HOH_DEBUG_WRITER_WAIT` pointed at `probe`. The test process does not
/// set that variable. Drop kills the child.
#[cfg(debug_assertions)]
struct ProbedHost {
    child: std::process::Child,
}

#[cfg(debug_assertions)]
impl Drop for ProbedHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(debug_assertions)]
fn start_probed_host(project: &Path, home: &Path, probe: &Path) -> R<ProbedHost> {
    use std::os::unix::process::CommandExt as _;
    std::fs::create_dir_all(project)?;
    std::fs::create_dir_all(home)?;
    let err = std::fs::File::create(home.join("host-start.err"))?;
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_hoh"));
    pty::isolate(&mut cmd, home)?;
    let child = cmd
        .arg("__host")
        .arg(project)
        .env("HOH_DEBUG_WRITER_WAIT", probe)
        .current_dir(project)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(err)
        .spawn()?;
    let mut host = ProbedHost { child };
    wait_host_ready(&mut host, project, home, "probed host")?;
    Ok(host)
}

/// `/healthz` of the host its `host.json` names answers 200.
#[cfg(debug_assertions)]
fn host_healthy(project: &Path) -> bool {
    use std::io::{Read as _, Write as _};
    let Ok(text) = std::fs::read_to_string(project.join(".hoh/host.json")) else {
        return false;
    };
    let Ok(info) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let Some(socket) = info["socket"].as_str() else {
        return false;
    };
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if write!(
        stream,
        "GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .is_err()
    {
        return false;
    }
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200 "))
}

/// Until the host process has its project row, its `host.json` and a 200 `/healthz`
/// (M4T02S4-112, M4T02S4-203). An exit or 20 s is a setup failure with the host's own words.
#[cfg(debug_assertions)]
fn wait_host_ready(host: &mut ProbedHost, project: &Path, home: &Path, what: &str) -> R {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = host.child.try_wait()? {
            let err = std::fs::read_to_string(home.join("host-start.err")).unwrap_or_default();
            let log = std::fs::read_to_string(project.join(".hoh/host.log")).unwrap_or_default();
            return Err(format!("{what} exited {status}: {err} {log}").into());
        }
        let row = scalar(project, "SELECT count(*) FROM projects")
            .ok()
            .is_some_and(|count| !count.is_empty() && count != "0");
        if row && host_healthy(project) {
            return Ok(());
        }
        if std::time::Instant::now() >= end {
            let err = std::fs::read_to_string(home.join("host-start.err")).unwrap_or_default();
            let log = std::fs::read_to_string(project.join(".hoh/host.log")).unwrap_or_default();
            return Err(format!("{what} was not ready (row={row}): {err} {log}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The outside `BEGIN IMMEDIATE` holder. Dropping it, on success or on an early failure,
/// kills and reaps the process (M4T02S4-203).
#[cfg(debug_assertions)]
struct Holder(std::process::Child);

#[cfg(debug_assertions)]
impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Hold `BEGIN IMMEDIATE` on `db` until the holder is dropped.
#[cfg(debug_assertions)]
fn hold_immediate(db: &Path) -> R<Holder> {
    let child = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import sqlite3,sys\n\
             c=sqlite3.connect(sys.argv[1], timeout=5)\n\
             c.isolation_level=None\n\
             c.execute('BEGIN IMMEDIATE')\n\
             print('held', flush=True)\n\
             sys.stdin.readline()\n\
             c.execute('ROLLBACK')\n",
        )
        .arg(db)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let mut holder = Holder(child);
    let child = &mut holder.0;
    let mut stdout = child.stdout.take().ok_or("holder stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        use std::io::BufRead as _;
        let _ = std::io::BufReader::new(&mut stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|_| "the outside lock was not taken")?;
    if line.trim() != "held" {
        let err = child
            .stderr
            .take()
            .map(|mut err| {
                let mut text = String::new();
                use std::io::Read as _;
                let _ = err.read_to_string(&mut text);
                text
            })
            .unwrap_or_default();
        return Err(format!("outside lock: {line:?} {err}").into());
    }
    Ok(holder)
}

#[cfg(debug_assertions)]
fn probe_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The writer job of the pause the TUI sends, as every probe line of it names it (DC-FLAKE9).
#[cfg(debug_assertions)]
const PAUSE_JOB: &str = "Command:PauseRun";

/// The writer job of a SendInput the TUI sends, as every probe line of it names it (DC-FLAKE9).
#[cfg(debug_assertions)]
const SEND_INPUT_JOB: &str = "Command:SendInput";

/// One lock wait of a writer job in the `HOH_DEBUG_WRITER_WAIT` probe.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct JobWait {
    /// Unix millis on its `entered` line.
    entered: u128,
    waiting: bool,
    released: bool,
    timeout: bool,
}

/// The first lock wait of writer job `job`, read by identity (DC-FLAKE9). Every probe line names
/// its job (`entered <millis> <job>`, `waiting <job>`, `released <job>`, `timeout <job>`) and only
/// `job`'s lines are read, so the host's own jobs (its runner's and its input loop's periodic
/// ones among them) are ignored wherever they fall. The wait runs from `job`'s first `entered` to its next one, a later
/// attempt of the same request (the client's retry after a 503). `None` until `job` entered.
#[cfg(debug_assertions)]
fn first_wait_of(text: &str, job: &str) -> Option<JobWait> {
    let mut wait: Option<JobWait> = None;
    for line in text.lines() {
        let Some((event, name)) = line.rsplit_once(' ') else {
            continue;
        };
        if name != job {
            continue;
        }
        if let Some(raw) = event.strip_prefix("entered ") {
            if wait.is_some() {
                break;
            }
            wait = Some(JobWait {
                entered: raw.parse().ok()?,
                ..JobWait::default()
            });
        } else if let Some(current) = wait.as_mut() {
            match event {
                "waiting" => current.waiting = true,
                "released" => current.released = true,
                "timeout" => current.timeout = true,
                _ => {}
            }
        }
    }
    wait
}

/// The job in the writer lock at the end of the probe text, when it waits there and is not
/// `own`: its name and the unix millis on its `entered` line (DC-FLAKE9). The single writer
/// thread runs one job's wait at a time, from its `entered` to its `released` or `timeout`.
#[cfg(debug_assertions)]
fn other_job_waiting<'a>(text: &'a str, own: &str) -> Option<(&'a str, u128)> {
    let mut current: Option<(&str, u128, bool)> = None;
    for line in text.lines() {
        let Some((event, name)) = line.rsplit_once(' ') else {
            continue;
        };
        if let Some(raw) = event.strip_prefix("entered ") {
            current = raw.parse().ok().map(|millis| (name, millis, false));
            continue;
        }
        if !current.is_some_and(|(job, ..)| job == name) {
            continue;
        }
        match event {
            "waiting" => current = current.map(|(job, millis, _)| (job, millis, true)),
            "released" | "timeout" => current = None,
            _ => {}
        }
    }
    current
        .filter(|&(job, _, waiting)| waiting && job != own)
        .map(|(job, millis, _)| (job, millis))
}

/// AC-010-03 G2/W4/T4. An outside `BEGIN IMMEDIATE` holds the writer past `busy_timeout`.
/// Pause is refused as 503 `DB_BUSY` (`未接受`) while the draw thread still accepts a draft
/// and keeps painting the attached run. The client retries the same bytes inside 10 s first.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_busy_control_is_unaccepted_while_the_old_snapshot_still_draws() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-busy-")
        .tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    let probe = dir.path().join("writer.probe");
    let _daemons = Daemons(project.clone());
    let mut host = start_probed_host(&project, &home, &probe)?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
    )?;
    let wire = wire::Wire::front(&project)?;
    let mut session = open_attach_with(&project, &home, &[])?;
    let drawn = pty::snapshot(&session.pty.output(), 30, 100)?;
    assert!(
        drawn.contains("run R") && s4_status_line(&drawn).contains("事件"),
        "the snapshot is on screen before the lock:\n{drawn}"
    );
    let holder = hold_immediate(&project.join(".hoh/state.db"))?;
    let locked = session.pty.output().len();
    let from = locked;
    session.pty.send(b"\x03")?;
    session.pty.wait_for("暂停", from, WAIT)?;
    session.pty.send(b"\x1b[B")?;
    session.pty.send(b"\r")?;
    s4_wait_writer_waiting(&probe, PAUSE_JOB)?;
    session.pty.send(b"zxq")?;
    let drafting = pty::screen_until(&session.pty, 30, 100, Duration::from_secs(3), |screen| {
        screen.contains("zxq") && !screen.contains("未接受")
    })?;
    assert!(
        s4_status_line(&drafting).contains("事件"),
        "the old snapshot keeps drawing while the writer waits:\n{drafting}"
    );
    let refused = pty::screen_until(&session.pty, 30, 100, Duration::from_secs(20), |screen| {
        screen.contains("未接受") && screen.contains("DB_BUSY") && screen.contains("zxq")
    })?;
    assert!(
        first_wait_of(&probe_text(&probe), PAUSE_JOB).is_some_and(|wait| wait.timeout),
        "the pause's busy handler held until the budget:\n{}",
        probe_text(&probe)
    );
    assert!(
        s4_status_line(&refused).contains("事件"),
        "the run is still drawn after the refusal:\n{refused}"
    );
    // On every frame from the lock to the refusal: the run in the top bar, its event number in the bottom one, both as
    // the snapshot of before has them, and no acceptance.
    let of_run = |frame: &str| -> (String, Option<i64>) {
        let top = frame.lines().next().unwrap_or_default();
        let run = top.split(" │ ").find(|field| field.starts_with("run "));
        (run.unwrap_or_default().to_owned(), status_seq(frame))
    };
    let before = of_run(&drawn);
    assert!(
        before.0.starts_with("run R ") && before.1.is_some(),
        "{before:?}:\n{drawn}"
    );
    let frames = pty::frames(&session.pty.output(), locked, 30, 100)?;
    never_back(frames.iter().map(String::as_str))?;
    for frame in frames {
        assert!(
            of_run(&frame) == before && !frame.contains("已接受"),
            "want {before:?} and no acceptance:\n{frame}"
        );
    }
    // What the host answered the control, each time it was asked: 503 DB_BUSY, not another status of that code.
    let pauses = wire.commands("PauseRun");
    assert!(!pauses.is_empty(), "the pause reached no host");
    for pause in &pauses {
        assert_eq!(pause.status(), Some(503), "{}", pause.says());
        assert_eq!(pause.says()["code"], "DB_BUSY", "{}", pause.says());
        // Asked again, it is the same command.
        assert_eq!(wire_id(pause), wire_id(&pauses[0]));
    }
    // Before: only `CancelRun` was counted. Now no command of any kind was accepted, so the
    // refused PauseRun left nothing, and the run is still RUNNING (M4T02S4-113/206).
    assert_eq!(
        scalar(&project, "SELECT count(*) FROM commands")?,
        "0",
        "the refused pause (or anything else) was accepted"
    );
    assert_eq!(
        scalar(&project, "SELECT state FROM runs WHERE run_id = 'R'")?,
        "RUNNING",
        "the run state moved after a refused pause"
    );
    // The editor is not empty: the first Ctrl+C clears `zxq`, the second opens 脱离.
    session.pty.send(b"\x03")?;
    assert_eq!(session.detach()?, Some(0));
    drop(holder);
    let _ = host.child.kill();
    let _ = host.child.wait();
    Ok(())
}

/// M4T02S4-502 and DC-FLAKE9 (FLAKE9-100/101). The detach test reads the pause's own lines of the
/// probe, by the writer job each line names. M4T02S4-502: the host had waited and released many
/// times before the pause, and the last `waiting` of the whole history was taken for the pause's.
/// FLAKE-9: a job of the host's own (its input sweep, its runner's look at the run) waited in the
/// held lock before the pause (CI's product job) or entered it after the probe was read and
/// before the pause; a section cut at a point of the probe took that job's `timeout` for the
/// pause's, or would measure detach against that job while the pause had not entered at all.
#[cfg(debug_assertions)]
#[test]
fn a_detach_probe_names_this_attempts_waiting_section() {
    let history = "entered 1796281970050 BeginHost\nreleased BeginHost\n\
                   entered 1796281970054 EnsureProject\nreleased EnsureProject\n\
                   entered 1796281970057 Outbox:InputSweep\nreleased Outbox:InputSweep\n\
                   entered 1796281970106 Outbox:InputSweep\nwaiting Outbox:InputSweep\n\
                   released Outbox:InputSweep\n";
    // CI's shape: the sweep waits in the held lock; the pause, queued behind it, enters when the
    // sweep times out; the client's retry after the pause's own timeout is a later attempt.
    let sweep = "entered 1796281970258 Outbox:InputSweep\nwaiting Outbox:InputSweep\n";
    let sweep_out = "timeout Outbox:InputSweep\n";
    let pause = "entered 1796281975272 Command:PauseRun\nwaiting Command:PauseRun\n";
    let retry = "timeout Command:PauseRun\nentered 1796281980290 Command:PauseRun\n\
                 waiting Command:PauseRun\n";
    let mut broken = Vec::new();
    for text in [
        history.to_owned(),
        format!("{history}{sweep}"),
        format!("{history}{sweep}{sweep_out}"),
    ] {
        if let Some(wait) = first_wait_of(&text, PAUSE_JOB) {
            broken.push(format!(
                "another job's wait was taken for the pause's: {wait:?}"
            ));
        }
    }
    let waiting = JobWait {
        entered: 1_796_281_975_272,
        waiting: true,
        ..JobWait::default()
    };
    let text = format!("{history}{sweep}{sweep_out}{pause}");
    if first_wait_of(&text, PAUSE_JOB) != Some(waiting) {
        broken.push(format!(
            "the pause's own wait was not read: {:?}",
            first_wait_of(&text, PAUSE_JOB)
        ));
    }
    let text = format!("{history}{sweep}{sweep_out}{pause}{retry}");
    let timed_out = JobWait {
        timeout: true,
        ..waiting
    };
    if first_wait_of(&text, PAUSE_JOB) != Some(timed_out) {
        broken.push(format!(
            "the retry was taken for the pause's first wait: {:?}",
            first_wait_of(&text, PAUSE_JOB)
        ));
    }
    // The job in the lock before the pause is the sweep's, by its name; none once it timed out.
    let in_lock = [
        (
            format!("{history}{sweep}"),
            Some(("Outbox:InputSweep", 1_796_281_970_258)),
        ),
        (format!("{history}{sweep}{sweep_out}"), None),
        (format!("{history}{sweep}{sweep_out}{pause}"), None),
        (
            format!(
                "{history}entered 1796296593731 VerificationReconcile\nwaiting VerificationReconcile\n"
            ),
            Some(("VerificationReconcile", 1_796_296_593_731)),
        ),
    ];
    for (text, want) in in_lock {
        if other_job_waiting(&text, PAUSE_JOB) != want {
            broken.push(format!(
                "the job in the lock is {:?}, not {want:?}:\n{text}",
                other_job_waiting(&text, PAUSE_JOB)
            ));
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// AC-010-03 W4/T5. Once the pause has entered the writer lock (`waiting`), detach returns
/// before that attempt writes `released` or `timeout`, and the elapsed time is under
/// `busy_timeout` (5s). One second is not this gate. The outside lock stays held until the
/// host later writes the pause's `timeout`. No CancelRun. When a job of the host's own already
/// waits in the held lock, the pause is sent so that it keeps budget behind it (DC-FLAKE9).
#[cfg(debug_assertions)]
#[test]
fn test_010_03_detach_completes_before_the_writer_releases_or_times_out() -> R {
    detach_before_the_writer_settles(DetachCase::Plain)
}

/// FLAKE-9 (PR #174, product job: "the writer timed out before detach"). The same W4/T5 case
/// when the test thread reads the probe only after the pause has entered the writer lock and
/// written `waiting`, as a test thread descheduled right after the Enter does. The pause's lines
/// are read by its job's name, so when the probe is read does not matter.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_detach_section_holds_when_the_probe_is_read_late() -> R {
    detach_before_the_writer_settles(DetachCase::Late)
}

/// DC-FLAKE9 (FLAKE9-100/101, PR #174's product job). The same W4/T5 case when one of the host's
/// own jobs (its runner's look at the run or its input sweep, each about every 200 ms) already
/// waits in the held lock before the Enter sends the pause, as in CI. The pause queues behind
/// that job and enters the lock only when the job times out; the Enter is sent 2.5 to 4 s into
/// that job's wait so the pause still has budget of its own then. Detach is measured against
/// the pause's own lines, never the other job's.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_detach_holds_when_a_host_job_waits_in_the_lock_first() -> R {
    detach_before_the_writer_settles(DetachCase::HostJobFirst)
}

/// What the W4/T5 detach case does around the Enter that sends the pause.
#[cfg(debug_assertions)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum DetachCase {
    /// The pause is sent at [`s4_pause_send_point`].
    Plain,
    /// As `Plain`; the test reads the probe only once the pause has written its `waiting`.
    Late,
    /// As `Plain`, and a job of the host's own must wait in the held lock before the pause.
    HostJobFirst,
}

/// Until the Enter may send the pause (DC-FLAKE9 item 2). With the outside lock held, the jobs
/// the host runs on its own (its runner's look at the run, its input sweep, each about every
/// 200 ms) take the single writer one after another and wait their whole busy_timeout; a pause
/// queued behind them enters the lock only then, with what is left of its own budget, counted
/// from its submission (DC-FLK14b). So once such a job has waited in the held lock, the pause is
/// sent 2.5 to 4 s into the wait of the job then in the lock, and keeps about 2 s or more to
/// detach in. When none has waited a second after the lock was taken, the pause is sent at once
/// and is the first in the lock. `host_job`: one of the host's jobs must have waited.
#[cfg(debug_assertions)]
fn s4_pause_send_point(probe: &Path, locked: std::time::Instant, host_job: bool) -> R {
    let end = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        let text = probe_text(probe);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let in_lock = other_job_waiting(&text, PAUSE_JOB);
        if in_lock.is_some_and(|(_, entered)| (2_500..4_000).contains(&now.saturating_sub(entered)))
        {
            return Ok(());
        }
        // A `timeout` is written only while the outside lock is held: a job of the host's has
        // waited in it, and the next one is queued already.
        let waited = in_lock.is_some()
            || text.lines().any(|line| {
                line.split_once(' ')
                    .is_some_and(|(event, job)| event == "timeout" && job != PAUSE_JOB)
            });
        if !host_job && !waited && locked.elapsed() >= Duration::from_secs(1) {
            return Ok(());
        }
        if std::time::Instant::now() >= end {
            return Err(format!("no job of the host's waited in the lock:\n{text}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The W4/T5 detach case (see [`DetachCase`]).
#[cfg(debug_assertions)]
fn detach_before_the_writer_settles(case: DetachCase) -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-detach-")
        .tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    let probe = dir.path().join("writer.probe");
    let commands = dir.path().join("tui-commands");
    let command_log = dir.path().join("tui-command-log");
    let _daemons = Daemons(project.clone());
    let mut host = start_probed_host(&project, &home, &probe)?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
    )?;
    let commands_s = commands.to_str().ok_or("commands path")?;
    let log_s = command_log.to_str().ok_or("command log path")?;
    let mut session = open_attach_with(
        &project,
        &home,
        &[
            ("HOH_DEBUG_TUI_COMMANDS", commands_s),
            ("HOH_DEBUG_TUI_COMMAND_LOG", log_s),
        ],
    )?;
    let mut holder = hold_immediate(&project.join(".hoh/state.db"))?;
    let locked = std::time::Instant::now();
    let from = session.pty.output().len();
    session.pty.send(b"\x03")?;
    session.pty.wait_for("暂停", from, WAIT)?;
    session.pty.send(b"\x1b[B")?;
    // A cell update moves `>` onto 暂停. The raw stream does not keep those two glyphs adjacent.
    pty::screen_until(&session.pty, 30, 100, WAIT, |screen| {
        screen.contains("> 暂停")
    })?;
    s4_pause_send_point(&probe, locked, case == DetachCase::HostJobFirst)?;
    session.pty.send(b"\r")?;
    if case == DetachCase::Late {
        s4_wait_writer_waiting(&probe, PAUSE_JOB)?;
    }
    // The pause's own lines, by its job's name (DC-FLAKE9, ADR-041 decision 54): no point of the
    // probe is taken, and no other job's lines count, before, between or after the pause's.
    let end = std::time::Instant::now() + Duration::from_secs(8);
    let entered = loop {
        let text = probe_text(&probe);
        match first_wait_of(&text, PAUSE_JOB) {
            Some(wait) if wait.released || wait.timeout => {
                return Err(format!(
                    "the pause's writer job released or timed out before detach:\n{text}"
                )
                .into());
            }
            Some(wait) if wait.waiting => break wait.entered,
            _ => {}
        }
        if std::time::Instant::now() >= end {
            return Err(format!("the pause never waited in the held lock:\n{text}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // The editor is empty, so this Ctrl+C opens 脱离 at index 0.
    assert_eq!(session.detach()?, Some(0));
    let detach_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let elapsed = detach_ms.saturating_sub(entered);
    let at_exit = probe_text(&probe);
    let wait = first_wait_of(&at_exit, PAUSE_JOB).ok_or("the pause's entered line disappeared")?;
    assert!(
        !wait.released && !wait.timeout,
        "detach returned after the pause's writer job released or timed out ({elapsed} ms):\n{at_exit}"
    );
    // Default busy_timeout is 5s. A 1s bound is a reference measurement, not this assertion.
    assert!(
        elapsed < 5_000,
        "detach took {elapsed} ms from entered, which is not under busy_timeout"
    );
    let until = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let text = probe_text(&probe);
        let wait = first_wait_of(&text, PAUSE_JOB).ok_or("the pause's entered line disappeared")?;
        assert!(
            !wait.released,
            "the pause's writer job took the lock before timing out:\n{text}"
        );
        if wait.timeout {
            assert!(
                holder.0.try_wait()?.is_none(),
                "the outside lock was gone when the pause's writer job timed out"
            );
            break;
        }
        if std::time::Instant::now() >= until {
            return Err(format!(
                "the pause's writer job did not time out while the lock stayed held:\n{text}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let trace = std::fs::read_to_string(&commands).unwrap_or_default();
    let log = std::fs::read_to_string(&command_log).unwrap_or_default();
    assert!(
        !trace.lines().any(|line| line == "CancelRun") && !log.contains("CancelRun"),
        "detach sent CancelRun:\n{trace}\n{log}"
    );
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM commands WHERE kind = 'CancelRun'",
        )?,
        "0",
        "detach persisted a CancelRun"
    );
    drop(holder);
    let _ = host.child.kill();
    let _ = host.child.wait();
    Ok(())
}

/// The loop ext4 mount from `HOH_ENOSPC_MOUNT`. Missing or not ext4 is a facility failure.
#[cfg(debug_assertions)]
fn enospc_mount() -> R<std::path::PathBuf> {
    let raw = std::env::var_os("HOH_ENOSPC_MOUNT")
        .filter(|value| !value.is_empty())
        .ok_or("FACILITY_MISSING: HOH_ENOSPC_MOUNT is unset")?;
    let canon = std::fs::canonicalize(raw)?;
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")?;
    let mount = canon.to_string_lossy();
    let ext4 = mountinfo.lines().any(|line| {
        let Some((left, right)) = line.split_once(" - ") else {
            return false;
        };
        let point = left.split_whitespace().nth(4);
        let fstype = right.split_whitespace().next();
        point.is_some_and(|point| point == mount) && fstype == Some("ext4")
    });
    if !ext4 {
        return Err(format!("FACILITY_MISSING: {mount} is not an ext4 mountpoint").into());
    }
    Ok(canon)
}

/// Leave about 20 MiB free on `dir`'s filesystem, under the 32 MiB object reserve.
#[cfg(debug_assertions)]
fn fill_leaving(dir: &Path, leave: u64) -> R<()> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(dir.join("filler.bin"))?;
    let block = vec![0xA5u8; 256 << 10];
    loop {
        let avail = hoh_core::space::available_bytes(dir)?;
        if avail <= leave {
            break;
        }
        let want = usize::try_from((avail - leave).min(block.len() as u64)).unwrap_or(block.len());
        match file.write_all(&block[..want]) {
            Ok(()) => {}
            Err(error) if hoh_core::space::is_space_error(&error) => break,
            Err(error) => return Err(error.into()),
        }
    }
    let _ = file.sync_all();
    Ok(())
}

/// AC-010-03 G3/W5/W6/T7/T8/T10. A 32KiB draft and a selected target hit the real object
/// preflight. `STORAGE_LOW_SPACE` is not retried: the refusal is on screen within a few
/// seconds, with available/required/min_free, and the draft and target are unchanged.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_storage_low_space_keeps_draft_and_target_with_no_retry() -> R {
    let _slot = s4_slot();
    let mount = enospc_mount()?;
    let dir = tempfile::Builder::new().prefix("s4l").tempdir_in(&mount)?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    let probe = dir.path().join("writer.probe");
    let draft_path = dir.path().join("draft.json");
    let command_log = dir.path().join("command-log");
    let _daemons = Daemons(project.clone());
    let mut host = start_probed_host(&project, &home, &probe)?;
    let ready = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if scalar(&project, "SELECT count(*) FROM projects")
            .ok()
            .is_some_and(|count| count != "0")
        {
            break;
        }
        if std::time::Instant::now() >= ready {
            return Err("probed host did not insert a project row".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
           ('R', 'developer', 'claude', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    // Below the 32 MiB reserve, still enough for the state database.
    fill_leaving(dir.path(), 20 << 20)?;
    let avail = hoh_core::space::available_bytes(&project.join(".hoh"))?;
    assert!(
        avail < 32 << 20,
        "real statvfs available {avail} is not under the 32 MiB reserve"
    );
    let draft_s = draft_path.to_str().ok_or("draft path")?;
    let log_s = command_log.to_str().ok_or("command log path")?;
    let mut session = open_attach_with(
        &project,
        &home,
        &[
            ("HOH_DEBUG_TUI_DRAFT", draft_s),
            ("HOH_DEBUG_TUI_COMMAND_LOG", log_s),
        ],
    )?;
    let body = "q".repeat(32 * 1024);
    let draft = format!("@developer {body}");
    let mut paste = Vec::with_capacity(draft.len() + 16);
    paste.extend_from_slice(b"\x1b[200~");
    paste.extend_from_slice(draft.as_bytes());
    paste.extend_from_slice(b"\x1b[201~");
    session.pty.send(&paste)?;
    session.pty.send(b"\r")?;
    // Immediate: a 10 s retry window would still be inside the writer here.
    let refused = pty::screen_until(&session.pty, 30, 100, Duration::from_secs(5), |screen| {
        screen.contains("未接受")
            && screen.contains("STORAGE_LOW_SPACE")
            && screen.contains("available=")
            && screen.contains("required=")
            && screen.contains("min_free=")
    })?;
    assert!(
        !refused.contains("你："),
        "a pre-acceptance 503 added a user block:\n{refused}"
    );
    // The three counts are the host's, not labels (M4T02S4-204).
    let available = s4_screen_count(&refused, "available").ok_or("available missing")?;
    let required = s4_screen_count(&refused, "required").ok_or("required missing")?;
    let min_free = s4_screen_count(&refused, "min_free").ok_or("min_free missing")?;
    assert_eq!(
        min_free, 33_554_432,
        "min_free is the 32 MiB default:\n{refused}"
    );
    assert!(
        required > min_free,
        "required {required} must exceed min_free {min_free}:\n{refused}"
    );
    assert!(
        available > 0 && available < min_free,
        "available {available} must be real and under min_free {min_free}:\n{refused}"
    );
    let recorded = s4_recorded_draft(&draft_path);
    assert_eq!(recorded["draft"], draft, "the draft was not kept verbatim");
    assert_eq!(
        recorded["target"], "developer",
        "the selected target was not kept"
    );
    let log = std::fs::read_to_string(&command_log).unwrap_or_default();
    let sends: Vec<_> = log
        .lines()
        .filter(|line| line.contains("SendInput"))
        .collect();
    assert_eq!(sends.len(), 1, "STORAGE_LOW_SPACE was retried:\n{log}");
    assert!(
        sends[0].contains("503") && sends[0].contains("STORAGE_LOW_SPACE"),
        "{log}"
    );
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')",
        )?,
        "0",
        "low space persisted an acceptance"
    );
    session.pty.send(b"\x03")?;
    assert_eq!(session.detach()?, Some(0));
    let _ = host.child.kill();
    let _ = host.child.wait();
    Ok(())
}

/// The AC's 32 KiB draft to `developer`, and its bracketed paste.
#[cfg(debug_assertions)]
fn s4_big_draft(fill: char) -> (String, Vec<u8>) {
    let draft = format!("@developer {}", fill.to_string().repeat(32 * 1024));
    let mut paste = Vec::with_capacity(draft.len() + 16);
    paste.extend_from_slice(b"\x1b[200~");
    paste.extend_from_slice(draft.as_bytes());
    paste.extend_from_slice(b"\x1b[201~");
    (draft, paste)
}

/// The `HOH_DEBUG_TUI_DRAFT` record: the editor bytes and the selected target of the last frame.
#[cfg(debug_assertions)]
fn s4_recorded_draft(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_default())
        .unwrap_or(serde_json::Value::Null)
}

/// `name=<digits>` on the screen, the digits read even when a wrapped row split the token.
#[cfg(debug_assertions)]
fn s4_screen_count(screen: &str, name: &str) -> Option<u64> {
    let flat: String = screen.lines().map(str::trim_end).collect();
    let at = flat.find(&format!("{name}="))? + name.len() + 1;
    let digits: String = flat[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// `tests/support/io_fault.c` built into `dir`. A test artefact, not part of the product.
#[cfg(debug_assertions)]
fn io_fault_shim(dir: &Path) -> R<std::path::PathBuf> {
    let so = dir.join("io_fault.so");
    let out = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-O1", "-Wall", "-Werror", "-o"])
        .arg(&so)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/io_fault.c"
        ))
        .arg("-ldl")
        .output()?;
    if !out.status.success() {
        return Err(format!("cc io_fault.c: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(so)
}

/// `hoh __host` with the WAL-sync fault armed only while `arm` exists. Startup leaves `arm` absent.
#[cfg(debug_assertions)]
fn start_fault_host(
    project: &Path,
    home: &Path,
    preload: &Path,
    arm: &Path,
    state: &Path,
) -> R<ProbedHost> {
    use std::os::unix::process::CommandExt as _;
    std::fs::create_dir_all(project)?;
    std::fs::create_dir_all(home)?;
    let err = std::fs::File::create(home.join("host-start.err"))?;
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_hoh"));
    pty::isolate(&mut cmd, home)?;
    let child = cmd
        .arg("__host")
        .arg(project)
        .env("LD_PRELOAD", preload)
        .env("F7_IO_MATCH", "/.hoh/state.db")
        .env("F7_IO_OP", "sync")
        .env("F7_IO_SUFFIX", "state.db-wal")
        .env("F7_IO_ERRNO", "122")
        .env("F7_IO_ARM", arm)
        .env("F7_IO_STATE", state)
        .current_dir(project)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(err)
        .spawn()?;
    let mut host = ProbedHost { child };
    wait_host_ready(&mut host, project, home, "fault host")?;
    Ok(host)
}

/// What the DB_FULL case says when the refusal never came on screen.
#[cfg(debug_assertions)]
fn s4_db_full_never_shown(
    screen: &str,
    elapsed: Duration,
    command_log: &Path,
    host_err: &Path,
) -> String {
    format!(
        "DB_FULL was never shown in {elapsed:?}:\n{screen}\n--- the command log's end:\n{}\n\
         --- host-start.err's end:\n{}",
        s4_tail(command_log),
        s4_tail(host_err)
    )
}

/// AC-010-03 G4/W5/W6/T7/T9/T10. Fault injection, not a live full disk: `io_fault_shim` fails
/// `state.db-wal` sync with EDQUOT (122) and `F7_IO_STATE` keeps the later room probe out of
/// space. Object preflight still has room. `DB_FULL` is retried with the same command id inside
/// the 10 s window, then the draft and target stay and the screen says 未接受.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_db_full_retries_same_bytes_then_keeps_draft_and_target() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-dbfull-")
        .tempdir()?;
    let avail = hoh_core::space::available_bytes(dir.path())?;
    assert!(
        avail > 64 << 20,
        "fault injection must not run on a low disk (available {avail}); that would be STORAGE_LOW_SPACE"
    );
    let preload = io_fault_shim(dir.path())?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    let arm = dir.path().join("io-fault-arm");
    let state = dir.path().join("io-fault-state");
    let draft_path = dir.path().join("draft.json");
    let command_log = dir.path().join("command-log");
    let times = dir.path().join("times");
    let _daemons = Daemons(project.clone());
    let mut host = start_fault_host(&project, &home, &preload, &arm, &state)?;
    assert!(
        !state.exists(),
        "fault injection fired during startup, before the arm file existed"
    );
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
           ('R', 'developer', 'claude', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    let draft_s = draft_path.to_str().ok_or("draft path")?;
    let log_s = command_log.to_str().ok_or("command log path")?;
    let wire = wire::Wire::front(&project)?;
    let mut session = open_attach_with(
        &project,
        &home,
        &[
            ("HOH_DEBUG_TUI_DRAFT", draft_s),
            ("HOH_DEBUG_TUI_COMMAND_LOG", log_s),
            ("HOH_DEBUG_TUI_TIMES", times.to_str().ok_or("times path")?),
        ],
    )?;
    std::fs::write(&arm, b"armed")?;
    // The AC's 32 KiB draft, so the object preflight runs and has room; only the state
    // transaction fails (M4T02S4-107/200).
    let (draft, paste) = s4_big_draft('k');
    session.pty.send(&paste)?;
    pty::screen_until(&session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&draft_path)["draft"] == draft
    })?;
    session.pty.send(b"\r")?;
    let started = std::time::Instant::now();
    pty::screen_until(&session.pty, 30, 100, WAIT, |screen| {
        screen.contains("提交中") && s4_recorded_draft(&draft_path)["target"] == "developer"
    })?;
    // Through the 10 s same-key window the draft and target stay byte for byte, with no user
    // block, until the refusal. An immediate refusal would be the low-space rule.
    let mut kept = 0u32;
    let refused = loop {
        let screen = pty::snapshot(&session.pty.output(), 30, 100)?;
        if screen.contains("未接受") && screen.contains("DB_FULL") {
            break screen;
        }
        assert!(
            !screen.contains("你："),
            "a pending submission drew a user block:\n{screen}"
        );
        let recorded = s4_recorded_draft(&draft_path);
        assert_eq!(
            recorded["draft"], draft,
            "the draft changed inside the window"
        );
        assert_eq!(
            recorded["target"], "developer",
            "the target changed inside the window"
        );
        kept += 1;
        if started.elapsed() > Duration::from_secs(20) {
            return Err(s4_db_full_never_shown(
                &screen,
                started.elapsed(),
                &command_log,
                &home.join("host-start.err"),
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(8),
        "DB_FULL was shown before the retry window ({elapsed:?})"
    );
    assert!(
        kept >= 10,
        "the draft was sampled {kept} times inside the window"
    );
    assert!(
        !refused.contains("你："),
        "a pre-acceptance 503 added a user block:\n{refused}"
    );
    let recorded = s4_recorded_draft(&draft_path);
    assert_eq!(recorded["draft"], draft, "the draft was not kept verbatim");
    assert_eq!(
        recorded["target"], "developer",
        "the selected target was not kept"
    );
    let log = std::fs::read_to_string(&command_log).unwrap_or_default();
    let sends: Vec<serde_json::Value> = log
        .lines()
        .filter(|line| line.contains("SendInput"))
        .map(|line| serde_json::from_str(line).unwrap_or(serde_json::Value::Null))
        .collect();
    assert!(
        sends.len() >= 2,
        "fault injection: DB_FULL was not retried inside the window:\n{log}"
    );
    let id = sends[0]["command_id"].as_str().unwrap_or("");
    assert!(is_uuid_v4(id), "{log}");
    // The first POST carries the id the draw thread bound before queueing it (M4T02S4-109).
    let bound: Vec<String> = log
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|line| line["bound"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        bound,
        [id.to_owned()],
        "the first POST did not use the bound id:\n{log}"
    );
    for attempt in &sends {
        assert_eq!(attempt["command_id"], id, "retry minted a new id:\n{log}");
        assert_eq!(attempt["status"], 503, "{log}");
        assert_eq!(attempt["code"], "DB_FULL", "{log}");
    }
    // The same on the wire: each refusal says it may be retried and every retry is the first one's bytes; both ids of
    // each are the one id.
    let posts = wire.commands("SendInput");
    assert_eq!(posts.len(), sends.len(), "{log}");
    for post in &posts {
        assert_eq!(wire_id(post), id, "another id on the wire:\n{log}");
        let said = post.says();
        assert_eq!(post.status(), Some(503), "{said}");
        assert_eq!(said["code"], "DB_FULL", "{said}");
        assert_eq!(said["retryable"], true, "{said}");
        assert!(
            post.body == posts[0].body,
            "a retry of {id} was not the same bytes ({} and {})",
            posts[0].body.len(),
            post.body.len()
        );
    }
    // When, on the machine's one monotonic clock: a window of 10 s, the bytes of every POST gone out inside it, and 未接受
    // on no frame drawn before its end, whatever stands beside it. The client writes its times down; the recorder at
    // the socket has its own beside them, which no pause of it or of this test makes wrong.
    // Each frame is the terminal's own, from the bytes `hoh` wrote; the client's record says when it began.
    let (times, frames) = on_record(&session.pty, &times, 30, 100)?;
    let frames: Vec<String> = frames.into_iter().map(|(_, frame)| frame).collect();
    never_back(frames.iter().map(String::as_str))?;
    let two = |ends: &serde_json::Value| Some((ends[0].as_u64()?, ends[1].as_u64()?));
    let windows: Vec<(u64, u64)> = times
        .iter()
        .filter_map(|line| two(&line["window"]))
        .collect();
    let [(from, to)] = windows[..] else {
        return Err(format!("one submission has one window: {windows:?}").into());
    };
    assert_eq!(to - from, 10_000_000, "the window is 10 s");
    // Each POST's bytes, taken where the client writes them: when they began to go out and when they were out.
    let sent: Vec<(u64, u64)> = times
        .iter()
        .filter(|line| line["post"] == id)
        .filter_map(|line| two(&line["out"]))
        .collect();
    let recorded = times.iter().filter(|line| !line["post"].is_null()).count();
    assert_eq!(
        (sent.len(), recorded),
        (posts.len(), posts.len()),
        "each POST on the wire has its line, and none is of another id: {times:?}"
    );
    for (n, (&(began, out), post)) in sent.iter().zip(&posts).enumerate() {
        assert!(
            from <= began && began <= out && out < to,
            "POST {n} went out at {began} to {out}, outside the window {from}..{to}"
        );
        // The recorder read it whole after the client began to write it. At its last look before that the request was not
        // whole, so bytes of it went out after that look: at the end of the window it is too late.
        assert!(
            wire::monotonic(post.asked) >= began,
            "POST {n} arrived before the client wrote it ({began})"
        );
        let after = wire::monotonic(post.after);
        assert!(
            after < to,
            "POST {n} went out after {after}, when the window had ended at {to}"
        );
    }
    let drawn: Vec<(u64, String)> = times
        .iter()
        .filter_map(|line| line["drawn"].as_u64())
        .zip(frames)
        .collect();
    let told = drawn
        .iter()
        .find(|(_, frame)| frame.contains("未接受"))
        .ok_or("no frame says 未接受")?;
    assert!(
        told.0 >= to,
        "未接受 was drawn {} us before the window ended:\n{}",
        to.saturating_sub(told.0),
        told.1
    );
    // From that frame on each one says why, none goes back to 提交中 and none has a user block.
    for (when, frame) in drawn.iter().filter(|(when, _)| *when >= told.0) {
        assert!(
            frame.contains("未接受")
                && frame.contains("DB_FULL")
                && !frame.contains("提交中")
                && !frame.contains("你："),
            "{when} us, after the window:\n{frame}"
        );
    }
    // Inside the window it is being submitted, on every frame since the first that says so. The frame on the terminal when
    // the window begins is one of them: the thread that draws does not wait for the one that sends.
    let begins = drawn.partition_point(|(when, _)| *when <= from);
    let waiting: Vec<&(u64, String)> = drawn[begins.saturating_sub(1)..]
        .iter()
        .take_while(|(when, _)| *when < to)
        .skip_while(|(_, frame)| !frame.contains("提交中"))
        .collect();
    assert!(!waiting.is_empty(), "no frame of the window says 提交中");
    // The input row shows the draft's last cells on every frame of both, as on the first.
    let input = |frame: &str| -> Option<String> {
        let row = frame.lines().find(|row| row.starts_with("> "))?;
        Some(row.trim_end().to_owned())
    };
    let shown = input(&waiting[0].1).ok_or("no input row")?;
    let cells = shown[2..].len();
    assert!(cells > 90 && draft.ends_with(&shown[2..]), "{shown:?}");
    for (when, frame) in drawn.iter().filter(|(when, _)| *when >= waiting[0].0) {
        assert_eq!(input(frame).as_ref(), Some(&shown), "{when} us:\n{frame}");
    }
    for (when, frame) in waiting {
        assert!(
            frame.contains("提交中") && !frame.contains("你："),
            "{when} us, inside the window:\n{frame}"
        );
    }
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')",
        )?,
        "0",
        "DB_FULL persisted an acceptance"
    );
    session.pty.send(b"\x03")?;
    assert_eq!(session.detach()?, Some(0));
    let _ = host.child.kill();
    let _ = host.child.wait();
    Ok(())
}

/// AC-010-03 W7/T11. After the injected quota is lifted, a new client does not resubmit on
/// attach. The user retypes the draft and submits; that action has a new command id and is the
/// only acceptance. The refused id still has none.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_recovered_user_action_uses_a_new_uuid() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-uuid-")
        .tempdir()?;
    let avail = hoh_core::space::available_bytes(dir.path())?;
    assert!(
        avail > 64 << 20,
        "recovery must not start on a low disk (available {avail})"
    );
    let preload = io_fault_shim(dir.path())?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    let arm = dir.path().join("io-fault-arm");
    let state = dir.path().join("io-fault-state");
    let draft_path = dir.path().join("draft.json");
    let command_log = dir.path().join("command-log");
    let _daemons = Daemons(project.clone());
    let mut host = start_fault_host(&project, &home, &preload, &arm, &state)?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
           ('R', 'developer', 'claude', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    let draft_s = draft_path.to_str().ok_or("draft path")?;
    let log_s = command_log.to_str().ok_or("command log path")?;
    let wire = wire::Wire::front(&project)?;
    let env = [
        ("HOH_DEBUG_TUI_DRAFT", draft_s),
        ("HOH_DEBUG_TUI_COMMAND_LOG", log_s),
    ];
    let mut session = open_attach_with(&project, &home, &env)?;
    std::fs::write(&arm, b"armed")?;
    // The same 32 KiB draft as the DB_FULL subcase (M4T02S4-107/200).
    let (draft, paste) = s4_big_draft('u');
    session.pty.send(&paste)?;
    pty::screen_until(&session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&draft_path)["draft"] == draft
    })?;
    session.pty.send(b"\r")?;
    pty::screen_until(&session.pty, 30, 100, Duration::from_secs(20), |screen| {
        screen.contains("未接受") && screen.contains("DB_FULL")
    })?;
    assert_eq!(
        s4_recorded_draft(&draft_path)["draft"],
        draft,
        "the refused draft was not kept verbatim"
    );
    let log = std::fs::read_to_string(&command_log).unwrap_or_default();
    let refused: Vec<serde_json::Value> = log
        .lines()
        .filter(|line| line.contains("SendInput"))
        .map(|line| serde_json::from_str(line).unwrap_or(serde_json::Value::Null))
        .collect();
    assert!(refused.len() >= 2, "fault injection did not retry:\n{log}");
    let old_id = refused[0]["command_id"].as_str().unwrap_or("").to_owned();
    assert!(!old_id.is_empty(), "{log}");
    // Lift the injected quota. `fired` stays set, so deleting the sticky state stops the fault.
    let _ = std::fs::remove_file(&arm);
    let _ = std::fs::remove_file(&state);
    let lines_after_refusal = log.lines().count();
    session.pty.send(b"\x03")?;
    // `detach` consumes the session and waits until that `hoh` has exited.
    assert_eq!(session.detach()?, Some(0));
    // The new client writes its own draft record; the old one must not satisfy the wait below.
    std::fs::remove_file(&draft_path)?;
    let mut again = open_attach_with(&project, &home, &env)?;
    let after_attach = std::fs::read_to_string(&command_log).unwrap_or_default();
    assert_eq!(
        after_attach.lines().count(),
        lines_after_refusal,
        "reconnect posted a command:\n{after_attach}"
    );
    // The user enters the draft and the target again and submits it explicitly.
    again.pty.send(&paste)?;
    pty::screen_until(&again.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&draft_path)["draft"] == draft
    })?;
    again.pty.send(b"\r")?;
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let accepted = scalar(
            &project,
            "SELECT count(*) FROM events WHERE kind='input.accepted'",
        )?;
        if accepted == "1" {
            break;
        }
        if std::time::Instant::now() >= end {
            let log = std::fs::read_to_string(&command_log).unwrap_or_default();
            return Err(format!("the recovered submit was not accepted:\n{log}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The 202 opened `again`'s exchange: the editor is empty and no `提交中…` remains
    // (M4T02S4-400). Until then a Ctrl+C would clear a non-empty editor and race the detach.
    pty::screen_until(&again.pty, 30, 100, WAIT, |screen| {
        !screen.contains("提交中") && s4_recorded_draft(&draft_path)["draft"] == ""
    })?;
    let log = std::fs::read_to_string(&command_log).unwrap_or_default();
    let sends: Vec<serde_json::Value> = log
        .lines()
        .filter(|line| line.contains("SendInput"))
        .map(|line| serde_json::from_str(line).unwrap_or(serde_json::Value::Null))
        .collect();
    let new_ids: Vec<_> = sends
        .iter()
        .filter(|line| line["command_id"] != old_id)
        .collect();
    assert_eq!(
        new_ids.len(),
        1,
        "reconnect or retry minted extra ids:\n{log}"
    );
    assert_eq!(new_ids[0]["status"], 202, "{log}");
    let new_id = new_ids[0]["command_id"].as_str().unwrap_or("");
    assert_ne!(new_id, old_id);
    assert!(
        is_uuid_v4(&old_id) && is_uuid_v4(new_id),
        "a command id is a random UUID: {old_id}, {new_id}"
    );
    // On the wire each POST has one of the two, as its id and as its key.
    let on_wire: std::collections::BTreeSet<String> =
        wire.commands("SendInput").iter().map(wire_id).collect();
    assert_eq!(on_wire, [old_id.clone(), new_id.to_owned()].into(), "{log}");
    assert_eq!(
        scalar(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='input.accepted' AND json_extract(payload_json,'$.command_id')={old}",
                old = sql_quote(&old_id)
            ),
        )?,
        "0",
        "the refused command was accepted"
    );
    assert_eq!(
        scalar(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='input.accepted' AND json_extract(payload_json,'$.command_id')={new}",
                new = sql_quote(new_id)
            ),
        )?,
        "1"
    );
    assert_eq!(
        scalar(
            &project,
            "SELECT count(*) FROM events WHERE kind='public.message'",
        )?,
        "1",
        "recovery wrote more than one user block"
    );
    // No extra Ctrl+C: the accepted submission cleared the editor, so one would open the menu
    // and race `detach` (M4T02S4-400).
    assert_eq!(again.detach()?, Some(0));
    let _ = host.child.kill();
    let _ = host.child.wait();
    Ok(())
}

/// A SQL string literal. The command id is a UUID from this test, not user input.
#[cfg(debug_assertions)]
fn sql_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// A probed host with run R and `developer` bound, and `hoh attach R` recording its draft and
/// its command log. The project's daemons are stopped when the guard drops.
#[cfg(debug_assertions)]
struct S4Attached {
    session: Session,
    host: ProbedHost,
    _daemons: Daemons,
    project: std::path::PathBuf,
    probe: std::path::PathBuf,
    draft: std::path::PathBuf,
    log: std::path::PathBuf,
}

#[cfg(debug_assertions)]
fn s4_attached(dir: &Path, env: &[(&str, &str)]) -> R<S4Attached> {
    let (project, home) = (dir.join("p"), dir.join("home"));
    let probe = dir.join("writer.probe");
    let draft = dir.join("draft.json");
    let log = dir.join("command-log");
    let daemons = Daemons(project.clone());
    let host = start_probed_host(&project, &home, &probe)?;
    sqlite(
        &project.join(".hoh/state.db"),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
         c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
         INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
           ('R', 'developer', 'claude', 1, 1, '2026-11-07T00:00:00Z');",
    )?;
    let draft_s = draft.to_str().ok_or("draft path")?.to_owned();
    let log_s = log.to_str().ok_or("log path")?.to_owned();
    let mut all = vec![
        ("HOH_DEBUG_TUI_DRAFT", draft_s.as_str()),
        ("HOH_DEBUG_TUI_COMMAND_LOG", log_s.as_str()),
    ];
    all.extend_from_slice(env);
    let session = open_attach_with(&project, &home, &all)?;
    Ok(S4Attached {
        session,
        host,
        _daemons: daemons,
        project,
        probe,
        draft,
        log,
    })
}

/// AC-010-02, with the window last (T04GA-R-255): the reader's window is pinned at the attach's H and held; the change of
/// mode is answered meanwhile, at a later H. The window then takes nothing of that back, on any frame, and the events go on.
#[cfg(debug_assertions)]
#[test]
fn test_010_02_a_window_that_comes_after_a_newer_answer_takes_nothing_back() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t04-gate-").tempdir()?;
    let hold = dir.path().join("hold");
    std::fs::create_dir_all(&hold)?;
    std::fs::write(hold.join("tx-snapshot"), b"1")?;
    let hold_s = hold.display().to_string();
    let mut a = s4_attached(dir.path(), &[("HOH_DEBUG_HOLD_DIR", &hold_s)])?;
    let end = std::time::Instant::now() + WAIT;
    while !hold.join("tx-snapshot.reached").exists() {
        assert!(std::time::Instant::now() < end, "the reader was not held");
        std::thread::sleep(Duration::from_millis(20));
    }
    let first = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| watermark_on(s).is_some())?;
    let pinned = watermark_on(&first).ok_or("no H")?;
    assert_eq!(modes_on(&first)?, ["AUTO"; 3], "{first}");
    a.session.pty.send(b"\x1b[Z")?;
    let newer = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        watermark_on(s) > Some(pinned) && s.contains("SetMode PLAN 已受理")
    })?;
    assert_eq!(modes_on(&newer)?, ["PLAN"; 3], "{newer}");
    let changed: i64 = scalar(
        &a.project,
        "SELECT max(seq) FROM events WHERE kind = 'run.mode_changed'",
    )?
    .parse()?;
    assert!(
        pinned < changed && Some(changed) <= watermark_on(&newer),
        "{newer}"
    );
    std::fs::remove_file(hold.join("tx-snapshot"))?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        status_seq(s) >= Some(changed) && !s.contains("载入中") && !s.contains("stale")
    })?;
    let output = a.session.pty.output();
    let entered = find(&output, b"\x1b[?1049h", 0).ok_or("no alternate screen")?;
    let frames = pty::frames(&output, entered, 30, 100)?;
    never_back(frames.iter().map(String::as_str))?;
    // From the first answer with the change in it on, there is no other mode.
    let effect = frames
        .iter()
        .skip_while(|f| watermark_on(f) < Some(changed));
    for frame in effect {
        assert_eq!(modes_on(frame)?, ["PLAN"; 3], "taken back:\n{frame}");
    }
    a.session.pty.send(b"\x03")?;
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// The SendInput lines of the command log.
#[cfg(debug_assertions)]
fn s4_sends(log: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("SendInput"))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Wait until writer job `job` waits in the held lock, found by the name on its probe lines
/// (DC-FLAKE9): another job's `waiting`, the host's own input sweep's among them, does not count.
#[cfg(debug_assertions)]
fn s4_wait_writer_waiting(probe: &Path, job: &str) -> R {
    let end = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if first_wait_of(&probe_text(probe), job).is_some_and(|wait| wait.waiting) {
            return Ok(());
        }
        if std::time::Instant::now() >= end {
            return Err(format!("{job} never waited in the lock:\n{}", probe_text(probe)).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// AC-010-03 T7/T10 with the 202 path (M4T02S4-103, M4T02S4-202, experiment E2). While the
/// SendInput waits on the writer lock the screen has no user block, only `提交中…`. Text typed
/// then belongs to the editor. The 202 opens the exchange once and removes only the accepted
/// text: `second` stays and is not sent.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_an_edit_typed_in_flight_stays_and_the_202_removes_only_the_accepted_text() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t02-s4-e2-").tempdir()?;
    let mut a = s4_attached(dir.path(), &[])?;
    let holder = hold_immediate(&a.project.join(".hoh/state.db"))?;
    a.session.pty.send(b"@developer first")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == "@developer first"
    })?;
    a.session.pty.send(b"\r")?;
    s4_wait_writer_waiting(&a.probe, SEND_INPUT_JOB)?;
    // Each clause is recorded, so a run on a build that breaks several shows all of them.
    let mut failures = Vec::new();
    std::thread::sleep(Duration::from_millis(400));
    let pending = pty::snapshot(&a.session.pty.output(), 30, 100)?;
    if pending.contains("你：") || pending.contains("→ developer") || !pending.contains("提交中")
    {
        failures.push(format!(
            "M4T02S4-202: a submission still in flight drew a user block or no 提交中:\n{pending}"
        ));
    }
    a.session.pty.send(b"second")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == "@developer firstsecond"
    })?;
    drop(holder);
    let accepted = pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(20), |s| {
        s.contains("你：@developer first") && !s.contains("提交中")
    })?;
    std::thread::sleep(Duration::from_millis(300));
    let editor = s4_recorded_draft(&a.draft)["draft"].clone();
    if editor != "second" {
        failures.push(format!(
            "M4T02S4-103 (E2): after the 202 the editor is {editor}, not the edit `second`"
        ));
    }
    if accepted.matches("你：@developer first").count() != 1 {
        failures.push(format!("one user block after the 202:\n{accepted}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
    // One submission: the held writer can outlast the host's busy timeout, and the client then
    // retries the very same body after a retryable 503 DB_BUSY (ADR-021 decision 4, client::submit).
    // Every POST carries one command id and revision; only DB_BUSY answers precede the one 202.
    let sends = s4_sends(&a.log);
    let (last, retried) = sends.split_last().ok_or("no SendInput was sent")?;
    assert_eq!(last["status"], 202, "{sends:?}");
    for send in &sends {
        assert_eq!(send["command_id"], last["command_id"], "{sends:?}");
        assert_eq!(
            send["expected_revision"], last["expected_revision"],
            "{sends:?}"
        );
    }
    for send in retried {
        assert_eq!(send["status"], 503, "{sends:?}");
        assert_eq!(send["code"], "DB_BUSY", "{sends:?}");
    }
    // FLAKE7R-101: a retry is the very same bytes, not a re-POST of a rebuilt body. Every line
    // carries the sha256 of the bytes it POSTed, and every answer before the 202 said it may be
    // retried. A command id alone cannot tell these apart: a rebuilt body keeps the id.
    let mut digest_failures = Vec::new();
    let digest = last["body_sha256"].as_str().unwrap_or_default();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        digest_failures.push(format!("the 202 line has no body digest: {last}"));
    }
    for send in &sends {
        if send["body_sha256"] != last["body_sha256"] {
            digest_failures.push(format!("a POST of other bytes than the 202's: {send}"));
        }
    }
    for send in retried {
        if send["retryable"] != true {
            digest_failures.push(format!("a retried answer not marked retryable: {send}"));
        }
    }
    assert!(digest_failures.is_empty(), "{digest_failures:#?}");
    assert_eq!(
        scalar(
            &a.project,
            "SELECT count(*) FROM events WHERE kind='input.accepted'"
        )?,
        "1"
    );
    // `second` is the user's next draft, not a resend of the accepted text: no POST follows the 202.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(s4_sends(&a.log), sends);
    a.session.pty.send(b"\x03")?;
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// AC-010-03 T7/T10 with a refusal (M4T02S4-103/104/106/202, experiments E3 and E4 and the
/// interleaved exchange). `@developer first⏎tail-text⏎` arrives in one read while the writer is
/// held. `second` is typed later and the mode is cycled, which opens its own exchange. The
/// SendInput ends in a pre-acceptance 503 `DB_BUSY`: the editor keeps the user's edit, the
/// target stays, the refused input never appears as `你：`, the mode exchange stays, the
/// refusal is on screen, and the same-read tail does not become a command.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_a_refusal_keeps_the_edit_drops_the_tail_and_leaves_other_exchanges() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t02-s4-e3-").tempdir()?;
    let mut a = s4_attached(dir.path(), &[])?;
    let holder = hold_immediate(&a.project.join(".hoh/state.db"))?;
    a.session.pty.send(b"@developer first\rtail-text\r")?;
    s4_wait_writer_waiting(&a.probe, SEND_INPUT_JOB)?;
    a.session.pty.send(b"second")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == "@developer firstsecond"
    })?;
    a.session.pty.send(b"\x1b[Z")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        s.contains("你：切换模式")
    })?;
    let refused = pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(30), |s| {
        s.contains("未接受") && s.contains("DB_BUSY")
    })?;
    // Each clause is recorded, so a run on a build that breaks several shows all of them.
    let mut failures = Vec::new();
    std::thread::sleep(Duration::from_millis(300));
    let recorded = s4_recorded_draft(&a.draft);
    if recorded["draft"] != "@developer firstsecond" {
        failures.push(format!(
            "M4T02S4-103 (E3): the refusal overwrote the edit typed in flight: {}",
            recorded["draft"]
        ));
    }
    if recorded["target"] != "developer" {
        failures.push(format!("the target was not kept: {}", recorded["target"]));
    }
    if refused.contains("你：@developer") {
        failures.push(format!(
            "M4T02S4-202: the refused input became a user block:\n{refused}"
        ));
    }
    if !refused.contains("你：切换模式") {
        failures.push(format!(
            "M4T02S4-106/202 (interleaved): the refusal removed another exchange:\n{refused}"
        ));
    }
    // The tail waited for the hold and was dropped with the refusal.
    std::thread::sleep(Duration::from_millis(1500));
    let sends = s4_sends(&a.log);
    let ids: std::collections::BTreeSet<String> = sends
        .iter()
        .filter_map(|send| send["command_id"].as_str().map(str::to_owned))
        .collect();
    if ids.len() != 1 || sends.iter().any(|send| send["status"] != 503) {
        failures.push(format!(
            "M4T02S4-104 (E4): the tail became a new command: {sends:?}"
        ));
    }
    let after = pty::snapshot(&a.session.pty.output(), 30, 100)?;
    if after.contains("tail-text") {
        failures.push(format!("M4T02S4-104 (E4): the tail was typed:\n{after}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!(
        s4_recorded_draft(&a.draft)["draft"],
        "@developer firstsecond"
    );
    assert_eq!(
        scalar(
            &a.project,
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')"
        )?,
        "0",
        "a refused input has an acceptance fact"
    );
    drop(holder);
    a.session.pty.send(b"\x03")?;
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// The screen's text with its wrapped rows joined.
#[cfg(debug_assertions)]
fn s4_flat(screen: &str) -> String {
    screen.lines().map(str::trim_end).collect()
}

/// What is wrong with the log lines of one submission's attempts: every attempt has the one non-empty command id and
/// the one sha256 of the bytes it POSTed, and each but the last was answered a retryable 503 `DB_BUSY`.
#[cfg(debug_assertions)]
fn s4_busy_then(sends: &[serde_json::Value]) -> Vec<String> {
    let mut problems = Vec::new();
    for (n, send) in sends.iter().enumerate() {
        let id = send["command_id"].as_str().unwrap_or_default();
        let digest = send["body_sha256"].as_str().unwrap_or_default();
        if !is_uuid_v4(id) || send["command_id"] != sends[0]["command_id"] {
            problems.push(format!("attempt {n} has another or no command id: {send}"));
        }
        if digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || send["body_sha256"] != sends[0]["body_sha256"]
        {
            problems.push(format!(
                "attempt {n} has another or no sha256 of its bytes: {send}"
            ));
        }
        if n + 1 < sends.len()
            && (send["status"] != 503 || send["code"] != "DB_BUSY" || send["retryable"] != true)
        {
            problems.push(format!(
                "attempt {n} was not refused for now as DB_BUSY: {send}"
            ));
        }
    }
    problems
}

/// AC-010-03, FLB-R-100 (DC-FLAKE71B E2 and E3; ADR-041 decision 40). The first attempt is answered 503 `DB_BUSY`. The
/// second starts inside the 10 s window and waits in the writer past the window's end; then the outside lock goes and
/// the host commits it and answers 202. That answer is the submission's: until it comes the screen says `提交中…` and
/// no refusal, then the exchange opens and the draft is cleared. A real host, client, terminal and SQLite.
///
/// A DB_BUSY takes 5 s, so two of them pass the window's end by 0.2 s only: the worker is parked between the two, after
/// its first answer, at the debug command log (a FIFO in its place, which it reads before it adds a line).
#[cfg(debug_assertions)]
#[test]
fn flbr100_test_010_03_a_last_attempt_the_host_commits_after_the_window_is_accepted() -> R {
    use rustix::fs::{CWD, FileType, Mode, OFlags};
    use std::io::Write as _;
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-commit-")
        .tempdir()?;
    let mut a = s4_attached(dir.path(), &[])?;
    let holder = hold_immediate(&a.project.join(".hoh/state.db"))?;
    a.session.pty.send(b"@developer first")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == "@developer first"
    })?;
    let entered = std::time::Instant::now();
    a.session.pty.send(b"\r")?;
    // The FIFO stands before the first answer can come, 5 s after the Enter: the draw thread's `bound` line is the last
    // one before that answer. The probe's `waiting` says less: a job of the host's own often waits in the lock first,
    // and the send then waits only for what is left of its 5 s, at times a few milliseconds (FLAKE-100).
    let bound = loop {
        let log = std::fs::read(&a.log).unwrap_or_default();
        if String::from_utf8_lossy(&log).contains("\"bound\"") {
            break log;
        }
        if entered.elapsed() > Duration::from_secs(4) {
            return Err("the send was not bound to a command id".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    std::fs::rename(&a.log, dir.path().join("command-log.bound"))?;
    rustix::fs::mknodat(CWD, &a.log, FileType::Fifo, Mode::from_raw_mode(0o600), 0)?;
    // Opens once the worker has the FIFO open: it was answered.
    let parked = loop {
        match rustix::fs::open(
            &a.log,
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => break std::fs::File::from(fd),
            Err(rustix::io::Errno::NXIO) if entered.elapsed() < Duration::from_secs(8) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(format!("the first attempt was not answered: {e}").into()),
        }
    };
    println!("the first answer at {:.2?}", entered.elapsed());
    // Late in the window, so that the second attempt outlasts it, and a second before its last one.
    std::thread::sleep(Duration::from_millis(7_700).saturating_sub(entered.elapsed()));
    (&parked).write_all(&bound)?;
    drop(parked);
    // The window ended; the second attempt, begun in it, has 2 s left of its own wait for the lock.
    std::thread::sleep(Duration::from_millis(10_800).saturating_sub(entered.elapsed()));
    let mut failures = Vec::new();
    let refusals = ["未接受", "未受理", "结果未知"];
    let pending = pty::snapshot(&a.session.pty.output(), 30, 100)?;
    if !pending.contains("提交中") || refusals.iter().any(|said| pending.contains(said)) {
        failures.push(format!(
            "the last attempt waits at the host and the screen does not say 提交中 alone: {:?}\n{pending}",
            s4_sends(&a.log)
        ));
    }
    let accepted = "SELECT count(*) FROM events WHERE kind='input.accepted'";
    assert_eq!(
        scalar(&a.project, accepted)?,
        "0",
        "accepted under the lock"
    );
    drop(holder);
    let settled = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        s.contains("已接受") && s4_recorded_draft(&a.draft)["draft"] == ""
    });
    let after = match settled {
        Ok(screen) => screen,
        Err(e) => {
            failures.push(format!("the host's 202 did not settle the submission: {e}"));
            pty::snapshot(&a.session.pty.output(), 30, 100)?
        }
    };
    let waits: Vec<String> = probe_text(&a.probe)
        .lines()
        .filter(|line| line.ends_with(SEND_INPUT_JOB))
        .map(str::to_owned)
        .collect();
    println!(
        "after the commit, {:.2?}: {waits:?}\n{after}",
        entered.elapsed()
    );
    if refusals.iter().any(|said| after.contains(said)) {
        failures.push(format!(
            "the host accepted the command and the screen says it did not:\n{after}"
        ));
    }
    if after.matches("你：@developer first").count() != 1 {
        failures.push(format!(
            "the accepted input is not one user block:\n{after}"
        ));
    }
    let sends = s4_sends(&a.log);
    failures.extend(s4_busy_then(&sends));
    if sends.len() != 2 || sends[1]["status"] != 202 {
        failures.push(format!("not one DB_BUSY, then the 202: {sends:?}"));
    }
    let id = sql_quote(
        sends
            .first()
            .and_then(|send| send["command_id"].as_str())
            .unwrap_or_default(),
    );
    let stored = (
        scalar(&a.project, accepted)?,
        scalar(
            &a.project,
            &format!("SELECT count(*) FROM commands WHERE command_id={id}"),
        )?,
    );
    if stored != ("1".to_owned(), "1".to_owned()) {
        failures.push(format!(
            "acceptances and commands of {id} at the host: {stored:?}"
        ));
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// When a request was read whole, and its bytes as they came.
#[cfg(debug_assertions)]
type Taken = (std::time::Instant, Vec<u8>);

/// A host that answers the health check and takes a POST without ever answering it, on a socket of its own. From its
/// start to its drop the project's `host.json` names it, with the real host's token: a client that looks for the host
/// between two attempts finds this one.
#[cfg(debug_assertions)]
struct Unanswering {
    /// Each POST it read whole.
    posts: std::sync::Arc<std::sync::Mutex<Vec<Taken>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    serving: Option<std::thread::JoinHandle<()>>,
    host_json: std::path::PathBuf,
    real: Vec<u8>,
}

#[cfg(debug_assertions)]
impl Unanswering {
    fn start(dir: &Path, project: &Path) -> R<Self> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let socket = dir.join("unanswering.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let posts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (took, stopped) = (posts.clone(), stop.clone());
        let serving = std::thread::spawn(move || {
            let mut open = Vec::new();
            while !stopped.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                if let Ok(Some(post)) = Self::take(&stream)
                    && let Ok(mut took) = took.lock()
                {
                    took.push((std::time::Instant::now(), post));
                }
                open.push(stream);
            }
        });
        let host_json = project.join(".hoh/host.json");
        let real = std::fs::read(&host_json)?;
        let mut other: serde_json::Value = serde_json::from_slice(&real)?;
        other["socket"] = serde_json::json!(socket);
        let this = Self {
            posts,
            stop,
            serving: Some(serving),
            host_json,
            real,
        };
        this.publish(other.to_string().as_bytes())?;
        Ok(this)
    }

    /// `host.json` replaced whole.
    fn publish(&self, bytes: &[u8]) -> R {
        let next = self.host_json.with_extension("next");
        std::fs::write(&next, bytes)?;
        std::fs::rename(&next, &self.host_json)?;
        Ok(())
    }

    /// One request read whole: a POST's bytes; a health check is answered 200 at once.
    fn take(mut stream: &std::os::unix::net::UnixStream) -> std::io::Result<Option<Vec<u8>>> {
        use std::io::{BufRead as _, Read as _, Write as _};
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = std::io::BufReader::new(stream);
        let (mut bytes, mut length) = (Vec::new(), 0);
        loop {
            let from = bytes.len();
            let end = reader.read_until(b'\n', &mut bytes)? <= 2;
            let line = String::from_utf8_lossy(&bytes[from..]).to_ascii_lowercase();
            if let Some(n) = line.strip_prefix("content-length:") {
                length = n.trim().parse().unwrap_or(0);
            }
            if end {
                break;
            }
        }
        let head = bytes.len();
        bytes.resize(head + length, 0);
        reader.read_exact(&mut bytes[head..])?;
        if bytes.starts_with(b"POST ") {
            return Ok(Some(bytes));
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")?;
        Ok(None)
    }

    fn posts(&self) -> Vec<(std::time::Instant, Vec<u8>)> {
        self.posts
            .lock()
            .map(|posts| posts.clone())
            .unwrap_or_default()
    }
}

#[cfg(debug_assertions)]
impl Drop for Unanswering {
    fn drop(&mut self) {
        let _ = self.publish(&self.real);
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(serving) = self.serving.take() {
            let _ = serving.join();
        }
    }
}

/// AC-010-03, FLB-R-103 and FLB-R-105 (DC-FLAKE71B E3 and E5; ADR-041 decisions 40, 41 and 59). The unknown outcome,
/// controlled: the first attempt is answered 503 `DB_BUSY` by the real host, the second is read whole by a host that
/// never answers it ([`Unanswering`], a mock). Its client waits for that answer until 10 s after the attempt began, not
/// shorter and not longer, then says that the result is unknown and what the host answered before; it claims neither
/// an acceptance nor a refusal, keeps the draft and the target and drops the tail of the same read. The very bytes the
/// second attempt sent then reach the real host, as they would have from a host that was only slow: it accepts them,
/// and that is its own event row beside the unknown result.
#[cfg(debug_assertions)]
#[test]
fn flbr103_test_010_03_an_unanswered_last_attempt_is_an_unknown_result_that_keeps_the_refusal() -> R
{
    use rustix::fs::{CWD, FileType, Mode, OFlags};
    use std::io::{Read as _, Write as _};
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-unknown-")
        .tempdir()?;
    let mut a = s4_attached(dir.path(), &[])?;
    let holder = hold_immediate(&a.project.join(".hoh/state.db"))?;
    a.session.pty.send(b"@developer first\rtail-text\r")?;
    let entered = std::time::Instant::now();
    // The worker writes down each answer before it goes on. A FIFO in the log's place from the draw thread's `bound`
    // line on, 5 s before the first answer, parks it there: the silent host is up before the second attempt however
    // late this thread runs (FLKD-R-100-B1; as FLAKE-100).
    let bound = loop {
        let log = std::fs::read(&a.log).unwrap_or_default();
        if String::from_utf8_lossy(&log).contains("\"bound\"") {
            break log;
        }
        if entered.elapsed() > Duration::from_secs(4) {
            return Err("the send was not bound to a command id".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    std::fs::rename(&a.log, dir.path().join("command-log.bound"))?;
    rustix::fs::mknodat(CWD, &a.log, FileType::Fifo, Mode::from_raw_mode(0o600), 0)?;
    // Opens once the worker has the FIFO open: the first attempt was answered.
    let mut parked = loop {
        match rustix::fs::open(
            &a.log,
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => break std::fs::File::from(fd),
            Err(rustix::io::Errno::NXIO) if entered.elapsed() < Duration::from_secs(8) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(format!("the first attempt was not answered: {e}").into()),
        }
    };
    let unanswering = Unanswering::start(dir.path(), &a.project)?;
    parked.write_all(&bound)?;
    drop(parked);
    let said = ["结果未知", "未接受", "未受理", "已接受"];
    let screen = pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(30), |s| {
        said.iter().any(|said| s4_flat(s).contains(said))
    })?;
    let ended = std::time::Instant::now();
    println!("{screen}");
    let mut failures = Vec::new();
    let flat = s4_flat(&screen);
    for part in [
        "输入结果未知",
        "10 s 内没有回答",
        "未确认受理",
        "503 DB_BUSY",
    ] {
        if !flat.contains(part) {
            failures.push(format!("the unknown result does not say {part:?}"));
        }
    }
    for claim in ["未接受", "未受理", "nothing was written", "你：@developer"] {
        if flat.contains(claim) {
            failures.push(format!(
                "the result is unknown and the screen says {claim:?}"
            ));
        }
    }
    // The attempt that had no answer was made, once, and awaited for its 10 s.
    let posts = unanswering.posts();
    let waited: Vec<Duration> = posts.iter().map(|(at, _)| ended - *at).collect();
    let own = hoh_client::HostInfo::WAIT;
    if waited.len() != 1 || waited[0] + Duration::from_secs(1) < own || waited[0] > own * 3 / 2 {
        failures.push(format!(
            "not one attempt awaited for {own:?}: the result came {waited:.2?} after it"
        ));
    }
    // The tail waited for the hold and was dropped with the result.
    std::thread::sleep(Duration::from_millis(1500));
    let sends = s4_sends(&a.log);
    println!("{waited:.2?} {sends:#?}");
    failures.extend(s4_busy_then(&sends));
    if sends.len() != 2
        || !sends[1]["status"].is_null()
        || !sends[1]["code"].is_null()
        || !sends[1]["retryable"].is_null()
    {
        failures.push(format!("not one DB_BUSY, then no answer: {sends:?}"));
    }
    let sent = posts.first().map(|(_, bytes)| bytes.clone());
    let sent = sent.unwrap_or_default();
    let at = sent.windows(4).position(|end| end == b"\r\n\r\n");
    let body = at.map(|at| &sent[at + 4..]).unwrap_or_default();
    let command: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    if command["command_id"] != sends[0]["command_id"]
        || command["idempotency_key"] != sends[0]["command_id"]
        || world::sha256_hex(body) != sends[0]["body_sha256"]
    {
        failures.push(format!(
            "the unanswered attempt did not send the logged command's bytes: {command}"
        ));
    }
    let recorded = s4_recorded_draft(&a.draft);
    if recorded["draft"] != "@developer first" || recorded["target"] != "developer" {
        failures.push(format!(
            "the draft and the target were not kept: {recorded}"
        ));
    }
    let after = pty::snapshot(&a.session.pty.output(), 30, 100)?;
    if after.contains("tail-text") {
        failures.push(format!("the tail was typed:\n{after}"));
    }
    let accepted = "SELECT count(*) FROM events WHERE kind='input.accepted'";
    if scalar(&a.project, accepted)? != "0" {
        failures.push("accepted under the lock".to_owned());
    }
    assert!(failures.is_empty(), "{failures:#?}");
    // Decision 59: the accepted command of the retired id is its own event row, the bar stays.
    drop(holder);
    let real: serde_json::Value = serde_json::from_slice(&unanswering.real)?;
    let mut late = std::os::unix::net::UnixStream::connect(
        real["socket"].as_str().ok_or("the host's socket")?,
    )?;
    late.set_read_timeout(Some(WAIT))?;
    late.write_all(&sent)?;
    let mut answer = String::new();
    late.read_to_string(&mut answer)?;
    assert!(answer.starts_with("HTTP/1.1 202 "), "{answer}");
    let late = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        s.contains("input.accepted")
    })?;
    println!("{late}");
    assert!(s4_flat(&late).contains("输入结果未知"), "{late}");
    assert!(!late.contains("你：@developer"), "{late}");
    assert_eq!(scalar(&a.project, accepted)?, "1");
    assert_eq!(s4_recorded_draft(&a.draft)["draft"], "@developer first");
    drop(unanswering);
    a.session.pty.send(b"\x03")?;
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// M4T02S4-105, experiment P1. The worker's job panics. The panic is caught and comes back as
/// that submission's unknown result; the terminal stays in TUI mode (raw, not the baseline),
/// the panic text is not printed over the screen, and the next submission is sent and accepted.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_a_worker_panic_is_reported_and_the_terminal_stays_in_the_tui() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new().prefix("m4t02-s4-p1-").tempdir()?;
    let trigger = dir.path().join("worker.panic");
    std::fs::write(&trigger, b"once")?;
    let trigger_s = trigger.to_str().ok_or("trigger path")?.to_owned();
    let mut a = s4_attached(dir.path(), &[("HOH_DEBUG_TUI_WORKER_PANIC", &trigger_s)])?;
    a.session.pty.send(b"@developer boom\r")?;
    let reported = pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(10), |s| {
        s.contains("结果未知")
    })?;
    assert!(!trigger.exists(), "the panic hook was not reached");
    // The message is the refusal's reason. The panic hook's own output is not on the screen.
    assert!(
        !reported.contains("panicked at") && !reported.contains("RUST_BACKTRACE"),
        "the panic hook printed over the TUI:\n{reported}"
    );
    assert!(!reported.contains("你：@developer boom"), "{reported}");
    assert_ne!(
        a.session.pty.stty()?,
        a.session.baseline,
        "the terminal was restored while hoh still runs"
    );
    // The refused text is still the draft. Clear it and send another one.
    a.session.pty.send(b"\x03")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == ""
    })?;
    a.session.pty.send(b"@developer after\r")?;
    pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(20), |s| {
        s.contains("你：@developer after")
    })?;
    let sends = s4_sends(&a.log);
    assert!(
        sends.iter().any(|send| send["status"] == 202),
        "the submission after the panic was not accepted: {sends:?}"
    );
    assert_eq!(a.session.detach()?, Some(0));
    let _ = a.host.child.kill();
    let _ = a.host.child.wait();
    Ok(())
}

/// M4T02S4-300 (DC-M4T02S4b items 1 and 3). Another client's same-text input is committed and
/// accepted while this client's stream is down, after its last snapshot and before its Enter.
/// On reconnect the replayed echo reaches the shell while this client's own SendInput waits on
/// the writer lock. The echo is a host fact, not this submission's acceptance: the draft and the
/// target stay, `提交中…` stays, nothing of this input is accepted, and the store holds only the
/// old command. Before fix2 the echo's text and seq promoted the pending submission.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_an_old_echo_replayed_before_enter_does_not_accept_the_new_input() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-oldecho-")
        .tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(&home)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _daemons = Daemons(project.clone());
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit()",
            "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
               ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
             INSERT INTO role_bindings(run_id, role, agent, role_epoch, config_revision, bound_at) VALUES
               ('R', 'developer', 'claude', 1, 1, '2026-11-07T00:00:00Z');",
        )?;
        std::thread::sleep(Duration::from_millis(250));
        let committed = runtime.block_on(host.store().commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: host.project_id.clone(),
                event_id: "drop-here".into(),
                run_id: Some("R".into()),
                kind: hoh_core::kinds::ProducedEventKind::PublicMessage,
                payload: serde_json::json!({"speaker":"system","text":"drop-here"}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        }))?;
        let seq = committed.event_seqs[0].to_string();
        let gate = dir.path().join("gate");
        std::fs::write(&gate, b"hold")?;
        let draft = dir.path().join("draft.json");
        let log = dir.path().join("log");
        let (gate_s, draft_s, log_s) = (
            gate.display().to_string(),
            draft.display().to_string(),
            log.display().to_string(),
        );
        let mut session = open_attach_with(
            &project,
            &home,
            &[
                ("HOH_DEBUG_TUI_DROP_AFTER_SEQ", &seq),
                ("HOH_DEBUG_TUI_LINK_GATE", &gate_s),
                ("HOH_DEBUG_TUI_DRAFT", &draft_s),
                ("HOH_DEBUG_TUI_COMMAND_LOG", &log_s),
            ],
        )?;
        pty::screen_until(&session.pty, 30, 100, WAIT, |s| s.contains("stale"))?;
        // A different client submits and receives 202 before our Enter: an authentic old echo.
        let (status, old) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&serde_json::json!({
                "schema_version":"1.0","command_id":"old-command","idempotency_key":"old-command",
                "expected_revision":1,"kind":"SendInput","run_id":"R",
                "payload":{"text":"repeated","target_role":"developer","input_kind":"ASK"}
            })),
        ))?;
        assert_eq!(status, 202, "old action {old}");
        let old_max = scalar(&project, "SELECT max(seq) FROM events")?;
        let holder = hold_immediate(&project.join(".hoh/state.db"))?;
        session.pty.send(b"@developer repeated\r")?;
        pty::screen_until(&session.pty, 30, 100, WAIT, |s| s.contains("提交中"))?;
        assert!(
            s4_sends(&log).is_empty(),
            "the POST did not wait for the writer"
        );
        std::fs::remove_file(&gate)?;
        // The stream is back and past the old echo; the POST still waits on the lock.
        let shown = pty::screen_until(&session.pty, 30, 100, WAIT, |s| {
            s4_status_line(s).contains(&format!("#{old_max}"))
                && !s4_status_line(s).contains("stale")
                && s.contains("你：repeated")
        })?;
        std::thread::sleep(Duration::from_millis(500));
        let recorded = s4_recorded_draft(&draft);
        // Each clause is recorded, so a run on a build that breaks several shows all of them.
        let mut failures = Vec::new();
        if recorded["draft"] != "@developer repeated" {
            failures.push(format!(
                "the replayed old echo cleared or changed the draft: {}",
                recorded["draft"]
            ));
        }
        if recorded["target"] != "developer" {
            failures.push(format!("the target was not kept: {}", recorded["target"]));
        }
        if !shown.contains("提交中") {
            failures.push(format!("the submission is no longer pending:\n{shown}"));
        }
        if shown.contains("已接受") || shown.contains("→ developer") {
            failures.push(format!(
                "the replayed old echo was taken as this input's acceptance:\n{shown}"
            ));
        }
        if shown.matches("你：repeated").count() != 1 {
            failures.push(format!(
                "the old echo is not drawn as one host fact:\n{shown}"
            ));
        }
        if !s4_sends(&log).is_empty() {
            failures.push(format!(
                "the POST did not wait for the writer: {:?}",
                s4_sends(&log)
            ));
        }
        let commands = scalar(&project, "SELECT count(*) FROM commands")?;
        if commands != "1" {
            failures.push(format!(
                "commands accepted: {commands}, not only the old one"
            ));
        }
        assert_eq!(session.detach()?, Some(0));
        drop(holder);
        assert!(failures.is_empty(), "{failures:#?}");
        Ok(())
    }));
    runtime.block_on(host.shutdown());
    match result {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

/// M4T02S4-402 (DC-M4T02S4b item 1). The host dies after the attach. Enter on `@developer
/// kept-draft` resolves the target through getRun, which fails: the project directory is held
/// by the test before the host is killed, so the client's second attempt (a host started again)
/// cannot succeed within its 10 s. That host read error is a pre-acceptance failure of the worker
/// path: the draft and the target stay verbatim, there is no user block, no history entry and no
/// POST, and the reason is pinned. Before fix2 `discard_unsent` cleared the editor, wrote the
/// history and drew `你：`.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_a_host_error_resolving_the_target_keeps_the_draft_and_the_target() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-hosterr-")
        .tempdir()?;
    let mut a = s4_attached(dir.path(), &[])?;
    // While the project directory is locked no client can start another. The test takes it before the host is
    // gone: once the TUI's reader saw its stream die (500 ms later) its own `ensure` takes the project to start a
    // host, and a single non-blocking take after that loses the race (FLAKE-67: Os code 11 WouldBlock in CI).
    let project_lock = std::fs::File::open(&a.project)?;
    rustix::fs::flock(
        &project_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    // The host is gone.
    a.host.child.kill()?;
    a.host.child.wait()?;
    a.session.pty.send(b"@developer kept-draft")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == "@developer kept-draft"
    })?;
    a.session.pty.send(b"\r")?;
    // getRun cannot connect, `ensure` waits the client's 10 s for the project, then the reason is pinned.
    let shown = pty::screen_until(&a.session.pty, 30, 100, Duration::from_secs(30), |s| {
        s.contains("输入未发送")
    })?;
    std::thread::sleep(Duration::from_millis(300));
    let recorded = s4_recorded_draft(&a.draft);
    let mut failures = Vec::new();
    if recorded["draft"] != "@developer kept-draft" {
        failures.push(format!(
            "the host error cleared the draft: {}",
            recorded["draft"]
        ));
    }
    if recorded["target"] != "developer" {
        failures.push(format!("the target was not kept: {}", recorded["target"]));
    }
    if shown.contains("你：") {
        failures.push(format!("a host read error drew a user block:\n{shown}"));
    }
    if shown.contains("提交中") {
        failures.push(format!("the submission is still pending:\n{shown}"));
    }
    if !shown.contains("输入未发送：") {
        failures.push(format!("the reason is not on screen:\n{shown}"));
    }
    let history = a.project.join(".hoh/input-history.jsonl");
    let written = std::fs::read_to_string(&history).unwrap_or_default();
    if written.contains("kept-draft") {
        failures.push(format!(
            "the unsent draft was written to the history: {written}"
        ));
    }
    if !s4_sends(&a.log).is_empty() {
        failures.push(format!("a POST was sent: {:?}", s4_sends(&a.log)));
    }
    if scalar(&a.project, "SELECT count(*) FROM commands")? != "0" {
        failures.push("a command reached the store".to_owned());
    }
    // The refusal stays pinned while the editor is cleared and refilled (it is not a `say`).
    a.session.pty.send(b"\x03")?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == ""
    })?;
    a.session.pty.send(b"x")?;
    let still = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        s4_recorded_draft(&a.draft)["draft"] == "x" && s.contains("输入未发送")
    })?;
    if !still.contains("输入未发送：") {
        failures.push(format!("the refusal was not pinned:\n{still}"));
    }
    assert_eq!(a.session.detach()?, Some(0));
    drop(project_lock);
    assert!(failures.is_empty(), "{failures:#?}");
    Ok(())
}

/// FLAKE-71a: the worker's effect is held (`hold/worker-effect`, `HOH_DEBUG_HOLD_DIR`) until this
/// guard lets it go: on every way out of the test from the hold's creation on (FLB-R-106).
#[cfg(debug_assertions)]
struct WorkerEffectGuard {
    gate: std::path::PathBuf,
    reached: bool,
}

#[cfg(debug_assertions)]
impl WorkerEffectGuard {
    /// Close the hold of `hold`, a directory made now.
    fn close(hold: &Path) -> R<Self> {
        std::fs::create_dir_all(hold)?;
        let gate = hold.join("worker-effect");
        std::fs::write(&gate, b"1")?;
        Ok(Self {
            gate,
            reached: false,
        })
    }

    /// Wait for the worker to reach its hold, at most as long as the product may take to get there
    /// from a host that answers: getRun, the submission answered 409, getRun and the submission
    /// answered 202. A getRun is bounded by [`hoh_client::HostInfo::WAIT`], a submission by twice as
    /// much, its window and its last attempt (DC-FLAKE71B E4).
    fn wait(&mut self) {
        self.wait_for(6 * hoh_client::HostInfo::WAIT);
    }

    fn wait_for(&mut self, bound: Duration) {
        let reached = self.gate.with_extension("reached");
        let end = std::time::Instant::now() + bound;
        while !reached.exists() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.reached = reached.exists();
    }

    fn reached(&self) -> bool {
        self.reached
    }

    /// Let the worker go on, or why it stays held.
    fn release(self) -> R {
        std::fs::remove_file(&self.gate)
            .map_err(|e| format!("the hold {} was not opened: {e}", self.gate.display()).into())
    }
}

#[cfg(debug_assertions)]
impl Drop for WorkerEffectGuard {
    /// On every way out, a wait that gave up too: the worker would stay in its hold for 30 s. After
    /// a release the hold is gone already.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.gate);
    }
}

/// What the wait for the 202 of [`WorkerEffectGuard`]'s test says when it gave up.
#[cfg(debug_assertions)]
fn s4_unaccepted(error: &str, failures: &[String], reached: bool, log: &Path) -> String {
    format!(
        "{error}\nclauses that failed before: {failures:#?}\nworker-effect reached: {reached}\n\
         SendInputs: {:#?}",
        s4_sends(log)
    )
}

/// The last 2000 characters of `file`, for a failure's message.
#[cfg(debug_assertions)]
fn s4_tail(file: &Path) -> String {
    match std::fs::read(file) {
        Err(_) => "(absent)".to_owned(),
        Ok(bytes) if bytes.is_empty() => "(empty)".to_owned(),
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let skip = text.chars().count().saturating_sub(2000);
            text.chars().skip(skip).collect()
        }
    }
}

/// TEST-010-03 (FLAKE-71a): the worker may reach its hold any time within the product's own client
/// bound, so a `.reached` file that appears after a guessed 5 s must be seen, and the hold file must
/// be gone afterwards.
#[cfg(debug_assertions)]
#[test]
fn flake71a_test_010_03_a_reached_file_inside_the_product_bound_releases_the_hold() -> R {
    let dir = tempfile::tempdir()?;
    let hold = dir.path().join("hold");
    let mut guard = WorkerEffectGuard::close(&hold)?;
    let reached = hold.join("worker-effect.reached");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(6));
        std::fs::write(&reached, b"1").is_ok()
    });
    guard.wait();
    let saw = guard.reached();
    guard.release()?;
    assert!(
        writer.join().is_ok_and(|wrote| wrote),
        "the reached file was not written"
    );
    let mut problems = Vec::new();
    if !saw {
        problems.push(
            "a reached file that appears after the guessed 5s and within the product bound was missed",
        );
    }
    if hold.join("worker-effect").exists() {
        problems.push("the hold file survived the timed-out wait");
    }
    assert!(problems.is_empty(), "{problems:?}");
    Ok(())
}

/// TEST-010-03 (FLAKE-71a): the hold is let go however the test goes on: released after a wait that
/// gave up, or the guard dropped by an early return. A hold left closed keeps the worker for
/// `debug_hold`'s 30 s, longer than the test then waits for the 202.
#[cfg(debug_assertions)]
#[test]
fn flake71a_test_010_03_a_wait_that_gave_up_still_lets_the_worker_go() -> R {
    let dir = tempfile::tempdir()?;
    let mut problems = Vec::new();
    for (how, reached) in [
        ("released after a wait that gave up", false),
        ("dropped after a wait that gave up", false),
        ("dropped with the hold reached", true),
    ] {
        let hold = dir.path().join(how);
        let mut guard = WorkerEffectGuard::close(&hold)?;
        if reached {
            std::fs::write(hold.join("worker-effect.reached"), b"1")?;
        }
        guard.wait_for(Duration::from_millis(40));
        assert_eq!(guard.reached(), reached, "{how}");
        if how.starts_with("released") {
            guard.release()?;
        } else {
            drop(guard);
        }
        if hold.join("worker-effect").exists() {
            problems.push(format!("{how}: the hold file stays"));
        }
    }
    assert!(problems.is_empty(), "{problems:?}");
    Ok(())
}

/// TEST-010-03 (FLB-R-106): the hold is the guard's from its creation on, so a test that fails before it
/// waits (its attach, a paste) lets the worker go too, by an error's way out or by a panic's; and a
/// release that did not open the hold says so: the test would go on with a worker held for 30 s.
#[cfg(debug_assertions)]
#[test]
fn flbr106_test_010_03_the_hold_is_the_guards_from_its_creation_and_a_failed_release_is_said() -> R
{
    let dir = tempfile::tempdir()?;
    let mut problems = Vec::new();
    let gate = |how: &str| dir.path().join(how).join("worker-effect");
    let failing = |how: &str, panics: bool| -> R {
        let _guard = WorkerEffectGuard::close(&dir.path().join(how))?;
        assert!(!panics, "a step before the wait panics");
        Err("a step before the wait fails".into())
    };
    if failing("an error", false).is_ok() || gate("an error").exists() {
        problems.push("an error before the wait leaves the hold closed".to_owned());
    }
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = failing("a panic", true);
    }));
    if unwound.is_ok() || gate("a panic").exists() {
        problems.push("a panic before the wait leaves the hold closed".to_owned());
    }
    let mut guard = WorkerEffectGuard::close(&dir.path().join("stuck"))?;
    guard.wait_for(Duration::ZERO);
    // A directory in the hold's place: it exists, so the worker stays held, and is no file to remove.
    std::fs::remove_file(gate("stuck"))?;
    std::fs::create_dir(gate("stuck"))?;
    match guard.release() {
        Ok(()) => problems.push("a release that left the hold closed says nothing".to_owned()),
        Err(e) if e.to_string().contains("worker-effect") => {}
        Err(e) => problems.push(format!("the failed release does not name the hold: {e}")),
    }
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// TEST-010-03 (FLAKE-71a, FLAKE-71b): what the two waits say when they give up names what happened
/// at the client and the host: the clauses that failed before, whether the hold was reached, each
/// POST with its answer, the elapsed time and the host's last words, the last 2000
/// characters of a file at most.
#[cfg(debug_assertions)]
#[test]
fn flake71_test_010_03_the_waits_that_give_up_say_what_was_sent_and_answered() -> R {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("command-log");
    std::fs::write(
        &log,
        "{\"bound\":\"id-1\"}\n\
         {\"kind\":\"SendInput\",\"command_id\":\"id-1\",\"status\":503,\"code\":\"DB_FULL\"}\n\
         {\"kind\":\"SendInput\",\"command_id\":\"id-1\",\"status\":null,\"code\":null}\n",
    )?;
    let err = dir.path().join("host-start.err");
    std::fs::write(
        &err,
        format!("the first line\n{}\nthe last line\n", "x".repeat(5000)),
    )?;
    let unaccepted = s4_unaccepted(
        "the screen was not as wanted",
        &["the hold was not reached".to_owned()],
        false,
        &log,
    );
    let never =
        s4_db_full_never_shown("the last screen", Duration::from_millis(22_090), &log, &err);
    let mut problems = Vec::new();
    for (what, said, wanted) in [
        (
            "unaccepted",
            &unaccepted,
            vec![
                "the screen was not as wanted",
                "the hold was not reached",
                "worker-effect reached: false",
                "\"DB_FULL\"",
                "id-1",
            ],
        ),
        (
            "never shown",
            &never,
            vec![
                "DB_FULL was never shown",
                "the last screen",
                "22.09s",
                "\"code\":\"DB_FULL\"",
                "\"status\":null",
                "the last line",
            ],
        ),
    ] {
        for want in wanted {
            if !said.contains(want) {
                problems.push(format!("{what}: no {want:?}"));
            }
        }
    }
    if never.contains("the first line") {
        problems.push("never shown: the host's whole stderr".to_owned());
    }
    let absent = s4_db_full_never_shown("s", WAIT, &dir.path().join("no"), &dir.path().join("no"));
    if absent.matches("(absent)").count() != 2 {
        problems.push(format!("never shown: an absent file is not said: {absent}"));
    }
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// M4T02S4-302 (DC-M4T02S4b items 2 and 3). The first POST carries the bound id with a stale
/// revision and is refused 409; the retry mints a new UUID and is accepted. Its echo, the 32 KiB
/// body as a block reference, reaches the shell before the worker's 202 (the worker is held at
/// its effect). While pending, the echo is drawn as the host fact it is and nothing else; the
/// 202 binds the exchange to that block. Scrolling through the whole document shows one user
/// block, and the store holds one acceptance under the retry's id and none under the bound id.
#[cfg(debug_assertions)]
#[test]
fn test_010_03_an_echo_before_the_202_of_a_retry_with_a_block_body_is_one_user_block() -> R {
    let _slot = s4_slot();
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s4-echo202-")
        .tempdir()?;
    let hold = dir.path().join("hold");
    let mut worker = WorkerEffectGuard::close(&hold)?;
    let revision = dir.path().join("revision");
    std::fs::write(&revision, b"99")?;
    let (hold_s, revision_s) = (hold.display().to_string(), revision.display().to_string());
    let mut a = s4_attached(
        dir.path(),
        &[
            ("HOH_DEBUG_HOLD_DIR", &hold_s),
            ("HOH_DEBUG_TUI_SENDINPUT_REVISION", &revision_s),
        ],
    )?;
    let (draft, paste) = s4_marked_big_draft();
    a.session.pty.send(&paste)?;
    pty::screen_until(&a.session.pty, 30, 100, WAIT, |_| {
        s4_recorded_draft(&a.draft)["draft"] == draft
    })?;
    a.session.pty.send(b"\r")?;
    // The retry's echo, a block reference, is applied while the worker holds the 202. A build
    // without the hold applies the effect at once; then the pending phase cannot be observed
    // and that is a failed clause, like any other.
    worker.wait();
    let reached = worker.reached();
    let mut failures = Vec::new();
    if reached {
        std::thread::sleep(Duration::from_millis(300));
        let pending = pty::snapshot(&a.session.pty.output(), 30, 100)?;
        let recorded = s4_recorded_draft(&a.draft);
        if recorded["draft"] != draft || recorded["target"] != "developer" {
            failures.push(format!(
                "the echo under the unknown retry id changed the submission: draft {} target {}",
                recorded["draft"], recorded["target"]
            ));
        }
        if pending.contains("已接受") || pending.contains("→ developer") {
            failures.push(format!(
                "the echo accepted the submission before its 202:\n{pending}"
            ));
        }
        if !pending.contains("块引用") || !pending.contains("提交中") {
            failures.push(format!(
                "while pending, the echo is not drawn as a host fact beside 提交中:\n{pending}"
            ));
        }
        if user_block_rows(&pending) != 1 {
            failures.push(format!(
                "while pending, the echo is not exactly one host fact:\n{pending}"
            ));
        }
    } else {
        failures.push(
            "the worker's effect was not held: the echo-before-effect phase could not be observed"
                .to_owned(),
        );
    }
    // Release the effect: the exchange binds to the retry's block.
    worker.release()?;
    let accepted = pty::screen_until(&a.session.pty, 30, 100, WAIT, |s| {
        s.contains("已接受") && !s.contains("提交中") && s4_recorded_draft(&a.draft)["draft"] == ""
    })
    .map_err(|e| s4_unaccepted(&e.to_string(), &failures, reached, &a.log))?;
    std::thread::sleep(Duration::from_millis(300));
    if accepted.contains("块引用") {
        failures.push(format!(
            "the bound echo is still drawn as a host fact next to its exchange:\n{accepted}"
        ));
    }
    // Every row of the document, page by page to the top: one user block in all. The body
    // carries a running number, so no two rows read alike and a page that did not move is the top.
    let mut pages = vec![accepted];
    loop {
        let prev = pages.last().map(String::as_str).unwrap_or_default();
        let (page, changed) = pty::scroll_step_checked(
            &mut a.session.pty,
            30,
            100,
            b"\x1b[5~",
            prev,
            Duration::from_secs(5),
            &|| Ok(()),
        )?;
        if !changed {
            break;
        }
        pages.push(page);
        if pages.len() > 60 {
            return Err("PageUp never reached the top of the document".into());
        }
    }
    let blocks = user_block_rows_over(&pages);
    if blocks != 1 {
        failures.push(format!(
            "{blocks} user blocks over {} pages; the retry's echo became a second one:\n{}",
            pages.len(),
            pages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n==== page ====\n")
        ));
    }
    if pages.iter().any(|page| page.contains("块引用")) {
        failures.push("a block reference is still drawn after the bind".to_owned());
    }
    let sends = s4_sends(&a.log);
    if sends.len() != 2
        || sends[0]["status"] != 409
        || sends[0]["code"] != "STALE_REVISION"
        || sends[1]["status"] != 202
        || sends[0]["command_id"] == sends[1]["command_id"]
    {
        failures.push(format!("the retry path was not taken: {sends:?}"));
    }
    let log = std::fs::read_to_string(&a.log).unwrap_or_default();
    let bound: Vec<String> = log
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|line| line["bound"].as_str().map(str::to_owned))
        .collect();
    if bound.len() != 1 || bound[0] != sends[0]["command_id"].as_str().unwrap_or("") {
        failures.push(format!("the first POST did not use the bound id:\n{log}"));
    }
    let old = sql_quote(sends[0]["command_id"].as_str().unwrap_or(""));
    let new = sql_quote(sends[1]["command_id"].as_str().unwrap_or(""));
    for (id, want) in [(old, "0"), (new, "1")] {
        let count = scalar(
            &a.project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='input.accepted' AND json_extract(payload_json,'$.command_id')={id}"
            ),
        )?;
        if count != want {
            failures.push(format!(
                "input.accepted under an id: {count}, wanted {want}"
            ));
        }
    }
    if scalar(
        &a.project,
        "SELECT count(*) FROM events WHERE kind='public.message'",
    )? != "1"
    {
        failures.push("more than one user block was published".to_owned());
    }
    assert_eq!(a.session.detach()?, Some(0));
    assert!(failures.is_empty(), "{failures:#?}");
    Ok(())
}

/// Rows of a 30×100 screen that start a user block (`你：` at the row's first cell).
#[cfg(debug_assertions)]
fn user_block_rows(screen: &str) -> usize {
    screen.lines().filter(|row| row.starts_with("你：")).count()
}

/// The distinct rows over pages of one document that start a user block. Pages of a marked body
/// share no row text except where the last step to the top overlaps the page before it.
#[cfg(debug_assertions)]
fn user_block_rows_over(pages: &[String]) -> usize {
    pages
        .iter()
        .flat_map(|page| page.lines())
        .filter(|row| row.starts_with("你："))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

/// The AC's 32 KiB draft with a running number in every row: `@developer `, then chunks of 44
/// `q` and a five-digit index, to 32 KiB. Every wrapped row of the body carries its own number,
/// so a scroll that did not move shows the same screen and no two rows read alike.
#[cfg(debug_assertions)]
fn s4_marked_big_draft() -> (String, Vec<u8>) {
    let mut body = String::with_capacity(32 * 1024 + 16);
    let mut index = 0u32;
    while body.len() < 32 * 1024 {
        body.push_str(&"q".repeat(44));
        body.push_str(&format!("{index:05}"));
        index += 1;
    }
    let draft = format!("@developer {body}");
    let mut paste = Vec::with_capacity(draft.len() + 16);
    paste.extend_from_slice(b"\x1b[200~");
    paste.extend_from_slice(draft.as_bytes());
    paste.extend_from_slice(b"\x1b[201~");
    (draft, paste)
}

/// AC-010-01's ui.task sub-cases (CR-028 C3) read back through the real read model and the TUI.
/// Only the ordering inputs the done_when allows are seeded, by SQL, into this test's own
/// project while its host is stopped (missing / unparseable started_at, no unique RUNNING
/// Attempt, all unknown, and the fixed equal started_at); the Runs come from StartRun on the real
/// host. The SQL, the seeded rows and max(seq) are written beside the world and to stderr. The
/// host is started again, rebuilds its UI index from those facts through the production backfill,
/// and getRun at one H gives ui.task, compared with the winners written here from the rule
/// (parsed UTC instant descending, then task_id ascending; unknown after known, unknown among
/// themselves by task_id; no RUNNING Task: null). Each Run is then attached in a 120×32 PTY: the
/// Task drawer names the same ui.task at the same H and lists every Task of the tasks route;
/// opening it and returning posts nothing and adds no Task or Attempt. The retry sub-case (a new
/// Attempt after a failed one) needs the runner: `test_010_01_…` drives it with real producers
/// and calls [`s5_ui_task_seeded_orderings`] for these.
#[test]
fn s5_ui_task_orderings_seeded_at_a_stopped_host_read_back_through_getrun_and_the_task_drawer() -> R
{
    s5_ui_task_seeded_orderings("s5-ui-task")
}

/// The seeded ui.task sub-cases (tie, unknown last, all unknown, none RUNNING) in a world of
/// their own named `name`; see the test above.
fn s5_ui_task_seeded_orderings(name: &str) -> R {
    use serde_json::json;
    let world = world::World::named(name)?;
    world.commit_project(&world::fixture_spec())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    // 1. The sub-case Runs, by StartRun on the real host.
    let host = runtime.block_on(world.start_plain_host(None))?;
    let started = (|| -> R<Vec<String>> {
        let mut runs = Vec::new();
        for case in [
            "tie",
            "unknown-last",
            "all-unknown",
            "none-running",
            "instants",
        ] {
            let body = json!({"schema_version":"1.0","command_id":format!("s5-{case}"),
                "idempotency_key":format!("s5-{case}"),"expected_revision":0,"kind":"StartRun",
                "run_id":null,"payload":{"goal":case,"mode":"BUILD","interactive":true}});
            let (status, accepted) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            assert_eq!(status, 202, "{accepted}");
            runs.push(accepted["run_id"].as_str().ok_or("run_id")?.to_owned());
        }
        Ok(runs)
    })();
    // The UI index generation serving before the seed: the seeded events are holes in it, so the
    // read model is the seed's only after the host's hole repair built a later generation.
    let generation_before = match &started {
        Ok(runs) => {
            let (_, snapshot) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{}", runs[0]),
                None,
            ))?;
            snapshot["projection"]["ui"]["index_status"]["generation"]
                .as_i64()
                .ok_or("generation before the seed")?
        }
        Err(_) => 0,
    };
    runtime.block_on(host.shutdown());
    let runs = started?;
    assert!(
        world.hosts()?.is_empty(),
        "the host is stopped before seeding"
    );
    let [tie, unknown, all, none, instants] = [&runs[0], &runs[1], &runs[2], &runs[3], &runs[4]];
    // 2. The ordering inputs, seeded while the host is stopped. Every Task is born by a
    // plan.imported and every Attempt moved by an attempt.moved, as the UI reducer reads them;
    // started_at lives in attempts (the write-once start fact the reducer reads).
    let spec = world.seed_spec()?;
    let tasks: [(&str, &str, &str); 18] = [
        (tie, "tie-b", "RUNNING"),
        (tie, "tie-a", "RUNNING"),
        (tie, "tie-c", "RUNNING"),
        (unknown, "u-a", "RUNNING"),
        (unknown, "u-b", "RUNNING"),
        (unknown, "u-c", "RUNNING"),
        (unknown, "u-d", "RUNNING"),
        (unknown, "z-known", "RUNNING"),
        (all, "w-c", "RUNNING"),
        (all, "w-a", "RUNNING"),
        (all, "w-b", "RUNNING"),
        (none, "n-a", "READY"),
        (none, "n-b", "CANCELLED"),
        (none, "n-c", "READY"),
        (instants, "i-a", "RUNNING"),
        (instants, "i-b", "RUNNING"),
        (instants, "i-c", "RUNNING"),
        (instants, "i-d", "RUNNING"),
    ];
    // (attempt, task, state, started_at)
    let attempts: [(&str, &str, &str, Option<&str>); 16] = [
        ("tie-b/a1", "tie-b", "RUNNING", Some("2026-12-01T10:00:00Z")),
        ("tie-a/a1", "tie-a", "RUNNING", Some("2026-12-01T10:00:00Z")),
        ("tie-c/a1", "tie-c", "RUNNING", Some("2026-12-01T09:00:00Z")),
        ("u-a/a1", "u-a", "RUNNING", None),
        ("u-b/a1", "u-b", "RUNNING", Some("not-a-time")),
        // A finished Attempt with a later valid start: its Task has no RUNNING Attempt and
        // must not borrow this value.
        ("u-c/a1", "u-c", "FAILED", Some("2026-12-01T12:00:00Z")),
        ("u-d/a1", "u-d", "RUNNING", Some("2026-12-01T13:00:00Z")),
        ("u-d/a2", "u-d", "RUNNING", Some("2026-12-01T13:30:00Z")),
        (
            "z-known/a1",
            "z-known",
            "RUNNING",
            Some("2026-12-01T08:00:00Z"),
        ),
        ("w-c/a1", "w-c", "RUNNING", None),
        ("w-a/a1", "w-a", "RUNNING", Some("2026-12-01T07:00:00Z")),
        ("w-a/a2", "w-a", "RUNNING", Some("2026-12-01T07:30:00Z")),
        // The parsed UTC instant decides, not the text: i-b and i-c are one instant (10:00:00.5Z) at two offsets and
        // two precisions, i-a is half a second before it, and i-d, the greatest text, is 09:00:00Z.
        ("i-a/a1", "i-a", "RUNNING", Some("2026-12-01T10:00:00Z")),
        (
            "i-b/a1",
            "i-b",
            "RUNNING",
            Some("2026-12-01T05:00:00.5-05:00"),
        ),
        ("i-c/a1", "i-c", "RUNNING", Some("2026-12-01T10:00:00.500Z")),
        (
            "i-d/a1",
            "i-d",
            "RUNNING",
            Some("2026-12-01T14:00:00+05:00"),
        ),
    ];
    let mut sql = String::from("BEGIN;\n");
    for run in [tie, unknown, all, none, instants] {
        let members: Vec<serde_json::Value> = tasks
            .iter()
            .filter(|(r, ..)| r == run)
            .map(|(_, task, state)| json!({"task_id": task, "title": task, "state": state}))
            .collect();
        let payload = json!({"run_id": run, "tasks": members}).to_string();
        sql.push_str(&format!(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES(:p,'s5-seed/{run}/plan','{run}','plan.imported','{payload}','2026-12-01T00:00:00Z');\n"
        ));
        for (_, task, state) in tasks.iter().filter(|(r, ..)| r == run) {
            sql.push_str(&format!(
                "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) \
                 VALUES('{task}','{run}','{spec}','{state}','developer',0,\
                 (SELECT seq FROM events WHERE event_id='s5-seed/{run}/plan'));\n"
            ));
        }
    }
    for (attempt, task, state, started) in attempts {
        let started = started.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'"));
        sql.push_str(&format!(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at) \
             VALUES('{attempt}','{task}','{state}',1,1,1,{started});\n"
        ));
        let run = tasks
            .iter()
            .find(|(_, t, _)| *t == task)
            .map(|(r, ..)| (*r).to_owned())
            .ok_or("task of attempt")?;
        let mut moves = vec![("STARTING", "RUNNING")];
        if state == "FAILED" {
            moves.push(("RUNNING", "FAILED"));
        }
        for (n, (from, to)) in moves.into_iter().enumerate() {
            let payload =
                json!({"attempt_id": attempt, "task_id": task, "from": from, "to": to}).to_string();
            sql.push_str(&format!(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES(:p,'s5-seed/{attempt}/{n}','{run}','attempt.moved','{payload}','2026-12-01T00:00:00Z');\n"
            ));
        }
    }
    sql.push_str("COMMIT;\n");
    world.exec(&sql)?;
    let seeded = world.rows(&format!(
        "SELECT t.run_id, t.task_id, t.state, a.attempt_id, a.state AS attempt_state, a.started_at \
         FROM tasks t LEFT JOIN attempts a ON a.task_id = t.task_id \
         WHERE t.run_id IN ('{tie}','{unknown}','{all}','{none}','{instants}') ORDER BY t.run_id, t.task_id, a.attempt_id"
    ))?;
    let seeded_max: i64 = world.query("SELECT max(seq) FROM events")?.parse()?;
    let record = json!({"sql": sql, "rows": seeded, "max_seq_after_seed": seeded_max,
        "runs": {"tie": tie, "unknown_last": unknown, "all_unknown": all, "none_running": none,
            "instants": instants}});
    std::fs::write(
        world.root().join("s5-ui-task-seed.json"),
        record.to_string(),
    )?;
    eprintln!("S5_UI_TASK_SEED {record}");
    // 3. Same-time first: the two current RUNNING Attempts' started_at are equal.
    assert_eq!(
        world.rows(
            "SELECT started_at FROM attempts WHERE attempt_id IN ('tie-a/a1','tie-b/a1') AND state='RUNNING'"
        )?,
        [
            json!({"started_at": "2026-12-01T10:00:00Z"}),
            json!({"started_at": "2026-12-01T10:00:00Z"})
        ]
    );
    // 4. The host again: its index worker rebuilds from these facts.
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let get = |path: &str| -> R<serde_json::Value> {
            let (status, body) = runtime.block_on(world::exchange(&host, "GET", path, None))?;
            assert_eq!(status, 200, "{path}: {body}");
            Ok(body)
        };
        let end = std::time::Instant::now() + Duration::from_secs(30);
        let snapshots = loop {
            let snapshots: Vec<serde_json::Value> = [tie, unknown, all, none, instants]
                .iter()
                .map(|run| get(&format!("/v1/runs/{run}")))
                .collect::<R<_>>()?;
            // Ready, covering the seed, and rebuilt: SQL-inserted events are holes in the old
            // generation until the index worker's production hole repair (ui.rs backfill) builds
            // a new one from them (S5 run 2: an old generation advanced past them served null).
            let ready = snapshots.iter().all(|s| {
                let status = &s["projection"]["ui"]["index_status"];
                status["state"] == "ready"
                    && status["indexed_through"]
                        .as_i64()
                        .is_some_and(|i| i >= seeded_max)
                    && status["generation"]
                        .as_i64()
                        .is_some_and(|g| g > generation_before)
            });
            let same_h = snapshots
                .windows(2)
                .all(|w| w[0]["watermark"] == w[1]["watermark"]);
            if ready && same_h {
                break snapshots;
            }
            if std::time::Instant::now() > end {
                return Err(format!("index not ready at one H: {snapshots:?}").into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let h = snapshots[0]["watermark"].as_i64().ok_or("watermark")?;
        // 5. ui.task per sub-case at the same H, each from the rule, every clause recorded.
        let expected = [
            (tie, Some("tie-a"), "same time: task_id ascending"),
            (
                unknown,
                Some("z-known"),
                "unknown after known; no borrowing; no unique RUNNING",
            ),
            (all, Some("w-a"), "all unknown: task_id ascending"),
            (none, None, "no RUNNING Task: null"),
            (
                instants,
                Some("i-b"),
                "the parsed UTC instant, across offsets and fractions; the same instant by task_id",
            ),
        ];
        let mut failures = Vec::new();
        for ((run, want, clause), snapshot) in expected.iter().zip(&snapshots) {
            let got = &snapshot["projection"]["ui"]["task"];
            let ok = match want {
                Some(task) => got["task_id"] == *task,
                None => got.is_null(),
            };
            if !ok {
                failures.push(format!("{clause} ({run}): ui.task {got}, want {want:?}"));
            }
        }
        // 6. Every Task stays queryable through the tasks route.
        for (run, ..) in &expected {
            let page = get(&format!("/v1/runs/{run}/tasks?limit=100"))?;
            let mut listed: Vec<String> = page["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item["task_id"].as_str().map(str::to_owned))
                .collect();
            listed.sort();
            let mut want: Vec<String> = tasks
                .iter()
                .filter(|(r, ..)| r == run)
                .map(|(_, t, _)| (*t).to_owned())
                .collect();
            want.sort();
            if listed != want {
                failures.push(format!("tasks route of {run}: {listed:?}, want {want:?}"));
            }
        }
        // 7. The Task drawer in the real TUI shows the same ui.task at the same H.
        let counts = || -> R<(String, String, String)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query("SELECT count(*) FROM tasks")?,
                world.query("SELECT count(*) FROM attempts")?,
            ))
        };
        let before = counts()?;
        let (rows, cols) = (32u16, 120u16);
        let wire = wire::Wire::front(&world.project())?;
        for ((run, want, clause), snapshot) in expected.iter().zip(&snapshots) {
            let mut pty = Pty::new(rows, cols)?;
            let mut child = world.hoh_pty(&pty, &["attach", run])?;
            pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.lines()
                    .next()
                    .is_some_and(|top| top.contains(run.as_str()))
            })?;
            // Task 清单 is the eighth palette row.
            pty.send(&[0x10])?;
            pty.send(b"\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B")?;
            pty.send(b"\r")?;
            let n = tasks.iter().filter(|(r, ..)| r == run).count();
            // ui.task and its phase (无 when null) as getRun gave them at the same H.
            let header = match want {
                Some(task) => format!(
                    "当前 Task（ui.task @H{h}）：{task} · {}",
                    snapshot["projection"]["ui"]["task"]["phase"]
                        .as_str()
                        .unwrap_or("无")
                ),
                None => format!("当前 Task（ui.task @H{h}）：无"),
            };
            let shown = pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.contains(&format!("Task 清单 {n} 条"))
            })?;
            if task_drawer_header(&shown).as_deref() != Some(header.as_str()) {
                failures.push(format!("{clause}: drawer header is not {header}:\n{shown}"));
            }
            for (_, task, state) in tasks.iter().filter(|(r, ..)| r == run) {
                if !shown.contains(&format!("{task} · {state} · developer")) {
                    failures.push(format!("{clause}: drawer lacks {task}:\n{shown}"));
                }
            }
            pty.send(b"\x1b")?;
            pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("Task 清单 ·"))?;
            signal(&child, Signal::TERM)?;
            assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
            pty.drained(WAIT)?;
        }
        if counts()? != before {
            failures.push(format!(
                "opening drawers changed {before:?} to {:?}",
                counts()?
            ));
        }
        if !wire.writes().is_empty() {
            failures.push(format!("opening drawers posted {:?}", wire.writes()));
        }
        assert!(failures.is_empty(), "{failures:#?}");
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// The Task drawer's header row without the block's border (ADR-041 decision 65):
/// `当前 Task（ui.task @H<h>）：<task_id> · <phase>`, or `…：无` with no RUNNING Task.
fn task_drawer_header(screen: &str) -> Option<String> {
    screen.lines().find_map(|line| {
        line.find("当前 Task（ui.task @H").map(|at| {
            line[at..]
                .trim_end()
                .trim_end_matches('│')
                .trim_end()
                .to_owned()
        })
    })
}

/// AC-011-04 「无越界」, on the bytes `hoh` wrote and not on a parsed screen, which clamps a position outside it: from
/// the first whole clear in `raw` (what the first frame of a new size begins with; what comes before it was drawn for
/// the size before), every cursor position is inside `rows`×`cols` and no text runs past the last column.
fn drawn_within(raw: &[u8], rows: u16, cols: u16) -> R {
    use unicode_width::UnicodeWidthChar as _;
    const CLEAR: &[u8] = b"\x1b[2J";
    let from = find(raw, CLEAR, 0).ok_or("no whole clear after the resize")?;
    let text = String::from_utf8_lossy(&raw[from..]).into_owned();
    let (rows, cols) = (usize::from(rows), usize::from(cols));
    let (mut row, mut col) = (1usize, 1usize);
    let mut placed = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.peek() == Some(&'[') => {
                chars.next();
                let mut parameters = String::new();
                let mut last = None;
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        last = Some(c);
                        break;
                    }
                    parameters.push(c);
                }
                let mut numbers = parameters
                    .split(';')
                    .map(|n| n.parse::<usize>().unwrap_or(1).max(1));
                match last {
                    Some('H' | 'f') => {
                        row = numbers.next().unwrap_or(1);
                        col = numbers.next().unwrap_or(1);
                        placed += 1;
                    }
                    Some('G') => col = numbers.next().unwrap_or(1),
                    Some('d') => row = numbers.next().unwrap_or(1),
                    // Colours, modes and erases move no cursor (it may rest one past the last column after a glyph
                    // there); anything that does move it is not read here, so it is refused.
                    Some('m' | 'h' | 'l' | 'J' | 'K' | 'X' | 'n' | 'u' | 'q' | 't') => continue,
                    other => {
                        return Err(format!("CSI {parameters}{other:?} is not judged").into());
                    }
                }
                if !(1..=rows).contains(&row) || !(1..=cols).contains(&col) {
                    return Err(format!(
                        "the cursor was put at {row};{col} of a {rows}×{cols} terminal (CSI {parameters}{last:?})"
                    )
                    .into());
                }
            }
            // A line feed on the last row scrolls, a return or a tab moves the cursor: refused like any other move that is
            // not read here. A cancel, which begins the way out, moves nothing.
            '\x18' => {}
            c if c.is_control() => {
                return Err(format!("the control {c:?} at {row};{col} is not judged").into());
            }
            c => {
                let width = c.width().unwrap_or(0);
                // `col` is where this glyph begins; after the last column it is one past it.
                if width > 0 && col + width - 1 > cols {
                    return Err(format!(
                        "{c:?} was written past the last column at {row};{col} of {rows}×{cols}"
                    )
                    .into());
                }
                col += width;
            }
        }
    }
    if placed == 0 {
        return Err("no cursor position was drawn".into());
    }
    Ok(())
}

/// The reader of [`drawn_within`]: positions and text at the last cell pass, one past it is refused, on each axis.
#[test]
fn the_draw_bounds_reader_refuses_one_cell_too_far() -> R {
    let drawn = |bytes: &str| drawn_within(format!("\x1b[99;99H\x1b[2J{bytes}").as_bytes(), 8, 40);
    drawn("\x1b[8;40Hx\x1b[1;39H窗\x1b[0m\x1b[?25h\x1b[H")?;
    for beyond in [
        "\x1b[9;1H",
        "\x1b[1;41H",
        "\x1b[8;40Hxy",
        "\x1b[1;40H窗",
        "\x1b[1;1H\x1b[2C",
        "\x1b[8;1H\n",
        "\x1b[1;1H\t",
        "text without a position",
    ] {
        assert!(drawn(beyond).is_err(), "{beyond:?} passed");
    }
    Ok(())
}

/// The body of `screens` (newest first, one page up each) as the rows of one document, oldest first.
///
/// PageUp moves the body by whole pages, so a wrapped block across a page boundary is on
/// no single screen: the body as one document, each screen without its chrome, oldest
/// first. Rows identical on every screen are chrome when the text is stable. The S4
/// statusline is not: H and elapsed change, so the event hint under it changes too and
/// the shared suffix is empty. Strip that chrome by role (docs/03: the body is the
/// terminal minus the statusline's rows). A question or exchange pinned above it is
/// identical on every screen once the chrome is set aside; drop that too, or it lands
/// between the two halves of a wrapped decision. Keep the larger of the two counts.
#[cfg(debug_assertions)]
fn s5_document(screens: &[Vec<String>]) -> Vec<String> {
    let shared = |row: &dyn Fn(&Vec<String>, usize) -> Option<String>| {
        (0..)
            .take_while(|&i| {
                let first = row(&screens[0], i);
                first.is_some() && screens.iter().all(|p| row(p, i) == first)
            })
            .count()
    };
    let (above, below) = if screens.len() > 1 {
        (
            shared(&|p, i| p.get(i).cloned()),
            shared(&|p, i| p.len().checked_sub(i + 1).and_then(|j| p.get(j).cloned())),
        )
    } else {
        (0, 0)
    };
    let pinned = workspace_pinned_tail(screens);
    // The oldest page begins at the first row, so it can end with rows the next one begins with: those are one time in
    // the document.
    let mut document: Vec<String> = Vec::new();
    for p in screens.iter().rev() {
        let len = p.len();
        let drop_head = above.max(workspace_top_chrome(p)).min(len);
        let drop_tail = below.max(workspace_bottom_chrome(p).saturating_add(pinned));
        let page = &p[drop_head..len.saturating_sub(drop_tail).max(drop_head)];
        let shared = (0..=page.len())
            .rev()
            .find(|&n| document.ends_with(&page[..n]))
            .unwrap_or(0);
        document.extend_from_slice(&page[shared..]);
    }
    document
}

/// AC-010-01 「不计PASS」 and 「不捏造占位依据/影响」: of each decision there is one entry, and its rows are exactly
/// `expected`'s (its own line, then each basis and effect line up to the next decision's), each line whole with its blanks
/// ([`pty::wrapped`]), with nothing between them and nothing after them but the next row of the body. No other row of the
/// body names the decision, whole or over the rows a full one goes on in, but one of an event's own text, whole
/// (`events`: the seq and the text of each committed one).
#[cfg(debug_assertions)]
fn s5_decisions_exact(
    document: &[String],
    expected: &[String],
    events: &[(i64, String)],
    cols: u16,
    failures: &mut Vec<String>,
) {
    use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};
    let rows: Vec<&str> = document.iter().map(String::as_str).collect();
    // The rows the entry beginning at `at` goes on for, up to the next one's first row.
    let starts = |row: &str| {
        ["决策 ", "你：", "助手 ", "输入 ", "测试 "]
            .iter()
            .any(|start| row.starts_with(start))
            || row
                .strip_prefix('#')
                .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
    };
    for lines in expected.chunk_by(|_, next| !next.starts_with("决策 ")) {
        let id = lines[0].split(' ').nth(1).unwrap_or_default();
        let head = format!("决策 {id} ");
        let entries: Vec<usize> = (0..rows.len())
            .filter(|&at| rows[at].starts_with(&head))
            .collect();
        let [at] = entries[..] else {
            failures.push(format!(
                "{} entries of {}: {:#?}",
                entries.len(),
                lines[0],
                entries.iter().map(|&at| rows[at]).collect::<Vec<_>>()
            ));
            continue;
        };
        let mut end = at;
        for line in lines {
            match pty::wrapped(&rows[end..], line, usize::from(cols)) {
                Some(taken) => end += taken,
                None => {
                    failures.push(format!(
                        "not this line alone: {line:?} in {:#?}",
                        &rows[at..(end + 4).min(rows.len())]
                    ));
                    break;
                }
            }
        }
        if let Some(next) = rows[end..].iter().find(|row| !row.trim().is_empty())
            && !starts(next)
        {
            failures.push(format!("more than its rows after {}: {next}", lines[0]));
        }
        // The row after an event's own text.
        let mut own = 0;
        for (n, row) in rows.iter().enumerate() {
            let seq = row
                .strip_prefix('#')
                .and_then(|row| row.split(' ').next()?.parse::<i64>().ok());
            if let Some((_, text)) = events.iter().find(|(of, _)| seq == Some(*of)) {
                own = n + pty::wrapped(&rows[n..], text, usize::from(cols)).unwrap_or(0);
            }
            // The row with what it goes on with: a row goes on in the next one when the next glyph did not fit on it.
            let mut whole = (*row).to_owned();
            for pair in rows[n..].windows(2) {
                let next = pair[1].chars().next().and_then(|c| c.width());
                if next.is_none_or(|next| pair[0].width() + next <= usize::from(cols)) {
                    break;
                }
                whole.push_str(pair[1]);
            }
            let named = whole.match_indices(id).any(|(from, _)| from < row.len());
            if !(at..end).contains(&n) && n >= own && named {
                failures.push(format!("{} is also named by {row:?}", lines[0]));
            }
        }
    }
}

/// The seq of each committed event of `run` with the text its row has without what its payload says: no payload but a
/// decision's names a decision.
#[cfg(debug_assertions)]
fn s5_event_texts(world: &world::World, run: &str) -> R<Vec<(i64, String)>> {
    let events = world.rows(&format!(
        "SELECT seq, kind FROM events WHERE run_id = '{run}' ORDER BY seq"
    ))?;
    Ok(events
        .iter()
        .filter_map(|event| {
            let seq = event["seq"].as_i64()?;
            Some((seq, format!("#{seq} {}", event["kind"].as_str()?)))
        })
        .collect())
}

/// The rows inside a popup's border, with their blanks.
#[cfg(debug_assertions)]
fn boxed(screen: &str) -> Vec<&str> {
    screen
        .lines()
        .filter_map(|row| row.strip_prefix('│')?.strip_suffix('│'))
        .collect()
}

/// An item of `route` as its drawer writes it: every field the route gave, whole.
#[cfg(debug_assertions)]
fn drawer_entry(route: &str, item: &serde_json::Value) -> String {
    let text = |v: &serde_json::Value| v.as_str().unwrap_or("无").to_owned();
    match route {
        "tasks" => format!(
            "{} · {} · {} · lease {}",
            text(&item["task_id"]),
            text(&item["state"]),
            text(&item["role"]),
            text(&item["lease_holder"])
        ),
        "issues" => format!(
            "{} · {} · {} · 报告 {} · finding {}",
            text(&item["issue_id"]),
            text(&item["severity"]),
            text(&item["state"]),
            text(&item["report_id"]),
            text(&item["finding_id"])
        ),
        _ => format!(
            "{} · {} · {} · {} · 产物 {} {}",
            text(&item["evidence_id"]),
            text(&item["candidate_id"]),
            text(&item["check_id"]),
            text(&item["outcome"]),
            text(&item["artifact"]["sha256"]),
            text(&item["artifact"]["path"])
        ),
    }
}

/// Whether the drawer page `rows` (of a popup `cols` wide) has the entry `want`: its rows, from the list's mark and the
/// status marker on, are the text with its blanks and no more, and no other entry of the page begins with its id.
#[cfg(debug_assertions)]
fn drawer_shows(rows: &[&str], want: &str, cols: u16) -> bool {
    let id = want.split(" · ").next().unwrap_or(want);
    // `> ` or two blanks, then the marker of a state that has one (`[x] `).
    let lead = |row: &str| -> Option<usize> {
        let rest = row.strip_prefix("> ").or_else(|| row.strip_prefix("  "))?;
        let marked = rest.starts_with('[') && rest.get(2..4) == Some("] ");
        Some(if marked { 6 } else { 2 })
    };
    // An id that does not fit beside them stands on the row after them.
    let of_id = |&at: &usize| {
        let first = lead(rows[at]).and_then(|lead| rows[at].get(lead..));
        let first = match first.map(str::trim_end) {
            Some("") => rows.get(at + 1).map(|row| row.trim_end()),
            first => first,
        };
        first.is_some_and(|text| {
            !text.is_empty() && id.starts_with(text)
                || text
                    .strip_prefix(id)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        })
    };
    let whole = (0..rows.len()).any(|at| {
        lead(rows[at]).is_some_and(|lead| {
            let text = format!("{}{want}", rows[at].get(..lead).unwrap_or_default());
            pty::wrapped(&rows[at..], &text, usize::from(cols) - 2).is_some()
        })
    });
    whole && (0..rows.len()).filter(of_id).count() == 1
}

/// The fields of the top bar, each whole.
#[cfg(debug_assertions)]
fn top_fields(screen: &str) -> Vec<&str> {
    let top = screen.lines().next().unwrap_or("");
    top.split('│').map(str::trim).collect()
}

/// Collapse every run of whitespace (spaces, wrapped rows) to one space, so a line the TUI wrapped
/// at a space still matches its expected text.
#[cfg(debug_assertions)]
fn s5_flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The event hint is the bottom row of a Workspace frame (`事件 N · #seq`). Its count changes
/// between PageUp screens, so a row identical on every screen does not include it.
#[cfg(debug_assertions)]
fn workspace_event_line(line: &str) -> bool {
    let line = line.trim();
    line.contains("Enter 发送") || (line.contains("事件 ") && line.contains(" · #"))
}

/// One factual statusline row (docs/03): mandatory facts, or git / candidate / elapsed / budget.
/// `candidate ` is the status token; a decision row says `candidate.accepted` and uses ` · `.
#[cfg(debug_assertions)]
fn workspace_status_line(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    if line.contains("blocked=")
        || line.contains("未批准规格")
        || line.contains("阻塞/issue")
        || line.contains("n/m=未知")
        || line.contains("reopened=")
    {
        return true;
    }
    const OPTIONAL: &[&str] = &[
        "git ",
        "candidate ",
        "elapsed ",
        "budget ",
        "agent ",
        "model ",
        "context ",
        "activity ",
    ];
    if OPTIONAL
        .iter()
        .any(|tok| line.starts_with(tok) || line.contains(&format!(" │ {tok}")))
    {
        return true;
    }
    // A wrapped watermark on its own row (` H138` or `… │ H138`).
    let tail = line.rsplit('│').next().unwrap_or(line).trim();
    tail.len() > 1 && tail.starts_with('H') && tail[1..].chars().all(|c| c.is_ascii_digit())
}

/// How many rows at the bottom of one screen are Workspace chrome rather than body.
/// Order from the bottom is the event hint, the editor, then up to two statusline rows.
/// Cap 4. The S4 statusline's text changes with H and elapsed, so identity across screens
/// misses it; the body is the terminal minus that chrome (docs/03).
#[cfg(debug_assertions)]
fn workspace_bottom_chrome(rows: &[String]) -> usize {
    let Some(last) = rows.last() else {
        return 0;
    };
    if !workspace_event_line(last) {
        return 0;
    }
    let mut n = 1usize;
    if rows.len() >= 2 {
        // The editor is the row directly above the event hint.
        n = 2;
    }
    while n < 4 && n < rows.len() && workspace_status_line(&rows[rows.len() - 1 - n]) {
        n += 1;
    }
    n
}

/// Body rows pinned above the statusline and identical on every PageUp screen: a question
/// block or the unsettled exchange. They sit between two scroll pages, so a wrapped decision
/// row would be joined with that pin in the middle. The statusline under them changes with
/// elapsed, which is why a suffix of the whole screen does not see the pin.
#[cfg(debug_assertions)]
fn workspace_pinned_tail(screens: &[Vec<String>]) -> usize {
    if screens.len() < 2 {
        return 0;
    }
    let row_above = |rows: &[String], n: usize| -> Option<usize> {
        let chrome = workspace_bottom_chrome(rows);
        rows.len().checked_sub(chrome + n + 1)
    };
    let mut n = 0usize;
    while n < 16 {
        let Some(sample_at) = row_above(&screens[0], n) else {
            break;
        };
        let sample = screens[0][sample_at].as_str();
        if !screens
            .iter()
            .all(|rows| row_above(rows, n).is_some_and(|index| rows[index] == sample))
        {
            break;
        }
        n += 1;
    }
    n
}

/// Top bar plus the team band, when this screen shows them. The band is `role · agent · epoch`,
/// the overflow row, or the collapsed summary. Cap 4 (one top row and three band rows).
#[cfg(debug_assertions)]
fn workspace_top_chrome(rows: &[String]) -> usize {
    let Some(first) = rows.first() else {
        return 0;
    };
    if !first.contains("布局") {
        return 0;
    }
    let mut n = 1usize;
    for line in rows.iter().skip(1) {
        if n >= 4 {
            break;
        }
        let line = line.trim();
        if line.contains(" · epoch ")
            || line.starts_with("另 ")
            || line.contains("已收起")
            || line.starts_with("团队 ")
        {
            n += 1;
        } else {
            break;
        }
    }
    n
}

#[cfg(debug_assertions)]
fn workspace_body(screen: &str) -> Vec<String> {
    let lines: Vec<_> = screen.lines().map(str::to_owned).collect();
    let top = workspace_top_chrome(&lines);
    let end = lines.len().saturating_sub(workspace_bottom_chrome(&lines));
    lines[top..end.max(top)].to_vec()
}

/// AC-010-01 clauses on a real host with a scripted Commander whose decisions go through the real
/// output path (CR-051 decision 4): record_assumption (basis, effects unknown with its note),
/// transition_run without a reason (basis unknown, effect Run from→to), create_tasks with a basis
/// (effect: the plan.imported naming it), and a rejected transition_task (basis the proposal's,
/// effects unknown with `未应用`). Expected rows are built here from the committed events read by
/// SQL. In a 120×32 PTY: the top bar keeps the project baseline (none) while the baseline detail
/// shows this Run's run.baseline head (the project's git HEAD, written by M3 discovery); the team
/// summary rows equal the team route; the palette lists every action; the three drawers list the
/// three routes' ids and states and return; nothing of this posts or adds a Task or Attempt.
#[cfg(debug_assertions)]
#[test]
fn test_010_01_workspace_decisions_baseline_team_palette_and_drawers_on_a_real_host() -> R {
    use serde_json::json;
    let world = world::World::named("s5-workspace")?;
    world.commit_project(&world::fixture_spec())?;
    let basis = "REQ-901 还没有任务覆盖";
    let team = world::Team::holding(
        move |turn| {
            if turn.state != "CREATED" {
                return Vec::new();
            }
            let mut decided = vec![json!({
                "kind": "record_assumption",
                "statement": "沿用项目已批准的规格",
                "basis": "assumptions.world",
            })];
            decided.push(world::rejected(json!({
                "kind": "transition_task",
                "task_id": "no-such-task",
                "to_state": "READY",
                "reason": "提前放行",
            })));
            decided.extend(world::steps("CREATED", "SPECIFYING"));
            decided.push(json!({
                "kind": "create_tasks",
                "basis": basis,
                "plan": {"tasks": [{
                    "task_id": format!("{}-dev", turn.run_id),
                    "title": "write",
                    "role": "developer",
                    "writer": true,
                    "depends_on": [],
                    "requirement_ids": ["REQ-901"],
                }]},
            }));
            decided.push(world::transition("READY"));
            decided.push(world::transition("RUNNING"));
            decided
        },
        |_| None,
        Duration::from_secs(120),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.team_host(team.clone(), None))?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let body = json!({"schema_version":"1.0","command_id":"s5-start","idempotency_key":"s5-start",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"s5 workspace","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        world.staff(&run)?;
        // The developer's work attempt: the plan was decided and imported by then (the
        // Commander's own turn attempt is RUNNING earlier, before any decision).
        world.wait(
            &format!(
                "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = '{run}' AND t.role = 'developer' AND a.state = 'RUNNING'"
            ),
            "1",
            Duration::from_secs(60),
        )?;
        let get = |path: &str| -> R<serde_json::Value> {
            let (status, body) = runtime.block_on(world::exchange(&host, "GET", path, None))?;
            assert_eq!(status, 200, "{path}: {body}");
            Ok(body)
        };
        // The expected decision rows, from the committed events (CR-051 decision 3).
        let events = world.rows(&format!(
            "SELECT seq, event_id, kind, payload_json FROM events WHERE run_id = '{run}' \
             AND kind IN ('decision.applied','decision.rejected','plan.imported') ORDER BY seq"
        ))?;
        let mut expected: Vec<String> = Vec::new();
        for event in &events {
            let p: serde_json::Value =
                serde_json::from_str(event["payload_json"].as_str().unwrap_or("{}"))?;
            let cite = format!(
                "[#{} {}]",
                event["seq"],
                event["event_id"].as_str().unwrap_or("")
            );
            let id = p["decision_id"].as_str().unwrap_or_default();
            match (event["kind"].as_str(), p["kind"].as_str()) {
                (Some("decision.applied"), Some("record_assumption")) => expected.extend([
                    format!("决策 {id} · record_assumption · 已应用"),
                    format!("  依据 assumptions.world {cite}"),
                    format!("  影响 unknown（只记录假设，未改 Task/Run/计划 {cite}）"),
                ]),
                (Some("decision.applied"), Some("transition_run")) => expected.extend([
                    format!("决策 {id} · transition_run · 已应用"),
                    "  依据 unknown".to_owned(),
                    format!(
                        "  影响 Run {}→{} {cite}",
                        p["run"]["from"].as_str().unwrap_or(""),
                        p["run"]["to"].as_str().unwrap_or("")
                    ),
                ]),
                (Some("decision.applied"), Some("create_tasks")) => {
                    let plan = events
                        .iter()
                        .find(|e| {
                            e["kind"] == "plan.imported"
                                && serde_json::from_str::<serde_json::Value>(
                                    e["payload_json"].as_str().unwrap_or("{}"),
                                )
                                .is_ok_and(|v| v["decision_id"] == id)
                        })
                        .ok_or("the import naming the plan decision")?;
                    expected.extend([
                        format!("决策 {id} · create_tasks · 已应用"),
                        format!("  依据 {basis} {cite}"),
                        format!(
                            "  影响 导入 Task {run}-dev [#{} {}]",
                            plan["seq"],
                            plan["event_id"].as_str().unwrap_or("")
                        ),
                    ]);
                }
                (Some("decision.rejected"), Some("transition_task")) => {
                    let code = p["reason_code"].as_str().unwrap_or_default();
                    expected.extend([
                        format!("决策 {id} · transition_task · 未应用 {code}"),
                        format!("  依据 提前放行 {cite}"),
                        format!("  影响 unknown（未应用：{code} {cite}）"),
                    ]);
                }
                _ => {}
            }
        }
        for kind in [
            "record_assumption",
            "transition_run",
            "create_tasks",
            "transition_task",
        ] {
            assert!(
                expected
                    .iter()
                    .any(|line| line.contains(&format!("· {kind} ·"))),
                "no {kind} decision was committed: {events:?}; run {run}; events by kind {:?}; \
                 decisions {:?}",
                world
                    .rows("SELECT kind, run_id, count(*) AS n FROM events GROUP BY kind, run_id")?,
                world.rows("SELECT decision_id, run_id, state, reason_code FROM decisions")?
            );
        }
        // The rejected decision is the one with no committed effect: not even a turn woken again for it.
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events w JOIN events d ON d.run_id = w.run_id \
                 AND json_extract(d.payload_json, '$.decision_id') = json_extract(w.payload_json, '$.decision_id') \
                 WHERE w.run_id = '{run}' AND w.kind = 'supervisor.retrigger' AND d.kind = 'decision.rejected'"
            ))?,
            "0",
            "the rejected decision has an effect"
        );
        let snapshot = get(&format!("/v1/runs/{run}"))?;
        let head = world.git(&["rev-parse", "HEAD"])?.trim().to_owned();
        assert_eq!(
            snapshot["projection"]["ui"]["run_baseline"]["head"], head,
            "M3 discovery recorded the project's HEAD as B0: {snapshot}"
        );
        let team_route = get(&format!("/v1/runs/{run}/team?limit=100"))?;
        let members: Vec<String> = team_route["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                format!(
                    "{} · {} · epoch {} · session {}",
                    m["role"].as_str().unwrap_or(""),
                    m["agent"].as_str().unwrap_or("未绑定"),
                    m["role_epoch"],
                    m["session_id"].as_str().unwrap_or("无")
                )
            })
            .collect();
        let counts = || -> R<(String, String, String)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query(&format!(
                    "SELECT count(*) FROM tasks WHERE run_id = '{run}'"
                ))?,
                world.query("SELECT count(*) FROM attempts")?,
            ))
        };
        let before = counts()?;
        let wire = wire::Wire::front(&world.project())?;
        let (rows, cols) = (32u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let frame_file = world.root().join("s5-testbackend-frame.json");
        let mut child = world.spawn_pty_with(
            &pty,
            std::ffi::OsStr::new(world::HOH),
            &["attach", &run],
            true,
            &[("HOH_DEBUG_TUI_FRAME", frame_file.as_os_str())],
        )?;
        let first = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().next().is_some_and(|top| top.contains(&run))
        })?;
        let mut failures = Vec::new();
        // The same App state drawn on a TestBackend (debug hook) equals the real terminal's screen.
        let same_frame = |pty: &Pty, failures: &mut Vec<String>, at: &str| -> R {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let screen = pty::snapshot(&pty.output(), rows, cols)?;
                let raw = std::fs::read_to_string(&frame_file).unwrap_or_default();
                let backend: Vec<String> = serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|v| v["rows"].as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .map(|r| r.as_str().unwrap_or("").trim_end().to_owned())
                    .collect();
                let mut backend = backend.join("\n");
                while backend.ends_with('\n') {
                    backend.pop();
                }
                if backend == screen {
                    return Ok(());
                }
                if std::time::Instant::now() > end {
                    failures.push(format!(
                        "{at}: TestBackend and PTY differ:\n{backend}\n---\n{screen}"
                    ));
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        same_frame(&pty, &mut failures, "workspace")?;
        let top = top_fields(&first);
        for want in ["模式 BUILD", "baseline 无"] {
            if !top.contains(&want) {
                failures.push(format!("top bar lacks {want}: {top:?}"));
            }
        }
        if !top.iter().any(|f| f.starts_with(&format!("run {run} "))) {
            failures.push(format!("top bar lacks {run}: {top:?}"));
        }
        // The team summary: the first two roles of the team route and the count of the rest.
        let band: Vec<String> = first
            .lines()
            .skip(1)
            .take(3)
            .map(|l| l.trim_end().to_owned())
            .collect();
        let mut want_band: Vec<String> = members.iter().take(2).cloned().collect();
        if members.len() > 3 {
            want_band.push(format!(
                "另 {} 个职位 · 团队视图查看全部",
                members.len() - 2
            ));
        }
        if band[..want_band.len()] != want_band[..] {
            failures.push(format!("team summary {band:?}, team route {members:?}"));
        }
        // Decisions: page up until every expected row has been on the screen.
        let mut seen = s5_flat(&first);
        let mut screens = vec![first.lines().map(str::to_owned).collect::<Vec<_>>()];
        let mut page = first;
        for _ in 0..12 {
            if expected.iter().all(|line| seen.contains(&s5_flat(line))) {
                break;
            }
            let (next, changed) = pty::workspace_page_up(
                &mut pty,
                rows,
                cols,
                &page,
                Duration::from_secs(5),
                workspace_body,
            )?;
            page = next;
            screens.push(page.lines().map(str::to_owned).collect());
            seen.push(' ');
            seen.push_str(&s5_flat(&page));
            if !changed {
                break;
            }
        }
        for line in &expected {
            if !seen.contains(&s5_flat(line)) {
                failures.push(format!("decision row not shown: {line}"));
            }
        }
        let own = s5_event_texts(&world, &run)?;
        s5_decisions_exact(&s5_document(&screens), &expected, &own, cols, &mut failures);
        pty.send(
            b"\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~\x1b[6~",
        )?;
        // The palette lists every action.
        pty.send(&[0x10])?;
        let palette = pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("命令面板"))?;
        for label in [
            "工作区",
            "团队",
            "聚焦",
            "分屏",
            "状态",
            "团队摘要 收起/展开",
            "基线详情",
            "Task 清单",
            "Issue 清单",
            "Evidence 清单",
        ] {
            if !palette.contains(label) {
                failures.push(format!("palette lacks {label}"));
            }
        }
        // A lone Esc: the next key waits for it, or the decoder reads Esc+Ctrl+P as Alt.
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("命令面板"))?;
        // The baseline detail: B0 in the detail, the top bar keeps the project baseline.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B")?;
        pty.send(b"\r")?;
        let detail = pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("基线详情 ·"))?;
        same_frame(&pty, &mut failures, "baseline detail")?;
        if !boxed(&detail)
            .iter()
            .any(|row| row.trim_end() == format!("head {head}"))
            || !top_fields(&detail).contains(&"baseline 无")
            || detail.lines().next().unwrap_or("").contains(&head[..12])
        {
            failures.push(format!("baseline detail:\n{detail}"));
        }
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("基线详情 ·"))?;
        // The Team view draws no summary band (ADR-041 decision 63; M4T02S5-101): its popup's title
        // is on row 1 and no row is a band row. The popup's own member rows carry a selection mark
        // and a border; a band row is the bare member line.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B")?;
        pty.send(b"\r")?;
        let team_view =
            pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("团队 · ↑↓ 选择"))?;
        same_frame(&pty, &mut failures, "team view")?;
        let team_rows: Vec<String> = team_view.lines().map(|l| l.trim_end().to_owned()).collect();
        if !team_rows
            .get(1)
            .is_some_and(|l| l.contains("团队 · ↑↓ 选择"))
        {
            failures.push(format!(
                "Team view: row 1 is not its popup's title (a summary band?):\n{team_view}"
            ));
        }
        if team_rows.iter().any(|l| want_band.contains(l)) {
            failures.push(format!(
                "Team view: a summary-band row is drawn:\n{team_view}"
            ));
        }
        pty.send(b"\x1b")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("团队 · ↑↓ 选择"))?;
        // The three drawers against their routes.
        for (down, route, title) in [
            (7usize, "tasks", "Task 清单"),
            (8, "issues", "Issue 清单"),
            (9, "evidence", "Evidence 清单"),
        ] {
            let page = get(&format!("/v1/runs/{run}/{route}?limit=100"))?;
            let items = page["items"].as_array().cloned().unwrap_or_default();
            pty.send(&[0x10])?;
            for _ in 0..down {
                pty.send(b"\x1b[B")?;
            }
            pty.send(b"\r")?;
            let shown = pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.contains(&format!("{title} {} 条", items.len()))
            })?;
            same_frame(&pty, &mut failures, title)?;
            for item in &items {
                let want = drawer_entry(route, item);
                if !drawer_shows(&boxed(&shown), &want, cols) {
                    failures.push(format!("{title} lacks {want}:\n{shown}"));
                }
            }
            pty.send(b"\x1b")?;
            pty::screen_until(&pty, rows, cols, WAIT, |s| {
                !s.contains(&format!("{title} ·"))
            })?;
        }
        if counts()? != before {
            failures.push(format!("navigation changed {before:?} to {:?}", counts()?));
        }
        if !wire.writes().is_empty() {
            failures.push(format!("opening or navigating posted {:?}", wire.writes()));
        }
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        assert!(failures.is_empty(), "{failures:#?}");
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// TEST-010-01's team (AC-010-01 「三Agent承接commander/developer/qa」): codex holds commander,
/// claude developer, pi qa. The product always binds every built-in role (hoh-core config.rs
/// BUILTIN_ROLES; completion.rs: a built-in role cannot be removed), so the other three are held
/// by the same three Agents; the reviewer (claude, a session of its own) lets a round close.
#[cfg(debug_assertions)]
const T010_TEAM: [(&str, &str); 6] = [
    ("commander", "codex"),
    ("cto", "claude"),
    ("developer", "claude"),
    ("qa", "pi"),
    ("researcher", "pi"),
    ("reviewer", "claude"),
];

/// The TestBackend frame the debug hook `HOH_DEBUG_TUI_FRAME` wrote (ADR-041 decision 71) equals
/// the real terminal's screen within 5 s; else a failure named `at`.
#[cfg(debug_assertions)]
fn tui_frame_matches(
    pty: &Pty,
    frame_file: &Path,
    (rows, cols): (u16, u16),
    failures: &mut Vec<String>,
    at: &str,
) -> R {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let screen = pty::snapshot(&pty.output(), rows, cols)?;
        let raw = std::fs::read_to_string(frame_file).unwrap_or_default();
        let backend: Vec<String> = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v["rows"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|r| r.as_str().unwrap_or("").trim_end().to_owned())
            .collect();
        let mut backend = backend.join("\n");
        while backend.ends_with('\n') {
            backend.pop();
        }
        if backend == screen {
            return Ok(());
        }
        if std::time::Instant::now() > end {
            failures.push(format!(
                "{at}: TestBackend and PTY differ:\n{backend}\n---\n{screen}"
            ));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Select by the actual palette label, including rows below the fold.
#[cfg(debug_assertions)]
fn t010_palette(pty: &mut Pty, rows: u16, cols: u16, label: &str) -> R {
    fn selected(screen: &str) -> Option<&str> {
        screen.lines().find_map(|line| {
            let row = line.split_once("│> ")?.1;
            Some(row.split_once("  [")?.0)
        })
    }
    pty.send(&[0x10])?;
    let end = std::time::Instant::now() + WAIT * 3;
    let mut previous = None::<String>;
    while std::time::Instant::now() < end {
        let screen = pty::screen_until(
            pty,
            rows,
            cols,
            end.saturating_duration_since(std::time::Instant::now()),
            |s| {
                s.contains("命令面板")
                    && selected(s).is_some_and(|s| Some(s) != previous.as_deref())
            },
        )?;
        let current = selected(&screen).ok_or("missing selected palette action")?;
        if current == label {
            pty.send(b"\r")?;
            return Ok(());
        }
        previous = Some(current.to_owned());
        pty.send(b"\x1b[B")?;
    }
    Err(format!("palette action missing: {label}").into())
}

/// Every action of ADR-041's registry by the palette's label, in the palette's order (AC-010-01 「面板列全部已实现动作」).
#[cfg(debug_assertions)]
const T010_ACTIONS: [&str; 31] = [
    "工作区",
    "团队",
    "聚焦",
    "分屏",
    "状态",
    "团队摘要 收起/展开",
    "基线详情",
    "Task 清单",
    "Issue 清单",
    "Evidence 清单",
    "聚焦 会话筛选",
    "状态行 切换档位",
    "打开命令面板",
    "键位设置",
    "恢复默认键位",
    "切换模式",
    "历史搜索",
    "下一个锚点",
    "列表搜索",
    "帮助",
    "切换焦点",
    "展开",
    "折叠",
    "全屏",
    "复制到文件",
    "下一处",
    "上一处",
    "重试",
    "附着 Run /resume",
    "重新连接",
    "Timeline 时间线",
];

/// The label of every row of the palette, read by selecting each with ↓ until the last one stays selected.
#[cfg(debug_assertions)]
fn t010_palette_rows(pty: &mut Pty, rows: u16, cols: u16) -> R<Vec<String>> {
    let label = |screen: &str| -> Option<String> {
        screen.lines().find_map(|line| {
            let row = line.split_once("│> ")?.1;
            Some(row.split_once("  [")?.0.trim_end().to_owned())
        })
    };
    pty.send(&[0x10])?;
    let mut screen = pty::screen_until(pty, rows, cols, WAIT, |s| {
        s.contains("命令面板") && label(s).is_some()
    })?;
    let mut seen = vec![label(&screen).ok_or("no selected palette row")?];
    // More than any registry has: the end is the row ↓ no longer leaves.
    for _ in 0..100 {
        let (next, _) =
            pty::scroll_step_checked(pty, rows, cols, b"\x1b[B", &screen, WAIT, &|| Ok(()))?;
        let now = label(&next).ok_or_else(|| format!("no selected palette row:\n{next}"))?;
        if seen.last() == Some(&now) {
            pty.send(b"\x1b")?;
            pty::screen_until(pty, rows, cols, WAIT, |s| !s.contains("命令面板"))?;
            return Ok(seen);
        }
        seen.push(now);
        screen = next;
    }
    Err(format!("the palette has no last row: {seen:?}").into())
}

/// Holds one named attempt while it is being prepared (`PreparingSeen`): it has been taken by the runner (STARTING is
/// committed) and has no process yet. Released by the test; a minute at most.
#[cfg(debug_assertions)]
#[derive(Default)]
struct StartingHold {
    attempt: std::sync::Mutex<Option<String>>,
    released: std::sync::Condvar,
}

#[cfg(debug_assertions)]
impl StartingHold {
    fn held(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.attempt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn hold(&self, attempt: &str) {
        *self.held() = Some(attempt.to_owned());
    }

    fn release(&self) {
        *self.held() = None;
        self.released.notify_all();
    }

    fn wait(&self, attempt: &str) {
        let _ = self
            .released
            .wait_timeout_while(self.held(), Duration::from_secs(60), |held| {
                held.as_deref() == Some(attempt)
            });
    }
}

/// TEST-010-01 (AC-010-01) at 120×32 with real producers only, then the seeded ui.task sub-cases.
///
/// Given, each from its producer (S5b plan, `.hoh-dev/self-tests/m4t02/s5b-plan.md`): three Agents
/// hold commander/developer/qa ([`T010_TEAM`], staffed by the product); Run P runs through the
/// product runner, its fake Developer's commit frozen, QA (pi, running the planned check) and the
/// Reviewer report PASS, the verification join accepts the candidate and the fake Commander
/// completes P on it: B is that candidate's commit (project baseline). The user commits after P,
/// so Run R's M3 discovery records B0 ≠ B. R (BUILD): the Commander's plan (with a basis) has c,
/// verified and accepted in R (candidate and task activity), and a, after c; a's first Attempt
/// fails (its agent exits with no result); the user's input (U, typed in the PTY: SendInput)
/// makes the Commander plan b (a reader); a's retry starts after b. The developer's turns publish
/// the recorded assistant text through the product's native public stream normaliser (A).
/// Decisions: record_assumption (effects unknown), transition_run without a reason (basis
/// unknown), create_tasks with a basis (basis and effect).
///
/// When/Then: the top bar (project, R, B, BUILD), U, A and activity rows on one screen with the
/// input row and the status line; decision rows with basis/effects or unknown and their sources;
/// the team summary is the three-line band over the team route and collapses; the Team view lists
/// the three Agents' roles; the baseline detail shows B0 under B and the top bar keeps B; the
/// palette lists every action; the three drawers list the routes' ids/states/evidence refs and
/// return; TestBackend frame == PTY screen; navigation posts nothing and adds no Task or Attempt.
/// ui.task at one H, read by getRun and in the Task drawer: before a's retry b wins (b started
/// after a's first Attempt); after the retry a wins (the new Attempt started last): the retry
/// changed the choice and the FAILED first Attempt took no part. Then the seeded sub-cases
/// ([`s5_ui_task_seeded_orderings`]): tie by task_id, unknown last, all unknown, none RUNNING.
#[cfg(debug_assertions)]
#[test]
fn test_010_01_workspace_from_real_producers_and_every_ui_task_sub_case() -> R {
    t010_workspace_from_real_producers()?;
    s5_ui_task_seeded_orderings("t010-01-seeded")
}

#[cfg(debug_assertions)]
fn t010_workspace_from_real_producers() -> R {
    use serde_json::json;
    let world = world::World::named("t010-01")?;
    world.commit_project(&world::fixture_spec())?;
    world.configure(&T010_TEAM, "")?;
    world.register()?;
    world.verifier(
        "qa",
        &world::Verifier {
            checks: vec![world::fixture_spec()[0].criteria[0].check_id()],
            ..world::Verifier::default()
        },
    )?;
    world.setting(&["commander", "complete"], json!(true))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let starting = std::sync::Arc::new(StartingHold::default());
    let hold = starting.clone();
    let host = runtime.block_on(world.start_host_with(world.host_config_with(
        std::sync::Arc::new(world.registry()),
        Some(std::sync::Arc::new(move |_role: &str, attempt: &str| {
            hold.wait(attempt)
        })),
    )?))?;
    let outcome = (|| -> R {
        let get = |path: &str| -> R<serde_json::Value> {
            let (status, body) = runtime.block_on(world::exchange(&host, "GET", path, None))?;
            assert_eq!(status, 200, "{path}: {body}");
            Ok(body)
        };
        let rows_of = |sql: &str| world.rows(sql).unwrap_or_default();
        // 1. B: Run P to COMPLETED on its ACCEPTED candidate, every step a producer's.
        world.seed_spec()?;
        let p = runtime.block_on(world::start_run(&host, "t010-p", "完成fixture目标"))?;
        world
            .wait(
                &format!("SELECT state FROM runs WHERE run_id = '{p}'"),
                "COMPLETED",
                Duration::from_secs(120),
            )
            .map_err(|e| {
                format!(
                    "Run P: {e}; tasks {:?}; candidates {:?}",
                    rows_of(&format!(
                        "SELECT task_id, state FROM tasks WHERE run_id = '{p}'"
                    )),
                    rows_of("SELECT candidate_id, state FROM candidates")
                )
            })?;
        let accepted = world.rows(&format!(
            "SELECT candidate_id, git_commit FROM candidates WHERE run_id = '{p}' AND state = 'ACCEPTED'"
        ))?;
        let [accepted] = accepted.as_slice() else {
            return Err(format!("P's ACCEPTED candidates: {accepted:?}").into());
        };
        let candidate = accepted["candidate_id"]
            .as_str()
            .ok_or("candidate")?
            .to_owned();
        let b = accepted["git_commit"].as_str().ok_or("commit")?.to_owned();
        // The facts the project baseline is made of: the join's acceptance and P's COMPLETED result.
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{p}' AND kind = 'candidate.accepted' \
                 AND json_extract(payload_json, '$.candidate_id') = '{candidate}'"
            ))?,
            "1"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{p}' AND kind = 'run.result' \
                 AND json_extract(payload_json, '$.state') = 'COMPLETED'"
            ))?,
            "1"
        );
        // 2. B0: the user's own commit after P, before R.
        std::fs::write(
            world.project().join("user-change.txt"),
            "a change of the user's after Run P\n",
        )?;
        world.git(&["add", "user-change.txt"])?;
        world.git(&[
            "-c",
            "user.name=user",
            "-c",
            "user.email=user@example.invalid",
            "commit",
            "-qm",
            "user change",
        ])?;
        let b0 = world.git(&["rev-parse", "HEAD"])?.trim().to_owned();
        assert_ne!(b0, b, "B0 must differ from B");
        // 3. R: the fakes' settings, read at each turn.
        let mark = "T010-MORE";
        let input = format!("{mark} 请再并行核对一次");
        let plan_basis = "REQ-901 先由 c 实现，a 在 c 被接受后继续";
        let gate = "t010-release-a";
        world.setting(&["commander", "complete"], json!(false))?;
        // The Reviewer passes c with one low finding: R has an Issue of a real report for its drawer.
        world.verifier(
            "reviewer",
            &world::Verifier {
                findings: vec![
                    json!({"id": "t010-low", "severity": "low", "summary": "t010 low finding"}),
                ],
                ..world::Verifier::default()
            },
        )?;
        world.setting(
            &["commander", "plan"],
            json!([{"suffix": "c"}, {"suffix": "a", "depends_on": ["c"]}]),
        )?;
        world.setting(&["commander", "plan_basis"], json!(plan_basis))?;
        world.setting(
            &["commander", "more"],
            json!({"on": mark, "basis": "用户要求再并行核对一次",
                "tasks": [{"suffix": "b", "writer": false}]}),
        )?;
        world.setting(
            &["developer", "tasks"],
            json!({
                "a": {"fail_gate": gate, "assistant_first": true, "seconds": 600, "commit": false},
                "b": {"assistant_first": true, "seconds": 600, "commit": false}}),
        )?;
        let body = json!({"schema_version":"1.0","command_id":"t010-r","idempotency_key":"t010-r",
            "expected_revision":0,"kind":"StartRun","run_id":null,
            "payload":{"goal":"t010 workspace","mode":"BUILD","interactive":true}});
        let (status, accepted) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
        assert_eq!(status, 202, "{accepted}");
        let r = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
        let (task_a, task_b, task_c) = (format!("{r}-a"), format!("{r}-b"), format!("{r}-c"));
        let attempt_state = |attempt: &str| {
            world.query(&format!(
                "SELECT state FROM attempts WHERE attempt_id = '{attempt}'"
            ))
        };
        let r_rows = || {
            format!(
                "tasks {:?}; attempts {:?}",
                rows_of(&format!(
                    "SELECT task_id, state FROM tasks WHERE run_id = '{r}'"
                )),
                rows_of(&format!(
                    "SELECT a.attempt_id, a.state, a.started_at FROM attempts a JOIN tasks t \
                     ON t.task_id = a.task_id WHERE t.run_id = '{r}'"
                ))
            )
        };
        world
            .wait(
                &format!("SELECT state FROM attempts WHERE attempt_id = '{task_a}/attempt-1'"),
                "RUNNING",
                Duration::from_secs(120),
            )
            .map_err(|e| format!("a's first Attempt: {e}; {}", r_rows()))?;
        // c's candidate, verified and accepted in R: R's candidate activity.
        assert_eq!(
            world.query(&format!(
                "SELECT state FROM tasks WHERE task_id = '{task_c}'"
            ))?,
            "ACCEPTED"
        );
        let snapshot = get(&format!("/v1/runs/{r}"))?;
        assert_eq!(
            (
                &snapshot["projection"]["ui"]["baseline"]["commit"],
                &snapshot["projection"]["ui"]["run_baseline"]["head"]
            ),
            (&json!(b), &json!(b0)),
            "B is P's accepted commit, B0 R's discovery: {snapshot}"
        );
        // B's source names Run P, its candidate and the seq of the acceptance (ui_projection.rs).
        let accepted_seq = world.query(&format!(
            "SELECT seq FROM events WHERE run_id = '{p}' AND kind = 'candidate.accepted' \
             AND json_extract(payload_json, '$.candidate_id') = '{candidate}'"
        ))?;
        let source = format!("run:{p}/candidate:{candidate}/seq:{accepted_seq}");
        assert_eq!(
            snapshot["projection"]["ui"]["baseline"]["source"],
            json!(source),
            "B's source: {snapshot}"
        );
        // The team: three Agents hold commander, developer and qa, and only those three Agents.
        let team = get(&format!("/v1/runs/{r}/team?limit=100"))?;
        let items = team["items"].as_array().cloned().unwrap_or_default();
        let agent_of = |role: &str| {
            items
                .iter()
                .find(|m| m["role"] == role)
                .and_then(|m| m["agent"].as_str())
                .unwrap_or("")
                .to_owned()
        };
        assert_eq!(
            [agent_of("commander"), agent_of("developer"), agent_of("qa")],
            ["codex", "claude", "pi"],
            "{team}"
        );
        let agents: std::collections::BTreeSet<&str> =
            items.iter().filter_map(|m| m["agent"].as_str()).collect();
        assert_eq!(
            agents.into_iter().collect::<Vec<_>>(),
            ["claude", "codex", "pi"],
            "{team}"
        );
        let members: Vec<String> = items
            .iter()
            .map(|m| {
                format!(
                    "{} · {} · epoch {} · session {}",
                    m["role"].as_str().unwrap_or(""),
                    m["agent"].as_str().unwrap_or("未绑定"),
                    m["role_epoch"],
                    m["session_id"].as_str().unwrap_or("无")
                )
            })
            .collect();
        // 4. The real TUI.
        // Counted before the client opens: every request of it is written down, a refused POST too, and no Task or
        // Attempt but the Commander's own turns (which the host starts by itself) may appear with it.
        let work = || -> R<(String, String)> {
            Ok((
                world.query("SELECT count(*) FROM tasks WHERE role <> 'commander'")?,
                world.query(
                    "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                     WHERE t.role <> 'commander'",
                )?,
            ))
        };
        let work_before = work()?;
        let wire = wire::Wire::front(&world.project())?;
        let (rows, cols) = (32u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let frame_file = world.root().join("t010-testbackend-frame.json");
        let mut child = world.spawn_pty_with(
            &pty,
            std::ffi::OsStr::new(world::HOH),
            &["attach", &r],
            true,
            &[("HOH_DEBUG_TUI_FRAME", frame_file.as_os_str())],
        )?;
        let mut failures: Vec<String> = Vec::new();
        let first = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().next().is_some_and(|top| top.contains(&r))
        })?;
        tui_frame_matches(&pty, &frame_file, (rows, cols), &mut failures, "workspace")?;
        if !wire.writes().is_empty() || work()? != work_before {
            failures.push(format!(
                "opening posted {:?}; Tasks and Attempts {work_before:?} to {:?}",
                wire.writes(),
                work()?
            ));
        }
        let project_name = world
            .project()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("project name")?
            .to_owned();
        let top_wants = [
            "布局 主区".to_owned(),
            project_name.clone(),
            "模式 BUILD".to_owned(),
            format!("baseline {}", &b[..12]),
        ];
        let top_ok = |screen: &str| {
            let top = top_fields(screen);
            top_wants.iter().all(|w| top.contains(&w.as_str()))
                && top.iter().any(|f| f.starts_with(&format!("run {r} ")))
                && !top.iter().any(|f| f.contains(&b0[..12]))
        };
        if !top_ok(&first) {
            failures.push(format!("top bar: {:?}", first.lines().next()));
        }
        // The team summary: the three-line band over the team route (decision 63), collapsible.
        let band: Vec<String> = first
            .lines()
            .skip(1)
            .take(3)
            .map(|l| l.trim().to_owned())
            .collect();
        let mut want_band: Vec<String> = members.iter().take(2).cloned().collect();
        want_band.push(format!(
            "另 {} 个职位 · 团队视图查看全部",
            members.len() - 2
        ));
        if band != want_band {
            failures.push(format!("team summary {band:?}, want {want_band:?}"));
        }
        // 5. U: typed in the input row, Enter sends SendInput; the status line is below it.
        let counts = || -> R<(String, String, String)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query("SELECT count(*) FROM tasks")?,
                world.query("SELECT count(*) FROM attempts")?,
            ))
        };
        let commands_before_input = world.query("SELECT count(*) FROM commands")?;
        pty.send(input.as_bytes())?;
        let typed = pty::screen_until(&pty, rows, cols, WAIT, |s| editor_row(s).contains(mark))?;
        if status_seq(&typed).is_none() {
            failures.push(format!("no status line under the input row:\n{typed}"));
        }
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, Duration::from_secs(20), |s| {
            s5_flat(s).contains(&format!("你：{input}"))
        })?;
        // 6. b, planned by the Commander on the user's input, starts after a's first Attempt.
        world
            .wait(
                &format!("SELECT state FROM attempts WHERE attempt_id = '{task_b}/attempt-1'"),
                "RUNNING",
                Duration::from_secs(60),
            )
            .map_err(|e| format!("b's first Attempt: {e}; {}", r_rows()))?;
        assert_eq!(
            world.query("SELECT count(*) FROM commands")?,
            (commands_before_input.parse::<i64>()? + 1).to_string(),
            "Enter posted the one SendInput"
        );
        let started = |attempt: &str| -> R<String> {
            let at = world.query(&format!(
                "SELECT started_at FROM attempts WHERE attempt_id = '{attempt}'"
            ))?;
            // Whole-second RFC 3339 UTC, as the runner writes it: compared as text.
            if at.len() != 20 || !at.ends_with('Z') {
                return Err(format!("{attempt} started_at {at:?}").into());
            }
            Ok(at)
        };
        // ui.task at one H, by getRun and in the Task drawer, once the tasks route at that H has
        // exactly a and b RUNNING (the Commander's turn Tasks are not).
        let mut running_pair = vec![task_a.clone(), task_b.clone()];
        running_pair.sort();
        let observe = |pty: &mut Pty, want: &str, clause: &str, failures: &mut Vec<String>| -> R {
            let end = std::time::Instant::now() + Duration::from_secs(30);
            let mut last = String::new();
            loop {
                let snapshot = get(&format!("/v1/runs/{r}"))?;
                let page = get(&format!("/v1/runs/{r}/tasks?limit=100"))?;
                let mut running: Vec<String> = page["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| t["state"] == "RUNNING")
                    .filter_map(|t| t["task_id"].as_str().map(str::to_owned))
                    .collect();
                running.sort();
                let status = &snapshot["projection"]["ui"]["index_status"];
                let h = snapshot["watermark"].as_i64();
                if page["watermark"].as_i64() == h
                    && running == running_pair
                    && status["state"] == "ready"
                    && status["indexed_through"].as_i64() >= h
                {
                    let got = &snapshot["projection"]["ui"]["task"]["task_id"];
                    if got != want {
                        failures.push(format!(
                            "{clause}: getRun ui.task {got} at H{h:?}, want {want}"
                        ));
                    }
                    break;
                }
                last = format!(
                    "H{h:?} page H{} running {running:?} index {status}",
                    page["watermark"]
                );
                if std::time::Instant::now() > end {
                    return Err(format!(
                        "{clause}: never a and b alone RUNNING: {last}; {}",
                        r_rows()
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            let _ = last;
            // The drawer names the H of the getRun answer it shows. The same ui.task and phase must be in the host's
            // answer at that very H: the one the client was given (its bytes, as the host sent them).
            t010_palette(pty, rows, cols, "Task 清单")?;
            let shown = pty::screen_until(pty, rows, cols, WAIT, |s| {
                s.contains("Task 清单 ") && s.contains("当前 Task（ui.task @H")
            })?;
            let header = task_drawer_header(&shown).unwrap_or_default();
            let (h, current) = header
                .strip_prefix("当前 Task（ui.task @H")
                .and_then(|rest| rest.split_once("）："))
                .unwrap_or(("", ""));
            // `<task_id> · <phase>` (phase 无 when getRun's is null), or 无 with no ui.task.
            let (task, phase) = current.split_once(" · ").unwrap_or((current, ""));
            pty.send(b"\x1b")?;
            pty::screen_until(pty, rows, cols, WAIT, |s| !s.contains("Task 清单 ·"))?;
            let Ok(h_drawer) = h.parse::<i64>() else {
                failures.push(format!("{clause}: drawer header {header:?}"));
                return Ok(());
            };
            let at_h: Vec<serde_json::Value> = wire
                .log()
                .iter()
                .filter(|e| e.is("GET", &format!("/v1/runs/{r}")) && e.status() == Some(200))
                .map(wire::Exchange::says)
                .filter(|answer| answer["watermark"].as_i64() == Some(h_drawer))
                .map(|answer| answer["projection"]["ui"]["task"].clone())
                .collect();
            if at_h.is_empty() {
                failures.push(format!(
                    "{clause}: the drawer says H{h_drawer}, and the host answered no getRun at it"
                ));
            }
            for ui_task in &at_h {
                // The drawer writes a null phase as 无 (app.rs drawer_lines).
                let phase_at = ui_task["phase"].as_str().unwrap_or("无");
                if task != want || ui_task["task_id"] != want || phase != phase_at {
                    failures.push(format!(
                        "{clause}: Task drawer at H{h_drawer} shows {task} · {phase}, getRun at the same H {ui_task}, want {want} · {phase_at}"
                    ));
                }
            }
            Ok(())
        };
        // H0: a's first Attempt and b's are RUNNING; b started later: b is ui.task.
        let (a1, b1) = (
            started(&format!("{task_a}/attempt-1"))?,
            started(&format!("{task_b}/attempt-1"))?,
        );
        assert!(a1 < b1, "b must start after a's first Attempt: {a1} {b1}");
        observe(
            &mut pty,
            &task_b,
            "H0 (a1 and b1 RUNNING, b1 later)",
            &mut failures,
        )?;
        assert_eq!(attempt_state(&format!("{task_a}/attempt-1"))?, "RUNNING");
        // a's first Attempt fails; the runner retries it. The retry is held as it is taken, before its process: STARTING
        // has its started_at already, and RUNNING keeps that one.
        let retry = format!("{task_a}/attempt-2");
        starting.hold(&retry);
        std::fs::write(world.fakes().join(gate), "")?;
        let taken = world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{retry}'"),
            "STARTING",
            Duration::from_secs(60),
        );
        let at_starting = started(&retry);
        let still = attempt_state(&retry);
        starting.release();
        taken.map_err(|e| format!("a's retry was not seen STARTING: {e}; {}", r_rows()))?;
        assert_eq!(still?, "STARTING", "{}", r_rows());
        let at_starting = at_starting.map_err(|e| format!("in STARTING, {e}"))?;
        world
            .wait(
                &format!("SELECT state FROM attempts WHERE attempt_id = '{task_a}/attempt-2'"),
                "RUNNING",
                Duration::from_secs(60),
            )
            .map_err(|e| format!("a's retry: {e}; {}", r_rows()))?;
        assert_eq!(
            attempt_state(&format!("{task_a}/attempt-1"))?,
            "FAILED",
            "{}",
            r_rows()
        );
        let a2 = started(&retry)?;
        assert_eq!(a2, at_starting, "RUNNING wrote the retry's start again");
        // The FAILED first Attempt started before b, the retry after it: borrowing a's first
        // start, or counting the FAILED Attempt (no unique RUNNING Attempt: unknown), keeps b.
        assert!(a1 < b1 && b1 < a2, "{a1} < {b1} < {a2}");
        observe(
            &mut pty,
            &task_a,
            "H2 (a's retry RUNNING, its first Attempt FAILED)",
            &mut failures,
        )?;
        // 7. U, A and activity on one screen with the top bar, the input row and the status line;
        // every decision row; every assistant row. Page up from the newest row.
        let events = world.rows(&format!(
            "SELECT seq, event_id, kind, payload_json FROM events WHERE run_id = '{r}' ORDER BY seq"
        ))?;
        let payload_of = |e: &serde_json::Value| -> serde_json::Value {
            serde_json::from_str(e["payload_json"].as_str().unwrap_or("{}")).unwrap_or_default()
        };
        let mut expected: Vec<String> = Vec::new();
        let mut kinds_seen = std::collections::BTreeSet::new();
        for event in &events {
            let p = payload_of(event);
            let cite = format!(
                "[#{} {}]",
                event["seq"],
                event["event_id"].as_str().unwrap_or("")
            );
            let id = p["decision_id"].as_str().unwrap_or_default();
            match (event["kind"].as_str(), p["kind"].as_str()) {
                (Some("decision.applied"), Some("record_assumption")) => {
                    kinds_seen.insert("record_assumption");
                    expected.extend([
                        format!("决策 {id} · record_assumption · 已应用"),
                        format!(
                            "  依据 {} {cite}",
                            p["payload"]["basis"].as_str().unwrap_or("")
                        ),
                        format!("  影响 unknown（只记录假设，未改 Task/Run/计划 {cite}）"),
                    ]);
                }
                (Some("decision.applied"), Some("transition_run")) => {
                    kinds_seen.insert("transition_run");
                    expected.extend([
                        format!("决策 {id} · transition_run · 已应用"),
                        "  依据 unknown".to_owned(),
                        format!(
                            "  影响 Run {}→{} {cite}",
                            p["run"]["from"].as_str().unwrap_or(""),
                            p["run"]["to"].as_str().unwrap_or("")
                        ),
                    ]);
                }
                (Some("decision.applied"), Some("create_tasks")) => {
                    kinds_seen.insert("create_tasks");
                    let plan = events
                        .iter()
                        .find(|e| {
                            e["kind"] == "plan.imported" && payload_of(e)["decision_id"] == id
                        })
                        .ok_or("the import naming the plan decision")?;
                    let tasks: Vec<String> = payload_of(plan)["tasks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t["task_id"].as_str().map(str::to_owned))
                        .collect();
                    expected.extend([
                        format!("决策 {id} · create_tasks · 已应用"),
                        format!(
                            "  依据 {} {cite}",
                            p["payload"]["basis"].as_str().unwrap_or("")
                        ),
                        format!(
                            "  影响 导入 Task {} [#{} {}]",
                            tasks.join(", "),
                            plan["seq"],
                            plan["event_id"].as_str().unwrap_or("")
                        ),
                    ]);
                }
                _ => {}
            }
        }
        if kinds_seen.len() != 3 {
            failures.push(format!("decision kinds committed: {kinds_seen:?}"));
        }
        // The plan's basis is the Commander's, carried through its decision (not a placeholder).
        if !expected
            .iter()
            .any(|l| l.starts_with(&format!("  依据 {plan_basis} ")))
        {
            failures.push(format!("no create_tasks basis {plan_basis}: {expected:?}"));
        }
        let mut assistant: Vec<String> = Vec::new();
        let mut activity: Vec<String> = Vec::new();
        for event in &events {
            let p = payload_of(event);
            let seq = &event["seq"];
            match event["kind"].as_str().unwrap_or("") {
                "public.message" if p["speaker"] == "assistant" => {
                    let role = p["role"].as_str().unwrap_or("");
                    if role == "developer" {
                        assistant.push(format!(
                            "助手 developer · #{seq} public.message {}",
                            p["text"].as_str().unwrap_or("")
                        ));
                    } else {
                        assistant.push(format!("助手 {role} · #{seq} public.message"));
                    }
                }
                kind @ ("candidate.frozen" | "candidate.accepted" | "task.accepted") => {
                    let mut parts = vec![
                        p[if kind.starts_with("task.") {
                            "task_id"
                        } else {
                            "candidate_id"
                        }]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                    ];
                    if let Some(commit) = p["git_commit"].as_str() {
                        parts.push(commit.chars().take(12).collect());
                    }
                    activity.push(format!("#{seq} {kind} {}", parts.join(" ")));
                }
                _ => {}
            }
        }
        if !assistant
            .iter()
            .any(|l| l.starts_with("助手 developer · ") && l.ends_with("HOH_SAMPLE_OK"))
        {
            failures.push(format!(
                "no developer assistant message committed: {assistant:?}"
            ));
        }
        if !activity.iter().any(|l| l.contains("candidate.accepted")) {
            failures.push(format!("no candidate activity in R: {activity:?}"));
        }
        let mut seen = String::new();
        let mut screens: Vec<Vec<String>> = Vec::new();
        let mut together = false;
        let user_row = format!("你：{input}");
        let mut pages = 0usize;
        let mut screen = pty::snapshot(&pty.output(), rows, cols)?;
        for _ in 0..80 {
            let flat = s5_flat(&screen);
            let has_activity = screen.lines().any(|l| {
                ["attempt.moved ", "task.", "candidate.", "plan.imported "]
                    .iter()
                    .any(|k| l.contains(k))
            });
            if top_ok(&screen)
                && flat.contains(&s5_flat(&user_row))
                && screen.contains("助手 developer · #")
                && has_activity
                && status_seq(&screen).is_some()
                && editor_row(&screen).trim_end() == ">"
            {
                together = true;
            }
            seen.push(' ');
            seen.push_str(&flat);
            let rows_now: Vec<String> = screen.lines().map(str::to_owned).collect();
            if screens.last() != Some(&rows_now) {
                screens.push(rows_now);
            }
            if together
                && expected
                    .iter()
                    .chain(&assistant)
                    .chain(&activity)
                    .all(|l| seen.contains(&s5_flat(l)))
            {
                break;
            }
            let (next, changed) = pty::workspace_page_up(
                &mut pty,
                rows,
                cols,
                &screen,
                Duration::from_secs(5),
                workspace_body,
            )?;
            pages += 1;
            screen = next;
            if !changed {
                break;
            }
        }
        if !together {
            failures.push(
                "U, A and activity rows never on one screen with the top bar, the input row and status line"
                    .to_owned(),
            );
        }
        let document = s5_document(&screens);
        let whole = s5_flat(&document.join(" "));
        for line in expected.iter().chain(&assistant).chain(&activity) {
            if !seen.contains(&s5_flat(line)) && !whole.contains(&s5_flat(line)) {
                failures.push(format!("row not shown: {line}"));
            }
        }
        let own = s5_event_texts(&world, &r)?;
        s5_decisions_exact(&document, &expected, &own, cols, &mut failures);
        for _ in 0..pages {
            pty.send(b"\x1b[6~")?;
        }
        std::thread::sleep(Duration::from_millis(300));
        // 8. Navigation: nothing of it posts or adds a Task or Attempt.
        let before = counts()?;
        // Team summary collapsed and expanded again (client state).
        t010_palette(&mut pty, rows, cols, "团队摘要 收起/展开")?;
        let collapsed = pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("已收起"))?;
        if collapsed.lines().nth(1).map(str::trim)
            != Some(&format!("团队 {} 个职位 · 已收起", members.len()))
        {
            failures.push(format!("collapsed band: {:?}", collapsed.lines().nth(1)));
        }
        t010_palette(&mut pty, rows, cols, "团队摘要 收起/展开")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("已收起"))?;
        // The Team view lists commander, developer and qa with their Agents (codex, claude, pi),
        // each row as the team route has it.
        t010_palette(&mut pty, rows, cols, "团队")?;
        let team_view = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            members.iter().filter(|m| s.contains(m.as_str())).count() >= 3
        })?;
        for (role, agent) in [
            ("commander", "codex"),
            ("developer", "claude"),
            ("qa", "pi"),
        ] {
            let line = members
                .iter()
                .find(|m| m.starts_with(&format!("{role} · {agent} · ")))
                .ok_or_else(|| format!("team route: no {role} held by {agent}: {members:?}"))?;
            if !team_view.contains(line.as_str()) {
                failures.push(format!("Team view lacks {role} held by {agent}: {line}"));
            }
        }
        t010_palette(&mut pty, rows, cols, "工作区")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("另 "))?;
        // The palette lists every action, in order, to the last one below the fold.
        let palette = t010_palette_rows(&mut pty, rows, cols)?;
        if palette != T010_ACTIONS {
            failures.push(format!("palette rows {palette:?}, want {T010_ACTIONS:?}"));
        }
        // The baseline detail: B on its first line, B0 below; the top bar keeps B.
        t010_palette(&mut pty, rows, cols, "基线详情")?;
        let detail = pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("基线详情 ·"))?;
        tui_frame_matches(
            &pty,
            &frame_file,
            (rows, cols),
            &mut failures,
            "baseline detail",
        )?;
        let inner = boxed(&detail);
        let says = |line: &str| {
            (0..inner.len())
                .any(|at| pty::wrapped(&inner[at..], line, usize::from(cols) - 2).is_some())
        };
        if !says(&format!("项目基线（顶部）：{b} · 来源 {source}"))
            || !says(&format!("head {b0}"))
            || !top_ok(&detail)
        {
            failures.push(format!("baseline detail:\n{detail}"));
        }
        pty.send(b"\x1b")?;
        let back = pty::screen_until(&pty, rows, cols, WAIT, |s| !s.contains("基线详情 ·"))?;
        if !top_ok(&back) {
            failures.push(format!(
                "top bar after the detail: {:?}",
                back.lines().next()
            ));
        }
        // The three drawers against their routes, each row's id, state and evidence reference.
        for (route, title) in [
            ("tasks", "Task 清单"),
            ("issues", "Issue 清单"),
            ("evidence", "Evidence 清单"),
        ] {
            let page = get(&format!("/v1/runs/{r}/{route}?limit=100"))?;
            let items = page["items"].as_array().cloned().unwrap_or_default();
            t010_palette(&mut pty, rows, cols, title)?;
            let shown = pty::screen_until(&pty, rows, cols, WAIT, |s| {
                s.contains(&format!("{title} {} 条", items.len()))
            })?;
            tui_frame_matches(&pty, &frame_file, (rows, cols), &mut failures, title)?;
            // The page's rows inside the popup's border, at each scroll position: ↓ moves the page by one line until every
            // line has been on top.
            let mut pages = vec![shown.clone()];
            for _ in 0..items.len() + 2 {
                let (next, changed) = pty::scroll_step_checked(
                    &mut pty,
                    rows,
                    cols,
                    b"\x1b[B",
                    pages.last().unwrap_or(&shown),
                    Duration::from_secs(5),
                    &|| Ok(()),
                )?;
                pages.push(next);
                if !changed {
                    break;
                }
            }
            for item in &items {
                let want = drawer_entry(route, item);
                if !pages
                    .iter()
                    .any(|page| drawer_shows(&boxed(page), &want, cols))
                {
                    failures.push(format!("{title} lacks {want}:\n{shown}"));
                }
            }
            // R has its plan's Tasks, the Reviewer's finding and QA's check: an empty drawer proves no row.
            if items.is_empty() {
                failures.push(format!("R's {route} route is empty"));
            }
            if route == "issues"
                && !items.iter().any(|item| {
                    item["severity"] == "low"
                        && item["state"] == "OPEN"
                        && item["report_id"].is_string()
                        && item["finding_id"].is_string()
                })
            {
                failures.push(format!("R has no Issue of the Reviewer's finding: {page}"));
            }
            pty.send(b"\x1b")?;
            pty::screen_until(&pty, rows, cols, WAIT, |s| {
                !s.contains(&format!("{title} ·"))
            })?;
        }
        if counts()? != before {
            failures.push(format!("navigation changed {before:?} to {:?}", counts()?));
        }
        // Over the whole session, the first frame included, the client sent the one SendInput the user typed.
        if wire.writes() != ["POST /v1/commands"] || wire.commands("SendInput").len() != 1 {
            failures.push(format!("the client posted {:?}", wire.writes()));
        }
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        assert!(failures.is_empty(), "{failures:#?}");
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// FLAKE-17 (FLAKE17-100): the stall detector's own turn is held in flight; its attempt id.
///
/// After the passable join's turns the run has nothing left to do, and `stall::detect` (ADR-031 design correction C)
/// writes a `STALLED` re-trigger; after K = 2 such turns on one progress marker it asks `runtime:stalled`, which
/// blocks the run and moves its revision (`Change::Run`). "The three join turns SETTLED and RUNNING" is only a
/// moment before that. So the fixture holds every commander turn woken on a `stalled/` fingerprint at
/// `flake17-stalled` (`commander.hold_gate`): with that turn in flight the run has an unfinished attempt, no other
/// supervision turn can settle, and the detector judges nothing (its predicate (a)) until the test releases the gate
/// after its POST. This returns once a `stalled/` trigger's turn is RUNNING and the fake has logged that turn's start
/// (it is at the gate). It does not wait for the three join turns: they may be queued behind the held turn.
fn await_011_02_stalled_turn_held(world: &world::World, run: &str) -> R<String> {
    let stalled = format!(
        "SELECT st.fingerprint, st.state, a.state AS attempt_state FROM supervisor_triggers st \
         LEFT JOIN tasks t ON t.task_id LIKE st.trigger_id || '/turn/%' \
         LEFT JOIN attempts a ON a.task_id = t.task_id \
         WHERE st.run_id = '{run}' AND st.fingerprint LIKE 'stalled/%' ORDER BY st.rowid"
    );
    let held = format!(
        "SELECT a.attempt_id FROM supervisor_triggers st \
         JOIN tasks t ON t.task_id LIKE st.trigger_id || '/turn/%' \
         JOIN attempts a ON a.task_id = t.task_id \
         WHERE st.run_id = '{run}' AND st.fingerprint LIKE 'stalled/%' AND a.state = 'RUNNING'"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let state = world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?;
        if state == "BLOCKED" {
            return Err("run blocked before wake t3; the stall question landed first".into());
        }
        let attempt = world.query(&held)?;
        if !attempt.is_empty()
            && world
                .log("turns.jsonl")?
                .iter()
                .any(|t| t["event"] == "start" && t["attempt_id"] == attempt)
        {
            return Ok(attempt);
        }
        if std::time::Instant::now() > deadline {
            let turns = world.log("turns.jsonl")?;
            return Err(format!(
                "no stalled turn held in flight within 60s: run={state} stalled_triggers={:?} commander_turns={:?}",
                world.rows(&stalled)?,
                turns
                    .iter()
                    .filter(|t| t["role"] == "commander")
                    .map(|t| (t["event"].clone(), t["attempt_id"].clone()))
                    .collect::<Vec<_>>()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One clause of [`supervision_quiet_sql`]. A name and a SQL predicate (no trailing AND).
/// The fingerprint clause is the product rule (supervise.rs): each of the three prefixes has a
/// HANDLED trigger with a SETTLED turn, and every HANDLED trigger of those prefixes has one.
/// Two writer commits make four fingerprints; `= 3` is not that rule (FLAKE-76).
fn supervision_quiet_clauses(run: &str) -> Vec<(String, String)> {
    let prefixes = "(st.fingerprint LIKE 'iteration.completed/%' \
         OR st.fingerprint LIKE 'milestone_ready/%' \
         OR st.fingerprint LIKE 'release_request/%')";
    let settled = "EXISTS (SELECT 1 FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
         WHERE t.task_id LIKE st.trigger_id || '/turn/%' AND a.state = 'SETTLED')";
    vec![
        (
            "iteration.completed".to_owned(),
            format!(
                "(SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'iteration.completed') >= 1"
            ),
        ),
        (
            "milestone_ready".to_owned(),
            format!(
                "(SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'milestone_ready') >= 1"
            ),
        ),
        (
            "release_request".to_owned(),
            format!(
                "(SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'release_request') >= 1"
            ),
        ),
        (
            "no_pending_trigger".to_owned(),
            format!(
                "(SELECT count(*) FROM supervisor_triggers WHERE run_id = '{run}' AND state = 'PENDING') = 0"
            ),
        ),
        (
            "each_prefix_has_a_settled_turn".to_owned(),
            format!(
                "(SELECT count(DISTINCT CASE \
                 WHEN st.fingerprint LIKE 'iteration.completed/%' THEN 'iteration.completed' \
                 WHEN st.fingerprint LIKE 'milestone_ready/%' THEN 'milestone_ready' \
                 WHEN st.fingerprint LIKE 'release_request/%' THEN 'release_request' END) \
                 FROM supervisor_triggers st \
                 WHERE st.run_id = '{run}' AND st.state = 'HANDLED' AND {prefixes} AND {settled}) = 3"
            ),
        ),
        (
            "every_handled_prefix_trigger_settled".to_owned(),
            format!(
                "(SELECT count(*) FROM supervisor_triggers st \
                 WHERE st.run_id = '{run}' AND st.state = 'HANDLED' AND {prefixes} AND NOT {settled}) = 0"
            ),
        ),
        (
            "no_inflight_attempt".to_owned(),
            format!(
                "(SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) = 0"
            ),
        ),
        (
            "commander_tasks_terminal".to_owned(),
            format!(
                "(SELECT count(*) FROM tasks WHERE run_id = '{run}' AND role = 'commander' \
                 AND state NOT IN ('IMPLEMENTED', 'CANCELLED', 'ACCEPTED')) = 0"
            ),
        ),
        (
            "cursor_caught_up".to_owned(),
            format!(
                "CAST((SELECT coalesce(last_handled_seq, -1) FROM supervisor_cursor WHERE run_id = '{run}') AS INTEGER) \
                 >= CAST((SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}') AS INTEGER)"
            ),
        ),
        (
            "supervisor_output_closed".to_owned(),
            format!(
                "(SELECT count(*) FROM events o WHERE o.run_id = '{run}' AND o.kind = 'supervisor.output' \
                 AND NOT EXISTS (SELECT 1 FROM events e WHERE e.run_id = '{run}' \
                     AND e.kind IN ('supervisor.output_disposed', 'decision.applied', 'decision.rejected') \
                     AND json_extract(e.payload_json, '$.output_id') = json_extract(o.payload_json, '$.output_id'))) = 0"
            ),
        ),
    ]
}

/// The quiet predicate of [`await_011_02_supervision_settled`], one row `'1'` or `'0'`.
fn supervision_quiet_sql(run: &str) -> String {
    let body = supervision_quiet_clauses(run)
        .into_iter()
        .map(|(_, predicate)| predicate)
        .collect::<Vec<_>>()
        .join(" AND ");
    format!("SELECT CASE WHEN {body} THEN '1' ELSE '0' END")
}

/// FLAKE-17: the passable join writes `iteration.completed`, `milestone_ready` and `release_request` in one
/// observation. Each is a normal commander wake, and each allocates its own task and attempt once the previous
/// turn has settled. Focus navigation is comparable only after those three turns are settled and nothing is pending.
fn await_011_02_supervision_settled(world: &world::World, run: &str) -> R {
    let quiet = supervision_quiet_sql(run);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if world.query(&quiet)? == "1" {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            let commands = world.query("SELECT count(*) FROM commands")?;
            let tasks = world.query("SELECT count(*) FROM tasks")?;
            let attempts = world.query("SELECT count(*) FROM attempts")?;
            let pending = world.query(&format!(
                "SELECT count(*) FROM supervisor_triggers WHERE run_id = '{run}' AND state = 'PENDING'"
            ))?;
            let inflight = world.query(&format!(
                "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
            ))?;
            let mut clauses = Vec::new();
            for (name, predicate) in supervision_quiet_clauses(run) {
                let value = world.query(&format!(
                    "SELECT CASE WHEN {predicate} THEN '1' ELSE '0' END"
                ))?;
                clauses.push(format!("{name}={value}"));
            }
            let triggers = world.rows(&format!(
                "SELECT trigger_id, fingerprint, state FROM supervisor_triggers WHERE run_id = '{run}'"
            ))?;
            return Err(format!(
                "supervision not quiescent within 60s: commands={commands} tasks={tasks} \
                 attempts={attempts} pending_triggers={pending} in_flight_attempts={inflight} \
                 clauses={clauses:?} triggers={triggers:?}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// TEST-011-02: two writer commits produce two `iteration.completed/<candidate>` fingerprints plus
/// `milestone_ready/` and `release_request/`. Each prefix has a settled turn and every HANDLED trigger
/// of those prefixes has a SETTLED turn, so the run is quiet. The `= 3` count says it is not.
/// The negative row (FLA-R-105): a HANDLED trigger of a listed prefix whose turn is not SETTLED
/// is not quiet, by `every_handled_prefix_trigger_settled` alone.
#[test]
fn flake76_test_011_02_two_iteration_fingerprints_with_settled_turns_are_quiet() -> R {
    let world = world::World::named("flake76q")?;
    world.commit_project(&world::fixture_spec())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(world.init_store())?;
    world.seed_spec()?;
    world.exec(
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) \
         VALUES ('flake76', :p, 'spec-world', 'RUNNING', 'AUTO', 1, '2026-12-16T00:00:00Z'); \
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
         (:p, 'f76-e1', 'flake76', 'iteration.completed', '{}', '2026-12-16T00:00:01Z'), \
         (:p, 'f76-e2', 'flake76', 'iteration.completed', '{}', '2026-12-16T00:00:02Z'), \
         (:p, 'f76-e3', 'flake76', 'milestone_ready', '{}', '2026-12-16T00:00:03Z'), \
         (:p, 'f76-e4', 'flake76', 'release_request', '{}', '2026-12-16T00:00:04Z'); \
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, severity, event_seqs_json, \
           first_seq, last_seq, due_at, state, created_at) \
         SELECT 'tr-ic1', 'flake76', 'iteration.completed/c1', 'normal', '[1]', seq, seq, \
           '2026-12-16T00:00:00Z', 'HANDLED', '2026-12-16T00:00:00Z' FROM events WHERE event_id='f76-e1'; \
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, severity, event_seqs_json, \
           first_seq, last_seq, due_at, state, created_at) \
         SELECT 'tr-ic2', 'flake76', 'iteration.completed/c2', 'normal', '[1]', seq, seq, \
           '2026-12-16T00:00:00Z', 'HANDLED', '2026-12-16T00:00:00Z' FROM events WHERE event_id='f76-e2'; \
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, severity, event_seqs_json, \
           first_seq, last_seq, due_at, state, created_at) \
         SELECT 'tr-mr', 'flake76', 'milestone_ready/', 'normal', '[1]', seq, seq, \
           '2026-12-16T00:00:00Z', 'HANDLED', '2026-12-16T00:00:00Z' FROM events WHERE event_id='f76-e3'; \
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, severity, event_seqs_json, \
           first_seq, last_seq, due_at, state, created_at) \
         SELECT 'tr-rr', 'flake76', 'release_request/', 'normal', '[1]', seq, seq, \
           '2026-12-16T00:00:00Z', 'HANDLED', '2026-12-16T00:00:00Z' FROM events WHERE event_id='f76-e4'; \
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq) VALUES \
         ('tr-ic1/turn/1', 'flake76', 'spec-world', 'IMPLEMENTED', 'commander', 0, 1), \
         ('tr-ic2/turn/1', 'flake76', 'spec-world', 'IMPLEMENTED', 'commander', 0, 2), \
         ('tr-mr/turn/1', 'flake76', 'spec-world', 'IMPLEMENTED', 'commander', 0, 3), \
         ('tr-rr/turn/1', 'flake76', 'spec-world', 'IMPLEMENTED', 'commander', 0, 4); \
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES \
         ('tr-ic1/turn/1/a', 'tr-ic1/turn/1', 'SETTLED', 1, 1, 1), \
         ('tr-ic2/turn/1/a', 'tr-ic2/turn/1', 'SETTLED', 1, 1, 1), \
         ('tr-mr/turn/1/a', 'tr-mr/turn/1', 'SETTLED', 1, 1, 1), \
         ('tr-rr/turn/1/a', 'tr-rr/turn/1', 'SETTLED', 1, 1, 1); \
         INSERT INTO supervisor_cursor(run_id, last_handled_seq) \
         SELECT 'flake76', coalesce(max(seq), 0) FROM events WHERE run_id='flake76';",
    )?;
    let distinct = world.query(
        "SELECT count(DISTINCT fingerprint) FROM supervisor_triggers \
         WHERE run_id='flake76' AND state='HANDLED' \
         AND (fingerprint LIKE 'iteration.completed/%' \
              OR fingerprint LIKE 'milestone_ready/%' \
              OR fingerprint LIKE 'release_request/%')",
    )?;
    let got = world.query(&supervision_quiet_sql("flake76"))?;
    assert_eq!(
        got, "1",
        "four settled fingerprints (distinct={distinct}) are not quiet under the '= 3' count: {got}"
    );
    // FLA-R-105, the negative row: a fifth HANDLED trigger of a listed prefix whose turn is not SETTLED (its
    // attempt was CANCELLED: terminal, so not in flight) is not quiet. Only `every_handled_prefix_trigger_settled`
    // says so: each prefix still has a settled turn and every other clause still holds.
    world.exec(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
         (:p, 'f76-e5', 'flake76', 'iteration.completed', '{}', '2026-12-16T00:00:05Z'); \
         INSERT INTO supervisor_triggers(trigger_id, run_id, fingerprint, severity, event_seqs_json, \
           first_seq, last_seq, due_at, state, created_at) \
         SELECT 'tr-ic3', 'flake76', 'iteration.completed/c3', 'normal', '[1]', seq, seq, \
           '2026-12-16T00:00:00Z', 'HANDLED', '2026-12-16T00:00:00Z' FROM events WHERE event_id='f76-e5'; \
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq) VALUES \
         ('tr-ic3/turn/1', 'flake76', 'spec-world', 'IMPLEMENTED', 'commander', 0, 5); \
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES \
         ('tr-ic3/turn/1/a', 'tr-ic3/turn/1', 'CANCELLED', 1, 1, 1); \
         UPDATE supervisor_cursor SET last_handled_seq = \
           (SELECT coalesce(max(seq), 0) FROM events WHERE run_id='flake76') WHERE run_id='flake76';",
    )?;
    let mut clauses = std::collections::BTreeMap::new();
    for (name, predicate) in supervision_quiet_clauses("flake76") {
        clauses.insert(
            name,
            world.query(&format!(
                "SELECT CASE WHEN {predicate} THEN '1' ELSE '0' END"
            ))?,
        );
    }
    assert_eq!(
        clauses["every_handled_prefix_trigger_settled"], "0",
        "a HANDLED trigger whose turn is not SETTLED counts as settled: {clauses:?}"
    );
    assert_eq!(
        clauses["each_prefix_has_a_settled_turn"], "1",
        "{clauses:?}"
    );
    assert!(
        clauses
            .iter()
            .all(|(name, value)| name == "every_handled_prefix_trigger_settled" || value == "1"),
        "the negative row must change one clause only: {clauses:?}"
    );
    assert_eq!(
        world.query(&supervision_quiet_sql("flake76"))?,
        "0",
        "a HANDLED trigger whose turn is not SETTLED is quiet: {clauses:?}"
    );
    // Settling that turn makes the run quiet again.
    world.exec("UPDATE attempts SET state='SETTLED' WHERE attempt_id='tr-ic3/turn/1/a'")?;
    assert_eq!(world.query(&supervision_quiet_sql("flake76"))?, "1");
    Ok(())
}

/// AC-011-02 (S6): seven roles incl. `security_reviewer`, real `ROLE_BINDING_PENDING` refused
/// dispatch of READY `T2`, pending card keeping `claude`/`A1` and pending `codex`, historical
/// Focus staying on `A1`/`epoch 1` until current (`A2`/`epoch 2`) is selected without mixing
/// content, and reused session `S2` across `A2`+`A3` shown by Attempt boundaries with `attempt_id`
/// on every block. Every fact comes from real producers (zero SQL seeding).
#[test]
fn test_011_02_team_pending_historical_focus_and_reused_session() -> R {
    use serde_json::json;
    let world = world::World::named("t011-02")?;
    world.commit_project(&world::fixture_spec())?;
    let prompt_dir = world.project().join(".hoh/prompts");
    std::fs::create_dir_all(&prompt_dir)?;
    std::fs::write(
        prompt_dir.join("security.md"),
        "# Security Reviewer\nReview security boundaries only.\n",
    )?;
    let team = [
        ("commander", "codex"),
        ("cto", "claude"),
        ("developer", "claude"),
        ("qa", "pi"),
        ("reviewer", "pi"),
        ("researcher", "pi"),
    ];
    // FLAKE-17 (FLAKE17-100): the stall detector's turn is held in flight across `wake t3`'s single GET/POST
    // (`await_011_02_stalled_turn_held`), in every run: a STALLED turn that settles, and the question after K = 2
    // of them, moves the run revision between the GET and the POST. The HOH_FLAKE17_HOLD mode also parks the
    // verifiers in reader slots until they are released before `wake t3`. Eight slots keep that hold from filling
    // the default two and starving writer:false t3 if a verifier is still in flight when t3 is dispatched. The
    // ungated run does not set this.
    let flake17_hold = std::env::var_os("HOH_FLAKE17_HOLD").is_some();
    let mut security_toml =
        "[team.security_reviewer]\nagent = \"codex\"\nprompt = \".hoh/prompts/security.md\"\n"
            .to_owned();
    if flake17_hold {
        security_toml.push_str("[execution]\nreader_slots = 8\n");
    }
    world.configure(&team, &security_toml)?;
    world.register()?;
    world.verifier(
        "qa",
        &world::Verifier {
            checks: vec![world::fixture_spec()[0].criteria[0].check_id()],
            ..world::Verifier::default()
        },
    )?;

    let gate_a1 = "s6-release-a1";
    let dispatch_mark = "S6-DISPATCH-T2";
    let plan_t3_mark = "S6-PLAN-T3";
    let a1_msg = "A1_CLAUDE_EPOCH1_MSG";
    let a2_msg = "A2_CODEX_EPOCH2_MSG";
    let a3_msg = "A3_CODEX_REUSED_S2_MSG";

    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix": "t1", "role": "developer", "writer": true},
            {"suffix": "t2", "role": "developer", "writer": true}
        ]),
    )?;
    world.setting(
        &["commander", "dispatch_on"],
        json!([{"on": dispatch_mark, "task": "t2", "role": "developer"}]),
    )?;
    world.setting(
        &["commander", "more"],
        json!({
            "on": plan_t3_mark,
            "basis": "reuse developer epoch 2 session for t3",
            "tasks": [{"suffix": "t3", "role": "developer", "writer": false}]
        }),
    )?;
    world.setting(
        &["developer", "tasks"],
        json!({
            "t1": {
                "assistant_first": true,
                "public_text": a1_msg,
                "hold_gate": gate_a1,
                "commit": true
            },
            "t2": {
                "public_text": a2_msg,
                "commit": true
            },
            "t3": {
                "public_text": a3_msg,
                "commit": false
            }
        }),
    )?;
    // FLAKE-17: the Commander's hold is the stall detector's turn (every wake on a `stalled/` fingerprint). The
    // HOH_FLAKE17_HOLD mode holds the verifiers too, so the passable join stays unwritten until step 7.
    world.setting(&["commander", "hold_gate"], json!("flake17-stalled"))?;
    world.setting(&["commander", "hold_fingerprints"], json!(["stalled/"]))?;
    if flake17_hold {
        world.setting(&["verifiers", "qa", "hold_gate"], json!("flake17-verify"))?;
        world.setting(
            &["verifiers", "reviewer", "hold_gate"],
            json!("flake17-verify"),
        )?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let run = runtime.block_on(world::start_run(&host, "s6-011-02", "team focus s6"))?;
        let t1 = format!("{run}-t1");
        let t2 = format!("{run}-t2");
        let t3 = format!("{run}-t3");
        let a1 = format!("{t1}/attempt-1");
        let a2 = format!("{t2}/attempt-1");
        let a3 = format!("{t3}/attempt-1");

        // Wait for A1 in flight and its public assistant message committed while T2 stays READY.
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a1}'"),
            "RUNNING",
            Duration::from_secs(90),
        )?;
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'public.message' \
                 AND json_extract(payload_json, '$.attempt_id') = '{a1}' \
                 AND json_extract(payload_json, '$.text') = '{a1_msg}'"
            ),
            "1",
            Duration::from_secs(30),
        )?;
        assert_eq!(
            world.query(&format!("SELECT state FROM tasks WHERE task_id = '{t2}'"))?,
            "READY"
        );
        let s1 = world.query(&format!(
            "SELECT session_id FROM attempts WHERE attempt_id = '{a1}'"
        ))?;
        assert!(!s1.is_empty(), "A1 must have session S1");

        // Submit ConfigureTeam moving developer to codex while A1 is in flight -> pending checkpoint.
        // This command's expected_revision is the team revision, not the run revision.
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let team_rev = snap["projection"]["team_revision"]
            .as_i64()
            .ok_or("team_revision")?;
        let rebind = json!({
            "schema_version": "1.0",
            "command_id": "s6-011-02-rebind",
            "idempotency_key": "s6-011-02-rebind",
            "expected_revision": team_rev,
            "kind": "ConfigureTeam",
            "run_id": run,
            "payload": {"apply_at": "checkpoint", "bindings": {"developer": {"agent": "codex"}}}
        });
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&rebind),
        ))?;
        assert_eq!(status, 202, "rebind: {reply}");

        // Confirm team projection shows 7 roles and developer pending codex while keeping claude/epoch 1/S1.
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let team_members = snap["projection"]["team"]
            .as_array()
            .ok_or("projection.team")?;
        assert_eq!(
            team_members.len(),
            7,
            "seven roles incl. security_reviewer: {team_members:?}"
        );
        let dev_member = team_members
            .iter()
            .find(|m| m["role"] == "developer")
            .ok_or("developer member")?;
        assert_eq!(dev_member["agent"], "claude");
        assert_eq!(dev_member["role_epoch"], 1);
        assert_eq!(dev_member["pending"]["agent"], "codex");

        // Attach real TUI in 120x32 PTY.
        let (rows, cols) = (32u16, 120u16);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.lines().next().is_some_and(|top| top.contains(&run)) && s.contains(a1_msg)
        })?;

        // 1. Open Team: all 7 roles incl. security_reviewer visible; developer pending card keeps claude/A1/pending codex.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\r")?;
        let team_screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("团队 ·") && s.contains("security_reviewer")
        })?;
        for role in [
            "commander",
            "cto",
            "developer",
            "qa",
            "reviewer",
            "researcher",
            "security_reviewer",
        ] {
            assert!(
                team_screen.contains(role),
                "Team view must list {role}:\n{team_screen}"
            );
        }
        let team_lines: Vec<&str> = team_screen.lines().collect();
        let dev_idx = team_lines
            .iter()
            .position(|l| l.contains("developer"))
            .ok_or_else(|| format!("no developer row in Team view:\n{team_screen}"))?;
        let dev_line = team_lines[dev_idx];
        let dev_pending_line = team_lines.get(dev_idx + 1).copied().unwrap_or_default();
        assert!(
            dev_line.contains("claude")
                && dev_line.contains("epoch 1")
                && dev_pending_line.contains(&a1)
                && dev_pending_line.contains("待换绑 codex"),
            "pending card must keep claude/epoch 1 and show A1 ({a1}) + 待换绑 codex right beneath; got:\n{dev_line}\n{dev_pending_line}\nfull:\n{team_screen}"
        );

        let detail_pane = |screen: &str| -> String {
            use unicode_width::UnicodeWidthChar as _;
            let lines: Vec<&str> = screen.lines().collect();
            let end = lines.len().saturating_sub(2);
            lines
                .iter()
                .skip(1)
                .take(end.saturating_sub(1))
                .map(|line| {
                    let mut col = 0usize;
                    let mut out = String::new();
                    for ch in line.chars() {
                        let w = ch.width().unwrap_or(0);
                        if col >= 64 {
                            out.push(ch);
                        }
                        col += w;
                    }
                    out.trim_end().to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Navigate down 6 rows to security_reviewer (row 6) -> Focus picker (commander, security_reviewer) -> choose security_reviewer.
        pty.send(b"\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("选择聚焦") && s.contains("security_reviewer")
        })?;
        pty.send(b"\x1b[B\r")?;
        let sec_focus = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("聚焦 security_reviewer")
        })?;
        assert!(sec_focus.contains("security_reviewer"), "{sec_focus}");

        // 2. Return to Team, move up 4 rows to developer (row 2), pick developer (claude shared with cto) -> Focus pins A1/epoch1.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("团队 ·"))?;
        pty.send(b"\x1b[A\x1b[A\x1b[A\x1b[A\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("选择聚焦") && s.contains("developer")
        })?;
        pty.send(b"\x1b[B\r")?;
        let a1_focus_screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            let d = detail_pane(s);
            d.contains("聚焦 developer") && d.contains(a1_msg)
        })?;
        let a1_focus = detail_pane(&a1_focus_screen);
        assert!(
            a1_focus.contains("epoch 1 · claude")
                && a1_focus.contains(&s1)
                && a1_focus.contains(&a1),
            "initial Focus detail pane must show A1/epoch 1/claude/S1/content:\n{a1_focus}"
        );

        // 3. Trigger real refused dispatch of READY T2 -> ROLE_BINDING_PENDING from decide.rs.
        // A1 is still held, so the passable join's three supervision turns do not exist yet. Waiting
        // for them here would time out on A1. The revision is read once and not retried on 409.
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let rev = snap["revision"].as_i64().ok_or("revision")?;
        let wake_dispatch = json!({
            "schema_version": "1.0",
            "command_id": "s6-011-02-wake-dispatch",
            "idempotency_key": "s6-011-02-wake-dispatch",
            "expected_revision": rev,
            "kind": "SendInput",
            "run_id": run,
            "payload": {"text": dispatch_mark, "target_role": "commander", "input_kind": "REPLY"}
        });
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&wake_dispatch),
        ))?;
        assert_eq!(status, 202, "wake dispatch: {reply}");
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'decision.rejected' \
                 AND json_extract(payload_json, '$.reason_code') = 'ROLE_BINDING_PENDING' \
                 AND json_extract(payload_json, '$.payload.kind') = 'dispatch' \
                 AND json_extract(payload_json, '$.payload.task_id') = '{t2}'"
            ),
            "1",
            Duration::from_secs(60),
        )?;
        assert_eq!(
            world.query(&format!("SELECT state FROM tasks WHERE task_id = '{t2}'"))?,
            "READY",
            "T2 must stay READY while developer rebind is pending"
        );

        // 4. Release A1 -> epoch 2 (codex, S2) takes effect and A2 runs and settles.
        std::fs::write(world.fakes().join(gate_a1), "go\n")?;
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a1}'"),
            "SETTLED",
            Duration::from_secs(60),
        )?;
        world.wait(
            &format!(
                "SELECT role_epoch FROM role_bindings WHERE run_id = '{run}' AND role = 'developer'"
            ),
            "2",
            Duration::from_secs(60),
        )?;
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a2}'"),
            "SETTLED",
            Duration::from_secs(90),
        )?;
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'public.message' \
                 AND json_extract(payload_json, '$.attempt_id') = '{a2}' \
                 AND json_extract(payload_json, '$.text') = '{a2_msg}'"
            ),
            "1",
            Duration::from_secs(30),
        )?;
        let s2 = world.query(&format!(
            "SELECT session_id FROM attempts WHERE attempt_id = '{a2}'"
        ))?;
        assert!(
            !s2.is_empty() && s2 != s1,
            "epoch 2 must have its own session S2"
        );

        // 5. Historical Focus MUST still show A1/epoch1/S1/A1 content (NEVER mixed with A2/epoch2).
        let hist_focus_screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            let d = detail_pane(s);
            d.contains("聚焦 developer") && d.contains("历史")
        })?;
        let hist_focus = detail_pane(&hist_focus_screen);
        assert!(
            hist_focus.contains("epoch 1 · claude")
                && hist_focus.contains(&a1)
                && hist_focus.contains(&s1)
                && hist_focus.contains(a1_msg),
            "historical Focus detail pane must stay on A1/epoch1/claude/S1:\n{hist_focus}"
        );
        assert!(
            !hist_focus.contains("epoch 2")
                && !hist_focus.contains("codex")
                && !hist_focus.contains(&a2)
                && !hist_focus.contains(&s2)
                && !hist_focus.contains(a2_msg),
            "historical Focus detail pane must not mix A2/epoch2/codex/S2 content:\n{hist_focus}"
        );

        // 6. Explicitly select current developer from Team -> Focus picker (commander, developer, security_reviewer) -> A2/epoch2.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\r")?;
        let team_after = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("团队 ·") && s.contains(&s2)
        })?;
        let dev_after = team_after
            .lines()
            .find(|l| l.contains("developer"))
            .ok_or("developer after rebind")?;
        assert!(
            dev_after.contains("codex")
                && dev_after.contains("epoch 2")
                && !team_after.contains("待换绑"),
            "developer card after checkpoint must be codex epoch 2 without pending:\n{dev_after}"
        );
        // team_at is still at row 2 (developer); Enter opens codex Focus picker; Down once selects developer.
        pty.send(b"\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("选择聚焦") && s.contains(&s2)
        })?;
        pty.send(b"\x1b[B\r")?;
        let cur_focus_screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            let d = detail_pane(s);
            d.contains("聚焦 developer") && d.contains("epoch 2") && d.contains(a2_msg)
        })?;
        let cur_focus = detail_pane(&cur_focus_screen);
        assert!(
            cur_focus.contains("epoch 2 · codex")
                && cur_focus.contains(&a2)
                && cur_focus.contains(&s2)
                && !cur_focus.contains("历史")
                && !cur_focus.contains("epoch 1")
                && !cur_focus.contains("claude")
                && !cur_focus.contains(a1_msg)
                && !cur_focus.contains(&a1),
            "current Focus detail pane must show A2/epoch2/codex/S2 without mixing A1:\n{cur_focus}"
        );

        // 7. Trigger T3 so A3 reuses session S2 (same role=developer, epoch=2, session_id=S2).
        // FLAKE-17: with the stall detector's turn held in flight, read the revision once. Waiting for every
        // supervisor trigger to go quiet blocks the run before this POST, and a blocked run cannot create t3;
        // waiting only for the three join turns leaves the detector's later STALLED turns to move the revision
        // between this GET and POST. The POST sends the revision read here and does not retry a 409; the held
        // turn is released only after the 202.
        if flake17_hold {
            std::fs::write(world.fakes().join("flake17-verify"), "go\n")?;
        }
        await_011_02_stalled_turn_held(&world, &run)?;
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let rev = snap["revision"].as_i64().ok_or("revision")?;
        let wake_t3 = json!({
            "schema_version": "1.0",
            "command_id": "s6-011-02-wake-t3",
            "idempotency_key": "s6-011-02-wake-t3",
            "expected_revision": rev,
            "kind": "SendInput",
            "run_id": run,
            "payload": {"text": plan_t3_mark, "target_role": "commander", "input_kind": "REPLY"}
        });
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&wake_t3),
        ))?;
        assert_eq!(status, 202, "wake t3: {reply}");
        std::fs::write(world.fakes().join("flake17-stalled"), "go\n")?;
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a3}'"),
            "SETTLED",
            Duration::from_secs(90),
        )?;
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'public.message' \
                 AND json_extract(payload_json, '$.attempt_id') = '{a3}' \
                 AND json_extract(payload_json, '$.text') = '{a3_msg}'"
            ),
            "1",
            Duration::from_secs(30),
        )?;
        let s2_a3 = world.query(&format!(
            "SELECT session_id FROM attempts WHERE attempt_id = '{a3}'"
        ))?;
        assert_eq!(s2_a3, s2, "A3 must reuse session S2");

        // A3's completion can allocate another commander turn. Wait until supervision is quiescent (every trigger
        // handled, no attempt in flight), then snapshot.
        await_011_02_supervision_settled(&world, &run)?;

        // Snapshot DB counts before session-filter navigation (zero POST/task/attempt writes).
        let counts = || -> R<(String, String, String)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query("SELECT count(*) FROM tasks")?,
                world.query("SELECT count(*) FROM attempts")?,
            ))
        };
        let counts_before = counts()?;

        // 8. Toggle Action::FocusSession (palette row 10: 10 Downs + Enter) -> reused session S2 across A2 & A3.
        pty.send(&[0x10])?;
        pty.send(b"\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\r")?;
        let sess_focus_screen = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            let d = detail_pane(s);
            d.contains("会话筛选") && d.contains(a2_msg) && d.contains(a3_msg)
        })?;
        let sess_focus = detail_pane(&sess_focus_screen);
        // Verify Attempt boundaries for both A2 and A3 in order, with each block carrying its attempt_id.
        let a2_boundary_mark = format!("边界 {a2}");
        let a3_boundary_mark = format!("边界 {a3}");
        assert!(
            sess_focus.contains("Attempt 边界")
                && sess_focus.contains(&a2_boundary_mark)
                && sess_focus.contains(&a3_boundary_mark),
            "reused session must show Attempt boundaries for A2 and A3:\n{sess_focus}"
        );
        let a2_boundary_pos = sess_focus
            .find(&a2_boundary_mark)
            .ok_or("A2 boundary pos")?;
        let a3_boundary_pos = sess_focus
            .find(&a3_boundary_mark)
            .ok_or("A3 boundary pos")?;
        let a2_msg_pos = sess_focus.find(a2_msg).ok_or("A2 msg pos")?;
        let a3_msg_pos = sess_focus.find(a3_msg).ok_or("A3 msg pos")?;
        assert!(
            a2_boundary_pos < a2_msg_pos
                && a2_msg_pos < a3_boundary_pos
                && a3_boundary_pos < a3_msg_pos,
            "Attempt boundaries and content must stay layered in order A2 < A3:\n{sess_focus}"
        );
        // Every `#<seq>` block row in the Focus detail pane is directly preceded by its own
        // `块 <attempt_id>` (M4T02S6-102): A2's message row by `块 {a2}`, A3's by `块 {a3}`, any
        // other Attempt row by one of the two, and `块 无` only above a handoff row.
        let detail_lines: Vec<&str> = sess_focus.lines().collect();
        let (mut block_rows, mut a2_msg_rows, mut a3_msg_rows) = (0usize, 0usize, 0usize);
        for (idx, line) in detail_lines.iter().enumerate() {
            let trimmed = line.trim();
            if !trimmed.starts_with('#') {
                continue;
            }
            block_rows += 1;
            let prev = idx
                .checked_sub(1)
                .and_then(|p| detail_lines.get(p))
                .map(|l| l.trim())
                .unwrap_or_default();
            let kind = trimmed.split_whitespace().nth(1).unwrap_or_default();
            let handoff = kind.starts_with("handoff.") || kind == "session.start";
            let expected: Vec<String> = if trimmed.contains(a2_msg) {
                a2_msg_rows += 1;
                vec![format!("块 {a2}")]
            } else if trimmed.contains(a3_msg) {
                a3_msg_rows += 1;
                vec![format!("块 {a3}")]
            } else if handoff {
                vec!["块 无".to_owned()]
            } else {
                vec![format!("块 {a2}"), format!("块 {a3}")]
            };
            assert!(
                expected.iter().any(|want| prev == want),
                "every block under session filter must sit under its own attempt_id; row '{trimmed}' had prev '{prev}', expected one of {expected:?}:\n{sess_focus}"
            );
        }
        assert!(
            block_rows >= 2 && a2_msg_rows == 1 && a3_msg_rows == 1,
            "session filter across Attempts must show one message row each for A2 and A3 (block_rows={block_rows}, a2={a2_msg_rows}, a3={a3_msg_rows}):\n{sess_focus}"
        );
        assert!(
            !sess_focus.contains(a1_msg) && !sess_focus.contains(&a1) && !sess_focus.contains(&s1),
            "S2 session filter must never mix A1/S1 content:\n{sess_focus}"
        );
        assert_eq!(counts()?, counts_before, "Focus navigation must not write");

        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

fn s4_start_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    key: &str,
    mode: &str,
) -> R<String> {
    let body = serde_json::json!({
        "schema_version": "1.0",
        "command_id": format!("cmd-{key}"),
        "idempotency_key": key,
        "expected_revision": 0,
        "kind": "StartRun",
        "run_id": null,
        "payload": {"goal": key, "mode": mode, "interactive": true}
    });
    let (status, accepted) =
        runtime.block_on(world::exchange(host, "POST", "/v1/commands", Some(&body)))?;
    assert_eq!(status, 202, "StartRun {key}: {accepted}");
    Ok(accepted["run_id"].as_str().ok_or("run_id")?.to_owned())
}

fn s4_run_command(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    key: &str,
    kind: &str,
    payload: serde_json::Value,
) -> R<serde_json::Value> {
    let (st, snap) = runtime.block_on(world::exchange(
        host,
        "GET",
        &format!("/v1/runs/{run}"),
        None,
    ))?;
    assert_eq!(st, 200, "getRun before {kind}: {snap}");
    let body = serde_json::json!({
        "schema_version": "1.0",
        "command_id": format!("cmd-{key}"),
        "idempotency_key": key,
        "expected_revision": snap["revision"],
        "kind": kind,
        "run_id": run,
        "payload": payload
    });
    let (status, reply) =
        runtime.block_on(world::exchange(host, "POST", "/v1/commands", Some(&body)))?;
    assert_eq!(status, 202, "{kind} {key}: {reply}");
    Ok(reply)
}

fn s4_approve_spec(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    key: &str,
    sha: &str,
) -> R {
    s4_run_command(
        runtime,
        host,
        run,
        key,
        "ApproveSpec",
        serde_json::json!({"spec_sha256": sha, "decision": "APPROVE_ONLY"}),
    )?;
    Ok(())
}

/// Approve revision 1 on a bootstrap run through the real ApproveSpec command, then start the
/// measured run already bound to revision 1 (zero SQL seeding, no no_spec block).
fn s4_approve_first_and_start_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    key: &str,
    mode: &str,
    sha: &str,
) -> R<String> {
    let first = s4_start_run(runtime, host, &format!("{key}-bootstrap"), mode)?;
    s4_approve_spec(runtime, host, &first, &format!("{key}-approve-r1"), sha)?;
    s4_start_run(runtime, host, key, mode)
}

fn s4_wait_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    limit: Duration,
    ready: impl FnMut(&serde_json::Value) -> bool,
) -> R<serde_json::Value> {
    s4_wait_run_checked(runtime, host, run, limit, &|| Ok(()), ready)
}

fn s4_wait_run_checked(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    limit: Duration,
    check: &impl Fn() -> R,
    mut ready: impl FnMut(&serde_json::Value) -> bool,
) -> R<serde_json::Value> {
    let end = std::time::Instant::now() + limit;
    let mut last = serde_json::Value::Null;
    while std::time::Instant::now() < end {
        check()?;
        let (status, snap) = runtime.block_on(world::exchange(
            host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        if status == 200 {
            if ready(&snap) {
                check()?;
                return Ok(snap);
            }
            last = snap;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(format!("timed out waiting for run {run}: {last}").into())
}

fn s4_write_spec_revision(world: &world::World, spec: &[world::Requirement]) -> R<String> {
    let mut markdown =
        "# 用户\nFixture\n# 范围\nFixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n"
            .to_owned();
    for r in spec {
        markdown.push_str(&format!("## {} {}\n", r.id, r.title));
        for c in &r.criteria {
            markdown.push_str(&format!(
                "### {}\ngiven: fixture\nwhen: checked\nthen: {}\ncheck: {}\n",
                c.id,
                c.body,
                c.check_id()
            ));
        }
    }
    let source = hoh_core::specindex::Source {
        path: "docs/spec/fixture.md".to_owned(),
        bytes: markdown.into_bytes(),
    };
    let index = hoh_core::specindex::generate_index(std::slice::from_ref(&source))?;
    std::fs::write(world.project().join(&source.path), &source.bytes)?;
    std::fs::write(world.project().join("docs/spec/index.json"), index.bytes())?;
    let mut checks = serde_json::Map::new();
    for c in spec.iter().flat_map(|r| &r.criteria) {
        let status = if c.passes { "PASS" } else { "FAIL" };
        let line = serde_json::json!({
            "schema_version": "1.0",
            "test_id": c.test_id,
            "name": format!("{}_world", c.test_id.to_lowercase().replace('-', "_")),
            "status": status
        });
        checks.insert(
            c.check_id(),
            serde_json::json!({
                "mode": "product",
                "artifacts": ["test-results.jsonl"],
                "timeout_seconds": 60,
                "argv": ["sh", "-c", format!("printf '%s\\n' '{line}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; test {status} = PASS")]
            }),
        );
    }
    let plan =
        serde_json::json!({"schema_version": "1.0", "plan_id": "m2t13-world", "checks": checks});
    std::fs::write(
        world.project().join("tests/check-plan.json"),
        format!("{}\n", serde_json::to_string_pretty(&plan)?),
    )?;
    world.git(&["add", "docs/spec", "tests/check-plan.json"])?;
    world.git(&["commit", "-q", "-m", "spec revision"])?;
    Ok(index.sha256().to_owned())
}

/// Extract the exact `H<n>` watermark token from the factual statusline.
fn s4_statusline_h(screen: &str) -> Option<i64> {
    screen.lines().find_map(|line| {
        line.split('│').find_map(|segment| {
            let tok = segment.trim();
            let digits = tok.strip_prefix('H')?;
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse().ok())
                .flatten()
        })
    })
}

/// AC-014-01 end-to-end (real producers + PTY): requirement-level `2/3 accepted` (vs 3/4 ACs and
/// out-of-scope RQ3), 5 done + 2 blocked tasks separate from Run-level `blocked_reason`, OPEN=2 /
/// REOPENED=1 / RESOLVED=1, Focus showing `resolved-Y` (never configured `requested-X`) and
/// `未知（qa/pi，...）` (never `0`/`$0`/`0%`), C2 reset to `0/3` with `budget.risk`, and spec r2
/// (+1/-1) with historical `2/3` preserved only in history.
#[test]
fn test_014_01_status_focus_candidate_spec_budget_facts() -> R {
    use serde_json::json;
    let world = world::World::named("m4t06-01401")?;
    let spec_r1 = vec![
        world::Requirement {
            id: "REQ-101".to_owned(),
            title: "需求一".to_owned(),
            criteria: vec![
                world::Criterion {
                    id: "AC-101-01".to_owned(),
                    body: "标准一".to_owned(),
                    test_id: "TEST-101-01".to_owned(),
                    passes: true,
                },
                world::Criterion {
                    id: "AC-101-02".to_owned(),
                    body: "标准二".to_owned(),
                    test_id: "TEST-101-02".to_owned(),
                    passes: true,
                },
            ],
        },
        world::Requirement {
            id: "REQ-102".to_owned(),
            title: "需求二".to_owned(),
            criteria: vec![world::Criterion {
                id: "AC-102-01".to_owned(),
                body: "标准三".to_owned(),
                test_id: "TEST-102-01".to_owned(),
                passes: true,
            }],
        },
        world::Requirement {
            id: "REQ-103".to_owned(),
            title: "需求三".to_owned(),
            criteria: vec![world::Criterion {
                id: "AC-103-01".to_owned(),
                body: "标准四".to_owned(),
                test_id: "TEST-103-01".to_owned(),
                passes: true,
            }],
        },
    ];
    let sha_r1 = world.commit_project(&spec_r1)?;
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "claude"),
            ("researcher", "pi"),
            ("reviewer", "claude"),
        ],
        "[team.qa]\nagent = \"pi\"\nmodel = \"requested-X\"\n\n[budget]\nmax_iterations = 7\n",
    )?;
    world.setting(&["pi_state_model"], json!("resolved-Y"))?;
    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix": "t1", "requirement_ids": ["REQ-101", "REQ-102"]},
            {"suffix": "t2", "depends_on": ["t1"], "requirement_ids": ["REQ-101", "REQ-102"]},
            {"suffix": "t3", "depends_on": ["t2"], "requirement_ids": ["REQ-101", "REQ-102"]},
            {"suffix": "t4", "depends_on": ["t3"], "requirement_ids": ["REQ-101", "REQ-102"]},
            {"suffix": "t5", "depends_on": ["t4"], "requirement_ids": ["REQ-101", "REQ-102"]},
            {"suffix": "blk1", "depends_on": ["t5"], "requirement_ids": ["REQ-101"]},
            {"suffix": "blk2", "depends_on": ["t5"], "requirement_ids": ["REQ-102"]},
        ]),
    )?;
    world.setting(
        &["commander", "more"],
        json!({
            "on": "TRIGGER_C6_FROZEN",
            "tasks": [{"suffix": "t6", "requirement_ids": ["REQ-101", "REQ-102"]}]
        }),
    )?;
    world.setting(
        &["developer", "tasks", "blk1"],
        json!({"status": "BLOCKED", "commit": false, "on_retry_complete": true}),
    )?;
    world.setting(
        &["developer", "tasks", "blk2"],
        json!({"status": "BLOCKED", "commit": false}),
    )?;
    // 6 verification rounds before C6: t1-round1 (repair) + t1-round2 (accepted) + t2..t5 (accepted) = 6/7 iterations -> budget.risk!
    world.setting(
        &["verifiers", "qa"],
        json!({
            "checks": ["check-ac-101-01", "check-ac-101-02", "check-ac-102-01"],
            "report": "PASS",
            "scope": ["AC-101-01", "AC-101-02", "AC-102-01"],
            "resolved_model": "resolved-Y",
            "result_usage": {"input": 10},
            "result_cost_usd": null,
            "turns": [
                {}, {}, {}, {}, {}, {},
                {"hold_gate": "release-c6-qa.gate"}
            ]
        }),
    )?;
    world.setting(
        &["verifiers", "reviewer"],
        json!({
            "report": "PASS",
            "scope": ["AC-101-01", "AC-101-02", "AC-102-01"],
            "turns": [
                {
                    "report": "FAIL",
                    "findings": [
                        {"id": "f-open-a", "severity": "low", "summary": "s4-open-a"},
                        {"id": "f-reopen-c", "severity": "high", "summary": "s4-reopen-c"},
                        {"id": "f-resolve-d", "severity": "high", "summary": "s4-resolve-d"}
                    ]
                },
                {
                    "report": "PASS",
                    "findings": [],
                    "confirmations": [
                        {"issue_id": "$ISSUE:s4-reopen-c", "state": "RESOLVED", "observed": "verified fixed"},
                        {"issue_id": "$ISSUE:s4-resolve-d", "state": "RESOLVED", "observed": "verified fixed"}
                    ]
                },
                {"report": "PASS", "findings": []},
                {"report": "PASS", "findings": []},
                {"report": "PASS", "findings": []},
                {
                    "report": "PASS",
                    "findings": [
                        {"id": "$ISSUE:s4-reopen-c", "severity": "low", "summary": "s4-open-b"}
                    ]
                },
                {"hold_gate": "release-c6-rev.gate"}
            ]
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let run = s4_approve_first_and_start_run(&runtime, &host, "s4-01401", "BUILD", &sha_r1)?;

        // Wait until 5 tasks ACCEPTED (C5 ACCEPTED, iterations=6/7 triggering budget.risk) and 2 BLOCKED.
        let snap1 = s4_wait_run(&runtime, &host, &run, Duration::from_secs(120), |s| {
            let p = &s["projection"]["progress"];
            let st = &s["projection"]["status"];
            p["requirements_accepted"].as_i64() == Some(2)
                && p["requirements_total"].as_i64() == Some(3)
                && p["issues_open"].as_i64() == Some(2)
                && p["issues_reopened"].as_i64() == Some(1)
                && st["blocked_tasks"].as_i64() == Some(2)
                && st["budget"]["risks"]
                    .as_array()
                    .is_some_and(|r| !r.is_empty())
        })?;
        assert_eq!(
            snap1["projection"]["status"]["blocked_tasks"].as_i64(),
            Some(2),
            "getRun must expose projection.status.blocked_tasks=2: {}",
            snap1["projection"]
        );
        assert!(
            snap1["projection"]["status"]["budget"]["risks"]
                .as_array()
                .is_some_and(|r| !r.is_empty()),
            "getRun must expose projection.status.budget.risks: {}",
            snap1["projection"]
        );
        let c5 = snap1["projection"]["progress"]["candidate_id"]
            .as_str()
            .ok_or("c5 candidate_id")?
            .to_owned();
        assert_eq!(
            snap1["projection"]["acceptance"]["accepted"].as_i64(),
            Some(3),
            "3 of 4 ACs passed while 2 of 3 requirements accepted"
        );
        assert_eq!(snap1["projection"]["acceptance"]["total"].as_i64(), Some(4));

        // C5 cannot advance until this test answers a blocked task's question.
        s4_await_quiescent(&world, &run, None, 6, false)?;
        // The Run's own reason is committed after its tasks' counts: waited for, then read with everything beside it at
        // one watermark, which the hold below keeps.
        world.wait(
            &format!(
                "SELECT count(*) FROM runs WHERE run_id = '{run}' AND coalesce(blocked_reason, '') <> ''"
            ),
            "1",
            Duration::from_secs(60),
        )?;
        let hold = S4Hold::capture(&world, &run)?;
        let (status, still) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        assert_eq!(status, 200, "{still}");
        let mut pty = Pty::new(32, 120)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        let screen1 = hold.screen_until(&pty, 32, 120, Duration::from_secs(20), |s| {
            s.contains("2/3 accepted") && s.contains("blocked=2 open=2 reopened=1")
        })?;
        assert!(
            !screen1.contains("3/4 accepted"),
            "statusline must show requirement 2/3, never AC 3/4:\n{screen1}"
        );
        assert!(
            !screen1.contains("blocked=3"),
            "Run-level blocked_reason must not be added to blocked task count:\n{screen1}"
        );

        let status1 = hold.status_page(&mut pty, 32, 120)?;
        for fact in [
            "requirements 2/3 accepted",
            "blocked 2",
            "open 2",
            "reopened 1",
        ] {
            assert!(
                status1.lines().any(|line| line.trim_end() == fact),
                "no line of its own for {fact}:\n{status1}"
            );
        }
        // The Run's own reason is a fact beside the count, on a line of its own: said, and not counted.
        let run_reason = world.query(&format!(
            "SELECT coalesce(blocked_reason, '') FROM runs WHERE run_id = '{run}'"
        ))?;
        assert!(!run_reason.is_empty(), "the run has a reason of its own");
        assert_eq!(
            still["projection"]["blocked_reason"], run_reason,
            "getRun names the run's own reason: {}",
            still["projection"]
        );
        assert_eq!(
            watermark_on(&screen1),
            still["watermark"].as_i64(),
            "the client's snapshot is that one:\n{screen1}"
        );
        assert!(
            status1
                .lines()
                .any(|line| line.trim() == format!("run_blocked {run_reason}")),
            "no line of its own for run_blocked {run_reason}:\n{status1}"
        );
        assert!(
            status1.contains("预算 风险 max_iterations 6/7"),
            "budget.risk missing on status page:\n{status1}"
        );
        assert!(
            status1.contains(&format!("历史 ACCEPTED {c5} (r1): 2/3 accepted")),
            "historical ACCEPTED missing:\n{status1}"
        );

        // Verify configured requested-X is kept only in team/config details, while Focus shows resolved-Y.
        let qa_team = snap1["projection"]["team"]
            .as_array()
            .and_then(|arr| arr.iter().find(|m| m["role"] == "qa"))
            .ok_or("qa team entry")?;
        assert_eq!(qa_team["model"], "requested-X");

        // Focus on qa (pi): must display resolved-Y (never requested-X) and explicit unknown for context & cost.
        let qa_focus = hold.focus_role(&mut pty, 32, 120, "qa")?;
        assert!(
            qa_focus.contains("resolved-Y"),
            "Focus must show resolved_model resolved-Y:\n{qa_focus}"
        );
        assert!(
            !qa_focus.contains("requested-X"),
            "Focus must never substitute configured requested-X:\n{qa_focus}"
        );
        // Each of the two fields says it is unknown, for which binding and why: the reason this scene's pi has (its usage
        // names no used tokens, its turns no cost), not just any.
        for want in [
            "上下文 未知（qa/pi，缺已用量）",
            "费用 未知（qa/pi，底座未提供费用）",
        ] {
            assert!(
                detail_rows(&qa_focus, 120).iter().any(|line| line == want),
                "Focus must show {want}:\n{qa_focus}"
            );
        }
        assert!(
            !qa_focus.contains("$0") && !qa_focus.contains("0%"),
            "Focus must never render $0 or 0% for unknown:\n{qa_focus}"
        );
        // Return to Workspace before triggering C6.
        pty.send(&[0x10])?;
        pty.send(b"\r")?;

        // Trigger C6 (FROZEN/VERIFYING, held before qa finishes) by continuing blk1 -> attempt-2 commits & freezes C6.
        let blk1_qid = snap1["projection"]["questions"]
            .as_array()
            .and_then(|arr| {
                arr.iter().find_map(|q| {
                    q["task_id"]
                        .as_str()
                        .filter(|t| t.ends_with("-blk1"))
                        .and_then(|_| q["question_id"].as_str())
                        .map(str::to_owned)
                })
            })
            .ok_or_else(|| {
                format!(
                    "missing blk1 question in {}",
                    snap1["projection"]["questions"]
                )
            })?;
        s4_run_command(
            &runtime,
            &host,
            &run,
            "s4-01401-c6",
            "AnswerQuestion",
            json!({"question_id": blk1_qid, "choice_id": "continue", "answer": "continue"}),
        )?;
        let snap2 = s4_wait_run(&runtime, &host, &run, Duration::from_secs(60), |s| {
            let p = &s["projection"]["progress"];
            p["candidate_id"].as_str().is_some_and(|cid| cid != c5)
                && p["requirements_accepted"].as_i64() == Some(0)
        })?;
        assert_eq!(snap2["projection"]["progress"]["requirements_total"], 3);
        let c6 = snap2["projection"]["progress"]["candidate_id"]
            .as_str()
            .ok_or("c6")?;
        let held_qa = format!("{c6}/round/1/task/qa");
        let held_reviewer = format!("{c6}/round/1/task/reviewer");
        s4_await_quiescent_tasks(&world, &run, &[&held_qa, &held_reviewer], 6, false)?;
        let hold = S4Hold::capture(&world, &run)?;
        hold.screen_until(&pty, 32, 120, Duration::from_secs(20), |s| {
            s.contains("0/3 accepted")
        })?;
        let status2 = hold.status_page(&mut pty, 32, 120)?;
        assert!(status2.contains("requirements 0/3 accepted"), "{status2}");
        assert!(
            status2.contains(&format!("历史 ACCEPTED {c5} (r1): 2/3 accepted")),
            "historical 2/3 must remain only in history after C6 freeze:\n{status2}"
        );

        // The answered retry has produced C6. Later retries after supersession must
        // block without committing, or their verifiers inherit C6's closed gates.
        world.setting(
            &["developer", "tasks", "blk1", "on_retry_complete"],
            json!(false),
        )?;
        let c6_seq = hold.run_seq;

        // Spec r2: add REQ-104, remove REQ-103 -> 3 requirements, +1/-1, 0/3 accepted.
        let spec_r2 = vec![
            spec_r1[0].clone(),
            spec_r1[1].clone(),
            world::Requirement {
                id: "REQ-104".to_owned(),
                title: "需求四".to_owned(),
                criteria: vec![world::Criterion {
                    id: "AC-104-01".to_owned(),
                    body: "标准五".to_owned(),
                    test_id: "TEST-104-01".to_owned(),
                    passes: true,
                }],
            },
        ];
        let sha_r2 = s4_write_spec_revision(&world, &spec_r2)?;
        let r2_head = world.git(&["rev-parse", "HEAD"])?;
        s4_run_command(
            &runtime,
            &host,
            &run,
            "s4-01401-propose-r2",
            "ProposeSpecChange",
            json!({"spec_sha256": sha_r2, "reason": "add REQ-104 remove REQ-103"}),
        )?;
        s4_approve_spec(&runtime, &host, &run, "s4-01401-approve-r2", &sha_r2)?;
        let snap3 = s4_wait_run(&runtime, &host, &run, Duration::from_secs(20), |s| {
            s["projection"]["progress"]["spec_revision"].as_i64() == Some(2)
        })?;
        assert_eq!(snap3["projection"]["progress"]["requirements_accepted"], 0);
        assert_eq!(snap3["projection"]["progress"]["requirements_total"], 3);
        assert_eq!(snap3["projection"]["progress"]["scope_added"], 1);
        assert_eq!(snap3["projection"]["progress"]["scope_removed"], 1);

        // FLAKE-23: superseding C6 reopens its sole source, blk1. If cancellation
        // wins the race with r2's spec review, readiness blocks blk1 until that
        // review passes; the run may park BLOCKED on blk2's unanswered question
        // meanwhile. The review's PASS alone releases blk1 and the run resumes
        // (READY-01: readiness releases a parked run's tasks, its pace takes it
        // back), so the test gives no input here. Both schedules must exercise
        // blk1's next attempt before the r2 UI hold.
        let retry = format!("{run}-blk1/attempt-3");
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'spec_review.reported' \
                 AND json_extract(payload_json, '$.spec_revision') = 2 \
                 AND json_extract(payload_json, '$.state') = 'CURRENT' \
                 AND json_extract(payload_json, '$.status') = 'PASS'"
            ),
            "1",
            Duration::from_secs(60),
        )?;
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{retry}'"),
            "SETTLED",
            Duration::from_secs(60),
        )?;
        let attempts = world.rows(&format!(
            "SELECT a.attempt_id, a.state, a.started_at, a.ended_at, t.state AS task_state \
             FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.task_id = '{run}-blk1' ORDER BY a.attempt_id"
        ))?;
        let events = world.rows(&format!(
            "SELECT seq, created_at, kind, payload_json FROM events WHERE run_id = '{run}' \
             AND seq > {c6_seq} AND (kind LIKE 'spec.%' OR kind LIKE 'spec_review.%' OR kind LIKE 'candidate.%' \
                 OR kind LIKE 'task.%' OR kind LIKE 'attempt.%' OR kind LIKE 'verification.%') \
             ORDER BY seq"
        ))?;
        eprintln!(
            "FLAKE23 r2 settled: c6={c6} c6_seq={c6_seq} attempts={} events={}",
            json!(attempts),
            json!(events)
        );
        assert_eq!(
            world.git(&["rev-parse", "HEAD"])?,
            r2_head,
            "r2 blk1 retry must block without committing on the unanswered question"
        );
        let rounds_after_c6 = format!(
            "SELECT count(*) FROM events WHERE run_id = '{run}' AND seq > {c6_seq} \
             AND kind = 'verification.round_opened'"
        );
        assert_eq!(
            world.query(&rounds_after_c6)?,
            "0",
            "r2 must not open another verification round on C6's closed gates"
        );

        // Spec cancellation and its supervision finish before the r2 UI assertions.
        // No question is answered after C6: blk1's attempt-3 ended without a
        // commit (asserted above) and blk2 still waits on its first question.
        s4_await_quiescent(&world, &run, None, 6, false)?;
        assert_eq!(world.query(&rounds_after_c6)?, "0");
        let hold = S4Hold::capture(&world, &run)?;
        let screen3 = hold.screen_until(&pty, 32, 120, Duration::from_secs(20), |s| {
            s.contains("0/3 accepted") && s.contains("r2 +1/-1")
        })?;
        assert!(screen3.contains("r2 +1/-1"), "{screen3}");
        let status3 = hold.status_page(&mut pty, 32, 120)?;
        assert!(status3.contains("requirements 0/3 accepted"), "{status3}");
        assert!(
            status3.contains("spec revision 2 added 1 removed 1"),
            "spec diff missing:\n{status3}"
        );
        assert!(
            status3.contains(&format!("历史 ACCEPTED {c5} (r1): 2/3 accepted")),
            "historical 2/3 must remain only under history after r2:\n{status3}"
        );

        // Release held verifiers before shutdown.
        let _ = std::fs::write(world.fakes().join("release-c6-qa.gate"), "go\n");
        let _ = std::fs::write(world.fakes().join("release-c6-rev.gate"), "go\n");
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}

/// One PTY byte stream and the terminal size in force at each offset (resize takes effect for
/// bytes written after `note_resize`). `seq_at` is `(byte_len, run max seq)` sampled while the
/// PTY was live, in time order, so a frame can be bounded by the run's committed max at its time.
struct S4Frames {
    sizes: Vec<(usize, u16, u16)>,
    bytes: Vec<u8>,
    seq_at: Vec<(usize, i64)>,
    /// A later deliberate reattach begins at its own held watermark; the original sessions use H1.
    caught_at: Option<(i64, i64)>,
}

impl S4Frames {
    fn begin(rows: u16, cols: u16) -> Self {
        Self {
            sizes: vec![(0, rows, cols)],
            bytes: Vec::new(),
            seq_at: Vec::new(),
            caught_at: None,
        }
    }

    fn note_resize(&mut self, pty: &Pty, rows: u16, cols: u16) -> R {
        let at = pty.output().len();
        pty.resize(rows, cols)?;
        self.sizes.push((at, rows, cols));
        Ok(())
    }

    /// Copy the bytes delivered so far. Call before the process is signalled so teardown is not
    /// part of the H1→H3 frame walk.
    fn freeze(&mut self, pty: &Pty) {
        self.bytes = pty.output();
    }

    fn caught_span(&self, h1: i64, h1_run_seq: i64) -> R<Vec<(usize, String)>> {
        let frames = s4_show_frames(&self.bytes, &self.sizes)?;
        let (caught_h, caught_seq) = self.caught_at.unwrap_or((h1, h1_run_seq));
        let span = s4_caught_span(&frames, caught_h, caught_seq)?;
        if self.caught_at.is_some() && span.is_empty() {
            return Err(format!(
                "reattach capture span empty: required H{caught_h} and Timeline #{caught_seq}; {} captured frames, {} bytes",
                frames.len(), self.bytes.len()
            ).into());
        }
        Ok(span)
    }
}

fn s4_size_at(sizes: &[(usize, u16, u16)], offset: usize) -> (u16, u16) {
    let mut cur = sizes[0];
    for span in sizes {
        if span.0 <= offset {
            cur = *span;
        } else {
            break;
        }
    }
    (cur.1, cur.2)
}

/// Every screen the PTY delivered, one per cursor-show that ends a ratatui frame.
/// The usize is the byte offset just past that cursor-show.
fn s4_show_frames(bytes: &[u8], sizes: &[(usize, u16, u16)]) -> R<Vec<(usize, String)>> {
    let mut frames = Vec::new();
    let mut from = 0usize;
    while let Some(at) = find(bytes, SHOW_CURSOR, from) {
        let end = at + SHOW_CURSOR.len();
        let (rows, cols) = s4_size_at(sizes, end.saturating_sub(1));
        frames.push((end, pty::snapshot(&bytes[..end], rows, cols)?));
        from = end;
    }
    Ok(frames)
}

/// `(byte_len, run max seq)` samples taken while one PTY session is live. The ceiling for a frame
/// whose cursor-show ends at `frame_end` is the first sample whose buffer already contained that
/// frame: the seq was read after the length, so it is at least the run's committed max once those
/// bytes existed, and it is not the max at the end of the whole test.
fn s4_seq_ceiling(samples: &[(usize, i64)], frame_end: usize) -> Option<i64> {
    samples
        .iter()
        .find(|(len, _)| *len >= frame_end)
        .map(|(_, seq)| *seq)
}

/// Live samples of this run's `max(seq)` paired with the PTY byte length. One warm sqlite
/// connection (the test's usual python reader, kept open) so the poll does not spawn a process
/// per sample. The child is killed on drop only when its pid and start ticks still match.
struct S4SeqWatch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    probe: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    samples: std::sync::Arc<std::sync::Mutex<Vec<(usize, i64)>>>,
    thread_err: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    child: Option<std::process::Child>,
    pid: u32,
    start_ticks: u64,
    join: Option<std::thread::JoinHandle<()>>,
    run: String,
}

fn s4_proc_start_ticks(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = text.rsplit_once(')')?.1;
    // Field 22 (starttime) is the 20th token after the comm field.
    rest.split_whitespace().nth(19)?.parse().ok()
}

impl S4SeqWatch {
    fn start(
        db: &std::path::Path,
        run: &str,
        probe: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> R<Self> {
        const SCRIPT: &str = r#"
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1], timeout=5)
conn.isolation_level = None
run = sys.argv[2]
out = sys.stdout
for line in sys.stdin:
    if line.strip() == "q":
        break
    row = conn.execute(
        "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = ?",
        (run,),
    ).fetchone()
    out.write(str(row[0]) + "\n")
    out.flush()
"#;
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg(SCRIPT)
            .arg(db)
            .arg(run)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let start_ticks = s4_proc_start_ticks(pid).ok_or("seq sampler start ticks")?;
        let mut stdin = child.stdin.take().ok_or("seq sampler stdin")?;
        let stdout = child.stdout.take().ok_or("seq sampler stdout")?;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let samples = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let thread_err = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stop_t = std::sync::Arc::clone(&stop);
        let samples_t = std::sync::Arc::clone(&samples);
        let err_t = std::sync::Arc::clone(&thread_err);
        let probe_t = std::sync::Arc::clone(&probe);
        let join = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let mut lines = std::io::BufReader::new(stdout);
            let mut line = String::new();
            while !stop_t.load(std::sync::atomic::Ordering::SeqCst) {
                let len = probe_t.load(std::sync::atomic::Ordering::Relaxed);
                if writeln!(stdin).is_err() || stdin.flush().is_err() {
                    if let Ok(mut slot) = err_t.lock() {
                        *slot = Some("seq sampler stdin closed".to_owned());
                    }
                    break;
                }
                line.clear();
                match lines.read_line(&mut line) {
                    Ok(0) => {
                        if let Ok(mut slot) = err_t.lock() {
                            *slot = Some("seq sampler stdout closed".to_owned());
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if let Ok(mut slot) = err_t.lock() {
                            *slot = Some(format!("seq sampler read: {e}"));
                        }
                        break;
                    }
                }
                match line.trim().parse::<i64>() {
                    Ok(seq) => {
                        if let Ok(mut guard) = samples_t.lock() {
                            guard.push((len, seq));
                        }
                    }
                    Err(_) => {
                        if let Ok(mut slot) = err_t.lock() {
                            *slot = Some(format!("seq sampler bad row {line:?}"));
                        }
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            let _ = writeln!(stdin, "q");
            let _ = stdin.flush();
        });
        Ok(Self {
            stop,
            probe,
            samples,
            thread_err,
            child: Some(child),
            pid,
            start_ticks,
            join: Some(join),
            run: run.to_owned(),
        })
    }

    /// Stop the poller and return its samples plus one last `(current len, max seq)` so every
    /// frozen frame has a ceiling. The last point is this session's end, not a later session's.
    fn finish(mut self, world: &world::World) -> R<Vec<(usize, i64)>> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let err = self.thread_err.lock().ok().and_then(|guard| guard.clone());
        let mut samples = self
            .samples
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        if samples.is_empty() {
            return Err(err
                .unwrap_or_else(|| "seq sampler recorded nothing".to_owned())
                .into());
        }
        let len = self.probe.load(std::sync::atomic::Ordering::Relaxed);
        let seq: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{}'",
                self.run
            ))?
            .parse()?;
        samples.push((len, seq));
        Ok(samples)
    }
}

impl Drop for S4SeqWatch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if let Some(mut child) = self.child.take() {
            if s4_proc_start_ticks(self.pid) == Some(self.start_ticks) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

/// Facts of one committed watermark, folded from event rows with `seq <= H` (never from getRun).
struct S4HFacts {
    candidate: String,
    accepted: i64,
    total: i64,
    blocked: i64,
    open: i64,
    reopened: i64,
    iterations: i64,
    run_seq: i64,
}

struct S4Event {
    seq: i64,
    run_id: String,
    kind: String,
    payload: serde_json::Value,
}

fn s4_load_events(world: &world::World) -> R<Vec<S4Event>> {
    let rows = world.rows(
        "SELECT seq AS seq, coalesce(run_id, '') AS run_id, kind AS kind, \
         payload_json AS payload_json FROM events ORDER BY seq",
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let payload = row["payload_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(serde_json::Value::Null);
        out.push(S4Event {
            seq: row["seq"].as_i64().ok_or("event seq")?,
            run_id: row["run_id"].as_str().unwrap_or("").to_owned(),
            kind: row["kind"].as_str().unwrap_or("").to_owned(),
            payload,
        });
    }
    Ok(out)
}

fn s4_payload_str<'a>(payload: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    payload[key].as_str().filter(|s| !s.is_empty())
}

/// Independent facts at `h` for `run`: latest `candidate.frozen` at `seq <= h`, acceptance only
/// after that candidate's `candidate.accepted`, issue states from `issue.opened` /
/// `issue.resolved` / `issue.reopened`, blocked tasks from `task.blocked` / the clearing kinds,
/// iterations from `iteration.completed`, and the timeline seq from the run's own max seq.
fn s4_facts_at(events: &[S4Event], h: i64, run: &str, total: i64) -> S4HFacts {
    use std::collections::{BTreeMap, BTreeSet};
    let mut candidate = "无".to_owned();
    let mut candidate_accepted = false;
    let mut issues: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut blocked: BTreeSet<String> = BTreeSet::new();
    let mut iterations = 0i64;
    let mut run_seq = 0i64;
    for ev in events.iter().filter(|ev| ev.seq <= h) {
        if ev.run_id == run {
            run_seq = ev.seq;
        } else {
            continue;
        }
        match ev.kind.as_str() {
            "candidate.frozen" => {
                if let Some(id) = s4_payload_str(&ev.payload, "candidate_id") {
                    candidate = id.to_owned();
                    candidate_accepted = false;
                }
            }
            "candidate.accepted" => {
                if s4_payload_str(&ev.payload, "candidate_id") == Some(candidate.as_str()) {
                    candidate_accepted = true;
                }
            }
            "candidate.stale" => {
                if s4_payload_str(&ev.payload, "candidate_id") == Some(candidate.as_str()) {
                    candidate_accepted = false;
                }
            }
            "issue.opened" => {
                if let Some(id) = s4_payload_str(&ev.payload, "issue_id") {
                    issues.insert(id.to_owned(), "OPEN");
                }
            }
            "issue.resolved" | "issue.consumed_by_rework" => {
                if let Some(id) = s4_payload_str(&ev.payload, "issue_id") {
                    issues.insert(id.to_owned(), "RESOLVED");
                }
            }
            "issue.reopened" => {
                if let Some(id) = s4_payload_str(&ev.payload, "issue_id") {
                    issues.insert(id.to_owned(), "REOPENED");
                }
            }
            "task.blocked" => {
                if let Some(id) = s4_payload_str(&ev.payload, "task_id") {
                    blocked.insert(id.to_owned());
                }
            }
            "task.unblocked" | "task.cancelled" | "task.accepted" | "task.implemented"
            | "task.superseded" | "task.replaced" => {
                if let Some(id) = s4_payload_str(&ev.payload, "task_id") {
                    blocked.remove(id);
                }
            }
            "iteration.completed" => iterations += 1,
            _ => {}
        }
    }
    let open = issues.values().filter(|s| **s == "OPEN").count() as i64;
    let reopened = issues.values().filter(|s| **s == "REOPENED").count() as i64;
    S4HFacts {
        accepted: if candidate_accepted { total } else { 0 },
        total,
        candidate,
        blocked: blocked.len() as i64,
        open,
        reopened,
        iterations,
        run_seq,
    }
}

struct S4Shown {
    h: Option<i64>,
    accepted: Option<(i64, i64)>,
    blocked: Option<i64>,
    open: Option<i64>,
    reopened: Option<i64>,
    candidates: Vec<String>,
    iterations: Vec<i64>,
    /// Status-line `phase/task` tokens (`无` when the line shows no task).
    phase_tasks: Vec<(String, String)>,
    /// Status page `phase ` / `task ` lines, when that page is up.
    page_phase: Option<String>,
    page_task: Option<String>,
    /// The status line says the ui index is rebuilding, so it is not showing a task phase.
    rebuilding: bool,
    timeline: Option<i64>,
    snapshot_h: Option<i64>,
    last_applied: Option<i64>,
}

fn s4_known_phase(name: &str) -> bool {
    matches!(
        name,
        "implement"
            | "repair"
            | "verify"
            | "review"
            | "plan"
            | "specify"
            | "readiness"
            | "CREATED"
            | "DISCOVERING"
            | "SPECIFYING"
            | "READY"
            | "RUNNING"
            | "VERIFYING"
            | "PAUSE_REQUESTED"
            | "PAUSED"
            | "WAITING_EXTERNAL"
            | "BLOCKED"
            | "CANCEL_REQUESTED"
            | "CANCELLED"
            | "INCOMPLETE"
            | "FAILED"
            | "COMPLETED"
            | "unknown"
    )
}

/// A phase as the TUI draws it: one of AC-016-04's seven statuses with its ASCII marker after it (ADR-041 decision
/// 80: the Run's state BLOCKED is `BLOCKED [#]`), any other phase as it is.
fn s4_drawn_phase(phase: &str) -> String {
    let marker = match phase {
        "PASS" => "[+]",
        "FAIL" => "[x]",
        "BLOCKED" => "[#]",
        "UNKNOWN" => "[?]",
        "STALE" => "[~]",
        "DEGRADED" => "[-]",
        "REOPENED" => "[!]",
        _ => return phase.to_owned(),
    };
    format!("{phase} {marker}")
}

/// `phase/task-id` from one status-line segment, the phase as drawn (a known phase, alone or with its status
/// marker). The task id itself contains slashes.
fn s4_phase_token(tok: &str) -> Option<(String, String)> {
    if tok.contains('│') || tok.contains("accepted") {
        return None;
    }
    let (phase, task) = tok.split_once('/')?;
    let word = phase.split(' ').next()?;
    if !s4_known_phase(word)
        || (phase != word && phase != s4_drawn_phase(word))
        || task.is_empty()
        || task.contains(' ')
    {
        return None;
    }
    Some((phase.to_owned(), task.to_owned()))
}

fn s4_parse_nm(text: &str) -> Option<(i64, i64)> {
    let (left, _) = text.split_once(" accepted")?;
    let (n, m) = left.split_once('/')?;
    if n.bytes().all(|b| b.is_ascii_digit()) && m.bytes().all(|b| b.is_ascii_digit()) {
        Some((n.parse().ok()?, m.parse().ok()?))
    } else {
        None
    }
}

fn s4_parse_i64_prefix(text: &str) -> Option<i64> {
    let digits: String = text
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn s4_note_same(slot: &mut Option<i64>, value: i64) -> bool {
    match slot {
        Some(prev) if *prev != value => false,
        Some(_) => true,
        None => {
            *slot = Some(value);
            true
        }
    }
}

fn s4_note_text(slot: &mut Option<String>, value: &str) -> bool {
    match slot {
        Some(prev) if prev != value => false,
        Some(_) => true,
        None => {
            *slot = Some(value.to_owned());
            true
        }
    }
}

/// Parse the single-H facts a frame actually displays. `Err` when two displayed values of one
/// fact disagree (they match no single H).
fn s4_shown(screen: &str) -> R<S4Shown> {
    let mut shown = S4Shown {
        h: s4_statusline_h(screen),
        accepted: None,
        blocked: None,
        open: None,
        reopened: None,
        candidates: Vec::new(),
        iterations: Vec::new(),
        phase_tasks: Vec::new(),
        page_phase: None,
        page_task: None,
        rebuilding: false,
        timeline: status_seq(screen),
        snapshot_h: None,
        last_applied: None,
    };
    let mut conflict = false;
    let mut seq_conflict = false;
    for line in screen.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("snapshot_h ") {
            let (h_txt, last_txt) = rest
                .split_once(" · last_applied_seq ")
                .ok_or_else(|| format!("snapshot line {trimmed:?}"))?;
            let h: i64 = h_txt.trim().parse()?;
            if !s4_note_same(&mut shown.snapshot_h, h) {
                conflict = true;
            }
            if last_txt.trim() != "无" {
                let last: i64 = last_txt.trim().parse()?;
                if !s4_note_same(&mut shown.last_applied, last) {
                    seq_conflict = true;
                }
            }
        }
        if let Some(rest) = trimmed.strip_prefix("phase ") {
            let phase = rest.trim();
            // One word, or a status with its marker (`BLOCKED [#]`), not a sentence.
            let drawn = phase
                .split(' ')
                .next()
                .is_some_and(|word| phase == s4_drawn_phase(word));
            if !phase.is_empty()
                && (!phase.contains(' ') || drawn)
                && !s4_note_text(&mut shown.page_phase, phase)
            {
                conflict = true;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("task ") {
            let task = rest.trim();
            if !task.is_empty() && !task.contains(' ') && !s4_note_text(&mut shown.page_task, task)
            {
                conflict = true;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("requirements ")
            && let Some((n, m)) = s4_parse_nm(rest)
            && shown.accepted.is_some()
            && shown.accepted != Some((n, m))
        {
            conflict = true;
        } else if let Some(rest) = trimmed.strip_prefix("requirements ")
            && let Some(pair) = s4_parse_nm(rest)
        {
            shown.accepted = Some(pair);
        }
        if let Some(rest) = trimmed.strip_prefix("blocked ")
            && !trimmed.contains('=')
            && let Some(n) = s4_parse_i64_prefix(rest)
            && !s4_note_same(&mut shown.blocked, n)
        {
            conflict = true;
        }
        if let Some(rest) = trimmed.strip_prefix("open ")
            && let Some(n) = s4_parse_i64_prefix(rest)
            && !s4_note_same(&mut shown.open, n)
        {
            conflict = true;
        }
        if let Some(rest) = trimmed.strip_prefix("reopened ")
            && let Some(n) = s4_parse_i64_prefix(rest)
            && !s4_note_same(&mut shown.reopened, n)
        {
            conflict = true;
        }
        if trimmed.starts_with("预算 上限 iterations used=")
            && let Some(n) = s4_parse_i64_prefix(
                trimmed
                    .split_once("used=")
                    .map(|(_, rest)| rest)
                    .unwrap_or(""),
            )
        {
            shown.iterations.push(n);
        }
        for seg in line.split('│') {
            let tok = seg.trim();
            if tok == "重建中" {
                shown.rebuilding = true;
            }
            if let Some(pair) = s4_phase_token(tok)
                && !shown.phase_tasks.contains(&pair)
            {
                shown.phase_tasks.push(pair);
            }
            if let Some((n, m)) = s4_parse_nm(tok) {
                if shown.accepted.is_some() && shown.accepted != Some((n, m)) {
                    conflict = true;
                } else {
                    shown.accepted = Some((n, m));
                }
            }
            if let Some(rest) = tok.strip_prefix("blocked=") {
                let Some((b_txt, rest)) = rest.split_once(" open=") else {
                    continue;
                };
                let Some((o_txt, r_txt)) = rest.split_once(" reopened=") else {
                    continue;
                };
                let (b, o, r): (i64, i64, i64) = (b_txt.parse()?, o_txt.parse()?, r_txt.parse()?);
                if !s4_note_same(&mut shown.blocked, b)
                    || !s4_note_same(&mut shown.open, o)
                    || !s4_note_same(&mut shown.reopened, r)
                {
                    conflict = true;
                }
            }
            if let Some(id) = tok.strip_prefix("candidate ") {
                let id = id.split_whitespace().next().unwrap_or("");
                if !id.is_empty() {
                    shown.candidates.push(id.to_owned());
                }
            }
            if let Some(rest) = tok.strip_prefix("budget ") {
                let rest = rest.strip_prefix("风险 ").unwrap_or(rest);
                if let Some(n_txt) = rest.strip_prefix("iterations ")
                    && let Some(n) = s4_parse_i64_prefix(n_txt)
                {
                    shown.iterations.push(n);
                }
            }
        }
    }
    if seq_conflict {
        return Err(format!(
            "frame last_applied_seq values disagree (independent of H):\n{screen}"
        )
        .into());
    }
    if conflict {
        return Err(format!("frame facts match no single H:\n{screen}").into());
    }
    if shown.phase_tasks.len() > 1 {
        return Err(format!(
            "frame phase/task tokens match no single H: {:?}\n{screen}",
            shown.phase_tasks
        )
        .into());
    }
    if shown.iterations.iter().any(|n| *n != shown.iterations[0]) {
        return Err(format!(
            "frame budget iterations match no single H: {:?}\n{screen}",
            shown.iterations
        )
        .into());
    }
    if shown.candidates.iter().any(|id| id != &shown.candidates[0]) {
        return Err(format!(
            "frame candidate ids match no single H: {:?}\n{screen}",
            shown.candidates
        )
        .into());
    }
    Ok(shown)
}

fn s4_frame_has_progress(shown: &S4Shown) -> bool {
    shown.h.is_some()
        || shown.accepted.is_some()
        || shown.blocked.is_some()
        || !shown.candidates.is_empty()
        || !shown.iterations.is_empty()
        || shown.snapshot_h.is_some()
}

/// Frames from the first one that shows the committed H1 pair (displayed H and this run's `#seq`
/// at that caught-up moment) through the last progress frame. `attach` paints the getRun snapshot
/// while `run.last` is still 0, before the SSE backlog moves the timeline; those leading frames
/// are outside the window. Later frames may show a `#seq` ahead of the snapshot H: that seq is
/// judged on its own, not as a fact of H.
fn s4_caught_span(frames: &[(usize, String)], h1: i64, h1_run_seq: i64) -> R<Vec<(usize, String)>> {
    let mut first = None;
    for (i, (_, frame)) in frames.iter().enumerate() {
        let shown = s4_shown(frame)?;
        if shown.h == Some(h1) && shown.timeline == Some(h1_run_seq) {
            first = Some(i);
            break;
        }
    }
    let Some(first) = first else {
        return Ok(Vec::new());
    };
    let mut last = first;
    for (i, (_, frame)) in frames.iter().enumerate().skip(first + 1) {
        if s4_frame_has_progress(&s4_shown(frame)?) {
            last = i;
        }
    }
    Ok(frames[first..=last].to_vec())
}

/// Phase and task the status line and status page must show for one H, from the ui index and
/// task rows at `seq <= H` (the same facts `ui_task` reads), not from getRun. The run state in
/// the fallback is the state committed at that H, not `runs.state` at judgement time.
struct S4PhaseExpect {
    line: String,
    page_phase: String,
    page_task: String,
    run_state: String,
    /// Last winner rows and the state event at this H, so a mismatch names the row the oracle used.
    trace: String,
}

struct S4TaskMeta {
    role: String,
    writer: bool,
    kind: String,
}

struct S4PhaseOracle {
    /// `(seq, state)` of each committed run-state event, in seq order.
    states: Vec<(i64, String)>,
    winners: Vec<(i64, String)>,
    tasks: std::collections::BTreeMap<String, S4TaskMeta>,
    reworks: Vec<(i64, String)>,
    reviews: Vec<(i64, String)>,
}

/// The run state a state-event commits, or `None` when the event does not move the run.
/// `transition_run` with no destination is an error: skipping it would leave an earlier state
/// in place and still match `runs.state` after a later move.
fn s4_state_move(kind: &str, payload: &serde_json::Value) -> R<Option<String>> {
    let text =
        |value: &serde_json::Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let moved = match kind {
        "run.created" => Some("CREATED".to_owned()),
        "run.transitioned" => text(&payload["to"]),
        "decision.applied" if payload["kind"].as_str() == Some("transition_run") => {
            let to = text(&payload["run"]["to"]).or_else(|| text(&payload["payload"]["to_state"]));
            let Some(to) = to else {
                return Err("decision.applied transition_run has no run.to".into());
            };
            Some(to)
        }
        "run.blocked" => Some("BLOCKED".to_owned()),
        "run.resumed" => text(&payload["to"]),
        "run.paused" => Some("PAUSED".to_owned()),
        "run.pause_requested" => Some("PAUSE_REQUESTED".to_owned()),
        "run.cancel_requested" => Some("CANCEL_REQUESTED".to_owned()),
        "run.cancelled" => Some("CANCELLED".to_owned()),
        "run.waiting" => Some("WAITING_EXTERNAL".to_owned()),
        "run.incomplete" => Some("INCOMPLETE".to_owned()),
        "run.result" => text(&payload["state"]),
        _ => None,
    };
    Ok(moved)
}

fn s4_review_valid(payload: &serde_json::Value) -> bool {
    payload["review_id"].as_str().is_some()
        && payload["spec_revision"].as_i64().is_some()
        && payload["spec_sha256"].as_str().is_some()
        && payload["git_commit"].as_str().is_some()
        && s4_payload_str(payload, "task_id").is_some()
}

fn s4_phase_oracle(world: &world::World, events: &[S4Event], run: &str) -> R<S4PhaseOracle> {
    let generation = world.query(
        "SELECT coalesce(generation, '') FROM ui_index_generations \
         WHERE active=1 AND index_ready=1 AND access_version=5",
    )?;
    if generation.is_empty() {
        return Err("no ready ui index generation".into());
    }
    let generation: i64 = generation.parse()?;
    let winner_rows = world.rows(&format!(
        "SELECT seq AS seq, coalesce(task_id, '') AS task_id FROM ui_run_winner_facts \
         WHERE generation = {generation} AND run_id = '{run}' ORDER BY seq"
    ))?;
    let mut winners = Vec::with_capacity(winner_rows.len());
    for row in winner_rows {
        winners.push((
            row["seq"].as_i64().ok_or("winner seq")?,
            row["task_id"].as_str().unwrap_or("").to_owned(),
        ));
    }
    let task_rows = world.rows(&format!(
        "SELECT task_id AS task_id, role AS role, writer AS writer, kind AS kind \
         FROM tasks WHERE run_id = '{run}'"
    ))?;
    let mut tasks = std::collections::BTreeMap::new();
    for row in task_rows {
        let id = row["task_id"].as_str().unwrap_or("").to_owned();
        if id.is_empty() {
            continue;
        }
        tasks.insert(
            id,
            S4TaskMeta {
                role: row["role"].as_str().unwrap_or("").to_owned(),
                writer: row["writer"].as_i64() == Some(1),
                kind: row["kind"].as_str().unwrap_or("").to_owned(),
            },
        );
    }
    let db_state = world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?;
    if db_state.is_empty() {
        return Err("run state missing".into());
    }
    let mut reworks = Vec::new();
    let mut reviews = Vec::new();
    let mut states = Vec::new();
    for ev in events.iter().filter(|ev| ev.run_id == run) {
        match ev.kind.as_str() {
            "task.rework" => {
                if let Some(id) = s4_payload_str(&ev.payload, "task_id") {
                    reworks.push((ev.seq, id.to_owned()));
                }
            }
            "spec_review.opened" if s4_review_valid(&ev.payload) => {
                if let Some(id) = s4_payload_str(&ev.payload, "task_id") {
                    reviews.push((ev.seq, id.to_owned()));
                }
            }
            _ => {}
        }
        if let Some(state) = s4_state_move(&ev.kind, &ev.payload)? {
            states.push((ev.seq, state));
        }
    }
    let folded = states
        .last()
        .map(|(_, state)| state.as_str())
        .unwrap_or("CREATED");
    if folded != db_state {
        return Err(
            format!("run state folded from events is {folded}, runs.state is {db_state}").into(),
        );
    }
    Ok(S4PhaseOracle {
        states,
        winners,
        tasks,
        reworks,
        reviews,
    })
}

impl S4PhaseOracle {
    fn at(&self, h: i64) -> R<S4PhaseExpect> {
        let mut task_id = String::new();
        for (seq, id) in &self.winners {
            if *seq <= h {
                task_id = id.clone();
            } else {
                break;
            }
        }
        let (run_state, state_at) = self.state_at(h);
        let trace = self.trace_at(h, &task_id, &state_at);
        if task_id.is_empty() {
            return Ok(S4PhaseExpect {
                line: format!("{}/无", s4_drawn_phase(&run_state)),
                page_phase: s4_drawn_phase(&run_state),
                page_task: "unknown".to_owned(),
                run_state,
                trace,
            });
        }
        let meta = self
            .tasks
            .get(&task_id)
            .ok_or_else(|| format!("winner {task_id} has no task row"))?;
        let phase = if self
            .reviews
            .iter()
            .any(|(seq, id)| *seq <= h && id == &task_id)
        {
            "readiness".to_owned()
        } else {
            let rework = self
                .reworks
                .iter()
                .any(|(seq, id)| *seq <= h && id == &task_id);
            hoh_core::skills::phase(
                &meta.role,
                &meta.kind,
                meta.writer,
                meta.role == "commander",
                rework,
            )
            .unwrap_or(run_state.as_str())
            .to_owned()
        };
        Ok(S4PhaseExpect {
            line: format!("{}/{task_id}", s4_drawn_phase(&phase)),
            page_phase: s4_drawn_phase(&phase),
            page_task: task_id,
            run_state,
            trace,
        })
    }

    /// Run state committed at `h`: the last state event with `seq <= h`. A run is born CREATED.
    fn state_at(&self, h: i64) -> (String, i64) {
        let mut state = "CREATED".to_owned();
        let mut at = 0i64;
        for (seq, name) in &self.states {
            if *seq <= h {
                state = name.clone();
                at = *seq;
            } else {
                break;
            }
        }
        (state, at)
    }

    fn trace_at(&self, h: i64, task_id: &str, state_at: &i64) -> String {
        let near: Vec<String> = self
            .winners
            .iter()
            .filter(|(seq, _)| *seq <= h)
            .rev()
            .take(4)
            .map(|(seq, id)| format!("{seq}:{}", if id.is_empty() { "NULL" } else { id }))
            .collect();
        let (run_state, _) = self.state_at(h);
        format!(
            "run_state={run_state}@{state_at} winner={} rows={} tail={}",
            if task_id.is_empty() { "NULL" } else { task_id },
            self.winners.len(),
            near.join(",")
        )
    }
}

/// Status-page overflow and menu layers can replace the timeline row. Workspace frames have none
/// of these markers, so a missing `#seq` there still fails.
fn s4_layer_covers_timeline(screen: &str) -> bool {
    const MARKERS: &[&str] = &[
        "snapshot_h ",
        "历史 ACCEPTED",
        "预算 上限",
        "费用 ",
        "缺项 ",
        "活动 ",
        "statusline ",
        "命令面板",
        "选择聚焦",
        "未聚焦",
        "状态行未显示项",
    ];
    MARKERS.iter().any(|marker| screen.contains(marker))
}

fn s4_judge_frame(index: usize, screen: &str, facts: &S4HFacts, phase: &S4PhaseExpect) -> R {
    let shown = s4_shown(screen)?;
    let Some(h) = shown.h else {
        return Err(format!("frame {index} has no readable H:\n{screen}").into());
    };
    let fail = |fact: &str, displayed: String| {
        format!(
            "frame {index} H{h} fact {fact}: displayed {displayed} != committed rows at seq<={h} \
             (candidate {} accepted {}/{} blocked {} open {} reopened {} iterations {})\n{screen}",
            facts.candidate,
            facts.accepted,
            facts.total,
            facts.blocked,
            facts.open,
            facts.reopened,
            facts.iterations
        )
    };
    let Some((n, m)) = shown.accepted else {
        return Err(fail("acceptance", "missing".to_owned()).into());
    };
    if n != facts.accepted || m != facts.total {
        return Err(fail("acceptance", format!("{n}/{m}")).into());
    }
    let (Some(blocked), Some(open), Some(reopened)) = (shown.blocked, shown.open, shown.reopened)
    else {
        return Err(fail("blocked/open/reopened", "missing".to_owned()).into());
    };
    if blocked != facts.blocked || open != facts.open || reopened != facts.reopened {
        return Err(fail(
            "blocked/open/reopened",
            format!("blocked={blocked} open={open} reopened={reopened}"),
        )
        .into());
    }
    if let Some(id) = shown.candidates.first()
        && id != &facts.candidate
    {
        return Err(fail("candidate", id.clone()).into());
    }
    if let Some(used) = shown.iterations.first()
        && *used != facts.iterations
    {
        return Err(fail("budget iterations", used.to_string()).into());
    }
    if shown.rebuilding {
        if !shown.phase_tasks.is_empty() {
            return Err(fail("phase/task", format!("重建中 and {:?}", shown.phase_tasks)).into());
        }
        if let Some(page_phase) = &shown.page_phase
            && page_phase != &s4_drawn_phase(&phase.run_state)
        {
            return Err(fail("phase/task", format!("phase {page_phase}")).into());
        }
        if let Some(page_task) = &shown.page_task
            && page_task != "unknown"
        {
            return Err(fail("phase/task", format!("task {page_task}")).into());
        }
    } else {
        let Some((got_phase, got_task)) = shown.phase_tasks.first() else {
            return Err(fail("phase/task", "missing".to_owned()).into());
        };
        let got = format!("{got_phase}/{got_task}");
        if got != phase.line {
            return Err(fail(
                "phase/task",
                format!("{got} expected {} ({})", phase.line, phase.trace),
            )
            .into());
        }
        if let Some(page_phase) = &shown.page_phase
            && page_phase != &phase.page_phase
        {
            return Err(fail("phase/task", format!("phase {page_phase}")).into());
        }
        if let Some(page_task) = &shown.page_task
            && page_task != &phase.page_task
        {
            return Err(fail("phase/task", format!("task {page_task}")).into());
        }
    }
    if let Some(snapshot_h) = shown.snapshot_h
        && snapshot_h != h
    {
        return Err(fail("snapshot_h", snapshot_h.to_string()).into());
    }
    Ok(())
}

/// Timeline `#seq` and the status page's `last_applied_seq` are not facts of H. Each must be
/// monotonic non-decreasing inside one PTY session, never above the run's committed max seq once
/// this frame's bytes existed, and never drawn with the H label.
fn s4_judge_applied_seq(
    index: usize,
    kind: &str,
    value: i64,
    ceiling: i64,
    track: &mut Option<i64>,
    screen: &str,
) -> R {
    if let Some(prev) = *track
        && value < prev
    {
        return Err(format!(
            "frame {index} {kind} #{value} decreased from #{prev} (independent of H)\n{screen}"
        )
        .into());
    }
    if value > ceiling {
        return Err(format!(
            "frame {index} {kind} #{value} is above the run's committed max seq {ceiling} at this frame\n{screen}"
        )
        .into());
    }
    *track = Some(value);
    Ok(())
}

fn s4_seq_labelled_as_h(screen: &str) -> Option<&'static str> {
    for line in screen.lines() {
        if let Some(rest) = line.split("事件 ").nth(1)
            && let Some(after) = rest.split(" · ").nth(1)
        {
            let tok = after.trim_start();
            if tok.starts_with('H') && tok.chars().nth(1).is_some_and(|c| c.is_ascii_digit()) {
                return Some("timeline seq");
            }
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("snapshot_h ")
            && let Some((_, after)) = rest.split_once(" · ")
        {
            let after = after.trim_start();
            if after.starts_with('H') && after.chars().nth(1).is_some_and(|c| c.is_ascii_digit()) {
                return Some("last_applied_seq");
            }
        }
    }
    None
}

/// Judge every progress frame from the first H1 frame through the last H3 frame.
fn s4_judge_single_h(
    world: &world::World,
    run: &str,
    streams: &[S4Frames],
    h1: i64,
    h3: i64,
    h1_facts: &S4HFacts,
) -> R {
    let events = s4_load_events(world)?;
    let total: i64 = world
        .query(&format!(
            "SELECT count(*) FROM requirements r JOIN runs u ON u.spec_id = r.spec_id \
             WHERE u.run_id = '{run}'"
        ))?
        .parse()?;
    let at_h1 = s4_facts_at(&events, h1, run, total);
    if at_h1.candidate != h1_facts.candidate
        || at_h1.accepted != h1_facts.accepted
        || at_h1.total != h1_facts.total
        || at_h1.blocked != h1_facts.blocked
        || at_h1.open != h1_facts.open
        || at_h1.reopened != h1_facts.reopened
        || at_h1.iterations != h1_facts.iterations
        || at_h1.run_seq != h1_facts.run_seq
    {
        return Err(format!(
            "H1 oracle diverges from committed H1 facts: candidate {} vs {} accepted {}/{} vs {}/{} \
             blocked {} vs {} open {} vs {} reopened {} vs {} iterations {} vs {} timeline #{} vs #{}",
            at_h1.candidate,
            h1_facts.candidate,
            at_h1.accepted,
            at_h1.total,
            h1_facts.accepted,
            h1_facts.total,
            at_h1.blocked,
            h1_facts.blocked,
            at_h1.open,
            h1_facts.open,
            at_h1.reopened,
            h1_facts.reopened,
            at_h1.iterations,
            h1_facts.iterations,
            at_h1.run_seq,
            h1_facts.run_seq
        )
        .into());
    }
    let phase_oracle = s4_phase_oracle(world, &events, run)?;
    let mut saw_h1 = false;
    let mut saw_h3 = false;
    let mut saw_pending_candidate = false;
    let mut saw_pending_reopen = false;
    let mut judged = 0usize;
    let mut any_span = false;
    for stream in streams {
        // A session frozen while `run.last` is still replaying has no caught-up frame. Those
        // leading frames stay outside the window. pty1 and pty3 wait until the pair is on screen,
        // so the combined span still starts at H1 and runs through the pending H2/H3 frames.
        // Applied seq is monotonic inside one session. Each deliberate H2/H3 reattach has its own
        // held (H, run seq) boundary; no frame from the preceding H1 -> H3 session is discarded.
        let span = stream.caught_span(h1, at_h1.run_seq)?;
        if span.is_empty() {
            continue;
        }
        any_span = true;
        let mut timeline_track = None;
        let mut last_track = None;
        for (end, screen) in &span {
            let shown = s4_shown(screen)?;
            let Some(h) = shown.h else {
                return Err(format!("frame {judged} has no readable H:\n{screen}").into());
            };
            if !saw_h1 {
                if h != h1 {
                    return Err(
                        format!("first progress frame H{h} is not H1={h1}:\n{screen}").into(),
                    );
                }
                saw_h1 = true;
            }
            let facts = s4_facts_at(&events, h, run, total);
            let phase = phase_oracle.at(h)?;
            s4_judge_frame(judged, screen, &facts, &phase)?;
            if let Some(kind) = s4_seq_labelled_as_h(screen) {
                return Err(format!("frame {judged} {kind} is labelled as H\n{screen}").into());
            }
            let ceiling = s4_seq_ceiling(&stream.seq_at, *end).ok_or_else(|| {
                format!("frame {judged} has no committed-seq sample at byte {end}")
            })?;
            if let Some(timeline) = shown.timeline {
                s4_judge_applied_seq(
                    judged,
                    "timeline seq",
                    timeline,
                    ceiling,
                    &mut timeline_track,
                    screen,
                )?;
            } else if shown.snapshot_h.is_none() && !s4_layer_covers_timeline(screen) {
                return Err(format!(
                    "frame {judged} timeline seq missing on a workspace frame\n{screen}"
                )
                .into());
            }
            if let Some(last) = shown.last_applied {
                s4_judge_applied_seq(
                    judged,
                    "last_applied_seq",
                    last,
                    ceiling,
                    &mut last_track,
                    screen,
                )?;
            }
            if h == h3 || shown.snapshot_h == Some(h3) {
                saw_h3 = true;
            }
            if facts.candidate != h1_facts.candidate && facts.accepted == 0 && facts.reopened == 0 {
                saw_pending_candidate = true;
            }
            if facts.candidate != h1_facts.candidate && facts.accepted == 0 && facts.reopened > 0 {
                saw_pending_reopen = true;
            }
            judged += 1;
        }
    }
    if !any_span {
        return Err(format!(
            "no PTY session showed the caught-up H1 frame (H{h1} and timeline #{})",
            at_h1.run_seq
        )
        .into());
    }
    if !saw_h3 {
        return Err(format!("no frame displayed H3={h3}").into());
    }
    if !saw_pending_candidate {
        return Err(
            "no frame was rendered while the candidate update was pending \
             (new candidate, accepted 0, reopened 0)"
                .into(),
        );
    }
    if !saw_pending_reopen {
        return Err("no frame was rendered while the Issue reopen was pending \
             (new candidate, accepted 0, reopened > 0)"
            .into());
    }
    if judged < 2 {
        return Err(format!("expected every frame from H1 to H3, judged {judged}").into());
    }
    Ok(())
}

/// F6-100: require the client that stayed attached to refresh, before a reattach can hide a
/// frozen snapshot. Derive both the last refresh-triggering event and the settled facts from DB
/// rows, never from getRun or the client's event predicate. Timeline-only bookkeeping (including
/// supervisor.horizon and input.applied) is not a request for another snapshot (AC-014-03).
fn s4_wait_live_snapshot(hold: &S4Hold<'_>, pty: &Pty, label: &str) -> R {
    hold.check()?;
    let events = s4_load_events(hold.world)?;
    let refresh = events
        .iter()
        .rev()
        .find(|event| {
            event.run_id == hold.run
                && event.seq <= hold.max_seq
                && ([
                    "question.",
                    "run.",
                    "team.",
                    "candidate.",
                    "issue.",
                    "spec.",
                    "budget.",
                ]
                .iter()
                .any(|prefix| event.kind.starts_with(prefix))
                    || matches!(
                        event.kind.as_str(),
                        "attempt.created"
                            | "attempt.moved"
                            | "attempt.ended"
                            | "attempt.provider_reset"
                            | "public.tool_started"
                            | "public.tool_completed"
                            | "public.activity"
                            | "public.usage"
                            | "schedule.round"
                            | "task.moved"
                            | "task.retry_scheduled"
                    )
                    || (event.kind == "public.message" && event.payload["attempt_id"].is_string()))
        })
        .ok_or("held run has no refresh-triggering event")?;
    let total: i64 = hold.world.query(&format!(
        "SELECT count(*) FROM requirements r JOIN runs u ON u.spec_id = r.spec_id WHERE u.run_id = '{}'", hold.run
    ))?.parse()?;
    let facts = s4_facts_at(&events, hold.max_seq, &hold.run, total);
    let phase = s4_phase_oracle(hold.world, &events, &hold.run)?.at(hold.max_seq)?;
    let screen = hold.screen_until(pty, 32, 180, WAIT, |screen| {
        s4_statusline_h(screen).is_some_and(|h| h >= refresh.seq && h <= hold.max_seq)
            && status_seq(screen) == Some(hold.run_seq)
    }).map_err(|error| format!(
        "live {label} did not converge to settled H{} facts with H >= last refresh #{} {} (run_id={}): {error}",
        hold.max_seq, refresh.seq, refresh.kind, hold.run
    ))?;
    // Once the required refresh is displayed, wrong facts fail the same frame judge immediately;
    // they are not a wait predicate that could hide a bad frame until a later good one.
    s4_judge_frame(0, &screen, &facts, &phase)?;
    let shown = s4_shown(&screen)?;
    assert_eq!(
        shown.candidates.first(),
        Some(&facts.candidate),
        "live {label}: {screen}"
    );
    assert_eq!(
        shown.iterations.first(),
        Some(&facts.iterations),
        "live {label}: {screen}"
    );
    assert!(
        !shown.rebuilding,
        "live {label} has not displayed its phase/task: {screen}"
    );
    eprintln!(
        "S4 live {label}: H{:?} >= last refresh #{} {}; settled H{}; Timeline #{}; candidate {} accepted {}/{} blocked {} open {} reopened {} iterations {} phase {}",
        s4_statusline_h(&screen),
        refresh.seq,
        refresh.kind,
        hold.max_seq,
        hold.run_seq,
        facts.candidate,
        facts.accepted,
        facts.total,
        facts.blocked,
        facts.open,
        facts.reopened,
        facts.iterations,
        phase.line
    );
    Ok(())
}

fn s4_wait_h_at_least(hold: &S4Hold<'_>, pty: &Pty, rows: u16, cols: u16, min_h: i64) -> R<i64> {
    let screen = hold.screen_until(pty, rows, cols, Duration::from_secs(60), |s| {
        s4_statusline_h(s).is_some_and(|h| h >= min_h)
    })?;
    s4_statusline_h(&screen)
        .ok_or_else(|| format!("H disappeared at min {min_h}:\n{screen}").into())
}

/// Poll `sql` until `pred` holds. The displayed facts are not the predicate: a stale render must
/// fail the frame judge, not this wait.
fn s4_wait_query(
    world: &world::World,
    sql: &str,
    pred: impl Fn(&str) -> bool,
    what: &str,
) -> R<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        let got = world.query(sql)?;
        if pred(&got) {
            return Ok(got);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("{what}: still {got:?}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// F6-101: an explicit reattach boundary is an obligation, including empty/truncated captures.
#[test]
fn test_014_03_reattach_requires_capture_span() -> R {
    let mut missed = Vec::new();
    for bytes in [Vec::new(), SHOW_CURSOR.to_vec()] {
        let mut stream = S4Frames::begin(32, 180);
        stream.bytes = bytes;
        stream.caught_at = Some((77, 55));
        match stream.caught_span(20, 10) {
            Ok(span) => missed.push(format!(
                "{} captured bytes silently yielded {} frames",
                stream.bytes.len(),
                span.len()
            )),
            Err(error) => {
                let error = error.to_string();
                assert!(
                    error.contains("reattach capture span empty")
                        && error.contains("H77")
                        && error.contains("#55"),
                    "{error}"
                );
            }
        }
    }
    assert!(
        missed.is_empty(),
        "explicit caught_at was skipped: {missed:?}"
    );
    // Original sessions frozen before catching up may still have no span.
    assert!(S4Frames::begin(32, 180).caught_span(20, 10)?.is_empty());
    Ok(())
}

/// F6-102: another run's real StartRun must invalidate a hold on the global snapshot H.
#[test]
fn test_014_03_hold_names_global_event() -> R {
    s4_statusline_scenario(S4HoldProbe::OtherRun)
}

/// A real producer deliberately released before the H1 interactions must be named immediately,
/// even when a screen predicate could still match an old frame. No fake source splice or DB write.
#[test]
fn test_014_03_hold_names_early_developer_release() -> R {
    s4_statusline_scenario(S4HoldProbe::Developer)
}

/// AC-014-03 end-to-end (real producers + PTY): three statusline levels (`minimal`, `standard`,
/// `custom`), 80/120/180×32 wrapping & status-page overflow, atomic `.hoh/config.toml` persistence
/// across reopen, Focus-only fields (`agent`/`model`/`context`) isolation, identifiable single
/// `getRun` H1/H2/H3 frames under real concurrent candidate update + Issue reopen with independent
/// Timeline `last_applied_seq`, and invalid `statusline_fields` refusal keeping old config.
/// DC-T06S4-SINGLEH (corrected): every PTY frame from the caught-up H1 frame through H3 is judged.
/// Status line and progress (candidate, n/m, blocked/open/reopened, budget iterations, phase/task,
/// snapshot_h) come from that frame's own H. Timeline `#seq` and the status page's
/// `last_applied_seq` are separate: monotonic inside the session, never above the run's committed
/// max seq at that frame, never labelled as H. No wait-for-text sample is that proof.
#[test]
fn test_014_03_statusline_levels_narrow_wrap_persist_single_h_and_invalid_refusal() -> R {
    s4_statusline_scenario(S4HoldProbe::None)
}

/// FLAKE-32: a held verifier's first native frame (the scripted claude's `system/init`, a
/// `public.diagnostic`) is committed by its public drain after the attempt is RUNNING. The product's
/// own drain hook holds both verifiers' drains across the candidate hold boundary: S4Hold must refuse
/// the unwritten start facts. Without that guard the released drain breaks the admitted hold with the
/// very error CI reported. No sleep, no fabricated event, no product switch.
#[test]
fn test_014_03_hold_refuses_unwritten_verifier_start_facts() -> R {
    s4_statusline_scenario(S4HoldProbe::VerifierStartFacts)
}

enum S4HoldProbe {
    None,
    Developer,
    OtherRun,
    VerifierStartFacts,
}

/// FLAKE-32: once armed, hold the public drain of every verifier-round attempt started after that,
/// before it receives anything, until the test releases it. The deadline only bounds the test.
#[derive(Debug, Default)]
struct S4HeldDrains {
    state: std::sync::Mutex<S4HeldDrainState>,
    changed: std::sync::Condvar,
}

#[derive(Debug, Default)]
struct S4HeldDrainState {
    armed: bool,
    held: Vec<(String, std::sync::Arc<tokio::sync::Notify>)>,
}

impl S4HeldDrains {
    fn lock(&self) -> std::sync::MutexGuard<'_, S4HeldDrainState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn arm(&self) {
        self.lock().armed = true;
    }

    fn wait_held(&self, attempts: &[&str]) -> R {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut state = self.lock();
        loop {
            let held: Vec<&str> = state.held.iter().map(|(id, _)| id.as_str()).collect();
            if attempts.iter().all(|a| held.contains(a)) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("drains not held: want {attempts:?}, held {held:?}").into());
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .map_err(|_| "held drain state poisoned")?
                .0;
        }
    }

    /// Opens every held drain and holds no later one.
    fn release(&self) {
        let mut state = self.lock();
        state.armed = false;
        for (_, gate) in &state.held {
            gate.notify_one();
        }
    }
}

impl hoh_app::host::HostHooks for S4HeldDrains {
    fn public_drain_gate(&self, attempt: &str) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        let mut state = self.lock();
        let verifier = attempt.contains("/round/")
            && (attempt.ends_with("/task/qa/attempt-1")
                || attempt.ends_with("/task/reviewer/attempt-1"));
        if !state.armed || !verifier {
            return None;
        }
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        state.held.push((attempt.to_owned(), gate.clone()));
        self.changed.notify_all();
        Some(gate)
    }
}

/// FLAKE-32 probe from the global H1 hold: release d2, let its candidate's verifier round start with
/// both public drains held, and enter the candidate hold the way the scenario does.
fn s4_probe_unwritten_start_facts(world: &world::World, run: &str, drains: &S4HeldDrains) -> R {
    let cand_before = world.query(&format!(
        "SELECT candidate_id FROM candidates WHERE run_id = '{run}' ORDER BY rowid DESC LIMIT 1"
    ))?;
    drains.arm();
    std::fs::write(world.fakes().join("release-h2-d2.gate"), "go\n")?;
    let cand = s4_wait_query(
        world,
        &format!(
            "SELECT coalesce(json_extract(payload_json, '$.candidate_id'), '') FROM events \
             WHERE run_id = '{run}' AND kind = 'candidate.frozen' ORDER BY seq DESC LIMIT 1"
        ),
        |id| !id.is_empty() && id != cand_before,
        "new candidate.frozen with the verifier drains held",
    )?;
    assert!(
        cand.starts_with("CAND-") && cand.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
        "refusing to interpolate candidate id {cand:?}"
    );
    let held_qa = format!("{cand}/round/1/task/qa");
    let held_reviewer = format!("{cand}/round/1/task/reviewer");
    let attempts = [
        format!("{held_qa}/attempt-1"),
        format!("{held_reviewer}/attempt-1"),
    ];
    drains.wait_held(&[&attempts[0], &attempts[1]])?;
    // Both agents parked (R-101, R-200): rule (b) holds for both, so only the unwritten start
    // facts (c) can refuse the capture.
    s4_await_parked(
        world,
        &[
            (&attempts[0], "release-h2-qa.gate"),
            (&attempts[1], "release-h2-reviewer.gate"),
        ],
    )?;
    s4_await_quiescent_tasks_drains_held(world, run, &[&held_qa, &held_reviewer], 1, false)?;
    let committed = |above: i64| {
        world.query(&format!(
            "SELECT coalesce(min(p.created_seq), 0) FROM public_native_parts p \
             WHERE p.attempt_id IN ('{}', '{}') AND p.created_seq > {above}",
            attempts[0], attempts[1]
        ))
    };
    match S4Hold::capture(world, run) {
        Ok(hold) => {
            // The red witness: the real drains commit the real first frames inside the admitted hold.
            drains.release();
            let first = s4_wait_query(
                world,
                &format!(
                    "SELECT coalesce(min(p.created_seq), 0) FROM public_native_parts p \
                     WHERE p.attempt_id IN ('{}', '{}') AND p.created_seq > {}",
                    attempts[0], attempts[1], hold.max_seq
                ),
                |seq| seq != "0",
                "released verifier drains must commit their first frames",
            )?;
            eprintln!(
                "FLAKE-32 first start fact above H{}: {:?}",
                hold.max_seq,
                world.rows(&format!(
                    "SELECT e.seq, e.kind, p.attempt_id, p.received_offset, \
                     json_extract(e.payload_json, '$.activity') AS activity, \
                     json_extract(e.payload_json, '$.frame_kind') AS frame_kind \
                     FROM public_native_parts p JOIN events e ON e.seq = p.created_seq \
                     WHERE e.seq >= {first} ORDER BY e.seq"
                ))?
            );
            hold.check()?;
            Err(format!(
                "unwritten verifier start facts (first #{first}) entered the hold at H{} undetected",
                hold.max_seq
            )
            .into())
        }
        Err(error) => {
            let error = error.to_string();
            let reasons: std::collections::BTreeMap<String, String> = s4_refusals(&error)?
                .into_iter()
                .map(|(attempt, refusal)| {
                    (attempt, refusal["reason"].as_str().unwrap_or("").to_owned())
                })
                .collect();
            let want: std::collections::BTreeMap<String, String> = attempts
                .iter()
                .map(|a| (a.clone(), "pre-gate public facts not committed".to_owned()))
                .collect();
            assert_eq!(
                reasons, want,
                "both parked verifiers, refused by (c): {error}"
            );
            assert_eq!(committed(0)?, "0", "the held drains committed: {error}");
            eprintln!("refused unwritten start facts: {error}");
            drains.release();
            s4_await_quiescent_tasks(world, run, &[&held_qa, &held_reviewer], 1, false)?;
            let hold = S4Hold::capture(world, run)?;
            for attempt in &attempts {
                let below: i64 = world
                    .query(&format!(
                        "SELECT count(*) FROM public_native_parts WHERE attempt_id = '{attempt}' \
                         AND created_seq <= {}",
                        hold.max_seq
                    ))?
                    .parse()?;
                assert!(
                    below >= 1,
                    "{attempt} has no start fact below H{}",
                    hold.max_seq
                );
            }
            assert_eq!(committed(hold.max_seq)?, "0");
            hold.check()
        }
    }
}

/// FLAKE-32 (R-101, R-100/R-201): a RUNNING developer that has not parked yet is refused as unparked.
/// Once it parks behind two assistant texts (a repeated mapped kind: each publishes its own part,
/// hoh-agents public_stream.rs:1133), the capture is refused for that tail even with both parts
/// committed, since nothing proves that a repeat of a mapped kind is already written. Each state is
/// reached by the agent's own marker or park record, never by time.
#[test]
fn test_014_03_hold_refuses_unparked_attempt_and_repeated_mapped_tail() -> R {
    s4_start_facts_scenario(S4StartFactsCase::UnparkedThenRepeatedTail)
}

/// FLAKE-32 (R-101, R-102, R-302): a developer parked at its stream-step gate is held (the positive
/// control). Once it has left that gate, the capture is refused while the gate file exists (its
/// gate is open) and after the test removed the file again (its park is over all the same). N3
/// then appends another attempt's park line, and the capture still refuses the attempt that left.
#[test]
fn test_014_03_hold_refuses_open_and_left_gate() -> R {
    s4_start_facts_scenario(S4StartFactsCase::OpenThenLeftGate)
}

/// FLAKE-32 (R-300): a Pi `response` after the kind's first frame is a silent repeat only when the
/// normaliser publishes nothing for it. The scripted pi emits the recording's two success
/// responses (get_state, prompt) and then one more response before its gate: a failure (`success`
/// false and an error) or a success carrying an unreviewed key. Each capture must refuse with
/// `pre-gate tail may still publish`. A predicate that keys only on (agent, kind) admits both.
#[test]
fn test_014_03_hold_refuses_pi_response_that_still_publishes() -> R {
    // Separate captures: a mutant that accepts one shape must not be saved by the other frame.
    // Both run, so each admission or refusal is visible on its own.
    let mut missed = Vec::new();
    for case in [PiPublishingTail::Failing, PiPublishingTail::Unreviewed] {
        if let Err(error) = s4_pi_publishing_tail(case) {
            missed.push(error.to_string());
        }
    }
    if missed.is_empty() {
        Ok(())
    } else {
        Err(missed.join("; ").into())
    }
}

enum PiPublishingTail {
    /// `success: false` and a non-empty `error` (public_stream.rs:1093-1113 publishes each time).
    Failing,
    /// `success: true` plus a key outside the reviewed response set (:1063 -> :634 each time).
    Unreviewed,
}

enum S4StartFactsCase {
    UnparkedThenRepeatedTail,
    OpenThenLeftGate,
}

fn s4_claude_text(uuid: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "assistant",
        "message": {
            "model": "claude-f32",
            "id": format!("msg_{uuid}"),
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": text}]
        },
        "parent_tool_use_id": null,
        "uuid": uuid
    })
}

fn s4_wait_file(path: &std::path::Path, what: &str) -> R {
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    while !path.exists() {
        if std::time::Instant::now() >= deadline {
            return Err(format!("{what}: {} still missing", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// One developer attempt of a fresh run (`d1`, scripted claude). Its shell step is a wait that is
/// no park: it first writes the in-shell marker, so the test knows the agent is past everything
/// before it.
fn s4_start_facts_scenario(case: S4StartFactsCase) -> R {
    use serde_json::json;
    let tail = matches!(case, S4StartFactsCase::UnparkedThenRepeatedTail);
    let world = world::World::named(if tail {
        "f32-01403-tail"
    } else {
        "f32-01403-gate"
    })?;
    let sha = world.commit_project(&world::fixture_spec())?;
    world.configure(&world::TEAM, "[budget]\nmax_iterations = 5\n")?;
    world.setting(
        &["commander", "plan"],
        json!([{"suffix": "d1", "requirement_ids": ["REQ-901"]}]),
    )?;
    let in_shell = world.fakes().join("f32-in-shell.marker");
    let shell_gate = world.fakes().join("f32-shell.gate");
    let shell = format!(
        ": > '{}'; while [ ! -e '{}' ]; do sleep 0.05; done",
        in_shell.display(),
        shell_gate.display()
    );
    let (step_gate, hold_gate) = ("f32-step.gate", "f32-hold.gate");
    let d1 = if tail {
        json!({
            "stream_steps": [{"frames": [
                s4_claude_text("u-f32-a", "第一条"),
                s4_claude_text("u-f32-b", "第二条")
            ]}],
            "shell": shell,
            "hold_gate": hold_gate
        })
    } else {
        json!({"stream_steps": [{"gate": step_gate}], "shell": shell})
    };
    world.setting(&["developer"], json!({"tasks": {"d1": d1}}))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let run = s4_approve_first_and_start_run(&runtime, &host, "f32-01403", "BUILD", &sha)?;
        let task = format!("{run}-d1");
        let attempt = s4_wait_query(
            &world,
            &format!(
                "SELECT coalesce((SELECT a.attempt_id FROM attempts a WHERE a.task_id = '{task}' \
                 AND a.state = 'RUNNING'), '')"
            ),
            |id| !id.is_empty(),
            "d1 RUNNING",
        )?;
        // The capture after the quiet facts, except the start facts the case keeps unproven.
        let refusal = |what: &str| -> R<serde_json::Value> {
            s4_await_quiescent_tasks_drains_held(&world, &run, &[&task], 0, false)?;
            match S4Hold::capture(&world, &run) {
                Ok(hold) => Err(format!(
                    "{what}: S4Hold admitted {attempt} at H{} (held start facts above)",
                    hold.max_seq
                )
                .into()),
                Err(error) => {
                    let error = error.to_string();
                    eprintln!("{what}: {error}");
                    let mut refusals = s4_refusals(&error)?;
                    refusals
                        .remove(&attempt)
                        .ok_or_else(|| format!("{what}: {attempt} not refused: {error}").into())
                }
            }
        };
        match case {
            S4StartFactsCase::UnparkedThenRepeatedTail => {
                s4_wait_file(&in_shell, "d1 in its shell step")?;
                let unparked = refusal("RUNNING, not parked")?;
                assert_eq!(
                    unparked["reason"], "not parked at a test gate",
                    "{unparked}"
                );
                std::fs::write(&shell_gate, "go\n")?;
                s4_await_parked(&world, &[(&attempt, hold_gate)])?;
                // Both texts committed (receive offsets 1 and 2 after system/init at 0): without the
                // tail rule (c) holds, so only the tail can refuse.
                s4_wait_query(
                    &world,
                    &format!(
                        "SELECT coalesce(max(received_offset), -1) FROM public_native_parts \
                         WHERE attempt_id = '{attempt}'"
                    ),
                    |offset| offset == "2",
                    "both pre-gate assistant texts committed",
                )?;
                let tail = refusal("parked behind a repeated mapped kind")?;
                assert_eq!(tail["reason"], "pre-gate tail may still publish", "{tail}");
                assert_eq!(
                    (
                        &tail["attempt"]["pre_gate_kinds"],
                        &tail["attempt"]["tail_kind"],
                        &tail["attempt"]["tail_offset"]
                    ),
                    (
                        &json!(["system/init", "assistant/text", "assistant/text"]),
                        &json!("assistant/text"),
                        &json!(2)
                    ),
                    "{tail}"
                );
            }
            S4StartFactsCase::OpenThenLeftGate => {
                s4_await_parked(&world, &[(&attempt, step_gate)])?;
                s4_await_quiescent_tasks(&world, &run, &[&task], 0, false)?;
                S4Hold::capture(&world, &run)?.check()?;
                std::fs::write(world.fakes().join(step_gate), "go\n")?;
                s4_wait_file(&in_shell, "d1 past its step gate, in its shell step")?;
                let open = refusal("left its step gate, gate file present")?;
                assert_eq!(open["reason"], "its gate is open", "{open}");
                std::fs::remove_file(world.fakes().join(step_gate))?;
                let left = refusal("left its step gate, gate file removed")?;
                assert_eq!(left["reason"], "left its gate", "{left}");
                // R-302: B appends a park after A's left, so A's left is not the file's last line.
                // parked() keeps the last record per attempt; a mutant that reads only the file's
                // last line would admit A.
                let later = format!("{attempt}-later");
                let line = serde_json::to_string(&json!({
                    "agent": "claude",
                    "pid": 0,
                    "attempt_id": later,
                    "gate": "f32-later.gate",
                    "kinds": ["system/init"]
                }))?;
                let mut parked = std::fs::OpenOptions::new()
                    .append(true)
                    .open(world.fakes().join("parked.jsonl"))?;
                std::io::Write::write_all(&mut parked, line.as_bytes())?;
                std::io::Write::write_all(&mut parked, b"\n")?;
                let still = refusal("left its gate, another attempt parked later")?;
                assert_eq!(still["reason"], "left its gate", "{still}");
                assert_eq!(still["attempt"]["attempt_id"], attempt, "{still}");
            }
        }
        Ok(())
    })();
    let _ = std::fs::write(&shell_gate, "go\n");
    let _ = std::fs::write(world.fakes().join(step_gate), "go\n");
    let _ = std::fs::write(world.fakes().join(hold_gate), "go\n");
    runtime.block_on(host.shutdown());
    outcome
}

/// One pi developer. Before its gate it writes the recording's get_state and prompt responses
/// (both `success: true`, reviewed keys only) and then `extra`, so the tail is a repeat of
/// `response`. The capture waits until the first response's part is committed (L = 0): a
/// kind-only silent list then admits the tail.
fn s4_pi_publishing_tail(case: PiPublishingTail) -> R {
    use serde_json::json;
    let (label, extra) = match case {
        PiPublishingTail::Failing => (
            "failing",
            json!({
                "id": "f32-fail",
                "type": "response",
                "command": "prompt",
                "success": false,
                "error": "injected failure"
            }),
        ),
        PiPublishingTail::Unreviewed => (
            "unreviewed",
            json!({
                "id": "f32-extra",
                "type": "response",
                "command": "prompt",
                "success": true,
                "data": {},
                "unreviewed_key": true
            }),
        ),
    };
    let world = world::World::named(&format!("f32pi{label}"))?;
    let sha = world.commit_project(&world::fixture_spec())?;
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "pi"),
            ("qa", "claude"),
            ("reviewer", "claude"),
            ("researcher", "pi"),
        ],
        "[budget]\nmax_iterations = 5\n",
    )?;
    let gate = "f32-pi.gate";
    world.setting(
        &["commander", "plan"],
        json!([{"suffix": "d1", "requirement_ids": ["REQ-901"]}]),
    )?;
    world.setting(
        &["developer"],
        json!({
            "tasks": {
                "d1": {
                    "stream_steps": [
                        {"frames": [extra]},
                        {"gate": gate}
                    ]
                }
            }
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let run = s4_approve_first_and_start_run(&runtime, &host, "f32-pi", "BUILD", &sha)?;
        let task = format!("{run}-d1");
        let attempt = s4_wait_query(
            &world,
            &format!(
                "SELECT coalesce((SELECT a.attempt_id FROM attempts a WHERE a.task_id = '{task}' \
                 AND a.state = 'RUNNING'), '')"
            ),
            |id| !id.is_empty(),
            "d1 RUNNING",
        )?;
        s4_await_parked(&world, &[(&attempt, gate)])?;
        // L is the first response. Once that part is committed, only the tail can refuse.
        s4_wait_query(
            &world,
            &format!(
                "SELECT coalesce(max(received_offset), -1) FROM public_native_parts \
                 WHERE attempt_id = '{attempt}'"
            ),
            |offset| offset != "-1",
            "first pre-gate response committed",
        )?;
        s4_await_quiescent_tasks_drains_held(&world, &run, &[&task], 0, false)?;
        let refused = match S4Hold::capture(&world, &run) {
            Ok(hold) => {
                return Err(format!(
                    "{label} pi response tail: S4Hold admitted {attempt} at H{} \
                     (held start facts above)",
                    hold.max_seq
                )
                .into());
            }
            Err(error) => {
                let error = error.to_string();
                eprintln!("{label} pi response tail: {error}");
                let mut refusals = s4_refusals(&error)?;
                match refusals.remove(&attempt) {
                    Some(refusal) => refusal,
                    None => {
                        return Err(format!("{label}: {attempt} not refused: {error}").into());
                    }
                }
            }
        };
        assert_eq!(
            refused["reason"], "pre-gate tail may still publish",
            "{label}: {refused}"
        );
        assert_eq!(
            (
                &refused["attempt"]["pre_gate_kinds"],
                &refused["attempt"]["tail_kind"],
                &refused["attempt"]["tail_offset"]
            ),
            (
                &json!(["response", "response", "response"]),
                &json!("response"),
                &json!(2)
            ),
            "{label}: {refused}"
        );
        Ok(())
    })();
    let _ = std::fs::write(world.fakes().join(gate), "go\n");
    runtime.block_on(host.shutdown());
    outcome
}

fn s4_statusline_scenario(probe: S4HoldProbe) -> R {
    use serde_json::json;
    let world = world::World::named("m4t06-01403")?;
    let spec = world::fixture_spec();
    let sha = world.commit_project(&spec)?;
    world.configure(
        &world::TEAM,
        "# keep-comment-01403\n[budget]\nmax_iterations = 5\n",
    )?;
    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix": "d1", "requirement_ids": ["REQ-901"]},
            {"suffix": "d2", "depends_on": ["d1"], "requirement_ids": ["REQ-901"]},
        ]),
    )?;
    world.setting(
        &["developer"],
        json!({
            "resolved_model": "claude-s4-01403",
            "assistant_usage": {"input_tokens": 30, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
            "result_usage": {"input_tokens": 30, "output_tokens": 5},
            "result_context_limit": 100,
            "result_cost_usd": 0.42,
            "tasks": {
                "d2": {"hold_gate": "release-h2-d2.gate"}
            }
        }),
    )?;
    // DC-CTXUSE Amendment 3: the Focus scenario holds d2 both before its
    // first measurement and after its own result. The hold probes stay as-is.
    if matches!(probe, S4HoldProbe::None) {
        world.setting(
            &["developer", "tasks", "d2"],
            json!({
                "hold_gate": "sample-d2.gate",
                "after_result_gate": "release-h2-d2.gate",
                "resolved_model": "claude-s4-d2",
                "assistant_usage": {"input_tokens": 80, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
                "result_usage": {"input_tokens": 330, "output_tokens": 12},
                "result_context_limit": 200,
                "result_cost_usd": 0.73
            }),
        )?;
    }
    // Turns 1–2 run during H1. Turn 3 holds so d2's acceptance stays pending after the reviewer
    // reopens the issue (DC-T06S4-SINGLEH). An empty turn keeps checks/scope/report.
    world.setting(
        &["verifiers", "qa"],
        json!({
            "checks": ["check-ac-901-01"],
            "report": "PASS",
            "scope": ["AC-901-01"],
            "turns": [{}, {}, {"hold_gate": "release-h2-qa.gate"}]
        }),
    )?;
    // Turn 1 (d1 C1): FAIL + high finding -> triggers repair.
    // Turn 2 (d1 C2): PASS + RESOLVE -> H1 has C2 ACCEPTED, open=0, reopened=0.
    // Turn 3 (d2 C3): PASS + low finding on same issue -> H2 has C3 ACCEPTED AND issue REOPENED (open=1, reopened=1).
    world.setting(
        &["verifiers", "reviewer"],
        json!({
            "report": "PASS",
            "scope": ["AC-901-01"],
            "turns": [
                {
                    "report": "FAIL",
                    "findings": [
                        {"id": "f-reopen-01403", "severity": "high", "summary": "reopen-01403-finding"}
                    ]
                },
                {
                    "report": "PASS",
                    "findings": [],
                    "confirmations": [
                        {"issue_id": "$ISSUE:reopen-01403-finding", "state": "RESOLVED", "observed": "verified fixed"}
                    ]
                },
                {
                    "report": "PASS",
                    "hold_gate": "release-h2-reviewer.gate",
                    "findings": [
                        {"id": "$ISSUE:reopen-01403-finding", "severity": "low", "summary": "reopened-01403-finding"}
                    ]
                }
            ]
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let drains = std::sync::Arc::new(S4HeldDrains::default());
    let host = if matches!(probe, S4HoldProbe::VerifierStartFacts) {
        let mut config = world.host_config()?;
        config.hooks = drains.clone();
        runtime.block_on(world.start_host_with(config))?
    } else {
        runtime.block_on(world.start_host())?
    };
    let outcome = (|| -> R {
        let run = s4_approve_first_and_start_run(&runtime, &host, "s4-01403", "BUILD", &sha)?;
        let d2_task = format!("{run}-d2");
        // Wait for identifiable H1: d1 C2 ACCEPTED (open=0, reopened=0) and d2 parked on hold_gate.
        let _snap1 = s4_wait_run(&runtime, &host, &run, Duration::from_secs(90), |s| {
            let p = &s["projection"]["progress"];
            let d2_running = world
                .query(&format!(
                    "SELECT count(*) FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
                     WHERE t.run_id='{run}' AND t.task_id='{d2_task}' \
                       AND t.state='RUNNING' AND a.state='RUNNING'"
                ))
                .unwrap_or_default();
            p["requirements_accepted"].as_i64() == Some(1)
                && p["issues_open"].as_i64() == Some(0)
                && p["issues_reopened"].as_i64() == Some(0)
                && d2_running == "1"
        })?;
        s4_await_quiescent(&world, &run, Some(&d2_task), 1, false)?;
        if matches!(probe, S4HoldProbe::None) {
            // The first park precedes the assistant and result. Check this
            // snapshot directly, without polling for the expected measurement.
            let (status, snap) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{run}"),
                None,
            ))?;
            assert_eq!(status, 200);
            let activity = &snap["projection"]["activity"];
            let dev = activity["bindings"]
                .as_array()
                .ok_or("bindings")?
                .iter()
                .find(|row| row["role"] == "developer")
                .ok_or("developer")?;
            assert!(
                dev["context"].is_null(),
                "d2 inherited context before its sample: {dev}"
            );
            assert_eq!(dev["context_unknown_reason"], "no_usage");
            assert!(
                dev["resolved_model"].is_null(),
                "d2 inherited a model: {dev}"
            );
            let cost = &activity["cost"];
            assert!(
                !cost["known"]
                    .as_array()
                    .ok_or("known")?
                    .iter()
                    .any(|row| row["role"] == "developer")
            );
            assert!(
                cost["missing"]
                    .as_array()
                    .ok_or("missing")?
                    .iter()
                    .any(|row| {
                        row["role"] == "developer"
                            && row["role_epoch"] == dev["role_epoch"]
                            && row["reason"] == "no_usage"
                    })
            );
            std::fs::write(world.fakes().join("sample-d2.gate"), "go\n")?;
            // The old gate is open. Quiescence now requires the result to
            // have committed and d2 to be parked on the release gate.
            s4_await_quiescent(&world, &run, Some(&d2_task), 1, false)?;
        }
        // The third QA and reviewer calls are the ones that hold. If H1 already consumed them, the
        // pending windows below would never open.
        let qa_n =
            std::fs::read_to_string(world.fakes().join("verifier-qa.count")).unwrap_or_default();
        let rev_n = std::fs::read_to_string(world.fakes().join("verifier-reviewer.count"))
            .unwrap_or_default();
        assert_eq!(
            qa_n.trim(),
            "2",
            "QA turns before H1 must be 2 so the third call holds: {qa_n:?}"
        );
        assert_eq!(
            rev_n.trim(),
            "2",
            "reviewer turns before H1 must be 2 so the third call holds: {rev_n:?}"
        );
        let h1_hold = S4Hold::capture(&world, &run)?;
        if matches!(probe, S4HoldProbe::VerifierStartFacts) {
            return s4_probe_unwritten_start_facts(&world, &run, &drains);
        }
        if matches!(probe, S4HoldProbe::OtherRun) {
            let other = s4_start_run(&runtime, &host, "s4-01403-break-global", "PLAN")?;
            let first = world.query(&format!(
                "SELECT seq || ' ' || kind || ' run_id=' || coalesce(run_id, '<global>') \
                 FROM events WHERE seq > {} ORDER BY seq LIMIT 1",
                h1_hold.max_seq
            ))?;
            assert!(first.contains(&format!("run_id={other}")), "{first}");
            assert_eq!(
                world.query(&format!(
                    "SELECT max(seq) FROM events WHERE run_id = '{run}'"
                ))?,
                h1_hold.run_seq.to_string()
            );
            let expected = format!("hold broken by #{first}");
            let empty = Pty::new(32, 180)?;
            let checked_predicate = std::cell::Cell::new(false);
            match h1_hold.screen_until(&empty, 32, 180, WAIT, |_| {
                checked_predicate.set(true);
                true
            }) {
                Ok(_) => {
                    return Err(format!("{expected}: global advancement went undetected").into());
                }
                Err(error) => {
                    assert!(error.to_string().starts_with(&expected), "{error}");
                    assert!(
                        !checked_predicate.get(),
                        "global H must be checked before the screen"
                    );
                    eprintln!("detected {error}");
                    return Ok(());
                }
            }
        }
        if matches!(probe, S4HoldProbe::Developer) {
            std::fs::write(world.fakes().join("release-h2-d2.gate"), "early\n")?;
            let first = s4_wait_query(
                h1_hold.world,
                &format!(
                    "SELECT seq || ' ' || kind FROM events WHERE run_id = '{}' \
                     AND seq > {} ORDER BY seq LIMIT 1",
                    h1_hold.run, h1_hold.run_seq
                ),
                |event| !event.is_empty(),
                "deliberately released d2 must commit an event",
            )?;
            let expected = format!("hold broken by #{first}");
            let empty = Pty::new(32, 180)?;
            let checked_predicate = std::cell::Cell::new(false);
            match h1_hold.screen_until(&empty, 32, 180, WAIT, |_| {
                checked_predicate.set(true);
                true
            }) {
                Ok(_) => {
                    return Err(format!(
                        "{expected}: early d2 release went undetected after H{}; attempts={}",
                        h1_hold.max_seq, h1_hold.attempts
                    )
                    .into());
                }
                Err(error) => {
                    assert!(error.to_string().starts_with(&expected), "{error}");
                    assert!(
                        !checked_predicate.get(),
                        "the hold must be checked before the screen"
                    );
                    eprintln!("detected {error}");
                    return Ok(());
                }
            }
        }

        // Create and cancel a separate run so global watermark H1 is strictly greater than this
        // run's Timeline last_applied_seq (proving independent H vs Timeline seq without touching `run`).
        let other_run = s4_start_run(&runtime, &host, "s4-01403-other", "PLAN")?;
        for attempt in 0..5 {
            h1_hold.check_run()?;
            let (st, snap) = runtime.block_on(world::exchange(
                &host,
                "GET",
                &format!("/v1/runs/{other_run}"),
                None,
            ))?;
            assert_eq!(st, 200, "getRun other_run: {snap}");
            if snap["state"].as_str() == Some("CANCELLED") {
                break;
            }
            let body = json!({
                "schema_version": "1.0",
                "command_id": format!("cmd-cancel-other-01403-{attempt}"),
                "idempotency_key": format!("cancel-other-01403-{attempt}"),
                "expected_revision": snap["revision"],
                "kind": "CancelRun",
                "run_id": other_run,
                "payload": {"reason": "separate-watermark"}
            });
            let (cst, creply) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            if cst == 202 {
                break;
            }
            assert_eq!(cst, 409, "CancelRun other_run: {creply}");
        }
        s4_wait_run_checked(
            &runtime,
            &host,
            &other_run,
            WAIT,
            &|| h1_hold.check_run(),
            |s| s["state"].as_str() == Some("CANCELLED"),
        )?;
        let other_deadline = std::time::Instant::now() + WAIT;
        while world.query(&format!(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{other_run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
        ))? != "0"
        {
            h1_hold.check_run()?;
            assert!(
                std::time::Instant::now() < other_deadline,
                "other_run attempt not settled"
            );
            std::thread::sleep(Duration::from_millis(50));
        }

        // The explicitly advanced other run is now cancelled. Drain its supervision tail too
        // before opening the global H1 UI window; the bootstrap stays on its unanswered question.
        s4_await_quiescent(&world, &run, Some(&d2_task), 1, false)?;

        // Independent DB oracle for H1 in one query (never read from getRun).
        let seq_pair = world.query(&format!(
            "SELECT coalesce(max(seq), 0) || ',' || coalesce(max(CASE WHEN run_id = '{run}' THEN seq END), 0) FROM events"
        ))?;
        let (h1_str, run_seq1_str) = seq_pair.split_once(',').ok_or("seq_pair")?;
        let h1_db: i64 = h1_str.parse()?;
        let h1_run_seq: i64 = run_seq1_str.parse()?;
        h1_hold.check_run()?;
        let h1_hold = S4Hold::capture(&world, &run)?;
        assert_eq!(h1_hold.max_seq, h1_db);
        assert_eq!(h1_hold.run_seq, h1_run_seq);
        assert!(
            h1_db > h1_run_seq,
            "global watermark H1={h1_db} must exceed run Timeline seq={h1_run_seq}"
        );
        let cand_h1 = world.query(&format!(
            "SELECT candidate_id FROM candidates WHERE run_id = '{run}' ORDER BY rowid DESC LIMIT 1"
        ))?;
        assert!(!cand_h1.is_empty(), "cand_h1 missing");
        let iter_h1: i64 = world
            .query(&format!(
                "SELECT CAST(used_value AS INTEGER) FROM budgets WHERE scope_kind='run' AND scope_id='{run}' AND kind='iterations'"
            ))?
            .parse()?;
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM issues WHERE run_id='{run}' AND state='OPEN'"
            ))?,
            "0"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM issues WHERE run_id='{run}' AND state='REOPENED'"
            ))?,
            "0"
        );
        let branch = world
            .git(&["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim()
            .to_owned();

        // 180×32 default standard at H1: verify whole frame (exact H1, Timeline seq, mandatory +
        // git + candidate + elapsed + budget in strict order). Bytes are kept from the first
        // frame so DC-T06S4-SINGLEH can judge every one through H3.
        let mut cap = S4Frames::begin(32, 180);
        let mut pty = Pty::new(32, 180)?;
        let watch1 = S4SeqWatch::start(&world.db(), &run, pty.len_probe())?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        let wide = h1_hold.screen_until(&pty, 32, 180, Duration::from_secs(20), |s| {
            s4_statusline_h(s) == Some(h1_db)
                && status_seq(s) == Some(h1_run_seq)
                && s.contains("1/1 accepted")
                && s.contains("blocked=0 open=0 reopened=0")
                && s.contains(&format!("git {branch}"))
                && s.contains(&format!("candidate {cand_h1}"))
                && s.contains("elapsed ")
                && s.contains(&format!("budget iterations {iter_h1}/5"))
        })?;
        assert_eq!(
            s4_statusline_h(&wide),
            Some(h1_db),
            "statusline H must equal independent DB watermark H1={h1_db}:\n{wide}"
        );
        assert_eq!(
            status_seq(&wide),
            Some(h1_run_seq),
            "Timeline seq must equal independent run max seq={h1_run_seq}:\n{wide}"
        );
        let p_git = wide.find(&format!("git {branch}")).ok_or("git pos")?;
        let p_cand = wide
            .find(&format!("candidate {cand_h1}"))
            .ok_or("cand pos")?;
        let p_elapsed = wide.find("elapsed ").ok_or("elapsed pos")?;
        let p_budget = wide.find("budget ").ok_or("budget pos")?;
        assert!(
            p_git < p_cand && p_cand < p_elapsed && p_elapsed < p_budget,
            "standard statusline fields must be in order git < candidate < elapsed < budget:\n{wide}"
        );
        let page_h1 = h1_hold.status_page(&mut pty, 32, 180)?;
        assert!(
            page_h1.contains(&format!(
                "snapshot_h {h1_db} · last_applied_seq {h1_run_seq}"
            )),
            "Status page at H1 must show exact snapshot_h {h1_db} separately from Timeline last_applied_seq {h1_run_seq}:\n{page_h1}"
        );
        h1_hold.screen_until(&pty, 32, 180, WAIT, |s| {
            s.contains("blocked=0 open=0 reopened=0")
        })?;

        // 120×32 and 80×32 narrow wrapping: mandatory fields preserved, overflow listed on Status page.
        cap.note_resize(&pty, 32, 120)?;
        let mid = h1_hold.screen_until(&pty, 32, 120, WAIT, |s| {
            s.contains("1/1 accepted")
                && s.contains("blocked=0 open=0 reopened=0")
                && s4_statusline_h(s) == Some(h1_db)
        })?;
        assert!(mid.contains("blocked=0 open=0 reopened=0"), "{mid}");
        assert_eq!(s4_statusline_h(&mid), Some(h1_db), "{mid}");
        cap.note_resize(&pty, 32, 80)?;
        let narrow = h1_hold.screen_until(&pty, 32, 80, WAIT, |s| {
            s.contains("1/1 accepted") && s.contains("blocked=0 open=0 reopened=0")
        })?;
        assert!(narrow.contains("BUILD"), "{narrow}");
        assert_eq!(s4_statusline_h(&narrow), Some(h1_db), "{narrow}");
        let status_narrow = h1_hold.status_page(&mut pty, 32, 80)?;
        assert!(
            status_narrow.contains(&format!("git {branch}"))
                && status_narrow.contains(&format!("candidate {cand_h1}")),
            "Status page must hold all overflow fields:\n{status_narrow}"
        );
        h1_hold.screen_until(&pty, 32, 80, WAIT, |s| {
            s.contains("blocked=0 open=0 reopened=0")
        })?;
        cap.note_resize(&pty, 32, 180)?;
        h1_hold.screen_until(&pty, 32, 180, WAIT, |s| {
            s.contains(&format!("git {branch}"))
        })?;

        // Switch to minimal via /statusline minimal -> persists to .hoh/config.toml atomically.
        pty.send(b"/statusline minimal\r")?;
        let minimal_screen = h1_hold.screen_until(&pty, 32, 180, WAIT, |s| {
            s.contains("1/1 accepted") && !s.contains(&format!("git {branch}"))
        })?;
        assert!(
            !minimal_screen.contains(&format!("candidate {cand_h1}")),
            "{minimal_screen}"
        );
        assert!(!minimal_screen.contains("elapsed "), "{minimal_screen}");
        assert!(!minimal_screen.contains("budget "), "{minimal_screen}");
        let cfg_text = std::fs::read_to_string(world.project().join(".hoh/config.toml"))?;
        assert!(cfg_text.contains("# keep-comment-01403"), "{cfg_text}");
        assert!(cfg_text.contains("statusline = \"minimal\""), "{cfg_text}");

        // Reopen attach: minimal persists. Freeze before TERM so teardown is outside the H span.
        cap.freeze(&pty);
        cap.seq_at = watch1.finish(&world)?;
        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        let mut cap2 = S4Frames::begin(32, 180);
        let mut pty2 = Pty::new(32, 180)?;
        let watch2 = S4SeqWatch::start(&world.db(), &run, pty2.len_probe())?;
        let mut child2 = world.hoh_pty(&pty2, &["attach", &run])?;
        let reopened_min = h1_hold.screen_until(&pty2, 32, 180, Duration::from_secs(20), |s| {
            s.contains("1/1 accepted") && s4_statusline_h(s) == Some(h1_db)
        })?;
        assert!(
            !reopened_min.contains(&format!("git {branch}"))
                && !reopened_min.contains(&format!("candidate {cand_h1}")),
            "minimal did not persist across reopen:\n{reopened_min}"
        );

        // Switch to custom [budget, candidate] -> persists across reopen.
        pty2.send(b"/statusline custom budget candidate\r")?;
        let custom_screen = h1_hold.screen_until(&pty2, 32, 180, WAIT, |s| {
            s.contains("budget ") && s.contains(&format!("candidate {cand_h1}"))
        })?;
        assert!(
            !custom_screen.contains(&format!("git {branch}")),
            "{custom_screen}"
        );
        assert!(!custom_screen.contains("elapsed "), "{custom_screen}");
        let c_budget = custom_screen.find("budget ").ok_or("custom budget pos")?;
        let c_cand = custom_screen
            .find(&format!("candidate {cand_h1}"))
            .ok_or("custom cand pos")?;
        assert!(
            c_budget < c_cand,
            "custom [budget, candidate] must preserve configured order:\n{custom_screen}"
        );
        let cfg_custom = std::fs::read_to_string(world.project().join(".hoh/config.toml"))?;
        assert!(
            cfg_custom.contains("statusline = \"custom\""),
            "{cfg_custom}"
        );
        assert!(
            cfg_custom.contains("budget") && cfg_custom.contains("candidate"),
            "{cfg_custom}"
        );

        // Invalid statusline_fields (unknown, duplicate, >8) refused; old valid config stays intact.
        for bad in [
            "/statusline custom git bogus_field\r",
            "/statusline custom git git\r",
            "/statusline custom git candidate elapsed budget agent model context activity git\r",
        ] {
            pty2.send(bad.as_bytes())?;
            h1_hold.screen_until(&pty2, 32, 180, WAIT, |s| {
                s.contains("statusline") && s.contains("拒绝")
            })?;
        }
        let cfg_after_bad = std::fs::read_to_string(world.project().join(".hoh/config.toml"))?;
        assert_eq!(
            cfg_after_bad, cfg_custom,
            "invalid update must not overwrite config"
        );

        // Reopen attach: custom [budget, candidate] persists.
        cap2.freeze(&pty2);
        cap2.seq_at = watch2.finish(&world)?;
        signal(&child2, Signal::TERM)?;
        assert_eq!(exit_within(&mut child2, WAIT)?.code(), Some(143));
        pty2.drained(WAIT)?;
        let mut cap3 = S4Frames::begin(32, 180);
        let mut pty3 = Pty::new(32, 180)?;
        let watch3 = S4SeqWatch::start(&world.db(), &run, pty3.len_probe())?;
        let mut child3 = world.hoh_pty(&pty3, &["attach", &run])?;
        let reopened_custom =
            h1_hold.screen_until(&pty3, 32, 180, Duration::from_secs(20), |s| {
                s.contains("budget ") && s.contains(&format!("candidate {cand_h1}"))
            })?;
        assert!(
            !reopened_custom.contains(&format!("git {branch}")),
            "{reopened_custom}"
        );

        // Focus-only fields (agent/model/context): absent in Workspace, shown in Focus.
        pty3.send(b"/statusline custom agent model context\r")?;
        let ws_focus_fields = h1_hold.screen_until(&pty3, 32, 180, WAIT, |s| {
            s.contains("1/1 accepted") && !s.contains(&format!("candidate {cand_h1}"))
        })?;
        assert!(
            !ws_focus_fields.contains("agent developer/claude")
                && !ws_focus_fields.contains("model claude-s4-01403")
                && !ws_focus_fields.contains("context 30%")
                && !ws_focus_fields.contains("model claude-s4-d2")
                && !ws_focus_fields.contains("context 40%"),
            "Focus-only fields must not appear without Focus:\n{ws_focus_fields}"
        );
        let dev_focus = h1_hold.focus_role(&mut pty3, 32, 180, "developer")?;
        assert!(
            dev_focus.contains("agent developer/claude")
                && dev_focus.contains("model claude-s4-d2")
                && dev_focus.contains("context 40% (80/200)")
                && dev_focus.contains("费用 $0.73")
                && !dev_focus.contains("model claude-s4-01403")
                && !dev_focus.contains("context 30% (30/100)")
                && !dev_focus.contains("费用 $0.42"),
            "Focus-only fields must appear in Focus:\n{dev_focus}"
        );

        // Leave Focus back to Workspace and restore custom [budget, candidate] so H1 -> H2 frame
        // displays H, candidate, budget, n/m, and open/reopened together on the statusline.
        pty3.send(&[0x10])?;
        h1_hold.screen_until(&pty3, 32, 180, WAIT, |s| s.contains("工作区"))?;
        pty3.send(b"\r")?;
        h1_hold.screen_until(&pty3, 32, 180, WAIT, |s| {
            s.contains("布局 主区") && !s.contains("聚焦 developer")
        })?;
        pty3.send(b"/statusline custom budget candidate\r")?;
        let frame_h1 = h1_hold.screen_until(&pty3, 32, 180, WAIT, |s| {
            s4_statusline_h(s) == Some(h1_db)
                && status_seq(s) == Some(h1_run_seq)
                && s.contains(&format!("candidate {cand_h1}"))
                && s.contains("blocked=0 open=0 reopened=0")
                && s.contains(&format!("budget iterations {iter_h1}/5"))
        })?;
        assert_eq!(s4_statusline_h(&frame_h1), Some(h1_db), "{frame_h1}");
        assert_eq!(status_seq(&frame_h1), Some(h1_run_seq), "{frame_h1}");

        // DC-T06S4-SINGLEH: release one producer at a time so frames render while each change is
        // still pending. Sync on the committed seq, not on the displayed facts (a stale candidate
        // must fail the frame judge, not time out here).
        std::fs::write(world.fakes().join("release-h2-d2.gate"), "go\n")?;
        let frozen = s4_wait_query(
            &world,
            &format!(
                "SELECT coalesce(json_extract(payload_json, '$.candidate_id'), '') || ',' || \
                 coalesce(seq, 0) FROM events WHERE run_id = '{run}' AND kind = 'candidate.frozen' \
                 ORDER BY seq DESC LIMIT 1"
            ),
            |row| {
                row.split_once(',')
                    .is_some_and(|(id, _)| !id.is_empty() && id != cand_h1)
            },
            "new candidate.frozen while QA and reviewer are held",
        )?;
        let (cand_pending, freeze_seq_txt) = frozen.split_once(',').ok_or("frozen row")?;
        let cand_pending = cand_pending.to_owned();
        assert!(
            cand_pending.starts_with("CAND-")
                && cand_pending
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "refusing to interpolate candidate id {cand_pending:?}"
        );
        let freeze_seq: i64 = freeze_seq_txt.parse()?;
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'candidate.accepted' \
                 AND json_extract(payload_json, '$.candidate_id') = '{cand_pending}'"
            ))?,
            "0",
            "candidate {cand_pending} accepted before the pending-candidate window"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'issue.reopened' \
                 AND seq >= {freeze_seq}"
            ))?,
            "0",
            "issue reopened before the reviewer gate was released"
        );
        let held_qa = format!("{cand_pending}/round/1/task/qa");
        let held_reviewer = format!("{cand_pending}/round/1/task/reviewer");
        s4_await_quiescent_tasks(&world, &run, &[&held_qa, &held_reviewer], 1, false)?;
        let candidate_hold = S4Hold::capture(&world, &run)?;
        let _ = s4_wait_h_at_least(&candidate_hold, &pty3, 32, 180, freeze_seq)?;
        candidate_hold.check()?;

        std::fs::write(world.fakes().join("release-h2-reviewer.gate"), "go\n")?;
        let reopen_row = s4_wait_query(
            &world,
            &format!(
                "SELECT coalesce(min(seq), 0) FROM events WHERE run_id = '{run}' \
                 AND kind = 'issue.reopened' AND seq >= {freeze_seq}"
            ),
            |seq| seq.parse::<i64>().ok().is_some_and(|n| n >= freeze_seq),
            "issue.reopened while QA is still held",
        )?;
        let reopen_seq: i64 = reopen_row.parse()?;
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'candidate.accepted' \
                 AND json_extract(payload_json, '$.candidate_id') = '{cand_pending}'"
            ))?,
            "0",
            "QA gate did not hold: {cand_pending} was accepted before the reopen window"
        );
        s4_await_quiescent(&world, &run, Some(&held_qa), 1, false)?;
        let reopen_hold = S4Hold::capture(&world, &run)?;
        let _ = s4_wait_h_at_least(&reopen_hold, &pty3, 32, 180, reopen_seq)?;
        reopen_hold.check()?;
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'candidate.accepted' \
                 AND json_extract(payload_json, '$.candidate_id') = '{cand_pending}'"
            ))?,
            "0",
            "QA gate did not hold across the reopen frame"
        );

        // Release QA. Acceptance, the reopen and the new candidate then meet on one H2.
        std::fs::write(world.fakes().join("release-h2-qa.gate"), "go\n")?;
        let _snap2 = s4_wait_run(&runtime, &host, &run, Duration::from_secs(90), |s| {
            let p = &s["projection"]["progress"];
            p["candidate_id"].as_str().is_some_and(|cid| cid != cand_h1)
                && p["requirements_accepted"].as_i64() == Some(1)
                && p["issues_open"].as_i64() == Some(1)
                && p["issues_reopened"].as_i64() == Some(1)
        })?;
        // Zero in-flight attempts in RUNNING is momentary: ADR-031 C can still start STALLED
        // supervision. Settle that producer, as test_014_04 does, before recording the held H2.
        s4_wait_query(
            &world,
            &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
            |state| state == "BLOCKED",
            "stall supervision must settle before H2",
        )?;
        s4_await_quiescent(&world, &run, None, 2, true)?;
        let h2_hold = S4Hold::capture(&world, &run)?;

        // Independent DB oracle for H2 (never read from getRun).
        let h2_db: i64 = world
            .query("SELECT coalesce(max(seq), 0) FROM events")?
            .parse()?;
        let h2_run_seq: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        h2_hold.check()?;
        assert_eq!(h2_hold.max_seq, h2_db);
        assert_eq!(h2_hold.run_seq, h2_run_seq);
        assert!(h2_db > h1_db, "H2={h2_db} must advance past H1={h1_db}");
        assert!(
            h2_run_seq > h1_run_seq,
            "H2 run seq={h2_run_seq} must advance past H1 run seq={h1_run_seq}"
        );
        let cand_h2 = world.query(&format!(
            "SELECT candidate_id FROM candidates WHERE run_id = '{run}' ORDER BY rowid DESC LIMIT 1"
        ))?;
        assert_ne!(
            cand_h2, cand_h1,
            "candidate must update from {cand_h1} to {cand_h2}"
        );
        let iter_h2: i64 = world
            .query(&format!(
                "SELECT CAST(used_value AS INTEGER) FROM budgets WHERE scope_kind='run' AND scope_id='{run}' AND kind='iterations'"
            ))?
            .parse()?;
        assert!(
            iter_h2 > iter_h1,
            "iterations must advance {iter_h1} -> {iter_h2}"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM issues WHERE run_id='{run}' AND state='REOPENED'"
            ))?,
            "1"
        );

        // The still-attached pty3 must display H2's facts at or beyond the last refresh event.
        // All of its frames stay in cap3 for the single-H judge. The final supervisor.horizon
        // is Timeline-only, so an exact settled snapshot is obtained separately by reattaching.
        s4_wait_live_snapshot(&h2_hold, &pty3, "pty3 H2")?;
        cap3.freeze(&pty3);
        cap3.seq_at = watch3.finish(&world)?;
        signal(&child3, Signal::TERM)?;
        assert_eq!(exit_within(&mut child3, WAIT)?.code(), Some(143));
        pty3.drained(WAIT)?;
        let mut cap4 = S4Frames::begin(32, 180);
        cap4.caught_at = Some((h2_db, h2_run_seq));
        let mut pty4 = Pty::new(32, 180)?;
        let watch4 = S4SeqWatch::start(&world.db(), &run, pty4.len_probe())?;
        let mut child4 = world.hoh_pty(&pty4, &["attach", &run])?;

        // Verify WHOLE frame at H2: exact H2, updated candidate, reopened issue, updated budget,
        // and independent Timeline last_applied_seq.
        let frame_h2 = h2_hold.screen_until(&pty4, 32, 180, Duration::from_secs(20), |s| {
            s4_statusline_h(s) == Some(h2_db)
                && status_seq(s) == Some(h2_run_seq)
                && s.contains(&format!("candidate {cand_h2}"))
                && s.contains("1/1 accepted")
                && s.contains("blocked=0 open=1 reopened=1")
                && s.contains(&format!("budget iterations {iter_h2}/5"))
        })?;
        assert!(
            !frame_h2.contains(&cand_h1),
            "H2 frame must not mix old H1 candidate {cand_h1} with H2:\n{frame_h2}"
        );
        let page_h2 = h2_hold.status_page(&mut pty4, 32, 180)?;
        assert!(
            page_h2.contains(&format!(
                "snapshot_h {h2_db} · last_applied_seq {h2_run_seq}"
            )),
            "Status page at H2 must show exact snapshot_h {h2_db} · last_applied_seq {h2_run_seq}:\n{page_h2}"
        );
        assert!(
            page_h2.contains(&format!("candidate {cand_h2}"))
                && page_h2.contains("open 1")
                && page_h2.contains("reopened 1"),
            "Status page at H2 missing updated candidate/issue facts:\n{page_h2}"
        );
        h2_hold.screen_until(&pty4, 32, 180, WAIT, |s| {
            s.contains("blocked=0 open=1 reopened=1")
        })?;

        // Advance Timeline SSE with SendInput ASK and verify both exact H3 and Timeline last_applied_seq.
        s4_run_command(
            &runtime,
            &host,
            &run,
            "s4-01403-sse",
            "SendInput",
            json!({"text": "sse-advance-01403", "target_role": null, "input_kind": "ASK"}),
        )?;
        s4_await_quiescent(&world, &run, None, 2, true)?;
        let h3_hold = S4Hold::capture(&world, &run)?;
        let h3_db: i64 = world
            .query("SELECT coalesce(max(seq), 0) FROM events")?
            .parse()?;
        let h3_run_seq: i64 = world
            .query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?
            .parse()?;
        assert!(h3_run_seq > h2_run_seq, "SendInput must advance run seq");
        h3_hold.check()?;
        assert_eq!(h3_hold.max_seq, h3_db);
        assert_eq!(h3_hold.run_seq, h3_run_seq);

        // pty4 must itself refresh through SendInput's last refresh event and show H3's facts;
        // consuming the Timeline alone would let a frozen H2 snapshot pass (F6-100).
        s4_wait_live_snapshot(&h3_hold, &pty4, "pty4 H3")?;

        // supervisor.horizon advances Timeline but does not request getRun. Keep all frames
        // through the input's turn, then explicitly read the settled H3 with a real reattach.
        // This retains the exact H3 assertions without conflating H with last_applied_seq.
        cap4.freeze(&pty4);
        cap4.seq_at = watch4.finish(&world)?;
        signal(&child4, Signal::TERM)?;
        assert_eq!(exit_within(&mut child4, WAIT)?.code(), Some(143));
        pty4.drained(WAIT)?;
        let mut cap5 = S4Frames::begin(32, 180);
        cap5.caught_at = Some((h3_db, h3_run_seq));
        let mut pty5 = Pty::new(32, 180)?;
        let watch5 = S4SeqWatch::start(&world.db(), &run, pty5.len_probe())?;
        let mut child5 = world.hoh_pty(&pty5, &["attach", &run])?;

        let advanced = h3_hold.screen_until(&pty5, 32, 180, WAIT, |s| {
            status_seq(s) == Some(h3_run_seq) && s4_statusline_h(s) == Some(h3_db)
        })?;
        let page_h3 = h3_hold.status_page(&mut pty5, 32, 180)?;
        assert!(
            page_h3.contains(&format!(
                "snapshot_h {h3_db} · last_applied_seq {h3_run_seq}"
            )),
            "Status page at H3 must show exact snapshot_h {h3_db} · last_applied_seq {h3_run_seq}:\n{page_h3}\n{advanced}"
        );

        // Every delivered frame from the first H1 frame through this H3 frame. Status and progress
        // against that frame's own H; timeline `#seq` and last_applied_seq on their own ceiling.
        // Copy the bytes before TERM.
        cap5.freeze(&pty5);
        cap5.seq_at = watch5.finish(&world)?;
        s4_judge_single_h(
            &world,
            &run,
            &[cap, cap2, cap3, cap4, cap5],
            h1_db,
            h3_db,
            &S4HFacts {
                candidate: cand_h1.clone(),
                accepted: 1,
                total: 1,
                blocked: 0,
                open: 0,
                reopened: 0,
                iterations: iter_h1,
                run_seq: h1_run_seq,
            },
        )?;

        signal(&child5, Signal::TERM)?;
        assert_eq!(exit_within(&mut child5, WAIT)?.code(), Some(143));
        pty5.drained(WAIT)?;
        Ok(())
    })();
    let _ = std::fs::write(world.fakes().join("sample-d2.gate"), "go\n");
    let _ = std::fs::write(world.fakes().join("release-h2-d2.gate"), "go\n");
    let _ = std::fs::write(world.fakes().join("release-h2-reviewer.gate"), "go\n");
    let _ = std::fs::write(world.fakes().join("release-h2-qa.gate"), "go\n");
    drains.release();
    runtime.block_on(host.shutdown());
    outcome
}

// M4-T08 S1 is a direct PTY scenario using T07's harness, not another matrix-path registration.
#[test]
fn test_016_03_keys_completion_focus_save_restart_restore() -> R {
    keyboard::keybindings::test_016_03_keys_completion_focus_save_restart_restore()
}

#[test]
fn test_016_03_mode_order_and_ui_saves_preserve_host_identity() -> R {
    keyboard::keybindings::test_016_03_mode_order_and_ui_saves_preserve_host_identity()
}

#[test]
fn test_016_01_stream_refuses_sgr_38_5_6_semicolon() -> R {
    keyboard::stream::test_016_01_stream_refuses_sgr_38_5_6_semicolon()
}

#[test]
fn test_016_01_stream_refuses_sgr_38_5_6_colon() -> R {
    keyboard::stream::test_016_01_stream_refuses_sgr_38_5_6_colon()
}

#[test]
fn test_016_01_stream_refuses_sgr_90() -> R {
    keyboard::stream::test_016_01_stream_refuses_sgr_90()
}

#[test]
fn test_016_01_stream_refuses_sgr_100() -> R {
    keyboard::stream::test_016_01_stream_refuses_sgr_100()
}

#[test]
fn test_016_01_stream_refuses_select_then_reset() -> R {
    keyboard::stream::test_016_01_stream_refuses_select_then_reset()
}

#[test]
fn test_016_01_stream_refuses_every_other_colour_sgr_and_mouse_enable() -> R {
    keyboard::stream::test_016_01_stream_refuses_every_other_colour_sgr_and_mouse_enable()
}

#[test]
fn test_016_01_stream_allows_reset_noncolour_mouse_disable_and_osc() -> R {
    keyboard::stream::test_016_01_stream_allows_reset_noncolour_mouse_disable_and_osc()
}

#[test]
fn test_016_01_ctrl_r_recalls_without_send_then_explicit_enter_submits() -> R {
    keyboard::s3a::test_016_01_ctrl_r_recalls_without_send_then_explicit_enter_submits()
}

#[test]
fn test_016_01_ctrl_r_escape_restores_the_draft_and_sends_nothing() -> R {
    keyboard::s3a::test_016_01_ctrl_r_escape_restores_the_draft_and_sends_nothing()
}

#[test]
fn test_016_01_resume_without_a_choice_posts_nothing_and_a_choice_only_attaches() -> R {
    keyboard::s3a::test_016_01_resume_without_a_choice_posts_nothing_and_a_choice_only_attaches()
}

#[test]
fn test_016_01_each_explicit_control_is_one_command() -> R {
    keyboard::s3a::test_016_01_each_explicit_control_is_one_command()
}

// M4-T08 S3b: the palette's /resume entry (G2), the traversal of every registry action (siblings, Q4) and
// copy/conflict/restore (Q1), registered here like S3a's.
#[test]
fn test_016_01_palette_resume_keeps_the_draft_and_a_choice_only_attaches() -> R {
    keyboard::s3a::s3b::test_016_01_palette_resume_keeps_the_draft_and_a_choice_only_attaches()
}

#[test]
fn test_016_01_keyboard_traversal_no_colour_sgr_and_mouse_off() -> R {
    keyboard::s3a::s3b::test_016_01_keyboard_traversal_no_colour_sgr_and_mouse_off()
}

#[test]
fn test_016_01_keyboard_traversal_blocks_no_colour_sgr_and_mouse_off() -> R {
    keyboard::s3a::s3b::test_016_01_keyboard_traversal_blocks_no_colour_sgr_and_mouse_off()
}

#[test]
fn test_016_01_keyboard_traversal_timeline_keys_no_colour_sgr_and_mouse_off() -> R {
    keyboard::s3a::s3b::test_016_01_keyboard_traversal_timeline_keys_no_colour_sgr_and_mouse_off()
}

#[test]
fn s3bf1_d001_timeline_tail_shows_the_newest_event_selected() -> R {
    keyboard::s3a::s3b::s3bf1_d001_timeline_tail_shows_the_newest_event_selected()
}

#[test]
fn t08anc_r200_r201_a_detail_outlives_live_events_and_a_page_outlives_a_resize() -> R {
    keyboard::s3a::s3b::t08anc_r200_r201_a_detail_outlives_live_events_and_a_page_outlives_a_resize(
    )
}

#[test]
fn test_016_01_copy_conflict_refused_then_restore_defaults_y_copies() -> R {
    keyboard::s3a::s3b::test_016_01_copy_conflict_refused_then_restore_defaults_y_copies()
}
