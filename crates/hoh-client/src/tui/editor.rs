//! The Workspace's viewport over S0's multiline editor. The existing one-row input region
//! follows the cursor's logical line; movement, normalisation and the body limit belong to
//! `MultilineEditor`. S4 replaces display widths with the measured terminal intersection.

use crate::input_model::multiline::{InputTooLarge, MultilineEditor};
use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;

/// The cells a grapheme takes when ratatui draws it: ratatui measures and draws a line grapheme by grapheme, and
/// leaves out a control character (M1T08R-34).
pub(super) fn cells(g: &str) -> usize {
    if g.chars().any(char::is_control) {
        0
    } else {
        usize::from(g.cell_width())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Editor {
    inner: MultilineEditor,
    /// Changes of content, not cursor moves. Search previews also change this counter; App
    /// decides whether an edit was confirmed before it feeds the submit guard.
    revision: u64,
    error: Option<InputTooLarge>,
}

impl Editor {
    pub fn text(&self) -> &str {
        self.inner.text()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Insert at the cursor; CRLF/CR become LF, and an oversized edit is refused whole.
    pub fn insert(&mut self, text: &str) {
        let result = self.inner.insert(text);
        self.edited(result);
    }

    fn edited(&mut self, result: Result<bool, InputTooLarge>) {
        match result {
            Ok(true) => self.revision = self.revision.wrapping_add(1),
            Ok(false) => (),
            Err(error) => self.error = Some(error),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn take_error(&mut self) -> Option<InputTooLarge> {
        self.error.take()
    }

    /// Replace the whole text, cursor at the end.
    pub fn set(&mut self, text: &str) {
        let result = self.inner.set(text);
        self.edited(result);
    }

    pub fn clear(&mut self) {
        let changed = self.inner.clear();
        self.edited(Ok(changed));
    }

    /// The text, leaving the editor empty.
    pub fn take(&mut self) -> String {
        let text = self.inner.take();
        self.edited(Ok(!text.is_empty()));
        text
    }

    pub fn backspace(&mut self) {
        let changed = self.inner.backspace();
        self.edited(Ok(changed));
    }

    pub fn delete(&mut self) {
        let changed = self.inner.delete();
        self.edited(Ok(changed));
    }

    pub fn left(&mut self) {
        self.inner.left();
    }

    pub fn right(&mut self) {
        self.inner.right();
    }

    pub fn home(&mut self) {
        self.inner.home();
    }

    pub fn end(&mut self) {
        self.inner.end();
    }

    /// Display width of the text before the cursor, as drawn.
    #[cfg(test)]
    pub fn cursor_column(&self) -> usize {
        self.text()[..self.inner.cursor()]
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .graphemes(true)
            .map(cells)
            .sum()
    }

    /// Byte cursor for prefix completion; editor edits still own the cursor.
    pub fn cursor_byte(&self) -> usize {
        self.inner.cursor()
    }

    /// The part of the text to show in `width` columns so that the cursor stays visible, and the cursor's column in
    /// it: as many whole graphemes before the cursor as fit, found walking back from it, so that a draw is linear in
    /// the line's length (M1T08R-31). Both are measured in the cells ratatui draws (M1T08R-34).
    pub fn view(&self, width: usize) -> (&str, usize) {
        let room = width.saturating_sub(1);
        let cursor = self.inner.cursor();
        let text = self.text();
        let mut start = cursor;
        let mut column = 0;
        for (i, g) in text[..cursor].grapheme_indices(true).rev() {
            if g == "\n" {
                break;
            }
            let w = cells(g);
            if column + w > room {
                break;
            }
            column += w;
            start = i;
        }
        let end = text[cursor..].find('\n').map_or(text.len(), |n| cursor + n);
        (&text[start..end], column)
    }
}
