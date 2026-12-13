//! The outer terminal as the release TUI driver sees it (M4-T10 S2-B; plan §4 P1; DC-T10S2B-OBS O2, O3): a vt100 0.18.1
//! screen fed with the PTY master's bytes in the order they were read, and the predicates an input sample waits for. A
//! predicate reads only what the screen shows, by the TUI's standard layout (crates/hoh-client/src/tui/app.rs
//! plan_frame:6458-6466: the top bar on the first row, the editor `> <line>` on the row above the bottom row, the status
//! line on the bottom row; paint_standard:6596-6759), never the TUI's internal state.
//!
//! Completed frame (O2): every predicate also requires the cursor where the TUI leaves it after a frame: on the editor
//! row at column = prompt width + display width of the draft's visible line (paint_standard:6751-6758, the column from
//! tui/editor.rs view:123-142). Ratatui moves the cursor there last, after every cell of the frame, so a frame cut in
//! the middle (the cursor still on a cell it drew, or a CSI not yet complete) does not satisfy it, and `ab` and `ab `
//! (one row text, trailing blanks trimmed) are told apart by the column. The typed text is printable ASCII (O5), one
//! cell per character.

use sha2::{Digest as _, Sha256};
use std::num::NonZeroU16;

/// The editor row's prompt (crates/hoh-client/src/tui/app.rs paint_standard:6654: `> ` then the draft's visible line).
pub const PROMPT: &str = "> ";
/// The top bar's fixed text (app.rs paint_standard:6617-6621: `{layout} HoH {sep} {project} {sep} 模式 {mode} ...`).
pub const TOP_TOKENS: [&str; 2] = ["HoH", "模式"];
/// The status line's fixed text with a Run attached (app.rs paint_standard:6692-6697: ` {mode} {sep} 事件 {events}
/// {dot} #{last}`).
pub const STATUS_TOKENS: [&str; 2] = ["事件", "#"];
/// The standard layout's least size (app.rs plan_frame:6374: narrower than 80 or lower than 12 is the compact frame).
pub const MIN_COLS: u16 = 80;
pub const MIN_ROWS: u16 = 12;

/// A terminal size as the plan names it: `<cols>x<rows>` (judge.TERMINAL_SIZES: `80x24`, `180x40`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    pub fn parse(text: &str) -> Result<Size, String> {
        let (cols, rows) = text
            .split_once('x')
            .ok_or_else(|| format!("size {text:?}: <cols>x<rows>"))?;
        let size = Size {
            cols: cols.parse().map_err(|e| format!("size {text:?}: {e}"))?,
            rows: rows.parse().map_err(|e| format!("size {text:?}: {e}"))?,
        };
        // The predicates read the standard layout: a top bar, the body, the editor and the status line.
        if size.cols < MIN_COLS || size.rows < MIN_ROWS {
            return Err(format!(
                "size {text:?}: at least {MIN_COLS}x{MIN_ROWS} (the standard layout)"
            ));
        }
        Ok(size)
    }

    pub fn name(self) -> String {
        format!("{}x{}", self.cols, self.rows)
    }

    /// The editor row (0-based): the row above the bottom row.
    pub fn editor_row(self) -> u16 {
        self.rows - 2
    }

    /// Where the TUI leaves the cursor after a frame whose draft line is `line` (ASCII: one cell per character).
    pub fn cursor_after(self, line: &str) -> (u16, u16) {
        let column = PROMPT.len() + line.len();
        (
            self.editor_row(),
            u16::try_from(column).unwrap_or(u16::MAX).min(self.cols - 1),
        )
    }
}

fn nonzero(n: u16) -> Result<NonZeroU16, String> {
    NonZeroU16::new(n).ok_or_else(|| "a terminal has at least one row and column".to_owned())
}

/// The driver's model of the outer screen.
pub struct Screen {
    parser: vt100::Parser,
    size: Size,
}

impl Screen {
    pub fn new(size: Size) -> Result<Screen, String> {
        Ok(Screen {
            parser: vt100::Parser::new(nonzero(size.rows)?, nonzero(size.cols)?, 0),
            size,
        })
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    /// The terminal was resized (TIOCSWINSZ): the parser takes the new size and keeps what it shows (O3: the driver
    /// never clears its model; the frame of the new size is recognised by its own content, not by a blank screen).
    pub fn resize(&mut self, size: Size) -> Result<(), String> {
        self.parser
            .set_size(nonzero(size.rows)?, nonzero(size.cols)?);
        self.size = size;
        Ok(())
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Each row's text without its trailing blanks.
    pub fn rows(&self) -> Vec<String> {
        self.parser
            .screen()
            .rows(0, self.size.cols)
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    /// (row, column) of the cursor.
    pub fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// sha256 of the size and the rows' text, for the screen record (an audit of what each frame showed).
    pub fn hash(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(self.size.name().as_bytes());
        for row in self.rows() {
            digest.update(b"\n");
            digest.update(row.as_bytes());
        }
        digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// The editor row (the row above the bottom row) exactly as shown.
    pub fn editor_row(&self) -> String {
        let rows = self.rows();
        rows.get(rows.len().saturating_sub(2))
            .cloned()
            .unwrap_or_default()
    }

    /// What a check compares: the editor row, the cursor, the top and bottom rows.
    pub fn state(&self) -> serde_json::Value {
        let rows = self.rows();
        let (row, col) = self.cursor();
        serde_json::json!({"editor": self.editor_row(), "cursor": [row, col],
                           "top": rows.first(), "status": rows.last(), "size": self.size.name()})
    }
}

/// The row the editor shows for a draft line: the prompt and the line, trailing blanks dropped as [`Screen::rows`]
/// drops them.
pub fn editor_text(line: &str) -> String {
    format!("{PROMPT}{line}").trim_end().to_owned()
}

/// The editor row shows `line` and the cursor is where the TUI leaves it after a frame (O2's completed frame).
fn editor_done(screen: &Screen, line: &str) -> bool {
    screen.editor_row() == editor_text(line) && screen.cursor() == screen.size().cursor_after(line)
}

/// What makes an input visible on the outer screen (plan §4 P1's table; DC-T10S2B-OBS O2, O3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    /// Character, Ctrl+J, Backspace, Enter: the editor row EQUALS the prompt and the expected line, the cursor after
    /// it. A key the TUI took twice, or not at all, shows another text or column and never satisfies it.
    Editor(String),
    /// PageUp, PageDown: the transcript's top row (screen row `row`, which the plan knows for its size and layout)
    /// EQUALS the expected row, in a completed frame (the editor row with the draft's line and the cursor after it).
    TopRow {
        row: usize,
        text: String,
        line: String,
    },
    /// Resize (O3): in one parsed state of the new size, the top bar's fixed text on the first row, the status line's
    /// fixed text on the new bottom row, the editor row with the expected line and the cursor after it.
    Frame { size: Size, line: String },
}

impl Predicate {
    pub fn holds(&self, screen: &Screen) -> bool {
        match self {
            Predicate::Editor(line) => editor_done(screen, line),
            Predicate::TopRow { row, text, line } => {
                screen.rows().get(*row) == Some(text) && editor_done(screen, line)
            }
            Predicate::Frame { size, line } => {
                let rows = screen.rows();
                screen.size() == *size
                    && rows.len() == usize::from(size.rows)
                    && rows
                        .first()
                        .is_some_and(|top| TOP_TOKENS.iter().all(|t| top.contains(t)))
                    && rows
                        .last()
                        .is_some_and(|status| STATUS_TOKENS.iter().all(|t| status.contains(t)))
                    && editor_done(screen, line)
            }
        }
    }

    /// The expected state as a sample records it.
    pub fn text(&self) -> String {
        match self {
            Predicate::Editor(line) => editor_text(line),
            Predicate::TopRow { row, text, .. } => format!("row {row}: {text}"),
            Predicate::Frame { size, .. } => format!("frame {}", size.name()),
        }
    }
}

/// Frames of the TUI's standard layout for the driver's tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::{PROMPT, Size};
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span};
    use ratatui::widgets::Paragraph;
    use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};

    pub(crate) const TOP: &str = "布局 1 栏 │ HoH │ p │ 模式 build │ run r1";
    pub(crate) const STATUS: &str = " build │ 事件 1 · #1 │ Enter 发送 · Ctrl+C 清空/退出";

    /// One frame of the TUI's standard layout drawn by ratatui's crossterm backend (the TUI's own backend): the top
    /// bar, the editor `> <line>`, the status line, the cursor after the line (app.rs paint_standard).
    pub(crate) fn ratatui_frame(size: Size, line: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let area = Rect::new(0, 0, size.cols, size.rows);
        let mut t = Terminal::with_options(
            CrosstermBackend::new(&mut out),
            TerminalOptions {
                viewport: Viewport::Fixed(area),
            },
        )
        .unwrap();
        t.draw(|frame| {
            let bar = Style::new().fg(Color::Cyan).bg(Color::Blue);
            frame.render_widget(
                Paragraph::new(TOP).style(bar),
                Rect::new(0, 0, size.cols, 1),
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![Span::raw(PROMPT), Span::raw(line)])),
                Rect::new(0, size.rows - 2, size.cols, 1),
            );
            frame.render_widget(
                Paragraph::new(STATUS).style(bar),
                Rect::new(0, size.rows - 1, size.cols, 1),
            );
            let (row, col) = size.cursor_after(line);
            frame.set_cursor_position((col, row));
        })
        .unwrap();
        drop(t);
        out
    }

    /// The bytes one ratatui terminal writes, shared with the test (Send: a fake TUI thread draws).
    #[derive(Clone, Default)]
    pub(crate) struct Shared(pub(crate) std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The TUI's standard layout drawn frame after frame by ONE ratatui terminal over the crossterm backend (the
    /// TUI's own): the first draw is the whole frame, every later draw only the diff against the previous frame,
    /// each ending with ratatui's cursor placement (`CSI ?25h` then the CUP; ratatui-core 0.1.2
    /// src/terminal/render.rs:288-308). Row 1 is the transcript's top row; `mark` puts a styled blank cell on the
    /// editor row at that column (a cell whose update needs a cursor move of its own).
    pub(crate) struct Tui {
        out: Shared,
        term: Terminal<CrosstermBackend<Shared>>,
        size: Size,
    }

    impl Tui {
        pub(crate) fn new(size: Size) -> Tui {
            let out = Shared::default();
            let term = Terminal::with_options(
                CrosstermBackend::new(out.clone()),
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, size.cols, size.rows)),
                },
            )
            .unwrap();
            Tui { out, term, size }
        }

        pub(crate) fn draw(
            &mut self,
            top_row: &str,
            line: &str,
            events: u64,
            mark: Option<u16>,
        ) -> Vec<u8> {
            let size = self.size;
            self.term
                .draw(|frame| {
                    let bar = Style::new().fg(Color::Cyan).bg(Color::Blue);
                    frame.render_widget(
                        Paragraph::new(TOP).style(bar),
                        Rect::new(0, 0, size.cols, 1),
                    );
                    frame.render_widget(Paragraph::new(top_row), Rect::new(0, 1, size.cols, 1));
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![Span::raw(PROMPT), Span::raw(line)])),
                        Rect::new(0, size.rows - 2, size.cols, 1),
                    );
                    if let Some(col) = mark {
                        frame.render_widget(
                            Paragraph::new(" ").style(Style::new().bg(Color::Red)),
                            Rect::new(col, size.rows - 2, 1, 1),
                        );
                    }
                    frame.render_widget(
                        Paragraph::new(format!(
                            " build │ 事件 {events} · #{events} │ Enter 发送 · Ctrl+C 清空/退出"
                        ))
                        .style(bar),
                        Rect::new(0, size.rows - 1, size.cols, 1),
                    );
                    let (row, col) = size.cursor_after(line);
                    frame.set_cursor_position((col, row));
                })
                .unwrap();
            std::mem::take(
                &mut *self
                    .out
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        }
    }

    /// A redraw of the editor row with `line` and the cursor after it (the cells of one key's frame).
    pub(crate) fn editor(size: Size, line: &str) -> Vec<u8> {
        let (row, col) = size.cursor_after(line);
        format!(
            "\x1b[{};1H\x1b[2K{PROMPT}{line}\x1b[{};{}H",
            row + 1,
            row + 1,
            col + 1
        )
        .into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::ratatui_frame;
    use super::*;

    fn sizes() -> (Size, Size) {
        (
            Size::parse("80x24").unwrap(),
            Size::parse("180x40").unwrap(),
        )
    }

    /// O2: `ab` and `ab ` show one row text; the cursor's column tells them apart.
    #[test]
    fn t10s2b_editor_predicate_tells_ab_from_ab_space_by_the_cursor() {
        let (small, _) = sizes();
        for (line, other) in [("ab", "ab "), ("ab ", "ab")] {
            let mut s = Screen::new(small).unwrap();
            s.feed(&ratatui_frame(small, line));
            assert!(Predicate::Editor(line.into()).holds(&s), "{line:?}");
            assert!(
                !Predicate::Editor(other.into()).holds(&s),
                "{line:?} drawn, {other:?} accepted"
            );
        }
    }

    /// O2: a frame cut before the cursor returns to the editor row does not satisfy the editor predicate: the row
    /// text may already be there, the frame is not complete.
    #[test]
    fn t10s2b_editor_predicate_needs_the_frame_completed() {
        let (small, _) = sizes();
        let mut s = Screen::new(small).unwrap();
        s.feed(&ratatui_frame(small, "a"));
        // The key's cells drawn and the status row redrawn after them; the cursor still on the status row.
        s.feed(b"\x1b[23;4Hb\x1b[24;1H build");
        assert_eq!(s.editor_row(), "> ab");
        assert!(!Predicate::Editor("ab".into()).holds(&s));
        s.feed(b"\x1b[23;5H");
        assert!(Predicate::Editor("ab".into()).holds(&s));
    }

    /// O3: the frame of the new size is the TUI's frame: every prefix of ratatui's frame before its cursor move fails
    /// (the reviewer's 708-byte frame passed the old predicate at byte 463 with ` B` on the bottom row); a bottom row
    /// without the status line's fixed text, or a top row without the top bar's, never passes.
    #[test]
    fn t10s2b_frame_predicate_needs_the_whole_frame_of_the_new_size() {
        let (small, large) = sizes();
        let frame = ratatui_frame(large, "");
        let predicate = Predicate::Frame {
            size: large,
            line: String::new(),
        };
        let mut first_pass = None;
        let mut weak_pass = None;
        for cut in 1..=frame.len() {
            let mut s = Screen::new(small).unwrap();
            s.feed(&ratatui_frame(small, ""));
            s.resize(large).unwrap();
            s.feed(&frame[..cut]);
            let rows = s.rows();
            // The round-1 predicate: non-empty top and bottom rows, the editor row.
            if weak_pass.is_none()
                && rows.first().is_some_and(|r| !r.is_empty())
                && rows.last().is_some_and(|r| !r.is_empty())
                && s.editor_row() == ">"
            {
                weak_pass = Some(cut);
            }
            if first_pass.is_none() && predicate.holds(&s) {
                first_pass = Some(cut);
            }
        }
        let weak = weak_pass.expect("the round-1 predicate passes some prefix");
        assert!(weak < frame.len() - 10, "{weak} of {}", frame.len());
        // Ratatui's frame ends with its cursor move to the editor (`ESC[?25h ESC[39;3H`): only the whole frame passes.
        let first = first_pass.expect("the whole frame passes");
        assert_eq!(
            first,
            frame.len(),
            "the frame passed at byte {first} of {} before its end: {:?}",
            frame.len(),
            String::from_utf8_lossy(&frame[first..])
        );
        // The new size's frame with another bottom row: not the TUI's status line.
        let mut s = Screen::new(large).unwrap();
        s.feed(&frame);
        s.feed(b"\x1b[40;1H\x1b[2K B\x1b[39;3H");
        assert!(!predicate.holds(&s), "{:?}", s.rows().last());
        // The new size's frame with another top row: not the top bar's fixed text (a non-empty row is not enough).
        let mut s = Screen::new(large).unwrap();
        s.feed(&frame);
        s.feed(b"\x1b[1;1H\x1b[2K m4in:1\x1b[39;3H");
        assert!(!predicate.holds(&s), "{:?}", s.rows().first());
        // And the old size's frame, resized without a redraw: the bottom row of the new size is blank.
        let mut s = Screen::new(small).unwrap();
        s.feed(&ratatui_frame(small, ""));
        s.resize(large).unwrap();
        assert!(!predicate.holds(&s));
    }

    /// DC-T10S2B-OBS r2 F1 (R-300): ratatui's incremental frames (one terminal drawing frame after frame), fed byte by
    /// byte: a predicate holds only once the frame's end (`CSI ?25h` and the CUP after it) is parsed, never at a byte
    /// inside the diff where the cursor merely reaches the target (the reviewer's `ab` delta held at byte 8 of 56 with
    /// the status bar still `#1`), and never at a CUP inside the diff (a styled cell at the target column).
    #[test]
    fn t10s2b_fix2_an_incremental_frame_holds_only_at_its_frame_end() {
        use super::testing::Tui;
        let (small, _) = sizes();
        let mut tui = Tui::new(small);
        let mut s = Screen::new(small).unwrap();
        s.feed(&tui.draw("old", "a", 1, None));
        assert!(Predicate::Editor("a".into()).holds(&s));
        // (delta, predicate, why): the reviewer's three cases and a page whose diff moves the cursor to the target.
        let cases = [
            (
                tui.draw("old", "ab", 2, None),
                Predicate::Editor("ab".into()),
                "ab",
            ),
            (
                tui.draw("new", "abc", 3, None),
                Predicate::TopRow {
                    row: 1,
                    text: "new".into(),
                    line: "abc".into(),
                },
                "abc and the top row",
            ),
            (
                tui.draw("new", "abc ", 4, Some(6)),
                Predicate::Editor("abc ".into()),
                "abc (a styled cell at the target)",
            ),
            (
                tui.draw("newer", "abc ", 5, None),
                Predicate::TopRow {
                    row: 1,
                    text: "newer".into(),
                    line: "abc ".into(),
                },
                "a page with a CUP to the target inside its diff",
            ),
        ];
        for (delta, predicate, why) in cases {
            let mut first = None;
            for (n, b) in delta.iter().enumerate() {
                s.feed(std::slice::from_ref(b));
                if first.is_none() && predicate.holds(&s) {
                    first = Some(n + 1);
                }
            }
            assert_eq!(
                first,
                Some(delta.len()),
                "{why}: held at byte {first:?} of {}: {:?}",
                delta.len(),
                String::from_utf8_lossy(&delta)
            );
        }
    }
}
