//! The outer terminal as the release TUI driver sees it (M4-T10 S2-B; plan §4 P1): a vt100 0.18.1 screen fed with the
//! PTY master's bytes in the order they were read, and the predicates an input sample waits for. A predicate reads only
//! what the screen shows, by the TUI's documented layout (the top bar on the first row, the editor `> <line>` on the
//! row above the bottom row, the status line on the bottom row), never the TUI's internal state, so it holds for any
//! client that draws that layout.

use sha2::{Digest as _, Sha256};
use std::num::NonZeroU16;

/// The editor row's prompt (crates/hoh-client tui/app.rs paint_standard: `> ` then the draft's visible line).
pub const PROMPT: &str = "> ";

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
        // The layout needs a top bar, a body row, the editor and the status line.
        if size.cols < 20 || size.rows < 4 {
            return Err(format!("size {text:?}: at least 20x4"));
        }
        Ok(size)
    }

    pub fn name(self) -> String {
        format!("{}x{}", self.cols, self.rows)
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

    /// The terminal was resized (TIOCSWINSZ): the model takes the new size and is blank until the TUI draws, so no
    /// row of the old size can satisfy a predicate of the new one (the first frame of the new size is the TUI's).
    pub fn resize(&mut self, size: Size) -> Result<(), String> {
        self.parser
            .set_size(nonzero(size.rows)?, nonzero(size.cols)?);
        self.parser.process(b"\x1b[H\x1b[2J");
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

    /// The draft line the editor row shows: the text after the prompt, or None when the row is not the editor.
    pub fn editor_line(&self) -> Option<String> {
        let row = self.editor_row();
        if row == PROMPT.trim_end() {
            return Some(String::new());
        }
        row.strip_prefix(PROMPT).map(str::to_owned)
    }
}

/// The row the editor shows for a draft line: the prompt and the line, trailing blanks dropped as [`Screen::rows`]
/// drops them.
pub fn editor_text(line: &str) -> String {
    format!("{PROMPT}{line}").trim_end().to_owned()
}

/// What makes an input visible on the outer screen (plan §4 P1's table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    /// Character, Ctrl+J, Backspace, Enter: the editor row EQUALS the prompt and the expected line. A key the TUI took
    /// twice, or not at all, shows another text and never satisfies it.
    Editor(String),
    /// PageUp, PageDown: the transcript's top row (screen row `row`, which the plan knows for its size and layout)
    /// EQUALS the expected row.
    TopRow { row: usize, text: String },
    /// Resize: a frame of the new size: the top bar drawn, the editor row with the expected line on the row above the
    /// new bottom row, the status line on the new bottom row.
    Frame { size: Size, line: String },
}

impl Predicate {
    pub fn holds(&self, screen: &Screen) -> bool {
        match self {
            Predicate::Editor(line) => screen.editor_row() == editor_text(line),
            Predicate::TopRow { row, text } => screen.rows().get(*row) == Some(text),
            Predicate::Frame { size, line } => {
                let rows = screen.rows();
                screen.size() == *size
                    && rows.len() == usize::from(size.rows)
                    && rows.first().is_some_and(|top| !top.is_empty())
                    && rows.last().is_some_and(|status| !status.is_empty())
                    && screen.editor_row() == editor_text(line)
            }
        }
    }
}
