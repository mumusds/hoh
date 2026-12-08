//! AC-016-04 (TEST-016-04, unit; ADR-041 decision 80): one projection holding PASS, FAIL, BLOCKED, UNKNOWN, STALE,
//! DEGRADED and REOPENED items, selected and unselected, drawn on ratatui's TestBackend at 80, 120 and 180 columns
//! with the colour set (`ui.icons = "auto"`) and with NO_COLOR + `ui.icons = "ascii"`. The projection is one Run R:
//! getRun at H40 (its link went stale, one attempt's tracking is degraded) and its Task, Issue and Evidence pages at
//! H41, each drawer opened through the palette and its item rows selected in turn. Every frame is a real
//! `App::draw`; nothing here draws a widget of its own. Self-test of the developer, not acceptance.

use super::app::{App, DrawerKind, DrawerRead};
use super::history::History;
use super::icons::{Icon, IconSet};
use super::style::{Look, Status};
use super::tests::{ctrl, key};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier};
use serde_json::{Value, json};

const WIDTHS: [u16; 3] = [80, 120, 180];
const HEIGHT: u16 = 32;
const COLOUR: Look = Look {
    color: true,
    icons: IconSet::Auto,
};
const PLAIN: Look = Look {
    color: false,
    icons: IconSet::Ascii,
};
/// User text in the editor: drawn as typed in every look, never replaced by an icon's ASCII form.
const DRAFT: &str = "草稿→…·";

/// One drawer of the projection: its palette row, kind, page at H41, the lines above its items, and each item's id
/// with the status the client marks (None: drawn as its text alone).
struct Drawer {
    row: usize,
    kind: DrawerKind,
    page: Value,
    header: usize,
    items: Vec<(&'static str, Option<Status>)>,
}

fn drawers() -> Vec<Drawer> {
    vec![
        Drawer {
            row: 7,
            kind: DrawerKind::Task,
            page: json!({"watermark": 41, "items": [
                {"task_id": "T-1", "state": "BLOCKED", "role": "developer", "lease_holder": null},
                {"task_id": "T-2", "state": "RUNNING", "role": "developer", "lease_holder": "A-7"}]}),
            header: 2,
            items: vec![("T-1", Some(Status::Blocked)), ("T-2", None)],
        },
        Drawer {
            row: 8,
            kind: DrawerKind::Issue,
            page: json!({"watermark": 41, "items": [
                {"issue_id": "I-1", "severity": "high", "state": "REOPENED", "report_id": "rep-1", "finding_id": "F-1"},
                {"issue_id": "I-2", "severity": "low", "state": "OPEN", "report_id": "rep-2", "finding_id": "F-2"}]}),
            header: 1,
            items: vec![("I-1", Some(Status::Reopened)), ("I-2", None)],
        },
        Drawer {
            row: 9,
            kind: DrawerKind::Evidence,
            page: json!({"watermark": 41, "items": [
                {"evidence_id": "E-1", "candidate_id": "cand-1", "check_id": "unit", "outcome": "PASS",
                 "artifact": {"sha256": "ab12", "path": "logs/unit.log"}},
                {"evidence_id": "E-2", "candidate_id": "cand-1", "check_id": "integration", "outcome": "FAIL",
                 "artifact": {"sha256": "cd34", "path": "logs/integration.log"}},
                {"evidence_id": "E-3", "candidate_id": "cand-1", "check_id": "live", "outcome": "BLOCKED",
                 "artifact": {"sha256": "ef56", "path": "logs/live.log"}},
                {"evidence_id": "E-4", "candidate_id": "cand-1", "check_id": "soak", "outcome": "UNKNOWN",
                 "artifact": {"sha256": "ab78", "path": "logs/soak.log"}},
                {"evidence_id": "E-5", "candidate_id": "cand-1", "check_id": "tui-pty", "outcome": "DEGRADED",
                 "artifact": {"sha256": "cd90", "path": "logs/tui-pty.log"}},
                {"evidence_id": "E-6", "candidate_id": "cand-0", "check_id": "unit", "outcome": "STALE",
                 "artifact": {"sha256": "ef12", "path": "logs/unit-old.log"}}]}),
            header: 1,
            items: vec![
                ("E-1", Some(Status::Pass)),
                ("E-2", Some(Status::Fail)),
                ("E-3", Some(Status::Blocked)),
                ("E-4", Some(Status::Unknown)),
                ("E-5", Some(Status::Degraded)),
                ("E-6", Some(Status::Stale)),
            ],
        },
    ]
}

/// Run R attached at H40 in `look`, the draft typed, the link stale and one attempt tracked degraded.
fn attached(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.attach("R", "RUNNING");
    app.projection(&json!({
        "state": "RUNNING", "revision": 7, "watermark": 40,
        "projection": {"mode": "BUILD", "active_roles": [], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
            {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"}
        ], "ui": {
            "baseline": {"commit": "a".repeat(40), "source": "candidate:cand-1"},
            "run_baseline": {"head": "b".repeat(40), "baseline_complete": true, "dirty": []},
            "task": {"task_id": "T-1", "phase": "implement"},
            "index_status": {"state": "ready", "generation": 1, "indexed_through": 40}
        }}
    }));
    app.tracking(&json!([{"attempt_id": "A-7"}]));
    app.mark_stale();
    for c in DRAFT.chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app
}

/// One drawn frame of the projection.
struct Frame {
    look: Look,
    width: u16,
    /// The drawer, and the index into its items of the selected one.
    drawer: usize,
    selected: usize,
    buffer: Buffer,
}

impl Frame {
    fn what(&self) -> String {
        format!(
            "look {:?} width {} drawer {} selected {}",
            self.look, self.width, self.drawer, self.selected
        )
    }

    /// Row `y` as drawn, with every style stripped: each grapheme once, its continuation cells skipped.
    fn row(&self, y: u16) -> String {
        self.cells(y).into_iter().map(|(_, g)| g).collect()
    }

    /// Row `y`'s graphemes with the column each starts at.
    fn cells(&self, y: u16) -> Vec<(u16, String)> {
        let mut out = Vec::new();
        let mut x = 0;
        while x < self.width {
            let symbol = self.buffer[(x, y)].symbol().to_owned();
            let span = symbol.as_str().cell_width().max(1);
            out.push((x, symbol));
            x += span;
        }
        out
    }

    fn rows(&self) -> Vec<String> {
        (0..HEIGHT).map(|y| self.row(y)).collect()
    }

    /// The drawer row of item `id`: inside the border, after the focus column and the status marker, it starts with
    /// the id and the row separator.
    fn item(&self, id: &str) -> Option<(u16, String)> {
        let dot = Icon::Dot.glyph(self.look.icons);
        let needle = format!("{id} {dot} ");
        (0..HEIGHT).map(|y| (y, self.row(y))).find(|(_, row)| {
            let body = inside(row);
            let body = body
                .strip_prefix("> ")
                .or_else(|| body.strip_prefix("  "))
                .unwrap_or(body);
            let bytes = body.as_bytes();
            let body = if bytes.len() >= 4 && bytes[0] == b'[' && &bytes[2..4] == b"] " {
                &body[4..]
            } else {
                body
            };
            body.starts_with(&needle)
        })
    }

    fn joined(&self) -> String {
        self.rows().join("\n")
    }
}

/// Every frame: each look, width, drawer and selected item (the item rows selected in turn with ↓).
fn frames() -> Vec<Frame> {
    let dir = tempfile::Builder::new()
        .prefix("t08s2-style-")
        .tempdir()
        .expect("tempdir");
    let mut frames = Vec::new();
    for look in [COLOUR, PLAIN] {
        for (index, drawer) in drawers().into_iter().enumerate() {
            for selected in 0..drawer.items.len() {
                let mut app = attached(dir.path(), look);
                app.key(ctrl('p'));
                for _ in 0..drawer.row {
                    app.key(key(KeyCode::Down));
                }
                app.key(key(KeyCode::Enter));
                let read = DrawerRead {
                    run_id: "R".to_owned(),
                    kind: drawer.kind,
                };
                assert_eq!(app.take_pending_drawer_read().as_ref(), Some(&read));
                app.apply_drawer_page(&read, Ok(drawer.page.clone()));
                for _ in 0..drawer.header + selected {
                    app.key(key(KeyCode::Down));
                }
                for width in WIDTHS {
                    let mut terminal =
                        Terminal::new(TestBackend::new(width, HEIGHT)).expect("terminal");
                    terminal.draw(|f| app.draw(f)).expect("draw");
                    frames.push(Frame {
                        look,
                        width,
                        drawer: index,
                        selected,
                        buffer: terminal.backend().buffer().clone(),
                    });
                }
                assert!(app.take_requests().is_empty(), "a drawer queued a command");
            }
        }
    }
    frames
}

/// The status marker leading `row` before item `id`, after the focus column.
fn marker_of(row: &str, id: &str) -> String {
    let at = row.find(&format!("{id} ")).unwrap_or(0);
    row[..at]
        .trim_end()
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The text inside the drawer's border on `row`: what follows its left `│`.
fn inside(row: &str) -> &str {
    row.trim_start().strip_prefix('│').unwrap_or(row)
}

/// TEST-016-04 (a): with every style stripped, each status's text (marker and word) is the one the status table
/// gives it, the seven are pairwise distinct, and so are the seven markers alone; the bar's own stale and degraded
/// facts are drawn as their words. Checked in both looks at every width.
#[test]
fn test_016_04_a_each_status_stays_distinct_without_styles() {
    let frames = frames();
    let mut failures = Vec::new();
    for look in [COLOUR, PLAIN] {
        for width in WIDTHS {
            let mine: Vec<&Frame> = frames
                .iter()
                .filter(|f| f.look == look && f.width == width)
                .collect();
            let mut chips: Vec<(Status, String, String)> = Vec::new();
            for status in Status::ALL {
                let found = drawers().iter().enumerate().find_map(|(index, drawer)| {
                    let (id, _) = drawer.items.iter().find(|(_, s)| *s == Some(status))?;
                    let frame = mine.iter().find(|f| f.drawer == index)?;
                    let (_, row) = frame.item(id)?;
                    let word = status.word();
                    let has_word = row.contains(&format!(" {word} "));
                    Some((marker_of(&row, id), has_word, row))
                });
                match found {
                    Some((marker, true, _)) => {
                        let chip = format!("{marker} {}", status.word());
                        if chip != format!("{} {}", status.marker(), status.word()) {
                            failures.push(format!(
                                "{look:?} {width}: {status:?} is drawn {chip:?}, not {:?}",
                                format!("{} {}", status.marker(), status.word())
                            ));
                        }
                        chips.push((status, marker, chip));
                    }
                    Some((_, false, row)) => failures.push(format!(
                        "{look:?} {width}: {status:?} word missing in {row:?}"
                    )),
                    None => failures.push(format!("{look:?} {width}: no row for {status:?}")),
                }
            }
            for (i, (a, marker_a, chip_a)) in chips.iter().enumerate() {
                for (b, marker_b, chip_b) in &chips[i + 1..] {
                    if chip_a == chip_b {
                        failures.push(format!("{look:?} {width}: {a:?} and {b:?} both {chip_a:?}"));
                    }
                    if marker_a == marker_b {
                        failures.push(format!(
                            "{look:?} {width}: {a:?} and {b:?} share the marker {marker_a:?}"
                        ));
                    }
                }
            }
            // The bar's own facts: the link's stale and the degraded tracking, each drawn as its words (their
            // format is fixed by the existing status-bar tests: `#105 · stale`, `跟踪降级 1 │`).
            for frame in &mine {
                let text = frame.joined();
                let dot = Icon::Dot.glyph(look.icons);
                let bar = Icon::Bar.glyph(look.icons);
                let stale = format!(" {dot} stale {dot} ");
                let degraded = format!(" {dot} 跟踪降级 1 {bar} ");
                for want in [&stale, &degraded] {
                    if !text.contains(want.as_str()) {
                        failures.push(format!("{}: the status bar lacks {want:?}", frame.what()));
                    }
                }
            }
        }
    }
    failures.dedup();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// TEST-016-04 (b): the selected item's row starts with the ASCII focus marker `>` inside the drawer, and every
/// unselected item's row does not; in both looks (the focus marker is never drawn by colour alone).
#[test]
fn test_016_04_b_the_selected_item_has_the_ascii_focus_marker() {
    let mut failures = Vec::new();
    for frame in frames() {
        let drawer = &drawers()[frame.drawer];
        // The selected row is the drawer's top row: the items above it are scrolled off.
        for (index, (id, _)) in drawer.items.iter().enumerate().skip(frame.selected) {
            let Some((_, row)) = frame.item(id) else {
                failures.push(format!("{}: no row for {id}", frame.what()));
                continue;
            };
            let focused = inside(&row).starts_with("> ");
            if index == frame.selected && !focused {
                failures.push(format!(
                    "{}: selected {id} lacks '> ': {row:?}",
                    frame.what()
                ));
            }
            if index != frame.selected && inside(&row).trim_start().starts_with('>') {
                failures.push(format!(
                    "{}: unselected {id} has '>': {row:?}",
                    frame.what()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// TEST-016-04 (c): under NO_COLOR no cell has a foreground or background colour, while the selected row keeps a
/// non-colour attribute (reverse video) and the status markers stay bold; the colour set does colour each marker.
#[test]
fn test_016_04_c_no_color_draws_no_colour_and_keeps_the_focus_attribute() {
    let mut failures = Vec::new();
    for frame in frames() {
        if frame.look == PLAIN {
            for y in 0..HEIGHT {
                for x in 0..frame.width {
                    let cell = &frame.buffer[(x, y)];
                    if cell.fg != Color::Reset || cell.bg != Color::Reset {
                        failures.push(format!(
                            "{}: cell ({x},{y}) {:?} has fg {:?} bg {:?}",
                            frame.what(),
                            cell.symbol(),
                            cell.fg,
                            cell.bg
                        ));
                    }
                }
            }
        }
        let drawer = &drawers()[frame.drawer];
        for (index, (id, status)) in drawer.items.iter().enumerate().skip(frame.selected) {
            let Some((y, row)) = frame.item(id) else {
                failures.push(format!("{}: no row for {id}", frame.what()));
                continue;
            };
            let cells = frame.cells(y);
            if index == frame.selected {
                match cells.iter().find(|(_, g)| g == ">") {
                    Some((x, _)) => {
                        let m = frame.buffer[(*x, y)].modifier;
                        if !m.contains(Modifier::REVERSED) {
                            failures.push(format!(
                                "{}: selected {id}'s '>' is {m:?}, not reversed: {row:?}",
                                frame.what()
                            ));
                        }
                    }
                    None => failures.push(format!("{}: selected {id} has no '>'", frame.what())),
                }
            }
            let Some(status) = status else { continue };
            let marker = status.marker();
            let start = row
                .find(&format!("{marker} {id}"))
                .map(|at| row[..at].chars().count());
            let Some((x, _)) = start.and_then(|n| cells.get(n)) else {
                failures.push(format!("{}: {id} lacks {marker}: {row:?}", frame.what()));
                continue;
            };
            let cell = &frame.buffer[(*x, y)];
            if !cell.modifier.contains(Modifier::BOLD) {
                failures.push(format!("{}: {id}'s marker is not bold", frame.what()));
            }
            if frame.look == COLOUR && cell.fg == Color::Reset {
                failures.push(format!(
                    "{}: {id}'s marker has no colour in the colour set",
                    frame.what()
                ));
            }
        }
    }
    failures.truncate(40);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// TEST-016-04 (d): no row is wider than the frame by the committed width table (CR-028 第 6 稿 rule 3: the
/// intersection of every committed platform's path tables), and every grapheme drawn is one the table draws as
/// itself, in the cells ratatui gave it.
#[test]
fn test_016_04_d_no_row_exceeds_the_display_width_by_the_committed_table() {
    let table = crate::width::Intersection::embedded().expect("embedded width tables");
    let mut failures = Vec::new();
    for frame in frames() {
        for y in 0..HEIGHT {
            let mut used = 0usize;
            for (x, g) in frame.cells(y) {
                let placed = usize::from(g.as_str().cell_width().max(1));
                match table.cells(&g) {
                    Some(measured) if usize::from(measured) == placed => used += placed,
                    other => {
                        failures.push(format!(
                            "{}: ({x},{y}) {g:?} measured {other:?}, drawn in {placed}",
                            frame.what()
                        ));
                        used += table.columns(&g);
                    }
                }
            }
            if used > usize::from(frame.width) {
                failures.push(format!(
                    "{}: row {y} takes {used} > {} cells: {:?}",
                    frame.what(),
                    frame.width,
                    frame.row(y)
                ));
            }
        }
    }
    failures.truncate(40);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// TEST-016-04 (e): no required action is drawn as an icon alone: wherever the ↑↓ icon (or its ASCII form) names
/// keys, the action's label follows it on the same row, never a separator, another icon or the row's end.
#[test]
fn test_016_04_e_every_action_icon_has_its_label() {
    let separators: Vec<&str> = [
        Icon::Dot,
        Icon::Bar,
        Icon::Arrow,
        Icon::Ellipsis,
        Icon::UpDown,
    ]
    .into_iter()
    .flat_map(|icon| [icon.auto(), icon.ascii()])
    .chain(["│", "┐", "┘"])
    .collect();
    let mut failures = Vec::new();
    let mut seen = 0usize;
    for frame in frames() {
        let icon = Icon::UpDown.glyph(frame.look.icons);
        for (y, row) in frame.rows().iter().enumerate() {
            for (at, _) in row.match_indices(icon) {
                seen += 1;
                let rest = &row[at + icon.len()..];
                let label = rest.strip_prefix(' ').and_then(|r| r.split(' ').next());
                match label {
                    Some(label)
                        if !label.is_empty()
                            && !separators.iter().any(|s| label.starts_with(s)) => {}
                    _ => failures.push(format!(
                        "{}: row {y} has {icon:?} without a label: {row:?}",
                        frame.what()
                    )),
                }
            }
        }
    }
    assert!(seen > 0, "no frame draws the ↑↓ icon");
    assert!(failures.is_empty(), "{failures:#?}");
}

/// TEST-016-04 (f): with `ui.icons = "ascii"` every grapheme drawn is printable ASCII, a plain box border on the
/// drawer's border, the Chinese UI text (CJK ideographs, CJK and fullwidth punctuation) or the user's draft as typed;
/// no icon glyph is drawn anywhere else. The colour set (auto) does draw the icon glyphs, so the check is not vacuous.
#[test]
fn test_016_04_f_ascii_icons_draw_no_glyph_outside_ascii_but_borders_and_text() {
    let mut failures = Vec::new();
    let mut auto_icons = 0usize;
    for frame in frames() {
        if frame.look == COLOUR {
            let text = frame.joined();
            auto_icons += Icon::ALL
                .iter()
                .filter(|icon| text.contains(icon.auto()))
                .count();
            continue;
        }
        // The drawer's box: its top-left and bottom-right corners.
        let rows = frame.rows();
        let top = rows.iter().position(|r| r.contains('┌'));
        let bottom = rows.iter().rposition(|r| r.contains('└'));
        let (Some(top), Some(bottom)) = (top, bottom) else {
            failures.push(format!("{}: no drawer box", frame.what()));
            continue;
        };
        let top = u16::try_from(top).unwrap_or(0);
        let bottom = u16::try_from(bottom).unwrap_or(0);
        let corner = |y: u16, g: &str| {
            frame
                .cells(y)
                .into_iter()
                .find(|(_, c)| c == g)
                .map(|(x, _)| x)
        };
        let (Some(left), Some(right)) = (corner(top, "┌"), corner(top, "┐")) else {
            failures.push(format!("{}: no drawer corners", frame.what()));
            continue;
        };
        for y in 0..HEIGHT {
            let row = frame.row(y);
            // The editor row: the prompt and the draft as the user typed it.
            let draft_from = row
                .find(&format!("> {DRAFT}"))
                .map(|at| row[..at].chars().count() + 2);
            for (n, (x, g)) in frame.cells(y).into_iter().enumerate() {
                if g.bytes().all(|b| (0x20..0x7f).contains(&b)) {
                    continue;
                }
                if draft_from.is_some_and(|from| n >= from && n < from + DRAFT.chars().count()) {
                    continue;
                }
                let on_border = match g.as_str() {
                    "┌" | "┐" => y == top && (x == left || x == right),
                    "└" | "┘" => y == bottom && (x == left || x == right),
                    "─" => (y == top || y == bottom) && x > left && x < right,
                    "│" => y > top && y < bottom && (x == left || x == right),
                    _ => false,
                };
                if on_border || g.chars().all(chinese_text) {
                    continue;
                }
                failures.push(format!("{}: ({x},{y}) draws {g:?}: {row:?}", frame.what()));
            }
        }
        if !frame.joined().contains(&format!("> {DRAFT}")) {
            failures.push(format!("{}: the draft is not drawn as typed", frame.what()));
        }
    }
    assert!(auto_icons > 0, "the auto icon set drew no icon glyph");
    failures.truncate(40);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The Chinese UI copy's characters: CJK ideographs, CJK symbols and punctuation, fullwidth forms.
fn chinese_text(c: char) -> bool {
    matches!(u32::from(c), 0x4E00..=0x9FFF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}
