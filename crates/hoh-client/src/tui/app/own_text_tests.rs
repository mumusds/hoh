//! S5B R-101 (REQ-015, AC-015-03): a text sent from this very TUI is one content block, the one its echo names, in the
//! row that shows it, whatever the order of the 202 and the echo, and through settlement, retry, refusal, reconnect and
//! paging. The table "who shows a user's text" of the fix record names these tests cell by cell.
use super::*;
use crate::tui::tests::{key, observed_span};
use crate::tui::{Sent, deliver_input, feed};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use std::time::Instant;

const EPOCH: u64 = 1_800_000_000;

fn app(dir: &std::path::Path) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir)).with_global_root(None);
    app.attach("R", "RUNNING");
    app.projection(&json!({"state":"RUNNING", "revision":7, "projection":{"mode":"AUTO", "active_roles":[], "team":[
        {"role":"cto","agent":"claude","model":"m","role_epoch":1},
        {"role":"developer","agent":"claude","model":"m","role_epoch":1,"session_id":"S1"}]}}));
    app
}

fn draw(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            let (mut row, mut x) = (String::new(), 0);
            while x < width {
                row.push_str(buffer[(x, y)].symbol());
                x += observed_span(&buffer[(x, y)]);
            }
            row
        })
        .collect()
}

fn input(command: &str) -> String {
    hoh_core::ids::child_id(command, "input")
}

/// The block the host's echo of the input of `command` names.
fn block(command: &str) -> String {
    hoh_core::ids::child_id(&input(command), "public")
}

fn event(seq: i64, kind: &str, payload: Value) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"p","kind":kind,"event_id":format!("E{seq}"),"payload":payload})
}

fn echo(seq: i64, command: &str, text: &str) -> Value {
    event(
        seq,
        "public.message",
        json!({"text":text,"speaker":"user","input_id":input(command),"block_id":block(command),"role":"cto",
            "stream":"text","first_offset":0,"complete":true,"sha256":hoh_core::specindex::digest(text.as_bytes())}),
    )
}

fn accepted(seq: i64, command: &str) -> Value {
    event(
        seq,
        "input.accepted",
        json!({"command_id":command,"input_id":input(command)}),
    )
}

fn window(h: i64, events: Vec<Value>) -> feed::Window {
    feed::Window {
        events,
        mode: None,
        bindings: Vec::new(),
        older: false,
        inputs: None,
        snapshot: json!({"run_id":"R","state":"RUNNING","watermark":h,"projection":{"mode":"AUTO","ui":{}}}),
    }
}

/// Type `text`, Enter, and bind `command` to it, as the draw thread does before the POST. The exchange's id.
fn submit(app: &mut App, text: &str, command: &str) -> String {
    app.paste(text);
    app.key(key(KeyCode::Enter));
    let (id, request) = app.take_held_requests().into_iter().next().expect("input");
    assert_eq!(request, Request::Input(text.to_owned()));
    app.bind_command(&id, command);
    id
}

fn answered(app: &mut App, id: &str, command: &str) {
    let sent = Sent {
        said: Vec::new(),
        awaiting: Some(command.to_owned()),
    };
    deliver_input(app, id, Some(sent));
}

/// The rows of the pane that the hit map gives to `block`.
fn owned(app: &App, shown: &[String], block: &str) -> Vec<String> {
    let frame = app.frame_body.borrow();
    let rows = frame.hits.iter().filter(|(_, id)| id == block);
    rows.map(|(at, _)| shown[usize::from(at.y)].trim_end().to_owned())
        .collect()
}

/// The text is on screen once, in the rows of its block; the list selects it, Enter opens it under itself and Space
/// folds it again; a press on it selects it. `row` is how the row starts.
fn one_block(app: &mut App, command: &str, row: &str, what: &str) {
    let id = block(command);
    let shown = draw(app, 120, 30);
    let text = shown.join("\n");
    assert_eq!(
        text.matches(row).count(),
        1,
        "{what}: the text once:\n{text}"
    );
    assert_eq!(
        app.block_view_ids().iter().filter(|b| **b == id).count(),
        1,
        "{what}: in the list once"
    );
    assert_eq!(
        owned(app, &shown, &id).len(),
        1,
        "{what}: the hit map:\n{text}"
    );
    assert!(owned(app, &shown, &id)[0].contains(row), "{what}:\n{text}");
    if app.stack.last() != Some(&Layer::Body) {
        app.key(key(KeyCode::Tab));
    }
    for _ in 0..64 {
        let ids = app.block_view_ids();
        let Some(now) = app.blocks.anchored() else {
            app.key(key(KeyCode::Down));
            continue;
        };
        let at = |id: &String| ids.iter().position(|b| b == id).expect("in the list");
        if now == id {
            break;
        }
        app.key(key(if at(&id) > at(&now) {
            KeyCode::Down
        } else {
            KeyCode::Up
        }));
    }
    assert_eq!(
        app.blocks.anchored().as_deref(),
        Some(id.as_str()),
        "{what}: selected by keys"
    );
    let shown = draw(app, 120, 30);
    assert!(
        owned(app, &shown, &id)[0].contains(&format!("> {row}")),
        "{what}: marked:\n{}",
        shown.join("\n")
    );
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let shown = draw(app, 120, 30);
    let rows = owned(app, &shown, &id);
    assert!(
        app.blocks.is_expanded(&id) && rows.len() > 1,
        "{what}: opened under itself:\n{}",
        shown.join("\n")
    );
    app.key(key(KeyCode::Char(' ')));
    let shown = draw(app, 120, 30);
    assert_eq!(
        owned(app, &shown, &id).len(),
        1,
        "{what}: folded:\n{}",
        shown.join("\n")
    );
    app.key(key(KeyCode::Esc));
}

#[test]
fn s5b_r101_a_text_sent_here_is_the_block_of_its_echo_in_every_order() {
    // (what, the command the 202 names, the steps: '2' the 202, 'q' the acceptance, 'e' the echo)
    for (what, named, steps) in [
        ("202, acceptance, echo", "C", "2qe"),
        ("202, echo, acceptance", "C", "2eq"),
        ("acceptance and echo, then the 202", "C", "qe2"),
        ("echo, then the 202", "C", "e2q"),
        ("a retry's 202, then its echo", "C2", "2qe"),
        ("a retry's echo, then its 202", "C2", "e2q"),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app(dir.path());
        let id = submit(&mut app, "first text", "C");
        // Typed and sent: no block yet, the text is still the draft.
        assert!(app.block_view_ids().is_empty(), "{what}: sent");
        let mut seq = 10;
        for step in steps.chars() {
            seq += 1;
            match step {
                '2' => answered(&mut app, &id, named),
                'q' => {
                    app.event(&accepted(seq, named));
                }
                _ => {
                    app.event(&echo(seq, named, "first text"));
                    // From the echo on, before the 202 too.
                    assert_eq!(app.block_view_ids(), [block(named)], "{what}: at the echo");
                }
            }
        }
        one_block(&mut app, named, "你：first text", what);
        // Reopened: the same block and nothing beside it.
        let again = tempfile::tempdir().expect("tempdir");
        let mut reopened = self::app(again.path());
        reopened.install_window(window(20, vec![echo(12, named, "first text")]));
        assert_eq!(
            app.block_view_ids(),
            reopened.block_view_ids(),
            "{what}: reopened"
        );
        one_block(&mut reopened, named, "你：first text", "reopened");
    }
}

#[test]
fn s5b_r101_a_click_on_the_text_sent_here_selects_its_block() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let id = submit(&mut app, "first text", "C");
    answered(&mut app, &id, "C");
    app.event(&echo(11, "C", "first text"));
    let shown = draw(&app, 120, 30);
    let row = shown
        .iter()
        .position(|r| r.contains("你：first text"))
        .expect("the text");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        let at = MouseEvent {
            kind,
            column: 4,
            row: u16::try_from(row).expect("row"),
            modifiers: KeyModifiers::NONE,
        };
        app.dispatch(Input::Mouse(at, Instant::now()));
    }
    assert_eq!(app.blocks.anchored(), Some(block("C")));
}

#[test]
fn s5b_r101_settled_texts_keep_their_blocks_and_a_late_echo_finds_its_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let one = submit(&mut app, "first text", "C1");
    answered(&mut app, &one, "C1");
    app.event(&echo(11, "C1", "first text"));
    // The second opens before its echo, and the third settles it before that echo comes.
    let two = submit(&mut app, "second text", "C2");
    answered(&mut app, &two, "C2");
    assert_eq!(app.block_view_ids(), [block("C1")]);
    let three = submit(&mut app, "third text", "C3");
    answered(&mut app, &three, "C3");
    app.event(&echo(12, "C2", "second text"));
    app.event(&echo(13, "C3", "third text"));
    assert_eq!(
        app.block_view_ids(),
        [block("C1"), block("C2"), block("C3")]
    );
    for (command, row) in [
        ("C1", "你：first text"),
        ("C2", "你：second text"),
        ("C3", "你：third text"),
    ] {
        one_block(&mut app, command, row, "settled");
    }
}

#[test]
fn s5b_r101_a_rejected_text_keeps_its_block_and_a_refused_one_has_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let id = submit(&mut app, "first text", "C");
    answered(&mut app, &id, "C");
    app.event(&echo(11, "C", "first text"));
    app.event(&event(
        12,
        "input.rejected",
        json!({"input_id":input("C"),"reason":"no such role"}),
    ));
    one_block(&mut app, "C", "你：first text", "rejected");
    assert!(draw(&app, 120, 30).join("\n").contains("no such role"));
    // Refused before acceptance: a draft, no text of the transcript and no block.
    submit(&mut app, "refused text", "D");
    app.lose_pending("host refused".to_owned());
    assert_eq!(app.block_view_ids(), [block("C")]);
    assert_eq!(app.editor.text(), "refused text");
}

#[test]
fn s5b_r101_a_reconnect_shows_each_text_sent_here_once_with_its_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let events = vec![echo(11, "C1", "first text"), echo(12, "C2", "second text")];
    for (command, text, event) in [
        ("C1", "first text", &events[0]),
        ("C2", "second text", &events[1]),
    ] {
        let id = submit(&mut app, text, command);
        answered(&mut app, &id, command);
        app.event(event);
    }
    for turn in 1..=2 {
        app.set_connection(Some("host answered 403"));
        app.set_connection(None);
        app.install_window(window(12, events.clone()));
        let mut ids = app.block_view_ids();
        ids.sort();
        assert_eq!(ids, [block("C1"), block("C2")], "reconnect {turn}");
        one_block(
            &mut app,
            "C1",
            "你：first text",
            "settled, then the reconnect",
        );
        one_block(
            &mut app,
            "C2",
            "你：second text",
            "pinned, then the reconnect",
        );
    }
    // The stream read again from its start adds none.
    for event in &events {
        app.event(event);
    }
    one_block(&mut app, "C2", "你：second text", "replayed");
    assert_eq!(app.block_view_ids().len(), 2);
}

#[test]
fn s5b_r101_a_page_back_to_the_echo_draws_no_second_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let one = submit(&mut app, "first text", "C1");
    answered(&mut app, &one, "C1");
    let (first, second) = (echo(11, "C1", "first text"), echo(12, "C2", "second text"));
    app.event(&first);
    app.event(&event(13, "run.mode_changed", json!({"to":"BUILD"})));
    app.evict_transcript_seq(11);
    // The event left, the latest text did not: its row is still its block's (R-250).
    one_block(&mut app, "C1", "你：first text", "pinned, its event gone");
    app.history_page(std::slice::from_ref(&first));
    one_block(&mut app, "C1", "你：first text", "pinned, paged back");
    let two = submit(&mut app, "second text", "C2");
    answered(&mut app, &two, "C2");
    app.event(&event(14, "run.mode_changed", json!({"to":"PLAN"})));
    app.evict_transcript_seq(11);
    app.history_page(&[first, second]);
    let text = draw(&app, 120, 30).join("\n");
    assert_eq!(text.matches("first text").count(), 1, "{text}");
    assert_eq!(text.matches("second text").count(), 1, "{text}");
    one_block(&mut app, "C1", "你：first text", "settled, paged back");
    one_block(
        &mut app,
        "C2",
        "你：second text",
        "pinned, first seen in a page",
    );
}

/// Another Run has none of the former one's rows and blocks, a pending text's included; back on the first, its window
/// brings each text once, as the block it was.
#[test]
fn s5b_r251_another_run_shows_no_text_of_the_run_left_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let mut log = Vec::new();
    for (n, command) in ["C1", "C2"].into_iter().enumerate() {
        let id = submit(&mut app, "same words", command);
        answered(&mut app, &id, command);
        log.push(echo(11 + n as i64, command, "same words"));
        app.event(&log[n]);
    }
    let pending = submit(&mut app, "same words", "C3");
    log.push(echo(13, "R3", "same words"));
    app.event(&log[2]);
    app.evict_transcript_seq(13);
    app.attach("Q", "RUNNING");
    app.install_window(feed::Window {
        snapshot: json!({"run_id":"Q","state":"RUNNING","watermark":0,"projection":{"mode":"AUTO","ui":{}}}),
        ..window(0, Vec::new())
    });
    let text = draw(&app, 120, 30).join("\n");
    assert!(!text.contains("你：same words"), "{text}");
    assert_eq!(app.block_view_ids(), Vec::<String>::new());
    for command in ["C1", "C2", "R3"] {
        assert!(!app.blocks.knows(&block(command)), "{command}");
    }
    app.attach("R", "RUNNING");
    app.install_window(window(13, log));
    answered(&mut app, &pending, "R3");
    let shown = draw(&app, 120, 30);
    let rows = shown.iter().filter(|row| row.contains("你：same words"));
    assert_eq!(rows.count(), 3, "{}", shown.join("\n"));
    let blocks = ["C1", "C2", "R3"].map(block);
    assert_eq!(app.block_view_ids(), blocks);
    for id in &blocks {
        assert_eq!(owned(&app, &shown, id).len(), 1, "{}", shown.join("\n"));
    }
}

#[test]
fn s5b_r101_a_long_text_opens_in_view_and_its_summary_is_the_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    for seq in 1..=9 {
        app.event(&event(seq, "run.mode_changed", json!({"to":"BUILD"})));
    }
    let text = (0..30)
        .map(|n| format!("line-{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let id = submit(&mut app, &text, "C");
    answered(&mut app, &id, "C");
    app.event(&echo(11, "C", &text));
    for (width, height) in [(120, 24), (60, 12), (180, 40)] {
        let shown = draw(&app, width, height);
        assert!(
            !owned(&app, &shown, &block("C")).is_empty(),
            "{width}x{height}:\n{}",
            shown.join("\n")
        );
    }
    // A frame too low for the text and its answer shows both in one row, which is the block's.
    let mut summaries = 0;
    for height in 4..=12 {
        let shown = draw(&app, 60, height);
        let summary = |row: &&String| row.contains("已接受") && row.contains("你：line-0");
        if let Some(row) = shown.iter().find(summary) {
            summaries += 1;
            assert_eq!(
                owned(&app, &shown, &block("C")),
                [row.trim_end()],
                "60x{height}:\n{}",
                shown.join("\n")
            );
        }
    }
    assert!(summaries > 0, "no frame shows the summary");
    app.blocks.select(&block("C"));
    app.stack.push(Layer::Body);
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    for (width, height) in [(120, 24), (60, 12), (180, 40)] {
        let shown = draw(&app, width, height);
        let rows = owned(&app, &shown, &block("C"));
        let lines = rows.iter().filter(|row| row.contains("line-")).count();
        assert!(
            lines > 1,
            "{width}x{height}: the opened text is in view:\n{}",
            shown.join("\n")
        );
    }
}

#[test]
fn s5b_r101_focus_and_transcript_open_a_text_sent_here_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let id = submit(&mut app, "first text", "C");
    answered(&mut app, &id, "C");
    app.event(&echo(11, "C", "first text"));
    app.event(&event(12, "attempt.created", json!({"attempt_id":"A1","task_id":"T1","state":"PREPARED","session_id":"S1","role":"developer","role_epoch":1})));
    app.projection(&json!({"state":"RUNNING","revision":8,"watermark":13,"projection":{"mode":"AUTO","active_roles":["developer"],"team":[
        {"role":"developer","agent":"claude","role_epoch":1,"session_id":"S1"}]}}));
    app.apply_action(Action::Team);
    app.key(key(KeyCode::Enter));
    assert_eq!(app.view, View::Focus);
    let query = app
        .take_pending_focus_read()
        .expect("the Focus reads its slice");
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(json!({"watermark":13,"next_cursor":null,"items":[
        {"seq":11,"event_id":"E11","kind":"public.message","level":"agent","role":"developer","role_epoch":1,"session_id":"S1",
         "attempt_id":"A1","run_id":"R","block_id":block("C"),"summary":"first text","refs":[]}]})).expect("page");
    let view = crate::focus::fold_focus_pages(&[page], query.attempt_id.as_deref()).expect("view");
    app.apply_focus_view(&query, Ok(view));
    assert_eq!(
        app.block_view_ids(),
        [block("C")],
        "after the delivery the Focus names the same block"
    );
    app.blocks.select(&block("C"));
    app.blocks.open();
    app.poll_blocks();
    let shown = draw(&app, 90, 30);
    let bare = shown
        .iter()
        .filter(|row| row.trim() == "first text")
        .count();
    assert_eq!(
        bare,
        1,
        "expanded once in the one pane:\n{}",
        shown.join("\n")
    );
}

/// Evidence gives two blocks per event, so the descriptors reach their bound before the events do.
#[test]
fn s5b_r250_the_latest_text_keeps_its_block_at_the_descriptor_bound() {
    use crate::block_action::MAX_CACHED_DESCRIPTORS;
    for select_newest in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app(dir.path());
        let id = submit(&mut app, "first text", "C");
        answered(&mut app, &id, "C");
        app.event(&echo(11, "C", "first text"));
        for seq in 12..=1_100 {
            app.event(&event(
                seq,
                "evidence.recorded",
                json!({"evidence_id":format!("V{seq}"),"check_id":"unit","candidate_id":"K","kind":"check","outcome":"PASS"}),
            ));
            if select_newest && seq == 400 {
                let newest = app.block_view_ids().into_iter().rfind(|b| *b != block("C"));
                app.blocks.select(&newest.expect("an evidence block"));
            }
        }
        #[cfg(debug_assertions)]
        assert!(app.blocks.owner_counts()[0] <= MAX_CACHED_DESCRIPTORS);
        let events = app.run.as_ref().expect("run").folded.seqs.len();
        assert!(events < MAX_CACHED_DESCRIPTORS, "{events} beside the text");
        let shown = draw(&app, 120, 30);
        assert_eq!(
            owned(&app, &shown, &block("C")),
            ["你：first text"],
            "newest selected: {select_newest}"
        );
        assert_eq!(app.block_view_ids().last(), Some(&block("C")));
    }
}

/// A text whose event left is still in the 4 MiB of the window, with the events beside it.
#[test]
fn s5b_r250_the_latest_text_is_in_the_byte_bound_without_its_event() {
    use crate::block_action::MAX_CACHED_BODY_BYTES;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    let text = "t".repeat(900_000);
    let id = submit(&mut app, &text, "C");
    answered(&mut app, &id, "C");
    app.event(&echo(11, "C", &text));
    app.evict_transcript_seq(11);
    let part = "p".repeat(400_000);
    for seq in 12..=24 {
        let payload = json!({"text":part,"speaker":"assistant","role":"cto","block_id":format!("b{seq}"),
            "stream":"text","first_offset":0,"complete":true});
        app.event(&event(seq, "public.message", payload));
        let rows: usize = app.messages.iter().map(|row| row.text.len()).sum();
        let seqs = &app.run.as_ref().expect("run").folded.seqs;
        let views: usize = seqs.values().map(|view| view.text.len()).sum();
        let held = rows + views + app.blocks.resident_bytes() + text.len();
        assert!(held <= MAX_CACHED_BODY_BYTES, "#{seq}: {held} bytes held");
        assert!(seqs.contains_key(&seq), "#{seq} is shown");
    }
    let shown = draw(&app, 120, 30);
    assert!(
        !owned(&app, &shown, &block("C")).is_empty(),
        "still its block"
    );
}

/// One text of the model: what the host made of it and what the client has seen.
struct Sent1 {
    exchange: String,
    /// The command the host accepts it under: the bound one, or the one a retry minted.
    command: String,
    seq: Option<i64>,
    answered: bool,
    rejected: bool,
    /// A row, a page, a window or an anchor's read gave this client the block of the text.
    named: bool,
    /// The settled row of a text whose echo has not come, until a window replaces it.
    waits: bool,
}

/// The host and the terminal the model's steps are applied to, through the App's own entry points.
struct Model {
    _dir: tempfile::TempDir,
    app: App,
    log: Vec<Value>,
    texts: Vec<Sent1>,
    remint: bool,
    /// The events the window holds.
    cap: usize,
    read: Option<transcript::Bookmark>,
    /// The text the user selected and opened, and whether its anchor is still being read after a reconnect.
    opened: Option<usize>,
    reading: bool,
}

/// Every text of the model has this body: no text tells one from another (I3).
const SAME: &str = "same words";
const CAP: usize = 4;
/// `2` the 202; `e` the echo live; `p` PageUp and its page; `s` the window slides past everything in it; `w` a
/// reconnect whose tail has no echo; `W` one whose tail ends with the echo; `T` the same text again; `o` select and
/// open the latest text with a block; `a` the late reply of the anchor's read; `x` the refusal after acceptance.
const STEPS: [char; 10] = ['2', 'e', 'p', 's', 'w', 'W', 'T', 'o', 'a', 'x'];

impl Model {
    fn new(remint: bool, cap: usize) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app(dir.path());
        app.set_transcript_capacity(cap);
        let mut model = Model {
            _dir: dir,
            app,
            log: Vec::new(),
            texts: Vec::new(),
            remint,
            cap,
            read: None,
            opened: None,
            reading: false,
        };
        let first = model.filler();
        model.app.install_window(window(1, vec![first]));
        model.submit();
        model
    }

    fn filler(&mut self) -> Value {
        let to = if self.log.len().is_multiple_of(2) {
            "BUILD"
        } else {
            "PLAN"
        };
        self.commit("run.mode_changed", json!({"to":to}))
    }

    fn commit(&mut self, kind: &str, payload: Value) -> Value {
        let seq = i64::try_from(self.log.len()).expect("seq") + 1;
        let event = event(seq, kind, payload);
        self.log.push(event.clone());
        event
    }

    fn submit(&mut self) {
        let n = self.texts.len();
        let bound = format!("C{n}");
        let exchange = submit(&mut self.app, SAME, &bound);
        self.texts.push(Sent1 {
            exchange,
            command: if self.remint { format!("R{n}") } else { bound },
            seq: None,
            answered: false,
            rejected: false,
            named: false,
            waits: false,
        });
    }

    /// The host commits the echo of the oldest text it has not echoed.
    fn echo(&mut self) -> Option<Value> {
        let at = self.texts.iter().position(|t| t.seq.is_none())?;
        let command = self.texts[at].command.clone();
        let seq = i64::try_from(self.log.len()).expect("seq") + 1;
        let event = echo(seq, &command, SAME);
        self.log.push(event.clone());
        self.texts[at].seq = Some(seq);
        Some(event)
    }

    fn reconnect(&mut self, tail: usize) {
        let app = &mut self.app;
        app.set_connection(Some("host answered 403"));
        app.reset_blocks();
        app.set_connection(None);
        let from = self.log.len().saturating_sub(tail);
        let h = i64::try_from(self.log.len()).expect("seq");
        let mut window = window(h, self.log[from..].to_vec());
        window.older = from > 0;
        app.install_window(window);
        for text in &mut self.texts {
            text.waits = false;
        }
        self.read = app.take_anchor();
        self.reading = self.read.is_some();
    }

    fn accepted(&self, at: usize) -> bool {
        self.app
            .submission_states()
            .iter()
            .any(|(id, state)| *id == self.texts[at].exchange && *state == State::Accepted)
    }

    fn resident(&self, at: usize) -> bool {
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        self.texts[at].seq.is_some_and(|s| seqs.contains_key(&s))
    }

    /// False: the step is not one a user, the host or the network can make here.
    fn step(&mut self, step: char) -> bool {
        let last = self.texts.len() - 1;
        let before = self.latest();
        match step {
            '2' => {
                if self.texts[last].answered {
                    return false;
                }
                self.texts[last].answered = true;
                let (id, command) = (
                    self.texts[last].exchange.clone(),
                    self.texts[last].command.clone(),
                );
                answered(&mut self.app, &id, &command);
            }
            'e' => {
                let Some(event) = self.echo() else {
                    return false;
                };
                self.app.event(&event);
            }
            'p' => {
                let mut query = None;
                for _ in 0..4 {
                    draw(&self.app, 100, 40);
                    self.app.key(key(KeyCode::PageUp));
                    query = self.app.history_query();
                    if query.is_some() {
                        break;
                    }
                }
                let Some(query) = query.filter(|q| q.older) else {
                    return false;
                };
                let before = |e: &&Value| e["seq"].as_i64().expect("seq") < query.boundary;
                let older: Vec<_> = self.log.iter().rev().filter(before).cloned().collect();
                let more = older.len() > query.limit;
                let items: Vec<_> = older.into_iter().take(query.limit).collect();
                let doc =
                    json!({"items":items,"watermark":query.h,"next_cursor":more.then_some("more")});
                self.app.install_history(doc, &query);
            }
            's' => {
                for _ in 0..self.cap {
                    let event = self.filler();
                    self.app.event(&event);
                }
            }
            'w' => {
                self.echo();
                self.filler();
                self.filler();
                self.reconnect(2);
            }
            'W' => {
                if self.echo().is_none() {
                    let seq = self.texts[last].seq.expect("echoed");
                    let tail = self.log.len() + 1 - usize::try_from(seq).expect("seq");
                    if tail > self.cap {
                        return false;
                    }
                    self.reconnect(tail);
                } else {
                    self.reconnect(2);
                }
            }
            'T' => {
                if !self.accepted(last) || last == 2 {
                    return false;
                }
                self.texts[last].answered = true;
                self.submit();
            }
            'o' => {
                let shown = draw(&self.app, 100, 40);
                let named = |t: &Sent1| {
                    let id = block(&t.command);
                    !owned(&self.app, &shown, &id).is_empty()
                };
                let Some(at) = self.texts.iter().rposition(named) else {
                    return false;
                };
                if self.opened == Some(at) {
                    return false;
                }
                let id = block(&self.texts[at].command);
                press(&mut self.app, &id);
                press(&mut self.app, &id);
                self.app.poll_blocks();
                let anchor = crate::block_action::Anchor {
                    block_id: id,
                    grapheme_offset: 3,
                };
                self.app.blocks.restore(&anchor, true);
                self.opened = Some(at);
                self.reading = false;
            }
            'a' => {
                let Some(read) = self.read.take() else {
                    return false;
                };
                let at = usize::try_from(read.version).expect("seq") - 1;
                self.app.restore_anchor(&read, Some(&self.log[at]));
                self.app.poll_blocks();
                self.reading = false;
                for text in &mut self.texts {
                    text.named |= self.app.blocks.knows(&block(&text.command));
                }
            }
            'x' => {
                let text = &self.texts[last];
                if text.rejected || text.seq.is_none() || !self.accepted(last) {
                    return false;
                }
                let payload = json!({"input_id":input(&text.command),"reason":"no such role"});
                self.texts[last].rejected = true;
                let event = self.commit("input.rejected", payload);
                self.app.event(&event);
            }
            _ => unreachable!("a step of STEPS"),
        }
        for at in 0..self.texts.len() {
            let latest = self.latest() == Some(at);
            let resident = self.resident(at);
            let text = &mut self.texts[at];
            text.named |= resident;
            // Settled before its echo came here: its own row shows it until the echo or a window takes the place.
            text.waits |= before == Some(at) && !latest && !text.named;
        }
        true
    }

    /// The text at the bottom of the pane: the newest accepted one.
    fn latest(&self) -> Option<usize> {
        (0..self.texts.len()).rev().find(|at| self.accepted(*at))
    }

    /// The keys go to the body.
    fn body(&mut self) {
        if self.app.stack.last() != Some(&Layer::Body) {
            self.app.key(key(KeyCode::Tab));
        }
    }

    /// The one judge: I1 to I4 of ADR-041 decision 45 from the screen, the hit map and the list. It uses the App up.
    fn judge(mut self) -> Result<(), String> {
        let shown = draw(&self.app, 100, 40);
        let screen = shown.join("\n");
        let text_row = |row: &str| {
            let row = row.trim_end().trim_start_matches("> ");
            row == format!("你：{SAME}")
                || (row.starts_with('#') && row.ends_with(&format!("public.message {SAME}")))
                || (row.starts_with("锚点 #") && row.ends_with(SAME))
        };
        let all = shown.iter().filter(|row| text_row(row)).count();
        let ids = self.app.block_view_ids();
        let latest = self.latest();
        let (mut attributed, mut nameless, mut outliving) = (0, 0, 0);
        let mut bottom = None;
        for (at, text) in self.texts.iter().enumerate() {
            let id = block(&text.command);
            let rows = owned(&self.app, &shown, &id);
            let mine = rows.iter().filter(|row| text_row(row)).count();
            let heads = rows
                .iter()
                .filter(|row| row.contains(&format!("展开 message {id}")))
                .count();
            attributed += mine;
            if heads > 1 {
                return Err(format!("I1 text {at} is expanded {heads} times:\n{screen}"));
            }
            if mine > 1 {
                return Err(format!("I1 text {at} is drawn {mine} times:\n{screen}"));
            }
            let must = latest == Some(at) || self.resident(at);
            outliving += usize::from(mine == 1 && !self.resident(at));
            if text.named && must {
                if mine == 0 && all > 0 {
                    return Err(format!(
                        "I2 text {at} is drawn without its block, or not at all:\n{screen}"
                    ));
                }
                if mine == 0 {
                    return Err(format!("I1 text {at} is not drawn:\n{screen}"));
                }
            }
            if mine == 1 && ids.iter().filter(|known| **known == id).count() != 1 {
                return Err(format!("I2 text {at} is not once in {ids:?}:\n{screen}"));
            }
            if mine == 0 && ids.contains(&id) {
                return Err(format!(
                    "I2 text {at} is in {ids:?} and not drawn:\n{screen}"
                ));
            }
            nameless += usize::from(mine == 0 && !text.named && (must || text.waits));
            if latest == Some(at) && text.named {
                bottom = Some(id);
            }
        }
        if all != attributed + nameless {
            return Err(format!(
                "I1 {all} rows of a text, {attributed} of a block and {nameless} without one wanted:\n{screen}"
            ));
        }
        if let Some(id) = bottom {
            let frame = self.app.frame_body.borrow();
            let last = shown.iter().rposition(|row| text_row(row)).expect("a row");
            let at = frame
                .hits
                .iter()
                .find(|(rect, _)| usize::from(rect.y) == last);
            if at.is_none_or(|(_, shown)| *shown != id) {
                return Err(format!(
                    "I3 the row at the bottom is {at:?}, not the latest text {id}:\n{screen}"
                ));
            }
        }
        let events = self.app.run.as_ref().expect("run").folded.seqs.len();
        if events + outliving > self.cap {
            return Err(format!(
                "I4 {events} events and {outliving} texts beside them in a window of {}:\n{screen}",
                self.cap
            ));
        }
        if let Some(at) = self.opened
            && !self.reading
        {
            let id = block(&self.texts[at].command);
            let drawn = !owned(&self.app, &shown, &id).is_empty();
            let anchor = self.app.blocks.anchor().cloned();
            if drawn
                && (anchor
                    .as_ref()
                    .map(|a| (a.block_id.as_str(), a.grapheme_offset))
                    != Some((id.as_str(), 3))
                    || !self.app.blocks.is_expanded(&id))
            {
                return Err(format!(
                    "I2 text {at} was open at 3, the selection is {anchor:?}:\n{screen}"
                ));
            }
        }
        // Every row of a block answers a click, a copy and the keys.
        let blocks: Vec<_> = self.texts.iter().map(|t| block(&t.command)).collect();
        for id in blocks {
            if !ids.contains(&id) || self.app.blocks.anchored().as_deref() == Some(id.as_str()) {
                continue;
            }
            press(&mut self.app, &id);
            if self.app.blocks.anchored().as_deref() != Some(id.as_str()) {
                return Err(format!("I2 a click does not select {id}:\n{screen}"));
            }
            self.body();
            let copies = self.app.blocks.copy_records();
            self.app.key(key(KeyCode::Char('y')));
            if self.app.blocks.copy_records() != copies + 1 {
                return Err(format!("I2 no copy is made from {id}:\n{screen}"));
            }
        }
        if !ids.is_empty() {
            self.body();
            for id in ids.iter().rev().skip(1) {
                self.app.key(key(KeyCode::Up));
                let now = self.app.blocks.anchored();
                if now.is_none() {
                    return Err(format!("I2 no selection at {id} by keys:\n{screen}"));
                }
            }
        }
        Ok(())
    }
}

/// A left press on the first row the hit map gives to `block`.
fn press(app: &mut App, block: &str) {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let at = {
        let frame = app.frame_body.borrow();
        let hit = frame.hits.iter().find(|(_, id)| id == block);
        hit.map(|(at, _)| (at.x, at.y))
    };
    if let Some((column, row)) = at {
        let event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        app.dispatch(Input::Mouse(event, Instant::now()));
    }
}

/// What the judge says after `steps`; `None` when they are not a legal sequence.
fn judged(remint: bool, cap: usize, steps: &str) -> Option<Result<(), String>> {
    let mut model = Model::new(remint, cap);
    steps
        .chars()
        .all(|step| model.step(step))
        .then(|| model.judge())
}

/// ADR-041 decision 45: every legal sequence of up to [`DEPTH`] steps after a submission, each judged after its last
/// step (its shorter prefixes are sequences of their own). The shortest failing one of each kind is printed.
const DEPTH: usize = 5;
/// Longer ones, each with the window it needs, the second of a pair under a new id of the 202.
/// `eTwps2` failed once: the second text's block was forgotten between the settling of the first and its own place at
/// the bottom.
/// `eoT2wap`: the settled text is open, a reconnect brings its anchor's view and a page its row beside it (R-252).
/// `eoT2wwp`, `eoT2wwpa`: a second reconnect comes before the anchor is read; it is asked again and still restored.
const LONGER: [(bool, usize, &str); 8] = [
    (false, CAP, "eTwps2"),
    (true, CAP, "2eTwps2"),
    (false, 2 * CAP, "eoT2wap"),
    (true, 2 * CAP, "2eoT2wap"),
    (false, 2 * CAP, "eoT2wwp"),
    (true, 2 * CAP, "2eoT2wwp"),
    (false, 2 * CAP, "eoT2wwpa"),
    (true, 2 * CAP, "2eoT2wwpa"),
];

#[test]
fn s5b_r250_r251_r252_one_owner_draws_a_users_text_after_every_sequence() {
    let start = Instant::now();
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let mut level = vec![(false, String::new()), (true, String::new())];
    let (mut count, mut failures) = (0, Vec::<(String, String)>::new());
    for (remint, cap, steps) in LONGER {
        let judged = judged(remint, cap, steps);
        if let Err(why) = judged.unwrap_or_else(|| Err("not a legal sequence".to_owned())) {
            failures.push((steps.to_owned(), format!("submit, {steps}: {why}")));
        }
    }
    for _ in 0..DEPTH {
        let next: Vec<(bool, String)> = level
            .iter()
            .flat_map(|(remint, steps)| STEPS.map(|step| (*remint, format!("{steps}{step}"))))
            .collect();
        let found = std::thread::scope(|scope| {
            let next = &next;
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    scope.spawn(move || {
                        let mine = next.iter().enumerate().skip(worker).step_by(workers);
                        mine.filter_map(|(i, (remint, steps))| {
                            Some((i, judged(*remint, CAP, steps)?))
                        })
                        .collect::<Vec<_>>()
                    })
                })
                .collect();
            let results = handles.into_iter().map(|h| h.join().expect("a worker"));
            let mut found: Vec<_> = results.flatten().collect();
            found.sort_unstable_by_key(|(i, _)| *i);
            found
        });
        count += found.len();
        level.clear();
        for (i, result) in found {
            let (remint, steps) = next[i].clone();
            if let Err(why) = result {
                // A kind is the start of the sentence without its numbers.
                let head = why.lines().next().unwrap_or_default().chars();
                let kind: String = head.filter(|c| !c.is_ascii_digit()).take(36).collect();
                if !failures.iter().any(|(known, _)| *known == kind) {
                    let minted = if remint { " (202 under a new id)" } else { "" };
                    failures.push((kind, format!("submit, {steps}{minted}: {why}")));
                }
            }
            level.push((remint, steps));
        }
    }
    eprintln!(
        "{count} sequences of up to {DEPTH} steps in {:?}",
        start.elapsed()
    );
    let told: Vec<_> = failures.into_iter().map(|(_, why)| why).collect();
    assert!(told.is_empty(), "{}", told.join("\n\n"));
}
