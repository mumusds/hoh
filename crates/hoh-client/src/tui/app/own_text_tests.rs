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

/// One text of the model: what the host made of it and what the client was given.
struct Sent1 {
    exchange: String,
    /// The command the host accepts it under: the bound one, or the one a retry minted.
    command: String,
    body: String,
    seq: Option<i64>,
    answered: bool,
    rejected: bool,
    /// The input log: an event, a page, a window or an anchor's read with its echo was given to the App.
    named: bool,
    /// The settled row of a text whose echo is not in the window yet, until it is or a window replaces the row.
    waits: bool,
}

/// The digest of `text`; the same large texts come again and again.
fn digest(text: &str) -> String {
    static LARGE: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let of = || hoh_core::specindex::digest(text.as_bytes());
    if text.len() < 1024 {
        return of();
    }
    let mut known = LARGE.lock().expect("digests");
    known.entry(text.to_owned()).or_insert_with(of).clone()
}

/// The number of blocks in the list, and the numbers of blocks and bytes the App accounts for. Only a debug build has
/// them.
fn account(app: &App) -> Option<[usize; 3]> {
    #[cfg(debug_assertions)]
    {
        let sample = app.owner_sample([0; 4], (0, 0))?;
        let count = |at: usize| Some(sample["resident"][at].as_u64()? as usize);
        Some([app.blocks.owner_counts()[0], count(0)?, count(1)?])
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = app;
        None
    }
}

/// What the host can be asked: the log's events and the bodies of the artifacts they name.
#[derive(Debug, Default)]
struct Host {
    log: std::sync::Mutex<Vec<Value>>,
    objects: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    /// How often the first page of a body was asked for.
    reads: std::sync::atomic::AtomicUsize,
}

fn absent(detail: &str) -> crate::block_cache::ReaderError {
    crate::block_cache::ReaderError {
        kind: crate::block_cache::ReaderErrorKind::Transport,
        detail: detail.to_owned(),
    }
}

impl blocks::SegmentFetch for Host {
    fn range(
        &self,
        segment: &crate::artifact::BodySegment,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, crate::block_cache::ReaderError> {
        if start == 0 {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let objects = self.objects.lock().expect("objects");
        let body = objects.get(&segment.artifact_id);
        let range = usize::try_from(start).expect("start")..=usize::try_from(end).expect("end");
        body.and_then(|body| Some(body.as_bytes().get(range)?.to_vec()))
            .ok_or_else(|| absent("no such range"))
    }

    fn immediate(&self) -> bool {
        true
    }

    fn replay(
        &self,
        _run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&Value) -> Result<(), crate::block_cache::ReaderError>,
    ) -> Result<(), crate::block_cache::ReaderError> {
        let log = self.log.lock().expect("log");
        for seq in seqs {
            let at = usize::try_from(*seq).expect("seq") - 1;
            take(log.get(at).ok_or_else(|| absent("no such event"))?)?;
        }
        Ok(())
    }
}

/// The blocks `event` brings.
fn blocks_of(event: &Value) -> Vec<String> {
    let kind = event["kind"].as_str().expect("kind");
    let seq = event["seq"].as_i64().expect("seq");
    let blocks = crate::block_kinds::blocks_of("p", seq, kind, &event["payload"]);
    blocks.into_iter().map(|(_, id)| id).collect()
}

/// The places `event` takes in the window.
fn slots(event: &Value) -> usize {
    blocks_of(event).len().max(1)
}

/// The words of a row, selected or not.
fn said(row: &str) -> String {
    row.trim_start_matches("> ").trim().to_owned()
}

/// The event whose own row starts with its number.
fn numbered(row: &str) -> Option<i64> {
    let number = said(row);
    let number = number.strip_prefix('#')?.split(' ').next()?;
    number.parse().ok()
}

/// The host and the terminal the model's steps are applied to, through the App's own entry points.
struct Model {
    dir: tempfile::TempDir,
    app: App,
    host: std::sync::Arc<Host>,
    log: Vec<Value>,
    texts: Vec<Sent1>,
    remint: bool,
    /// The descriptors the window holds.
    cap: usize,
    /// The terminal, in cells.
    size: (u16, u16),
    /// The reader paged up and has not come back to the end of the pane.
    away: bool,
    read: Option<transcript::Bookmark>,
    /// The text the user selected and opened, and whether its anchor is still being read after a reconnect.
    opened: Option<usize>,
    reading: bool,
    /// The keys opened a block and did not fold it.
    open: bool,
    /// What was on the screen before the keys opened or folded a block, until the step is over (I6).
    seen: Option<Vec<Seen>>,
    /// The blocks with a row on the screen before the keys opened a block or the event loop last came round to a body
    /// that is not there, and what every text held then.
    screen: Vec<String>,
    held: Vec<(String, usize)>,
    /// The block Enter opened, until the reader does something else: `screen` has what was there before that key.
    entered: Option<String>,
    /// The last reply of 2 MiB.
    reply: Option<String>,
    /// What a step itself found wrong.
    fault: Option<String>,
}

/// A row on the screen: its block and what the first row of it says when that one is there, or the event of a row without
/// a block.
#[derive(Clone, Debug)]
enum Seen {
    Block(String, Option<String>),
    Event(i64),
}

fn blocks_in(seen: &[Seen]) -> Vec<String> {
    let blocks = seen.iter().filter_map(|seen| match seen {
        Seen::Block(id, _) => Some(id.clone()),
        Seen::Event(_) => None,
    });
    blocks.collect()
}

/// Every small text of the model has this body: no text tells one from another (I3).
const SAME: &str = "same words";
const CAP: usize = 4;
/// The largest text a submission can carry.
const BIG: usize = 1 << 20;

/// A text of [`BIG`] bytes that starts with `name`: few graphemes of many bytes, so that a debug build lays it out fast.
fn big(name: &str) -> String {
    let cluster = format!("e{}", "\u{e0100}".repeat(16));
    let rest = BIG - 8;
    let text = name.repeat(8 + rest % cluster.len()) + &cluster.repeat(rest / cluster.len());
    assert_eq!(text.len(), BIG);
    text
}
/// `2` the 202; `e` the echo live; `p` PageUp and its page; `s` the window slides past everything in it; `w` a
/// reconnect whose tail has no echo; `W` one whose tail ends with the echo; `T` the same text again; `o` select and
/// open the latest text with a block; `a` the late reply of the anchor's read; `x` the refusal after acceptance.
const STEPS: [char; 10] = ['2', 'e', 'p', 's', 'w', 'W', 'T', 'o', 'a', 'x'];
/// The second alphabet, in a window larger than its low screen: `u` PageUp to the top of what is loaded, so that a live
/// event is refused; `c` a burst of check records, two blocks each, that turns the descriptors over; `v` one task
/// moved twice, whose two rows show one block; `r` the host answers the read the App asks for.
const BROWSING: [char; 9] = ['2', 'e', 'T', 'u', 'p', 'c', 'v', 'r', 'w'];
/// The third, in the product's window: `b` a text of 1 MiB sent, accepted and echoed as the host does it, by reference;
/// `B` one whose echo has not come; `f` a flood of messages of 16 KiB, which turns the 4 MiB over; `t` a small text
/// sent, accepted and echoed.
const BYTES: [char; 5] = ['b', 'B', 'f', 't', 'w'];
/// The fourth, there too: `m` a message of 1 MiB of an agent, by reference; `O` the keys select the last block of the
/// list and Enter opens it; `U` the one before it; `z` Space folds it again. In the longer sequences only: `n` a text that
/// leaves 24 KiB of its 1 MiB, `l` one message of 16 KiB, `k` one event without a block, `P` PageUp; `V` as `U`,
/// with a frame after every key. `i` a reply of 2 MiB, an input of 1 MiB, a message of 16 KiB and one more input: the
/// first input settles below the message, its echo lies between the reply and the message; `H` the keys select the
/// last such reply and Enter opens it.
const OPENING: [char; 9] = ['O', 'U', 'z', 'b', 'm', 'f', 't', 'i', 'H'];

impl Model {
    fn new(remint: bool, cap: usize) -> Self {
        Self::sized(remint, cap, (100, 40))
    }

    fn sized(remint: bool, cap: usize, size: (u16, u16)) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
        let mut app = app(dir.path());
        app.set_transcript_capacity(cap);
        let host = std::sync::Arc::new(Host::default());
        app.set_block_fetch(host.clone());
        let mut model = Model {
            dir,
            app,
            host,
            log: Vec::new(),
            texts: Vec::new(),
            remint,
            cap,
            size,
            away: false,
            read: None,
            opened: None,
            reading: false,
            open: false,
            seen: None,
            screen: Vec::new(),
            entered: None,
            held: Vec::new(),
            reply: None,
            fault: None,
        };
        let first = model.filler();
        model.app.install_window(window(1, vec![first]));
        model.submit();
        model
    }

    /// The model of the second alphabet: a full window that is higher than the screen.
    fn browsing(remint: bool) -> Self {
        let mut model = Self::sized(remint, 16, (100, 14));
        for _ in 0..16 {
            let event = model.filler();
            model.app.event(&event);
        }
        model
    }

    /// The model of the third alphabet: the product's window, the first text sent and echoed.
    fn bytes(remint: bool) -> Self {
        let mut model = Self::new(remint, crate::block_action::MAX_CACHED_DESCRIPTORS);
        assert!(model.step('2') && model.step('e'));
        model
    }

    fn draw(&self) -> Vec<String> {
        draw(&self.app, self.size.0, self.size.1)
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
        self.record(event(seq, kind, payload))
    }

    fn record(&mut self, event: Value) -> Value {
        self.host.log.lock().expect("log").push(event.clone());
        self.log.push(event.clone());
        event
    }

    fn submit(&mut self) {
        self.submit_text(SAME.to_owned());
    }

    fn submit_text(&mut self, body: String) {
        self.leave();
        let n = self.texts.len();
        let bound = format!("C{n}");
        let exchange = submit(&mut self.app, &body, &bound);
        self.away = false;
        self.texts.push(Sent1 {
            exchange,
            command: if self.remint { format!("R{n}") } else { bound },
            body,
            seq: None,
            answered: false,
            rejected: false,
            named: false,
            waits: false,
        });
    }

    /// The host commits the echo of the oldest text it has not echoed: a long body by reference.
    fn echo(&mut self) -> Option<Value> {
        let at = self.texts.iter().position(|t| t.seq.is_none())?;
        let (command, body) = (self.texts[at].command.clone(), self.texts[at].body.clone());
        let seq = i64::try_from(self.log.len()).expect("seq") + 1;
        let mut event = echo(seq, &command, &body);
        if body.len() > 16 * 1024 {
            self.by_reference(&mut event, body);
        }
        self.texts[at].seq = Some(seq);
        Some(self.record(event))
    }

    /// The host stores `body` and `event` names it.
    fn by_reference(&self, event: &mut Value, body: String) {
        let sha = digest(&body);
        let id = format!("a-{sha}");
        let payload = event["payload"].as_object_mut().expect("payload");
        payload.remove("text");
        payload.insert("sha256".into(), json!(sha));
        payload.insert("refs".into(), json!([{"artifact_id":id,"sha256":sha,"bytes":body.len(),
            "mime":"text/plain; charset=utf-8","kind":"public_segment","text_kind":"text","name":"public text"}]));
        self.host.objects.lock().expect("objects").insert(id, body);
    }

    /// An agent's message of `body`, by reference.
    fn message(&mut self, body: String) -> Value {
        let seq = i64::try_from(self.log.len()).expect("seq") + 1;
        let mut event = event(
            seq,
            "public.message",
            json!({"speaker":"assistant","role":"cto","block_id":format!("m{seq}"),"stream":"text",
                "first_offset":0,"complete":true}),
        );
        self.by_reference(&mut event, body);
        self.record(event)
    }

    /// An agent's reply of 2 MiB, in two parts of 1 MiB by reference. Its block.
    fn reply(&mut self) -> String {
        let id = format!("r{}", self.log.len());
        for part in 0..2 {
            let seq = i64::try_from(self.log.len()).expect("seq") + 1;
            let payload = json!({"speaker":"assistant","role":"cto","block_id":id,"stream":"text",
                "first_offset":part * BIG,"complete":part == 1});
            let mut event = event(seq, "public.message", payload);
            self.by_reference(&mut event, big("r"));
            let event = self.record(event);
            self.live(&event);
        }
        self.reply = Some(id.clone());
        id
    }

    /// The record of one check: one block.
    fn check(&mut self) -> Value {
        let id = format!("V{}", self.log.len());
        self.commit(
            "evidence.recorded",
            json!({"evidence_id":id,"check_id":"unit","candidate_id":"K","kind":"check","outcome":"PASS"}),
        )
    }

    /// The Focus shows the block `id`.
    fn focus(&mut self, id: &str) {
        let page = json!({"watermark":13,"next_cursor":null,"items":[
            {"seq":11,"event_id":"E11","kind":"public.message","level":"agent","role":"developer","role_epoch":1,
             "session_id":"S1","attempt_id":"A1","run_id":"R","block_id":id,"summary":"text","refs":[]}]});
        let page: hoh_core::persistence::TimelinePage = serde_json::from_value(page).expect("page");
        let view = crate::focus::fold_focus_pages(&[page], Some("A1")).expect("view");
        assert_eq!(view.blocks.len(), 1);
        let query = crate::focus::FocusQuery::for_attempt("R", "developer", 1, "A1", None);
        self.app.focus_view = Some((query, Ok(view)));
    }

    /// A message of 16 KiB in its event.
    fn flood(&mut self) -> Value {
        let text = "p".repeat(16 * 1024);
        let (id, sha) = (format!("m{}", self.log.len() + 1), digest(&text));
        self.commit(
            "public.message",
            json!({"text":text,"speaker":"assistant","role":"cto","block_id":id,
                "stream":"text","first_offset":0,"complete":true,"sha256":sha}),
        )
    }

    /// The App is given `event` live and the event loop goes round once.
    fn live(&mut self, event: &Value) {
        self.app.event(event);
        let seen = self.loads().then(|| self.seen());
        let rows = |model: &Self| (window_of(model), model.app.messages.len());
        let before = rows(self);
        self.app.poll_blocks();
        if rows(self) != before {
            self.stands(&seen.unwrap_or_default());
        }
    }

    /// The next polls may read the body of the open block: it is not there.
    fn loads(&self) -> bool {
        let id = self.app.blocks.anchored().filter(|_| self.open);
        id.is_some_and(|id| self.app.blocks.loaded_body(&id).is_none())
    }

    /// What has a row on the screen now.
    fn seen(&self) -> Vec<Seen> {
        let shown = self.draw();
        let frame = self.app.frame_body.borrow();
        let reveal = &frame.reveal;
        let top = (frame.doc_len - reveal.from_end).saturating_sub(reveal.room);
        let whole = |id: &str| {
            reveal
                .owners
                .bounds(id)
                .is_some_and(|(first, _)| first >= top)
        };
        let mut seen = Vec::<Seen>::new();
        for (y, row) in shown.iter().enumerate() {
            let hit = frame.hits.iter().find(|(at, _)| usize::from(at.y) == y);
            if let Some((_, id)) = hit {
                let known = |seen: &Seen| matches!(seen, Seen::Block(known, _) if known == id);
                if !seen.iter().any(known) {
                    seen.push(Seen::Block(
                        id.clone(),
                        Some(said(row)).filter(|row| whole(id) && !row.is_empty()),
                    ));
                }
            } else if let Some(seq) = numbered(row) {
                seen.push(Seen::Event(seq));
            }
        }
        seen
    }

    /// I6: what was on the screen before a block was opened, folded or read is there after it, or the layout pushed it
    /// off: then it is a known block of the list with its text, or an event of the window.
    fn stands(&mut self, seen: &[Seen]) {
        for seen in seen {
            let (id, row) = match seen {
                Seen::Block(id, row) => (id, row),
                Seen::Event(seq) => {
                    let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
                    if !seqs.contains_key(seq) {
                        self.fault = Some(format!("I6 #{seq} was on the screen and left"));
                    }
                    continue;
                }
            };
            if !self.app.blocks.knows(id) || !self.app.block_view_ids().contains(id) {
                self.fault = Some(format!("I6 {id} was on the screen and is no block now"));
                continue;
            }
            let told = |model: &Self| {
                let shown = model.draw();
                let rows = owned(&model.app, &shown, id);
                let same = |now: &String| row.as_ref().is_none_or(|row| said(now) == *row);
                rows.iter().any(same)
            };
            if told(self) {
                continue;
            }
            let place = (self.app.body_scroll, self.app.scroll_doc);
            self.app.reveal_block(id);
            // Beside a text of 1 MiB the opened block moves with the reader's place: its rows are in the document.
            let there = self.app.frame_body.borrow().reveal.owners.bounds(id);
            if !told(self) && there.is_none() {
                self.fault = Some(format!(
                    "I6 {id} was on the screen and lost its text {row:?}"
                ));
            }
            (self.app.body_scroll, self.app.scroll_doc) = place;
            self.draw();
        }
    }

    /// What is on the screen and what the texts hold, before a key changes it (T07S5B-R-521). While the block opened by
    /// that key waits and the reader stays, what was there then counts beside what is there now (T07S5B-R-541).
    fn look(&mut self) {
        let seen = self.seen();
        if self.entered.is_none() || self.entered != self.app.blocks.anchored() {
            self.entered = None;
            self.screen.clear();
        }
        self.screen.extend(blocks_in(&seen));
        let held = self.app.exchanges.iter();
        self.held = held.map(|e| (e.id.clone(), e.held())).collect();
        self.seen = Some(seen);
    }

    /// Enter on the selected block.
    fn enter(&mut self) {
        self.entered = None;
        self.look();
        self.app.key(key(KeyCode::Enter));
        self.entered = self.app.blocks.anchored();
        self.open = true;
        self.away = self.app.body_scroll > 0;
    }

    /// A key that may move the pane: when it did, what was on the screen at Enter counts no more.
    fn moves(&mut self, code: KeyCode) {
        let place = self.app.body_scroll;
        self.app.key(key(code));
        if self.app.body_scroll != place {
            self.entered = None;
        }
    }

    /// The event loop goes round until nothing changes any more.
    fn rest(&mut self) {
        if self.loads() {
            if self.seen.is_none() {
                self.look();
            }
            // The rows the opened block has already, before anything is read for it.
            let now = blocks_in(&self.seen());
            self.screen.extend(now);
        }
        let seen = self.seen.take();
        self.polls();
        self.stands(&seen.unwrap_or_default());
    }

    fn polls(&mut self) {
        let mut still = 0;
        for _ in 0..200 {
            still = if self.app.poll_blocks() { 0 } else { still + 1 };
            if still == 3 {
                return;
            }
        }
        self.fault = Some("I5 the reads of a block do not end".to_owned());
    }

    /// The keys go back to the editor: at the end of the pane when they left it there.
    fn leave(&mut self) {
        if self.app.stack.last() == Some(&Layer::Body) {
            self.moves(KeyCode::Tab);
            self.away = self.app.body_scroll > 0;
        }
    }

    /// The App is given `events`: the input log names every text whose echo is among them.
    fn given(&mut self, events: &[Value]) {
        for text in &mut self.texts {
            text.named |= events
                .iter()
                .any(|e| text.seq.is_some() && e["seq"].as_i64() == text.seq);
        }
    }

    fn reconnect(&mut self, tail: usize) {
        let from = self.log.len().saturating_sub(tail);
        let events = self.log[from..].to_vec();
        self.given(&events);
        let app = &mut self.app;
        app.set_connection(Some("host answered 403"));
        app.reset_blocks();
        self.entered = None;
        app.set_connection(None);
        let h = i64::try_from(self.log.len()).expect("seq");
        let mut window = window(h, events);
        window.older = from > 0;
        app.install_window(window);
        for text in &mut self.texts {
            text.waits = false;
        }
        app.anchor_back(&Default::default());
        self.read = app.take_anchor();
        self.reading = self.read.is_some();
    }

    /// The host answers `query`.
    fn answer(&mut self, query: &transcript::HistoryRead) {
        let past = |e: &&Value| {
            let seq = e["seq"].as_i64().expect("seq");
            seq <= query.h && seq > query.boundary
        };
        let before = |e: &&Value| e["seq"].as_i64().expect("seq") < query.boundary;
        let all: Vec<_> = if query.older {
            self.log.iter().rev().filter(before).cloned().collect()
        } else {
            self.log.iter().filter(past).cloned().collect()
        };
        let more = all.len() > query.limit;
        let items: Vec<_> = all.into_iter().take(query.limit).collect();
        let doc = json!({"items":items,"watermark":query.h,"next_cursor":more.then_some("more")});
        let must = if query.older { self.fits(&items) } else { 0 };
        self.app.install_history(doc, query);
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        let resident = |e: &Value| e["seq"].as_i64().is_some_and(|seq| seqs.contains_key(&seq));
        if let Some(event) = items[..must].iter().find(|e| !resident(e)) {
            let (seq, kind) = (&event["seq"], &event["kind"]);
            self.fault = Some(format!(
                "C {must} of {} events had room for {query:?}, and #{seq} {kind} is not in the window",
                items.len()
            ));
        }
        // The far part of a page that the window has no place for is not read: the next step asks for it again. What was
        // taken beyond the part that had to be is the App's from now on.
        let taken = items
            .iter()
            .rposition(resident)
            .map_or(must, |at| must.max(at + 1));
        self.given(&items[..taken]);
    }

    /// How many of the nearest `items` of an older page the window must take (T07S5B-R-452), known before they are
    /// installed: from the log, the screen, the places and bytes that are free and those that are farther from the
    /// screen than the page. What is on the screen, what is between it and the page, and a block that is kept give none.
    fn fits(&self, items: &[Value]) -> usize {
        let Some((near, far)) = items.first().zip(items.last()) else {
            return 0;
        };
        let seq = |event: &Value| event["seq"].as_i64().expect("seq");
        let (hi, lo) = (seq(near), seq(far));
        // An event's text is in its row, in its view and, while it comes in, in its block.
        let bytes = |event: &Value| {
            let text = event["payload"]["text"].as_str().map_or(0, str::len);
            3 * text + 1024
        };
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        let resident: Vec<_> = self
            .log
            .iter()
            .filter(|e| seqs.contains_key(&seq(e)))
            .collect();
        let shown = self.draw();
        let numbers: Vec<_> = shown.iter().filter_map(|row| numbered(row)).collect();
        // The latest text is drawn from its exchange, so its echo has no row.
        let latest = self.latest().map(|at| block(&self.texts[at].command));
        let seen = |event: &Value| {
            let ids = blocks_of(event);
            let mut ids = ids.iter().filter(|id| Some(*id) != latest.as_ref());
            let rows = ids.any(|id| !owned(&self.app, &shown, id).is_empty());
            rows || numbers.contains(&seq(event))
        };
        let user = |event: &Value| event["payload"]["speaker"] == "user";
        // The text at the bottom and one that waits for its 202 are kept without their events.
        let newest = self.texts.last().filter(|text| !text.answered);
        let newest = newest
            .into_iter()
            .chain(self.latest().map(|at| &self.texts[at]));
        let held: Vec<_> = newest.map(|text| block(&text.command)).collect();
        let on: Vec<_> = resident.iter().filter(|event| seen(event)).collect();
        // A text can have its row far from its echo: its place among the events is taken as the worse of the two.
        let first = on.iter().filter(|e| !user(e)).map(|e| seq(e)).min();
        let last = on.iter().map(|e| seq(e)).max();
        let last = last.filter(|_| self.app.body_scroll > 0);
        let kept = |event: &Value| {
            let ids = blocks_of(event);
            let selected = self.app.blocks.anchored();
            ids.iter()
                .any(|id| held.contains(id) || selected.as_ref() == Some(id))
        };
        let leaving: Vec<_> = match first.zip(last) {
            Some((first, last)) => {
                let between = |e: &&&Value| hi < seq(e) && seq(e) < first;
                let between = resident.iter().filter(between).count();
                let newer = resident.iter().rev().take_while(|e| seq(e) > last);
                let newer: Vec<_> = newer.collect();
                let farther = newer.len().saturating_sub(between);
                let older = resident.iter().filter(|e| seq(e) < lo.min(first));
                newer.into_iter().take(farther).chain(older).collect()
            }
            None => Vec::new(),
        };
        let given: usize = leaving
            .iter()
            .map(|e| slots(e) - usize::from(kept(e)))
            .sum();
        let places = self.cap.saturating_sub(self.places()) + given;
        // The texts that are held: a settled one whose rows left is no more (T07S5B-R-501).
        let texts = self.app.exchanges.iter();
        let texts: usize = texts.map(|e| 1024 + e.held()).sum();
        let held: usize = resident.iter().map(|e| bytes(e)).sum();
        let gone: usize = leaving.iter().map(|e| bytes(e)).sum();
        let room = (crate::block_action::MAX_CACHED_BODY_BYTES + gone).saturating_sub(held + texts);
        let taken = items.iter().scan((0, 0), |taken, event| {
            taken.0 += slots(event);
            taken.1 += bytes(event);
            Some(*taken)
        });
        taken
            .take_while(|(p, b)| *p <= places && *b <= room)
            .count()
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
                // A 202 of a text that an event accepted already brings nobody back to the end.
                self.away &= self.accepted(last);
                answered(&mut self.app, &id, &command);
            }
            'e' => {
                let Some(event) = self.echo() else {
                    return false;
                };
                let accepted = self.latest();
                self.live(&event);
                self.given(&[event]);
                self.away &= self.latest() == accepted;
            }
            'p' => {
                let mut query = None;
                for _ in 0..4 {
                    self.draw();
                    self.moves(KeyCode::PageUp);
                    self.away = true;
                    query = self.app.history_query();
                    if query.is_some() {
                        break;
                    }
                }
                let Some(query) = query.filter(|q| q.older) else {
                    return false;
                };
                self.answer(&query);
            }
            'u' => {
                self.draw();
                if self.away || self.app.frame_body.borrow().scroll_max == 0 {
                    return false;
                }
                self.away = true;
                for _ in 0..4 * self.cap {
                    self.moves(KeyCode::PageUp);
                    self.draw();
                    if self.app.body_scroll >= self.app.frame_body.borrow().scroll_max {
                        break;
                    }
                }
            }
            'r' => {
                let Some(query) = self.app.history_query() else {
                    return false;
                };
                self.answer(&query);
            }
            'c' => {
                for _ in 0..=self.cap / 2 {
                    let id = format!("V{}", self.log.len());
                    let event = self.commit(
                        "evidence.recorded",
                        json!({"evidence_id":id,
                        "check_id":"unit","candidate_id":"K","kind":"check","outcome":"PASS"}),
                    );
                    self.app.event(&event);
                }
            }
            'v' => {
                for (from, to) in [("READY", "RUNNING"), ("RUNNING", "REVIEW")] {
                    let event =
                        self.commit("task.moved", json!({"task_id":"T1","from":from,"to":to}));
                    self.app.event(&event);
                }
            }
            'f' => {
                for _ in 0..100 {
                    let event = self.flood();
                    self.live(&event);
                }
            }
            'm' => {
                let event = self.message(big("m"));
                self.live(&event);
            }
            'O' | 'U' | 'V' => {
                let up = usize::from(step != 'O');
                let ids = self.app.block_view_ids();
                if self.open || ids.len() <= up {
                    return false;
                }
                self.draw();
                self.body();
                for _ in 0..ids.len() {
                    if step == 'V' && self.app.blocks.anchored().as_ref() == ids.last() {
                        break;
                    }
                    self.app.key(key(KeyCode::Down));
                    if step == 'V' {
                        self.draw();
                    }
                }
                for _ in 0..up {
                    self.app.key(key(KeyCode::Up));
                }
                self.enter();
            }
            'z' => {
                if !self.open {
                    return false;
                }
                self.body();
                self.entered = None;
                self.look();
                self.app.key(key(KeyCode::Char(' ')));
                self.leave();
                self.open = false;
            }
            'l' => {
                let event = self.flood();
                self.live(&event);
            }
            'i' => {
                if !self.accepted(last) {
                    return false;
                }
                self.leave();
                self.reply();
                return self.step('b') && self.step('l') && self.step('b');
            }
            'H' => {
                let ids = self.app.block_view_ids();
                let Some(id) = self.reply.clone().filter(|id| ids.contains(id)) else {
                    return false;
                };
                if self.open {
                    return false;
                }
                select(self, &id);
                self.enter();
            }
            'k' => {
                let event = self.filler();
                self.live(&event);
            }
            'P' => {
                self.draw();
                self.moves(KeyCode::PageUp);
                self.away = true;
            }
            'b' | 'B' | 't' | 'n' => {
                if self.accepted(last) {
                    let body = match step {
                        't' => SAME.to_owned(),
                        'n' => "q".repeat(BIG - 24 * 1024),
                        _ => big("b"),
                    };
                    self.submit_text(body);
                } else if step != 't' {
                    return false;
                }
                return self.step('2') && (step == 'B' || self.step('e'));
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
                self.leave();
                self.reconnect(2);
                self.open = false;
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
                let shown = self.draw();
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
                self.app.blocks.restore(&anchor, 0, true);
                self.opened = Some(at);
                self.reading = false;
            }
            'a' => {
                let Some(read) = self.read.take() else {
                    return false;
                };
                let at = usize::try_from(read.version).expect("seq") - 1;
                let event = self.log[at].clone();
                let page = json!({"items":[event],"next_cursor":null});
                assert!(
                    self.app
                        .anchor_read(&Default::default(), &read, Ok(page))
                        .is_none()
                );
                self.app.poll_blocks();
                self.reading = false;
                self.given(&[event]);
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
            _ => unreachable!("a step of an alphabet"),
        }
        self.rest();
        for at in 0..self.texts.len() {
            let latest = self.latest() == Some(at);
            let resident = self.resident(at);
            let text = &mut self.texts[at];
            // Settled before its echo came here: its own row shows it until the echo or a window takes the place.
            text.waits |= before == Some(at) && !latest && !text.named;
            text.waits &= !resident;
        }
        true
    }

    /// Whether the newest event is in the window.
    fn at_the_newest(&self) -> bool {
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        seqs.keys().next_back() == i64::try_from(self.log.len()).ok().as_ref()
    }

    /// Whether the rows of the window are more than a screen can show.
    fn crowded(&self) -> bool {
        let mut texts = self.log.iter().map(|event| &event["payload"]["text"]);
        self.texts.iter().any(|text| text.body.len() > 16 * 1024)
            || texts.any(|text| text.as_str().is_some_and(|text| text.len() >= 16 * 1024))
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

    /// The one judge: I1 to I4 of ADR-041 decision 45 and the end of the pane, from the input log, the screen, the
    /// hit map, the list, the keys and what is held in memory. It uses the App up.
    fn judge(mut self) -> Result<(), String> {
        self.sees()?;
        self.works()
    }

    /// The judge without the keys and copies of [`Self::works`].
    fn sees(&mut self) -> Result<(), String> {
        // Enter and an acceptance go to the end of the pane, whatever was read there; an opened block is shown in view.
        if !self.away && self.opened.is_none() && self.app.body_scroll > 0 {
            return Err("C the pane is not at its end and nobody scrolled".to_owned());
        }
        self.held()?;
        self.looks()?;
        self.opens()?;
        self.at_the_end()?;
        self.held()?;
        self.looks()?;
        self.opens()?;
        self.held()?;
        self.fault.take().map_or(Ok(()), Err)
    }

    /// The places taken in the window: by its events' blocks, and by the texts' that are known without their events.
    fn places(&self) -> usize {
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        let resident = self.log.iter().zip(1..);
        let resident = resident.filter(|(_, seq)| seqs.contains_key(seq));
        let texts = self.texts.iter().enumerate();
        let alone = texts.filter(|(at, text)| {
            !self.resident(*at) && self.app.blocks.knows(&block(&text.command))
        });
        resident.map(|(event, _)| slots(event)).sum::<usize>() + alone.count()
    }

    /// I4 and rule A, measured on the structures: every block of a resident event is known, descriptors and bytes are
    /// inside their bounds, the bytes of the user's own texts are in the account, and only the row that shows a text
    /// holds it.
    fn held(&self) -> Result<(), String> {
        use crate::block_action::{MAX_CACHED_BODY_BYTES, MAX_CACHED_DESCRIPTORS};
        let app = &self.app;
        let seqs = &app.run.as_ref().expect("run").folded.seqs;
        for event in &self.log {
            let seq = event["seq"].as_i64().expect("seq");
            if !seqs.contains_key(&seq) {
                continue;
            }
            for id in blocks_of(event) {
                if !app.blocks.knows(&id) {
                    return Err(format!(
                        "A block {id} of the resident event {seq} is unknown"
                    ));
                }
            }
        }
        let [listed, blocks, bytes] = account(app).unwrap_or([0, 0, usize::MAX]);
        let places = self.places();
        if places > self.cap || listed > MAX_CACHED_DESCRIPTORS {
            return Err(format!(
                "I4 {places} blocks with an event and without one, {listed} in the list, in a window of {}",
                self.cap
            ));
        }
        let rows: usize = app.messages.iter().map(|row| row.text.len()).sum();
        let folds: usize = seqs.values().map(|view| view.text.len()).sum();
        let users: usize = app.exchanges.iter().map(|e| e.user.len()).sum();
        let facts = app.exchanges.iter();
        let facts = facts.flat_map(|e| [&e.answer, &e.error, &e.error_title]);
        let facts: usize = facts.flatten().map(String::len).sum();
        let sent = app.submissions.iter().filter(|s| s.state != State::Pending);
        let drafts: usize = sent.map(|s| s.draft.len()).sum();
        // Counted from the structures, not from the list's ledger.
        let bodies = app.blocks.real_bytes();
        let sum = rows + folds + users + facts + drafts + bodies;
        if sum > MAX_CACHED_BODY_BYTES {
            return Err(format!(
                "I4 {sum} bytes held: rows {rows}, folds {folds}, texts {users}, results {facts}, drafts {drafts}, \
                 bodies {bodies}"
            ));
        }
        let settled = app.exchanges.iter().flat_map(|e| {
            let rows = app.messages.iter();
            rows.filter(|row| e.rows.contains(&row.id))
                .map(|row| row.text.len())
        });
        let own = users + drafts + settled.sum::<usize>();
        if blocks > self.cap || bytes < own + bodies {
            return Err(format!(
                "I4 the account says {blocks} descriptors of {} and {bytes} bytes, {own} of own texts and {bodies} of bodies held",
                self.cap
            ));
        }
        let latest = self.latest().map(|at| &self.texts[at].exchange);
        let rest = app.exchanges.iter().filter(|e| Some(&e.id) != latest);
        for user in rest.map(|e| e.user.len()).chain([drafts]) {
            if user > 4096 {
                return Err(format!(
                    "I4 {user} bytes of a text beside the row that shows it"
                ));
            }
        }
        Ok(())
    }

    /// I1 to I3 from the drawn screen, the hit map and the list.
    fn looks(&self) -> Result<(), String> {
        // Everything loaded is on this screen, except beside a text of 1 MiB or a flood: then the latest text alone is.
        let big = self.crowded();
        let height = if big { self.size.1 } else { 60 };
        let shown = draw(&self.app, 100, height);
        let screen = shown.join("\n");
        let starts = ["b", "q"].map(|c| format!("你：{}", c.repeat(8)));
        let text_row = |row: &str| {
            let row = row.trim_end().trim_start_matches("> ");
            row == format!("你：{SAME}")
                || starts.iter().any(|start| row.contains(start))
                || (row.starts_with('#') && row.ends_with(&format!("public.message {SAME}")))
                || (row.starts_with("锚点 #") && row.ends_with(SAME))
        };
        let all = shown.iter().filter(|row| text_row(row)).count();
        let ids = self.app.block_view_ids();
        let latest = self.latest();
        let (mut attributed, mut nameless) = (0, 0);
        let mut bottom = None;
        for (at, text) in self.texts.iter().enumerate() {
            let id = block(&text.command);
            let rows = owned(&self.app, &shown, &id);
            // While a long text is read from its start, the last row of the pane is its result and its first words.
            let summary = |row: &str| big && row.contains(" · ");
            let mine = rows.iter().filter(|row| text_row(row) && !summary(row));
            let mine = mine.count();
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
            if latest == Some(at) && text.named {
                bottom = Some(id.clone());
            }
            let must = latest == Some(at) || self.resident(at);
            let listed = ids.iter().filter(|known| **known == id).count();
            if text.named && must && listed != 1 {
                return Err(format!(
                    "I2 text {at} is {listed} times in {ids:?}:\n{screen}"
                ));
            }
            if big {
                continue;
            }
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
            if mine == 1 && listed != 1 {
                return Err(format!("I2 text {at} is not once in {ids:?}:\n{screen}"));
            }
            if mine == 0 && listed > 0 {
                return Err(format!(
                    "I2 text {at} is in {ids:?} and not drawn:\n{screen}"
                ));
            }
            nameless += usize::from(mine == 0 && (must && !text.named || text.waits));
        }
        if !big && all != attributed + nameless {
            return Err(format!(
                "I1 {all} rows of a text, {attributed} of a block and {nameless} without one wanted:\n{screen}"
            ));
        }
        if let Some(id) = bottom {
            let frame = self.app.frame_body.borrow();
            let last = shown.iter().rposition(|row| text_row(row));
            let last = last.ok_or_else(|| format!("I1 the latest text is not drawn:\n{screen}"))?;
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
        Ok(())
    }

    /// The bytes the host has for the block `id`: what its newest event brought or names.
    fn body_of(&self, id: &str) -> Option<String> {
        if self.reply.as_deref() == Some(id) {
            return Some(big("r").repeat(2));
        }
        let mut log = self.log.iter().rev();
        let payload = &log.find(|e| e["payload"]["block_id"] == id)?["payload"];
        let object = |id: &str| {
            let objects = self.host.objects.lock().expect("objects");
            objects.get(id).cloned()
        };
        let text = payload["text"].as_str().map(str::to_owned);
        text.or_else(|| object(payload["refs"][0]["artifact_id"].as_str()?))
    }

    /// I5: a block that is open and on the screen shows its whole body, byte for byte what the host has, or says how
    /// many bytes it needs and how many are free, and then nothing beside what the reader sees could leave. What could
    /// is known from the texts that are held and the rows on the screen before anything left for it (T07S5B-R-501).
    fn opens(&mut self) -> Result<(), String> {
        use crate::block_action::MAX_CACHED_BODY_BYTES;
        self.rest();
        let Some(id) = self.app.blocks.anchored() else {
            return Ok(());
        };
        let shown = self.draw();
        if !self.app.blocks.is_expanded(&id) || owned(&self.app, &shown, &id).is_empty() {
            return Ok(());
        }
        let Some(body) = self.body_of(&id) else {
            return Ok(());
        };
        if self.app.blocks.loaded_body(&id) == Some(body.as_str()) {
            return Ok(());
        }
        let room = blocks::Room {
            width: 100,
            rows: 12,
        };
        let told = self.app.blocks.rows(&id, room).join("\n");
        let number = |after: &str| {
            let digits = told.split(after).nth(1)?;
            digits.split(' ').next()?.parse::<usize>().ok()
        };
        let (Some(needed), Some(free)) = (number("需要 "), number("可用 ")) else {
            return Err(format!(
                "I5 {id} is open, {} bytes of {} are there and it does not say what is missing:\n{told}",
                self.app.blocks.loaded_body(&id).map_or(0, str::len),
                body.len()
            ));
        };
        if needed != body.len() || free >= needed {
            return Err(format!("I5 {id} of {} bytes says:\n{told}", body.len()));
        }
        // What is on the screen, and the latest text: of a text what is held of it, none once its row left.
        let on_screen = |id: &str| {
            !owned(&self.app, &shown, id).is_empty() || self.screen.iter().any(|on| on == id)
        };
        let texts = self.texts.iter().enumerate();
        let texts =
            texts.filter(|(at, t)| self.latest() == Some(*at) || on_screen(&block(&t.command)));
        let held = |t: &Sent1| {
            let before = self.held.iter().find(|(id, _)| *id == t.exchange);
            let exchange = self.app.exchanges.iter().find(|e| e.id == t.exchange);
            before.map_or_else(|| exchange.map_or(0, Exchange::held), |(_, bytes)| *bytes)
        };
        let mut stays: usize = texts.map(|(_, t)| held(t)).sum();
        for event in &self.log {
            if event["payload"]["block_id"].as_str().is_some_and(on_screen) {
                stays += 2 * event["payload"]["text"].as_str().map_or(0, str::len);
            }
        }
        if needed + stays + 80_000 <= MAX_CACHED_BODY_BYTES {
            return Err(format!(
                "I5 {id} has no room for {needed} bytes and only {stays} must stay:\n{told}"
            ));
        }
        Ok(())
    }

    /// Rule C: the end of the pane shows the newest events without a hole. What is missing there is being read, each
    /// answer brings it nearer, and the reads end. A reader who paged up comes back by PageDown first.
    fn at_the_end(&mut self) -> Result<(), String> {
        self.leave();
        self.draw();
        let mut left = 8 * self.log.len() + 8;
        let mut paged = false;
        loop {
            // A step of the reader first, then what the end of the pane asks for.
            let query = self.app.history_query();
            if let Some(query) = query.or_else(|| self.app.history_query()) {
                self.answer(&query);
                self.draw();
                paged = false;
            } else if (self.away || self.app.body_scroll > 0)
                && !(paged && self.app.body_scroll == 0)
            {
                self.moves(KeyCode::PageDown);
                paged = true;
                self.draw();
            } else {
                break;
            }
            left -= 1;
            if left == 0 {
                return Err("C the reads at the end do not end".to_owned());
            }
        }
        self.away = false;
        let seqs = &self.app.run.as_ref().expect("run").folded.seqs;
        let kept: Vec<i64> = seqs.keys().copied().collect();
        let newest = i64::try_from(self.log.len()).expect("seq");
        let whole = kept.windows(2).all(|pair| pair[0] + 1 == pair[1]);
        if kept.last() != Some(&newest) || !whole {
            return Err(format!(
                "C the end of the pane shows {kept:?}, the newest event is {newest}, and nothing is being read"
            ));
        }
        Ok(())
    }

    /// Every row of a text answers a click and a copy with that text's own bytes; every Up and Down goes to the next
    /// block of the list.
    fn works(&mut self) -> Result<(), String> {
        let mut ids = self.app.block_view_ids();
        let big = self.crowded();
        self.draw();
        if ids.is_empty() {
            return Ok(());
        }
        self.body();
        let must = |at: usize| self.latest() == Some(at) || self.resident(at);
        let mut texts = self.texts.iter().enumerate();
        let shown = self.app.blocks.anchored();
        let alone = shown.filter(|id| texts.any(|(at, t)| block(&t.command) == *id && !must(at)));
        // Down to the last block, wherever the selection is, then up through all of them and back.
        for _ in 0..ids.len() {
            self.app.key(key(KeyCode::Down));
        }
        // An opened text whose event left is drawn while it is selected, no longer.
        let now = self.app.block_view_ids();
        if alone.is_some() && self.app.blocks.anchored() != alone {
            ids.retain(|id| Some(id) != alone.as_ref());
        }
        if now != ids {
            return Err(format!(
                "I2 Down changes the blocks from {ids:?} to {now:?}"
            ));
        }
        let up = ids.iter().rev().map(|id| (KeyCode::Up, id));
        let down = ids.iter().map(|id| (KeyCode::Down, id));
        for (n, (code, id)) in up.chain(down).enumerate() {
            // The first of each way is where the selection stands already.
            if n % ids.len() != 0 {
                self.app.key(key(code));
            }
            let now = self.app.blocks.anchored();
            if now.as_ref() != Some(id) {
                return Err(format!(
                    "I2 {code:?} goes to {now:?}, not to {id} of {ids:?}"
                ));
            }
        }
        for at in 0..self.texts.len() {
            let id = block(&self.texts[at].command);
            let Some(place) = ids.iter().position(|known| *known == id) else {
                continue;
            };
            if big {
                // Its row is in view once the keys selected it.
                self.app.blocks.select(&ids[place]);
                self.app.reveal_block(&id);
            }
            let shown = self.draw();
            if owned(&self.app, &shown, &id).is_empty() {
                self.app.blocks.select(&id);
                self.app.reveal_block(&id);
                self.draw();
            }
            press(&mut self.app, &id);
            if self.app.blocks.anchored().as_deref() != Some(id.as_str()) {
                return Err(format!(
                    "I2 a click does not select {id}:\n{}",
                    shown.join("\n")
                ));
            }
            self.body();
            self.app.blocks.take_jobs();
            self.app.key(key(KeyCode::Char('y')));
            let jobs = self.app.blocks.take_jobs();
            let copy = jobs.iter().find_map(|job| match job {
                blocks::Job::Copy { tag, source, .. } => Some((tag, source)),
                blocks::Job::Resolve { .. } => None,
            });
            let Some((tag, source)) = copy else {
                return Err(format!("I2 no copy is made from {id}: {jobs:?}"));
            };
            let spawn = hoh_core::spawn::Direct::shared();
            let lines = blocks::run_copy(self.dir.path(), &*self.host, spawn, source);
            let file = lines
                .iter()
                .find_map(|line| line.strip_prefix("copied to file "));
            let bytes = file.map(|path| std::fs::read(path).expect("the export"));
            if bytes.as_deref() != Some(self.texts[at].body.as_bytes()) {
                return Err(format!("I2 the copy of {id} is not its text: {lines:?}"));
            }
            let tag = tag.clone();
            self.app
                .block_job_done(blocks::JobDone::Copied { tag, lines });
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
fn judged(mut model: Model, steps: &str, judge: Judge) -> Option<Result<(), String>> {
    steps
        .chars()
        .all(|step| model.step(step))
        .then(|| judge(model))
}

type Judge = fn(Model) -> Result<(), String>;

/// Every legal sequence of up to `depth` steps of `alphabet` after a submission, each judged after its last step (its
/// shorter prefixes are sequences of their own), and the `longer` ones. The shortest failing one of each kind is told.
fn explore(
    name: &str,
    alphabet: &[char],
    depth: usize,
    longer: &[(bool, &str)],
    model: impl Fn(bool) -> Model + Sync,
    judge: Judge,
) {
    let start = Instant::now();
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let (mut count, mut failures) = (0, Vec::<(String, String)>::new());
    let mut run = |level: Vec<(bool, String)>, must: bool| {
        let found = std::thread::scope(|scope| {
            let (level, model) = (&level, &model);
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    scope.spawn(move || {
                        let mine = level.iter().enumerate().skip(worker).step_by(workers);
                        mine.filter_map(|(i, (remint, steps))| {
                            let told = judged(model(*remint), steps, judge);
                            let illegal = || Err("not a legal sequence".to_owned());
                            Some((
                                i,
                                if must {
                                    told.unwrap_or_else(illegal)
                                } else {
                                    told?
                                },
                            ))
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
        let mut legal = Vec::new();
        for (i, result) in found {
            let (remint, steps) = level[i].clone();
            if let Err(why) = result {
                // A kind is the start of the sentence without its numbers.
                let head = why.lines().next().unwrap_or_default().chars();
                let kind: String = head.filter(|c| !c.is_ascii_digit()).take(36).collect();
                if must || !failures.iter().any(|(known, _)| *known == kind) {
                    let minted = if remint { " (202 under a new id)" } else { "" };
                    failures.push((kind, format!("submit, {steps}{minted}: {why}")));
                }
            }
            legal.push((remint, steps));
        }
        legal
    };
    let mut level = vec![(false, String::new()), (true, String::new())];
    for _ in 0..depth {
        let next = level.iter().flat_map(|(remint, steps)| {
            let steps = alphabet.iter().map(move |step| format!("{steps}{step}"));
            steps.map(|steps| (*remint, steps))
        });
        level = run(next.collect(), false);
    }
    let longer = longer.iter().map(|(remint, s)| (*remint, (*s).to_owned()));
    run(longer.collect(), true);
    eprintln!(
        "{name}: {count} sequences, all of up to {depth} steps, in {:?}",
        start.elapsed()
    );
    let told: Vec<_> = failures.into_iter().map(|(_, why)| why).collect();
    assert!(told.is_empty(), "{}", told.join("\n\n"));
}

/// ADR-041 decision 45, five steps deep in a window of four, and longer ones, the second of a pair under a new id of
/// the 202.
/// `eTwps2` failed once: the second text's block was forgotten between the settling of the first and its own place at
/// the bottom. So did `2wTexp`: PageDown asked again and again for an event that found no place beside the hidden echo of
/// the latest text.
#[test]
fn s5b_r250_r251_r252_one_owner_draws_a_users_text_after_every_sequence() {
    let longer = [
        (false, "eTwps2"),
        (true, "2eTwps2"),
        (false, "2wTexp"),
        (false, "esToWa"),
    ];
    let model = |remint| Model::new(remint, CAP);
    explore("own texts", &STEPS, 5, &longer, model, Model::judge);
}

/// `eoT2wap`: the settled text is open, a reconnect brings its anchor's view and a page its row beside it (R-252).
/// `eoT2wwp`, `eoT2wwpa`: a second reconnect comes before the anchor is read; it is asked again and still restored.
#[test]
fn s5b_r252_an_open_text_survives_reconnects() {
    let longer = [
        (false, "eoT2wap"),
        (true, "2eoT2wap"),
        (false, "eoT2wwp"),
        (true, "2eoT2wwp"),
        (false, "eoT2wwpa"),
        (true, "2eoT2wwpa"),
    ];
    let model = |remint| Model::new(remint, 2 * CAP);
    explore("open texts", &[], 0, &longer, model, Model::judge);
}

/// R-351, R-352: a window that is higher than the screen, read back while events come that bring one block, two, or the
/// newer version of one that is there.
#[test]
fn s5b_r351_r352_the_end_of_the_pane_and_the_descriptors_after_every_sequence() {
    let longer = [
        (false, "2eTue2"),
        (true, "2eTue2r"),
        (true, "2eTuce2"),
        (false, "2eT2evpc"),
        (false, "2eucvT2ec"),
        (false, "2wcvup"),
        (true, "2wvcpp"),
    ];
    let model = Model::browsing;
    explore("browsing", &BROWSING, 4, &longer, model, Model::judge);
}

/// R-350: texts of 1 MiB beside a window full of long messages.
#[test]
fn s5b_r350_every_text_in_memory_is_in_the_account_after_every_sequence() {
    let longer = [
        (false, "bfbfbft"),
        (true, "BBBBB"),
        (false, "BBBBBfb"),
        (true, "bbbbbf"),
        // R-501: 5 MiB were sent and none of it is held after the reconnect: an old page has room.
        (false, "bbbbbtwp"),
        (true, "bbbbbtwp"),
    ];
    explore("bytes", &BYTES, 2, &longer, Model::bytes, Model::judge);
}

/// R-400: a block the user opens shows its whole body or says that nothing may leave for it, whatever fills the 4 MiB.
/// `bOzbbO`: three texts of 1 MiB, the first opened and folded, the third opened. `ffmU`, `ffmUf`: event rows alone fill
/// the bound, and a message at their end is opened; `bfO`: the latest text is, whose event left. R-450: `ftmV`: a settled
/// text is on the screen, its echo the oldest event, and a message is opened; `ftkmV`: events come after its row; `bftV`: it
/// is opened itself. R-451: `bbbntOl`: an event takes the body of an open inline text, `bbbOf` one by reference.
#[test]
fn s5b_r400_an_opened_block_shows_its_whole_body_after_every_sequence() {
    explore("opening", &OPENING, 2, &[], Model::bytes, opened);
}

/// The longer ones of the same model.
#[test]
fn s5b_r400_an_opened_block_shows_its_whole_body_after_longer_sequences() {
    let longer = [
        (false, "bOzbbO"),
        (true, "bbbO"),
        (false, "bbbU"),
        (false, "ffmU"),
        (true, "bfO"),
        (true, "ffmUf"),
        (false, "bbbOf"),
        (true, "mUbbbbf"),
        (false, "bbOfzbO"),
        (false, "bbmUwO"),
    ];
    explore("opening longer", &[], 0, &longer, Model::bytes, opened);
}

#[test]
fn s5b_r450_r451_what_was_on_the_screen_stands_after_longer_sequences() {
    let longer = [
        (false, "ftmV"),
        (true, "ftkmV"),
        (false, "ftmVzOzVl"),
        (false, "ftmVfftb"),
        (true, "ftmVwkO"),
        (false, "bftV"),
        (false, "bftVl"),
        (false, "ftlPV"),
        (false, "bmV"),
        (false, "bbbntOl"),
        (true, "bbbntOllkk"),
    ];
    explore("standing", &[], 0, &longer, Model::bytes, opened);
}

/// R-500: the echo of an input of 1 MiB lies between two visible events, its text is off the screen.
#[test]
fn s5b_r500_what_nobody_sees_between_visible_events_leaves_in_longer_sequences() {
    let longer = [
        (true, "iHz"),
        (false, "iHzO"),
        (false, "iHzH"),
        (true, "biH"),
        (false, "iiH"),
        (false, "iHl"),
        (true, "iHzfw"),
        (false, "iHwO"),
        (false, "ftiH"),
    ];
    explore("between", &[], 0, &longer, Model::bytes, opened);
}

/// R-520: the lines of the opened block push the first row off the screen before anything is painted; that row was there
/// when Enter was pressed. `miOzH`: a message, `iOzH` and `iVzH`: an event without a block.
#[test]
fn s5b_r520_what_was_on_the_screen_at_enter_stands_after_longer_sequences() {
    let longer = [
        (false, "miOzH"),
        (false, "iOzH"),
        (false, "iVzH"),
        (false, "miVzH"),
        (false, "miOzHl"),
        (true, "miOzHzO"),
        (false, "miOzHfz"),
        (false, "tiOzH"),
        (true, "kiOzH"),
        (false, "miOzHP"),
    ];
    explore("at enter", &[], 0, &longer, Model::bytes, opened);
}

/// The judge of the opening model: what the keys do to a block is its own steps' matter.
fn opened(mut model: Model) -> Result<(), String> {
    model.sees()
}

/// The first and the last event of the window, and how many there are.
fn window_of(model: &Model) -> (i64, i64, usize) {
    let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
    let ends = seqs.keys().next().zip(seqs.keys().next_back());
    let (first, last) = ends.expect("events");
    (*first, *last, seqs.len())
}

/// The keys select the block `id`; the body keeps them.
fn select(model: &mut Model, id: &str) {
    model.draw();
    model.body();
    let all = model.app.block_view_ids().len() + 1;
    for step in 0..2 * all {
        if model.app.blocks.anchored().as_deref() == Some(id) {
            break;
        }
        let code = if step < all {
            KeyCode::Up
        } else {
            KeyCode::Down
        };
        model.app.key(key(code));
    }
    assert_eq!(model.app.blocks.anchored().as_deref(), Some(id));
}

/// The keys select the block `id` and Enter opens it.
fn open(model: &mut Model, id: &str) {
    select(model, id);
    if !model.app.blocks.is_expanded(id) {
        model.app.key(key(KeyCode::Enter));
    }
    model.away = model.app.body_scroll > 0;
}

/// R-400: event rows alone fill the 4 MiB. At the end of the pane the oldest leave for an opened block, no more than it
/// needs; while older rows are read the farthest from them do, on both sides. What the reader sees stays, and what left
/// is not read again until the reader goes there.
#[test]
fn s5b_r400_event_rows_give_way_to_an_opened_block() {
    use crate::block_action::MAX_CACHED_BODY_BYTES;
    for browsing in [false, true] {
        let mut model = Model::bytes(false);
        model.step('f');
        let old = model.message("o".repeat(BIG));
        model.live(&old);
        model.step('f');
        let new = model.message("n".repeat(BIG));
        model.live(&new);
        let (first, last, count) = window_of(&model);
        assert!(
            model.app.external() + 40_000 > MAX_CACHED_BODY_BYTES,
            "full"
        );
        let event = if browsing { &old } else { &new };
        let id = event["payload"]["block_id"]
            .as_str()
            .expect("id")
            .to_owned();
        let seq = event["seq"].as_i64().expect("seq");
        open(&mut model, &id);
        assert_eq!(model.app.body_scroll > 0, browsing);
        let seen = model.app.reading_bounds().expect("a reader");
        model.rest();
        assert_eq!(
            model.app.blocks.loaded_body(&id).map(str::len),
            Some(BIG),
            "browsing: {browsing}"
        );
        let (from, to, left) = window_of(&model);
        let gone = count - left;
        assert!((20..=33).contains(&gone), "{gone} events of 33 KiB left");
        assert!(from <= seen.0 && seen.1 <= to, "{seen:?} in {from}..={to}");
        assert!((from..=to).contains(&seq));
        if browsing {
            assert!(
                from == first && to < last,
                "the newest are farther: {from}..={to}"
            );
        } else {
            assert_eq!(to, last);
            assert_eq!(left as i64, to - from + 1, "without a hole");
        }
        assert!(model.app.history_query().is_none(), "nothing is read again");
        model.rest();
        assert_eq!(
            window_of(&model),
            (from, to, left),
            "and nothing more leaves"
        );
        model.sees().expect("the end of the pane");
    }
}

/// R-400: when what the reader sees and the latest text leave no room, the block says how much it needs and how much is
/// free, nothing leaves for it, and it is read by itself once there is room.
#[test]
fn s5b_r400_a_block_without_room_says_so_and_is_read_when_room_comes() {
    let mut model = Model::bytes(false);
    model.step('b');
    for _ in 0..3 {
        let event = model.flood();
        model.live(&event);
    }
    let body = "x".repeat(3 * BIG);
    let event = model.message(body.clone());
    model.live(&event);
    let event = model.flood();
    model.live(&event);
    let id = &format!("m{}", model.log.len() - 1);
    let before = window_of(&model);
    open(&mut model, id);
    model.rest();
    let shown = model.draw().join("\n");
    assert!(
        shown.contains("没有空间读取正文：需要 3145728 字节"),
        "{shown}"
    );
    assert!(!shown.contains("读取槽位"), "{shown}");
    assert_eq!(
        window_of(&model),
        before,
        "a plan that does not get there takes nothing"
    );
    // The latest text stays in fullscreen too.
    model.app.key(key(KeyCode::Char('f')));
    model.rest();
    let shown = model.draw().join("\n");
    assert!(
        shown.contains("没有空间读取正文：需要 3145728 字节"),
        "{shown}"
    );
    assert_eq!(window_of(&model), before);
    model.app.key(key(KeyCode::Esc));
    model.leave();
    // The next text takes the place of the latest one, which can leave with its event.
    model.submit();
    model.step('2');
    model.step('e');
    model.rest();
    open(&mut model, id);
    model.app.key(key(KeyCode::Char('f')));
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(id), Some(body.as_str()));
    model.app.key(key(KeyCode::Esc));
    model.away = true;
    model.sees().expect("the end of the pane");
}

/// R-400: an event on the screen beside the opened block does not leave for it. The block says so, and is read once the
/// reader looks at nothing else.
#[test]
fn s5b_r400_an_event_on_the_screen_does_not_leave_for_an_opened_block() {
    let mut model = Model::bytes(false);
    let body = "x".repeat(4 * BIG - 20_000);
    let event = model.message(body.clone());
    model.live(&event);
    let event = model.flood();
    model.live(&event);
    let id = &format!("m{}", model.log.len() - 1);
    let before = window_of(&model);
    open(&mut model, id);
    model.rest();
    let shown = model.draw();
    assert!(!owned(&model.app, &shown, &format!("m{}", model.log.len())).is_empty());
    let shown = shown.join("\n");
    assert!(
        shown.contains("没有空间读取正文：需要 4174304 字节"),
        "{shown}"
    );
    assert_eq!(window_of(&model), before, "nothing leaves");
    // In fullscreen the block is all there is to see.
    model.app.key(key(KeyCode::Char('f')));
    model.rest();
    assert_eq!(model.app.blocks.fullscreen(), Some(id.as_str()));
    assert_eq!(model.app.blocks.loaded_body(id), Some(body.as_str()));
    let (_, to, left) = window_of(&model);
    let seq = i64::try_from(model.log.len()).expect("seq") - 1;
    assert_eq!((to, left), (seq, 1), "its own event stays");
    assert!(model.app.history_query().is_none(), "nobody sees the hole");
    // Back among the rows it stays whole. The reader's own way to the end of the pane reads the event again.
    model.app.key(key(KeyCode::Esc));
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(id), Some(body.as_str()));
    assert!(
        model.app.history_query().is_none(),
        "nothing is read by itself"
    );
    model.away = true;
    model.sees().expect("the end of the pane");
    assert_eq!(window_of(&model).1, before.1);
}

/// R-400: the reader leaves the block they opened before the event loop comes round. It is read all the same when enough
/// events are older than its own. When not, nothing leaves: a hole at the end of the pane would be read again at once.
/// It is read when the reader is back at it.
#[test]
fn s5b_r400_an_opened_block_off_the_screen_leaves_no_hole_at_the_end() {
    for (newer, read) in [(60, true), (100, false)] {
        let mut model = Model::bytes(false);
        model.step('f');
        let event = model.message("o".repeat(BIG));
        model.live(&event);
        let id = event["payload"]["block_id"]
            .as_str()
            .expect("id")
            .to_owned();
        for _ in 0..newer {
            let event = model.flood();
            model.live(&event);
        }
        open(&mut model, &id);
        // Enter goes to the end of the pane.
        model.submit();
        let before = window_of(&model);
        model.rest();
        assert_eq!(model.app.blocks.anchored(), Some(id.clone()));
        assert!(model.app.blocks.is_expanded(&id));
        assert_eq!(model.app.blocks.loaded_body(&id).is_some(), read);
        let (from, to, left) = window_of(&model);
        assert_eq!(to, before.1);
        assert_eq!(left as i64, to - from + 1, "without a hole");
        assert!(read || left == before.2);
        assert!(model.app.history_query().is_none());
        model.body();
        model.app.key(key(KeyCode::Down));
        model.app.key(key(KeyCode::Up));
        model.rest();
        assert_eq!(model.app.blocks.loaded_body(&id).map(str::len), Some(BIG));
        model.away = true;
        model.sees().expect("the end of the pane");
    }
}

/// R-400: a check's observation lines, the row of a task and the window of a body above the bound need room as a body
/// does. Event rows fill the bound: they give way, instead of what came being taken back at once.
#[test]
fn s5b_r400_event_rows_give_way_to_lines_a_task_row_and_a_window() {
    let row = "r".repeat(60 * 1024);
    let mut missing = Vec::new();
    for what in ["lines", "row", "window"] {
        let mut model = Model::bytes(false);
        model.step('f');
        let event = match what {
            "lines" => {
                let observations: Vec<Value> = (0..64)
                    .map(|n| json!({"test_id":format!("{n:02}{}", "x".repeat(1022)),"status":"PASS"}))
                    .collect();
                model.commit(
                    "evidence.recorded",
                    json!({"evidence_id":"V","record_id":"V","check_id":"unit","candidate_id":"K",
                        "kind":"check","outcome":"PASS","observations":observations}),
                )
            }
            "row" => model.commit("task.moved", json!({"task_id":"T"})),
            _ => model.message("w".repeat(5 * BIG)),
        };
        let id = blocks_of(&event).pop().expect("a block");
        model.live(&event);
        for _ in 0..60 {
            let event = model.flood();
            model.live(&event);
        }
        open(&mut model, &id);
        for _ in 0..4 {
            model.rest();
            for job in model.app.blocks.take_jobs() {
                let blocks::Job::Resolve { tag, need } = job else {
                    panic!("a copy nobody asked for");
                };
                let result = blocks::resolve_with(&*model.host, &tag, &need).unwrap_or_else(|| {
                    let text = row.clone();
                    Ok((vec![blocks::Piece::Text { offset: 0, text }], Vec::new()))
                });
                let done = blocks::JobDone::Resolved { tag, result };
                model.app.blocks.done(done);
            }
        }
        let room = blocks::Room {
            width: 100,
            rows: 12,
        };
        let told = model.app.blocks.rows(&id, room).join("\n");
        let body = model.app.blocks.loaded_body(&id);
        let whole = match what {
            "lines" => told.contains("  观测 63xxx"),
            "row" => body == Some(row.as_str()),
            _ => body.is_some_and(|window| window.len() == 256 * 1024),
        };
        if !whole {
            missing.push(format!("{what}:\n{told}"));
        }
        assert!(model.app.history_query().is_none());
        assert!(model.app.blocks.take_jobs().is_empty());
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

/// R-400, rule D point 3: events stream at the bound while a block is open. Its body stays while older events can leave
/// for them; an event that has no room beside it takes its bytes, and it is read again once, when there is room.
#[test]
fn s5b_r400_a_stream_beside_an_opened_block_reads_it_again_at_most_once_an_event() {
    use std::sync::atomic::Ordering::Relaxed;
    // (the body, the texts of a round's events, the most reads of the body)
    for (len, round, most) in [
        (BIG, &[16 * 1024][..], 1),
        (3 * BIG - 30_000, &[16 * 1024, 100][..], 5),
    ] {
        let mut model = Model::bytes(false);
        model.step('b');
        let body = "y".repeat(len);
        let event = model.message(body.clone());
        let id = event["payload"]["block_id"]
            .as_str()
            .expect("id")
            .to_owned();
        model.live(&event);
        open(&mut model, &id);
        model.rest();
        assert_eq!(model.host.reads.load(Relaxed), 1);
        for _ in 0..12 * BIG / len {
            for size in round {
                let n = model.log.len() + 1;
                let event = model.commit(
                    "public.message",
                    json!({"text":"s".repeat(*size),"speaker":"assistant","role":"cto","block_id":format!("m{n}"),
                        "stream":"text","first_offset":0,"complete":true}),
                );
                model.live(&event);
            }
        }
        model.held().expect("the bounds");
        open(&mut model, &id);
        model.rest();
        let reads = model.host.reads.load(Relaxed);
        eprintln!("{len} bytes open beside {round:?}: {reads} reads");
        assert_eq!(model.app.blocks.loaded_body(&id), Some(body.as_str()));
        assert!(reads <= most, "{reads} reads");
    }
}

/// R-401: the peak is one moment's: a kept block whose event comes in counts once.
#[test]
#[cfg(debug_assertions)]
fn s5b_r401_the_peak_of_the_descriptors_is_what_was_there_at_one_time() {
    let mut model = Model::new(false, 1000);
    assert!(model.step('2'));
    let check = |model: &mut Model| {
        let event = model.check();
        model.app.event(&event);
    };
    for _ in 1..=498 {
        check(&mut model);
    }
    for _ in 0..2 {
        let event = model.filler();
        model.app.event(&event);
    }
    // Its block is known from an echo whose event left, before the event comes in again.
    assert!(model.step('e'));
    let peak = |model: &Model| {
        let sample = model.app.owner_sample([0; 4], (0, 0)).expect("a sample");
        [&sample["resident"][0], &sample["peak"][0]].map(|n| n.as_u64().expect("a number"))
    };
    let [now, high] = peak(&model);
    assert!(high <= 1000 && now <= high, "{now} now, {high} at most");
    for _ in 0..8 {
        check(&mut model);
        let [now, high] = peak(&model);
        assert!(high <= 1000 && now <= high, "{now} now, {high} at most");
    }
}

/// R-401: a kept block that the Focus shows counts by the Focus, in the plan of a reservation too: when its event leaves
/// at the bound, no more leave than without it.
#[test]
fn s5b_r401_the_plan_counts_a_kept_block_the_focus_shows_once() {
    let windows = |kept: bool| {
        let mut model = Model::new(false, 1000);
        assert!(model.step('2'));
        let mut windows = Vec::new();
        for n in 0..520 {
            let event = model.check();
            model.app.event(&event);
            if n == 5 {
                let id = blocks_of(&event).remove(0);
                model.focus(&id);
                if kept {
                    model.app.blocks.select(&id);
                    assert_eq!(model.app.blocks.anchored(), Some(id));
                }
                // One place, not two: the bound is filled to the last.
                let event = model.filler();
                model.app.event(&event);
            }
            windows.push(window_of(&model));
        }
        windows
    };
    let without = windows(false);
    assert!(without.last().expect("events").0 > 20, "the bound is full");
    assert_eq!(windows(true), without);
}

/// R-402: the reader who left the end of the pane and comes back asks again for what a failed read did not bring,
/// whatever polls came between; at rest nothing is asked.
#[test]
fn s5b_r402_coming_back_to_the_end_asks_again_after_a_failed_read() {
    for polls in [0, 2] {
        let mut model = Model::browsing(false);
        assert!(model.step('u'));
        for _ in 0..3 {
            let event = model.filler();
            model.app.event(&event);
        }
        assert!(model.step('2'), "the 202 goes to the end of the pane");
        assert!(model.app.history_query().is_some());
        model.app.tail_failed();
        for _ in 0..50 {
            assert!(model.app.history_query().is_none(), "at rest");
        }
        model.draw();
        for code in [KeyCode::Tab, KeyCode::PageUp] {
            model.app.key(key(code));
        }
        assert!(model.app.body_scroll > 0);
        for _ in 0..polls {
            let _ = model.app.history_query();
        }
        model.app.key(key(KeyCode::Esc));
        assert_eq!(model.app.body_scroll, 0);
        assert!(model.app.history_query().is_some(), "{polls} polls between");
    }
}

/// R-404 (round 3's first sequence, turned to what rule A says): beside 499 check records the first text is there whole;
/// with the 500th it has left whole. What stays is the opening a late result quotes (ADR-041 decision 45).
#[test]
fn s5b_r404_a_settled_text_leaves_whole_with_the_500th_check() {
    let mut model = Model::new(false, 1000);
    for step in "2eT2e".chars() {
        assert!(model.step(step));
    }
    let id = block("C0");
    let line = format!("你：{SAME}").len();
    for n in 1..=500 {
        let event = model.commit(
            "evidence.recorded",
            json!({"evidence_id":format!("V{n}"),"check_id":"unit",
            "candidate_id":"K","kind":"check","outcome":"PASS"}),
        );
        model.app.event(&event);
        if n < 499 {
            continue;
        }
        let there = n == 499;
        let exchange = &model.app.exchanges[0];
        let rows = model.app.messages.iter();
        let rows = rows.filter(|row| exchange.rows.contains(&row.id)).count();
        assert_eq!(model.resident(0), there, "its event, {n}");
        assert_eq!(rows > 0, there, "its rows, {n}");
        assert_eq!(model.app.blocks.knows(&id), there, "its block, {n}");
        assert_eq!(model.app.block_view_ids().contains(&id), there, "{n}");
        assert_eq!(exchange.row_bytes, if there { line } else { 0 }, "{n}");
        assert_eq!(exchange.user, format!("你：{SAME}"), "the opening, {n}");
        assert_eq!(exchange.held(), exchange.row_bytes + line, "{n}");
        model.held().expect("the bounds and the blocks");
    }
}

/// R-351 at the product's bound: plans, checks, tasks and streamed parts, more blocks than the window has room for.
#[test]
fn s5b_r351_a_resident_event_keeps_every_block_it_brought() {
    let mut model = Model::bytes(false);
    for n in 0..120 {
        let tasks: Vec<_> = (0..30)
            .map(|t| json!({"task_id":format!("P{n}-{t}"),"title":"t","state":"READY"}))
            .collect();
        let mut events = vec![("plan.imported", json!({"tasks":tasks}))];
        for c in 0..4 {
            events.push((
                "evidence.recorded",
                json!({"evidence_id":format!("V{n}-{c}"),"check_id":"unit",
                "candidate_id":"K","kind":"check","outcome":"PASS"}),
            ));
        }
        for (part, text) in ["one ", "two"].into_iter().enumerate() {
            events.push(("public.message", json!({"text":text,"speaker":"assistant","role":"cto",
                "block_id":format!("m{}", n / 2),"stream":"text","first_offset":8 * (n % 2) + 4 * part,"complete":false})));
        }
        for (kind, payload) in events {
            let event = model.commit(kind, payload);
            model.app.event(&event);
            assert!(
                model
                    .app
                    .transcript
                    .has(event["seq"].as_i64().expect("seq")),
                "{kind} is shown"
            );
        }
        if n % 10 == 9 {
            model.held().expect("the bound and the blocks");
        }
    }
    // The other end of the window leaves too: an older row of a block outlives the newer one.
    for _ in 0..3 {
        let query = (0..100).find_map(|_| {
            model.draw();
            model.app.key(key(KeyCode::PageUp));
            model.app.history_query()
        });
        model.answer(&query.expect("an older page"));
        model.held().expect("the bound and the blocks after a page");
    }
}

/// R-352 in the product's window: what came while the user read older rows is there after the next Enter, another
/// user's text too, in reads of the tail one after the other; what comes meanwhile stays.
#[test]
fn s5b_r352_the_end_of_the_pane_reads_what_the_reader_kept_out() {
    let mut model = Model::bytes(false);
    model.step('s');
    model.step('u');
    let refused = model.log.len();
    for n in 0..250 {
        let event = if n == 40 {
            let seq = i64::try_from(model.log.len()).expect("seq") + 1;
            model.record(echo(seq, "other", "from another terminal"))
        } else {
            model.filler()
        };
        model.app.event(&event);
    }
    let newest = |model: &Model| {
        let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
        *seqs.keys().next_back().expect("a tail")
    };
    assert_eq!(newest(&model), refused as i64, "the reader's window stays");
    assert!(!model.app.block_view_ids().contains(&block("other")));
    model.submit();
    let live = model.filler();
    model.app.event(&live);
    let mut reads = 0;
    while let Some(query) = model.app.history_query() {
        if query.older {
            // What PageUp asked for before the Enter.
            model.answer(&query);
            continue;
        }
        assert!(query.limit <= 100);
        // One at a time: the next is asked for when this one is there.
        model.answer(&query);
        reads += 1;
        assert!(reads <= 3, "250 events are three reads");
    }
    assert_eq!(reads, 3);
    assert!(model.app.block_view_ids().contains(&block("other")));
    assert_eq!(newest(&model), model.log.len() as i64);
    model.judge().expect("the end of the pane");
}

/// R-351, R-352: an event that brings more blocks than the window has places for is read once at the end of the pane and
/// passed; the reads end with one such event, with a second one, and with events between and after them.
#[test]
fn s5b_r352_an_event_larger_than_the_window_is_passed_once() {
    let mut model = Model::browsing(false);
    let large = |model: &mut Model| {
        let seq = model.log.len();
        let tasks: Vec<_> = (0..20)
            .map(|t| json!({"task_id":format!("L{seq}-{t}"),"title":"t","state":"READY"}))
            .collect();
        let event = model.commit("plan.imported", json!({"tasks":tasks}));
        model.app.event(&event);
    };
    let reads = |model: &mut Model| {
        let mut asked = Vec::new();
        while let Some(query) = model.app.history_query() {
            asked.push(query.boundary);
            model.answer(&query);
            assert!(asked.len() < 8, "the reads end: {asked:?}");
        }
        model.held().expect("the bound and the blocks");
        asked
    };
    let kept = |model: &Model| {
        let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
        seqs.keys().copied().collect::<Vec<_>>()
    };
    let start = model.log.len() as i64;
    large(&mut model);
    assert_eq!(reads(&mut model), [start]);
    for _ in 0..3 {
        let event = model.filler();
        model.app.event(&event);
    }
    assert!(reads(&mut model).is_empty(), "the first one is no hole");
    assert_eq!(kept(&model).len(), 16);
    large(&mut model);
    assert_eq!(reads(&mut model), [start + 4]);
    assert_eq!(kept(&model), [start + 2, start + 3, start + 4]);
    let event = model.filler();
    model.app.event(&event);
    assert!(reads(&mut model).is_empty());
    assert_eq!(kept(&model), [start + 2, start + 3, start + 4, start + 6]);
}

/// R-352: a read of the tail that failed is said, waits a moment and is asked again once a newer
/// event came.
#[test]
fn s5b_r352_a_failed_read_of_the_tail_is_said_and_asked_again() -> crate::tui::t10tx_tests::R {
    use crate::tui::pages;
    use crate::tui::t10tx_tests::{Peer, reply};
    let peer = Peer::found_again()?;
    let mut model = Model::browsing(false);
    assert!(model.step('u'));
    for _ in 0..3 {
        let event = model.filler();
        model.app.event(&event);
    }
    assert!(model.step('2'), "the 202 goes to the end of the pane");
    pages::poll(&mut model.app, &peer.conn);
    let tail_read = |peer: &Peer| loop {
        let (socket, path) = peer.accept()?;
        if path.contains("order=asc&after_seq=") {
            return crate::tui::t10tx_tests::R::Ok((socket, path));
        }
    };
    let (mut socket, _) = tail_read(&peer)?;
    reply(&mut socket, 503, json!({"code":"DB_BUSY"}))?;
    let start = Instant::now();
    while !pages::poll(&mut model.app, &peer.conn) {
        assert!(start.elapsed().as_secs() < 6);
    }
    let mut rows = model.app.messages.iter();
    assert!(rows.any(|row| row.text.contains("暂不可用")));
    let failed = Instant::now();
    let event = model.filler();
    model.app.event(&event);
    let asks = model.app.history_query().is_some();
    assert!(failed.elapsed().as_millis() > 900 || !asks, "it waits");
    while failed.elapsed().as_millis() < 1100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    pages::poll(&mut model.app, &peer.conn);
    let (mut socket, again) = tail_read(&peer)?;
    let after = again.split("after_seq=").nth(1).expect("the boundary");
    let after: usize = after.split('&').next().expect("a number").parse()?;
    let items = &model.log[after..];
    reply(
        &mut socket,
        200,
        json!({"items":items,"next_cursor":null,"watermark":model.log.len()}),
    )?;
    while !model.at_the_newest() {
        pages::poll(&mut model.app, &peer.conn);
        assert!(start.elapsed().as_secs() < 12);
    }
    model.judge().map_err(Into::into)
}

/// R-354: a submission withdrawn before its POST keeps no block of the echoes that came after its Enter.
#[test]
fn s5b_r354_a_withdrawn_submission_keeps_no_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app(dir.path());
    app.paste("@claude which one");
    app.key(key(KeyCode::Enter));
    let (id, _) = app
        .take_held_requests()
        .into_iter()
        .next()
        .expect("the target");
    app.target(&id, "claude", "which one", "@claude which one", false);
    assert_eq!(app.stack.last(), Some(&Layer::Target));
    app.event(&echo(11, "other", "from another terminal"));
    app.evict_transcript_seq(11);
    assert!(app.blocks.knows(&block("other")), "its 202 could name it");
    app.key(key(KeyCode::Esc));
    assert!(
        !app.blocks.knows(&block("other")),
        "nothing can name it now"
    );
    assert_eq!(app.editor.text(), "@claude which one");
}

/// What every open leaves: the texts `on` have their row, their block and their bytes, wherever their events are.
fn stands_whole(model: &mut Model, on: &[usize]) {
    let shown = model.draw();
    for at in on {
        let (id, body) = (block(&model.texts[*at].command), &model.texts[*at].body);
        assert!(!owned(&model.app, &shown, &id).is_empty(), "{id} is shown");
        assert!(model.app.blocks.knows(&id), "{id} is a block");
        assert!(model.app.block_view_ids().contains(&id), "{id} in the list");
        let exchange = &model.app.exchanges[*at];
        let mut rows = model.app.messages.iter();
        let row = rows.find(|row| row.id == exchange.rows.start);
        assert_eq!(row.expect("its row").text, format!("你：{body}"));
    }
}

/// R-450, the reviewer's sequence A: a settled text is at the bottom of the screen, long after its echo. Only the
/// opened reply is polled between the two looks. The text keeps its row and its block, open and folded; its echo has no
/// row and is the oldest event: it may leave, and the text stands without it (the sequence as the reviewer had it asked
/// for the echo as well; the rule of R-450 does not).
#[test]
fn s5b_r450_a_settled_text_on_the_screen_stands_when_a_block_is_opened() {
    let mut model = Model::bytes(false);
    assert!(model.step('f') && model.step('t'));
    let event = model.message("A".repeat(BIG));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    open(&mut model, &id);
    stands_whole(&mut model, &[0]);
    assert!(model.resident(0));
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(&id).map(str::len), Some(BIG));
    stands_whole(&mut model, &[0]);
    let (from, to, left) = window_of(&model);
    assert_eq!((to, left as i64), (104, to - from + 1), "without a hole");
    assert!(model.app.history_query().is_none(), "nothing is read again");
    model.app.key(key(KeyCode::Char(' ')));
    model.rest();
    stands_whole(&mut model, &[0]);
    // It can be selected, opened, and copied with its own bytes.
    open(&mut model, &block("C0"));
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(&block("C0")), Some(SAME));
    model.app.key(key(KeyCode::Char(' ')));
    model.leave();
    // The next events take their room from the oldest: the text leaves in its place, whole.
    let mut steps = 0;
    while !model.app.exchanges[0].rows.is_empty() {
        stands_whole_or_above(&mut model);
        assert!(model.step('l'));
        steps += 1;
        assert!(steps < 200, "it leaves");
    }
    let (from, ..) = window_of(&model);
    assert!(from >= 103, "what is older than its row left first: {from}");
    // Selected, the block is kept; its text is drawn until another is.
    assert!(model.app.blocks.anchored() == Some(block("C0")));
    model.judge().expect("the end of the pane");
}

/// Its row and its block are there, on the screen or above it.
fn stands_whole_or_above(model: &mut Model) {
    let exchange = &model.app.exchanges[0];
    assert!(!exchange.rows.is_empty());
    assert!(model.app.block_view_ids().contains(&block("C0")));
    model.held().expect("the bounds");
}

/// R-450: what is on the screen is a set of rows. A settled text above newer events has the oldest echo of all: the
/// events between do not stay for it, and the opened block gets its room.
#[test]
fn s5b_r450_events_nobody_sees_leave_beside_a_settled_text_on_the_screen() {
    for own in [false, true] {
        let mut model = Model::bytes(false);
        if own {
            // The settled text is opened itself: its echo is older than everything that could leave.
            assert!(model.step('b'));
            for _ in 0..70 {
                assert!(model.step('l'));
            }
        } else {
            assert!(model.step('f'));
        }
        assert!(model.step('t'));
        for _ in 0..3 {
            assert!(model.step('k'));
        }
        let at = usize::from(own);
        let mut id = block(&model.texts[at].command);
        if !own {
            let event = model.message("A".repeat(BIG));
            event["payload"]["block_id"]
                .as_str()
                .expect("id")
                .clone_into(&mut id);
            model.live(&event);
        }
        let before = window_of(&model);
        open(&mut model, &id);
        stands_whole(&mut model, &[at]);
        model.rest();
        let told = model.draw().join("\n");
        assert_eq!(
            model.app.blocks.loaded_body(&id).map(str::len),
            Some(BIG),
            "own: {own}\n{told}"
        );
        stands_whole(&mut model, &[at]);
        let (from, to, left) = window_of(&model);
        assert!(before.0 < from && left < before.2);
        assert_eq!(left as i64, to - from + 1, "without a hole");
        assert!(model.app.history_query().is_none(), "nothing is read again");
        model.sees().expect("the end of the pane");
    }
}

/// R-450: the same while older rows are read: the farthest events leave on both sides, the text that is on the screen
/// stands and the reader's lines stay where they are. When all of them are not enough, a text without its event that
/// nobody sees leaves too; only then nothing may leave.
#[test]
fn s5b_r450_a_reader_of_older_rows_keeps_the_settled_text_they_see() {
    for len in [BIG, 3 * BIG - 20_000] {
        let mut model = Model::bytes(false);
        for _ in 0..45 {
            assert!(model.step('l'));
        }
        let event = model.message("A".repeat(len));
        let id = event["payload"]["block_id"]
            .as_str()
            .expect("id")
            .to_owned();
        model.live(&event);
        // C0 settles here, under the message; its echo is the second event.
        model.submit_text(big("b"));
        assert!(model.step('2'));
        for _ in 0..25 {
            assert!(model.step('l'));
        }
        // The text of 1 MiB settles without its echo, far below.
        model.submit();
        assert!(model.step('2'));
        for _ in 0..5 {
            assert!(model.step('l'));
        }
        open(&mut model, &id);
        assert!(model.app.body_scroll > 0, "older rows are read");
        stands_whole(&mut model, &[0]);
        let line = |model: &Model| {
            let shown = model.draw();
            shown.iter().position(|row| row.contains(SAME))
        };
        let before = line(&model);
        model.rest();
        let told = model.draw().join("\n");
        assert_eq!(
            model.app.blocks.loaded_body(&id).map(str::len),
            Some(len),
            "{told}"
        );
        stands_whole(&mut model, &[0]);
        assert!(before.is_some() && line(&model).is_some(), "{told}");
        assert_eq!(model.app.exchanges[1].rows.is_empty(), len > BIG);
        assert!(model.fault.is_none(), "{:?}", model.fault);
        model.held().expect("the bounds");
    }
}

/// R-450: a text of 1 MiB that stays on the screen gives no byte when its echo leaves. A body that does not fit beside it
/// says so, and nothing leaves for it.
#[test]
fn s5b_r450_a_large_text_on_the_screen_is_counted_while_it_stands() {
    let mut model = Model::bytes(false);
    for step in "bllllt".chars() {
        assert!(model.step(step));
    }
    let event = model.message("A".repeat(3 * BIG));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    let before = window_of(&model);
    open(&mut model, &id);
    stands_whole(&mut model, &[1]);
    model.rest();
    let told = model.draw().join("\n");
    assert!(
        told.contains("没有空间读取正文：需要 3145728 字节"),
        "{told}"
    );
    assert_eq!(window_of(&model), before, "nothing leaves for it");
    stands_whole(&mut model, &[1]);
    model.sees().expect("the end of the pane");
}

/// R-450: the reader opens a settled text and leaves it before the event loop comes round. Its echo is among the oldest
/// events, which leave for it; its own row does not.
#[test]
fn s5b_r450_an_opened_text_keeps_its_row_off_the_screen() {
    let mut model = Model::bytes(false);
    assert!(model.step('b'));
    for _ in 0..66 {
        assert!(model.step('l'));
    }
    assert!(model.step('t'));
    for _ in 0..5 {
        assert!(model.step('l'));
    }
    let id = block("C1");
    open(&mut model, &id);
    model.submit();
    let shown = model.draw();
    assert!(owned(&model.app, &shown, &id).is_empty(), "off the screen");
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(&id).map(str::len), Some(BIG));
    assert!(!model.resident(1), "its echo left");
    assert!(!model.app.exchanges[1].rows.is_empty(), "its row did not");
    assert!(model.app.block_view_ids().contains(&id));
    model.sees().expect("the end of the pane");
}

/// R-450: a text that stands without its event has a place of the window. At the bound of the descriptors it leaves for
/// an event as an event of its place would, its block with it.
#[test]
fn s5b_r450_a_text_without_its_event_leaves_in_its_place_at_the_bound() {
    let mut model = Model::bytes(false);
    assert!(model.step('f') && model.step('t') && model.step('m'));
    assert!(model.step('V') && model.step('z'));
    let id = block("C0");
    assert!(!model.resident(0) && model.app.blocks.knows(&id));
    // It settled between the events 102 and 103.
    for _ in 0..1_100 {
        let stood = model.app.blocks.knows(&id);
        let (.., before) = window_of(&model);
        let event = model.filler();
        model.app.event(&event);
        let stands = model.app.blocks.knows(&id);
        assert_eq!(stands, !model.app.exchanges[0].rows.is_empty());
        let (from, _, left) = window_of(&model);
        assert!(from == 103 || stands == (from < 103), "from {from}");
        // The place it gives is enough for the one event that came.
        assert!(
            stood == stands || from == 103 && left == before + 1,
            "{left}"
        );
    }
    model.judge().expect("the end of the pane");
}

/// R-450: the event of a text that stands comes back, by a page and by a reconnect: one row, one block.
#[test]
fn s5b_r450_a_text_that_stood_without_its_event_is_drawn_once_when_it_comes_back() {
    for reconnect in [false, true] {
        let mut model = Model::bytes(false);
        assert!(model.step('f') && model.step('t') && model.step('m'));
        assert!(model.step('V') && model.step('z'));
        assert!(!model.resident(0) && model.app.blocks.knows(&block("C0")));
        if reconnect {
            model.reconnect(model.log.len());
        } else {
            model.leave();
            for _ in 0..20 {
                if model.resident(0) {
                    break;
                }
                model.draw();
                model.app.body_scroll = model.app.frame_body.borrow().scroll_max;
                assert!(model.step('p'), "older events are read");
            }
        }
        assert!(model.resident(0), "reconnect: {reconnect}");
        model.app.blocks.select(&block("C0"));
        model.draw();
        model.app.reveal_block(&block("C0"));
        stands_or_event(&mut model);
        model.away = true;
        model.sees().expect("one row");
    }
}

fn stands_or_event(model: &mut Model) {
    let shown = model.draw();
    let rows = owned(&model.app, &shown, &block("C0"));
    assert_eq!(rows.iter().filter(|row| row.contains(SAME)).count(), 1);
    let ids = model.app.block_view_ids();
    assert_eq!(ids.iter().filter(|id| **id == block("C0")).count(), 1);
}

/// R-451, the reviewer's sequence C: the open text was loaded at once from its event's own bytes. An event needs them;
/// the same version stays open and is read again by itself, no key is pressed.
#[test]
fn s5b_r451_an_inline_body_that_an_event_took_is_read_again() {
    let mut model = Model::bytes(false);
    for step in "bbbnt".chars() {
        assert!(model.step(step));
    }
    let id = block("C5");
    open(&mut model, &id);
    model.rest();
    let version = model.app.blocks.version(&id);
    assert_eq!(model.app.blocks.loaded_body(&id), Some(SAME));
    let event = model.flood();
    model.app.event(&event);
    assert_eq!(model.app.blocks.loaded_body(&id), None, "the event took it");
    for _ in 0..64 {
        model.app.poll_blocks();
    }
    assert_eq!(model.app.blocks.anchored().as_ref(), Some(&id));
    assert_eq!(model.app.blocks.version(&id), version);
    assert!(model.app.blocks.is_expanded(&id));
    assert_eq!(model.app.blocks.loaded_body(&id), Some(SAME));
    model.judge().expect("the end of the pane");
}

/// R-451: every way that opens a body, whatever loaded it: taken by an event, it is read again by itself. A new version
/// of the block is not.
#[test]
fn s5b_r451_every_way_to_a_body_reads_it_again() {
    for way in [
        "enter",
        "fullscreen",
        "restore",
        "focus",
        "search",
        "reopened",
    ] {
        let mut model = Model::bytes(false);
        for step in "bbbn".chars() {
            assert!(model.step(step));
        }
        let payload = json!({"text":"first words","speaker":"assistant","role":"cto","block_id":"m",
            "stream":"text","first_offset":0,"complete":false});
        let event = model.commit("public.message", payload);
        model.live(&event);
        let id = "m".to_owned();
        match way {
            "restore" => {
                let anchor = crate::block_action::Anchor {
                    block_id: id.clone(),
                    grapheme_offset: 0,
                };
                model.app.blocks.restore(&anchor, 0, true);
            }
            "focus" => {
                model.focus(&id);
                model.app.blocks.select(&id);
                model.app.blocks.open();
            }
            "fullscreen" => {
                model.app.blocks.select(&id);
                model.app.blocks.full();
            }
            "search" => {
                model.app.blocks.select(&id);
                model.app.blocks.search_for("words");
                model.app.blocks.open();
            }
            _ => open(&mut model, &id),
        }
        if way == "reopened" {
            model.app.key(key(KeyCode::Char(' ')));
            open(&mut model, &id);
        }
        let body = |model: &Model| model.app.blocks.loaded_body(&id).map(str::to_owned);
        assert_eq!(body(&model).as_deref(), Some("first words"), "{way}");
        for _ in 0..2 {
            // An event needs all of the 4 MiB for a moment.
            let blocks = &mut model.app.blocks;
            blocks.set_external(crate::block_action::MAX_CACHED_BODY_BYTES);
            blocks.yield_bodies();
            model.app.account();
            assert_eq!(body(&model), None, "{way}");
            model.polls();
            assert_eq!(body(&model).as_deref(), Some("first words"), "{way}");
        }
        let payload = json!({"text":" and more","speaker":"assistant","role":"cto","block_id":"m",
            "stream":"text","first_offset":11,"complete":true});
        let event = model.commit("public.message", payload);
        model.app.event(&event);
        model.polls();
        assert_eq!(body(&model), None, "{way}: the new version waits for Enter");
        model.app.blocks.open();
        model.polls();
        assert_eq!(
            body(&model).as_deref(),
            Some("first words and more"),
            "{way}"
        );
    }
}

/// The events of the window are without a hole.
fn whole(model: &Model) {
    let (from, to, left) = window_of(model);
    assert_eq!(left as i64, to - from + 1, "from {from} to {to}");
}

/// R-500, the reviewer's sequence X: a hidden echo strictly between two visible events. The settled input itself is
/// below the viewport.
#[test]
fn s5b_r500_a_text_off_the_screen_pays_though_its_echo_is_between_visible_events() {
    let mut m = Model::bytes(false);
    let id = "response";
    for i in 0..2 {
        let seq = m.log.len() as i64 + 1;
        let mut ev = event(
            seq,
            "public.message",
            json!({"speaker":"assistant","role":"cto","block_id":id,
            "stream":"text","first_offset":i * BIG,"complete":i == 1}),
        );
        m.by_reference(&mut ev, "A".repeat(BIG));
        let committed = m.record(ev);
        m.live(&committed);
    }
    assert!(m.step('b')); // C1, its echo is #5
    let reply = m.flood(); // #6
    m.live(&reply);
    assert!(m.step('b')); // C1 settles under #6. C2 is pinned.
    let c1 = block("C1");
    let next = reply["payload"]["block_id"].as_str().unwrap();
    open(&mut m, id);
    let shown = m.draw();
    let window = window_of(&m);
    assert!(!owned(&m.app, &shown, id).is_empty() && !owned(&m.app, &shown, next).is_empty());
    assert!(owned(&m.app, &shown, &c1).is_empty() && m.app.body_scroll > 0 && m.resident(1));
    let can_fit = m.app.external() - m.app.exchanges[1].row_bytes + 2 * BIG;
    assert!(can_fit < 4 * BIG);
    let seen = m.seen();
    m.rest();
    let got = m.app.blocks.loaded_body(id).map(str::len);
    if got.is_none() {
        assert_eq!(window_of(&m), window);
    }
    assert_eq!(
        got,
        Some(2 * BIG),
        "in the scrolled pane the offscreen text could pay"
    );
    // What was on the screen stands. No event left between the visible ones: there is no hole line, and nothing to read
    // again. Where the echo is, its row shows the text now, once, with its block and its bytes.
    m.stands(&seen);
    assert!(m.fault.is_none(), "{:?}", m.fault);
    whole(&m);
    assert!(m.resident(1));
    let shown = draw(&m.app, 100, 200).join("\n");
    assert!(!shown.contains("未载入"), "{shown}");
    assert!(m.app.block_view_ids().contains(&c1));
    let rows = m.app.messages.iter();
    let rows: Vec<_> = rows.filter(|r| r.block.as_ref() == Some(&c1)).collect();
    assert!(rows.len() == 1 && rows[0].text.contains(&c1));
    assert!(m.app.exchanges[1].rows.is_empty());
    m.app.key(key(KeyCode::Char(' ')));
    open(&mut m, &c1);
    m.rest();
    assert_eq!(
        m.app.blocks.loaded_body(&c1),
        Some(m.texts[1].body.as_str())
    );
    m.away = true;
    m.judge().expect("the end of the pane");
}

/// R-520, the keys of a person: open the reply below a message, fold it, go up.
#[test]
fn s5b_r520_the_row_above_an_opened_block_can_be_selected_again() {
    let mut model = Model::bytes(false);
    for step in "miOz".chars() {
        assert!(model.step(step), "{step}");
    }
    let reply = model.reply.clone().expect("the reply");
    let above = "m3".to_owned();
    select(&mut model, &reply);
    let shown = model.draw();
    let row = owned(&model.app, &shown, &above);
    assert!(
        !row.is_empty(),
        "it is on the screen:\n{}",
        shown.join("\n")
    );
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    // The loop asks for the room before it paints the key.
    model.polls();
    let loaded = model.app.blocks.loaded_body(&reply).map(str::len);
    assert_eq!(loaded, Some(2 * BIG), "the text nobody sees pays");
    assert!(model.app.blocks.knows(&above) && model.app.block_view_ids().contains(&above));
    model.draw();
    model.app.key(key(KeyCode::Char(' ')));
    model.open = false;
    let shown = model.draw();
    assert_eq!(owned(&model.app, &shown, &above), row, "folded, it is back");
    model.app.key(key(KeyCode::Up));
    assert_eq!(model.app.blocks.anchored(), Some(above));
    assert!(model.app.history_query().is_none(), "nothing is read again");
}

/// R-520: the same for a settled text sent here, whose last row is the first of the screen. Its echo is among the oldest
/// events: it leaves, the text stays.
#[test]
fn s5b_r520_a_settled_text_that_the_opened_block_pushes_off_stands() {
    let mut model = Model::bytes(false);
    for step in "tiOz".chars() {
        assert!(model.step(step), "{step}");
    }
    let reply = model.reply.clone().expect("the reply");
    select(&mut model, &reply);
    let accepted = |model: &Model| model.draw()[1].contains("已接受");
    assert!(accepted(&model), "{}", model.draw().join("\n"));
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    assert!(!accepted(&model), "pushed off");
    model.polls();
    let loaded = model.app.blocks.loaded_body(&reply).map(str::len);
    assert_eq!(loaded, Some(2 * BIG));
    assert!(!model.resident(0), "its echo left");
    stands_whole_or_above(&mut model);
}

/// R-520: the opened block is the first row of the pane, so its lines push the last ones off. The row there stays too:
/// without its bytes the body does not fit, and the block says so.
#[test]
fn s5b_r520_a_row_that_the_opened_block_pushes_off_the_bottom_stands() {
    // The row is the last but one of the pane, the last, or below it: there it leaves for the body.
    for (between, on_screen) in [(32, true), (33, true), (34, false)] {
        let mut model = Model::bytes(false);
        let reply = model.reply();
        for _ in 0..between {
            assert!(model.step('k'));
        }
        let last = summary(&mut model, 1_200_000);
        for _ in 0..60 {
            assert!(model.step('k'));
        }
        assert!(model.step('b'));
        select(&mut model, &reply);
        let shows = |model: &Model| {
            model.draw();
            let seen = model.seen();
            seen.iter()
                .any(|on| matches!(on, Seen::Event(seq) if *seq == last))
        };
        assert_eq!(shows(&model), on_screen, "{between}");
        model.app.key(key(KeyCode::Enter));
        model.open = true;
        assert!(!shows(&model), "{between}: pushed off");
        model.polls();
        assert_eq!(model.app.transcript.has(last), on_screen, "{between}");
        let loaded = model.app.blocks.loaded_body(&reply).is_some();
        assert_eq!(loaded, !on_screen, "{between}");
        let told = model.draw().join("\n");
        assert_eq!(told.contains("没有空间读取正文"), on_screen, "{told}");
    }
}

/// R-520: what the screen showed at Enter is kept for that one opening, no longer.
#[test]
fn s5b_r520_the_screen_at_enter_is_kept_until_the_body_or_the_readers_step() {
    let kept = |model: &Model| model.app.transcript.opening.is_some();
    let mut model = Model::bytes(false);
    assert!(model.step('i') && model.step('l'));
    let reply = model.reply.clone().expect("the reply");
    open(&mut model, &reply);
    assert!(kept(&model), "the body is waited for");
    model.app.key(key(KeyCode::Tab));
    model.app.key(key(KeyCode::PageUp));
    assert!(!kept(&model), "the reader goes elsewhere");
    model.body();
    model.app.key(key(KeyCode::Char(' ')));
    open(&mut model, &reply);
    assert!(kept(&model));
    model.polls();
    assert!(model.app.blocks.loaded_body(&reply).is_some());
    assert!(!kept(&model), "the body is there");
    // The latest text of 1 MiB stays: there is no room for 3 MiB and a little.
    let mut model = Model::bytes(false);
    let event = model.message("A".repeat(3 * BIG));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    assert!(model.step('b'));
    open(&mut model, &id);
    assert!(kept(&model));
    model.polls();
    assert!(model.app.blocks.loaded_body(&id).is_none());
    // Refused, it is tried again whenever something changed: the opening is not over (T07S5B-R-540).
    assert!(kept(&model), "refused");
    // Tab goes back to the end of the pane, away from the screen the block was opened on.
    let (mut model, _, _) = no_room_beside_the_screen();
    model.app.key(key(KeyCode::Enter));
    model.polls();
    assert!(kept(&model) && model.app.body_scroll > 0, "refused");
    model.leave();
    assert!(!kept(&model) && model.app.body_scroll == 0, "left");
}

/// A text of 1 MiB with one row at the bottom of the screen, below a reply of 2 MiB the keys select, and one more text of
/// 1 MiB at the end: the reply and both texts do not fit in the 4 MiB. The reply and the text's block.
fn no_room_beside_the_screen() -> (Model, String, String) {
    let mut model = Model::bytes(false);
    assert!(model.step('b'));
    let reply = model.reply();
    for _ in 0..33 {
        assert!(model.step('k'));
    }
    assert!(model.step('b'));
    let text = block("C1");
    select(&mut model, &reply);
    let shown = model.draw();
    assert!(!owned(&model.app, &shown, &text).is_empty());
    (model, reply, text)
}

/// The window, what every text holds, and the segments that were read.
fn kept(model: &Model) -> ((i64, i64, usize), Vec<usize>, usize) {
    let reads = model.host.reads.load(std::sync::atomic::Ordering::Relaxed);
    let held = model.app.exchanges.iter().map(Exchange::held);
    (window_of(model), held.collect(), reads)
}

/// R-540, in the order of the event loop: the key, the poll that refuses the room, the paint of the opened block, whose
/// lines push the text off, and the idle polls. Nobody did anything since: a paint, a new size or an event of the host
/// reads nothing and takes nothing, and the folded block leaves the screen as it was, to the letter.
#[test]
fn s5b_r540_a_refused_opening_takes_nothing_when_it_is_painted() {
    let (mut model, reply, text) = no_room_beside_the_screen();
    let screen = model.draw();
    let before = kept(&model);
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    model.app.poll_blocks();
    assert_eq!(kept(&model), before, "refused");
    for idle in 0..8 {
        let shown = model.draw();
        assert!(owned(&model.app, &shown, &text).is_empty(), "pushed off");
        let told = shown.join("\n");
        assert!(told.contains("没有空间读取正文"), "{idle}:\n{told}");
        model.polls();
        assert_eq!(kept(&model), before, "idle {idle}");
    }
    assert!(model.app.blocks.loaded_body(&reply).is_none());
    model.app.key(key(KeyCode::Char(' ')));
    model.open = false;
    model.polls();
    assert_eq!(model.draw(), screen, "folded");
    assert_eq!(kept(&model), before);
    // Opened again, in another size, and when an event comes: the row that was there at Enter stays.
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    model.polls();
    for size in [(100, 30), (90, 40), (100, 40)] {
        model.size = size;
        model.draw();
        model.polls();
        assert_eq!(kept(&model), before, "{size:?}");
    }
    let event = model.filler();
    model.live(&event);
    model.draw();
    model.polls();
    let ((_, _, events), held, reads) = kept(&model);
    assert_eq!((events, held, reads), (before.0.2 + 1, before.1, before.2));
}

/// R-542: Enter on the block that was refused looks at a screen its own lines already pushed a row off. That row was
/// there when the block was opened: it stays, whatever changes afterwards.
#[test]
fn s5b_r542_enter_on_a_refused_block_does_not_forget_the_screen_it_was_opened_on() {
    let (mut model, reply, text) = no_room_beside_the_screen();
    let before = kept(&model);
    for _ in 0..3 {
        model.app.key(key(KeyCode::Enter));
        model.open = true;
        model.app.poll_blocks();
        let shown = model.draw();
        assert!(owned(&model.app, &shown, &text).is_empty(), "pushed off");
        model.polls();
        assert_eq!(kept(&model), before);
    }
    let event = model.filler();
    model.live(&event);
    model.draw();
    model.polls();
    assert_eq!(kept(&model).1, before.1, "an event came");
    assert!(model.app.blocks.loaded_body(&reply).is_none());
}

/// R-540: the reader who goes elsewhere ends it: what is off the screen there pays, and the refused block is read.
#[test]
fn s5b_r540_the_refused_block_is_read_when_the_reader_went_elsewhere() {
    let (mut model, reply, _) = no_room_beside_the_screen();
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    model.app.poll_blocks();
    model.draw();
    model.polls();
    assert!(model.app.blocks.loaded_body(&reply).is_none(), "refused");
    // The wheel beside the block: a page key belongs to the open block itself.
    let place = model.app.body_scroll;
    model.app.scroll_body(true);
    assert_ne!(model.app.body_scroll, place);
    model.draw();
    model.polls();
    let loaded = model.app.blocks.loaded_body(&reply).map(str::len);
    assert_eq!(loaded, Some(2 * BIG));
}

/// The refused block of [`no_room_beside_the_screen`], opened with Enter and painted.
fn refused_opening() -> (Model, String, String) {
    let (mut model, reply, text) = no_room_beside_the_screen();
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    model.polls();
    model.draw();
    model.polls();
    assert!(model.app.blocks.loaded_body(&reply).is_none(), "refused");
    (model, reply, text)
}

/// The whole reply is read once the reader's step is over.
fn is_read(model: &mut Model, reply: &str, what: &str) {
    model.polls();
    model.draw();
    model.polls();
    let loaded = model.app.blocks.loaded_body(reply).map(str::len);
    assert_eq!(loaded, Some(2 * BIG), "{what}");
}

/// R-560: another block was selected and the reader is back: the opening is over, whether the terminal gave both keys in
/// one read (no poll between) or in two.
#[test]
fn s5b_r560_up_and_down_in_one_read_or_in_two_end_the_opening() {
    for polled in [false, true] {
        let (mut model, reply, _) = refused_opening();
        for code in [KeyCode::Up, KeyCode::Down] {
            model.app.key(key(code));
            if polled {
                model.polls();
                model.draw();
            }
        }
        assert_eq!(model.app.blocks.anchored(), Some(reply.clone()));
        is_read(&mut model, &reply, &format!("polled between: {polled}"));
    }
}

/// R-560 with the mouse: a click on another block and one back.
#[test]
fn s5b_r560_a_click_on_another_block_and_back_ends_the_opening() {
    for polled in [false, true] {
        let (mut model, reply, _) = refused_opening();
        let at = |model: &Model, own: bool| {
            let frame = model.app.frame_body.borrow();
            let hit = frame.hits.iter().find(|(_, id)| (*id == reply) == own);
            hit.map(|(at, _)| (at.x, at.y)).expect("a row")
        };
        for (own, seconds) in [(false, 1), (true, 2)] {
            let (column, row) = at(&model, own);
            let press = ratatui::crossterm::event::MouseEvent {
                kind: ratatui::crossterm::event::MouseEventKind::Down(
                    ratatui::crossterm::event::MouseButton::Left,
                ),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            };
            let when = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
            model.app.click(press, when);
            assert_eq!(model.app.blocks.anchored() == Some(reply.clone()), own);
            if polled {
                model.polls();
                model.draw();
            }
        }
        is_read(&mut model, &reply, &format!("polled between: {polled}"));
    }
}

/// R-561: Tab back to a place the reader had paged to, not the end of the pane, is a step away too.
#[test]
fn s5b_r561_tab_back_to_another_place_ends_the_opening() {
    let mut model = Model::bytes(false);
    assert!(model.step('b'));
    let reply = model.reply();
    for _ in 0..33 {
        assert!(model.step('k'));
    }
    assert!(model.step('b'));
    model.draw();
    for _ in 0..2 {
        model.app.key(key(KeyCode::PageUp));
        model.draw();
    }
    let place = model.app.body_scroll;
    assert!(place > 0);
    select(&mut model, &reply);
    assert_ne!(model.app.body_scroll, place);
    model.app.key(key(KeyCode::Enter));
    model.open = true;
    model.polls();
    model.draw();
    model.polls();
    assert!(model.app.blocks.loaded_body(&reply).is_none(), "refused");
    model.leave();
    assert_eq!(model.app.body_scroll, place);
    is_read(&mut model, &reply, "the place before");
}

/// R-560, R-561: nothing but the reader's own move ends the opening of a refused block. No text leaves, nothing is read.
#[test]
fn s5b_r560_what_moves_nothing_keeps_the_opening() {
    type Act = fn(&mut Model, &str);
    let acts: [(&str, Act); 6] = [
        ("Enter again", |m, _| {
            m.app.key(key(KeyCode::Enter));
        }),
        ("selected again", |m, reply| m.app.select_block(reply)),
        ("an unknown block", |m, _| {
            m.app.select_block("no such block")
        }),
        ("a paint", |m, _| {
            m.draw();
        }),
        ("a size", |m, _| {
            m.size = (90, 40);
            m.draw();
        }),
        ("an event", |m, _| {
            let event = m.filler();
            m.live(&event);
        }),
    ];
    for (what, act) in acts {
        let (mut model, reply, _) = refused_opening();
        let before = kept(&model);
        act(&mut model, &reply);
        model.polls();
        model.draw();
        model.polls();
        assert!(model.app.transcript.opening.is_some(), "{what}");
        let after = kept(&model);
        assert_eq!((after.1, after.2), (before.1, before.2), "{what}");
    }
}

/// The page keys, the wheel and Tab end the opening when they move the pane, and only then.
#[test]
fn s5b_r560_a_step_ends_the_opening_only_when_the_pane_moves() {
    let opening = |model: &Model| model.app.transcript.opening.is_some();
    // At its end: down and Tab go nowhere, up does.
    let at_the_end = || {
        let mut model = Model::bytes(false);
        for _ in 0..80 {
            assert!(model.step('k'));
        }
        let event = model.message("A".repeat(3 * BIG));
        let id = event["payload"]["block_id"]
            .as_str()
            .expect("id")
            .to_owned();
        model.live(&event);
        summary(&mut model, 1_200_000);
        open(&mut model, &id);
        model.polls();
        model.draw();
        assert!(model.app.blocks.loaded_body(&id).is_none(), "refused");
        assert!(opening(&model));
        assert_eq!(model.app.body_scroll, 0);
        model
    };
    let mut model = at_the_end();
    model.app.scroll_body(false);
    assert!(opening(&model), "down at the end");
    model.app.key(key(KeyCode::Tab));
    assert!(opening(&model), "Tab at the end");
    model.app.scroll_body(true);
    assert!(model.app.body_scroll > 0 && !opening(&model), "up");
    // At the top: up goes nowhere.
    let (mut model, _, _) = refused_opening();
    for _ in 0..20 {
        model.app.scroll_body(true);
        model.draw();
    }
    let top = model.app.body_scroll;
    model.app.open_block();
    assert!(opening(&model));
    model.app.scroll_body(true);
    assert_eq!(model.app.body_scroll, top);
    assert!(opening(&model), "up at the top");
    model.app.scroll_body(false);
    assert!(!opening(&model), "down");
}

fn focus_target() -> FocusTarget {
    FocusTarget {
        role: "developer".to_owned(),
        agent: "claude".to_owned(),
        epoch: 1,
        session: "S1".to_owned(),
        removed: false,
        attempt_id: Some("A".to_owned()),
        session_filter: false,
    }
}

/// The answer to a read of the Focus's older page.
fn focus_page(model: &mut Model) {
    let page = hoh_core::persistence::TimelinePage {
        items: Vec::new(),
        watermark: 9,
        next_cursor: Some("c".to_owned()),
    };
    let seek = crate::focus::Edges::from_page(&page, None).get(true);
    let seek = seek.expect("a cursor");
    let query = model.app.focus_query().expect("a target");
    let refused = Err("refused".to_owned());
    model.app.accept_focus_page(&query, Some(&seek), refused);
}

/// R-580: an answer for a view that is not on the screen, a late refresh of the Timeline or a page of the Focus, gives the
/// Workspace's pane no other place and takes nothing of what was on the screen before Enter (T04PRE-R-102).
#[test]
fn s5b_r580_an_answer_for_another_view_leaves_the_opening_and_its_screen() {
    type Act = fn(&mut Model);
    let acts: [(&str, Act); 2] = [
        ("the Timeline's list", |m| m.app.place_list(0)),
        ("a page of the Focus", focus_page),
    ];
    for (what, act) in acts {
        let (mut model, _, text) = no_room_beside_the_screen();
        model.app.focus_target = Some(focus_target());
        model.app.open_block();
        model.polls();
        let state = |m: &Model| {
            let app = &m.app;
            let guards = (
                app.transcript.opening.is_some(),
                app.transcript.refused.is_some(),
            );
            (app.body_scroll, app.scroll_doc, guards)
        };
        let before = state(&model);
        assert!(before.0 > 0 && before.2 == (true, true), "{what}");
        act(&mut model);
        assert_eq!(state(&model), before, "{what}");
        model.polls();
        assert_eq!(state(&model).2, (true, true), "{what}");
        assert!(model.app.block_view_ids().contains(&text), "{what}");
    }
}

/// What else gives the pane another place ends the opening and the refusal kept for it. Where the pane does not move it
/// goes on.
#[test]
fn s5b_r560_a_sent_text_and_the_other_views_end_the_opening_when_they_move_the_pane() {
    type Act = fn(&mut Model);
    let acts: [(&str, Act); 6] = [
        ("a text for the host", |m| {
            m.app.paste("ab");
            m.app.key(key(KeyCode::Enter));
        }),
        ("a local command", |m| {
            m.app.paste("/settings");
            m.app.key(key(KeyCode::Enter));
            m.app.settings = None;
            m.app.pop_layer(Layer::Settings);
        }),
        ("the host's answer to a text", |m| {
            // Sent at the end of the pane; the reader went up before the answer.
            let id = m.app.submissions.last().expect("sent").exchange_id.clone();
            answered(&mut m.app, &id, "C9");
        }),
        ("the Timeline's list", |m| {
            m.app.view = View::Timeline;
            m.app.place_list(0);
        }),
        ("the Timeline's level", |m| {
            m.app.timeline_level(hoh_core::kinds::Layer::Project);
            m.app.timeline_level(hoh_core::kinds::Layer::Iteration);
        }),
        ("a page of the Focus", |m| {
            m.app.view = View::Focus;
            focus_page(m);
        }),
    ];
    for (what, act) in acts {
        for moves in [true, false] {
            let (mut model, _, _) = no_room_beside_the_screen();
            if what.starts_with("the host's") {
                let place = (model.app.body_scroll, model.app.scroll_doc);
                submit(&mut model.app, "ab", "C9");
                (model.app.body_scroll, model.app.scroll_doc) = place;
            }
            model.app.focus_target = Some(focus_target());
            // The keys are the editor's, the pane stays where it is, or at its end.
            model.app.pop_layer(Layer::Body);
            model.app.focus_bookmark = None;
            assert!(model.app.body_scroll > 0);
            if !moves {
                model.app.body_scroll = 0;
            }
            model.app.open_block();
            model.polls();
            assert!(model.app.transcript.opening.is_some(), "{what}");
            assert!(model.app.transcript.refused.is_some(), "{what}");
            act(&mut model);
            assert_eq!(model.app.body_scroll, 0, "{what}");
            let kept = (
                model.app.transcript.opening.is_some(),
                model.app.transcript.refused.is_some(),
            );
            assert_eq!(kept, (!moves, !moves), "{what}, the pane moves: {moves}");
        }
    }
}

/// R-541: the judge of the opening model knows the screen before the key until the reader does something else, however
/// often it looks: a block that says 'no room' for what stood there is right.
#[test]
fn s5b_r541_the_judge_keeps_the_screen_before_the_key() {
    let (mut model, _, text) = no_room_beside_the_screen();
    assert!(model.step('H'));
    for _ in 0..3 {
        model
            .opens()
            .expect("no room beside what was on the screen");
        assert!(model.screen.contains(&text));
    }
    model.sees().expect("the end of the pane");
}

/// An event whose summary has `len` bytes: the window holds them.
fn summary(model: &mut Model, len: usize) -> i64 {
    let payload = json!({"to":"BUILD","summary":"s".repeat(len)});
    let event = model.commit("run.mode_changed", payload);
    model.live(&event);
    event["seq"].as_i64().expect("seq")
}

/// R-500: what is outside of the visible events leaves first, the text between them not at all when that is enough.
#[test]
fn s5b_r500_what_is_outside_of_the_visible_events_leaves_first() {
    let mut model = Model::bytes(false);
    for _ in 0..60 {
        assert!(model.step('l'));
    }
    let event = model.message(big("m"));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    for step in "blb".chars() {
        assert!(model.step(step));
    }
    let before = window_of(&model);
    open(&mut model, &id);
    let shown = model.draw();
    assert!(owned(&model.app, &shown, &block("C1")).is_empty());
    model.rest();
    assert_eq!(model.app.blocks.loaded_body(&id).map(str::len), Some(BIG));
    let after = window_of(&model);
    assert!(before.0 < after.0 && after.1 == before.1, "{after:?}");
    assert!(!model.app.exchanges[1].rows.is_empty(), "its text stands");
    model.sees().expect("the end of the pane");
}

/// R-500: of two texts whose echoes came between the visible events, the first gives enough; the other stands. The pane
/// is at its end here: nothing is a hole, nothing is read again.
#[test]
fn s5b_r500_no_more_texts_leave_than_the_body_needs() {
    let mut model = Model::bytes(false);
    assert!(model.step('B') && model.step('B'));
    model.submit();
    assert!(model.step('2') && model.step('l'));
    let id = model.reply();
    for step in "eek".chars() {
        assert!(model.step(step));
    }
    let rows = |model: &Model| [1, 2].map(|at| model.app.exchanges[at].rows.is_empty());
    assert_eq!(rows(&model), [false, false]);
    open(&mut model, &id);
    let shown = model.draw();
    let off = |at: &str| owned(&model.app, &shown, &block(at)).is_empty();
    assert!(off("C1") && off("C2"));
    model.rest();
    let told = model.draw().join("\n");
    let body = model.app.blocks.loaded_body(&id).map(str::len);
    assert_eq!(body, Some(2 * BIG), "{told}");
    assert_eq!(rows(&model), [true, false]);
    assert!(model.resident(1) && model.resident(2));
    whole(&model);
    model.app.go_to_end();
    assert!(model.app.history_query().is_none(), "nothing is read again");
    model.sees().expect("the end of the pane");
}

/// R-500: a text that is on the screen stands, its echo between the visible events or not: a body that does not fit
/// beside it says so, and nothing leaves.
#[test]
fn s5b_r500_a_text_on_the_screen_stands_with_its_echo_between_visible_events() {
    let mut model = Model::bytes(false);
    assert!(model.step('B'));
    model.submit();
    assert!(model.step('2'));
    let event = model.message("A".repeat(3 * BIG));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    for step in "eek".chars() {
        assert!(model.step(step));
    }
    let before = window_of(&model);
    open(&mut model, &id);
    stands_whole(&mut model, &[1]);
    model.rest();
    let told = model.draw().join("\n");
    assert!(
        told.contains("没有空间读取正文：需要 3145728 字节"),
        "{told}"
    );
    assert_eq!(window_of(&model), before, "nothing leaves for it");
    stands_whole(&mut model, &[1]);
    model.sees().expect("the end of the pane");
}

/// R-500: a text that would leave with its echo gives its bytes once. The body does not fit beside the latest text.
#[test]
fn s5b_r500_a_text_gives_its_bytes_once() {
    let mut model = Model::bytes(false);
    for step in "bbl".chars() {
        assert!(model.step(step));
    }
    let event = model.message("A".repeat(3 * BIG));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    let before = window_of(&model);
    open(&mut model, &id);
    let shown = model.draw();
    assert!(owned(&model.app, &shown, &block("C1")).is_empty());
    model.rest();
    let room = blocks::Room {
        width: 100,
        rows: 12,
    };
    let told = model.app.blocks.rows(&id, room).join("\n");
    assert!(
        told.contains("没有空间读取正文：需要 3145728 字节"),
        "{told}"
    );
    assert_eq!(window_of(&model), before, "nothing leaves for it");
    assert!(!model.app.exchanges[1].rows.is_empty());
    model.sees().expect("the end of the pane");
}

/// R-500: an event is on the screen by a line of its own. A hidden echo under a settled text that is on the screen has
/// none and nothing visible is older: it leaves like the others that are older than the screen.
#[test]
fn s5b_r500_a_hidden_echo_before_the_first_visible_event_leaves() {
    let mut model = Model::bytes(false);
    // C0 settles above the echo of C1, which its event brings whole.
    model.submit_text("e".repeat(16 * 1024));
    assert!(model.step('2') && model.step('e'));
    // The body needs a little more than the window has once the text of C1 is gone.
    let free = 4 * BIG - (model.app.external() - 16 * 1024) - 16 * 1024;
    let event = model.message("A".repeat(free - BIG + 10_000));
    let id = event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned();
    model.live(&event);
    assert!(model.step('l') && model.step('b'));
    open(&mut model, &id);
    model.draw();
    model.app.reveal_block(&block("C0"));
    let on = model.seen();
    let names = |id: &String| {
        on.iter()
            .any(|on| matches!(on, Seen::Block(on, _) if on == id))
    };
    assert!(names(&block("C0")) && names(&id) && !names(&block("C1")));
    assert!(model.resident(1));
    model.rest();
    let told = model.draw().join("\n");
    let len = model.body_of(&id).map(|body| body.len());
    let body = model.app.blocks.loaded_body(&id).map(str::len);
    assert_eq!(body, len, "{told}");
    stands_whole(&mut model, &[0]);
    assert!(!model.resident(1), "the echo left with its text");
    whole(&model);
    model.sees().expect("the end of the pane");
}

/// R-500: an opened text of the user's fills the screen: no event has a row there. The ones next to it may leave too, but
/// one: from there the next page is read. When all but one are not enough, nothing leaves.
#[test]
fn s5b_r500_the_neighbours_of_a_text_that_fills_the_screen_leave_but_one() {
    for (above, below, fits) in [(600_000, 600_000, true), (10_000, 1_100_000, false)] {
        let mut model = Model::bytes(false);
        assert!(model.step('b'));
        let above = summary(&mut model, above);
        assert!(model.step('b'));
        let below = summary(&mut model, below);
        let id = block("C1");
        open(&mut model, &id);
        model.draw();
        let (first, _) = model
            .app
            .frame_body
            .borrow()
            .reveal
            .owners
            .bounds(&id)
            .expect("its rows");
        let doc = model.app.frame_body.borrow().doc_len;
        model.app.body_scroll = doc - first - 60;
        let on = model.seen();
        // The last line of the pane is the latest text's.
        assert!(
            matches!(&on[..], [Seen::Block(on, _), Seen::Block(latest, _)]
                if *on == id && *latest == block("C2")),
            "{on:?}"
        );
        let before = window_of(&model);
        model.polls();
        let body = model.app.blocks.loaded_body(&id).map(str::len);
        let there = |model: &Model| [above, below].map(|seq| model.app.transcript.has(seq));
        if fits {
            assert_eq!(body, Some(BIG));
            assert_eq!(there(&model), [false, true]);
            // Folded, the way back up: a page brings what left.
            model.app.key(key(KeyCode::Char(' ')));
            for _ in 0..40 {
                if there(&model)[0] {
                    break;
                }
                model.draw();
                model.app.key(key(KeyCode::PageUp));
                if let Some(query) = model.app.history_query() {
                    model.answer(&query);
                }
            }
            assert!(there(&model)[0], "it comes back");
        } else {
            assert_eq!(body, None);
            assert_eq!(window_of(&model), before, "nothing leaves for it");
            assert_eq!(there(&model), [true, true]);
        }
        model.held().expect("the bounds");
    }
}

/// R-500: only an opened block takes the text between the visible events. A live event that finds no room beside what the
/// reader sees is kept out, as before.
#[test]
fn s5b_r500_a_live_event_takes_no_text_between_the_visible_events() {
    let mut model = Model::bytes(false);
    let id = model.reply();
    for step in "blb".chars() {
        assert!(model.step(step));
    }
    model.draw();
    select(&mut model, &id);
    model.draw();
    assert!(model.app.body_scroll > 0);
    let before = window_of(&model);
    let late = summary(&mut model, 2_500_000);
    assert_eq!(window_of(&model), before, "it is kept out");
    assert!(!model.app.transcript.has(late));
    assert!(!model.app.exchanges[1].rows.is_empty(), "the text stands");
    model.held().expect("the bounds");
}
