//! The Workspace's viewport over S0's multiline editor. The existing one-row input region
//! follows the cursor's logical line; movement, normalisation and the body limit belong to
//! `MultilineEditor`. Only the displayed window is expanded.

use super::canvas;
use crate::input_model::multiline::{InputTooLarge, MultilineEditor};
use crate::width::Drawn;
use unicode_segmentation::UnicodeSegmentation;

/// Logical controls are not printed. Escaped controls arrive as printable text.
pub(super) fn cells(g: &str) -> usize {
    canvas::columns(g)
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

    /// Keep the cursor on a source boundary. When the window begins in
    /// a fallback, only the display string loses its leading ASCII cells.
    pub fn view(&self, width: usize) -> (String, usize) {
        let room = width.saturating_sub(1);
        let cursor = self.inner.cursor();
        let text = self.text();
        let mut before = Vec::new();
        let mut column = 0;
        for g in text[..cursor].graphemes(true).rev() {
            if column == room || g == "\n" {
                break;
            }
            let mut glyph = canvas::glyph(g, width);
            match &mut glyph {
                Drawn::Itself { span, .. } => {
                    let n = usize::from(*span);
                    if n == 0 {
                        continue;
                    }
                    if column + n > room {
                        break;
                    }
                    column += n;
                }
                Drawn::Fallback(s) => {
                    s.drain(..s.len().saturating_sub(room - column));
                    column += s.len();
                }
            }
            before.push(glyph);
        }
        let mut shown = String::new();
        for glyph in before.into_iter().rev() {
            match glyph {
                Drawn::Itself { cluster, .. } => shown.push_str(cluster),
                Drawn::Fallback(s) => shown.push_str(&s),
            }
        }
        let mut used = column;
        for g in text[cursor..].graphemes(true) {
            if used == width || g == "\n" {
                break;
            }
            if !canvas::pieces(g, width, 0, |s, n, _| {
                if used + n > width {
                    return false;
                }
                if n > 0 {
                    shown.push_str(s);
                }
                used += n;
                true
            }) {
                break;
            }
        }
        (shown, column)
    }
}
