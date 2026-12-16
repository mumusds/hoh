//! M4-T05 S5a: the Workspace's content blocks through the App (REQ-012; lead rulings on
//! `.hoh-dev/self-tests/m4t05/s5a/plan.md`). Events of the ruled kinds become blocks with an identity on screen; the
//! keyboard actions go through the action registry, the clicks through S3c's routing table, and the bodies through
//! the S2 bounded list over a fake segment source (fixture, no host). `s5a_*` are the slice's self-tests;
//! `test_012_04_app_sequence_*` is TEST-012-04's App-level case. No test_012_01_* or test_012_03_* name here (F17).
use super::blocks::{InlineRef, Job, JobDone, Need, Piece, SegmentFetch, Source};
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

/// What the host's search route answers for an object of `bytes` (CR-028 D7, `host/artifact_search.rs`): at most
/// `limit` literal matches from the cursor on, overlapping ones too, and the cursor of the next page while one more
/// match could follow (here the byte it starts from).
fn search_object(
    bytes: &[u8],
    query: &str,
    limit: u32,
    cursor: Option<&str>,
) -> crate::artifact::ArtifactSearchPage {
    let from: usize = cursor.map_or(0, |c| c.parse().expect("the cursor given"));
    let items: Vec<crate::artifact::ArtifactMatch> = (from..bytes.len())
        .filter(|at| {
            bytes[*at] == query.as_bytes()[0] && bytes[*at..].starts_with(query.as_bytes())
        })
        .take(limit as usize)
        .map(|at| crate::artifact::ArtifactMatch {
            byte_offset: at as u64,
            length: query.len() as u64,
            context: query.to_owned(),
        })
        .collect();
    let next_cursor = items
        .last()
        .filter(|_| items.len() == limit as usize)
        .map(|last| last.byte_offset as usize + 1)
        .filter(|next| next + query.len() <= bytes.len())
        .map(|next| next.to_string());
    crate::artifact::ArtifactSearchPage { items, next_cursor }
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

thread_local! {
    /// Every event [`event`] gave the App on this test's thread: a copy job's references are read back from them, as
    /// the host's events give them (DC-T05S5A-MEM R-110 c).
    static EVENTS: std::cell::RefCell<Vec<serde_json::Value>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn event(app: &mut App, seq: i64, kind: &str, payload: serde_json::Value) {
    let event =
        json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": kind, "payload": payload});
    EVENTS.with(|events| events.borrow_mut().push(event.clone()));
    app.event(&event);
}

/// The text a copy job's inline reference names, read back from the test's own events (a task row: the harness's own
/// row, as `answer_jobs` resolves it), with the reference's first_offset, length and sha256 checked against it
/// (DC-T05S5A-MEM R-110 c).
fn referenced_text(block_id: &str, inline: &InlineRef) -> String {
    use sha2::Digest as _;
    let text = match &inline.source {
        Source::Part { seq, .. } | Source::Payload { seq, .. } => {
            let event = EVENTS
                .with(|events| {
                    events
                        .borrow()
                        .iter()
                        .rev()
                        .find(|e| {
                            e["seq"].as_u64() == Some(*seq)
                                && crate::block_kinds::classify(
                                    e["kind"].as_str().unwrap_or_default(),
                                    &e["payload"],
                                )
                                .is_some_and(|kind| {
                                    crate::block_kinds::block_identity(
                                        "p1",
                                        e["seq"].as_i64().unwrap_or_default(),
                                        kind,
                                        &e["payload"],
                                    ) == block_id
                                })
                        })
                        .cloned()
                })
                .unwrap_or_else(|| panic!("{block_id}: the test gave event {seq}"));
            if matches!(inline.source, Source::Part { .. }) {
                assert_eq!(
                    event["payload"]["first_offset"].as_u64().unwrap_or(0),
                    inline.offset,
                    "{block_id}: the reference's first_offset"
                );
                event["payload"]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{block_id}: event {seq} carries text"))
                    .to_owned()
            } else {
                assert_eq!(inline.offset, 0, "{block_id}: a payload body starts at 0");
                serde_json::to_string_pretty(&event["payload"]).expect("payload")
            }
        }
        Source::Task { task_id, .. } => format!("X task {task_id} RUNNING X"),
    };
    assert_eq!(
        text.len() as u64,
        inline.len,
        "{block_id}: the reference's length"
    );
    let sha: String = sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(sha, inline.sha256, "{block_id}: the reference's sha256");
    text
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
                    tag,
                    need:
                        Need::Evidence {
                            run_id,
                            evidence_id,
                            ..
                        },
                } => JobDone::Resolved {
                    // The evidence route is the event's Run's (its payload names none).
                    tag: {
                        assert_eq!(
                            run_id, "R",
                            "{}: the evidence is read from its event's Run",
                            tag.block_id
                        );
                        tag
                    },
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
                    tag,
                    need: Need::Task { run_id, task_id },
                } => JobDone::Resolved {
                    tag: {
                        assert_eq!(
                            run_id, "R",
                            "{}: the task is read from its event's Run",
                            tag.block_id
                        );
                        tag
                    },
                    result: Ok((
                        vec![Piece::Text {
                            offset: 0,
                            text: format!("X task {task_id} RUNNING X"),
                        }],
                        Vec::new(),
                    )),
                },
                Job::Resolve {
                    tag,
                    need: Need::Probe { .. },
                } => panic!(
                    "{}: a Workspace block names its length and is never probed",
                    tag.block_id
                ),
                Job::Resolve {
                    tag,
                    need: Need::Binding { .. } | Need::Observed,
                } => panic!(
                    "{}: its event names its candidate and its observations are held",
                    tag.block_id
                ),
                Job::Copy { tag, source } => {
                    // The job names references only (DC-T05S5A-MEM MEM-4): inline text is read back from the test's
                    // own events, a segment is named by its artifact id.
                    assert_eq!(source.block_id, tag.block_id);
                    let parts: Vec<String> = source
                        .pieces
                        .iter()
                        .map(|p| match p {
                            Piece::Earlier { .. } => {
                                panic!("small block fixture unexpectedly needed a history read")
                            }
                            Piece::Inline(inline) => referenced_text(&tag.block_id, inline),
                            Piece::Segment(s) => s.artifact_id.clone(),
                            Piece::Text { .. } => {
                                panic!("{}: a copy job carries no text", tag.block_id)
                            }
                        })
                        .collect();
                    let text = if source.pieces.iter().all(|p| matches!(p, Piece::Inline(_))) {
                        parts.concat()
                    } else {
                        parts.join(",")
                    };
                    copied.push((tag.block_id.clone(), text));
                    JobDone::Copied {
                        tag,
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
            {"artifact_id": "a1", "sha256": "s1", "path": "p1", "bytes": 1048576, "mime": "text/plain; charset=utf-8", "text_kind": "text", "kind": "public_segment", "name": "public text"},
            {"artifact_id": "a2", "sha256": "s2", "path": "p2", "bytes": big - 1048576, "mime": "text/plain; charset=utf-8", "text_kind": "text", "kind": "public_segment", "name": "public text"}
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
        matches!(&jobs[..], [job @ Job::Copy { tag, source }]
            if tag.block_id == "blk-big"
                && matches!(&source.pieces[..], [Piece::Segment(_), Piece::Segment(s)] if s.first_offset == 1048576)
                && job.body_bytes() == 0),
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
    // The usage is counted by a job off the draw (DC-T05S5A-FIX1 rule 5): it ends before the frame.
    app.settle_exports_usage(EPOCH);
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
    // A page step acts on the window drawn (DC-T05S5A-FIX1 rule 4): the frame after the selection draws it.
    let _ = draw(&app, 120, 30);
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
    // The notice is seen in the frame drawn after the event (FIX1-Q-NOTICE): the selected block's own rows say it.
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

/// The developer's Focus (attempt A1), its slice read at H=60: `items` are the host's timeline descriptors.
fn focus_on(app: &mut App, items: serde_json::Value) {
    app.projection(&json!({
        "state": "RUNNING", "revision": 2, "watermark": 60,
        "projection": {"mode": "AUTO", "active_roles": ["developer"], "team": [
            {"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "S1"}]}
    }));
    event(
        app,
        20,
        "attempt.created",
        json!({"attempt_id": "A1", "task_id": "T1", "state": "PREPARED", "session_id": "S1"}),
    );
    app.apply_action(Action::Team);
    app.key(key(KeyCode::Enter));
    assert_eq!(app.view, View::Focus, "the developer's Focus");
    let query = app
        .take_pending_focus_read()
        .expect("the Focus reads its slice");
    let page: hoh_core::persistence::TimelinePage =
        serde_json::from_value(json!({"watermark": 60, "items": items, "next_cursor": null}))
            .expect("timeline page");
    let view = crate::focus::fold_focus_pages(&[page], query.attempt_id.as_deref()).expect("view");
    app.apply_focus_view(&query, Ok(view));
}

/// One timeline descriptor of A1 (`GET /v1/runs/R/timeline?level=agent`): no body, no length, only its refs.
fn descriptor(
    seq: i64,
    kind: &str,
    block_id: &str,
    summary: &str,
    refs: serde_json::Value,
) -> serde_json::Value {
    json!({"seq": seq, "event_id": format!("e{seq}"), "kind": kind, "level": "agent", "role": "developer",
        "role_epoch": 1, "session_id": "S1", "attempt_id": "A1", "run_id": "R", "block_id": block_id,
        "summary": summary, "refs": refs})
}

/// The row of the screen that shows `needle`.
fn row_with(shown: &[String], needle: &str) -> u16 {
    u16::try_from(
        shown
            .iter()
            .position(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle} on screen:\n{}", shown.join("\n"))),
    )
    .expect("row")
}

/// The rectangle the Focus's rows are painted in: the detail pane beside the transcript, else the one pane.
fn focus_pane(app: &App) -> ratatui::layout::Rect {
    let frame = app.frame_body.borrow();
    frame.extras.first().map_or(frame.main, |(rect, _)| *rect)
}

#[test]
fn s5a_focus_rows_carry_their_block_and_take_the_block_keys_and_clicks() {
    // S5A1-002 (ADR-014 decision 5: the Focus's body rows get their identity when S5a wires the blocks, and the same
    // routing rows act on them): a Focus row of a block the classification accepts names that block in the hit map,
    // in the detail pane (wide) and in the one pane (narrow, where the Focus rows keep their place above the
    // transcript); a row of another kind names nothing. Up/Down follow the Focus's own order, Enter expands, Space
    // folds, a click selects and a double click expands exactly once; the editor, the guard and the Workspace's own
    // anchor are kept and nothing is asked of the host.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    focus_on(
        &mut app,
        json!([
            descriptor(1, "public.message", "blk-msg", "FOCUS-SUM-1", json!([])),
            descriptor(
                2,
                "public.tool_completed",
                "blk-tool",
                "FOCUS-SUM-2",
                json!([])
            ),
            descriptor(
                8,
                "public.diagnostic",
                "event:p1:8:0",
                "FOCUS-SUM-8",
                json!([])
            ),
        ]),
    );
    let before = kept(&app);
    for (width, height) in [(120u16, 32u16), (80, 24)] {
        let shown = draw(&app, width, height);
        let pane = focus_pane(&app);
        for (needle, id) in [
            ("FOCUS-SUM-1", Some("blk-msg")),
            ("FOCUS-SUM-2", Some("blk-tool")),
            ("FOCUS-SUM-8", None),
        ] {
            let y = row_with(&shown, needle);
            assert!(
                pane.y <= y && y < pane.bottom(),
                "{width}x{height}: {needle} is in the Focus's pane"
            );
            assert_eq!(
                app.hit(pane.x, y),
                id.map_or(super::click::Target::Nothing, |id| {
                    super::click::Target::Block(id.to_owned())
                }),
                "{width}x{height}: the Focus row {needle}:\n{}",
                shown.join("\n")
            );
        }
        if width == 80 {
            // One pane: the Focus's header and its rows keep their place above the transcript's rows.
            let header = row_with(&shown, "聚焦 developer");
            assert!(
                header < row_with(&shown, "FOCUS-SUM-1")
                    && row_with(&shown, "FOCUS-SUM-8") < row_with(&shown, "#6 task.moved"),
                "{}",
                shown.join("\n")
            );
        }
    }
    // The keyboard: the Focus's blocks in its own order (the diagnostic is no block); the last stays the last.
    draw(&app, 120, 32);
    app.key(key(KeyCode::Tab));
    assert_eq!(
        app.stack.last(),
        Some(&Layer::Body),
        "the list has the focus"
    );
    assert_eq!(app.block_view_ids(), ["blk-msg", "blk-tool"]);
    app.key(key(KeyCode::Down));
    assert_eq!(selected(&app).as_deref(), Some("blk-msg"));
    // S5AF-R-203: the selected block's Focus row starts with the `> ` mark; the other block's row does not.
    let mut terminal = Terminal::new(TestBackend::new(120, 32)).expect("terminal");
    terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
    let pane = focus_pane(&app);
    let first = |id: &str| {
        let hits = app.frame_body.borrow().hits.clone();
        let (rect, _) = hits
            .iter()
            .find(|(rect, hit)| hit == id && rect.x == pane.x)
            .unwrap_or_else(|| panic!("{id}'s Focus row in the hit map"));
        let buffer = terminal.backend().buffer();
        format!(
            "{}{}",
            buffer[(rect.x, rect.y)].symbol(),
            buffer[(rect.x + 1, rect.y)].symbol()
        )
    };
    assert_eq!(first("blk-msg"), "> ", "the selected Focus row is marked");
    assert_ne!(first("blk-tool"), "> ", "another Focus row is not");
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    assert_eq!(
        selected(&app).as_deref(),
        Some("blk-tool"),
        "Down stays on the Focus's last block, never a Workspace-only one"
    );
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    assert!(app.blocks.is_expanded("blk-tool"));
    let shown = draw(&app, 120, 32);
    let pane = focus_pane(&app);
    let in_pane = app
        .frame_body
        .borrow()
        .hits
        .iter()
        .filter(|(rect, id)| id == "blk-tool" && rect.x == pane.x)
        .count();
    assert!(
        in_pane >= 3,
        "the expansion follows the Focus row, its rows the tool's:\n{}",
        shown.join("\n")
    );
    app.key(key(KeyCode::Char(' ')));
    assert!(!app.blocks.is_expanded("blk-tool"), "Space folds");
    // The mouse on the Focus pane: one click selects and keeps the block folded, a double click expands it once.
    let t0 = Instant::now();
    let press = |app: &mut App, y: u16, at: Instant| {
        let x = focus_pane(app).x + 2;
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            app.dispatch(Input::Mouse(
                MouseEvent {
                    kind,
                    column: x,
                    row: y,
                    modifiers: KeyModifiers::NONE,
                },
                at,
            ));
        }
    };
    let shown = draw(&app, 120, 32);
    let y = row_with(&shown, "FOCUS-SUM-1");
    press(&mut app, y, t0);
    assert_eq!(selected(&app).as_deref(), Some("blk-msg"));
    assert!(
        !app.blocks.is_expanded("blk-msg"),
        "a click keeps it folded"
    );
    let shown = draw(&app, 120, 32);
    let y = row_with(&shown, "FOCUS-SUM-1");
    let t1 = t0 + Duration::from_secs(5);
    press(&mut app, y, t1);
    press(&mut app, y, t1 + Duration::from_millis(300));
    app.poll_blocks();
    assert!(app.blocks.is_expanded("blk-msg"));
    let shown = draw(&app, 120, 32);
    let y = row_with(&shown, "FOCUS-SUM-1");
    let t2 = t1 + Duration::from_secs(5);
    press(&mut app, y, t2);
    press(&mut app, y, t2 + Duration::from_millis(300));
    assert_eq!(
        app.blocks.layers(),
        [ActionLayer::Expand],
        "a second double click expands nothing more"
    );
    assert_eq!(kept(&app), before);
    assert!(app.take_requests().is_empty());
    assert!(
        app.blocks.take_jobs().is_empty(),
        "inline bodies need no read"
    );
}

/// A segment source whose reads wait until [`Gated::open`]: its pages stay in flight meanwhile.
#[derive(Debug, Default)]
struct Gated {
    open: Mutex<bool>,
    opened: std::sync::Condvar,
    bytes: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl Gated {
    fn open(&self) {
        *self.open.lock().expect("gate") = true;
        self.opened.notify_all();
    }
}

impl SegmentFetch for Gated {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        let mut open = self.open.lock().expect("gate");
        while !*open {
            open = self.opened.wait(open).expect("gate");
        }
        drop(open);
        let bytes = self.bytes.lock().expect("gate");
        let object = bytes
            .get(&segment.artifact_id)
            .ok_or_else(|| failure(ReaderErrorKind::NotFound, "HTTP 404 ARTIFACT_NOT_FOUND"))?;
        Ok(object[start as usize..=end as usize].to_vec())
    }
}

/// Poll until `done` holds (the gated pages answer on threads of their own).
fn poll_until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(app) {
        assert!(Instant::now() < end, "{what}");
        app.poll_blocks();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn s5a_q3_a_focus_block_unseen_in_the_workspace_probes_its_length_only_when_opened() {
    // Lead ruling Q3 = (a), lazily: a Focus block the Workspace's events have not given yet is known from its
    // timeline descriptor, whose refs carry no length. Its artifact refs are probed (one Range probe each, the total
    // from Content-Range) only when that block is opened, never for the whole list, and only within the bound of two
    // reads in flight; the probe's lengths then let the bounded list read the body. Its own event, once it comes, is
    // the block: no probe is needed for it any more.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let gated = Arc::new(Gated::default());
    app.blocks.set_fetch(gated.clone());
    {
        let mut bytes = gated.bytes.lock().expect("gate");
        for (id, body) in [
            ("seg-a", "AAAAA"),
            ("seg-b", "BBBBB"),
            ("far-x", "abc"),
            ("far-y", "defg"),
            ("far-z", "zz"),
        ] {
            bytes.insert(id.to_owned(), body.as_bytes().to_vec());
        }
    }
    for (seq, id) in [(1, "seg-a"), (2, "seg-b")] {
        event(
            &mut app,
            seq,
            "public.message",
            json!({"block_id": format!("blk-{id}"), "attempt_id": "A1", "first_offset": 0,
                "refs": [{"artifact_id": id, "sha256": format!("s-{id}"), "bytes": 5, "mime": "text/plain", "text_kind": "text"}]}),
        );
    }
    let artifact =
        |id: &str| json!({"type": "artifact", "id": id, "sha256": format!("{:0>64}", id.len())});
    focus_on(
        &mut app,
        json!([
            descriptor(1, "public.message", "blk-seg-a", "SEG-A", json!([])),
            descriptor(2, "public.message", "blk-seg-b", "SEG-B", json!([])),
            descriptor(
                40,
                "public.message",
                "far-1",
                "FAR-1",
                json!([artifact("far-x"), artifact("far-y")])
            ),
            descriptor(
                41,
                "public.tool_completed",
                "far-2",
                "FAR-2",
                json!([artifact("far-z")])
            ),
        ]),
    );
    let before = kept(&app);
    assert!(
        app.blocks.knows("far-1") && app.blocks.knows("far-2"),
        "a Focus block unseen in the Workspace is a block from its descriptor"
    );
    assert!(
        app.blocks.take_jobs().is_empty(),
        "nothing is probed for the list"
    );
    let shown = draw(&app, 120, 32);
    let pane = focus_pane(&app);
    assert_eq!(
        app.hit(pane.x, row_with(&shown, "FAR-1")),
        super::click::Target::Block("far-1".to_owned())
    );
    // Two bodies loading take both read slots; the opened far-1 waits for one, and is not probed meanwhile.
    for id in ["blk-seg-a", "blk-seg-b"] {
        select_by_keys(&mut app, id);
        app.key(key(KeyCode::Enter));
    }
    assert_eq!(app.blocks.in_flight(), 2, "two pages in flight");
    select_by_keys(&mut app, "far-1");
    app.key(key(KeyCode::Enter));
    assert!(
        app.blocks.take_jobs().is_empty(),
        "no probe beyond two reads in flight"
    );
    assert!(
        draw(&app, 120, 32).join("\n").contains("等待读取槽位"),
        "the block says it waits for a read slot"
    );
    gated.open();
    poll_until(&mut app, "the two bodies load", |app| {
        app.blocks.in_flight() == 0
            && app.blocks.loaded_body("blk-seg-a").is_some()
            && app.blocks.loaded_body("blk-seg-b").is_some()
    });
    // A slot freed: far-1's refs are probed, in one job, and far-2's are not.
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let probe = format!("{:?}", jobs[0]);
    assert!(
        probe.contains("far-1") && probe.contains("far-x") && probe.contains("far-y"),
        "one probe of far-1's two refs: {probe}"
    );
    assert!(!probe.contains("far-z"), "{probe}");
    let Job::Resolve { tag, .. } = jobs[0].clone() else {
        panic!("a probe is a read-only resolution: {probe}");
    };
    // The host's totals: 3 and 4 bytes, one after the other in the body.
    let segment = |id: &str, first_offset: u64, len: u64| {
        Piece::Segment(BodySegment {
            artifact_id: id.to_owned(),
            sha256: format!("{:0>64}", id.len()),
            first_offset,
            len,
            text: true,
        })
    };
    app.blocks.done(JobDone::Resolved {
        tag,
        result: Ok((
            vec![segment("far-x", 0, 3), segment("far-y", 3, 4)],
            Vec::new(),
        )),
    });
    poll_until(&mut app, "far-1's body loads", |app| {
        app.blocks.loaded_body("far-1") == Some("abcdefg")
    });
    assert!(draw(&app, 120, 32).join("\n").contains("abcdefg"));
    // far-2's own event comes: it is that block, with its length, and opening it reads its body without a probe.
    event(
        &mut app,
        41,
        "public.tool_completed",
        json!({"block_id": "far-2", "attempt_id": "A1", "first_offset": 0,
            "refs": [{"artifact_id": "far-z", "sha256": format!("{:0>64}", 5), "bytes": 2, "mime": "text/plain", "text_kind": "text"}]}),
    );
    select_by_keys(&mut app, "far-2");
    app.key(key(KeyCode::Enter));
    assert!(
        app.blocks.take_jobs().is_empty(),
        "the event gave the length: no probe"
    );
    poll_until(&mut app, "far-2's body loads", |app| {
        app.blocks.loaded_body("far-2") == Some("zz")
    });
    assert_eq!(kept(&app), before);
    assert!(app.take_requests().is_empty());
}

mod fix1;
mod fix2;
mod fix3;

mod fix4;
mod fix5;
mod ioracle;
mod s5b1;
mod s5b2;

#[test]
fn s5a_rebase_block_chrome_uses_icons_without_rewriting_public_text() {
    use crate::tui::icons::{Icon, IconSet};
    use crate::tui::style::Look;

    // Pure rendering: a regular source file cannot contain project history. No directory is created or written.
    let history_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tui/icons.rs");
    const BODY: &str = "body ·│…→↑↓";
    for icons in [IconSet::Auto, IconSet::Ascii] {
        let (mut app, _) = workspace(&history_root);
        app.set_look(Look {
            color: false,
            icons,
        });
        event(
            &mut app,
            1,
            "public.message",
            json!({
                "block_id": "m", "speaker": "assistant", "text": BODY,
                "first_offset": 0, "complete": true
            }),
        );
        select_by_keys(&mut app, "m");
        app.key(key(KeyCode::Enter));
        app.poll_blocks();
        let lines: Vec<String> = app
            .body_blocks(false)
            .into_iter()
            .filter_map(|b| match b {
                BodyBlock::Owned { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        let dot = Icon::Dot.glyph(icons);
        assert_eq!(
            lines
                .iter()
                .filter(|s| s.starts_with("  展开 "))
                .cloned()
                .collect::<Vec<_>>(),
            [format!("  展开 message m {dot} Space 折叠 {dot} Esc 返回")]
        );
        assert_eq!(
            lines
                .iter()
                .filter(|s| s.starts_with("  body "))
                .cloned()
                .collect::<Vec<_>>(),
            [format!("  {BODY}")]
        );
        assert_eq!(app.blocks.loaded_body("m"), Some(BODY));
        app.key(key(KeyCode::Char('f')));
        let lines: Vec<String> = app
            .body_blocks(false)
            .into_iter()
            .filter_map(|b| match b {
                BodyBlock::Owned { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines.first(),
            Some(&format!("全屏 message m {dot} Esc 返回"))
        );
        app.key(key(KeyCode::Esc));
        event(
            &mut app,
            2,
            "plan.imported",
            json!({"tasks": [
                {"task_id": "T", "title": BODY, "state": "BLOCKED"}
            ]}),
        );
        let task_rows: Vec<String> = app
            .body_blocks(false)
            .into_iter()
            .filter_map(|b| match b {
                BodyBlock::Owned { id, text } if id == "entity:task:T" => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            task_rows,
            [format!("  任务 T {dot} {BODY} {dot} BLOCKED [#]")]
        );
        assert_eq!(app.editor.text(), "甲乙");
        assert!(app.take_requests().is_empty());
    }
}

#[test]
fn s5a_rebase_connection_stale_uses_the_status_presentation_in_both_bars() {
    use crate::tui::icons::IconSet;
    use crate::tui::style::{Look, Status};
    use ratatui::style::{Color, Modifier};

    // Pure rendering: a regular source file cannot contain project history. No directory is created or written.
    let history_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tui/icons.rs");
    for color in [false, true] {
        for icons in [IconSet::Auto, IconSet::Ascii] {
            for attached in [false, true] {
                let look = Look { color, icons };
                let mut app = App::new("demo".to_owned(), History::load(&history_root))
                    .with_global_root(None);
                if attached {
                    app.attach("R", "RUNNING");
                }
                for c in "甲乙".chars() {
                    app.key(key(KeyCode::Char(c)));
                }
                app.set_look(look);
                app.set_connection(Some("host answered 403"));
                let notices: Vec<&str> = app
                    .messages
                    .iter()
                    .map(|row| row.text.as_str())
                    .filter(|text| text.starts_with("连接认证失效"))
                    .collect();
                assert_eq!(
                    notices,
                    [
                        "连接认证失效（host answered 403） [~]：草稿与上次快照保留，不再发送任何请求；在命令面板中选「重新连接」（connection.reconnect）重新读取凭据"
                    ]
                );
                let mut terminal = Terminal::new(TestBackend::new(180, 32)).expect("terminal");
                terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
                let buffer = terminal.backend().buffer();
                for (y, word) in [(0, "认证失效"), (31, "认证失效 stale")] {
                    let mut cells = Vec::new();
                    let mut text = String::new();
                    let mut x = 0;
                    while x < 180 {
                        let symbol = buffer[(x, y)].symbol();
                        cells.push((text.len(), x, symbol.to_owned()));
                        text.push_str(symbol);
                        x += u16::try_from(symbol.width().max(1)).expect("width");
                    }
                    let expected = format!("{word} [~]");
                    let at = text.find(&expected).unwrap_or_else(|| {
                        panic!("{look:?} attached={attached}: {text:?} lacks {expected:?}")
                    });
                    for (byte, x, symbol) in &cells {
                        if (*byte >= at && *byte < at + word.len())
                            || (*byte > at + word.len() && *byte < at + expected.len())
                        {
                            let cell = &buffer[(*x, y)];
                            assert!(
                                cell.modifier.contains(Modifier::BOLD | Modifier::REVERSED),
                                "{look:?}: {symbol}"
                            );
                            assert_eq!(
                                cell.fg,
                                if color {
                                    look.status_style(Status::Stale).fg.unwrap()
                                } else {
                                    Color::Reset
                                }
                            );
                        }
                    }
                }
                if !color {
                    for cell in buffer.content() {
                        assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
                    }
                }
                app.key(key(KeyCode::Enter));
                assert_eq!(
                    app.refusal.as_deref(),
                    Some(
                        "未发送：连接认证失效（stale） [~]，草稿保留；在命令面板中选「重新连接」后再按 Enter"
                    )
                );
                assert_eq!(app.editor.text(), "甲乙");
                assert!(app.take_requests().is_empty());
            }
        }
    }
}
