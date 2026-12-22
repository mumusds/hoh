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
    /// The last displayed row of the latest layout; `None` until the page's first draw.
    pub(super) last: Cell<Option<usize>>,
    clipped: Cell<Option<(usize, usize)>>,
}

impl ScrollBounds {
    pub(super) fn take_first(&self, request: usize) -> usize {
        self.clipped
            .take()
            .filter(|(old, _)| *old == request)
            .map_or(request, |(_, first)| first)
    }

    /// The last row a key may move to. A page not drawn yet has none: capping by the default
    /// dropped a Down that arrived in the same read as the key opening the page (T06S4-201 R-101).
    /// The next layout clamps the request instead.
    pub(super) fn bound(&self) -> usize {
        self.last.get().unwrap_or(usize::MAX)
    }

    /// One displayed row below `first`, no further than the last drawn row.
    pub(super) fn down_from(&self, first: usize) -> usize {
        (first + 1).min(self.bound())
    }

    /// Tab: as [`Self::down_from`], and the first row where that is no move, the last drawn row
    /// (T06S4-201 R-100).
    pub(super) fn next_from(&self, first: usize) -> usize {
        let down = self.down_from(first);
        if down == first { 0 } else { down }
    }

    pub(super) fn layout(&self, request: usize, count: usize) -> usize {
        self.last.set(Some(count.saturating_sub(1)));
        let first = self.take_first(request).min(count.saturating_sub(1));
        self.clipped
            .set((first < request).then_some((request, first)));
        first
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::app::{Action, App, History, KeyCode};
    use crate::tui::tests::{ctrl, key, screen};
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    /// A RUNNING BUILD with a blocked reason and a budget cap: the page's facts wrap on a narrow page.
    fn narrow_page_app(dir: &std::path::Path) -> App {
        let mut app = App::new("status".into(), History::load(dir));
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
        app
    }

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

    // T06S4-201 fix 1 (R-100): Tab steps by displayed row with Down's bounds and wraps to the first
    // row after the last one. It still stepped by fact count, which since the row-based position
    // skipped the wrapped tail of a narrow page.
    #[test]
    fn status_tab_steps_display_rows_and_wraps_to_the_first_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = narrow_page_app(dir.path());
        let facts = app.status_facts();
        for width in [40u16, 20] {
            app.apply_action(Action::Status);
            let rows = super::rows(&facts, usize::from(width));
            assert!(
                rows.len() > facts.len(),
                "{width} columns must wrap the facts"
            );
            // The top row before each Tab: every displayed row once, in order.
            for (at, row) in rows.iter().enumerate() {
                assert_eq!(
                    screen(&app, width, 3)[0].trim_end(),
                    row.trim_end(),
                    "Tab {at} at {width} columns"
                );
                app.key(key(KeyCode::Tab));
            }
            assert_eq!(
                screen(&app, width, 3)[0].trim_end(),
                rows[0].trim_end(),
                "Tab on the last row wraps to row 0 at {width} columns"
            );
            app.key(key(KeyCode::Esc));
        }
    }

    // T06S4-201 fix 1 (R-101): a Down read in the same batch as the Enter that opens the page is
    // kept. Opening reset the row bound to 0, so until the first draw that Down was capped away.
    #[test]
    fn status_down_in_the_same_read_as_the_opening_enter_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = narrow_page_app(dir.path());
        let facts = app.status_facts();
        // Enter on 状态 in the palette, then Down: no draw between the two keys.
        app.key(ctrl('p'));
        for _ in 0..4 {
            app.key(key(KeyCode::Down));
        }
        app.key(key(KeyCode::Enter));
        app.key(key(KeyCode::Down));
        assert_eq!(
            screen(&app, 40, 8)[0].trim_end(),
            super::rows(&facts, 40)[1].trim_end(),
            "the first draw must show the second row"
        );
    }

    /// T06S4201-R-102: facts that do not wrap still overflow the body. The status row must be the
    /// fact alone. The sizes are the ones the review drew (79×8, 60×7, 120×14).
    #[test]
    fn t06s4201_r102_a_status_page_that_does_not_wrap_clears_its_overflow_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new("status".into(), History::load(dir.path()));
        app.attach("R", "RUNNING");
        app.projection(&serde_json::json!({
            "state": "RUNNING", "revision": 1, "watermark": 7,
            "projection": {
                "mode": "BUILD", "blocked_reason": "x",
                "ui": {"task": {"task_id": "T-1", "phase": "implement"}},
                "progress": {"spec_id": "s", "spec_revision": 1, "candidate_id": null,
                    "requirements_total": 2, "requirements_accepted": 1, "requirements_degraded": 0,
                    "issues_open": 1, "issues_reopened": 1, "scope_added": 0, "scope_removed": 0},
                "status": {"blocked_tasks": 1, "budget": {"caps": [
                    {"kind": "iterations", "used": 12345678, "limit": 98765432}
                ]}}
            }
        }));
        let mut failures = Vec::new();
        for (w, h) in [(79u16, 8u16), (60, 7), (120, 14)] {
            app.apply_action(Action::Status);
            let facts = app.status_facts();
            let wrapped = super::rows(&facts, usize::from(w)).len() > facts.len();
            if wrapped {
                failures.push(format!(
                    "{w}x{h} wraps, so it is not the no-wrap residue case"
                ));
                continue;
            }
            let mut mixed = Vec::new();
            for _ in 0..facts.len() {
                let shown = screen(&app, w, h);
                let last = shown.last().expect("a row").trim_end().to_owned();
                let exact = facts.iter().any(|fact| fact.trim_end() == last);
                let starts = facts
                    .iter()
                    .any(|fact| !fact.is_empty() && last.starts_with(fact.as_str()));
                if starts && !exact {
                    mixed.push(last);
                }
                app.key(key(KeyCode::Down));
            }
            if !mixed.is_empty() {
                failures.push(format!(
                    "{w}x{h}: overflow keeps the hint under a fact that fits: {mixed:?}"
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
