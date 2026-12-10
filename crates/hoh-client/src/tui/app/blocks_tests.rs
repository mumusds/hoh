//! M4-T05 S5a: the Workspace's content blocks through the App (REQ-012; lead rulings on
//! `.hoh-dev/self-tests/m4t05/s5a/plan.md`). Events of the ruled kinds become blocks with an identity on screen; the
//! keyboard actions go through the action registry, the clicks through S3c's routing table, and the bodies through
//! the S2 bounded list over a fake segment source (fixture, no host). `s5a_*` are the slice's self-tests;
//! `test_012_04_app_sequence_*` is TEST-012-04's App-level case. No test_012_01_* or test_012_03_* name here (F17).
use super::blocks::{Job, JobDone, Need, Piece, SegmentFetch};
use super::*;
use crate::artifact::BodySegment;
use crate::block_action::{ActionLayer, BlockKind};
use crate::block_cache::{BodyLoad, ReaderError, ReaderErrorKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::MouseButton;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

const EPOCH: u64 = 1_800_000_000;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
}

fn draw(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
            }
            row
        })
        .collect()
}

/// Segments served by artifact id; a failure stands for the host's documented answer. Answers at once.
#[derive(Debug, Default)]
struct Fake {
    objects: Mutex<BTreeMap<String, Result<Vec<u8>, ReaderError>>>,
    reads: Mutex<Vec<String>>,
}

impl Fake {
    fn put(&self, id: &str, answer: Result<Vec<u8>, ReaderError>) {
        self.objects
            .lock()
            .expect("fake")
            .insert(id.to_owned(), answer);
    }
}

impl SegmentFetch for Fake {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        self.reads
            .lock()
            .expect("fake")
            .push(segment.artifact_id.clone());
        match self.objects.lock().expect("fake").get(&segment.artifact_id) {
            Some(Ok(bytes)) => Ok(bytes[start as usize..=end as usize].to_vec()),
            Some(Err(error)) => Err(error.clone()),
            None => Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)".to_owned(),
            }),
        }
    }

    fn immediate(&self) -> bool {
        true
    }
}

fn failure(kind: ReaderErrorKind, detail: &str) -> ReaderError {
    ReaderError {
        kind,
        detail: detail.to_owned(),
    }
}

/// The public plain text of each fixture block: a first `X` and a last `X` that do not overlap, Chinese and a
/// combining mark between them.
// Three matches: with two, `n` and `N` both reach "the other one" whatever their direction.
const MESSAGE: &str = "X 中文 e\u{301} 消息正文 X\n第二行 X";
const TOOL: &str = "X 工具输出 a\u{308}\nline two X";
const EVIDENCE: &str = "X evidence report 证据 X";

/// An attached Run with the draft `甲乙`, its cursor between the two, the submit guard disarmed by a standalone Esc
/// (so a block's Esc, which disarms by CR-028 section 4, keeps the guard as it was), and the fake segment source.
fn workspace(dir: &std::path::Path) -> (App, Arc<Fake>) {
    let mut app = App::new("demo".to_owned(), History::load(dir)).with_global_root(None);
    app.attach("R", "RUNNING");
    let fake = Arc::new(Fake::default());
    app.blocks.set_fetch(fake.clone());
    for c in "甲乙".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app.key(key(KeyCode::Left));
    app.key(key(KeyCode::Esc));
    assert!(!app.submit_guard.armed(), "the start's guard");
    assert_eq!((app.editor.text(), app.editor.cursor_byte()), ("甲乙", 3));
    (app, fake)
}

fn event(app: &mut App, seq: i64, kind: &str, payload: serde_json::Value) {
    app.event(
        &json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": kind, "payload": payload}),
    );
}

/// One block of each ruled kind, in seq order 1..=6: message, tool, handoff, decision, evidence, task.
fn six(app: &mut App, fake: &Fake) {
    event(
        app,
        1,
        "public.message",
        json!({"block_id": "blk-msg", "speaker": "assistant", "role": "developer", "attempt_id": "A1",
            "stream": "text", "first_offset": 0, "text": MESSAGE, "complete": true}),
    );
    event(
        app,
        2,
        "public.tool_completed",
        json!({"block_id": "blk-tool", "name": "bash", "attempt_id": "A1", "stream": "text",
            "first_offset": 0, "text": TOOL, "complete": true}),
    );
    event(
        app,
        3,
        "handoff.prepared",
        json!({"from": "dev", "to": "qa", "note": "X 交接 X"}),
    );
    event(
        app,
        4,
        "decision.applied",
        json!({"decision_id": "D1", "summary": "X 决定 X"}),
    );
    fake.put("art-e1", Ok(EVIDENCE.as_bytes().to_vec()));
    event(
        app,
        5,
        "evidence.recorded",
        json!({"evidence_id": "E1", "check_id": "unit", "outcome": "PASS",
            "artifacts": [{"artifact_id": "art-e1", "sha256": "s-e1", "path": "report.txt",
                "bytes": EVIDENCE.len(), "mime": "text/plain", "kind": "report", "name": "report.txt"}]}),
    );
    event(
        app,
        6,
        "task.moved",
        json!({"task_id": "T1", "from": "READY", "to": "RUNNING"}),
    );
}

const IDS: [&str; 6] = [
    "blk-msg",
    "blk-tool",
    "event:p1:3:0",
    "event:p1:4:0",
    "event:p1:5:0",
    "entity:task:T1",
];

/// Answer every read-only job the App owes, as the host would: the evidence by its own candidate C1, the task row.
/// Copies are answered by `copied`.
fn answer_jobs(app: &mut App, copied: &mut Vec<(String, String)>) -> usize {
    let mut n = 0;
    loop {
        let jobs = app.blocks.take_jobs();
        if jobs.is_empty() {
            return n;
        }
        for job in jobs {
            n += 1;
            let done = match job {
                Job::Resolve {
                    block_id,
                    seq,
                    need:
                        Need::Evidence {
                            run_id,
                            evidence_id,
                            ..
                        },
                } => JobDone::Resolved {
                    // The evidence route is the event's Run's (its payload names none).
                    block_id: {
                        assert_eq!(
                            run_id, "R",
                            "{block_id}: the evidence is read from its event's Run"
                        );
                        block_id
                    },
                    seq,
                    result: Ok((
                        vec![Piece::Segment(BodySegment {
                            artifact_id: "art-e1".to_owned(),
                            sha256: "s-e1".to_owned(),
                            first_offset: 0,
                            len: EVIDENCE.len() as u64,
                            text: true,
                        })],
                        vec![
                            "candidate C1".to_owned(),
                            format!("evidence {evidence_id}"),
                            "state historical (stale)".to_owned(),
                        ],
                    )),
                },
                Job::Resolve {
                    block_id,
                    seq,
                    need: Need::Task { run_id, task_id },
                } => JobDone::Resolved {
                    block_id: {
                        assert_eq!(
                            run_id, "R",
                            "{block_id}: the task is read from its event's Run"
                        );
                        block_id
                    },
                    seq,
                    result: Ok((
                        vec![Piece::Text {
                            offset: 0,
                            text: format!("X task {task_id} RUNNING X"),
                        }],
                        Vec::new(),
                    )),
                },
                Job::Copy { block_id, source } => {
                    let text = match source {
                        super::blocks::CopySource::Text(text) => text,
                        super::blocks::CopySource::Segments(segments) => segments
                            .iter()
                            .map(|s| s.artifact_id.clone())
                            .collect::<Vec<_>>()
                            .join(","),
                    };
                    copied.push((block_id.clone(), text));
                    JobDone::Copied {
                        block_id,
                        lines: vec![
                            "copied to file /p/.hoh/exports/x.txt".to_owned(),
                            "sha256 0".to_owned(),
                        ],
                    }
                }
            };
            app.blocks.done(done);
            app.poll_blocks();
        }
    }
}

/// What every block action keeps (S4 201, K-inv): the draft, its cursor and revision, the guard, the Workspace's own
/// anchor, and no request.
#[derive(Debug, PartialEq)]
struct Kept {
    draft: String,
    cursor: usize,
    revision: u64,
    armed: bool,
    legacy: (Option<String>, bool, usize),
}

fn kept(app: &App) -> Kept {
    Kept {
        draft: app.editor.text().to_owned(),
        cursor: app.editor.cursor_byte(),
        revision: app.editor.revision(),
        armed: app.submit_guard.armed(),
        legacy: (
            app.anchor_identity.clone(),
            app.anchor_pinned,
            app.anchor_offset,
        ),
    }
}

fn selected(app: &App) -> Option<String> {
    app.blocks.anchor().map(|a| a.block_id.clone())
}

/// Tab into the list, then Down until `id` is selected.
fn select_by_keys(app: &mut App, id: &str) {
    if app.stack.last() != Some(&Layer::Body) {
        app.key(key(KeyCode::Tab));
    }
    assert_eq!(
        app.stack.last(),
        Some(&Layer::Body),
        "the list has the focus"
    );
    if selected(app).is_none() {
        app.key(key(KeyCode::Down));
    }
    for _ in 0..=app.block_view_ids().len() {
        match selected(app) {
            Some(now) if now == id => return,
            Some(now) => {
                let ids = app.block_view_ids();
                let at = ids
                    .iter()
                    .position(|x| *x == now)
                    .expect("selected in view");
                let want = ids.iter().position(|x| x == id).expect("target in view");
                app.key(key(if want > at {
                    KeyCode::Down
                } else {
                    KeyCode::Up
                }));
            }
            None => panic!("Down selects a block"),
        }
    }
    panic!("{id} not reached by Up/Down");
}

fn search_offsets(app: &App) -> Option<usize> {
    app.blocks
        .search()
        .and_then(|s| s.current_match())
        .map(|m| m.byte_offset)
}

#[test]
fn s5a_registry_rows_are_list_actions_before_the_timeline_row() {
    let want: [(&str, &[&str]); 7] = [
        ("list.expand", &[]),
        ("list.fold", &["Space"]),
        ("list.fullscreen", &["f"]),
        ("list.copy", &["y"]),
        ("list.next", &["n"]),
        ("list.prev", &["N"]),
        ("list.retry", &[]),
    ];
    let map = crate::tui::actions::default_keymap();
    let timeline_row = ACTIONS
        .iter()
        .position(|a| *a == Action::Timeline)
        .expect("timeline row");
    assert_eq!(
        timeline_row,
        ACTIONS.len() - 1,
        "timeline stays the last palette row"
    );
    for (id, keys) in want {
        let action = Action::named(id).unwrap_or_else(|| panic!("{id} is a registry action"));
        let spec = action.spec();
        assert_eq!(spec.scope, crate::keymap::Scope::List, "{id}");
        let at = ACTIONS.iter().position(|a| *a == action).expect("listed");
        assert!(at < timeline_row, "{id} before the timeline row");
        let bound: Vec<String> = map
            .effective_bindings()
            .iter()
            .filter(|b| b.action == id)
            .map(|b| format!("{} {}", b.scope, b.key.canonical_name()))
            .collect();
        let want: Vec<String> = keys.iter().map(|k| format!("list {k}")).collect();
        assert_eq!(bound, want, "{id} defaults");
    }
    // 30 Downs from the palette's first row still land on the Timeline (F10).
    assert!(ACTIONS.len() <= 31);
    // A rebinding works, and Editor/Global scopes do not resolve the list keys.
    let rebound = crate::tui::actions::keymap(&[hoh_core::config::Keybinding {
        action: "list.copy".to_owned(),
        scope: "list".to_owned(),
        key: "c".to_owned(),
    }])
    .expect("rebinding list.copy");
    assert_eq!(
        rebound.resolve_event(crate::keymap::Scope::List, key(KeyCode::Char('c'))),
        Some("list.copy")
    );
    assert_eq!(
        rebound.resolve_event(crate::keymap::Scope::List, key(KeyCode::Char('y'))),
        None
    );
    for scope in [crate::keymap::Scope::Editor, crate::keymap::Scope::Global] {
        for k in [key(KeyCode::Char('y')), key(KeyCode::Char('f')), shift('N')] {
            assert_eq!(map.resolve_event(scope, k), None, "{scope:?} {k:?}");
        }
    }
}

#[test]
fn s5a_keys_drive_every_kind_through_the_registry_without_a_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    let before = kept(&app);
    let mut copied = Vec::new();
    assert_eq!(app.block_view_ids(), IDS.map(str::to_owned).to_vec());
    let kinds: Vec<Option<BlockKind>> = IDS.iter().map(|id| app.blocks.kind(id)).collect();
    assert_eq!(
        kinds,
        [
            BlockKind::Message,
            BlockKind::Tool,
            BlockKind::Handoff,
            BlockKind::Decision,
            BlockKind::Evidence,
            BlockKind::Task
        ]
        .map(Some)
        .to_vec()
    );
    for (i, id) in IDS.iter().enumerate() {
        select_by_keys(&mut app, id);
        assert_eq!(selected(&app).as_deref(), Some(*id));
        assert!(
            !app.blocks.is_expanded(id),
            "{id}: a selection keeps the block folded"
        );
        // Enter opens: one Expand layer and the body read.
        app.key(key(KeyCode::Enter));
        answer_jobs(&mut app, &mut copied);
        app.poll_blocks();
        assert!(app.blocks.is_expanded(id), "{id}: Enter expands");
        assert_eq!(app.blocks.layers(), [ActionLayer::Expand], "{id}");
        let body = app
            .blocks
            .loaded_body(id)
            .unwrap_or_else(|| panic!("{id}: the body is loaded"))
            .to_owned();
        let matches: Vec<usize> = body.match_indices('X').map(|(at, _)| at).collect();
        assert!(matches.len() >= 2, "{id}: two matches at least");
        if i == 0 {
            assert_eq!(matches.len(), 3, "{id}: three matches tell n from N");
        }
        let (x1, x2) = (matches[0], matches[1]);
        // Search X: the query field takes the text, the editor does not.
        app.key(key(KeyCode::Char('/')));
        assert_eq!(
            app.stack.last(),
            Some(&Layer::BlockSearch),
            "{id}: / opens the block search"
        );
        app.key(shift('X'));
        app.key(key(KeyCode::Enter));
        assert_ne!(app.stack.last(), Some(&Layer::BlockSearch));
        assert_eq!(
            search_offsets(&app),
            Some(x1),
            "{id}: the search finds x1 first"
        );
        app.key(key(KeyCode::Char('n')));
        assert_eq!(search_offsets(&app), Some(x2), "{id}: n goes to x2");
        app.key(shift('N'));
        assert_eq!(search_offsets(&app), Some(x1), "{id}: N comes back to x1");
        // Fullscreen, then Esc returns exactly one layer each time.
        app.key(key(KeyCode::Char('f')));
        assert_eq!(app.blocks.fullscreen(), Some(*id), "{id}: f is fullscreen");
        assert_eq!(
            app.blocks.layers(),
            [
                ActionLayer::Expand,
                ActionLayer::Search,
                ActionLayer::Fullscreen
            ]
        );
        app.key(key(KeyCode::Esc));
        assert_eq!(app.blocks.fullscreen(), None);
        assert_eq!(
            app.blocks.layers(),
            [ActionLayer::Expand, ActionLayer::Search]
        );
        assert_eq!(
            app.stack.last(),
            Some(&Layer::Body),
            "Esc left one block layer, not the list"
        );
        app.key(key(KeyCode::Esc));
        assert_eq!(app.blocks.layers(), [ActionLayer::Expand]);
        // Copy: the public plain text, whole.
        app.key(key(KeyCode::Char('y')));
        answer_jobs(&mut app, &mut copied);
        let (copied_id, text) = copied.last().cloned().expect("a copy job");
        assert_eq!(copied_id, *id);
        if *id == "event:p1:5:0" {
            assert_eq!(text, "art-e1", "the evidence streams its bound segment");
        } else {
            assert_eq!(text, body, "{id}: the copy is the public plain text");
        }
        // Space folds.
        app.key(key(KeyCode::Char(' ')));
        assert!(!app.blocks.is_expanded(id), "{id}: Space folds");
        assert!(app.blocks.layers().is_empty());
        assert_eq!(
            selected(&app).as_deref(),
            Some(*id),
            "{id}: the block stays selected"
        );
        assert_eq!(i, IDS.iter().position(|x| x == id).expect("index"));
    }
    assert_eq!(copied.len(), IDS.len());
    assert!(app.take_requests().is_empty(), "no command");
    assert!(app.take_bound_requests().is_empty(), "no command");
    assert_eq!(
        kept(&app),
        before,
        "the draft, cursor, guard and legacy anchor stay"
    );
}

#[test]
fn s5a_slash_searches_the_selected_block_and_filters_rows_elsewhere() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    app.key(key(KeyCode::Tab));
    // No block selected yet: `/` is the row filter, as before.
    app.key(key(KeyCode::Char('/')));
    assert_eq!(app.stack.last(), Some(&Layer::ListSearch));
    app.key(key(KeyCode::Esc));
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::Char('/')));
    assert_eq!(app.stack.last(), Some(&Layer::BlockSearch));
    // The field takes text and paste; Esc cancels without a search and without touching the draft.
    app.key(shift('X'));
    app.paste("中文");
    let shown = draw(&app, 120, 30).join("\n");
    assert!(shown.contains("X中文"), "the query is drawn:\n{shown}");
    app.key(key(KeyCode::Esc));
    assert_eq!(app.stack.last(), Some(&Layer::Body));
    assert!(app.blocks.search().is_none());
    assert_eq!(app.editor.text(), "甲乙");
}

#[test]
fn s5a_click_selects_and_a_double_click_expands_exactly_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    let before = kept(&app);
    let shown = draw(&app, 120, 30);
    let row_of = |shown: &[String], needle: &str| {
        u16::try_from(
            shown
                .iter()
                .position(|r| r.contains(needle))
                .unwrap_or_else(|| panic!("{needle} on screen:\n{}", shown.join("\n"))),
        )
        .expect("row")
    };
    let t0 = Instant::now();
    let mouse = |app: &mut App, kind: MouseEventKind, row: u16, at: Instant| {
        app.dispatch(Input::Mouse(
            MouseEvent {
                kind,
                column: 4,
                row,
                modifiers: KeyModifiers::NONE,
            },
            at,
        ));
    };
    let click = |app: &mut App, row: u16, at: Instant| {
        mouse(app, MouseEventKind::Down(MouseButton::Left), row, at);
        mouse(
            app,
            MouseEventKind::Up(MouseButton::Left),
            row,
            at + Duration::from_millis(30),
        );
    };
    // One click selects, the block stays folded, no layer of the App opens.
    let y = row_of(&shown, "#4 decision.applied");
    let stack = app.stack.clone();
    click(&mut app, y, t0);
    assert_eq!(selected(&app).as_deref(), Some("event:p1:4:0"));
    assert!(!app.blocks.is_expanded("event:p1:4:0"));
    assert!(app.blocks.layers().is_empty());
    assert_eq!(app.stack, stack, "a click opens or closes no App layer");
    // The second press 401 ms later is another single click: still folded.
    click(&mut app, y, t0 + Duration::from_millis(401));
    assert!(
        !app.blocks.is_expanded("event:p1:4:0"),
        "401 ms is two clicks"
    );
    // A double click (second press 400 ms after the first) on another block: selected and expanded once.
    let shown = draw(&app, 120, 30);
    let y2 = row_of(&shown, "#2 public.tool_completed");
    let t1 = t0 + Duration::from_secs(5);
    click(&mut app, y2, t1);
    click(&mut app, y2, t1 + Duration::from_millis(400));
    app.poll_blocks();
    assert_eq!(selected(&app).as_deref(), Some("blk-tool"));
    assert!(app.blocks.is_expanded("blk-tool"));
    assert_eq!(app.blocks.layers(), [ActionLayer::Expand]);
    // Another double click and a triple click on it: still exactly one Expand, never a fold.
    let shown = draw(&app, 120, 30);
    let y2 = row_of(&shown, "#2 public.tool_completed");
    let t2 = t1 + Duration::from_secs(5);
    click(&mut app, y2, t2);
    click(&mut app, y2, t2 + Duration::from_millis(100));
    click(&mut app, y2, t2 + Duration::from_millis(200));
    assert!(app.blocks.is_expanded("blk-tool"));
    assert_eq!(app.blocks.layers(), [ActionLayer::Expand]);
    // The other block keeps its folding.
    assert!(!app.blocks.is_expanded("event:p1:4:0"));
    assert!(app.take_requests().is_empty());
    assert_eq!(app.stack, stack);
    assert_eq!(kept(&app), before);
}

#[test]
fn s5a_hit_map_names_every_workspace_block_row_at_every_size() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    // Expand the message so its body rows are on screen too.
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    for (width, height) in [(120u16, 30u16), (79, 20), (60, 14), (120, 50)] {
        let shown = draw(&app, width, height);
        let frame = app.frame_body.borrow().clone();
        let mut named = BTreeMap::<String, usize>::new();
        for (rect, id) in &frame.hits {
            let row = &shown[usize::from(rect.y)];
            *named.entry(id.clone()).or_default() += 1;
            let seq = IDS.iter().position(|x| x == id).map(|i| i + 1);
            if row.contains(" public.")
                || row.contains(" handoff.")
                || row.contains(" decision.")
                || row.contains(" evidence.")
                || row.contains(" task.")
            {
                assert!(
                    row.contains(&format!("#{} ", seq.expect("a known block"))),
                    "{width}x{height}: row {} hits {id}: {row}",
                    rect.y
                );
            }
        }
        // Every event row of a block on screen is in the hit map with that block.
        for (i, id) in IDS.iter().enumerate() {
            let mark = format!("#{} ", i + 1);
            for (y, row) in shown.iter().enumerate() {
                if row.contains(&mark)
                    && frame.main.contains(ratatui::layout::Position {
                        x: frame.main.x,
                        y: y as u16,
                    })
                {
                    assert_eq!(
                        app.hit(frame.main.x, y as u16),
                        super::click::Target::Block((*id).to_owned()),
                        "{width}x{height} row {y}: {row}"
                    );
                }
            }
        }
        // The expanded body's rows name the message too.
        if height >= 20 {
            assert!(
                named.get("blk-msg").copied().unwrap_or(0) >= 2,
                "{width}x{height}: the expansion's rows are the message's:\n{}",
                shown.join("\n")
            );
        }
    }
}

#[test]
fn s5a_timeline_ignores_the_list_block_actions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::Esc));
    let blocks_before = (selected(&app), app.blocks.layers().to_vec());
    let palette = |action: Action| {
        let row = ACTIONS.iter().position(|a| *a == action).expect("row");
        let mut keys = vec![KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)];
        keys.extend(std::iter::repeat_n(key(KeyCode::Down), row));
        keys.push(key(KeyCode::Enter));
        keys
    };
    for k in palette(Action::Timeline) {
        app.key(k);
    }
    assert!(app.timeline_active());
    let _ = app.take_pending_timeline_read();
    let draft = (app.editor.text().to_owned(), app.editor.revision());
    let stack = app.stack.clone();
    for k in [
        key(KeyCode::Char('y')),
        key(KeyCode::Char('f')),
        key(KeyCode::Char('n')),
        shift('N'),
        key(KeyCode::Char(' ')),
    ] {
        app.key(k);
    }
    for id in [
        "list.expand",
        "list.fold",
        "list.fullscreen",
        "list.copy",
        "list.next",
        "list.prev",
        "list.retry",
    ] {
        if let Some(action) = Action::named(id) {
            for k in palette(action) {
                app.key(k);
            }
        }
    }
    assert!(app.timeline_active(), "still the Timeline");
    assert_eq!(app.stack, stack);
    assert_eq!((app.editor.text().to_owned(), app.editor.revision()), draft);
    assert_eq!(
        (selected(&app), app.blocks.layers().to_vec()),
        blocks_before
    );
    assert!(app.blocks.take_jobs().is_empty(), "no copy, no read");
    assert!(app.take_requests().is_empty());
}

#[test]
fn s5a_low7_r107_a_non_anchored_failed_block_keeps_its_error_view() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    fake.put(
        "art-e1",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (missing_file)",
        )),
    );
    let mut copied = Vec::new();
    select_by_keys(&mut app, "event:p1:5:0");
    app.key(key(KeyCode::Enter));
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    assert!(matches!(
        app.blocks.body_load("event:p1:5:0"),
        Some(BodyLoad::Failed(_))
    ));
    let shown = draw(&app, 120, 40).join("\n");
    assert!(shown.contains("404 ARTIFACT_NOT_FOUND"), "{shown}");
    assert!(shown.contains("missing_file"), "{shown}");
    assert!(shown.contains("retry"), "{shown}");
    assert!(!shown.contains("PASS"), "{shown}");
    // Select another block: the failed one is still there with its error, not unrecoverable, not gone.
    select_by_keys(&mut app, "blk-msg");
    let shown = draw(&app, 120, 40).join("\n");
    assert!(
        app.blocks.knows("event:p1:5:0"),
        "a missing file is not a reclaimed object"
    );
    assert!(shown.contains("#5 evidence.recorded"), "{shown}");
    assert!(
        shown.contains("404 ARTIFACT_NOT_FOUND"),
        "the failed block keeps its error:\n{shown}"
    );
    assert!(!shown.contains("不可恢复"), "{shown}");
    // Enter on it again retries (lead ruling Q4): the fault removed, the body loads.
    fake.put("art-e1", Ok(EVIDENCE.as_bytes().to_vec()));
    select_by_keys(&mut app, "event:p1:5:0");
    app.key(key(KeyCode::Enter));
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    assert_eq!(app.blocks.loaded_body("event:p1:5:0"), Some(EVIDENCE));
    let shown = draw(&app, 120, 40).join("\n");
    assert!(!shown.contains("404 ARTIFACT_NOT_FOUND"), "{shown}");
    assert!(
        shown.contains("candidate C1"),
        "the evidence names its own candidate:\n{shown}"
    );
}

#[test]
fn s5a_201_app_editor_survives_every_block_action() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    let before = kept(&app);
    let mut copied = Vec::new();
    let mut step = |app: &mut App, what: &str, keys: &[KeyEvent]| {
        for k in keys {
            app.key(*k);
        }
        answer_jobs(app, &mut copied);
        app.poll_blocks();
        assert_eq!(kept(app), before, "after {what}");
        assert!(app.take_requests().is_empty(), "after {what}");
    };
    step(&mut app, "focus", &[key(KeyCode::Tab), key(KeyCode::Down)]);
    // Each failure the reader can report, in the selected block: an error view, never an empty success.
    for (kind, detail, label) in [
        (
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (missing_file)",
            "404 ARTIFACT_NOT_FOUND",
        ),
        (
            ReaderErrorKind::Invalid,
            "HTTP 409 ARTIFACT_INVALID",
            "409 ARTIFACT_INVALID",
        ),
        (
            ReaderErrorKind::Unreadable,
            "HTTP 503 ARTIFACT_UNREADABLE (permission)",
            "503 ARTIFACT_UNREADABLE",
        ),
        (ReaderErrorKind::DbBusy, "HTTP 503 DB_BUSY", "503 DB_BUSY"),
    ] {
        fake.put("art-e1", Err(failure(kind, detail)));
        select_by_keys(&mut app, "event:p1:5:0");
        step(&mut app, label, &[key(KeyCode::Enter)]);
        let shown = draw(&app, 120, 40).join("\n");
        assert!(shown.contains(label), "{label}:\n{shown}");
        assert!(!shown.contains("PASS"), "{shown}");
        assert_eq!(app.blocks.loaded_body("event:p1:5:0"), None);
        step(&mut app, "return", &[key(KeyCode::Esc)]);
        assert!(app.blocks.layers().is_empty(), "Esc returned the one layer");
        assert_eq!(app.stack.last(), Some(&Layer::Body));
    }
    // A retry while the fault holds fails again; after it is gone it loads.
    step(&mut app, "retry fails", &[key(KeyCode::Enter)]);
    assert!(matches!(
        app.blocks.body_load("event:p1:5:0"),
        Some(BodyLoad::Failed(_))
    ));
    fake.put("art-e1", Ok(EVIDENCE.as_bytes().to_vec()));
    let retry = Action::named("list.retry").expect("list.retry");
    let row = ACTIONS.iter().position(|a| *a == retry).expect("row");
    let mut keys = vec![KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)];
    keys.extend(std::iter::repeat_n(key(KeyCode::Down), row));
    keys.push(key(KeyCode::Enter));
    step(&mut app, "palette retry", &keys);
    assert_eq!(app.blocks.loaded_body("event:p1:5:0"), Some(EVIDENCE));
    // Every other action on a loaded block.
    step(&mut app, "search", &[key(KeyCode::Tab)]);
    select_by_keys(&mut app, "blk-msg");
    step(
        &mut app,
        "open, search, n, N, fullscreen, page, return, copy, fold",
        &[
            key(KeyCode::Enter),
            key(KeyCode::Char('/')),
            shift('X'),
            key(KeyCode::Enter),
            key(KeyCode::Char('n')),
            shift('N'),
            key(KeyCode::Char('f')),
            key(KeyCode::PageDown),
            key(KeyCode::PageUp),
            key(KeyCode::Esc),
            key(KeyCode::Esc),
            key(KeyCode::Char('y')),
            key(KeyCode::Char(' ')),
        ],
    );
    assert!(!copied.is_empty(), "the copy ran");
}

#[test]
fn s5a_a_body_above_4_mib_names_the_bound_and_copy_still_streams() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _fake) = workspace(dir.path());
    let big = 5 * 1024 * 1024u64;
    event(
        &mut app,
        1,
        "public.tool_completed",
        json!({"block_id": "blk-big", "name": "bash", "stream": "text", "first_offset": 0,
        "refs": [
            {"artifact_id": "a1", "sha256": "s1", "path": "p1", "bytes": 1048576, "mime": "text/plain; charset=utf-8", "kind": "public_segment", "name": "public text"},
            {"artifact_id": "a2", "sha256": "s2", "path": "p2", "bytes": big - 1048576, "mime": "text/plain; charset=utf-8", "kind": "public_segment", "name": "public text"}
        ]}),
    );
    select_by_keys(&mut app, "blk-big");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let shown = draw(&app, 120, 40).join("\n");
    assert!(shown.contains("4 MiB"), "the bound is named:\n{shown}");
    assert_eq!(app.blocks.in_flight(), 0, "nothing above the bound is read");
    app.key(key(KeyCode::Char('y')));
    let jobs = app.blocks.take_jobs();
    assert!(
        matches!(&jobs[..], [Job::Copy { block_id, source: super::blocks::CopySource::Segments(s) }]
            if block_id == "blk-big" && s.len() == 2 && s[1].first_offset == 1048576),
        "{jobs:?}"
    );
}

#[test]
fn s5a_status_page_names_the_exports_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    std::fs::write(dir.path().join(".hoh/exports/a.txt"), b"abc").expect("export");
    let mut app = App::open(dir.path()).with_global_root(None);
    app.attach("R", "RUNNING");
    let status = Action::named("status").expect("status");
    let row = ACTIONS.iter().position(|a| *a == status).expect("row");
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    for _ in 0..row {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    let shown = draw(&app, 120, 40).join("\n");
    assert!(
        shown.contains("导出 .hoh/exports 1 个文件 3 字节"),
        "the Status page names the exports' usage:\n{shown}"
    );
}

#[test]
fn test_012_04_app_sequence_keeps_identity_through_the_wiring() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    let mut copied = Vec::new();
    // The third block is selected; Chinese and combining characters in the bodies.
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::PageDown));
    let third = IDS[2];
    select_by_keys(&mut app, third);
    app.key(key(KeyCode::Enter));
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    app.key(key(KeyCode::PageDown));
    let anchor = app.blocks.anchor().cloned().expect("anchor");
    assert_eq!(anchor.block_id, third);
    // 100 appended events (blocks and notices), the same committed event twice, 10 resizes.
    for k in 0..100 {
        let seq = 7 + k;
        if k % 2 == 0 {
            event(
                &mut app,
                seq,
                "public.message",
                json!({"block_id": format!("blk-more-{k}"), "speaker": "assistant", "role": "qa",
                    "stream": "text", "first_offset": 0, "text": format!("追加 {k} e\u{301}")}),
            );
        } else {
            event(
                &mut app,
                seq,
                "attempt.moved",
                json!({"attempt_id": "A1", "to": "RUNNING"}),
            );
        }
    }
    event(
        &mut app,
        107,
        "decision.applied",
        json!({"decision_id": "D-dup"}),
    );
    event(
        &mut app,
        107,
        "decision.applied",
        json!({"decision_id": "D-dup"}),
    );
    event(
        &mut app,
        50,
        "decision.applied",
        json!({"decision_id": "D-old"}),
    );
    for (w, h) in [
        (120, 30),
        (80, 24),
        (60, 14),
        (200, 60),
        (100, 30),
        (79, 20),
        (120, 50),
        (90, 25),
        (140, 40),
        (120, 30),
    ] {
        let _ = draw(&app, w, h);
    }
    assert_eq!(
        app.blocks.anchor(),
        Some(&anchor),
        "no drift from appends, a repeat or resizes"
    );
    assert_eq!(
        app.block_view_ids()
            .iter()
            .filter(|id| id.as_str() == "event:p1:107:0")
            .count(),
        1,
        "a repeated committed event is one block"
    );
    // A newer version of the selected message whose body is shorter: the offset clamps with a notice.
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::PageDown));
    app.key(key(KeyCode::PageDown));
    let far = app.blocks.anchor().cloned().expect("anchor");
    assert_eq!(far.block_id, "blk-msg");
    assert!(far.grapheme_offset > 3, "{far:?}");
    event(
        &mut app,
        200,
        "public.message",
        json!({"block_id": "blk-msg", "speaker": "assistant", "role": "developer", "attempt_id": "A1",
            "stream": "text", "first_offset": 0, "text": "短e\u{301}"}),
    );
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let now = app.blocks.anchor().cloned().expect("anchor");
    assert_eq!(now.block_id, "blk-msg");
    assert_eq!(
        now.grapheme_offset, 1,
        "clamped to the last grapheme boundary"
    );
    let shown = draw(&app, 120, 50).join("\n");
    assert!(
        shown.contains("已钳到最后字素 1"),
        "the clamp is said:\n{shown}"
    );
    // The selected block's object is reclaimed: a notice, and the nearest predecessor of its Run is selected.
    assert!(
        !app.block_view_ids().iter().any(|id| id == "event:p1:50:0"),
        "an older committed seq is not applied again"
    );
    fake.put(
        "art-e1",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        )),
    );
    // The evidence body was loaded before; a newer version must be read again.
    event(
        &mut app,
        201,
        "evidence.recorded",
        json!({"evidence_id": "E1", "check_id": "unit", "outcome": "PASS",
            "artifacts": [{"artifact_id": "art-e1", "sha256": "s-e1", "path": "report.txt",
                "bytes": EVIDENCE.len(), "mime": "text/plain", "kind": "report", "name": "report.txt"}]}),
    );
    // A later block of the same Run: the reclaimed block has a successor too, and the predecessor still wins.
    event(
        &mut app,
        202,
        "decision.applied",
        json!({"decision_id": "D-after"}),
    );
    select_by_keys(&mut app, "event:p1:201:0");
    app.key(key(KeyCode::Enter));
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    assert!(
        !app.blocks.knows("event:p1:201:0"),
        "the reclaimed block is unrecoverable"
    );
    assert!(app.blocks.knows("event:p1:202:0"), "the successor is there");
    assert_eq!(
        selected(&app).as_deref(),
        Some("blk-msg"),
        "the nearest predecessor by seq, not the successor"
    );
    let shown = draw(&app, 120, 50).join("\n");
    assert!(shown.contains("不可恢复"), "the notice is said:\n{shown}");
    assert!(app.take_requests().is_empty());
}
