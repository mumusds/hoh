//! Debug builds only: the acceptance surface of AC-015-01 (DC-T07S4B2-STEP2 Amendment 3). It draws the slots a test
//! listed, frame by frame, with the product's own canvas, ratatui terminal, crossterm backend, [`terminal::Output`] and
//! way into and out of the terminal. There is no host, no run and no layout: a slot is a rectangle and a text.
//!
//! hoh's bytes go out unchanged. Between them, directly before every `MoveTo` and at the end of a draw, the terminal is
//! asked where its cursor is (`CSI 6n`), which moves nothing and changes no cell. The answers are read together after
//! the frame. Each frame is drawn over a blanked one, or the diff would leave out what two frames have in common.
//!
//! In the directory: `slots`, a line each, `frame row column width key ruler [height]`, where `key` is the text's code
//! points in hex joined by `-`, `ruler` is 1 when `|` follows the text and a `height` of more than one row has the canvas
//! break the text into rows; and `frames`, written here: a JSON line when hoh is
//! ready, then one a frame: what was sent for the blank frame and for the frame, and what was read. Every frame waits
//! for a line feed on the terminal; whatever is read before it, after the answers asked for, is in the next line's `late`.
//!
//! A frame's line also holds what the canvas claimed in each slot ([`claimed`]).

use super::{ClientEvent, Wait, canvas, code, hangup, require_width, terminal, wait};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::{Frame, Terminal};
use serde_json::json;
use std::cell::RefCell;
use std::io::{self, Stdin, Write};
use std::path::Path;
use std::time::Duration;

/// Optional per-frame intersections for the isolated corpus client only. The
/// test sends canonical observations, never a precomputed glyph or verdict.
/// No file (the normal corpus run), or a null index, uses the committed tables.
mod fixture {
    use crate::width::{Intersection, PathTable};
    use serde::Deserialize;
    use std::io;
    use std::path::Path;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Deserialize)]
    struct Set {
        platforms: Vec<String>,
        tables: Vec<serde_json::Value>,
    }

    #[derive(Deserialize)]
    struct Request {
        sets: Vec<Set>,
        frames: Vec<Option<usize>>,
    }

    struct Loaded {
        sets: Vec<Intersection>,
        frames: Vec<Option<usize>>,
    }

    static TABLES: OnceLock<Loaded> = OnceLock::new();
    static FRAME: AtomicUsize = AtomicUsize::new(usize::MAX);

    pub(super) fn load(dir: &Path) -> io::Result<()> {
        let data = match std::fs::read(dir.join("tables.json")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let Request { sets, frames } = serde_json::from_slice(&data)?;
        let mut loaded = Vec::new();
        for set in sets {
            let mut tables = Vec::new();
            for table in set.tables {
                let bytes = serde_json::to_vec(&table)?;
                tables.push(
                    PathTable::from_measurements_json(&bytes)
                        .map_err(|_| io::Error::other("invalid corpus observations"))?,
                );
            }
            let platforms = set.platforms.iter().map(String::as_str).collect::<Vec<_>>();
            let intersection = Intersection::of(&platforms, &tables)
                .map_err(|_| io::Error::other("incomplete corpus tables"))?;
            if !intersection.check_fallback().is_empty() {
                return Err(io::Error::other("invalid corpus fallback"));
            }
            loaded.push(intersection);
        }
        if frames.iter().flatten().any(|&i| i >= loaded.len()) {
            return Err(io::Error::other("unknown corpus table set"));
        }
        TABLES
            .set(Loaded {
                sets: loaded,
                frames,
            })
            .map_err(|_| io::Error::other("corpus tables already loaded"))
    }

    pub(super) fn select(frame: usize) -> io::Result<()> {
        if let Some(tables) = TABLES.get() {
            if frame >= tables.frames.len() {
                return Err(io::Error::other("missing corpus frame"));
            }
            FRAME.store(frame, Ordering::Relaxed);
        }
        Ok(())
    }

    pub(in crate::tui) fn selected() -> Option<&'static Intersection> {
        let tables = TABLES.get()?;
        let index = (*tables.frames.get(FRAME.load(Ordering::Relaxed))?)?;
        Some(&tables.sets[index])
    }
}

pub(super) use fixture::selected;

const ASK: &[u8] = b"\x1b[6n";

/// How long the terminal may be silent while it still owes an answer. The test counts what came.
const SILENCE: Duration = Duration::from_secs(2);

struct Slot {
    frame: usize,
    area: Rect,
    text: String,
}

pub(super) fn run(dir: &Path) -> u8 {
    if let Err(exit) = require_width(canvas::load(), |message| say!("hoh：{message}")) {
        return exit;
    }
    let (guard, entered) = terminal::enter(false);
    let drawn = entered.and_then(|()| draw(dir));
    let restored = guard.finish();
    match drawn.and(restored) {
        Ok(()) => 0,
        Err(e) => {
            terminal::settle();
            say!("hoh：{e}");
            code(ClientEvent::TerminalIo)
        }
    }
}

fn draw(dir: &Path) -> io::Result<()> {
    fixture::load(dir)?;
    let slots = slots(&std::fs::read_to_string(dir.join("slots"))?)?;
    let mut frames = std::fs::File::create(dir.join("frames"))?;
    let sent = RefCell::new(Vec::new());
    let mut terminal = Terminal::new(CrosstermBackend::new(Kept(&sent)))?;
    let mut out = terminal::Output::new()?;
    let stdin = io::stdin();
    frames.write_all(b"{\"ready\":true}\n")?;
    let mut late = until_step(&stdin)?;
    for frame in slots.chunk_by(|a, b| a.frame == b.frame) {
        fixture::select(frame[0].frame)?;
        let mut parts = Vec::new();
        let mut size = (0, 0);
        let mut heads = Vec::new();
        for slots in [&[], frame] {
            let drawn = terminal.draw(|frame| paint(frame, slots))?;
            size = (drawn.area.width, drawn.area.height);
            let of = |s: &Slot| json!([s.area.y, s.area.x, claimed(drawn.buffer, s.area)]);
            heads = slots.iter().map(of).collect();
            let bytes = asking(&sent.take());
            out.write_all(&bytes)?;
            out.flush()?;
            parts.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        let asked = parts.iter().map(|p| p.matches("\x1b[6n").count()).sum();
        let reports = answers(&stdin, asked)?;
        let line = json!({
            "frame": frame[0].frame, "size": size, "clear": parts[0], "items": parts[1],
            "heads": heads, "reports": reports, "late": late,
        });
        frames.write_all(format!("{line}\n").as_bytes())?;
        late = until_step(&stdin)?;
    }
    frames.write_all(format!("{}\n", json!({"end": true, "late": late})).as_bytes())
}

fn paint(frame: &mut Frame, slots: &[Slot]) {
    for slot in slots {
        let rows = match slot.area.height {
            1 => vec![slot.text.clone()],
            _ => canvas::rows(&slot.text, slot.area.width.into(), false),
        };
        let lines: Vec<Line> = rows.into_iter().map(Line::from).collect();
        canvas::lines(frame, slot.area, &lines, Style::default());
    }
}

/// The heads the canvas put into a slot, each with the columns it claimed for it.
///
/// These are the canvas's own numbers and the only ones it acts on: the place of the next head and what ratatui's diff
/// steps by. They are read from the frame it drew, not worked out here.
fn claimed(buffer: &Buffer, area: Rect) -> Vec<(&str, u16)> {
    let mut heads = Vec::new();
    for y in area.y..area.bottom() {
        let mut x = area.x;
        while x < area.right()
            && let Some(cell) = buffer.cell((x, y))
            && let CellDiffOption::ForcedWidth(columns) = cell.diff_option
        {
            heads.push((cell.symbol(), columns.get()));
            x += columns.get();
        }
    }
    heads
}

/// The backend's output, kept until the draw is complete: ratatui also flushes before its end.
struct Kept<'a>(&'a RefCell<Vec<u8>>);

impl Write for Kept<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `bytes` with a question directly before every `MoveTo` (`ESC [ row ; column H`) and at the end. No text the canvas
/// draws holds an ESC, so a `MoveTo` is found by its form.
fn asking(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for (at, byte) in bytes.iter().enumerate() {
        if *byte == 0x1b && moves(&bytes[at..]) {
            out.extend_from_slice(ASK);
        }
        out.push(*byte);
    }
    out.extend_from_slice(ASK);
    out
}

fn moves(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(b"\x1b[") else {
        return false;
    };
    rest.iter()
        .find(|b| !b.is_ascii_digit() && **b != b';')
        .is_some_and(|b| *b == b'H')
}

/// What came until `asked` answers did, or until the terminal was silent for [`SILENCE`].
fn answers(stdin: &Stdin, asked: usize) -> io::Result<String> {
    let mut got = Vec::new();
    while got.iter().filter(|b| **b == b'R').count() < asked {
        if !more(stdin, SILENCE, &mut got)? {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&got).into_owned())
}

/// What came before the line feed that asks for the next frame.
fn until_step(stdin: &Stdin) -> io::Result<String> {
    let mut got = Vec::new();
    while got.last() != Some(&b'\n') {
        more(stdin, SILENCE, &mut got)?;
    }
    got.pop();
    Ok(String::from_utf8_lossy(&got).into_owned())
}

/// Read once what the terminal has for us; false when nothing came within `limit`.
fn more(stdin: &Stdin, limit: Duration, got: &mut Vec<u8>) -> io::Result<bool> {
    match wait(stdin, limit, None)? {
        Wait::Input => {
            let mut buf = [0u8; 4096];
            let n = rustix::io::retry_on_intr(|| rustix::io::read(stdin, &mut buf))?;
            if n == 0 {
                return Err(hangup());
            }
            got.extend_from_slice(&buf[..n]);
            Ok(true)
        }
        Wait::Idle => Ok(false),
        Wait::Blocks | Wait::Events | Wait::Interrupted => Ok(true),
    }
}

fn slots(list: &str) -> io::Result<Vec<Slot>> {
    list.lines()
        .map(|line| {
            slot(line).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, format!("not a slot: {line}"))
            })
        })
        .collect()
}

fn slot(line: &str) -> Option<Slot> {
    let words: Vec<&str> = line.split(' ').collect();
    let (frame, row, column, width, key, ruler, height) = match words[..] {
        [frame, row, column, width, key, ruler] => (frame, row, column, width, key, ruler, "1"),
        [frame, row, column, width, key, ruler, height] => {
            (frame, row, column, width, key, ruler, height)
        }
        _ => return None,
    };
    let mut text = key
        .split('-')
        .map(|hex| u32::from_str_radix(hex, 16).ok().and_then(char::from_u32))
        .collect::<Option<String>>()?;
    match ruler {
        "0" => {}
        "1" => text.push('|'),
        _ => return None,
    }
    Some(Slot {
        frame: frame.parse().ok()?,
        area: Rect {
            x: column.parse().ok()?,
            y: row.parse().ok()?,
            width: width.parse().ok()?,
            height: height.parse().ok()?,
        },
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// hoh's bytes for two draws, as the backend got them and as they are sent.
    fn sent(list: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        let slots = slots(list).expect("slots");
        let kept = RefCell::new(Vec::new());
        let options = ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 40, 3)),
        };
        let backend = CrosstermBackend::new(Kept(&kept));
        let mut terminal = Terminal::with_options(backend, options).expect("terminal");
        [&slots[..], &[]]
            .into_iter()
            .map(|slots| {
                terminal.draw(|frame| paint(frame, slots)).expect("draw");
                let bytes = kept.take();
                let asking = asking(&bytes);
                (bytes, asking)
            })
            .collect()
    }

    /// Each slot's heads with the columns the canvas claimed for them, as they stand in the frame it drew: also where no
    /// ruler shows what it goes on at, and nothing for a slot without a text.
    #[test]
    fn t07s4b2c_the_columns_the_canvas_claimed_are_written_down() {
        let list = "0 0 4 10 4E2D 1\n0 1 4 10 600 0\n0 1 20 9 270A-1F3FB 1\n0 2 4 20 300 1\n";
        let slots = slots(list).expect("slots");
        let mut terminal =
            Terminal::new(ratatui::backend::TestBackend::new(40, 3)).expect("terminal");
        let drawn = terminal.draw(|frame| paint(frame, &slots)).expect("draw");
        let got: Vec<_> = slots
            .iter()
            .map(|s| claimed(drawn.buffer, s.area))
            .collect();
        assert_eq!(got[0], [("中", 2), ("|", 1)]);
        assert_eq!(got[1], [("\u{600}", 1)]);
        assert_eq!(got[2], [("✊🏻", 4), ("|", 1)]);
        let text: String = got[3].iter().map(|(text, _)| *text).collect();
        assert_eq!((text.as_str(), got[3].len()), ("<U+0300>|", 9));
        let empty = Rect::new(20, 0, 9, 1);
        assert_eq!(claimed(drawn.buffer, empty), []);
    }

    /// The questions are all that is added, one directly before each `MoveTo` and one at the end; the text is the
    /// canvas's: an item, or its ASCII fallback, and the ruler where it was asked for.
    #[test]
    fn t07s4b2c_only_the_questions_are_added_to_hohs_bytes() {
        let draws = sent("0 0 4 10 4E2D 1\n0 1 4 10 41 1\n0 2 4 20 300 1\n");
        for (bytes, asking) in &draws {
            let text = String::from_utf8(asking.clone()).expect("UTF-8");
            assert_eq!(text.replace("\x1b[6n", "").as_bytes(), bytes);
            let moves = text.matches('H').count();
            assert_eq!(text.matches("\x1b[6n").count(), moves + 1, "{text:?}");
            assert_eq!(text.matches("\x1b[6n\x1b[").count(), moves, "{text:?}");
            assert!(text.ends_with("\x1b[6n"), "{text:?}");
        }
        let items = String::from_utf8(draws[0].1.clone()).expect("UTF-8");
        let want = "\x1b[6n\x1b[1;5H中\x1b[6n\x1b[1;7H|\x1b[6n\x1b[2;5HA|\x1b[6n\x1b[3;5H<U+0300>|";
        assert!(items.starts_with(want), "{items:?}");
    }

    /// A slot of several rows holds its text in the rows the canvas breaks it into: a cluster one column too wide for
    /// the row moves whole, one that just fits stays, and the terminal is asked directly behind either.
    #[test]
    fn t07s4b2d_a_slot_of_several_rows_is_broken_by_the_canvas() {
        let line = "78-78-78-78-78-4E2D-7C 0 2";
        for (width, want) in [
            (
                6,
                "\x1b[6n\x1b[1;1Hxxxxx\x1b[6n\x1b[2;1H中\x1b[6n\x1b[2;3H|",
            ),
            (7, "\x1b[6n\x1b[1;1Hxxxxx中\x1b[6n\x1b[2;1H|"),
        ] {
            let draws = sent(&format!("0 0 0 {width} {line}\n"));
            let items = String::from_utf8(draws[0].1.clone()).expect("UTF-8");
            assert!(items.starts_with(want), "{width} columns: {items:?}");
        }
    }

    #[test]
    fn t07s4b2c_a_line_that_is_no_slot_is_refused() {
        for line in [
            "",
            "0 0 4 80 41",
            "0 0 4 80 41 2",
            "0 0 4 80 D800 1",
            "0 0 4 80 41 1 ",
        ] {
            assert!(slots(&format!("{line}\n")).is_err(), "{line:?}");
        }
    }
}
