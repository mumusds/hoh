use std::cell::Cell;
use unicode_segmentation::UnicodeSegmentation;

/// The status page is drawn only on frames at least two cells wide. Keep every
/// grapheme, including spaces at a row boundary, in a slice of its original fact.
pub(super) fn rows(facts: &[String], width: usize) -> Vec<&str> {
    let mut rows = Vec::with_capacity(facts.len());
    for fact in facts {
        let mut start = 0;
        let mut used = 0;
        for (at, grapheme) in fact.grapheme_indices(true) {
            let cells = super::cells(grapheme);
            if used > 0 && used + cells > width {
                rows.push(&fact[start..at]);
                start = at;
                used = 0;
            }
            used += cells;
        }
        rows.push(&fact[start..]);
    }
    rows
}

/// Draw borrows App immutably. Remember a clipped request across redraws so a
/// second resize cannot restore the old offset before the next arrow key.
#[derive(Debug, Default)]
pub(super) struct ScrollBounds {
    pub(super) last: Cell<usize>,
    clipped: Cell<Option<(usize, usize)>>,
}

impl ScrollBounds {
    pub(super) fn take_first(&self, request: usize) -> usize {
        self.clipped
            .take()
            .filter(|(old, _)| *old == request)
            .map_or(request, |(_, first)| first)
    }

    pub(super) fn layout(&self, request: usize, count: usize) -> usize {
        self.last.set(count.saturating_sub(1));
        let first = self.take_first(request).min(self.last.get());
        self.clipped
            .set((first < request).then_some((request, first)));
        first
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::app::{Action, App, History, KeyCode};
    use crate::tui::tests::{key, screen};
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    // T06S4-201: one cover row, the editor, then the overflow row. Read the actual
    // screen one Down at a time, preserving spaces that belong to the fact.
    #[test]
    fn status_facts_wrap_and_scroll_by_display_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new("status".into(), History::load(dir.path()));
        app.attach("R", "RUNNING");
        app.projection(&serde_json::json!({
            "state": "RUNNING", "revision": 1, "watermark": 7,
            "projection": {
                "mode": "BUILD", "blocked_reason": "abce\u{301}未完成",
                "ui": {"task": {
                    "task_id": "01234567-89ab-cdef-0123-456789abcdef-work", "phase": "implement"
                }},
                "status": {"budget": {"caps": [
                    {"kind": "iterations", "used": 12345678, "limit": 98765432}
                ]}}
            }
        }));
        let facts = app.status_facts();
        // At 6 columns the final fact's "预算 上限" has one cell left before 上.
        for width in [40, 8, 6] {
            app.apply_action(Action::Status);
            let mut rows = Vec::new();
            let mut overflow = Vec::new();
            for fact in &facts {
                let mut read = String::new();
                let mut rest = fact.as_str();
                while !rest.is_empty() {
                    let shown = screen(&app, width, 3);
                    rows.push(shown[0].clone());
                    overflow.push(shown[2].clone());
                    let end = rest
                        .grapheme_indices(true)
                        .find(|(i, g)| rest[..i + g.len()].width() > usize::from(width))
                        .map_or(rest.len(), |(i, _)| i);
                    assert_ne!(end, 0);
                    let (expected, tail) = rest.split_at(end);
                    let padding = " ".repeat(usize::from(width) - expected.width());
                    let row = shown[0].strip_suffix(&padding).unwrap_or_else(|| {
                        panic!("expected {expected:?} from {fact:?} at {width}, got {shown:?}")
                    });
                    assert!(row.width() <= usize::from(width));
                    read.push_str(row);
                    rest = tail;
                    app.key(key(KeyCode::Down));
                }
                assert_eq!(read, *fact, "{width} columns");
            }
            assert_eq!(overflow[..rows.len() - 1], rows[1..], "overflow at {width}");
            let last = screen(&app, width, 3);
            assert_eq!(&last[0], rows.last().unwrap());
            app.key(key(KeyCode::Down));
            assert_eq!(screen(&app, width, 3), last);
            for wide in [80, 120, 180] {
                let shown = screen(&app, wide, 3);
                assert_eq!(shown[0].trim_end(), facts.last().unwrap());
            }
            // A second resize without input must not resurrect the old narrow offset.
            let narrow = screen(&app, width, 3);
            assert_eq!(narrow[0], rows[facts.len() - 1]);
            screen(&app, 180, 3);
            app.key(key(KeyCode::Up));
            assert_eq!(screen(&app, 180, 3)[0].trim_end(), facts[facts.len() - 2]);
            app.key(key(KeyCode::Esc));
        }
    }
}
