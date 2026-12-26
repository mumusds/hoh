//! The outer terminal as the release TUI driver sees it (M4-T10 S2-B; plan §4 P1; DC-T10S2B-OBS O2, O3 and r2 F1, F2):
//! a vt100 0.18.1 screen fed with the PTY master's bytes in the order they were read, the frame ends it parsed, and the
//! predicates an input sample waits for. A predicate reads only what the screen shows, by the TUI's standard layout
//! (crates/hoh-client/src/tui/app.rs plan_frame:6458-6466: the top bar on the first row, the editor `> <line>` on the
//! row above the bottom row, the status line on the bottom row; paint_standard:6596-6759), never the TUI's internal
//! state.
//!
//! Frame end (r2 F1): the TUI draws only through ratatui's `Terminal::draw` (crates/hoh-client/src/tui.rs:1774 the
//! fullscreen terminal, :2454 its one draw site; the other `draw` calls, :2546, :2950, :2988, are on test backends;
//! terminal setup and teardown, crates/hoh-client/src/tui/terminal.rs:192-247, write no frame). `draw` ends in
//! `apply_buffer_with_cursor` (ratatui-core 0.1.2 src/terminal/render.rs:288-308): the buffer diff first (the crossterm
//! backend's `draw`, ratatui-crossterm 0.1.2 src/lib.rs:232-292, emits only MoveTo, colours, attributes and Print, never
//! a cursor-visibility sequence), then `show_cursor` and `set_cursor_position`, or `hide_cursor` when the frame sets no
//! cursor (src/lib.rs:294-311: `execute!` of crossterm 0.29.0 `Show` `CSI ?25h`, `Hide` `CSI ?25l`, `MoveTo`
//! `CSI <row>;<col>H`). So a frame ends when the parser has consumed `CSI ?25h` and the next CUP, or `CSI ?25l`. The
//! screen counts frame ends and keeps the state at the last one ([`Frame`]); every predicate is evaluated on a frame end
//! only, never on a parser state inside a diff, where the cursor can reach the target before the frame is drawn (the
//! reviewer's `ab` delta: byte 8 of 56, the status bar still the previous frame's). Bytes before the first frame end
//! (terminal setup) are never a frame.
//!
//! The editor predicate keeps O2's cursor rule, read at the frame end's CUP: on the editor row at column = prompt width +
//! display width of the draft's visible line (paint_standard:6751-6758, the column from tui/editor.rs view:123-142), so
//! `ab` and `ab ` (one row text, trailing blanks trimmed) are told apart. The typed text is printable ASCII (O5), one
//! cell per character.
//!
//! A frame of the new size (r2 F2): ratatui's `autoresize` (called first in every `draw`, render.rs:189-204) calls
//! `resize` when the backend's size differs from the last one (src/terminal/resize.rs:64-73), and `resize` calls
//! `clear_viewport` (resize.rs:23-55), which for the TUI's fullscreen viewport is `clear_region(ClearType::All)`
//! (src/terminal/buffers.rs:158-174), crossterm 0.29.0 `Clear(All)`: `CSI 2J` (src/terminal.rs:346); a horizontal
//! shrink sends one more `CSI 2J` before it (resize.rs:41-45). A resize to the size the terminal already has redraws
//! nothing. The screen counts the `CSI 2J` it parsed; a resize is seen only at a frame end after a clear parsed after
//! the TIOCSWINSZ.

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

/// How a frame ended (DC-T10S2B-OBS r3 F3): ratatui's draw ends with `CSI ?25h` and the cursor's CUP when it shows the
/// cursor, or with `CSI ?25l` when it hides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    ShowCup,
    Hide,
}

impl End {
    pub fn name(self) -> &'static str {
        match self {
            End::ShowCup => "show_cup",
            End::Hide => "hide",
        }
    }
}

/// The screen at one frame end (F1): what every predicate reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The frame end's number (1 = the first frame end the screen parsed).
    pub index: u64,
    pub size: Size,
    /// Each row's text without its trailing blanks.
    pub rows: Vec<String>,
    /// (row, column) of the cursor: the frame end's CUP (at a hidden-cursor end, wherever the draw left it).
    pub cursor: (u16, u16),
    /// The `CSI 2J` the screen had parsed before this frame end (F2).
    pub clears: u64,
    /// How the frame ended (r3 F3, R-409): only a shown cursor's CUP places the editor's cursor.
    pub end: End,
}

impl Frame {
    /// The editor row (the row above the bottom row) exactly as shown.
    pub fn editor_row(&self) -> String {
        self.rows
            .get(self.rows.len().saturating_sub(2))
            .cloned()
            .unwrap_or_default()
    }

    /// The seq of the newest event the client applied, as the status row's own field says it (S3-A R1): ` <mode> │ 事件 N · #S `
    /// or `已载入事件` (app.rs draws it at the row's start and goes on after it, so a blank follows the number). None: no such
    /// field, or one the row's end cut. No other row, and nothing else in this one, is ever read for it.
    pub fn event_seq(&self) -> Option<u64> {
        let number = |s: &str| {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<u64>().ok())?
        };
        let (mode, rest) = self.rows.last()?.strip_prefix(' ')?.split_once(" │ ")?;
        if mode.is_empty() || mode.contains(' ') {
            return None;
        }
        let field = rest.strip_prefix("已载入").unwrap_or(rest);
        let (count, rest) = field.strip_prefix("事件 ")?.split_once(" · #")?;
        number(count)?;
        number(rest.split_once(' ')?.0)
    }

    /// The frame as the tests read it: its index, size, every row, the cursor, the rows a check compares.
    #[cfg(test)]
    pub fn state(&self) -> serde_json::Value {
        serde_json::json!({"frame_index": self.index, "size": self.size.name(), "rows": self.rows,
                           "cursor": [self.cursor.0, self.cursor.1], "editor": self.editor_row(),
                           "top": self.rows.first(), "status": self.rows.last(), "clears": self.clears,
                           "end": self.end.name()})
    }
}

/// Where the byte scanner is in an escape sequence (F1, F2: only the CSI sequences that end a frame or clear it count;
/// everything else goes to vt100 unchanged).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scan {
    Ground,
    Escape,
    Csi(Vec<u8>),
}

/// The driver's model of the outer screen.
pub struct Screen {
    parser: vt100::Parser,
    size: Size,
    scan: Scan,
    /// `CSI ?25h` parsed, its CUP not yet.
    shown: bool,
    frames: u64,
    clears: u64,
    last: Option<Frame>,
    /// The bytes fed so far, and the printable bytes outside every escape sequence since [`Screen::text`] last took
    /// them (None: not kept; only the driver's dry replay scans them, DC-T10S2B-OBS r6 C1.3).
    fed: u64,
    text: Option<Vec<u8>>,
    /// The start of a UTF-8 scalar the bytes fed so far end inside (FLAKE-96), held back from vt100 until the bytes
    /// after it are fed: vt100 0.18.1's parser, vte 0.15.0, completes a scalar cut across two `process` calls but then
    /// skips the scalars after it in its 4-byte window (src/lib.rs advance_partial_utf8:692-701: it returns the window's
    /// valid length, not the completed scalar's), and prints a cut C1 control it executes whole. So vt100 parses every
    /// scalar from one call, and the screen is the same however the reads cut the stream (B6).
    carry: Vec<u8>,
}

/// What a CSI sequence is to the frame model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Csi {
    Show,
    Hide,
    Cup,
    ClearAll,
    Other,
}

fn csi(params: &[u8], last: u8) -> Csi {
    match (params, last) {
        (b"?25", b'h') => Csi::Show,
        (b"?25", b'l') => Csi::Hide,
        (b"2", b'J') => Csi::ClearAll,
        (p, b'H') if p.iter().all(|b| b.is_ascii_digit() || *b == b';') => Csi::Cup,
        _ => Csi::Other,
    }
}

impl Screen {
    pub fn new(size: Size) -> Result<Screen, String> {
        Ok(Screen {
            parser: vt100::Parser::new(nonzero(size.rows)?, nonzero(size.cols)?, 0),
            size,
            scan: Scan::Ground,
            shown: false,
            frames: 0,
            clears: 0,
            last: None,
            fed: 0,
            text: None,
            carry: Vec::new(),
        })
    }

    /// Keep the printable bytes of what is fed from now on for [`Screen::text`].
    pub fn keep_text(&mut self) {
        self.text = Some(Vec::new());
    }

    /// The printable bytes fed since the last call (the text the parser printed, in its order, whatever escape
    /// sequences stood between two of them and whatever it erased later).
    pub fn text(&mut self) -> Vec<u8> {
        self.text.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Feed bytes as read: every frame end inside them is parsed up to its last byte, then the screen at that frame
    /// end is kept ([`Screen::frame`]) and returned, in order; the bytes after the last frame end are parsed too (a
    /// frame not yet ended, never evaluated) but for the start of a UTF-8 scalar they end inside, parsed with the next
    /// bytes fed (FLAKE-96).
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Frame> {
        self.feed_each(bytes, &mut |_, _, _| {})
    }

    /// [`Screen::feed`], `each` called at every frame end with the bytes fed up to its last byte, the frame and the
    /// parser's whole state there (the replay's metamorphic check compares every cell, r6 B6).
    pub fn feed_each(
        &mut self,
        bytes: &[u8],
        each: &mut dyn FnMut(u64, &Frame, &vt100::Screen),
    ) -> Vec<Frame> {
        let mut ended = Vec::new();
        let mut from = 0;
        for (at, &b) in bytes.iter().enumerate() {
            if let Some(end) = self.scan_byte(b) {
                self.process(&bytes[from..=at], false);
                from = at + 1;
                self.frames += 1;
                let frame = self.snapshot(end);
                each(self.fed + from as u64, &frame, self.parser.screen());
                self.last = Some(frame.clone());
                ended.push(frame);
            }
        }
        self.process(&bytes[from..], true);
        self.fed += bytes.len() as u64;
        ended
    }

    /// `bytes` to vt100 after the start of a scalar held back; at the end of a feed (`last`) the start of a scalar the
    /// bytes end inside is held back in turn (a frame end's last byte ends no scalar).
    fn process(&mut self, bytes: &[u8], last: bool) {
        let joined = (!self.carry.is_empty())
            .then(|| [std::mem::take(&mut self.carry).as_slice(), bytes].concat());
        let all = joined.as_deref().unwrap_or(bytes);
        let (now, later) = all.split_at(all.len() - if last { cut_scalar(all) } else { 0 });
        self.parser.process(now);
        self.carry = later.to_vec();
    }

    /// One byte through the scanner: how it ends a frame, when it does.
    fn scan_byte(&mut self, b: u8) -> Option<End> {
        match (&mut self.scan, b) {
            // CAN and SUB abort a sequence; ESC starts another.
            (_, 0x18 | 0x1a) => self.scan = Scan::Ground,
            (_, 0x1b) => self.scan = Scan::Escape,
            (Scan::Escape, b'[') => self.scan = Scan::Csi(Vec::new()),
            (Scan::Escape, _) => self.scan = Scan::Ground,
            (Scan::Csi(params), 0x20..=0x3f) => {
                if params.len() < 32 {
                    params.push(b);
                }
            }
            (Scan::Csi(params), 0x40..=0x7e) => {
                let kind = csi(params, b);
                self.scan = Scan::Ground;
                match kind {
                    Csi::Show => self.shown = true,
                    Csi::Hide => {
                        self.shown = false;
                        return Some(End::Hide);
                    }
                    Csi::Cup if self.shown => {
                        self.shown = false;
                        return Some(End::ShowCup);
                    }
                    Csi::ClearAll => self.clears += 1,
                    Csi::Cup | Csi::Other => {}
                }
            }
            // C0 controls inside a CSI are executed, the sequence goes on; the ground state holds text.
            (Scan::Csi(_), _) => {}
            (Scan::Ground, _) => {
                if let Some(text) = self.text.as_mut().filter(|_| b >= 0x20) {
                    text.push(b);
                }
            }
        }
        None
    }

    fn snapshot(&self, end: End) -> Frame {
        Frame {
            index: self.frames,
            size: self.size,
            rows: self.rows(),
            cursor: self.cursor(),
            clears: self.clears,
            end,
        }
    }

    /// The screen at the last frame end; None before the first.
    pub fn frame(&self) -> Option<&Frame> {
        self.last.as_ref()
    }

    /// The `CSI 2J` parsed so far (F2).
    pub fn clears(&self) -> u64 {
        self.clears
    }

    /// The terminal was resized (TIOCSWINSZ): the parser takes the new size and keeps what it shows (O3: the driver
    /// never clears its model; the frame of the new size is recognised by its clear and its own content).
    pub fn resize(&mut self, size: Size) -> Result<(), String> {
        self.parser
            .set_size(nonzero(size.rows)?, nonzero(size.cols)?);
        self.size = size;
        Ok(())
    }

    /// Each row's text as the parser holds it now (inside a frame too), without its trailing blanks.
    pub fn rows(&self) -> Vec<String> {
        self.parser
            .screen()
            .rows(0, self.size.cols)
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    /// (row, column) of the cursor as the parser holds it now.
    pub fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// The editor row (the row above the bottom row) as parsed now.
    #[cfg(test)]
    pub fn editor_row(&self) -> String {
        let rows = self.rows();
        rows.get(rows.len().saturating_sub(2))
            .cloned()
            .unwrap_or_default()
    }
}

/// The length of the start of a UTF-8 scalar `bytes` end inside, 0 when they end with a whole scalar or an invalid
/// sequence: the one suffix of at most 3 bytes that is the start of a valid scalar and no more (`str::from_utf8` stops
/// at its first byte with no error length: the bytes ended inside it). In text these are the bytes vte would keep for
/// its next call (src/lib.rs advance_ground:653-660); inside an escape sequence vte keeps none, and holding them back
/// only delays them.
fn cut_scalar(bytes: &[u8]) -> usize {
    (1..=bytes.len().min(3))
        .rev()
        .find(|&n| {
            std::str::from_utf8(&bytes[bytes.len() - n..])
                .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
        })
        .unwrap_or(0)
}

/// The row the editor shows for a draft line: the prompt and the line, trailing blanks dropped as [`Screen::rows`]
/// drops them.
pub fn editor_text(line: &str) -> String {
    format!("{PROMPT}{line}").trim_end().to_owned()
}

/// At this frame end the editor row shows `line` and the cursor is where the TUI leaves it (O2, read at F1's CUP).
fn editor_done(frame: &Frame, line: &str) -> bool {
    frame.editor_row() == editor_text(line) && frame.cursor == frame.size.cursor_after(line)
}

/// What makes an input visible on the outer screen (plan §4 P1's table; DC-T10S2B-OBS O2, O3; r2 F1, F2), always at a
/// frame end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    /// Character, Ctrl+J, Backspace, Enter: the editor row EQUALS the prompt and the expected line, the cursor after
    /// it. A key the TUI took twice, or not at all, shows another text or column and never satisfies it.
    Editor(String),
    /// PageUp, PageDown: the transcript's top row (screen row `row`, which the plan knows for its size and layout)
    /// EQUALS the expected row, the editor row with the draft's line and the cursor after it.
    TopRow {
        row: usize,
        text: String,
        line: String,
    },
    /// A frame of `size` (O3, F2): the top bar's fixed text on the first row, the status line's fixed text on the new
    /// bottom row, the editor row with the expected line and the cursor after it; for a resize (`after_clear`: the
    /// `CSI 2J` count at the TIOCSWINSZ) only at a frame end after a later clear. The first screen has no clear (the
    /// TUI's first draw resizes nothing).
    Frame {
        size: Size,
        line: String,
        after_clear: Option<u64>,
    },
    /// Ctrl+C on an empty draft: the menu is open with the terminal's cursor on this choice.
    Choice(String),
}

/// The title of the TUI's menu (app.rs draw_menu; its last blank does not fit the panel).
const MENU: [&str; 2] = ["┌ Enter 选择 ", " Esc 返回┐"];

/// The choice of the open menu that is selected, by both of its marks: the `> ` before the label and the terminal's cursor on
/// that very `>`, below a row with the menu's title. None: no menu, or its two marks do not agree.
pub fn menu_choice(frame: &Frame) -> Option<&str> {
    use unicode_width::UnicodeWidthChar as _;
    if frame.end != End::ShowCup {
        return None;
    }
    let (row, col) = (usize::from(frame.cursor.0), usize::from(frame.cursor.1));
    let title = frame.rows[..row.min(frame.rows.len())]
        .iter()
        .any(|r| MENU.iter().all(|t| r.contains(t)));
    let text = frame.rows.get(row).filter(|_| title)?;
    let mut at = 0;
    let (byte, _) = text.char_indices().find(|(_, c)| {
        let here = at == col;
        at += c.width().unwrap_or(0);
        here
    })?;
    let (label, _) = text[byte..].strip_prefix("> ")?.split_once('│')?;
    Some(label.trim_end())
}

impl Predicate {
    /// Holds at the screen's last frame end (F1).
    pub fn holds(&self, screen: &Screen) -> bool {
        screen.frame().is_some_and(|frame| self.holds_at(frame))
    }

    /// Holds at this frame end. Every predicate places the editor's cursor, so only a frame that ended with the shown
    /// cursor's CUP can satisfy one (r3 F3, R-409: at a hidden-cursor end the cursor is wherever the draw left it).
    pub fn holds_at(&self, frame: &Frame) -> bool {
        if frame.end != End::ShowCup {
            return false;
        }
        match self {
            Predicate::Editor(line) => editor_done(frame, line),
            Predicate::TopRow { row, text, line } => {
                frame.rows.get(*row) == Some(text) && editor_done(frame, line)
            }
            Predicate::Frame {
                size,
                line,
                after_clear,
            } => {
                after_clear.is_none_or(|n| frame.clears > n)
                    && frame.size == *size
                    && frame.rows.len() == usize::from(size.rows)
                    && frame
                        .rows
                        .first()
                        .is_some_and(|top| TOP_TOKENS.iter().all(|t| top.contains(t)))
                    && frame
                        .rows
                        .last()
                        .is_some_and(|status| STATUS_TOKENS.iter().all(|t| status.contains(t)))
                    && editor_done(frame, line)
            }
            Predicate::Choice(label) => menu_choice(frame) == Some(label),
        }
    }

    /// The expected state as the input's line records it: the editor row with the draft's line untrimmed (R-306: the
    /// cursor after it follows from the size and the line), the transcript row, or the size of the frame.
    pub fn text(&self) -> String {
        match self {
            Predicate::Editor(line) => format!("{PROMPT}{line}"),
            Predicate::TopRow { row, text, .. } => format!("row {row}: {text}"),
            Predicate::Frame { size, .. } => format!("frame {}", size.name()),
            Predicate::Choice(label) => format!("menu {label}"),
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
            self.draw_with(top_row, line, events, mark, true)
        }

        /// A frame that sets no cursor: ratatui ends it with `CSI ?25l` (hide_cursor), no CUP (the reviewer's hide.log
        /// case, R-409).
        pub(crate) fn draw_hidden(&mut self, top_row: &str, line: &str, events: u64) -> Vec<u8> {
            self.draw_with(top_row, line, events, None, false)
        }

        fn draw_with(
            &mut self,
            top_row: &str,
            line: &str,
            events: u64,
            mark: Option<u16>,
            cursor: bool,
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
                    if cursor {
                        let (row, col) = size.cursor_after(line);
                        frame.set_cursor_position((col, row));
                    }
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

    /// The TUI's open menu (app.rs draw_menu: 24 columns, a row per choice), its mark and the terminal's cursor on choice `at`.
    pub(crate) fn menu(choices: &[&str], at: usize) -> Vec<u8> {
        use unicode_width::UnicodeWidthStr as _;
        let mut out = String::from("\x1b[10;29H┌ Enter 选择 · Esc 返回┐");
        for (i, choice) in choices.iter().enumerate() {
            let text = format!("{} {choice}", if i == at { ">" } else { " " });
            let blank = " ".repeat(22 - text.width());
            out.push_str(&format!("\x1b[{};29H│{text}{blank}│", 11 + i));
        }
        out.push_str(&format!("\x1b[?25h\x1b[{};30H", 11 + at));
        out.into_bytes()
    }

    /// A redraw of the editor row with `line` and the cursor after it (the cells of one key's frame), ending as
    /// ratatui ends a frame: `CSI ?25h` and the CUP (r2 F1).
    pub(crate) fn editor(size: Size, line: &str) -> Vec<u8> {
        let (row, col) = size.cursor_after(line);
        format!(
            "\x1b[{};1H\x1b[2K{PROMPT}{line}\x1b[?25h\x1b[{};{}H",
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

    /// S3-A R4: the choice is the one both marks are on, in an open menu alone.
    #[test]
    fn t10s3a_the_menus_choice_is_where_both_its_marks_are() {
        use super::testing::menu;
        const CHOICES: [&str; 3] = ["脱离", "保留运行并退出", "取消 Run"];
        let (small, _) = sizes();
        let shown = |bytes: &[&[u8]]| {
            let mut s = Screen::new(small).unwrap();
            s.feed(&ratatui_frame(small, ""));
            for b in bytes {
                s.feed(b);
            }
            let choice = s.frame().and_then(menu_choice).map(str::to_owned);
            for c in CHOICES {
                let held = Predicate::Choice(c.into()).holds(&s);
                assert_eq!(held, choice.as_deref() == Some(c), "{c}: {choice:?}");
            }
            choice
        };
        for (at, choice) in CHOICES.iter().enumerate() {
            assert_eq!(shown(&[&menu(&CHOICES, at)]).as_deref(), Some(*choice));
        }
        assert_eq!(shown(&[]), None, "no menu");
        // The mark on one row and the cursor on another, or in another column: no choice.
        for cursor in ["\x1b[?25h\x1b[12;30H", "\x1b[?25h\x1b[11;31H"] {
            let moved = shown(&[&menu(&CHOICES, 0), cursor.as_bytes()]);
            assert_eq!(moved, None, "{cursor:?}");
        }
        // The rows of a menu without its title are text of another panel.
        let untitled = shown(&[&menu(&CHOICES, 0), b"\x1b[10;1H\x1b[2K\x1b[?25h\x1b[11;30H"]);
        assert_eq!(untitled, None);
        // A frame that ended with the cursor hidden places nothing.
        assert_eq!(shown(&[&menu(&CHOICES, 0), b"\x1b[?25l"]), None);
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
        // r2 F1: the frame ends at ratatui's `CSI ?25h` and the CUP after it.
        s.feed(b"\x1b[?25h\x1b[23;5H");
        assert!(Predicate::Editor("ab".into()).holds(&s));
    }

    /// O3: the frame of the new size is the TUI's frame: every prefix of ratatui's frame before its cursor move fails
    /// (the reviewer's 708-byte frame passed the old predicate at byte 463 with ` B` on the bottom row); a bottom row
    /// without the status line's fixed text, or a top row without the top bar's, never passes.
    #[test]
    fn t10s2b_frame_predicate_needs_the_whole_frame_of_the_new_size() {
        let (small, large) = sizes();
        let frame = ratatui_frame(large, "");
        // r2 F2: this frame is drawn by a fresh terminal (no clear): the predicate without a clear to wait for.
        let predicate = Predicate::Frame {
            size: large,
            line: String::new(),
            after_clear: None,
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
        // r2 F1: each changed frame ends at `CSI ?25h` and the CUP.
        s.feed(b"\x1b[40;1H\x1b[2K B\x1b[?25h\x1b[39;3H");
        assert!(!predicate.holds(&s), "{:?}", s.rows().last());
        // The new size's frame with another top row: not the top bar's fixed text (a non-empty row is not enough).
        let mut s = Screen::new(large).unwrap();
        s.feed(&frame);
        s.feed(b"\x1b[1;1H\x1b[2K m4in:1\x1b[?25h\x1b[39;3H");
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

    /// DC-T10S2B-OBS r3 F3 (R-409, the reviewer's hide.log case): a frame that sets no cursor ends at `CSI ?25l` with
    /// the cursor wherever its last cell left it: here after `b`, at (22, 4), the column the editor predicate expects
    /// for `ab`. A Hide frame end keeps its type and never satisfies a predicate that reads the editor cursor; the next
    /// frame's `CSI ?25h` and CUP does.
    #[test]
    fn t10s2b_fix3_a_hide_frame_end_never_satisfies_a_cursor_predicate() {
        let (small, _) = sizes();
        let mut tui = super::testing::Tui::new(small);
        let mut s = Screen::new(small).unwrap();
        s.feed(&tui.draw("top", "a", 1, None));
        assert!(Predicate::Editor("a".into()).holds(&s));
        let hidden = tui.draw_hidden("top", "ab", 1);
        assert!(
            hidden.ends_with(b"\x1b[?25l") && !hidden.windows(6).any(|w| w == b"\x1b[?25h"),
            "{:?}",
            String::from_utf8_lossy(&hidden)
        );
        let frames = s.feed(&hidden);
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(
            (s.editor_row(), s.cursor()),
            ("> ab".to_owned(), small.cursor_after("ab")),
            "the hide.log state: the row and the cursor are the editor predicate's"
        );
        let page = Predicate::TopRow {
            row: 1,
            text: "top".into(),
            line: "ab".into(),
        };
        for p in [Predicate::Editor("ab".into()), page.clone()] {
            assert!(
                !p.holds_at(&frames[0]) && !p.holds(&s),
                "a Hide frame end satisfied {p:?}: {:?}",
                frames[0].state()
            );
        }
        assert_eq!(frames[0].state()["end"], "hide", "{:?}", frames[0].state());
        let shown = s.feed(&tui.draw("top", "ab", 1, None));
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(
            shown[0].state()["end"],
            "show_cup",
            "{:?}",
            shown[0].state()
        );
        assert!(Predicate::Editor("ab".into()).holds(&s) && page.holds(&s));
    }

    /// A frame end as a person reads it off the bytes: (the bytes fed at it, its number, how it ended, the size, the
    /// cursor, the clears before it, the rows that are not blank).
    type Known<'a> = (
        usize,
        u64,
        End,
        &'a str,
        (u16, u16),
        u64,
        &'a [(usize, &'a str)],
    );

    /// DC-T10S2B-OBS r6 A1.3 (a): known answers. The terminal bytes are written by hand, each frame end's state is read
    /// off them by hand (VT100: CUP is 1-based, the state 0-based), never taken from the code under test; the same
    /// table holds for the bytes fed whole and one by one.
    #[test]
    fn t10s2b_r6b_known_answer_frames() {
        const TOP: &str = "1 HoH p 模式 build";
        // One size: the first whole frame; a letter and a CUP with no `?25h` before it (no frame end); a hidden end; the
        // status row erased, an SGR between `?25h` and the CUP; CAN aborts `CSI 2`, so the `J` is text, not a clear.
        let first: [&[u8]; 5] = [
            "\x1b[2J\x1b[1;1H1 HoH p 模式 build\x1b[23;1H> ab\x1b[24;1H 事件 7 · #7\x1b[?25h\x1b[23;5H".as_bytes(),
            b"c\x1b[23;6H",
            b"\x1b[?25l",
            b"\x1b[24;1H\x1b[2K\x1b[?25h\x1b[31m\x1b[23;6H",
            b"\x1b[2\x18J\x1b[?25h\x1b[H",
        ];
        // The new size after the TIOCSWINSZ: a clear and an empty draft; two frame ends in one read.
        let second: [&[u8]; 2] = [
            b"\x1b[2J\x1b[39;1H> \x1b[?25h\x1b[39;3H",
            b"\x1b[39;3Hx\x1b[?25h\x1b[39;4H\x1b[39;4Hy\x1b[?25l",
        ];
        let at = |parts: &[&[u8]]| parts.iter().map(|p| p.len()).sum::<usize>();
        let before = at(&first);
        let known: [Known<'_>; 7] = [
            (
                at(&first[..1]),
                1,
                End::ShowCup,
                "80x24",
                (22, 4),
                1,
                &[(0, TOP), (22, "> ab"), (23, " 事件 7 · #7")],
            ),
            (
                at(&first[..3]),
                2,
                End::Hide,
                "80x24",
                (22, 5),
                1,
                &[(0, TOP), (22, "> abc"), (23, " 事件 7 · #7")],
            ),
            (
                at(&first[..4]),
                3,
                End::ShowCup,
                "80x24",
                (22, 5),
                1,
                &[(0, TOP), (22, "> abc")],
            ),
            (
                before,
                4,
                End::ShowCup,
                "80x24",
                (0, 0),
                1,
                &[(0, TOP), (22, "> abcJ")],
            ),
            (
                before + at(&second[..1]),
                5,
                End::ShowCup,
                "180x40",
                (38, 2),
                2,
                &[(38, ">")],
            ),
            // `CSI 39;3H` (7 bytes), `x`, `CSI ?25h` (6), `CSI 39;4H` (7).
            (
                before + at(&second[..1]) + 21,
                6,
                End::ShowCup,
                "180x40",
                (38, 3),
                2,
                &[(38, "> x")],
            ),
            (
                before + at(&second),
                7,
                End::Hide,
                "180x40",
                (38, 4),
                2,
                &[(38, "> xy")],
            ),
        ];
        let (small, large) = sizes();
        for one_by_one in [false, true] {
            let mut s = Screen::new(small).unwrap();
            let mut got: Vec<(u64, Frame)> = Vec::new();
            for (n, parts) in [&first[..], &second[..]].into_iter().enumerate() {
                if n == 1 {
                    s.resize(large).unwrap();
                }
                for part in parts {
                    for piece in part.chunks(if one_by_one { 1 } else { part.len() }) {
                        s.feed_each(piece, &mut |at, frame, _| got.push((at, frame.clone())));
                    }
                }
            }
            assert_eq!(got.len(), known.len(), "{got:?}");
            for ((at, frame), want) in got.iter().zip(&known) {
                let rows: Vec<(usize, &str)> = frame
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| !r.is_empty())
                    .map(|(n, r)| (n, r.as_str()))
                    .collect();
                let size = frame.size.name();
                let have: Known<'_> = (
                    usize::try_from(*at).unwrap(),
                    frame.index,
                    frame.end,
                    &size,
                    frame.cursor,
                    frame.clears,
                    &rows,
                );
                assert_eq!(&have, want, "one by one: {one_by_one}");
            }
        }
    }

    /// Every frame end (the bytes fed at it, the frame, vt100's formatted cells), then the rows, the cursor, the formatted
    /// cells and the kept text after the last byte.
    type Parsed = (
        Vec<(u64, Frame, String)>,
        Vec<String>,
        (u16, u16),
        String,
        Vec<u8>,
    );

    /// What B6 compares of `pieces` fed in order, one `feed_each` each: every frame end (the bytes fed at it, the frame,
    /// vt100's formatted cells there), then the rows, the cursor, the formatted cells and the kept text after the last
    /// piece.
    fn parsed(size: Size, pieces: &[&[u8]]) -> Parsed {
        let mut s = Screen::new(size).unwrap();
        s.keep_text();
        let mut ends = Vec::new();
        let mut text = Vec::new();
        for piece in pieces {
            s.feed_each(piece, &mut |at, frame, vt| {
                ends.push((at, frame.clone(), vt.contents_formatted()))
            });
            text.extend(s.text());
        }
        let cells = s.parser.screen().contents_formatted();
        (ends, s.rows(), s.cursor(), cells, text)
    }

    /// FLAKE-96 (B6 found it: the driver's capture dr3, its chunk 2 split at byte 2300): a read that ends after the lead
    /// byte of `·` (U+00B7, `C2 B7`) where a space and `已` follow. Known answers, read off the bytes by hand: `·` in
    /// column 0, the space in column 1, the wide `已` in columns 2 and 3, the cursor in column 4; with the one-column `↑`
    /// the cursor in column 3. The same whether the bytes are fed whole or cut after the lead byte.
    #[test]
    fn t10s2b_flake96_a_scalar_cut_after_its_lead_byte_keeps_the_text_after_it() {
        let (small, _) = sizes();
        let known: [(&[u8], &str, (u16, u16)); 2] = [
            (b"\xc2\xb7 \xe5\xb7\xb2\x1b[?25l", "· 已", (0, 4)),
            (b"\xc2\xb7 \xe2\x86\x91\x1b[?25l", "· ↑", (0, 3)),
        ];
        for (bytes, row, cursor) in known {
            for cut in [bytes.len(), 1] {
                let mut s = Screen::new(small).unwrap();
                let mut frames = s.feed(&bytes[..cut]);
                frames.extend(s.feed(&bytes[cut..]));
                assert_eq!(frames.len(), 1, "{frames:?}");
                assert_eq!(
                    (frames[0].rows[0].as_str(), frames[0].cursor),
                    (row, cursor),
                    "{} | {}",
                    bytes[..cut].escape_ascii(),
                    bytes[cut..].escape_ascii()
                );
            }
        }
    }

    /// FLAKE-96: B6's premise, the screen is independent of where the reads cut the stream. Each sample fed cut at every
    /// interior offset, at every pair of them and one byte at a time gives the whole stream's frame ends (their offsets,
    /// states and every cell) and its state after the last byte. The samples: FLAKE-96's two minimal cuts; the dr3
    /// capture's status-line fragments around its cut `·` (chunk 2 bytes 2277..2316, chunk 1 bytes 1738..1771, each with
    /// a frame end); 2-, 3- and 4-byte scalars and a UTF-8-encoded C1
    /// control between escape sequences and frame ends; invalid UTF-8 (a lone continuation byte, scalars cut short by
    /// ASCII, by ESC, by another lead byte and by the stream's end).
    #[test]
    fn t10s2b_flake96_every_cut_of_a_stream_gives_the_whole_streams_frames() {
        let (small, _) = sizes();
        let samples: [&[u8]; 6] = [
            b"\xc2\xb7 \xe5\xb7\xb2\x1b[?25l",
            b"\xc2\xb7 \xe2\x86\x91\x1b[?25l",
            b"\x1b[24;23H\xc2\xb7 #19\x1b[24;29H\xc2\xb7 \xe5\xb7\xb2\x1b[24;33H\xe8\xb7\x9f\x1b[?25h\x1b[23;3H",
            b"\x1b[24;45H \xc2\xb7 \xe2\x86\x91\xe2\x86\x93 \xe5\x8e\x86\x1b[24;53H\xe5\x8f\xb2\x1b[?25l",
            b"a\xc2\xb7 \xe5\xb7\xb2b\xf0\x9f\x9a\x80 \xc2\xb7\x1b[31m\xe2\x86\x91\x1b[0m\xc2\x85z\xc2\xb7 \xf0\x9f\x8e\x89\
              \x1b[?25h\x1b[1;3H\xc3\xa9 \xe2\x94\x82\x1b[?25l\xf0\x9f\x8e",
            b"\xb7 \xe5\xb7A\xc2\xb7 \xe5\x1b[2;1H\xf0\x9f\xc2\xb7 \xe2\x86\x1b[?25l \xc2 \xe5\xb7\xb2\xc2\xb7 \xe5",
        ];
        for bytes in samples {
            let whole = parsed(small, &[bytes]);
            assert!(!whole.0.is_empty(), "{}", bytes.escape_ascii());
            let mut cuts: Vec<Vec<usize>> = (1..bytes.len()).map(|a| vec![a]).collect();
            for a in 1..bytes.len() {
                cuts.extend((a + 1..bytes.len()).map(|b| vec![a, b]));
            }
            cuts.push((1..bytes.len()).collect());
            for at in cuts {
                let bounds: Vec<usize> = [0]
                    .into_iter()
                    .chain(at.iter().copied())
                    .chain([bytes.len()])
                    .collect();
                let pieces: Vec<&[u8]> = bounds.windows(2).map(|w| &bytes[w[0]..w[1]]).collect();
                let got = parsed(small, &pieces);
                let shown: Vec<String> = pieces
                    .iter()
                    .map(|p| p.escape_ascii().to_string())
                    .collect();
                assert_eq!(got, whole, "cut at {at:?}: {}", shown.join(" | "));
            }
        }
    }

    /// DC-T10S2B-OBS r6 A1.3 (a): known answers of the predicates over frames written by hand: which of them each holds
    /// at, and the expected state its input's line records.
    #[test]
    fn t10s2b_r6b_known_answer_predicates() {
        let frame =
            |size: &str, cursor: (u16, u16), clears: u64, end: End, rows: &[(usize, &str)]| {
                let size = Size::parse(size).unwrap();
                let mut all = vec![String::new(); usize::from(size.rows)];
                for (n, row) in rows {
                    all[*n] = (*row).to_owned();
                }
                Frame {
                    index: 1,
                    size,
                    rows: all,
                    cursor,
                    clears,
                    end,
                }
            };
        const BAR: (usize, &str) = (0, "1 HoH p 模式 build");
        let frames = [
            // 0: `ab`, the cursor on column 4 (the prompt's 2 and 2 letters).
            frame(
                "80x24",
                (22, 4),
                0,
                End::ShowCup,
                &[BAR, (1, "top"), (22, "> ab"), (23, " 事件 1 · #1")],
            ),
            // 1: the same row, the cursor one column on: `ab `.
            frame(
                "80x24",
                (22, 5),
                0,
                End::ShowCup,
                &[BAR, (1, "top"), (22, "> ab"), (23, " 事件 1 · #1")],
            ),
            // 2: frame 0 with a hidden cursor.
            frame(
                "80x24",
                (22, 4),
                0,
                End::Hide,
                &[BAR, (1, "top"), (22, "> ab"), (23, " 事件 1 · #1")],
            ),
            // 3: an empty draft of the larger size after its second clear.
            frame(
                "180x40",
                (38, 2),
                2,
                End::ShowCup,
                &[BAR, (38, ">"), (39, " 事件 2 · #2")],
            ),
            // 4: the same without the status line's text.
            frame(
                "180x40",
                (38, 2),
                2,
                End::ShowCup,
                &[BAR, (38, ">"), (39, " build")],
            ),
            // 5: the same without the top bar's.
            frame(
                "180x40",
                (38, 2),
                2,
                End::ShowCup,
                &[(0, "1 HoH p build"), (38, ">"), (39, " 事件 2 · #2")],
            ),
        ];
        let large = |after_clear| Predicate::Frame {
            size: Size::parse("180x40").unwrap(),
            line: String::new(),
            after_clear,
        };
        let top = |row, text: &str, line: &str| Predicate::TopRow {
            row,
            text: text.to_owned(),
            line: line.to_owned(),
        };
        let known: [(Predicate, &[usize], &str); 11] = [
            (Predicate::Editor("ab".into()), &[0], "> ab"),
            (Predicate::Editor("ab ".into()), &[1], "> ab "),
            (Predicate::Editor("a".into()), &[], "> a"),
            (Predicate::Editor(String::new()), &[3, 4, 5], "> "),
            (top(1, "top", "ab"), &[0], "row 1: top"),
            (top(1, "to", "ab"), &[], "row 1: to"),
            (top(2, "top", "ab"), &[], "row 2: top"),
            (top(1, "top", "ab "), &[1], "row 1: top"),
            (large(None), &[3], "frame 180x40"),
            (large(Some(1)), &[3], "frame 180x40"),
            (large(Some(2)), &[], "frame 180x40"),
        ];
        for (predicate, at, text) in known {
            let holds: Vec<usize> = (0..frames.len())
                .filter(|n| predicate.holds_at(&frames[*n]))
                .collect();
            assert_eq!(holds, at, "{predicate:?}");
            assert_eq!(predicate.text(), text);
        }
    }

    /// S3-A R1: a frame's seq is the status row's own field, whole, and nothing else: no editor text, no row of the body, no
    /// hint, no number the row's end cut (`#100486` of 1004863 would end an earlier event's wait).
    #[test]
    fn t10s3a_the_status_field_alone_names_a_frames_seq() {
        let of = |rows: &[&str]| {
            Frame {
                index: 1,
                size: Size { cols: 80, rows: 24 },
                rows: rows.iter().map(|r| (*r).to_owned()).collect(),
                cursor: (0, 0),
                clears: 0,
                end: End::ShowCup,
            }
            .event_seq()
        };
        let editor = "> 事件 7 · #999 ";
        for (status, seq) in [
            (" BUILD │ 事件 12 · #1004863 │ Enter 发送", Some(1_004_863)),
            (
                " BUILD │ 已载入事件 12 · #163 · 已跟到 160 │ Enter 发送",
                Some(163),
            ),
            (
                " BUILD │ 已载入事件 12 · #163 · stale [~] │ Enter",
                Some(163),
            ),
            // Cut at the row's end: more digits, or none, may follow.
            (" BUILD │ 已载入事件 12 · #100486", None),
            (" BUILD │ 已载入事件 12 · #", None),
            (" BUILD │ 已载入事件 12", None),
            // Not the field: another place in the row, another word, no number, a number of more than digits.
            (" BUILD │ host READY │ 事件 12 · #163 │ x", None),
            (" 选择 Run │ 事件 12 · #163 │ x", None),
            ("事件 12 · #163 │ x", None),
            (" BUILD │ 载入中事件 12 · #163 │ x", None),
            (" BUILD │ 事件 x · #163 │ x", None),
            (" BUILD │ 事件 12 · #16a │ x", None),
            (" BUILD │ 事件 12 · #+163 │ x", None),
            (" BUILD │ 事件 12 · #99999999999999999999 │ x", None),
            ("", None),
        ] {
            assert_eq!(
                of(&["top", "事件 1 · #888 x", editor, status]),
                seq,
                "{status:?}"
            );
        }
        assert_eq!(of(&[]), None);
    }
}
