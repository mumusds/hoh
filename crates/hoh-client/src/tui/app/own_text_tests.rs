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
    assert!(
        app.block_view_ids().is_empty(),
        "the block left with its event"
    );
    assert!(draw(&app, 120, 30).join("\n").contains("你：first text"));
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
