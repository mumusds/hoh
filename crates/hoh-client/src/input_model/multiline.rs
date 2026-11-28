//! The multi-line input editor of REQ-015 (CR-028 §4 "多行输入", docs/03 "键盘与终端"). It stands beside the
//! single-line editor the Workspace draws today (`tui/editor.rs`, unchanged); the slice that wires it into the
//! Workspace (M4-T07 S1) puts it in that one's place.
//!
//! - The text is stored with LF line breaks only: an insert turns CRLF and a lone CR into LF, and [`new_line`] (the
//!   Ctrl+J key, the only key that breaks a line) inserts LF. A paste keeps its line breaks.
//! - The UTF-8 body is at most [`BODY_LIMIT`] bytes, counted after that normalisation: an insert that would go over
//!   it is refused whole ([`InputTooLarge`], `UI_INPUT_TOO_LARGE`) and the draft and cursor stay as they were.
//! - The cursor is a byte offset that is always on a grapheme cluster boundary of the whole text; it moves and deletes
//!   by grapheme cluster. Home and End go to the start and end of the cursor's line.
//! - Every edit says whether the draft's content changed: the submit-arming guard re-arms only on a change (`guard`).
//! - [`view`] wraps the lines into rows of whole grapheme clusters with the width function the caller passes: the
//!   cells ratatui draws today (`tui::editor::cells`). It is not what the measured width tables draw with, and S4
//!   does not just pass it their spans ([`Intersection::columns`]): a cluster drawn as its `<U+XXXX ...>` fallback
//!   wraps at any of its ASCII characters ([`Intersection::layout`]), which rows of whole graphemes cannot show, and
//!   the view wraps the cursor's line from its start and each line above the cursor's whole, so a 1 MiB line is
//!   measured on every draw.
//! - S4 entry requirement (M4-T07 S4, recorded as its entry condition; not met by this slice): a bounded,
//!   viewport-windowed layout over [`Placed`] cells that wraps fallback strings at ASCII boundaries, keeps the cursor
//!   on cluster boundaries, and never lays out a whole 1 MiB line in a draw. Today both this view and
//!   [`Intersection::layout`] lay a whole line out.
//!
//! [`new_line`]: MultilineEditor::new_line
//! [`view`]: MultilineEditor::view
//! [`Intersection::columns`]: crate::width::Intersection::columns
//! [`Intersection::layout`]: crate::width::Intersection::layout
//! [`Placed`]: crate::width::Placed

use std::borrow::Cow;
use std::ops::Range;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The most UTF-8 bytes an editor body holds (CR-028 §4: "编辑器 UTF-8 正文限 1 MiB").
pub const BODY_LIMIT: usize = 1 << 20;

/// The local UI code of an insert or a paste refused for its size (CR-028 §2: a UI code, never a Run state).
pub const INPUT_TOO_LARGE: &str = "UI_INPUT_TOO_LARGE";

/// An insert or a paste refused whole because the body would be over [`BODY_LIMIT`]; the draft is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputTooLarge;

impl InputTooLarge {
    pub fn code(self) -> &'static str {
        INPUT_TOO_LARGE
    }

    /// What the Workspace says.
    pub fn message(self) -> &'static str {
        "输入超过 1 MiB，已整次拒绝，草稿未改变（UI_INPUT_TOO_LARGE）"
    }
}

/// `text` with CRLF and every lone CR as LF.
pub fn normalise(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MultilineEditor {
    text: String,
    /// Byte offset of the cursor, always on a grapheme boundary.
    cursor: usize,
}

/// What [`MultilineEditor::view`] shows: rows of the text, each a slice of one line (never its LF) made of whole
/// grapheme clusters, and the cursor's row and column among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View<'a> {
    pub rows: Vec<&'a str>,
    pub cursor_row: usize,
    pub cursor_column: usize,
}

impl MultilineEditor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The cursor's byte offset in [`text`](Self::text).
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Insert at the cursor, CR and CRLF as LF; refused whole when the body would be over [`BODY_LIMIT`]. Whether the
    /// content changed (an empty insert changes nothing).
    pub fn insert(&mut self, text: &str) -> Result<bool, InputTooLarge> {
        let text = normalise(text);
        if self.text.len() + text.len() > BODY_LIMIT {
            return Err(InputTooLarge);
        }
        if text.is_empty() {
            return Ok(false);
        }
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
        self.snap();
        Ok(true)
    }

    /// Ctrl+J: a line break at the cursor.
    pub fn new_line(&mut self) -> Result<bool, InputTooLarge> {
        self.insert("\n")
    }

    /// Replace the whole text (a history entry), cursor at the end; refused whole as [`insert`](Self::insert) is.
    /// Whether the content changed.
    pub fn set(&mut self, text: &str) -> Result<bool, InputTooLarge> {
        let text = normalise(text);
        if text.len() > BODY_LIMIT {
            return Err(InputTooLarge);
        }
        let changed = *text != *self.text;
        self.text = text.into_owned();
        self.cursor = self.text.len();
        Ok(changed)
    }

    /// Empty the draft (Ctrl+C on a non-empty draft). Whether the content changed.
    pub fn clear(&mut self) -> bool {
        let changed = !self.text.is_empty();
        self.text.clear();
        self.cursor = 0;
        changed
    }

    /// The text, leaving the editor empty.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Move the cursor to the end of the grapheme it is in, if an edit joined graphemes around it (a zero-width
    /// joiner, a combining mark, a regional indicator; M1T08R-03).
    fn snap(&mut self) {
        let mut at = GraphemeCursor::new(self.cursor, self.text.len(), true);
        if at.is_boundary(&self.text, 0) == Ok(false) {
            self.cursor = at
                .next_boundary(&self.text, 0)
                .ok()
                .flatten()
                .unwrap_or(self.text.len());
        }
    }

    fn previous(&self) -> Option<usize> {
        GraphemeCursor::new(self.cursor, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
    }

    fn next(&self) -> Option<usize> {
        GraphemeCursor::new(self.cursor, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
    }

    /// Delete the grapheme before the cursor. Whether the content changed.
    pub fn backspace(&mut self) -> bool {
        let Some(start) = self.previous() else {
            return false;
        };
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.snap();
        true
    }

    /// Delete the grapheme at the cursor. Whether the content changed.
    pub fn delete(&mut self) -> bool {
        let Some(end) = self.next() else {
            return false;
        };
        self.text.replace_range(self.cursor..end, "");
        self.snap();
        true
    }

    pub fn left(&mut self) {
        if let Some(start) = self.previous() {
            self.cursor = start;
        }
    }

    pub fn right(&mut self) {
        if let Some(end) = self.next() {
            self.cursor = end;
        }
    }

    /// The start of the cursor's line.
    pub fn home(&mut self) {
        self.cursor = line_start(&self.text, self.cursor);
    }

    /// The end of the cursor's line (before its LF).
    pub fn end(&mut self) {
        self.cursor = line_end(&self.text, self.cursor);
    }

    /// At most `height` rows of at most `width` cells around the cursor, `cells` giving a grapheme's cells. Each line
    /// is wrapped into rows of whole graphemes; a grapheme wider than `width` has a row of its own. The cursor's column
    /// is always below `width`: when it is at the end of a full row, it begins a row of its own. Rows above the
    /// cursor's are shown first, as many as fit, then rows below. A draw wraps only the lines it shows (M1T08R-31: not
    /// the whole text): each line after the cursor's only as far as it shows it, the cursor's line from its start to
    /// the last row it shows, and each line above the cursor's whole. Its work is bounded by those lines, not by the
    /// rows shown (the S4 entry requirement in the module docs).
    pub fn view(&self, width: usize, height: usize, cells: impl Fn(&str) -> usize) -> View<'_> {
        if width == 0 || height == 0 {
            return View {
                rows: Vec::new(),
                cursor_row: 0,
                cursor_column: 0,
            };
        }
        let text = self.text.as_str();
        let cursor = self.cursor;
        let start = line_start(text, cursor);
        let end = line_end(text, cursor);
        let mut after_cursor = 0;
        let mut line = wrap(text, start..end, width, &cells, |r| {
            after_cursor += usize::from(r.start > cursor);
            after_cursor >= height
        });
        // The cursor's row: the one it is in, or the next one when it is at the end of a row.
        let mut row = line
            .iter()
            .position(|r| cursor < r.end || (cursor == r.end && r.end == end))
            .unwrap_or(line.len() - 1);
        let mut column = columns(&text[line[row].start..cursor], &cells);
        if column >= width {
            line.insert(row + 1, cursor..cursor);
            row += 1;
            column = 0;
        }
        // Rows above: the cursor's line before its row, then earlier lines from their end.
        let mut above: Vec<Range<usize>> = line[..row].to_vec();
        let mut before = start;
        while above.len() < height - 1 && before > 0 {
            let previous = line_start(text, before - 1);
            let mut rows = wrap(text, previous..before - 1, width, &cells, |_| false);
            rows.append(&mut above);
            above = rows;
            before = previous;
        }
        let mut rows = above.split_off(above.len().saturating_sub(height - 1));
        let cursor_row = rows.len();
        rows.extend(line.drain(row..));
        let mut after = end;
        while rows.len() < height && after < text.len() {
            let next = line_end(text, after + 1);
            let mut wanted = height - rows.len();
            rows.extend(wrap(text, after + 1..next, width, &cells, |_| {
                wanted -= 1;
                wanted == 0
            }));
            after = next;
        }
        rows.truncate(height);
        View {
            rows: rows.into_iter().map(|r| &text[r]).collect(),
            cursor_row,
            cursor_column: column,
        }
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn columns(text: &str, cells: &impl Fn(&str) -> usize) -> usize {
    text.graphemes(true).map(cells).sum()
}

/// The rows of the line `line` of `text` in `width` cells, until `stop` says so of a row: a row ends before the
/// grapheme that would take it over `width` or start at column `width`; an empty line is one empty row.
fn wrap(
    text: &str,
    line: Range<usize>,
    width: usize,
    cells: &impl Fn(&str) -> usize,
    mut stop: impl FnMut(&Range<usize>) -> bool,
) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut row_start = line.start;
    let mut column = 0;
    for (i, g) in text[line.clone()].grapheme_indices(true) {
        let at = line.start + i;
        let w = cells(g);
        if at > row_start && (column + w > width || column >= width) {
            let row = row_start..at;
            let done = stop(&row);
            rows.push(row);
            if done {
                return rows;
            }
            row_start = at;
            column = 0;
        }
        column += w;
    }
    rows.push(row_start..line.end);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    /// The cells the Workspace draws a grapheme in today (`tui::editor::cells`, which this module cannot name until
    /// S1 declares it beside that one): ratatui's width, a control character none.
    fn drawn(g: &str) -> usize {
        use ratatui::buffer::CellWidth;
        if g.chars().any(char::is_control) {
            0
        } else {
            usize::from(g.cell_width())
        }
    }

    fn editor(text: &str) -> MultilineEditor {
        let mut e = MultilineEditor::default();
        assert_eq!(e.insert(text), Ok(!text.is_empty()));
        e
    }

    fn boundaries(text: &str) -> Vec<usize> {
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .collect()
    }

    #[test]
    fn crlf_and_a_lone_cr_are_stored_as_lf_and_a_pasted_lf_is_kept() {
        let mut e = editor("甲\r\n乙\r丙\n丁");
        assert_eq!(e.text(), "甲\n乙\n丙\n丁");
        assert_eq!(e.cursor(), e.text().len());
        // CR then LF in one insert is one line break, not two.
        e.clear();
        assert_eq!(e.insert("a\r\n\r\nb\r"), Ok(true));
        assert_eq!(e.text(), "a\n\nb\n");
        assert!(!e.text().contains('\r'));
    }

    #[test]
    fn ctrl_j_inserts_a_line_break_at_the_cursor() {
        let mut e = editor("甲乙");
        e.left();
        assert_eq!(e.new_line(), Ok(true));
        assert_eq!(e.text(), "甲\n乙");
        assert_eq!(e.cursor(), "甲\n".len());
    }

    #[test]
    fn a_body_of_exactly_one_mib_is_taken_and_one_byte_more_is_refused_whole() {
        let mut e = MultilineEditor::default();
        let full = "a".repeat(BODY_LIMIT);
        assert_eq!(e.insert(&full), Ok(true));
        assert_eq!(e.text().len(), BODY_LIMIT);
        assert_eq!(e.insert("b"), Err(InputTooLarge));
        assert_eq!(e.new_line(), Err(InputTooLarge));
        assert_eq!(e.text().len(), BODY_LIMIT);

        // A draft and a paste that together go over: the paste is refused whole, draft and cursor unchanged.
        let mut e = editor("草稿甲");
        e.left();
        let before = e.clone();
        let paste = "中".repeat((BODY_LIMIT - "草稿甲".len()) / 3 + 1);
        assert_eq!(e.insert(&paste), Err(InputTooLarge));
        assert_eq!(e, before);
        assert_eq!(InputTooLarge.code(), "UI_INPUT_TOO_LARGE");
        assert!(InputTooLarge.message().contains("UI_INPUT_TOO_LARGE"));
    }

    #[test]
    fn the_limit_counts_the_body_after_crlf_becomes_lf() {
        // Two MiB of CRLF are one MiB of LF: taken.
        let mut e = MultilineEditor::default();
        assert_eq!(e.insert(&"\r\n".repeat(BODY_LIMIT)), Ok(true));
        assert_eq!(e.text().len(), BODY_LIMIT);
        // A history entry over the limit is refused whole as well.
        let mut e = editor("甲");
        assert_eq!(e.set(&"a".repeat(BODY_LIMIT + 1)), Err(InputTooLarge));
        assert_eq!(e.text(), "甲");
    }

    #[test]
    fn every_edit_says_whether_the_content_changed() {
        let mut e = MultilineEditor::default();
        assert_eq!(e.insert(""), Ok(false));
        assert!(!e.backspace());
        assert!(!e.delete());
        assert!(!e.clear());
        assert_eq!(e.insert("旧稿乙"), Ok(true));
        assert_eq!(e.set("旧稿乙"), Ok(false));
        assert_eq!(e.set("旧稿丙"), Ok(true));
        e.home();
        assert!(!e.backspace());
        assert!(e.delete());
        assert!(e.clear());
        assert_eq!(e.take(), "");
    }

    #[test]
    fn moves_and_deletes_go_by_whole_grapheme_clusters() {
        // A decomposed é, a family, a flag, a skin tone, an emoji with VS16, a Chinese character.
        let text = "e\u{301}👨\u{200d}👩\u{200d}👧\u{200d}👦🇺🇸👍🏽✈\u{fe0f}中";
        let mut e = editor(text);
        let stops = boundaries(text);
        for want in stops.iter().rev().skip(1) {
            e.left();
            assert_eq!(e.cursor(), *want);
        }
        e.left();
        assert_eq!(e.cursor(), 0);
        for want in stops.iter().skip(1) {
            e.right();
            assert_eq!(e.cursor(), *want);
        }
        assert!(e.backspace());
        assert_eq!(
            e.text(),
            "e\u{301}👨\u{200d}👩\u{200d}👧\u{200d}👦🇺🇸👍🏽✈\u{fe0f}"
        );
        e.home();
        assert!(e.delete());
        assert_eq!(e.text(), "👨\u{200d}👩\u{200d}👧\u{200d}👦🇺🇸👍🏽✈\u{fe0f}");
        assert!(e.delete());
        assert_eq!(e.text(), "🇺🇸👍🏽✈\u{fe0f}");
    }

    #[test]
    fn an_insert_that_joins_graphemes_leaves_the_cursor_after_the_whole_cluster() {
        // A combining mark typed after e joins it.
        let mut e = editor("e");
        assert_eq!(e.insert("\u{301}"), Ok(true));
        assert_eq!(e.cursor(), "e\u{301}".len());
        // A base typed before a lone combining mark joins it too: the cursor goes after the cluster.
        let mut e = editor("\u{301}x");
        e.home();
        assert_eq!(e.insert("e"), Ok(true));
        assert_eq!(e.cursor(), "e\u{301}".len());
        // Deleting what stood between two regional indicators pairs them into one flag.
        let mut e = editor("\u{1f1fa}x\u{1f1f8}\u{1f1eb}");
        e.home();
        e.right();
        assert!(e.delete());
        assert_eq!(e.text(), "\u{1f1fa}\u{1f1f8}\u{1f1eb}");
        assert_eq!(e.cursor(), "\u{1f1fa}\u{1f1f8}".len());
    }

    #[test]
    fn home_and_end_go_to_the_ends_of_the_cursors_line() {
        let mut e = editor("甲乙\n丙丁戊\n己");
        e.left();
        e.left();
        e.left();
        assert_eq!(e.cursor(), "甲乙\n丙丁".len());
        e.home();
        assert_eq!(e.cursor(), "甲乙\n".len());
        e.end();
        assert_eq!(e.cursor(), "甲乙\n丙丁戊".len());
        e.left();
        e.right();
        e.right();
        assert_eq!(e.cursor(), "甲乙\n丙丁戊\n".len());
    }

    #[test]
    fn view_wraps_whole_wide_graphemes_and_keeps_the_cursor_below_the_width() {
        let e = editor("中文终端工作台");
        // Seven wide characters in 5 cells: two to a row.
        let v = e.view(5, 10, drawn);
        assert_eq!(v.rows, ["中文", "终端", "工作", "台"]);
        assert_eq!((v.cursor_row, v.cursor_column), (3, 2));
        // In 6 cells a row is full: the cursor at its end begins a row of its own.
        let v = e.view(6, 10, drawn);
        assert_eq!(v.rows, ["中文终", "端工作", "台"]);
        let e = editor("中文终端工作");
        let v = e.view(6, 10, drawn);
        assert_eq!(v.rows, ["中文终", "端工作", ""]);
        assert_eq!((v.cursor_row, v.cursor_column), (2, 0));
    }

    #[test]
    fn view_shows_the_rows_around_the_cursor_and_lines_without_their_lf() {
        let mut e = editor("甲\n乙\n丙\n丁\n戊");
        let v = e.view(10, 3, drawn);
        assert_eq!(v.rows, ["丙", "丁", "戊"]);
        assert_eq!((v.cursor_row, v.cursor_column), (2, 2));
        for _ in 0..9 {
            e.left();
        }
        assert_eq!(e.cursor(), 0);
        let v = e.view(10, 3, drawn);
        assert_eq!(v.rows, ["甲", "乙", "丙"]);
        assert_eq!((v.cursor_row, v.cursor_column), (0, 0));
        // An empty line is an empty row; nothing fits in zero cells or rows.
        let e = editor("a\n\nb");
        assert_eq!(e.view(4, 4, drawn).rows, ["a", "", "b"]);
        assert!(e.view(0, 4, drawn).rows.is_empty());
        assert!(e.view(4, 0, drawn).rows.is_empty());
    }

    #[test]
    fn view_measures_with_the_width_function_it_is_given() {
        // A span wider than two (a measured family can be 8 cells) and one wider than the row.
        let wide = |g: &str| {
            if g == "👨\u{200d}👩\u{200d}👧\u{200d}👦" {
                8
            } else {
                drawn(g)
            }
        };
        let e = editor("ab👨\u{200d}👩\u{200d}👧\u{200d}👦c");
        let v = e.view(9, 5, wide);
        assert_eq!(v.rows, ["ab", "👨\u{200d}👩\u{200d}👧\u{200d}👦c", ""]);
        assert_eq!((v.cursor_row, v.cursor_column), (2, 0));
        let v = e.view(6, 5, wide);
        assert_eq!(v.rows, ["ab", "👨\u{200d}👩\u{200d}👧\u{200d}👦", "c"]);
        assert_eq!((v.cursor_row, v.cursor_column), (2, 1));
    }

    #[test]
    fn a_zero_width_grapheme_after_a_full_row_begins_the_next_row_in_text_order() {
        // "a" fills a row of one cell; the tab after it (no cells) begins the next row, so the cursor between them is
        // at that row's start and the rows are in the order of the text.
        let mut e = editor("a\t");
        e.left();
        assert_eq!(e.cursor(), 1);
        let v = e.view(1, 4, drawn);
        assert_eq!(v.rows, ["a", "\t"]);
        assert_eq!((v.cursor_row, v.cursor_column), (1, 0));
        let base = e.text().as_ptr() as usize;
        let spans: Vec<(usize, usize)> = v
            .rows
            .iter()
            .map(|r| {
                (
                    r.as_ptr() as usize - base,
                    r.as_ptr() as usize - base + r.len(),
                )
            })
            .collect();
        assert_eq!(spans, [(0, 1), (1, 2)]);
    }

    #[test]
    fn a_view_of_a_long_draft_wraps_only_the_rows_it_shows() {
        let calls = std::cell::Cell::new(0usize);
        let counting = |g: &str| {
            calls.set(calls.get() + 1);
            drawn(g)
        };
        let long = "乙".repeat(100_000);
        // The cursor at the start of a long line.
        let mut e = editor(&long);
        e.home();
        let v = e.view(80, 3, counting);
        assert_eq!(v.rows.len(), 3);
        assert!(calls.get() < 1000, "measured {} graphemes", calls.get());
        // A long line after the cursor's.
        let mut e = editor(&format!("\n{long}"));
        e.home();
        e.left();
        assert_eq!(e.insert("甲"), Ok(true));
        calls.set(0);
        let v = e.view(80, 3, counting);
        assert_eq!(v.rows, ["甲", &"乙".repeat(40), &"乙".repeat(40)]);
        assert!(calls.get() < 1000, "measured {} graphemes", calls.get());
    }

    // Properties over drafts of Chinese, combining marks, emoji, flags and line breaks.

    const PIECES: &[&str] = &[
        "a",
        "Z",
        " ",
        "中",
        "文",
        "，",
        "。",
        "e\u{301}",
        "\u{301}",
        "\u{200d}",
        "😀",
        "👩\u{200d}💻",
        "👨\u{200d}👩\u{200d}👧\u{200d}👦",
        "\u{1f1fa}",
        "\u{1f1f8}",
        "👍🏽",
        "✈\u{fe0f}",
        "❤\u{fe0e}",
        "\r\n",
        "\r",
        "\n",
        "\t",
    ];

    fn piece_text() -> impl Strategy<Value = String> {
        proptest::collection::vec(proptest::sample::select(PIECES), 0..24).prop_map(|p| p.concat())
    }

    #[derive(Debug, Clone)]
    enum Op {
        Insert(String),
        NewLine,
        Set(String),
        Clear,
        Backspace,
        Delete,
        Left,
        Right,
        Home,
        End,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => piece_text().prop_map(Op::Insert),
            1 => Just(Op::NewLine),
            1 => piece_text().prop_map(Op::Set),
            1 => Just(Op::Clear),
            2 => Just(Op::Backspace),
            2 => Just(Op::Delete),
            3 => Just(Op::Left),
            3 => Just(Op::Right),
            1 => Just(Op::Home),
            1 => Just(Op::End),
        ]
    }

    fn runner(seed: &[u8; 32]) -> TestRunner {
        let config = Config {
            cases: 512,
            failure_persistence: None,
            ..Config::default()
        };
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, seed))
    }

    #[test]
    fn edits_keep_lf_only_text_and_the_cursor_on_a_cluster_boundary() {
        let ops = proptest::collection::vec(op(), 0..40);
        runner(b"hoh-m4t07-s0-multiline-edits-001")
            .run(&ops, |ops| {
                let mut e = MultilineEditor::default();
                for op in ops {
                    let before = e.clone();
                    let changed = match &op {
                        Op::Insert(t) => e.insert(t).unwrap_or(false),
                        Op::NewLine => e.new_line().unwrap_or(false),
                        Op::Set(t) => e.set(t).unwrap_or(false),
                        Op::Clear => e.clear(),
                        Op::Backspace => {
                            let at = before.cursor;
                            let start =
                                boundaries(&before.text).into_iter().rev().find(|b| *b < at);
                            let changed = e.backspace();
                            if let Some(start) = start {
                                let want =
                                    format!("{}{}", &before.text[..start], &before.text[at..]);
                                prop_assert_eq!(
                                    &e.text,
                                    &want,
                                    "backspace takes one whole cluster"
                                );
                            }
                            changed
                        }
                        Op::Delete => {
                            let at = before.cursor;
                            let end = boundaries(&before.text).into_iter().find(|b| *b > at);
                            let changed = e.delete();
                            if let Some(end) = end {
                                let want = format!("{}{}", &before.text[..at], &before.text[end..]);
                                prop_assert_eq!(&e.text, &want, "delete takes one whole cluster");
                            }
                            changed
                        }
                        Op::Left | Op::Right | Op::Home | Op::End => {
                            match op {
                                Op::Left => e.left(),
                                Op::Right => e.right(),
                                Op::Home => e.home(),
                                _ => e.end(),
                            }
                            prop_assert_eq!(&e.text, &before.text, "a move edits nothing");
                            false
                        }
                    };
                    prop_assert_eq!(
                        changed,
                        e.text != before.text,
                        "an edit says whether it changed the text"
                    );
                    prop_assert!(!e.text.contains('\r'));
                    prop_assert!(e.text.len() <= BODY_LIMIT);
                    prop_assert!(
                        boundaries(&e.text).contains(&e.cursor),
                        "cursor {} off a cluster boundary of {:?}",
                        e.cursor,
                        e.text
                    );
                    if let Op::Insert(t) = &op {
                        let normal = normalise(t);
                        let want = format!(
                            "{}{}{}",
                            &before.text[..before.cursor],
                            normal,
                            &before.text[before.cursor..]
                        );
                        prop_assert_eq!(
                            &e.text,
                            &want,
                            "an insert puts its normalised text at the cursor"
                        );
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_view_is_whole_clusters_of_the_text_in_order_with_the_cursor_where_it_is() {
        let case = (piece_text(), 0usize..64, 1usize..12, 1usize..8);
        runner(b"hoh-m4t07-s0-multiline-views-001")
            .run(&case, |(text, lefts, width, height)| {
                let mut e = MultilineEditor::default();
                e.insert(&text).unwrap();
                for _ in 0..lefts {
                    e.left();
                }
                let v = e.view(width, height, drawn);
                prop_assert!(!v.rows.is_empty() && v.rows.len() <= height);
                prop_assert!(v.cursor_row < v.rows.len());
                prop_assert!(v.cursor_column < width);
                let base = e.text.as_ptr() as usize;
                let cuts = boundaries(&e.text);
                let mut last_end = 0;
                for (i, row) in v.rows.iter().enumerate() {
                    let start = row.as_ptr() as usize - base;
                    let end = start + row.len();
                    prop_assert!(
                        cuts.contains(&start) && cuts.contains(&end),
                        "row {} splits a cluster",
                        i
                    );
                    prop_assert!(!row.contains('\n'));
                    prop_assert!(start >= last_end, "rows out of order");
                    // Between two rows: nothing, or exactly one LF.
                    if i > 0 {
                        prop_assert!(start == last_end || &e.text[last_end..start] == "\n");
                    }
                    let w: usize = row.graphemes(true).map(drawn).sum();
                    prop_assert!(
                        w <= width || row.graphemes(true).count() == 1,
                        "row {:?} over {} cells",
                        row,
                        width
                    );
                    if i == v.cursor_row {
                        prop_assert!(start <= e.cursor && e.cursor <= end);
                        let before: usize =
                            e.text[start..e.cursor].graphemes(true).map(drawn).sum();
                        prop_assert_eq!(before, v.cursor_column);
                    }
                    last_end = end;
                }
                Ok(())
            })
            .unwrap();
    }
}
