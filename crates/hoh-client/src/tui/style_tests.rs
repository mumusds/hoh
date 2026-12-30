//! AC-016-04 (TEST-016-04, unit; ADR-041 decision 80): one projection holding PASS, FAIL, BLOCKED, UNKNOWN, STALE,
//! DEGRADED and REOPENED items, selected and unselected, drawn on ratatui's TestBackend at 80, 120 and 180 columns
//! with the colour set (`ui.icons = "auto"`) and with NO_COLOR + `ui.icons = "ascii"`. The projection is one Run R,
//! BLOCKED: getRun at H40 (its link went stale, one attempt's tracking is degraded) and its Task, Issue and Evidence
//! pages at H41, each drawer opened through the palette and its item rows selected in turn; the same host's Run list
//! (R BLOCKED with a goal wider than every frame, S RUNNING, P PAUSED) in the workspace and in the Run picker; R's
//! timeline at H41-H45 (a Task blocked, a candidate gone stale, a decision unblocking the Task, an input rejected with
//! a long reason), its `/status` answer, its factual status rows (no current task: the phase is R's state) and its
//! Status page; and every selectable control of the client. Every frame is a real `App::draw`; nothing here draws a
//! widget of its own. Self-test of the developer, not acceptance.

pub(in crate::tui) mod evidence;

use self::evidence::{assert, assert_eq, claim_eq, wrong_if};
use super::app::{App, DrawerKind, DrawerRead, Request};
use super::history::History;
use super::icons::{Icon, IconSet};
use super::statusline::{StatusInput, diagnosis_line, render_factual_lines, status_page_facts};
use super::style::{Look, Status};
use super::tests::{ctrl, key, typed};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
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
const LOOKS: [Look; 2] = [COLOUR, PLAIN];
/// User text in the editor: drawn as typed in every look, never replaced by an icon's ASCII form.
const DRAFT: &str = "草稿→…·";

/// A status drawn inline with every style stripped: its word as the surface names it, a space and the status's
/// distinct ASCII marker (ADR-041 decision 80).
fn chip(status: Status, word: &str) -> String {
    format!("{word} {}", status.marker())
}

/// ASCII text wider than every frame, ending in `END` so a row that kept its tail was not cut.
fn long(tag: &str) -> String {
    format!("{tag}-{}-END", "x".repeat(250))
}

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

/// R's team: the commander and the developer.
fn team() -> Value {
    json!([
        {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
        {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"}
    ])
}

/// Run R, BLOCKED, attached at H40 in `look`, the draft typed, the link stale and one attempt tracked degraded.
fn attached(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.attach("R", "BLOCKED");
    app.projection(&json!({
        "state": "BLOCKED", "revision": 7, "watermark": 40,
        "projection": {"mode": "BUILD", "active_roles": [], "team": team(), "ui": {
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

/// Row `y` of `buffer` as drawn: each grapheme with the column it starts at, its continuation cells skipped.
fn cells_of(buffer: &Buffer, width: u16, y: u16) -> Vec<(u16, String)> {
    let mut out = Vec::new();
    let mut x = 0;
    while x < width {
        let symbol = buffer[(x, y)].symbol().to_owned();
        let span = super::tests::observed_span(&buffer[(x, y)]);
        out.push((x, symbol));
        x += span;
    }
    out
}

/// One drawn frame of the drawer projection.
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
        cells_of(&self.buffer, self.width, y)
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

/// A drawn frame into the open case: its text and, beside it, every run of cells with a look of its own.
fn drawn(what: &str, look: Look, width: u16, buffer: &Buffer) {
    if !evidence::recording("") {
        return;
    }
    evidence::input(format!("{what}: {look:?}, {width} columns, {HEIGHT} rows"));
    evidence::action(format!("draw {what} at {width} columns"));
    let mut rows = Vec::new();
    let mut looks: Vec<Value> = Vec::new();
    for y in 0..HEIGHT {
        rows.push(
            cells_of(buffer, width, y)
                .into_iter()
                .map(|(_, g)| g)
                .collect::<String>(),
        );
        let mut runs: Vec<(u16, u16, String)> = Vec::new();
        for x in 0..width {
            let cell = &buffer[(x, y)];
            let style = format!("{:?} on {:?} {:?}", cell.fg, cell.bg, cell.modifier);
            match runs.last_mut() {
                Some((_, to, same)) if *same == style => *to = x,
                _ => runs.push((x, x, style)),
            }
        }
        looks.push(json!(runs));
    }
    let icons = if look == COLOUR { "colour" } else { "plain" };
    let at = json!({"frame": what, "look": format!("{look:?}"), "width": width, "cells": looks});
    evidence::screen(&format!("{icons}-{width}"), &rows.join("\n"), at);
}

/// Every frame: each look, width, drawer and selected item (the item rows selected in turn with ↓).
fn frames() -> Vec<Frame> {
    let dir = tempfile::Builder::new()
        .prefix("t08s2-style-")
        .tempdir()
        .expect("tempdir");
    let mut frames = Vec::new();
    for look in LOOKS {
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
                    let what = format!("drawer {index} selected {selected}");
                    drawn(&what, look, width, terminal.backend().buffer());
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

/// One drawn frame of a surface outside the drawer projection: what it shows, in `look` at `width`.
struct Shot {
    what: String,
    look: Look,
    width: u16,
    buffer: Buffer,
}

impl Shot {
    fn name(&self) -> String {
        format!("{} look {:?} width {}", self.what, self.look, self.width)
    }

    fn cells(&self, y: u16) -> Vec<(u16, String)> {
        cells_of(&self.buffer, self.width, y)
    }

    fn row(&self, y: u16) -> String {
        self.cells(y).into_iter().map(|(_, g)| g).collect()
    }

    fn rows(&self) -> Vec<String> {
        (0..HEIGHT).map(|y| self.row(y)).collect()
    }

    fn joined(&self) -> String {
        self.rows().join("\n")
    }

    /// The first row from `from` to `to` holding `needle`, with the column of the grapheme it starts at.
    fn find_in(&self, needle: &str, from: u16, to: u16) -> Option<(u16, u16, String)> {
        (from..=to).find_map(|y| {
            let row = self.row(y);
            let at = row.find(needle)?;
            let n = row[..at].chars().count();
            let (x, _) = self.cells(y).get(n).cloned()?;
            Some((y, x, row))
        })
    }
}

fn shoot(app: &App, what: &str, look: Look, width: u16) -> Shot {
    let mut terminal = Terminal::new(TestBackend::new(width, HEIGHT)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    drawn(what, look, width, terminal.backend().buffer());
    Shot {
        what: what.to_owned(),
        look,
        width,
        buffer: terminal.backend().buffer().clone(),
    }
}

/// `app`'s palette row `row` chosen.
fn palette(app: &mut App, row: usize) {
    app.key(ctrl('p'));
    for _ in 0..row {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
}

/// The same host's runs as list_runs gives them: R BLOCKED with a goal wider than every frame, S RUNNING, P PAUSED.
fn runs() -> Vec<Value> {
    let run = |id: &str, state: &str, created: &str, reason: Value, goal: Value| {
        json!({"run_id": id, "state": state, "label": state, "mode": "AUTO", "revision": 1,
               "resume_state": null, "blocked_reason": reason, "created_at": created, "goal": goal})
    };
    vec![
        run(
            "R-0000001",
            "BLOCKED",
            "2026-12-03T00:00:00Z",
            json!("NEED_DECISION"),
            json!(long("goal")),
        ),
        run(
            "S-0000002",
            "RUNNING",
            "2026-12-02T00:00:00Z",
            Value::Null,
            json!("short goal"),
        ),
        run(
            "P-0000003",
            "PAUSED",
            "2026-12-01T00:00:00Z",
            Value::Null,
            json!("paused goal"),
        ),
    ]
}

/// The workspace with no Run attached, listing [`runs`], in `look`.
fn workspace(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.list(&runs());
    app
}

/// The Run list in the workspace, and the Run picker with each of its rows selected in turn, in both looks at every
/// width.
fn run_shots(dir: &std::path::Path) -> Vec<Shot> {
    let mut shots = Vec::new();
    for look in LOOKS {
        let app = workspace(dir, look);
        for width in WIDTHS {
            shots.push(shoot(&app, "run list", look, width));
        }
        for selected in 0..runs().len() {
            let mut app = workspace(dir, look);
            app.pick();
            for _ in 0..selected {
                app.key(key(KeyCode::Down));
            }
            for width in WIDTHS {
                shots.push(shoot(
                    &app,
                    &format!("run picker selected {selected}"),
                    look,
                    width,
                ));
            }
        }
    }
    shots
}

/// R's getRun at H40 without a current task (its phase is its state, BLOCKED), with progress and a branch wider
/// than every frame (the git field is left to the Status page).
fn timeline_snapshot() -> Value {
    json!({
        "state": "BLOCKED", "revision": 7, "watermark": 40,
        "projection": {"mode": "BUILD", "active_roles": [], "team": team(),
            "progress": {"spec_id": "spec-1", "spec_revision": 1, "requirements_accepted": 1,
                "requirements_total": 2, "requirements_degraded": 0, "scope_added": 0, "scope_removed": 0,
                "issues_open": 1, "issues_reopened": 1},
            "status": {"blocked_tasks": 1, "git_branch": long("branch")},
            "ui": {
                "baseline": {"commit": "a".repeat(40), "source": "candidate:cand-1"},
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 40}
            }}
    })
}

/// R attached BLOCKED at H40 ([`timeline_snapshot`]), then at H41-H45 a Task blocked, a candidate gone stale, a
/// decision unblocking the Task and an input rejected with a reason wider than every frame; `/status` answered.
fn timeline(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.attach("R", "BLOCKED");
    app.projection(&timeline_snapshot());
    for event in [
        json!({"seq": 41, "event_id": "e41", "run_id": "R", "kind": "task.blocked",
               "payload": {"task_id": "T-1", "from": "RUNNING", "to": "BLOCKED"}}),
        json!({"seq": 42, "event_id": "e42", "run_id": "R", "kind": "candidate.stale",
               "payload": {"candidate_id": "cand-0", "git_commit": "c".repeat(40), "from": "ACCEPTED", "to": "STALE"}}),
        json!({"seq": 43, "event_id": "e43", "run_id": "R", "kind": "decision.applied",
               "payload": {"decision_id": "D-1", "kind": "transition_task",
                           "task": {"task_id": "T-1", "from": "BLOCKED", "to": "READY"}}}),
        json!({"seq": 44, "event_id": "e44", "run_id": "R", "kind": "input.accepted",
               "payload": {"input_id": "in-1", "command_id": "cmd-1"}}),
        json!({"seq": 45, "event_id": "e45", "run_id": "R", "kind": "input.rejected",
               "payload": {"input_id": "in-1", "reason": long("reason")}}),
    ] {
        app.event(&event);
    }
    typed(&mut app, "/status");
    app.key(key(KeyCode::Enter));
    app
}

/// R's timeline, and its Status page, in both looks at every width.
fn timeline_shots(dir: &std::path::Path) -> Vec<Shot> {
    let mut shots = Vec::new();
    for look in LOOKS {
        let app = timeline(dir, look);
        for width in WIDTHS {
            shots.push(shoot(&app, "timeline", look, width));
        }
        let mut app = timeline(dir, look);
        palette(&mut app, 4);
        for width in WIDTHS {
            shots.push(shoot(&app, "status page", look, width));
        }
    }
    shots
}

/// R's factual status rows, Status page facts and 1×1 diagnosis at `width`, from [`timeline_snapshot`].
fn status_texts(look: Look, width: usize) -> (Vec<String>, Vec<String>, String) {
    let snapshot = timeline_snapshot();
    let fields: Vec<String> = Vec::new();
    let input = StatusInput {
        mode_label: "BUILD",
        mode_plain: "BUILD",
        level: "standard",
        fields: &fields,
        snapshot: Some(&snapshot),
        run_label: Some("BLOCKED"),
        last_applied_seq: Some(40),
        focused: None,
        now_epoch_secs: None,
        icons: look.icons,
    };
    let (rows, omitted) = render_factual_lines(&input, width);
    (
        rows,
        status_page_facts(&input, &omitted),
        diagnosis_line(&input),
    )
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
/// gives it, the seven are pairwise distinct, and so are the seven markers alone. Every other surface that draws one
/// of the seven draws it as its word and its marker (`BLOCKED [#]`): the top bar's Run, the status bar's own stale
/// and degraded facts (`stale [~]`, `跟踪降级 1 [-]`), the Run list and the Run picker, R's timeline (a Task's and a
/// candidate's transitions, a decision's effect), its `/status` answer, its factual status rows, Status page and
/// 1×1 diagnosis (the phase is R's state); another status word (RUNNING, PAUSED, READY) stays as it is. Checked in
/// both looks at every width.
#[test]
fn test_016_04_a_each_status_stays_distinct_without_styles() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "a_each_status_stays_distinct_without_styles",
        "fixture",
    );
    let frames = frames();
    let mut failures = Vec::new();
    for look in LOOKS {
        let (dot, bar) = (Icon::Dot.glyph(look.icons), Icon::Bar.glyph(look.icons));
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
                        claim_eq!(
                            failures,
                            chip,
                            format!("{} {}", status.marker(), status.word()),
                            format!(
                                "{look:?} {width}: {status:?} is drawn {chip:?}, not {:?}",
                                format!("{} {}", status.marker(), status.word())
                            )
                        );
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
                    wrong_if!(
                        failures,
                        chip_a == chip_b,
                        format!("{look:?} {width}: {a:?} and {b:?} both {chip_a:?}")
                    );
                    wrong_if!(
                        failures,
                        marker_a == marker_b,
                        format!("{look:?} {width}: {a:?} and {b:?} share the marker {marker_a:?}")
                    );
                }
            }
            // The top bar's Run and the status bar's own facts: the link's stale and the degraded tracking, each
            // with its status's marker.
            for frame in &mine {
                let rows = frame.rows();
                let top = format!("run R {} {bar}", chip(Status::Blocked, "BLOCKED"));
                wrong_if!(
                    failures,
                    !rows[0].contains(&top),
                    format!("{}: the top bar lacks {top:?}: {:?}", frame.what(), rows[0])
                );
                let facts = format!(
                    " {dot} {} {dot} {} {bar} ",
                    chip(Status::Stale, "stale"),
                    chip(Status::Degraded, "跟踪降级 1")
                );
                let last = &rows[usize::from(HEIGHT) - 1];
                wrong_if!(
                    failures,
                    !last.contains(&facts),
                    format!("{}: the status bar lacks {facts:?}: {last:?}", frame.what())
                );
            }
        }
    }
    let dir = tempfile::Builder::new()
        .prefix("t08s2-style-")
        .tempdir()
        .expect("tempdir");
    // The Run list and the Run picker: R's label with its marker; S's and P's words as they are.
    let blocked = format!(
        "R-000000  {}  NEED_DECISION  goal-",
        chip(Status::Blocked, "BLOCKED")
    );
    for shot in run_shots(dir.path()) {
        let rows = shot.rows();
        let listed = |prefix: &str| -> Option<String> {
            rows.iter().find_map(|row| {
                let text = if shot.what == "run list" {
                    row.as_str()
                } else {
                    let inner = inside(row);
                    inner
                        .strip_prefix("> ")
                        .or_else(|| inner.strip_prefix("  "))?
                };
                text.starts_with(prefix).then(|| text.to_owned())
            })
        };
        let row = listed("R-000000").map(|row| {
            let begins = row.chars().take(blocked.chars().count());
            begins.collect::<String>()
        });
        claim_eq!(
            failures,
            row.as_ref(),
            Some(&blocked),
            format!("{}: R's row begins {row:?}, not {blocked:?}…", shot.name())
        );
        for want in [
            "S-000000  RUNNING  short goal",
            "P-000000  PAUSED  paused goal",
        ] {
            let row = listed(&want[..8]);
            let row = row
                .as_deref()
                .map(|row| row.trim_end().trim_end_matches('│').trim_end());
            claim_eq!(
                failures,
                row,
                Some(want),
                format!("{}: {row:?}, not {want:?}", shot.name())
            );
        }
    }
    // R's timeline, `/status` answer, status rows and Status page.
    for shot in timeline_shots(dir.path()) {
        let look = shot.look;
        let (dot, arrow) = (Icon::Dot.glyph(look.icons), Icon::Arrow.glyph(look.icons));
        let text = shot.joined();
        let wants: Vec<String> = if shot.what == "timeline" {
            vec![
                format!(
                    "#41 task.blocked T-1 RUNNING{arrow}{}",
                    chip(Status::Blocked, "BLOCKED")
                ),
                format!(
                    "#42 candidate.stale cand-0 {} ACCEPTED{arrow}{}",
                    "c".repeat(12),
                    chip(Status::Stale, "STALE")
                ),
                format!(
                    "影响 Task T-1 {}{arrow}READY [#43 e43]",
                    chip(Status::Blocked, "BLOCKED")
                ),
                format!(
                    "Run R {dot} 状态 {} {dot} 模式 BUILD",
                    chip(Status::Blocked, "BLOCKED")
                ),
                format!(" {}/无 ", chip(Status::Blocked, "BLOCKED")),
                format!("run R {} ", chip(Status::Blocked, "BLOCKED")),
            ]
        } else {
            vec![format!("phase {}", chip(Status::Blocked, "BLOCKED"))]
        };
        for want in wants {
            wrong_if!(
                failures,
                !text.contains(&want),
                format!("{}: lacks {want:?}:\n{text}", shot.name())
            );
        }
    }
    for look in LOOKS {
        for width in WIDTHS {
            let (rows, facts, diagnosis) = status_texts(look, usize::from(width));
            let phase = format!(" {}/无", chip(Status::Blocked, "BLOCKED"));
            wrong_if!(
                failures,
                !rows.iter().any(|row| row.contains(&phase)),
                format!("{look:?} {width}: status rows lack {phase:?}: {rows:?}")
            );
            let page = format!("phase {}", chip(Status::Blocked, "BLOCKED"));
            wrong_if!(
                failures,
                !facts.iter().any(|fact| fact == &page),
                format!("{look:?} {width}: Status page lacks {page:?}: {facts:?}")
            );
            let tiny = format!(" phase={} task=", chip(Status::Blocked, "BLOCKED"));
            wrong_if!(
                failures,
                !diagnosis.contains(&tiny),
                format!("{look:?} {width}: diagnosis lacks {tiny:?}: {diagnosis:?}")
            );
        }
    }
    failures.dedup();
    failures.truncate(60);
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// TEST-016-04 (b): the selected item's row starts with the ASCII focus marker `>` inside the drawer, and every
/// unselected item's row does not; in both looks (the focus marker is never drawn by colour alone).
#[test]
fn test_016_04_b_the_selected_item_has_the_ascii_focus_marker() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "b_the_selected_item_has_the_ascii_focus_marker",
        "fixture",
    );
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
            wrong_if!(
                failures,
                index == frame.selected && !focused,
                format!("{}: selected {id} lacks '> ': {row:?}", frame.what())
            );
            wrong_if!(
                failures,
                index != frame.selected && inside(&row).trim_start().starts_with('>'),
                format!("{}: unselected {id} has '>': {row:?}", frame.what())
            );
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// A Run R the agent claude serves in two roles, so `@claude` asks which.
fn two_roles(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.attach("R", "RUNNING");
    app.projection(&json!({
        "state": "RUNNING", "revision": 7,
        "projection": {"mode": "AUTO", "active_roles": [], "team": [
            {"role": "developer", "agent": "claude", "role_epoch": 2},
            {"role": "reviewer", "agent": "claude", "role_epoch": 1}
        ]}
    }));
    app
}

/// Run R BLOCKED on a Plan question with two choices, drawn once so the question takes Tab.
fn question(dir: &std::path::Path, look: Look) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir));
    app.set_look(look);
    app.attach("R", "BLOCKED");
    app.projection(&json!({"state": "BLOCKED", "projection": {
        "mode": "PLAN", "questions": [{"question_id": "Q-one", "text": "请选择发布方式",
        "choices": [{"choice_id": "first", "label": "第一种方式"},
                    {"choice_id": "second", "label": "第二种方式"}]}]}}));
    let _ = shoot(&app, "", look, 120);
    app
}

/// A project with a configuration of its own, so its key settings can be opened.
fn project(dir: &std::path::Path, look: Look) -> App {
    let root = dir.join("project");
    std::fs::create_dir_all(root.join(".hoh")).expect("project");
    std::fs::write(
        root.join(hoh_core::config::FILE),
        "config_version = \"1.0\"\n",
    )
    .expect("configuration");
    let mut app = App::open(&root);
    app.set_look(look);
    app
}

/// One selectable control in one look at one width: the text of its selected entry (drawn after `> `) and of one
/// unselected entry.
struct Control {
    shot: Shot,
    selected: String,
    unselected: String,
}

/// Every selectable control the client draws besides the drawer, each opened as a user opens it: the palette, the
/// slash menu, the Run picker, the Ctrl+C menu, the Team list, the Focus picker, the target picker, the list search,
/// the Plan question's choices and the key settings' input and save focus.
fn controls(dir: &std::path::Path) -> Vec<Control> {
    let mut out = Vec::new();
    for look in LOOKS {
        let dot = Icon::Dot.glyph(look.icons);
        let save = format!("保存 {dot} Enter 保存");
        let mut cases: Vec<(&str, App, &str, &str)> = Vec::new();
        let mut app = attached(dir, look);
        app.key(ctrl('p'));
        cases.push(("palette", app, "工作区", "团队"));
        let mut app = workspace(dir, look);
        typed(&mut app, "/");
        cases.push(("slash menu", app, "/plan", "/build"));
        let mut app = workspace(dir, look);
        app.pick();
        cases.push(("run picker", app, "R-000000", "S-000000"));
        let mut app = attached(dir, look);
        app.key(ctrl('c'));
        app.key(ctrl('c'));
        cases.push(("ctrl+c menu", app, "脱离", "暂停"));
        let mut app = attached(dir, look);
        palette(&mut app, 1);
        cases.push(("team", app, "commander", "developer"));
        let mut app = attached(dir, look);
        palette(&mut app, 2);
        cases.push(("focus picker", app, "commander", "developer"));
        let mut app = two_roles(dir, look);
        typed(&mut app, "@claude hi");
        app.key(key(KeyCode::Enter));
        for (exchange, request) in app.take_bound_requests() {
            if let Request::ResolveTarget {
                name,
                text,
                draft,
                role_only,
            } = request
            {
                app.target(&exchange, &name, &text, &draft, role_only);
            }
        }
        cases.push(("target picker", app, "developer", "reviewer"));
        let mut app = workspace(dir, look);
        let _ = shoot(&app, "", look, 120);
        palette(&mut app, 18);
        cases.push(("list search", app, "R-000000", "S-000000"));
        let mut app = question(dir, look);
        app.key(key(KeyCode::Tab));
        cases.push(("plan question", app, "第一种方式", "第二种方式"));
        let mut app = project(dir, look);
        palette(&mut app, 13);
        cases.push(("key settings input", app, "输入：", &save));
        let mut app = project(dir, look);
        palette(&mut app, 13);
        app.key(key(KeyCode::Tab));
        cases.push(("key settings save", app, &save, "输入："));
        for (what, app, selected, unselected) in cases {
            for width in WIDTHS {
                out.push(Control {
                    shot: shoot(&app, what, look, width),
                    selected: selected.to_owned(),
                    unselected: unselected.to_owned(),
                });
            }
        }
    }
    out
}

/// TEST-016-04 (c): under NO_COLOR no cell has a foreground or background colour, while the selected row keeps a
/// non-colour attribute (reverse video) and the status markers stay bold; the colour set does colour each marker.
/// The same for every selectable control: its selected entry, `>` and text, is reversed in both looks and its
/// unselected entry is not, and under NO_COLOR nothing on the frame has a colour.
#[test]
fn test_016_04_c_no_color_draws_no_colour_and_keeps_the_focus_attribute() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "c_no_color_draws_no_colour_and_keeps_the_focus_attribute",
        "fixture",
    );
    let mut failures = Vec::new();
    for frame in frames() {
        if frame.look == PLAIN {
            for y in 0..HEIGHT {
                for x in 0..frame.width {
                    let cell = &frame.buffer[(x, y)];
                    wrong_if!(
                        failures,
                        cell.fg != Color::Reset || cell.bg != Color::Reset,
                        format!(
                            "{}: cell ({x},{y}) {:?} has fg {:?} bg {:?}",
                            frame.what(),
                            cell.symbol(),
                            cell.fg,
                            cell.bg
                        )
                    );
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
                        wrong_if!(
                            failures,
                            !m.contains(Modifier::REVERSED),
                            format!(
                                "{}: selected {id}'s '>' is {m:?}, not reversed: {row:?}",
                                frame.what()
                            )
                        );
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
            wrong_if!(
                failures,
                !cell.modifier.contains(Modifier::BOLD),
                format!("{}: {id}'s marker is not bold", frame.what())
            );
            wrong_if!(
                failures,
                frame.look == COLOUR && cell.fg == Color::Reset,
                format!(
                    "{}: {id}'s marker has no colour in the colour set",
                    frame.what()
                )
            );
        }
    }
    let dir = tempfile::Builder::new()
        .prefix("t08s2-style-")
        .tempdir()
        .expect("tempdir");
    for control in controls(dir.path()) {
        let shot = &control.shot;
        if shot.look == PLAIN {
            for y in 0..HEIGHT {
                for x in 0..shot.width {
                    let cell = &shot.buffer[(x, y)];
                    wrong_if!(
                        failures,
                        cell.fg != Color::Reset || cell.bg != Color::Reset,
                        format!(
                            "{}: cell ({x},{y}) {:?} has fg {:?} bg {:?}",
                            shot.name(),
                            cell.symbol(),
                            cell.fg,
                            cell.bg
                        )
                    );
                }
            }
        }
        // The control's own rows: inside its box when it draws one (the Plan question is drawn in the body).
        let grid: Vec<Vec<(u16, String)>> = (0..HEIGHT).map(|y| shot.cells(y)).collect();
        let (from, to) = border(&grid).map_or((0, HEIGHT - 1), |(top, bottom, _, _)| (top, bottom));
        match shot.find_in(&format!("> {}", control.selected), from, to) {
            Some((y, x, row)) => {
                let text = shot
                    .cells(y)
                    .into_iter()
                    .find(|(at, _)| *at > x + 1)
                    .map_or(x, |(at, _)| at);
                for at in [x, text] {
                    let m = shot.buffer[(at, y)].modifier;
                    wrong_if!(
                        failures,
                        !m.contains(Modifier::REVERSED),
                        format!(
                            "{}: the selected {:?} at ({at},{y}) is {m:?}, not reversed: {row:?}",
                            shot.name(),
                            control.selected
                        )
                    );
                }
            }
            None => failures.push(format!(
                "{}: no selected {:?} after '> ':\n{}",
                shot.name(),
                control.selected,
                shot.joined()
            )),
        }
        let unselected = (from..=to).find_map(|y| {
            let row = shot.row(y);
            let at = row.find(control.unselected.as_str())?;
            let before = row[..at].trim_end();
            (!before.ends_with('>')).then(|| (y, row[..at].chars().count(), row))
        });
        match unselected {
            Some((y, n, row)) => {
                if let Some((x, _)) = shot.cells(y).get(n) {
                    let m = shot.buffer[(*x, y)].modifier;
                    wrong_if!(
                        failures,
                        m.contains(Modifier::REVERSED),
                        format!(
                            "{}: the unselected {:?} is reversed: {row:?}",
                            shot.name(),
                            control.unselected
                        )
                    );
                }
            }
            None => failures.push(format!(
                "{}: no unselected {:?}:\n{}",
                shot.name(),
                control.unselected,
                shot.joined()
            )),
        }
    }
    failures.truncate(60);
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// TEST-016-04 (d): no row is wider than the frame by the committed width table (CR-028 第 6 稿 rule 3: the
/// intersection of every committed platform's path tables), and every grapheme drawn is one the table draws as
/// itself, in the cells ratatui gave it.
#[test]
fn test_016_04_d_no_row_exceeds_the_display_width_by_the_committed_table() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "d_no_row_exceeds_the_display_width_by_the_committed_table",
        "fixture",
    );
    let table = crate::width::Intersection::embedded().expect("embedded width tables");
    let mut failures = Vec::new();
    for frame in frames() {
        for y in 0..HEIGHT {
            let mut used = 0usize;
            for (x, g) in frame.cells(y) {
                let placed = usize::from(super::tests::observed_span(&frame.buffer[(x, y)]));
                assert_eq!(table.cells(&g), super::tests::expected_span(&g), "{g:?}");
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
            wrong_if!(
                failures,
                used > usize::from(frame.width),
                format!(
                    "{}: row {y} takes {used} > {} cells: {:?}",
                    frame.what(),
                    frame.width,
                    frame.row(y)
                )
            );
        }
    }
    failures.truncate(40);
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// TEST-016-04 (e): no required action is drawn as an icon alone: wherever the ↑↓ icon (or its ASCII form) names
/// keys, the action's label follows it on the same row, never a separator, another icon or the row's end.
#[test]
fn test_016_04_e_every_action_icon_has_its_label() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "e_every_action_icon_has_its_label",
        "fixture",
    );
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
                let named =
                    label.filter(|l| !l.is_empty() && !separators.iter().any(|s| l.starts_with(s)));
                claim_eq!(
                    failures,
                    named,
                    label.or(Some("a label")),
                    format!(
                        "{}: row {y} has {icon:?} without a label: {row:?}",
                        frame.what()
                    )
                );
            }
        }
    }
    assert!(seen > 0, "no frame draws the ↑↓ icon");
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// Where `rows` draw a box (an overlay's or the drawer's): its top and bottom rows and its left and right columns.
fn border(rows: &[Vec<(u16, String)>]) -> Option<(u16, u16, u16, u16)> {
    let top = rows.iter().position(|r| r.iter().any(|(_, g)| g == "┌"))?;
    let bottom = rows.iter().rposition(|r| r.iter().any(|(_, g)| g == "└"))?;
    let left = rows[top].iter().find(|(_, g)| g == "┌")?.0;
    let right = rows[top].iter().find(|(_, g)| g == "┐")?.0;
    Some((
        u16::try_from(top).ok()?,
        u16::try_from(bottom).ok()?,
        left,
        right,
    ))
}

/// The graphemes `cells` (row `y`, a box at `bounds` if any) draws outside printable ASCII, other than the box's
/// border, the Chinese UI text (CJK ideographs, CJK and fullwidth punctuation) and the graphemes `user` allows (the
/// user's text as typed).
fn non_ascii(
    y: u16,
    cells: &[(u16, String)],
    bounds: Option<(u16, u16, u16, u16)>,
    user: &dyn Fn(usize) -> bool,
) -> Vec<(u16, String)> {
    let mut out = Vec::new();
    for (n, (x, g)) in cells.iter().enumerate() {
        if g.bytes().all(|b| (0x20..0x7f).contains(&b)) || user(n) {
            continue;
        }
        let on_border = bounds.is_some_and(|(top, bottom, left, right)| match g.as_str() {
            "┌" | "┐" => y == top && (*x == left || *x == right),
            "└" | "┘" => y == bottom && (*x == left || *x == right),
            "─" => (y == top || y == bottom) && *x > left && *x < right,
            "│" => y > top && y < bottom && (*x == left || *x == right),
            _ => false,
        });
        if on_border || g.chars().all(chinese_text) {
            continue;
        }
        out.push((*x, g.clone()));
    }
    out
}

/// TEST-016-04 (f): with `ui.icons = "ascii"` every grapheme drawn is printable ASCII, a plain box border on the
/// drawer's border, the Chinese UI text (CJK ideographs, CJK and fullwidth punctuation) or the user's draft as typed;
/// no icon glyph is drawn anywhere else. The colour set (auto) does draw the icon glyphs, so the check is not vacuous.
#[test]
fn test_016_04_f_ascii_icons_draw_no_glyph_outside_ascii_but_borders_and_text() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "f_ascii_icons_draw_no_glyph_outside_ascii_but_borders_and_text",
        "fixture",
    );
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
        let grid: Vec<Vec<(u16, String)>> = (0..HEIGHT).map(|y| frame.cells(y)).collect();
        let Some(bounds) = border(&grid) else {
            failures.push(format!("{}: no drawer box", frame.what()));
            continue;
        };
        for y in 0..HEIGHT {
            let row = frame.row(y);
            // The editor row: the prompt and the draft as the user typed it.
            let draft_from = row
                .find(&format!("> {DRAFT}"))
                .map(|at| row[..at].chars().count() + 2);
            let user = |n: usize| {
                draft_from.is_some_and(|from| n >= from && n < from + DRAFT.chars().count())
            };
            let outside = non_ascii(y, &grid[usize::from(y)], Some(bounds), &user);
            claim_eq!(
                failures,
                outside,
                [],
                format!("{}: row {y} draws {outside:?}: {row:?}", frame.what())
            );
        }
        wrong_if!(
            failures,
            !frame.joined().contains(&format!("> {DRAFT}")),
            format!("{}: the draft is not drawn as typed", frame.what())
        );
    }
    assert!(auto_icons > 0, "the auto icon set drew no icon glyph");
    failures.truncate(40);
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// TEST-016-04 (g): rows actually cut keep to the frame and, with `ui.icons = "ascii"`, draw nothing outside
/// printable ASCII but the Chinese UI text and box borders: the BLOCKED Run's row (its goal wider than every frame)
/// in the workspace and in the Run picker, R's input row (its rejection reason wider than every frame) and R's factual
/// status rows. Each cut row ends in the ellipsis of its look (`...` in ascii, `…` in auto, so the check is not
/// vacuous) and loses its tail. The status rows never cut a field: the branch, wider than every frame, is left out
/// and named on the Status page, and the rows end in `<ellipsis> 状态页` where that hint is drawn
/// (`render_factual_lines` puts it at the end of the last row when it fits there, else on a row of its own while the
/// row budget has one and that row fits the width, else nowhere: T08S2-R-200), so they must never draw the branch,
/// must end in the hint where they draw it, and must draw it at some width in each look. Widths by the committed
/// table, one grapheme at a time.
#[test]
fn test_016_04_g_cut_rows_keep_to_the_frame_and_to_ascii() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "g_cut_rows_keep_to_the_frame_and_to_ascii",
        "fixture",
    );
    let table = crate::width::Intersection::embedded().expect("embedded width tables");
    let dir = tempfile::Builder::new()
        .prefix("t08s2-style-")
        .tempdir()
        .expect("tempdir");
    let mut failures = Vec::new();
    let mut shots = run_shots(dir.path());
    shots.extend(
        timeline_shots(dir.path())
            .into_iter()
            .filter(|s| s.what == "timeline"),
    );
    let mut hinted = Vec::new();
    for shot in &shots {
        let ellipsis = Icon::Ellipsis.glyph(shot.look.icons);
        let grid: Vec<Vec<(u16, String)>> = (0..HEIGHT).map(|y| shot.cells(y)).collect();
        let bounds = border(&grid);
        let cut: Vec<(u16, String)> = (0..HEIGHT)
            .map(|y| (y, shot.row(y)))
            .filter(|(_, row)| row.contains("R-000000") || row.contains("输入 in-1"))
            .collect();
        claim_eq!(
            failures,
            cut.len(),
            1,
            format!(
                "{}: {} cut rows, not 1:\n{}",
                shot.name(),
                cut.len(),
                shot.joined()
            )
        );
        // The factual status rows: from the one holding R's phase down to the row above the editor.
        let status: Vec<(u16, String)> = if shot.what == "timeline" {
            match (0..HEIGHT).find(|y| shot.row(*y).contains("BLOCKED [#]/无")) {
                Some(first) => (first..HEIGHT - 2).map(|y| (y, shot.row(y))).collect(),
                None => {
                    failures.push(format!(
                        "{}: no status row:\n{}",
                        shot.name(),
                        shot.joined()
                    ));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let mut rows: Vec<(u16, String, bool)> =
            cut.into_iter().map(|(y, row)| (y, row, true)).collect();
        rows.extend(status.into_iter().map(|(y, row)| (y, row, false)));
        for (y, row, is_cut) in &rows {
            let text = row.trim_end().trim_end_matches('│').trim_end();
            if *is_cut {
                wrong_if!(
                    failures,
                    !text.ends_with(ellipsis) || text.contains("-END"),
                    format!(
                        "{}: row {y} is not cut with {ellipsis:?}: {row:?}",
                        shot.name()
                    )
                );
            } else {
                let hint = format!("{ellipsis} 状态页");
                wrong_if!(
                    failures,
                    text.contains("branch-") || text.contains("-END"),
                    format!("{}: status row {y} draws the branch: {row:?}", shot.name())
                );
                if text.contains("状态页") {
                    hinted.push(shot.look);
                    wrong_if!(
                        failures,
                        !text.ends_with(&hint),
                        format!(
                            "{}: status row {y} does not end in {hint:?}: {row:?}",
                            shot.name()
                        )
                    );
                }
            }
            let used: usize = grid[usize::from(*y)]
                .iter()
                .map(|(_, g)| table.columns(g))
                .sum();
            wrong_if!(
                failures,
                used > usize::from(shot.width),
                format!(
                    "{}: row {y} takes {used} > {} cells: {row:?}",
                    shot.name(),
                    shot.width
                )
            );
            if shot.look == PLAIN {
                let outside = non_ascii(*y, &grid[usize::from(*y)], bounds, &|_| false);
                claim_eq!(
                    failures,
                    outside,
                    [],
                    format!("{}: row {y} draws {outside:?}: {row:?}", shot.name())
                );
            }
        }
    }
    for look in LOOKS {
        wrong_if!(
            failures,
            !hinted.contains(&look),
            format!("{look:?}: no status row ends in the Status page hint at any width")
        );
    }
    failures.truncate(60);
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// TEST-016-04 (h): Timeline's navigation hint is an icon plus a label. ASCII draws `Up/Down` and
/// `-`; the colour set still draws `↑↓`. Entered through the real palette, not a test-only helper,
/// and not one of the frames (a)–(g) already cover.
#[test]
fn test_016_04_h_timeline_ascii_nav_has_icon_and_label() {
    let case = evidence::case(
        "TEST-016-04",
        "surfaces",
        "h_timeline_ascii_nav_has_icon_and_label",
        "fixture",
    );
    let dir = tempfile::Builder::new()
        .prefix("t08s3a-style-")
        .tempdir()
        .unwrap();
    let row = super::actions::ACTIONS
        .iter()
        .position(|action| *action == super::actions::Action::Timeline)
        .expect("timeline row");
    let mut failures = Vec::new();
    for width in WIDTHS {
        let mut app = attached(dir.path(), PLAIN);
        palette(&mut app, row);
        if !app.timeline_active() {
            failures.push(format!("width {width}: palette did not enter Timeline"));
            continue;
        }
        let shot = shoot(&app, "timeline-ascii", PLAIN, width);
        let Some(hint) = shot
            .rows()
            .into_iter()
            .find(|line| line.contains("Up/Down 选择"))
        else {
            failures.push(format!(
                "width {width}: no row contains Up/Down 选择:\n{}",
                shot.rows().join("\n")
            ));
            continue;
        };
        wrong_if!(
            failures,
            !hint.contains("- Esc 工作区"),
            format!("width {width}: {hint:?}")
        );
        wrong_if!(
            failures,
            hint.contains('↑') || hint.contains('·'),
            format!("width {width}: ascii hint drew a glyph: {hint:?}")
        );
    }
    let mut app = attached(dir.path(), COLOUR);
    palette(&mut app, row);
    let colour = shoot(&app, "timeline-colour", COLOUR, 80);
    wrong_if!(
        failures,
        !colour.rows().iter().any(|line| line.contains("↑↓ 选择")),
        format!("colour frame has no ↑↓ 选择:\n{}", colour.rows().join("\n"))
    );
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// The Chinese UI copy's characters: CJK ideographs, CJK symbols and punctuation, fullwidth forms.
fn chinese_text(c: char) -> bool {
    matches!(u32::from(c), 0x4E00..=0x9FFF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}
