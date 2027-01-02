//! T05-VIEW-1 (AC-012-01, AC-012-04) and T07S5B-R-581, T04PRE-R-450, R-451, R-452 (AC-015-03, AC-064-02): what a reader
//! sees of a selected block stays (ADR-041 decision 45). The scenes run on the model of [`super`], through the App's own
//! keys, clicks and answers; what is seen is read off the drawn screen.
//!
//! T07S5B-R-650 to R-657 (Amendment 4, V9): what the last painted frame decides. What is expected is read off the screen,
//! in the matrices too, and a walk of random steps holds what must hold of any screen. T07S5B-R-700 to R-707 (Amendment
//! 5): a pane that went on with new events follows them (W1), End is the block's until its last row was painted (W2), and
//! the tests judge before anything puts a place back.
//!
//! T07S5B-R-600 to R-604 and the matrix of the second correction: (a) every movement against every protected state, (b)
//! the orders of two answers and a movement, (c) what grows against the new rows, Enter and what is below.
use super::*;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The model's host, whose Range answers of the bodies named in `held` wait until they are let go. No test waits by time.
#[derive(Debug)]
struct Gate {
    host: Arc<Host>,
    held: Mutex<BTreeSet<String>>,
    opened: Condvar,
}

impl blocks::SegmentFetch for Gate {
    fn range(
        &self,
        segment: &crate::artifact::BodySegment,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, crate::block_cache::ReaderError> {
        let mut held = self.held.lock().expect("held");
        while held.contains(&segment.artifact_id) {
            held = self.opened.wait(held).expect("held");
        }
        drop(held);
        self.host.range(segment, start, end)
    }
}

impl Gate {
    fn on(model: &mut Model) -> Arc<Self> {
        let gate = Arc::new(Self {
            host: model.host.clone(),
            held: Mutex::default(),
            opened: Condvar::new(),
        });
        model.app.set_block_fetch(gate.clone());
        gate
    }

    fn hold(&self, event: &Value) {
        let id = event["payload"]["refs"][0]["artifact_id"].as_str();
        let id = id.expect("a body by reference").to_owned();
        self.held.lock().expect("held").insert(id);
    }

    fn let_go(&self) {
        self.held.lock().expect("held").clear();
        self.opened.notify_all();
    }
}

/// A failed test leaves no reader behind.
struct Opened(Arc<Gate>);

impl Drop for Opened {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

fn id_of(event: &Value) -> String {
    event["payload"]["block_id"]
        .as_str()
        .expect("id")
        .to_owned()
}

/// A message by reference of 60 lines, each `<name> <n>`.
fn lines(model: &mut Model, name: &str) -> Value {
    let body: Vec<_> = (0..60).map(|n| format!("{name} {n:02}")).collect();
    let event = model.message(body.join("\n"));
    model.app.event(&event);
    event
}

fn rows(model: &mut Model, count: usize) {
    for _ in 0..count {
        let event = model.filler();
        model.app.event(&event);
    }
}

/// The event loop goes round until the body of `id` is there; nothing is drawn meanwhile.
fn arrives(model: &mut Model, id: &str) {
    let end = Instant::now() + std::time::Duration::from_secs(20);
    while model.app.blocks.loaded_body(id).is_none() {
        assert!(Instant::now() < end, "the body of {id} did not come");
        model.app.poll_blocks();
        std::thread::yield_now();
    }
    model.app.poll_blocks();
}

/// The row of the screen that shows the first row of the block `id`: the one with its event's number.
fn first(model: &Model, id: &str) -> Option<usize> {
    let shown = model.draw();
    let frame = model.app.frame_body.borrow();
    let mut hits = frame.hits.iter().filter(|(_, hit)| hit == id);
    let own = |row: &str| {
        said(row).contains("public.message")
            || row.contains("你：")
            || row.contains("测试 observed")
    };
    hits.find(|(at, _)| own(&shown[usize::from(at.y)]))
        .map(|(at, _)| usize::from(at.y))
}

fn seen_first(model: &Model, id: &str, what: &str) -> usize {
    first(model, id).unwrap_or_else(|| {
        panic!(
            "{what}: the first row of the selected block left the screen:\n{}",
            model.draw().join("\n")
        )
    })
}

/// The first screen row of the list.
fn top(model: &Model) -> usize {
    usize::from(model.app.frame_body.borrow().main.y)
}

/// The numbers of the events with their first row on the screen, from the top: `#1 kind` or `助手 cto · #1 kind`.
fn numbers(model: &Model) -> Vec<i64> {
    let number = |row: &String| {
        let row = said(row);
        let number = row.strip_prefix("助手 cto · #").or(row.strip_prefix('#'));
        number?.split(' ').next()?.parse().ok()
    };
    model.draw().iter().filter_map(number).collect()
}

fn text(model: &Model) -> String {
    model.draw().join("\n")
}

/// The CI scene of T05-VIEW-1: the block `a` near the top of the screen, `below` rows, and `b`, which the keys opened: its
/// answer is held. Then the keys went back up to `a`, which is on the screen at the end of the pane.
struct Scene {
    model: Model,
    gate: Arc<Gate>,
    _opened: Opened,
    a: String,
    b: String,
}

fn blocks_below(size: (u16, u16), below: usize) -> Scene {
    let mut model = Model::bytes(false);
    model.size = size;
    let gate = Gate::on(&mut model);
    rows(&mut model, 60);
    let a = lines(&mut model, "alpha");
    rows(&mut model, below);
    let b = lines(&mut model, "beta");
    gate.hold(&b);
    Scene {
        a: id_of(&a),
        b: id_of(&b),
        _opened: Opened(gate.clone()),
        gate,
        model,
    }
}

fn scene_in(size: (u16, u16), below: usize) -> Scene {
    let mut scene = blocks_below(size, below);
    let model = &mut scene.model;
    open(model, &scene.b);
    model.app.poll_blocks();
    model.draw();
    model.app.key(key(KeyCode::Up));
    model.app.poll_blocks();
    assert_eq!(model.app.blocks.anchored().as_deref(), Some(&*scene.a));
    assert_eq!(model.app.body_scroll, 0, "the end of the pane");
    seen_first(model, &scene.a, "selected");
    assert!(text(model).contains("读取中"), "{}", text(model));
    scene
}

fn scene() -> Scene {
    scene_in((100, 40), 24)
}

impl Scene {
    /// The answer for the block below comes. Its lines are more rows than there were above the selected block.
    fn late(&mut self) {
        self.gate.let_go();
        arrives(&mut self.model, &self.b);
    }

    fn enter(&mut self) {
        self.model.app.key(key(KeyCode::Enter));
    }

    fn keeps(&self, what: &str) -> usize {
        seen_first(&self.model, &self.a, what)
    }
}

/// T05-VIEW-1 as CI saw it, in every order: the block below grows, then the selected one by Enter; the other way round;
/// both between two frames. The first row stays, and Enter on the block moves nothing above its new lines.
#[test]
fn view1_a_block_that_grows_late_leaves_the_first_row_of_the_selected_block() {
    for order in ["the block below first", "its own lines first", "one frame"] {
        let mut scene = scene();
        let before = scene.keeps(order);
        match order {
            "the block below first" => {
                scene.late();
                let held = scene.keeps("the block below grew");
                assert!(held <= before, "{order}: it went down");
                scene.enter();
                assert_eq!(scene.keeps("Enter"), held, "{order}: Enter moves nothing");
                let a = scene.a.clone();
                arrives(&mut scene.model, &a);
                assert_eq!(scene.keeps("its lines"), held, "{order}");
            }
            "its own lines first" => {
                scene.enter();
                scene.keeps("Enter");
                let a = scene.a.clone();
                arrives(&mut scene.model, &a);
                let held = scene.keeps("its lines");
                scene.late();
                assert_eq!(scene.keeps("the block below grew"), held, "{order}");
            }
            _ => {
                scene.enter();
                let a = scene.a.clone();
                scene.late();
                arrives(&mut scene.model, &a);
                assert_eq!(scene.keeps(order), top(&scene.model), "{order}");
            }
        }
        let shown = text(&scene.model);
        assert!(shown.contains("alpha 00"), "{order}:\n{shown}");
        // Painted again, and when nothing happens, it is the same screen.
        for _ in 0..3 {
            scene.model.app.poll_blocks();
            assert_eq!(text(&scene.model), shown, "{order}: idle");
        }
    }
}

/// The key that selects the block and the answer come in one round of the event loop, before a frame.
#[test]
fn view1_an_answer_between_the_key_and_its_frame_leaves_the_selected_block() {
    let mut scene = blocks_below((100, 40), 24);
    open(&mut scene.model, &scene.b);
    scene.model.app.poll_blocks();
    scene.model.draw();
    scene.model.app.key(key(KeyCode::Up));
    scene.late();
    scene.keeps("the key and the answer in one round");
}

/// V7 beside it: an event that comes in the same frame stays below the window, as before, and pushes nothing off.
#[test]
fn view1_an_event_in_the_same_frame_stays_below_the_window() {
    let mut scene = scene();
    scene.late();
    rows(&mut scene.model, 3);
    let newest = scene.model.log.len() as i64;
    assert_eq!(scene.keeps("grown, and three events"), top(&scene.model));
    assert!(!numbers(&scene.model).contains(&newest), "it is below");
    // One more alone moves nothing.
    let shown = text(&scene.model);
    let list = |shown: &str| {
        // Below the bar, which names the mode.
        let rows = shown.lines().skip(1);
        let rows = rows.take_while(|row| !row.contains("焦点"));
        rows.map(str::to_owned).collect::<Vec<_>>()
    };
    rows(&mut scene.model, 1);
    assert_eq!(list(&text(&scene.model)), list(&shown), "one more event");
}

/// A block selected with the mouse while the keys are the editor's: the pane follows new events, as before. They push the
/// block off, the growth of a block does not.
#[test]
fn view1_new_events_push_a_clicked_block_off_and_a_late_answer_does_not() {
    let clicked = || {
        let mut scene = blocks_below((100, 40), 24);
        scene.model.draw();
        let (a, b) = (scene.a.clone(), scene.b.clone());
        press(&mut scene.model.app, &b);
        press(&mut scene.model.app, &b);
        assert!(scene.model.app.blocks.is_expanded(&b));
        scene.model.app.poll_blocks();
        scene.model.draw();
        press(&mut scene.model.app, &a);
        assert_eq!(scene.model.app.blocks.anchored(), Some(a));
        assert_ne!(scene.model.app.stack.last(), Some(&Layer::Body));
        scene
    };
    let mut scene = clicked();
    let before = scene.keeps("clicked");
    // The rows above it leave first, one with each event, then the block does.
    let above = before - top(&scene.model);
    let mut events = 0;
    while let Some(at) = first(&scene.model, &scene.a) {
        assert_eq!(at, before - events, "the pane follows each event");
        rows(&mut scene.model, 1);
        events += 1;
        assert!(events <= above + 1, "the events go on");
    }
    assert!(events > 1);
    let newest = scene.model.log.len() as i64;
    assert_eq!(numbers(&scene.model).last(), Some(&newest));
    // It is off the screen: the answer now brings nobody back to it.
    scene.late();
    assert_eq!(first(&scene.model, &scene.a), None);
    let shown = text(&scene.model);
    assert!(shown.contains("beta 11"), "the end of the pane:\n{shown}");
    // The answer comes while it is there.
    let mut scene = clicked();
    scene.keeps("clicked");
    scene.late();
    let held = scene.keeps("the block below grew");
    assert_eq!(held, top(&scene.model));
    // A click on another block that is on the screen moves nothing: the second press of a pair finds the same row.
    let shown = text(&scene.model);
    let b = scene.b.clone();
    press(&mut scene.model.app, &b);
    let there = |shown: &str| {
        let rows = shown.lines().map(said);
        rows.collect::<Vec<_>>()
    };
    assert_eq!(there(&text(&scene.model)), there(&shown), "a click");
    let a = scene.a.clone();
    press(&mut scene.model.app, &a);
    // The next event goes its way: the pane is at its end again.
    rows(&mut scene.model, 1);
    let newest = scene.model.log.len() as i64;
    assert_eq!(numbers(&scene.model).last(), Some(&newest));
    assert_eq!(first(&scene.model, &scene.a), None);
}

/// Space after it is the screen before Enter, to the letter.
#[test]
fn view1_the_folded_block_leaves_the_screen_as_it_was() {
    for late in [false, true] {
        let mut scene = scene();
        if late {
            scene.late();
        }
        let before = text(&scene.model);
        scene.enter();
        let a = scene.a.clone();
        arrives(&mut scene.model, &a);
        scene.keeps("opened");
        scene.model.app.key(key(KeyCode::Char(' ')));
        scene.model.app.poll_blocks();
        assert_eq!(text(&scene.model), before, "late: {late}");
    }
}

/// A selected block taller than the window: its first row is the first of the list.
#[test]
fn view1_a_block_taller_than_the_window_shows_its_first_row() {
    let mut scene = scene_in((100, 16), 1);
    scene.enter();
    let a = scene.a.clone();
    arrives(&mut scene.model, &a);
    scene.keeps("its own lines");
    scene.late();
    assert_eq!(scene.keeps("the block below"), top(&scene.model));
    assert!(text(&scene.model).contains("alpha 00"));
}

/// With an open question at the bottom of the pane.
#[test]
fn view1_an_open_question_changes_nothing_of_it() {
    let question = json!({"run_id":"R","state":"RUNNING","projection":{"mode":"AUTO","questions":[
        {"question_id":"q","text":"which one","choices":[
            {"choice_id":"a","label":"the first"},{"choice_id":"b","label":"the second"}]}]}});
    let mut scene = scene_in((100, 40), 16);
    scene.model.app.projection(&question);
    scene.keeps("the question came");
    assert!(text(&scene.model).contains("the second"));
    scene.late();
    scene.keeps("the block below grew");
    let shown = text(&scene.model);
    assert!(shown.contains("which one") && shown.contains("the second"));
    scene.enter();
    let a = scene.a.clone();
    arrives(&mut scene.model, &a);
    scene.keeps("its own lines");
}

/// What grows is the latest text of the user, open at the bottom of a large pane: the list above it gets smaller.
#[test]
fn view1_the_open_text_of_the_latest_exchange_grows_late() {
    let mut model = Model::bytes(false);
    let gate = Gate::on(&mut model);
    let _opened = Opened(gate.clone());
    rows(&mut model, 60);
    let a = id_of(&lines(&mut model, "alpha"));
    rows(&mut model, 24);
    model.size = (250, 120);
    model.submit_text("gamma ".repeat(3000));
    let (exchange, command) = {
        let text = model.texts.last().expect("text");
        (text.exchange.clone(), text.command.clone())
    };
    answered(&mut model.app, &exchange, &command);
    let echo = model.echo().expect("its echo");
    gate.hold(&echo);
    model.app.event(&echo);
    let own = block(&command);
    open(&mut model, &own);
    model.app.poll_blocks();
    select(&mut model, &a);
    model.app.poll_blocks();
    assert_eq!(model.app.body_scroll, 0);
    seen_first(&model, &a, "selected");
    let room = |model: &Model| model.app.frame_body.borrow().reveal.room;
    let before = (room(&model), top(&model));
    assert!(text(&model).contains("读取中"), "{}", text(&model));
    gate.let_go();
    arrives(&mut model, &own);
    assert_eq!(
        seen_first(&model, &a, "the text below grew"),
        top(&model),
        "the list got smaller"
    );
    assert!(room(&model) < before.0, "{before:?}");
}

/// The page keys go on from what is on the screen: no row is skipped and no page is shown twice, before the answer, between
/// and after it. The reader's own way to the end ends the hold until a block is selected again.
#[test]
fn view1_page_keys_go_on_from_the_place_that_was_kept() {
    let mut scene = scene();
    scene.late();
    assert_eq!(scene.keeps("grown"), top(&scene.model));
    let a = scene
        .model
        .log
        .iter()
        .find(|e| e["payload"]["block_id"].as_str() == Some(&*scene.a));
    let a = a.expect("its event")["seq"].as_i64().expect("seq");
    let held = text(&scene.model);
    assert_eq!(numbers(&scene.model).first(), Some(&a));
    scene.model.app.key(key(KeyCode::PageUp));
    assert_eq!(
        numbers(&scene.model).last(),
        Some(&(a - 1)),
        "the page above"
    );
    scene.model.app.key(key(KeyCode::PageDown));
    assert_eq!(text(&scene.model), held, "and back");
    // Both keys in one read, before a frame.
    scene.model.app.key(key(KeyCode::PageUp));
    scene.model.app.key(key(KeyCode::PageDown));
    assert_eq!(text(&scene.model), held, "both in one read");
    let last = scene.model.draw();
    let last = last.iter().rfind(|row| row.contains("beta ")).cloned();
    let last = last.expect("a line of the block below");
    scene.model.app.key(key(KeyCode::PageDown));
    let shown = text(&scene.model);
    assert!(shown.contains("beta 11"), "the end:\n{shown}");
    assert!(shown.contains(last.trim()), "no line is skipped:\n{shown}");
    assert_eq!(first(&scene.model, &scene.a), None);
    // At the end the reader's way stands, also when more comes.
    for _ in 0..3 {
        scene.model.app.poll_blocks();
        assert_eq!(text(&scene.model), shown);
    }
    rows(&mut scene.model, 1);
    assert_eq!(first(&scene.model, &scene.a), None);
    // Selected again it is held again.
    let b = scene.b.clone();
    select(&mut scene.model, &b);
    select(&mut scene.model, &scene.a.clone());
    scene.keeps("selected again");
}

/// The reader pages away and comes back to the end by a key before the answer: the pane follows its end then. One who is
/// still up there keeps the screen.
#[test]
fn view1_page_keys_before_the_late_answer() {
    let mut scene = scene();
    scene.model.app.key(key(KeyCode::PageUp));
    let away = text(&scene.model);
    assert!(scene.model.app.body_scroll > 0);
    scene.late();
    assert_eq!(text(&scene.model), away, "paged up");
    scene.model.app.key(key(KeyCode::PageDown));
    scene.model.app.key(key(KeyCode::PageDown));
    scene.model.app.key(key(KeyCode::PageDown));
    assert!(text(&scene.model).contains("beta 11"));
    let mut scene = self::scene();
    scene.model.app.key(key(KeyCode::PageUp));
    scene.model.draw();
    scene.model.app.key(key(KeyCode::PageDown));
    assert_eq!(scene.model.app.body_scroll, 0);
    scene.model.draw();
    scene.late();
    let shown = text(&scene.model);
    assert!(shown.contains("beta 11"), "the reader's end:\n{shown}");
}

/// Fullscreen and back, the Team, the Timeline and the Focus and back: the answer came meanwhile.
#[test]
fn view1_an_answer_behind_another_view_leaves_the_place() {
    type Act = fn(&mut App);
    let acts: [(&str, Act, Act); 4] = [
        (
            "fullscreen",
            |app| {
                app.key(key(KeyCode::Char('f')));
                assert!(app.blocks.fullscreen().is_some());
            },
            |app| {
                app.key(key(KeyCode::Esc));
                assert!(app.blocks.fullscreen().is_none());
            },
        ),
        (
            "the Team",
            |app| app.apply_action(Action::Team),
            |app| app.apply_action(Action::Workspace),
        ),
        (
            "the Timeline",
            |app| app.apply_action(Action::Timeline),
            |app| app.apply_action(Action::Workspace),
        ),
        (
            "the Focus",
            |app| {
                app.focus_target = Some(focus_target());
                app.apply_action(Action::Focus);
            },
            |app| app.apply_action(Action::Workspace),
        ),
    ];
    for (what, there, back) in acts {
        let mut scene = scene();
        there(&mut scene.model.app);
        scene.model.app.poll_blocks();
        scene.model.draw();
        scene.late();
        scene.model.draw();
        back(&mut scene.model.app);
        scene.model.app.poll_blocks();
        scene.keeps(what);
        for _ in 0..3 {
            scene.model.app.poll_blocks();
            scene.keeps(what);
        }
    }
}

/// The connection is lost and renewed, `missed` events later, with frames in between; the window has the whole log. The
/// three frames, each with the number of the newest event that the App has then: the last one is of the renewed list,
/// before the selected block is known again.
fn renewed(model: &mut Model, missed: usize) -> [(i64, Vec<String>); 3] {
    let had = model.log.len() as i64;
    model.app.set_connection(Some("host answered 403"));
    model.app.reset_blocks();
    let lost = model.draw();
    model.app.set_connection(None);
    let again = model.draw();
    for _ in 0..missed {
        model.filler();
    }
    installs(model, "R");
    let shown = model.draw();
    model.app.anchor_back(&Default::default());
    [(had, lost), (had, again), (had + missed as i64, shown)]
}

/// The connection is renewed while the selected block is on the screen: it comes back open, its body late. Its first row
/// stays, over the events that were missed too: the keys are in the list.
#[test]
fn view1_a_renewed_connection_and_its_late_body_leave_the_place() {
    for missed in [0, 3] {
        let mut scene = scene();
        scene.enter();
        let a = scene.a.clone();
        arrives(&mut scene.model, &a);
        scene.keeps("opened");
        let own = |e: &&Value| e["payload"]["block_id"].as_str() == Some(&*a);
        let body = scene.model.log.iter().find(own);
        let body = body.expect("its event").clone();
        scene.gate.hold(&body);
        renewed(&mut scene.model, missed);
        assert_eq!(scene.model.app.blocks.anchored(), Some(a.clone()));
        assert_eq!(scene.model.app.stack.last(), Some(&Layer::Body));
        scene.model.app.poll_blocks();
        scene.keeps("renewed, its body is waited for");
        scene.gate.let_go();
        arrives(&mut scene.model, &a);
        scene.keeps("renewed, its body is there");
        assert!(text(&scene.model).contains("alpha 00"), "{missed}");
    }
}

/// Renewed when the block had left the screen before, or when more events were missed than there is room for while the
/// keys are the editor's: the pane is at its end.
#[test]
fn view1_a_renewed_connection_brings_no_block_back_to_the_screen() {
    // Paged to the end by the reader.
    let mut scene = scene();
    scene.late();
    scene.keeps("grown");
    scene.model.app.key(key(KeyCode::PageDown));
    // More rows than a pane below it: the renewed window has the blocks there folded again.
    rows(&mut scene.model, 40);
    assert_eq!(first(&scene.model, &scene.a), None);
    renewed(&mut scene.model, 0);
    let (a, b) = (scene.a.clone(), scene.b.clone());
    assert_eq!(scene.model.app.blocks.anchored(), Some(a.clone()));
    assert_eq!(first(&scene.model, &a), None, "it was not there");
    // Clicked, the keys in the editor.
    for missed in [0, 60] {
        let mut scene = blocks_below((100, 40), 24);
        scene.model.draw();
        press(&mut scene.model.app, &a);
        press(&mut scene.model.app, &a);
        scene.gate.let_go();
        arrives(&mut scene.model, &a);
        scene.keeps("opened with the mouse");
        assert_ne!(scene.model.app.stack.last(), Some(&Layer::Body));
        renewed(&mut scene.model, missed);
        let newest = scene.model.log.len() as i64;
        arrives(&mut scene.model, &a);
        if missed == 0 {
            scene.keeps("nothing was missed");
        } else {
            assert_eq!(first(&scene.model, &a), None, "the pane follows");
            assert_eq!(numbers(&scene.model).last(), Some(&newest));
        }
        assert!(scene.model.app.blocks.knows(&b));
    }
}

/// The App opens the Timeline and the first answer of the host has not come.
fn timeline(model: &mut Model) {
    model.app.apply_action(Action::Timeline);
    assert!(model.app.timeline_active());
    model.draw();
}

fn guards(model: &Model) -> (bool, bool) {
    let tx = &model.app.transcript;
    (tx.opening.is_some(), tx.refused.is_some())
}

/// R-581: a page key in the Timeline moves the place that the panes share, before the first answer came too: what the
/// opening of the Workspace's block protected ends with that one step. A key that leaves the place ends nothing.
#[test]
fn view1_r581_one_page_key_of_the_timeline_is_one_step() {
    for code in [KeyCode::PageDown, KeyCode::PageUp] {
        let (mut model, _, _) = refused_opening();
        assert!(model.app.body_scroll > 0);
        timeline(&mut model);
        assert_eq!(guards(&model), (true, true));
        let place = (model.app.body_scroll, model.app.scroll_doc);
        model.app.key(key(code));
        assert_ne!((model.app.body_scroll, model.app.scroll_doc), place);
        assert_eq!(guards(&model), (false, false), "{code:?}: the place moved");
        model.draw();
        model.app.key(key(KeyCode::Esc));
        assert!(!model.app.timeline_active());
        model.draw();
        assert_eq!(guards(&model), (false, false), "{code:?}: back");
    }
    // At the end of both panes the key moves nothing.
    let mut model = Model::bytes(false);
    for _ in 0..80 {
        assert!(model.step('k'));
    }
    let event = model.message("A".repeat(3 * BIG));
    let id = id_of(&event);
    model.live(&event);
    summary(&mut model, 1_200_000);
    open(&mut model, &id);
    model.polls();
    model.draw();
    assert_eq!((model.app.body_scroll, guards(&model).0), (0, true));
    timeline(&mut model);
    model.app.key(key(KeyCode::PageDown));
    assert_eq!(model.app.body_scroll, 0);
    assert!(guards(&model).0, "nothing moved");
}

/// A Focus in one pane: the block `m3` of its page was opened and refused, an older page was asked for before, and the block
/// may cover the pane. The answer to that page.
struct FocusScene {
    model: Model,
    id: String,
    query: crate::focus::FocusQuery,
    seek: crate::focus::Seek,
}

fn focus_items(seq: i64, id: &str, more: bool, h: usize) -> crate::focus::FocusView {
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(json!({
        "items":[{"seq":seq,"run_id":"R","level":"agent","event_id":format!("E{seq}"),"kind":"public.message",
            "role":"developer","role_epoch":1,"attempt_id":"A","session_id":"S1","block_id":id,"summary":"shown here",
            "refs":[]}],
        "watermark":h,"next_cursor":more.then_some("more")}))
    .expect("page");
    let mut view = crate::focus::fold_focus_pages(std::slice::from_ref(&page), Some("A"))
        .expect("a page of the Focus");
    view.edges = crate::focus::Edges::from_page(&page, None);
    view
}

fn focus_scene() -> FocusScene {
    let mut model = Model::bytes(false);
    model.size = (90, 40);
    let event = model.message("x".repeat(4 * BIG - 20_000));
    let id = id_of(&event);
    model.live(&event);
    let flood = model.flood();
    model.live(&flood);
    for _ in 0..54 {
        assert!(model.step('k'));
    }
    model.app.focus_target = Some(focus_target());
    model.app.apply_action(Action::Focus);
    let query = model.app.take_pending_focus_read().expect("the first page");
    let view = focus_items(3, &id, true, model.log.len());
    model.app.accept_focus_page(&query, None, Ok(view));
    model.draw();
    select(&mut model, &id);
    model.draw();
    for _ in 0..8 {
        model.app.key(key(KeyCode::PageUp));
        model.draw();
        if model.app.focus_seek.is_some() {
            break;
        }
    }
    let query = model
        .app
        .take_pending_focus_read()
        .expect("a page is asked");
    let seek = model.app.focus_seek.take().expect("the page's side");
    assert!(seek.older);
    assert!(model.app.focus_room.get().is_none(), "one pane");
    select(&mut model, &id);
    model.draw();
    model.app.key(key(KeyCode::Enter));
    model.polls();
    model.draw();
    model.polls();
    assert!(
        text(&model).contains("没有空间读取正文"),
        "{}",
        text(&model)
    );
    assert_eq!(guards(&model), (true, true));
    assert!(model.app.body_scroll > 0);
    FocusScene {
        model,
        id,
        query,
        seek,
    }
}

impl FocusScene {
    fn answer(&mut self, page: bool) {
        let h = self.model.log.len();
        let answer = if page {
            Ok(focus_items(2, &block("C0"), false, h))
        } else {
            Err("LATE FOCUS".to_owned())
        };
        let app = &mut self.model.app;
        app.accept_focus_page(&self.query, Some(&self.seek), answer);
    }
}

/// R-450: a page for the Focus that comes while a fullscreen block covers it changes the page's own data. The place and what
/// the opening protects stay until the Focus is seen again. Then it is as if the page had come at that moment.
#[test]
fn view1_r450_a_page_for_a_covered_focus_moves_the_place_when_it_is_seen() {
    for page in [true, false] {
        let mut late = focus_scene();
        // Too large for what else has to stay, also in fullscreen: the latest text and the block's own event.
        late.model.app.key(key(KeyCode::Char('f')));
        assert_eq!(late.model.app.blocks.fullscreen(), Some(&*late.id));
        let screen = late.model.draw();
        let place = |m: &Model| (m.app.body_scroll, m.app.scroll_doc, m.app.reading_bounds());
        let before = (place(&late.model), guards(&late.model));
        late.answer(page);
        assert_eq!(
            (place(&late.model), guards(&late.model)),
            before,
            "page: {page}, behind the block"
        );
        assert_eq!(late.model.draw(), screen, "nothing is seen of it");
        late.model.app.key(key(KeyCode::Esc));
        // The other order: the block leaves the pane, then the page comes.
        let mut control = focus_scene();
        control.model.app.key(key(KeyCode::Char('f')));
        control.model.draw();
        control.model.app.key(key(KeyCode::Esc));
        control.answer(page);
        assert_eq!(late.model.app.body_scroll, control.model.app.body_scroll);
        assert_eq!(guards(&late.model), (false, false), "it moved now");
        assert_eq!(late.model.draw(), control.model.draw(), "page: {page}");
        for scene in [&mut late, &mut control] {
            scene.model.polls();
            scene.model.draw();
            scene.model.polls();
        }
        assert_eq!(late.model.draw(), control.model.draw(), "page: {page}");
    }
}

/// R-450: the reader leaves the Focus behind the block: the page asks nothing of the Workspace's place.
#[test]
fn view1_r450_a_focus_that_is_left_asks_for_no_place() {
    let mut scene = focus_scene();
    scene.model.app.key(key(KeyCode::Char('f')));
    scene.model.draw();
    let place = scene.model.app.body_scroll;
    scene.answer(true);
    scene.model.app.apply_action(Action::Workspace);
    scene.model.draw();
    scene.model.app.key(key(KeyCode::Esc));
    assert!(scene.model.app.blocks.fullscreen().is_none());
    scene.model.draw();
    assert!(
        scene.model.app.body_scroll.abs_diff(place) <= 4,
        "the place"
    );
    assert!(guards(&scene.model).0, "and what is protected");
}

/// A block of 4 MiB less 20,000 bytes at the top of the screen and, `between` rows below it, a message of 16 KiB: the
/// body fits only without it. With `enter` the block was opened, which pushes the message off, and refused.
fn pushed_off(between: usize, enter: bool) -> (Model, String, String, Vec<String>) {
    let mut model = Model::bytes(false);
    let big = model.message("x".repeat(4 * BIG - 20_000));
    model.live(&big);
    for _ in 0..between {
        assert!(model.step('k'));
    }
    let other = model.flood();
    model.live(&other);
    for _ in 0..60 {
        assert!(model.step('k'));
    }
    let (id, other) = (id_of(&big), id_of(&other));
    select(&mut model, &id);
    let screen = model.draw();
    assert!(!owned(&model.app, &screen, &other).is_empty(), "beside it");
    if enter {
        model.app.key(key(KeyCode::Enter));
        model.polls();
        model.draw();
        model.polls();
        assert_eq!(guards(&model), (true, true), "refused");
    }
    (model, id, other, screen)
}

/// The window of the whole log comes with a renewed connection, or with another Run whose events have the same blocks.
fn installs(model: &mut Model, run: &str) {
    let mut events = model.log.clone();
    for event in &mut events {
        event["run_id"] = json!(run);
    }
    let mut window = window(i64::try_from(events.len()).expect("seq"), events);
    window.snapshot["run_id"] = json!(run);
    model.app.install_window(window);
}

/// R-451: the connection is renewed while an opened block waits for its body. It comes back open, and the events that were
/// on the screen before Enter are still in the window: folded, the pane is as it is when nothing was opened, without a
/// key that asks for more.
#[test]
fn view1_r451_a_renewed_connection_keeps_what_was_seen_before_enter() {
    for between in [30, 32, 33] {
        for reset in [true, false] {
            let renews = |enter: bool| {
                let (mut model, id, other, screen) = pushed_off(between, enter);
                if reset {
                    model.app.set_connection(Some("host answered 403"));
                    model.app.reset_blocks();
                    model.app.set_connection(None);
                }
                installs(&mut model, "R");
                assert!(model.app.anchor_back(&Default::default()));
                assert_eq!(model.app.blocks.is_expanded(&id), enter);
                assert!(!guards(&model).1, "the new connection may be asked again");
                model.polls();
                model.draw();
                model.polls();
                (model, other, screen)
            };
            let (mut model, other, screen) = renews(true);
            let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
            for row in &screen {
                let seq = numbered(row);
                assert!(seq.is_none_or(|seq| seqs.contains_key(&seq)), "{row}");
            }
            let known = model.app.block_view_ids().contains(&other);
            assert!(known, "{between} {reset}: {other} left");
            model.app.key(key(KeyCode::Char(' ')));
            model.polls();
            let (control, ..) = renews(false);
            assert_eq!(text(&model), text(&control), "{between} {reset}");
        }
    }
}

/// R-451: nothing of it is kept for another Run, for a block that is not brought back, or once its body came.
#[test]
fn view1_r451_what_is_kept_ends_with_the_run_the_block_and_the_body() {
    // Another Run with the same events: nothing is protected, and the opened block has its body.
    let (mut model, id, _, _) = pushed_off(32, true);
    model.app.attach("Q", "RUNNING");
    assert_eq!(guards(&model), (false, false));
    installs(&mut model, "Q");
    assert!(!model.app.anchor_back(&Default::default()));
    assert_eq!(guards(&model), (false, false), "another Run");
    // And back in the first one the block is not the one that was opened.
    model.app.attach("R", "RUNNING");
    installs(&mut model, "R");
    assert!(!model.app.anchor_back(&Default::default()));
    model.polls();
    assert_eq!(guards(&model), (false, false), "back");
    assert!(model.app.blocks.anchored().is_none());
    // The block cannot be brought back: its neighbour is selected, folded.
    let (mut model, _, _, _) = pushed_off(32, true);
    model.app.reset_blocks();
    let last = i64::try_from(model.log.len()).expect("seq");
    let events = model.log[3..].to_vec();
    model.app.install_window(window(last, events));
    assert!(!model.app.anchor_back(&Default::default()));
    let asked = model.app.take_anchor().expect("the read of its event");
    let none = json!({"items":[],"next_cursor":null});
    model.app.anchor_read(&Default::default(), &asked, Ok(none));
    model.polls();
    assert_ne!(model.app.blocks.anchored(), Some(id.clone()));
    assert_eq!(guards(&model), (false, false), "not brought back");
    // Its body came before the connection was renewed.
    let mut model = Model::bytes(false);
    let event = model.message("y".repeat(BIG));
    let id = id_of(&event);
    model.live(&event);
    open(&mut model, &id);
    model.polls();
    assert!(model.app.blocks.loaded_body(&id).is_some());
    assert_eq!(guards(&model), (false, false));
    model.app.reset_blocks();
    installs(&mut model, "R");
    assert!(model.app.anchor_back(&Default::default()));
    assert!(!guards(&model).0, "its body was there");
}

/// A block of 4 MiB less 20,000 bytes whose event is not in the window, over the 100 newest events: one, whose number is
/// given, is a message of 16 KiB with `newer` ones after it. The keys are in the list, at its end.
fn selected_outside(newer: usize) -> (Model, String, i64) {
    let mut model = Model::bytes(false);
    let huge = model.message("x".repeat(4 * BIG - 20_000));
    let id = id_of(&huge);
    model.live(&huge);
    select(&mut model, &id);
    for _ in 4..103 {
        model.filler();
    }
    let flood = model.flood()["seq"].as_i64().expect("seq");
    for _ in 0..newer {
        model.filler();
    }
    model.reconnect(100);
    let read = model.read.take().expect("its event is read by itself");
    let page = json!({"items":[huge],"next_cursor":null});
    let said = model.app.anchor_read(&Default::default(), &read, Ok(page));
    assert!(said.is_none());
    model.draw();
    assert_eq!(model.app.blocks.anchored().as_deref(), Some(&*id));
    model.body();
    (model, id, flood)
}

/// [`selected_outside`] with the reader in history, where the message of 16 KiB is on the screen, below others when there
/// are `newer` ones. Enter was refused.
fn outside_the_window(newer: usize) -> (Model, String) {
    let (mut model, id, flood) = selected_outside(newer);
    for _ in 0..8 {
        model.app.key(key(KeyCode::PageUp));
        let seen = numbers(&model);
        if newer == 0 || seen.contains(&flood) && seen[0] < flood {
            break;
        }
    }
    assert!(newer == 0 || numbers(&model)[0] < flood);
    assert!(model.app.body_scroll > 0);
    model.app.key(key(KeyCode::Enter));
    model.polls();
    model.draw();
    model.polls();
    assert!(model.app.blocks.loaded_body(&id).is_none(), "refused");
    assert!(guards(&model).0);
    (model, id)
}

/// The page keys, each with what the App asks the host for, reach every event of the log.
fn reaches_every_event(model: &mut Model) {
    let mut met = BTreeSet::new();
    let mut look = |model: &mut Model| {
        let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
        met.extend(seqs.keys().copied());
    };
    for code in [KeyCode::PageUp, KeyCode::PageDown] {
        for _ in 0..200 {
            model.app.key(key(code));
            model.polls();
            model.draw();
            if let Some(query) = model.app.history_query() {
                model.answer(&query);
                model.polls();
                model.draw();
            }
            look(model);
        }
    }
    let all: BTreeSet<_> = (1..=i64::try_from(model.log.len()).expect("seq")).collect();
    assert_eq!(met, all, "the page keys reach every event");
}

/// R-452: the opened block goes to fullscreen while older rows are read under it. Its body comes, but never for the whole
/// window: the row that was read stays, and the page keys go on from it to every event, both ways.
#[test]
fn view1_r452_a_fullscreen_body_leaves_a_row_to_page_from() {
    let (mut model, id) = outside_the_window(40);
    let place = model.app.reading_bounds().expect("a reader").0;
    model.app.key(key(KeyCode::Char('f')));
    model.polls();
    model.draw();
    model.polls();
    let loaded = model.app.blocks.loaded_body(&id).map(str::len);
    assert_eq!(loaded, Some(4 * BIG - 20_000), "in fullscreen it is read");
    assert!(
        model.app.transcript.has(place),
        "#{place} was read under it"
    );
    model.app.key(key(KeyCode::Esc));
    model.polls();
    assert!(numbers(&model).contains(&place), "{}", text(&model));
    model.app.key(key(KeyCode::Char(' ')));
    model.polls();
    model.draw();
    reaches_every_event(&mut model);
}

/// R-452: no room is left beside the row that is read: the block says so with the ordinary words and takes nothing.
#[test]
fn view1_r452_a_fullscreen_body_without_room_is_refused_in_words() {
    let (mut model, id) = outside_the_window(0);
    let before = window_of(&model);
    model.app.key(key(KeyCode::Char('f')));
    model.polls();
    let shown = text(&model);
    model.polls();
    assert_eq!(model.app.blocks.fullscreen(), Some(&*id));
    assert!(model.app.blocks.loaded_body(&id).is_none());
    assert!(
        shown.contains("没有空间读取正文：需要 4174304 字节"),
        "{shown}"
    );
    assert_eq!(window_of(&model), before, "nothing leaves");
    model.app.key(key(KeyCode::Esc));
    model.app.key(key(KeyCode::Char(' ')));
    model.polls();
    model.draw();
    assert!(model.app.block_view_ids().contains(&"m103".to_owned()));
    reaches_every_event(&mut model);
}

/// R-452 for a reader at the end of the pane: the body comes, and the window is not empty after it.
#[test]
fn view1_r452_a_fullscreen_body_at_the_end_leaves_a_row_to_page_from() {
    let (mut model, id, _) = selected_outside(40);
    model.app.key(key(KeyCode::Char('f')));
    model.polls();
    model.draw();
    model.polls();
    assert!(model.app.blocks.loaded_body(&id).is_some(), "it is read");
    let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
    assert!(!seqs.is_empty(), "one event stays");
    model.app.key(key(KeyCode::Esc));
    model.polls();
    model.draw();
    model.app.key(key(KeyCode::Char(' ')));
    model.polls();
    reaches_every_event(&mut model);
}

/// R-452 at its edge: a window without an event has none to keep. The body comes, or is refused in words beside a text
/// sent from here.
#[test]
fn view1_r452_a_window_without_an_event_has_none_to_keep() {
    for sent in [false, true] {
        let mut model = Model::bytes(false);
        let event = model.message("z".repeat(3 * BIG + 900_000));
        let id = id_of(&event);
        model.live(&event);
        if sent {
            model.submit_text("s".repeat(BIG));
            let text = model.texts.last().expect("text");
            let (exchange, command) = (text.exchange.clone(), text.command.clone());
            answered(&mut model.app, &exchange, &command);
        }
        select(&mut model, &id);
        let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
        let all: Vec<i64> = seqs.keys().copied().collect();
        for seq in all {
            model.app.evict_transcript_seq(seq);
        }
        let seqs = &model.app.run.as_ref().expect("run").folded.seqs;
        assert!(seqs.is_empty(), "no event is left");
        assert!(model.app.blocks.knows(&id), "the selected block is kept");
        model.app.key(key(KeyCode::Char('f')));
        model.polls();
        model.draw();
        model.polls();
        assert_eq!(model.app.blocks.fullscreen(), Some(&*id));
        let shown = text(&model);
        assert_eq!(model.app.blocks.loaded_body(&id).is_none(), sent, "{shown}");
        assert_eq!(shown.contains("没有空间读取正文"), sent, "{shown}");
    }
}

// DC-VIEW-1 Amendment 2 (T07S5B-R-600 to R-604): the reviewer's five sequences, then the matrix of the rule.

/// The host of a [`Gate`] that answers the first read of a body with 503.
#[derive(Debug)]
struct Busy {
    host: Arc<Host>,
    first: std::sync::atomic::AtomicBool,
}

impl blocks::SegmentFetch for Busy {
    fn range(
        &self,
        segment: &crate::artifact::BodySegment,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, crate::block_cache::ReaderError> {
        if self.first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::block_cache::ReaderError {
                kind: crate::block_cache::ReaderErrorKind::DbBusy,
                detail: "503 DB_BUSY".to_owned(),
            });
        }
        self.host.range(segment, start, end)
    }

    fn immediate(&self) -> bool {
        true
    }
}

impl Busy {
    fn on(model: &mut Model) {
        model.app.set_block_fetch(Arc::new(Self {
            host: model.host.clone(),
            first: true.into(),
        }));
    }
}

/// The part of the message `id` from the byte `at` on, by reference.
fn part(model: &mut Model, id: &str, at: usize, body: &str, last: bool) -> Value {
    let seq = i64::try_from(model.log.len()).expect("seq") + 1;
    let payload = json!({"speaker":"assistant","role":"cto","block_id":id,"stream":"text",
        "first_offset":at,"complete":last});
    let mut event = event(seq, "public.message", payload);
    model.by_reference(&mut event, body.to_owned());
    let event = model.record(event);
    model.app.event(&event);
    event
}

fn enter(model: &mut Model) {
    model.app.key(key(KeyCode::Enter));
    model.polls();
}

/// The wheel over the block `over`, or beside every block.
fn wheel(model: &mut Model, up: bool, over: Option<&str>) {
    use ratatui::crossterm::event::MouseEventKind;
    let at = {
        let frame = model.app.frame_body.borrow();
        let own = |(_, id): &&(Rect, String)| over == Some(id.as_str());
        let hit = frame.hits.iter().find(own).map(|(at, _)| (at.x, at.y));
        // The last row of the screen is none of the pane.
        hit.or(over.is_none().then_some((1, model.size.1 - 1)))
    };
    let (column, row) = at.expect("a row of the block");
    let kind = if up {
        MouseEventKind::ScrollUp
    } else {
        MouseEventKind::ScrollDown
    };
    let event = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    model.app.dispatch(Input::Mouse(event, Instant::now()));
}

/// R-600: Enter on the selected block that is the last one of the pane, again after a 503 or for the part that came
/// since, leaves its first row where it was, or at the top. The block is taller than the window; events that came while
/// it was pinned are below it or are not.
#[test]
fn view1_r600_enter_on_the_last_block_keeps_its_first_row() {
    for (below, pinned) in [(1, 0), (0, 0), (0, 1), (0, 3)] {
        let mut model = Model::bytes(false);
        model.size = (94, 16);
        Busy::on(&mut model);
        rows(&mut model, 31);
        let id = id_of(&lines(&mut model, "orchard"));
        rows(&mut model, below);
        select(&mut model, &id);
        model.draw();
        enter(&mut model);
        assert!(text(&model).contains("DB_BUSY"), "{}", text(&model));
        rows(&mut model, pinned);
        let what = format!("503, {below} rows below, {pinned} new ones");
        seen_first(&model, &id, &what);
        enter(&mut model);
        assert!(model.app.blocks.loaded_body(&id).is_some());
        assert_eq!(seen_first(&model, &id, &what), top(&model), "{what}");
        assert!(text(&model).contains("orchard 00"), "{what}");
    }
    for between in [0, 1] {
        let mut model = Model::bytes(false);
        model.size = (94, 16);
        rows(&mut model, 24);
        let head = part(&mut model, "parts", 0, "uno\n", false)["seq"].clone();
        rows(&mut model, between);
        select(&mut model, "parts");
        model.draw();
        enter(&mut model);
        model.draw();
        let tail: String = (0..42).map(|n| format!("tail {n:02}\n")).collect();
        part(&mut model, "parts", 4, &tail, true);
        model.polls();
        let shown = numbers(&model);
        assert!(shown.contains(&head.as_i64().expect("seq")), "{shown:?}");
        enter(&mut model);
        assert!(model.app.blocks.loaded_body("parts").is_some());
        let shown = text(&model);
        let head = format!("#{head} public.message");
        assert!(shown.contains(&head), "{between} rows between:\n{shown}");
    }
}

/// The host's first page of the Timeline, 99 rows, came after the reader had left it; they go there again.
fn timeline_list(model: &mut Model) {
    model.app.apply_action(Action::Timeline);
    let query = model.app.take_pending_timeline_read().expect("a read");
    model.draw();
    model.app.key(key(KeyCode::Esc));
    let items: Vec<_> = (4..=102)
        .map(|n| {
            json!({"seq":n,"run_id":"R","block_id":format!("b{n}"),"kind":"run.mode_changed",
            "summary":format!("record {n}"),"refs":[]})
        })
        .collect();
    let page: hoh_core::persistence::TimelinePage =
        serde_json::from_value(json!({"items":items,"watermark":143,"next_cursor":null}))
            .expect("page");
    let fold = crate::timeline::TimelineFold::from_snapshot(&[page]).expect("fold");
    model.app.apply_timeline_read(&query, Ok(fold));
    model.app.apply_action(Action::Timeline);
    model.draw();
}

/// R-601: the wheel in the Timeline moves the place that the panes share, as its page key does: what the opening
/// protected ends, and the block is read.
#[test]
fn view1_r601_the_wheel_in_the_timeline_is_a_step() {
    for keyed in [true, false] {
        let (mut model, id) = outside_the_window(40);
        timeline_list(&mut model);
        assert_eq!(guards(&model), (true, true));
        assert!(model.app.body_scroll > 0);
        for _ in 0..3 {
            if keyed {
                model.app.key(key(KeyCode::PageDown));
            } else {
                wheel(&mut model, false, None);
            }
            model.draw();
        }
        assert_eq!(model.app.body_scroll, 0, "keyed: {keyed}");
        assert_eq!(guards(&model), (false, false), "keyed: {keyed}");
        model.app.key(key(KeyCode::Esc));
        for _ in 0..2 {
            model.draw();
            model.polls();
        }
        let loaded = model.app.blocks.loaded_body(&id).is_some();
        assert!(loaded, "keyed: {keyed}:\n{}", text(&model));
    }
}

/// An input was delivered to `attempt`: the Focus of that attempt is read again. The read that is asked.
fn delivered(scene: &mut FocusScene, attempt: &str) -> Option<crate::focus::FocusQuery> {
    let payload = json!({"input_id":"I1","from":"QUEUED","to":"DELIVERED","attempt_id":attempt});
    let event = scene.model.commit("input.delivered", payload);
    scene.model.app.event(&event);
    scene.model.app.take_pending_focus_read()
}

/// R-602: a refresh of the same target, asked after the page for the covered Focus was accepted, does not take the place
/// that page waits for. One for another attempt asks nothing.
#[test]
fn view1_r602_a_refresh_keeps_the_place_that_waits_for_the_focus() {
    for attempt in ["A", "B"] {
        let mut late = focus_scene();
        late.model.app.key(key(KeyCode::Char('f')));
        late.model.draw();
        let place = late.model.app.body_scroll;
        late.answer(true);
        let asked = delivered(&mut late, attempt);
        assert_eq!(asked.is_some(), attempt == "A");
        late.model.draw();
        assert_eq!(late.model.app.body_scroll, place, "{attempt}: covered");
        assert_eq!(guards(&late.model), (true, true), "{attempt}: covered");
        late.model.app.key(key(KeyCode::Esc));
        assert_eq!(late.model.app.body_scroll, 0, "{attempt}: the page's place");
        assert_eq!(guards(&late.model), (false, false), "{attempt}");
        // It is used once.
        late.model.app.key(key(KeyCode::Char(' ')));
        late.model.draw();
        late.model.app.key(key(KeyCode::PageUp));
        let moved = late.model.app.body_scroll;
        assert!(moved > 0);
        late.model.polls();
        late.model.draw();
        late.model.polls();
        assert_eq!(late.model.app.body_scroll, moved, "{attempt}: used once");
    }
}

/// R-602: another target, the reader's own new opening of the Focus and leaving it end the place that waits.
#[test]
fn view1_r602_another_target_a_new_opening_and_leaving_end_the_place_that_waits() {
    type Act = fn(&mut App);
    let acts: [(&str, Act); 5] = [
        ("another target", |app| {
            app.focus_target.as_mut().expect("a target").attempt_id = Some("B".to_owned());
        }),
        ("the session", |app| app.apply_action(Action::FocusSession)),
        ("opened again", |app| app.apply_action(Action::Focus)),
        ("left", |app| app.apply_action(Action::Workspace)),
        ("left and opened again", |app| {
            app.apply_action(Action::Workspace);
            app.apply_action(Action::Focus);
        }),
    ];
    for (what, act) in acts {
        // The same with a page that asks for no place: a refresh has the same rows.
        let ends = |waits: bool| {
            let mut scene = focus_scene();
            scene.model.app.key(key(KeyCode::Char('f')));
            scene.model.draw();
            if waits {
                scene.answer(true);
            } else {
                let view = focus_items(2, &block("C0"), false, scene.model.log.len());
                let app = &mut scene.model.app;
                app.accept_focus_page(&scene.query, None, Ok(view));
            }
            act(&mut scene.model.app);
            scene.model.draw();
            scene.model.app.key(key(KeyCode::Esc));
            assert!(scene.model.app.blocks.fullscreen().is_none(), "{what}");
            (place(&scene.model), guards(&scene.model))
        };
        assert_eq!(ends(true), ends(false), "{what}");
        assert!(ends(true).1.0, "{what}");
    }
}

/// The connection is renewed while a block waits for its body; its event, #3, is not in the window that comes and is read
/// by itself. That read.
fn waits_for_its_event(model: &mut Model) -> transcript::Bookmark {
    model.app.reset_blocks();
    let last = i64::try_from(model.log.len()).expect("seq");
    let mut window = window(last, model.log[3..].to_vec());
    window.older = true;
    model.app.install_window(window);
    assert!(!model.app.anchor_back(&Default::default()));
    model.app.take_anchor().expect("the read of its event")
}

/// The answer to that read: the event, #3.
fn its_event(model: &mut Model, asked: &transcript::Bookmark) {
    let page = json!({"items":[model.log[2].clone()],"next_cursor":null,"watermark":3});
    let said = model
        .app
        .anchor_read(&Default::default(), asked, Ok(page))
        .map(|failure| failure.message);
    assert_eq!(said, None);
}

/// R-603: the same Run attached again is a renewed connection too: what the opening protects comes back with the block,
/// unless the reader moved.
#[test]
fn view1_r603_the_same_run_attached_again_keeps_the_opening() {
    for moved in [false, true] {
        let (mut model, id, _, _) = pushed_off(32, true);
        model.app.attach("R", "RUNNING");
        if moved {
            model.app.end_opening();
        }
        installs(&mut model, "R");
        assert!(model.app.anchor_back(&Default::default()));
        assert_eq!(model.app.blocks.anchored(), Some(id));
        assert_eq!(guards(&model), (!moved, false), "moved: {moved}");
    }
}

/// R-603: the reader went to the end while the event of the block was read. The answer brings the block back, but not
/// what its opening protected before: it is read, as when the reader goes there after the answer.
#[test]
fn view1_r603_what_the_reader_left_is_not_brought_back_by_a_late_answer() {
    for moved in ["not", "before the answer", "after it"] {
        for keyed in [false, true] {
            let (mut model, id, _, _) = pushed_off(31, true);
            while model.log.len() < 103 {
                model.filler();
            }
            let asked = waits_for_its_event(&mut model);
            model.draw();
            let away = |model: &mut Model| {
                for _ in 0..10 {
                    if keyed {
                        model.app.scroll_body(false);
                    } else {
                        wheel(model, false, None);
                    }
                    model.draw();
                }
                assert_eq!(model.app.body_scroll, 0);
            };
            if moved == "before the answer" {
                away(&mut model);
            }
            its_event(&mut model, &asked);
            assert_eq!(model.app.blocks.anchored(), Some(id.clone()));
            assert_eq!(
                guards(&model).0,
                moved != "before the answer",
                "{moved}, keyed: {keyed}"
            );
            model.draw();
            if moved == "after it" {
                away(&mut model);
            }
            for _ in 0..2 {
                model.polls();
                model.draw();
            }
            let loaded = model.app.blocks.loaded_body(&id).is_some();
            assert_eq!(loaded, moved != "not", "{moved}:\n{}", text(&model));
        }
    }
}

/// R-603 for V8: the first row of the block was on the screen at the end of the pane when the connection was lost. A
/// reader who went to the end by a key, or sent a text, before the block is known again stays there.
#[test]
fn view1_r603_a_reader_at_the_end_is_not_taken_back_to_the_block() {
    type Act = fn(&mut Model);
    let acts: [(&str, bool, Act); 5] = [
        ("nothing", true, |_| ()),
        ("PageDown", false, |m| {
            m.app.scroll_body(true);
            m.app.scroll_body(false);
        }),
        // R-801: at the end of the list it moves nothing.
        ("PageDown alone", true, |m| {
            let shown = m.draw();
            m.app.scroll_body(false);
            assert_eq!(m.draw(), shown);
        }),
        ("up and down", false, |m| {
            m.app.scroll_body(true);
            m.draw();
            m.app.scroll_body(false);
        }),
        ("a text", false, |m| {
            m.app.paste("ab");
            m.app.key(key(KeyCode::Enter));
        }),
    ];
    for (what, back, act) in acts {
        let mut scene = scene();
        scene.late();
        scene.keeps("grown");
        scene.model.app.reset_blocks();
        scene.model.draw();
        act(&mut scene.model);
        scene.model.draw();
        // More was missed than the pane has rows.
        for _ in 0..40 {
            scene.model.filler();
        }
        installs(&mut scene.model, "R");
        assert!(scene.model.app.anchor_back(&Default::default()), "{what}");
        assert_eq!(scene.model.app.blocks.anchored(), Some(scene.a.clone()));
        let shown = text(&scene.model);
        let there = first(&scene.model, &scene.a).is_some();
        assert_eq!(there, back, "{what}:\n{shown}");
    }
}

/// R-604: End in the list, the selected block folded, goes to the end from a window that was kept over it, as PageDown
/// does. In an open block it is the block's own key; where nothing is kept it does what it did.
#[test]
fn view1_r604_end_lets_a_kept_window_go() {
    for code in [KeyCode::PageDown, KeyCode::End] {
        let mut scene = scene_in((96, 27), 10);
        scene.late();
        assert_eq!(scene.keeps("grown"), top(&scene.model));
        assert!(!text(&scene.model).contains("beta 11"));
        for _ in 0..2 {
            scene.model.app.key(key(code));
            scene.model.draw();
        }
        let shown = text(&scene.model);
        assert!(shown.contains("beta 11"), "{code:?}:\n{shown}");
        // The reader's end stands when more comes.
        rows(&mut scene.model, 1);
        let shown = text(&scene.model);
        assert_eq!(first(&scene.model, &scene.a), None, "{code:?}:\n{shown}");
    }
    // In an open block, and from there Home.
    let mut scene = scene_in((96, 27), 10);
    scene.enter();
    let a = scene.a.clone();
    arrives(&mut scene.model, &a);
    scene.late();
    let start = text(&scene.model);
    assert!(start.contains("alpha 00"), "{start}");
    scene.model.app.key(key(KeyCode::End));
    let shown = text(&scene.model);
    assert!(shown.contains("alpha 59"), "{shown}");
    scene.model.app.key(key(KeyCode::Home));
    assert_eq!(text(&scene.model), start);
    // Away from the end it moves nothing.
    let mut scene = self::scene();
    scene.model.app.key(key(KeyCode::PageUp));
    let shown = text(&scene.model);
    scene.model.app.key(key(KeyCode::End));
    assert_eq!(text(&scene.model), shown);
}

/// VIEW1-STOP-1: the first row of a tall last block stays, so its end is reached by keys: End goes to the end of the
/// open block's text, and once that is shown to the end of the list, where what follows the text is.
#[test]
fn view1_stop1_end_goes_on_from_the_end_of_the_block_to_the_end_of_the_list() {
    let mut scene = scene_in((96, 27), 10);
    scene.enter();
    let a = scene.a.clone();
    arrives(&mut scene.model, &a);
    scene.late();
    assert!(text(&scene.model).contains("alpha 00"));
    scene.model.app.key(key(KeyCode::End));
    let shown = text(&scene.model);
    assert!(shown.contains("alpha 59"), "{shown}");
    assert!(!shown.contains("beta 11"), "{shown}");
    assert_eq!(scene.keeps("the end of its text"), top(&scene.model));
    scene.model.app.key(key(KeyCode::End));
    let shown = text(&scene.model);
    assert!(shown.contains("beta 11"), "{shown}");
    // Home is the block's again, and one more End its end.
    scene.model.app.key(key(KeyCode::Home));
    scene.model.app.key(key(KeyCode::End));
    assert_eq!(scene.model.app.blocks.anchored(), Some(a));
}

/// The body of the open block is still read: End waits for it as before, the list does not move.
#[test]
fn view1_stop1_end_does_not_leave_a_block_whose_body_is_not_here() {
    let mut scene = scene_in((96, 27), 10);
    scene.late();
    scene.enter();
    let start = text(&scene.model);
    assert!(start.contains("读取中"), "{start}");
    for _ in 0..2 {
        scene.model.app.key(key(KeyCode::End));
        assert_eq!(text(&scene.model), start);
    }
}

// T07S5B-R-650 to R-655 (Amendment 4, V9), R-700 to R-703 (Amendment 5): what the last painted frame decides.

/// The selected block, open and read, with `below` new rows since. Its lines are `page <n>`.
fn opened(size: (u16, u16), before: usize, below: usize) -> (Model, String) {
    let mut model = Model::bytes(false);
    model.size = size;
    rows(&mut model, before);
    let id = id_of(&lines(&mut model, "page"));
    select(&mut model, &id);
    model.draw();
    enter(&mut model);
    arrives(&mut model, &id);
    model.draw();
    rows(&mut model, below);
    let shown = text(&model);
    assert!(shown.contains("page 00"), "{size:?}, {below}:\n{shown}");
    (model, id)
}

/// The lines of its body that are on the screen.
fn lines_seen(model: &Model) -> Vec<usize> {
    let shown = text(model);
    let seen = (0..60).filter(|n| shown.contains(&format!("page {n:02}")));
    seen.collect()
}

fn newest(model: &Model) -> bool {
    text(model).contains(&format!("#{} run.mode_changed", model.log.len()))
}

/// R-650: the Timeline is the pane that is drawn, whatever block is open under it: it pages by key and by wheel.
#[test]
fn view1_r650_a_timeline_over_a_fullscreen_block_pages() {
    for (full, keyed) in [(false, true), (false, false), (true, true), (true, false)] {
        let (mut model, _) = opened((96, 26), 33, 0);
        if full {
            model.app.key(key(KeyCode::Char('f')));
            assert!(text(&model).contains("全屏 "));
        }
        model.app.apply_action(Action::Timeline);
        let query = model.app.take_pending_timeline_read().expect("a read");
        model.draw();
        let items: Vec<_> = (2..=34)
            .map(|n| {
                json!({"seq":n,"run_id":"R","block_id":format!("b{n}"),"kind":"run.mode_changed",
                "summary":format!("record {n}."),"refs":[]})
            })
            .collect();
        let page: hoh_core::persistence::TimelinePage =
            serde_json::from_value(json!({"items":items,"watermark":36,"next_cursor":null}))
                .expect("page");
        let fold = crate::timeline::TimelineFold::from_snapshot(&[page]).expect("fold");
        model.app.apply_timeline_read(&query, Ok(fold));
        model.draw();
        let records = |model: &Model| {
            let shown = model.draw();
            let rows = shown.into_iter().filter(|row| row.contains("record "));
            rows.collect::<Vec<_>>()
        };
        let start = records(&model);
        assert!(start.iter().any(|row| row.contains("record 34.")));
        if !keyed {
            // Before a page key the wheel has moved only the shared place, not this list, as before this package.
            for code in [KeyCode::PageUp, KeyCode::PageDown] {
                model.app.key(key(code));
                model.draw();
            }
        }
        let mut shown = records(&model);
        for up in [true, false] {
            match (keyed, up) {
                (true, true) => _ = model.app.key(key(KeyCode::PageUp)),
                (true, false) => _ = model.app.key(key(KeyCode::PageDown)),
                (false, up) => wheel(&mut model, up, None),
            }
            let now = records(&model);
            assert_ne!(now, shown, "fullscreen {full}, keyed {keyed}, up {up}");
            shown = now;
        }
    }
}

/// R-650: the Focus beside a fullscreen block is drawn: the wheel and the editor's page key move it, and nothing else.
#[test]
fn view1_r650_a_focus_beside_a_fullscreen_block_pages() {
    for (full, keyed) in [(false, true), (false, false), (true, true), (true, false)] {
        let (mut model, _) = opened((180, 32), 75, 0);
        model.app.focus_target = Some(focus_target());
        model.app.apply_action(Action::Focus);
        model.app.apply_action(Action::Split);
        let query = model.app.take_pending_focus_read().expect("its page");
        model
            .app
            .accept_focus_page(&query, None, Ok(cities(72, model.log.len())));
        model.draw();
        body_keys(&mut model);
        if full {
            model.app.key(key(KeyCode::Char('f')));
            assert!(text(&model).contains("全屏 "));
        }
        if keyed {
            model.app.key(key(KeyCode::Tab));
        }
        let start = model.draw();
        let width = usize::from(model.app.frame_body.borrow().main.width);
        let side = |rows: &[String], main: bool| -> Vec<String> {
            let part = |row: &String| {
                let row = row.chars();
                if main {
                    row.take(width / 2).collect()
                } else {
                    row.filter(|own| !own.is_whitespace()).collect::<String>()
                }
            };
            let own = rows.iter().filter(|row| main || row.contains("City"));
            own.map(part).collect()
        };
        assert!(start.iter().any(|row| row.contains("City 7")), "{start:?}");
        if keyed {
            model.app.key(key(KeyCode::PageUp));
        } else {
            wheel(&mut model, true, None);
        }
        let moved = model.draw();
        let what = format!("fullscreen {full}, keyed {keyed}");
        assert_ne!(side(&moved, false), side(&start, false), "{what}");
        if full {
            assert_eq!(side(&moved, true), side(&start, true), "{what}");
        }
    }
}

/// A page of the Focus with a row `City <n>` for #3 to #`last`.
fn cities(last: usize, watermark: usize) -> crate::focus::FocusView {
    let items: Vec<_> = (3..=last)
        .map(|n| {
            json!({"seq":n,"run_id":"R","level":"agent","event_id":format!("E{n}"),"kind":"public.message",
            "role":"developer","role_epoch":1,"attempt_id":"A","session_id":"S1","block_id":format!("f{n}"),
            "summary":format!("City {n:02}"),"refs":[]})
        })
        .collect();
    let page: hoh_core::persistence::TimelinePage =
        serde_json::from_value(json!({"items":items,"watermark":watermark,"next_cursor":null}))
            .expect("page");
    let mut view = crate::focus::fold_focus_pages(std::slice::from_ref(&page), Some("A"))
        .expect("a page of the Focus");
    view.edges = crate::focus::Edges::from_page(&page, None);
    view
}

/// R-651: PageDown goes on at the row after the last one that was painted, PageUp ends before the first one: every line
/// is seen, in a pane that cuts the page that was laid out too. Two keys before a frame are two such pages.
#[test]
fn view1_r651_page_keys_leave_no_line_of_a_cut_page_out() {
    let mut wrong = Vec::new();
    for height in [16, 19, 22, 40] {
        let (mut model, _) = opened((94, height), 20, 0);
        for (code, to) in [(KeyCode::PageDown, 59), (KeyCode::PageUp, 0)] {
            let mut seen = BTreeSet::new();
            for _ in 0..60 {
                let now = lines_seen(&model);
                seen.extend(now.iter().copied());
                if now.contains(&to) {
                    break;
                }
                model.app.key(key(code));
            }
            let missing: Vec<_> = (0..60).filter(|n| !seen.contains(n)).collect();
            if !missing.is_empty() {
                wrong.push(format!("height {height}, {code:?}: {missing:?}"));
            }
        }
        let (mut model, _) = opened((94, height), 20, 0);
        let painted = lines_seen(&model).len();
        for _ in 0..2 {
            model.app.key(key(KeyCode::PageDown));
        }
        let now = lines_seen(&model);
        if now.first() != Some(&(2 * painted)) {
            wrong.push(format!(
                "height {height}, two keys over {painted} lines: {now:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-652: End shows the last line of the open body, however much of its page the pane cuts off; the next one the end of the
/// list, seen before any other key. Its last page has no more lines than were painted before. Two before a frame show the
/// body's end: nothing was painted between them.
#[test]
fn view1_r652_end_shows_the_last_line_before_the_end_of_the_list() {
    let mut wrong = Vec::new();
    for height in [12, 14, 16, 18, 20, 22, 24, 26] {
        for below in [0, 1, 3, 10] {
            let what = format!("height {height}, {below} rows below");
            let (mut model, _) = opened((94, height), 40, below);
            let painted = lines_seen(&model).len();
            model.app.key(key(KeyCode::End));
            let now = lines_seen(&model);
            if !now.contains(&59) || now.len() > painted {
                wrong.push(format!("{what}: End {now:?} after {painted} lines"));
            }
            model.app.key(key(KeyCode::End));
            if below > 0 && !newest(&model) {
                wrong.push(format!("{what}: End again: not the end of the list"));
            }
            let (mut model, _) = opened((94, height), 40, below);
            model.app.key(key(KeyCode::End));
            model.app.key(key(KeyCode::End));
            if !lines_seen(&model).contains(&59) {
                wrong.push(format!("{what}: twice {:?}", lines_seen(&model)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-652: away from the pane's end too: End brings the last line on the screen, then the end of the list, before any other
/// key. The keys in the list pin it there (V7); the pane follows its end once Tab gave them back (W3).
#[test]
fn view1_r652_end_in_the_history_shows_the_last_line_first() {
    let mut wrong = Vec::new();
    for height in [16, 20, 27] {
        let (mut model, id) = opened((94, height), 30, 11);
        let start = model.draw();
        wheel(&mut model, true, None);
        model.draw();
        wheel(&mut model, false, None);
        assert_eq!(model.draw(), start, "out and back");
        assert!(model.app.body_scroll > 0);
        model.app.key(key(KeyCode::End));
        if !lines_seen(&model).contains(&59) || newest(&model) {
            wrong.push(format!("height {height}: End\n{}", text(&model)));
        }
        assert_eq!(model.app.blocks.anchored().as_ref(), Some(&id));
        model.app.key(key(KeyCode::End));
        if !newest(&model) {
            wrong.push(format!("height {height}: End again\n{}", text(&model)));
        }
        model.leave();
        rows(&mut model, 1);
        if !newest(&model) {
            wrong.push(format!("height {height}: Tab, an event\n{}", text(&model)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-652: the last line was painted by PageDown: one End is the list's. What came for the block since that frame, or a
/// key, makes it the block's again.
#[test]
fn view1_r652_end_is_the_lists_only_for_the_page_that_was_painted() {
    for since in ["nothing", "a key", "a newer version"] {
        let mut model = Model::bytes(false);
        model.size = (94, 20);
        rows(&mut model, 30);
        let body: Vec<_> = (0..60).map(|n| format!("page {n:02}")).collect();
        let body = body.join("\n");
        part(&mut model, "parts", 0, &body, false);
        select(&mut model, "parts");
        model.draw();
        enter(&mut model);
        arrives(&mut model, "parts");
        model.draw();
        rows(&mut model, 10);
        for _ in 0..30 {
            if lines_seen(&model).contains(&59) {
                break;
            }
            model.app.key(key(KeyCode::PageDown));
        }
        assert!(lines_seen(&model).contains(&59) && !newest(&model));
        match since {
            "a key" => _ = model.app.key(key(KeyCode::PageUp)),
            "a newer version" => _ = part(&mut model, "parts", body.len(), "\nmore", true),
            _ => {}
        }
        model.app.key(key(KeyCode::End));
        let shown = text(&model);
        if since == "a newer version" {
            assert!(
                !newest(&model) && shown.contains("public.message"),
                "{shown}"
            );
        } else {
            assert_eq!(newest(&model), since == "nothing", "{since}:\n{shown}");
        }
    }
}

/// R-653: the keys are the editor's and the pane is at its end: new events are seen, whatever body came with them in the
/// same frame, and the screen is the one of two frames.
#[test]
fn view1_r653_new_rows_are_followed_with_a_body_in_the_same_frame() {
    let mut wrong = Vec::new();
    for own in [true, false] {
        for n in [1, 3, 12] {
            let ends = |together: bool| {
                let mut model = Model::bytes(false);
                model.size = (94, 16);
                let gate = Gate::on(&mut model);
                let _opened = Opened(gate.clone());
                rows(&mut model, 35);
                let selected = lines(&mut model, "moon");
                let id = id_of(&selected);
                let grown = if own {
                    selected
                } else {
                    lines(&mut model, "sun")
                };
                let grows = id_of(&grown);
                gate.hold(&grown);
                model.draw();
                press(&mut model.app, &grows);
                press(&mut model.app, &grows);
                model.app.poll_blocks();
                model.draw();
                if !own {
                    press(&mut model.app, &id);
                }
                assert_eq!(model.app.blocks.anchored(), Some(id));
                assert_ne!(model.app.stack.last(), Some(&Layer::Body));
                gate.let_go();
                arrives(&mut model, &grows);
                if !together {
                    model.draw();
                }
                rows(&mut model, n);
                model.draw();
                (newest(&model), text(&model))
            };
            let (together, two) = (ends(true), ends(false));
            if !together.0 || together != two {
                wrong.push(format!(
                    "own {own}, {n} rows: {}, {}:\n{}\n{}",
                    together.0, two.0, together.1, two.1
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-654: Tab goes from a page of a question that is taller than its room to the end of it: a step, though no row above the
/// tail moved. What the opening protected ends.
#[test]
fn view1_r654_tab_from_a_page_of_a_question_is_a_step() {
    let asks = |model: &mut Model, rows: usize, width: usize| {
        let text: String = (0..rows)
            .map(|n| format!("choice {n:03} {}", "x".repeat(width)))
            .collect();
        let questions = json!([{"question_id":"q","text":text,"choices":[
            {"choice_id":"a","label":"first"},{"choice_id":"b","label":"second"}]}]);
        model.app.projection(&json!({"run_id":"R","state":"RUNNING",
            "projection":{"mode":"AUTO","questions":questions}}));
    };
    for tall in [true, false] {
        let mut model;
        let _opened;
        if tall {
            model = pushed_off(31, true).0;
            _opened = None;
            model.size = (96, 24);
            model.draw();
            asks(&mut model, 260, 85);
        } else {
            model = Model::bytes(false);
            model.size = (80, 16);
            let gate = Gate::on(&mut model);
            _opened = Some(Opened(gate.clone()));
            rows(&mut model, 10);
            let event = lines(&mut model, "page");
            gate.hold(&event);
            rows(&mut model, 14);
            select(&mut model, &id_of(&event));
            model.draw();
            model.app.key(key(KeyCode::Enter));
            model.app.poll_blocks();
            model.draw();
            asks(&mut model, 28, 69);
        }
        let start = text(&model);
        assert!(!start.contains("second"), "{start}");
        assert!(guards(&model).0);
        assert_eq!(model.app.stack.last(), Some(&Layer::Body));
        model.app.key(key(KeyCode::Tab));
        let end = text(&model);
        assert!(end != start && end.contains("second"), "{end}");
        assert_eq!(guards(&model), (false, false), "tall {tall}:\n{end}");
    }
}

/// R-655: a receipt that came while another view was drawn is not new in the list: the first row stays. One that comes
/// into the list is.
#[test]
fn view1_r655_a_receipt_that_another_view_counted_is_no_news() {
    for away in ["nothing", "the Timeline", "fullscreen"] {
        let (mut model, id) = opened((94, 16), 30, 0);
        let done = copy(&mut model);
        match away {
            "the Timeline" => timeline(&mut model),
            "fullscreen" => _ = model.app.key(key(KeyCode::Char('f'))),
            _ => {}
        }
        model.draw();
        model.app.block_job_done(done);
        model.draw();
        if away != "nothing" {
            model.app.key(key(KeyCode::Esc));
        }
        let shown = text(&model);
        let news = away == "nothing";
        assert_eq!(shown.contains(RECEIPT[2]), news, "{away}:\n{shown}");
        assert_eq!(first(&model, &id).is_none(), news, "{away}:\n{shown}");
    }
}

/// R-700: a body (b) and new events (n) come while the keys are the editor's and the pane is at its end, a frame between
/// them (a space) or none, the events also behind the Timeline (t, back with x): one end screen, the newest event on it.
#[test]
fn view1_r700_a_body_after_new_events_leaves_the_newest_on_the_screen() {
    let mut wrong = Vec::new();
    for (size, own) in [
        ((95, 17), true),
        ((78, 21), true),
        ((116, 28), true),
        ((95, 17), false),
        ((116, 28), false),
    ] {
        for n in [1, 2, 6] {
            let ends = |order: &str| {
                let (mut model, gate, _opened, _, grows) = clicked(size, own);
                for event in order.chars() {
                    match event {
                        'n' => rows(&mut model, n),
                        'b' => {
                            gate.let_go();
                            arrives(&mut model, &grows);
                        }
                        't' => timeline(&mut model),
                        'x' => _ = model.app.key(key(KeyCode::Esc)),
                        _ => _ = model.draw(),
                    }
                }
                let screen = text(&model);
                assert_eq!(text(&model), screen, "painted again");
                (newest(&model), screen)
            };
            let calm = ends("bn");
            for order in ["bn", "nb", "b n", "n b", "n  b", "t n x b"] {
                let end = ends(order);
                if !end.0 || end != calm {
                    wrong.push(format!(
                        "{size:?}, own {own}, {n} events, {order:?}: newest {}:\n{}",
                        end.0, end.1
                    ));
                }
            }
        }
    }
    let told: Vec<_> = wrong
        .iter()
        .filter_map(|cell| cell.lines().next())
        .collect();
    assert!(wrong.is_empty(), "{}\n{}", told.join("\n"), wrong[0]);
}

/// R-700: what the pane follows ends when the reader selects a block again, the same one too: its first row stays then.
#[test]
fn view1_r700_a_block_selected_again_is_kept_again() {
    for again in [false, true] {
        let (mut model, gate, _opened, id, grows) = clicked((95, 17), true);
        rows(&mut model, 2);
        seen_first(&model, &id, "two events");
        if again {
            press(&mut model.app, &id);
        }
        gate.let_go();
        arrives(&mut model, &grows);
        let shown = text(&model);
        assert_eq!(first(&model, &id).is_some(), again, "{shown}");
        assert_eq!(newest(&model), !again, "{shown}");
    }
}

/// A block selected with the mouse at the end of the pane, and one that waits for its body: itself, or the one below it.
fn clicked(size: (u16, u16), own: bool) -> (Model, Arc<Gate>, Opened, String, String) {
    let mut model = Model::bytes(false);
    model.size = size;
    let gate = Gate::on(&mut model);
    let opened = Opened(gate.clone());
    rows(&mut model, 41);
    let selected = lines(&mut model, "tower");
    let id = id_of(&selected);
    let grown = if own {
        selected
    } else {
        lines(&mut model, "south")
    };
    let grows = id_of(&grown);
    gate.hold(&grown);
    model.draw();
    press(&mut model.app, &grows);
    press(&mut model.app, &grows);
    model.app.poll_blocks();
    model.draw();
    press(&mut model.app, &id);
    model.draw();
    assert!(model.app.blocks.is_expanded(&grows));
    assert_eq!(model.app.blocks.anchored().as_ref(), Some(&id));
    assert_ne!(model.app.stack.last(), Some(&Layer::Body));
    (model, gate, opened, id, grows)
}

/// A step that only moves the window measures no row of the list again, whatever is open there; the long text of the last
/// exchange is walked once for its frames and its keys together (T07S5B-R-950).
#[test]
fn view1_r950_a_step_measures_no_row_again() {
    type Act = fn(&mut App);
    let acts: [(&str, Act); 3] = [
        ("older", |app| app.scroll_body(true)),
        ("newer", |app| app.scroll_body(false)),
        ("end", App::return_to_end),
    ];
    let mut wrong = Vec::new();
    for what in ["rows", "an open block", "a long text"] {
        let mut model = Model::bytes(false);
        model.size = (95, 19);
        let _opened = if what == "an open block" {
            let (open, gate, opened, _, grows) = clicked((95, 19), false);
            model = open;
            gate.let_go();
            arrives(&mut model, &grows);
            Some(opened)
        } else {
            rows(&mut model, 41);
            None
        };
        if what == "a long text" {
            submit(&mut model.app, &"long words ".repeat(20_000), "C0");
        }
        model.draw();
        for (name, act) in acts {
            model.app.return_to_end();
            for _ in 0..2 {
                model.app.scroll_body(true);
                model.draw();
            }
            let (before, screen) = (model.app.measured.get(), text(&model));
            act(&mut model.app);
            model.draw();
            let measured = model.app.measured.get();
            assert!(text(&model) != screen, "{what}, {name}: nothing moved");
            if measured != before {
                wrong.push(format!("{what}, {name}: {before:?}, {measured:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A line of the screen reads no more of a text than it shows, and is the line of the whole text (T07S5B-R-950).
#[test]
fn view1_r950_one_line_of_a_long_text_reads_no_more_than_it_shows() {
    let long = "中x".repeat(1 << 16);
    for width in [1, 2, 7, 80] {
        let read = cells_to(&long, width + 1);
        assert!((width + 1..width + 3).contains(&read), "{width}: {read}");
        let short: String = long.chars().take(200).collect();
        for icons in [IconSet::Auto, IconSet::Ascii] {
            assert_eq!(cut(&long, width, icons), cut(&short, width, icons));
            let line = |user: &str| exchange_summary(user, Some(user), Some(user), width, icons);
            assert_eq!(line(&long), line(&short), "{width}");
            let line = |user: &str| exchange_summary(user, Some("answer"), None, width, icons);
            assert_eq!(line(&long), line(&short), "{width}");
            // Whatever of the line is long, and whatever a long text begins with, as much is measured (R-1011, R-1012).
            for c in ["中x", "\n", "\t", "\r\n", "\u{7}"] {
                let long = format!("S{}{long}", c.repeat(1 << 16));
                let work = |act: &dyn Fn() -> String| {
                    canvas::READ.set([0; 2]);
                    act();
                    canvas::READ.get().into_iter().sum::<usize>()
                };
                let read = [
                    work(&|| cut(&long, width, icons)),
                    work(&|| exchange_summary(&long, None, None, width, icons)),
                    work(&|| exchange_summary("user", Some(&long), None, width, icons)),
                    work(&|| exchange_summary("user", Some("answer"), Some(&long), width, icons)),
                ];
                assert!(
                    read.iter().all(|read| *read < 8 * (width + 8)),
                    "{c:?} {width}: {read:?}"
                );
            }
            // What fits is there whole.
            let fits = "x".repeat(width);
            let whole = exchange_summary(&fits, None, None, width, icons);
            assert_eq!(whole, fits);
        }
    }
    assert_eq!(cells_to("中x", 9), 3);
    let cut = |width| cut("ab\n\n中c\td", width, IconSet::Auto);
    let cuts = [0, 1, 2, 3, 4, 5, 6].map(cut);
    let wants = ["", "…", "a…", "ab\n…", "ab\n…", "ab\n中…", "ab\n中c\td"];
    assert_eq!(cuts, wants);
}

/// Keys and frames over a long last text read no more of it than a screen shows, and the screen has the rows of the whole
/// wrap (T07S5B-R-1010, R-1011); a run of characters that draw nothing is no work either (T07S5B-R-1012).
#[test]
fn view1_r1010_keys_and_frames_read_only_what_a_screen_shows_of_a_long_text() {
    const LONG: usize = 1 << 18;
    const MOST: usize = 1 << 16;
    let words: String = (0..LONG / 8).map(|n| format!("w{n:06} ")).collect();
    let blank = |c: &str| format!("S{}{}F", c.repeat(LONG), "a".repeat(4096));
    let texts = [("words", words), ("LF", blank("\n")), ("TAB", blank("\t"))];
    let mut wrong = Vec::new();
    for (what, long) in texts {
        let mut model = Model::bytes(false);
        model.size = (100, 30);
        rows(&mut model, 41);
        model.submit_text(long.clone());
        assert!(model.step('2') && model.step('e'));
        let id = block("C1");
        let screen = model.draw();
        assert!(!owned(&model.app, &screen, &id).is_empty(), "{what}");
        press(&mut model.app, &id);
        assert_eq!(model.app.blocks.anchored(), Some(id), "{what}");
        model.draw();
        let mut shown = 0;
        for (n, code) in [KeyCode::PageDown, KeyCode::PageUp, KeyCode::PageUp]
            .into_iter()
            .enumerate()
        {
            if n == 1 {
                model.body();
                model.draw();
            }
            canvas::READ.set([0; 2]);
            model.app.key(key(code));
            let of_key = canvas::READ.replace([0; 2]);
            let screen = model.draw();
            let of_frame = canvas::READ.get();
            if what == "words" {
                let of_text =
                    |row: &&String| row.starts_with('w') && row[1..7].parse::<usize>().is_ok();
                let drawn: Vec<_> = screen
                    .iter()
                    .filter(of_text)
                    .map(|row| row.trim_end())
                    .collect();
                // Twelve words fill a row of these columns; the last row has the rest.
                assert!(long.contains(&drawn.join(" ")), "{n}: {screen:#?}");
                let full = drawn
                    .iter()
                    .rev()
                    .skip(1)
                    .all(|row| row.len() == 12 * 8 - 1);
                assert!(full, "{n}: {screen:#?}");
                shown += drawn.len();
            } else {
                shown += screen.iter().filter(|row| row.starts_with("aaaa")).count();
            }
            for (of, read) in [("key", of_key), ("frame", of_frame)] {
                if read.iter().any(|read| *read > MOST) {
                    wrong.push(format!("{what}, {n}, {of}: {read:?}"));
                }
            }
        }
        assert!(shown > 1, "{what}: no row of the text was on a screen");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The processor time of this thread.
fn cpu() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    now.try_into().expect("a time since the thread began")
}

/// The least processor time of some goes at `act`.
fn least(mut act: impl FnMut()) -> Duration {
    let goes = (0..3).map(|_| {
        let from = cpu();
        act();
        cpu() - from
    });
    goes.min().expect("a go")
}

/// However the code reads a text: a key, a frame and a summary line over a long last text take the processor time that
/// they take over a short one, and not that of reading the long one through (T07S5B-R-1050, R-1051, R-1012).
#[test]
fn view1_r1050_r1051_a_long_text_takes_the_time_of_a_short_one() {
    type Text<'a> = dyn Fn(usize) -> String + 'a;
    const KEYS: [KeyCode; 3] = [KeyCode::PageDown, KeyCode::PageUp, KeyCode::PageUp];
    // The time of each key and of the frame after it, in a pane that laid the text out before.
    let steps = |text: &str| {
        let mut model = Model::bytes(false);
        model.size = (100, 30);
        rows(&mut model, 41);
        model.submit_text(text.to_owned());
        assert!(model.step('2') && model.step('e'));
        let id = block("C1");
        model.draw();
        let mut least = [Duration::MAX; 2 * KEYS.len()];
        for _ in 0..3 {
            model.app.return_to_end();
            model.draw();
            press(&mut model.app, &id);
            assert_eq!(model.app.blocks.anchored().as_ref(), Some(&id));
            model.draw();
            for (n, code) in KEYS.into_iter().enumerate() {
                if n == 1 {
                    model.body();
                    model.draw();
                }
                let from = cpu();
                model.app.key(key(code));
                let keyed = cpu();
                model.draw();
                let drawn = cpu();
                least[2 * n] = least[2 * n].min(keyed - from);
                least[2 * n + 1] = least[2 * n + 1].min(drawn - keyed);
            }
        }
        least
    };
    let line = |text: &str| {
        let line = |user: &str, answer, title| {
            least(|| drop(exchange_summary(user, answer, title, 80, IconSet::Auto)))
        };
        [
            least(|| drop(cut(text, 80, IconSet::Auto))),
            line(text, None, None),
            line("user", Some(text), None),
            line("user", Some("answer"), Some(text)),
        ]
    };
    let words = |bytes: usize| -> String { (0..bytes / 8).map(|n| format!("w{n:06} ")).collect() };
    let blank = |c: &str, bytes| format!("S{}{}F", c.repeat(bytes - 4098), "a".repeat(4096));
    // What a key may take more, in quarters of a reading of the whole text. The repeats of a control character are passed
    // over byte by byte: 1 ms for these in an optimised build, but a third of that reading in an unoptimised one.
    let texts: [(&str, u32, &Text); 3] = [
        ("words", 1, &words),
        ("LF", 20, &|bytes| blank("\n", bytes)),
        ("TAB", 20, &|bytes| blank("\t", bytes)),
    ];
    for (what, quarters, text) in texts {
        let (long, short) = (text(1 << 20), text(1 << 13));
        // The least that a reader of the whole text does: it finds its graphemes.
        let whole = least(|| assert_eq!(long.graphemes(true).count(), 1 << 20));
        let of = |text: &str| [steps(text).as_slice(), &line(text)].concat();
        let (of_long, of_short) = (of(&long), of(&short));
        let times = format!("{what}, whole {whole:?}\nlong {of_long:?}\nshort {of_short:?}");
        println!("{times}");
        let mut each = of_long.iter().zip(&of_short);
        assert!(
            each.all(|(long, short)| *long < *short + whole * quarters / 4),
            "{times}"
        );
    }
}

/// The line of the pinned anchor is the one of its own text, whatever control characters an id has: what stands on two
/// lines of it is not joined to one character (T07S5B-R-1052).
#[test]
fn view1_r1052_the_anchor_line_keeps_the_characters_of_its_id() {
    for (id, shown) in [
        ("a\t\te\n\u{301}Z", "锚 ae<U+0301>Z/input/public/1"),
        ("a\te\n\u{301}Z", "锚 ae<U+0301>Z/input/public/1"),
        ("a\n\nb\n\u{200d}Z", "锚 ab<U+200D>Z/input/public/1"),
        ("abc\t\t🇨\n🇳!", "锚 abc🇨🇳!/input/public/1"),
        ("abc\t\txy", "锚 abcxy/input/public/1"),
    ] {
        let dir = tempfile::tempdir().expect("directory");
        let mut app = app(dir.path());
        app.event(&echo(1, id, "visible"));
        draw(&app, 95, 19);
        app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert_eq!(app.anchor_identity, Some(block(id)));
        let screen = draw(&app, 95, 19);
        let row = screen.iter().find(|row| row.contains('锚'));
        assert_eq!(row.map(|row| row.trim_end()), Some(shown), "{id:?}");
    }
}

/// Two keys without a frame between them: a block that is selected again turns its page with the next key (T07S5B-R-951),
/// and Down and Up bring the block back on the screen that they left (T07S5B-R-952).
#[test]
fn view1_r951_r952_two_keys_before_a_frame_act_on_the_block_of_the_second() {
    for size in [(95, 19), (120, 40)] {
        let (mut model, first_id) = opened(size, 28, 0);
        let second = id_of(&lines(&mut model, "second"));
        model.draw();
        model.app.key(key(KeyCode::Down));
        enter(&mut model);
        arrives(&mut model, &second);
        model.draw();
        assert_eq!(model.app.blocks.anchored(), Some(second), "{size:?}");
        model.app.key(key(KeyCode::Up));
        assert_eq!(model.app.blocks.anchored(), Some(first_id), "{size:?}");
        model.app.key(key(KeyCode::PageDown));
        let seen = lines_seen(&model);
        assert!(
            seen.contains(&12) && !seen.contains(&0),
            "{size:?}: {seen:?}\n{}",
            text(&model)
        );
    }
    for size in [(167, 10), (95, 19)] {
        let (mut model, id) = opened(size, 41, 0);
        let below = id_of(&lines(&mut model, "south"));
        model.draw();
        model.app.key(key(KeyCode::Down));
        assert_eq!(model.app.blocks.anchored(), Some(below), "{size:?}");
        model.app.key(key(KeyCode::Up));
        assert_eq!(model.app.blocks.anchored().as_ref(), Some(&id), "{size:?}");
        seen_first(&model, &id, "Down and Up");
    }
}

/// A wheel step up and End before the next frame: End is the block's again, and the one after it the list's
/// (T07S5B-R-954).
#[test]
fn view1_r954_end_after_a_wheel_step_before_a_frame_is_the_blocks() {
    for height in [19, 25] {
        let (mut model, _) = opened((95, height), 41, 6);
        model.app.key(key(KeyCode::End));
        assert!(lines_seen(&model).contains(&59), "{height}");
        model.app.poll_blocks();
        model.draw();
        wheel(&mut model, true, None);
        model.app.key(key(KeyCode::End));
        let seen = lines_seen(&model);
        assert!(seen.contains(&59) && !newest(&model), "{height}: {seen:?}");
        model.app.key(key(KeyCode::End));
        assert!(newest(&model), "{height}:\n{}", text(&model));
    }
}

/// After a reconnection the open block is laid out before any frame showed it. A step of the reader counts there as it does
/// after a frame: End is the block's, its last row comes back, and the screen is the one of a loop that drew first
/// (T07S5B-R-1013).
#[test]
fn view1_r1013_a_step_before_the_first_frame_is_a_step() {
    type Act = fn(&mut Model);
    let acts: [(&str, Act); 5] = [
        ("up", |model| wheel(model, true, None)),
        ("up, up", |model| {
            wheel(model, true, None);
            wheel(model, true, None);
        }),
        ("up, down", |model| {
            wheel(model, true, None);
            wheel(model, false, None);
        }),
        ("up, a page down", |model| {
            wheel(model, true, None);
            model.app.key(key(KeyCode::PageDown));
        }),
        ("up, other pane", |model| {
            wheel(model, true, None);
            model.leave();
            model.body();
        }),
    ];
    for size in [(95, 19), (95, 25), (120, 40)] {
        for (what, act) in acts {
            let after = |first: bool| {
                let (mut model, id) = opened(size, 41, 6);
                model.app.key(key(KeyCode::End));
                assert!(lines_seen(&model).contains(&59), "{size:?}");
                model.app.poll_blocks();
                model.draw();
                model.reconnect(model.log.len());
                arrives(&mut model, &id);
                assert!(model.app.blocks.is_expanded(&id), "{size:?}");
                assert!(model.app.blocks.painted.get().is_none(), "{size:?}");
                if first {
                    model.draw();
                }
                act(&mut model);
                assert!(!model.app.blocks.ended(), "{size:?}, {what}, {first}");
                model.app.key(key(KeyCode::End));
                text(&model)
            };
            let shown = after(false);
            assert!(shown.contains("page 59"), "{size:?}, {what}:\n{shown}");
            assert_eq!(shown, after(true), "{size:?}, {what}");
        }
    }
}

// T07S5B-R-800, R-801, R-806 (Amendment 7): PageUp goes back the rows that were painted, and only a step that moved the
// window leads to the end.

/// A block of `count` lines, open and read, the last one of the list or not. Its lines are `page <n>`.
fn paged(size: (u16, u16), count: usize) -> (Model, String) {
    let mut model = Model::bytes(false);
    model.size = size;
    rows(&mut model, 22);
    let body: Vec<_> = (0..count).map(|n| format!("page {n:02}")).collect();
    let event = model.message(body.join("\n"));
    let id = id_of(&event);
    model.app.event(&event);
    select(&mut model, &id);
    model.draw();
    enter(&mut model);
    arrives(&mut model, &id);
    (model, id)
}

/// One page up or down in the open block, by the key or by the wheel over it.
fn turns(model: &mut Model, id: &str, up: bool, by_wheel: bool) {
    let code = if up {
        KeyCode::PageUp
    } else {
        KeyCode::PageDown
    };
    match by_wheel {
        true => wheel(model, up, Some(id)),
        false => _ = model.app.key(key(code)),
    }
}

fn asks(model: &mut Model, asked: bool) {
    let choices = json!([{"choice_id":"a","label":"one"},{"choice_id":"b","label":"two"}]);
    let question = json!([{"question_id":"q","text":"pick now","choices":choices}]);
    let questions = if asked { question } else { json!([]) };
    model.app.projection(&json!({"run_id":"R","state":"RUNNING",
        "projection":{"mode":"AUTO","questions":questions}}));
}

/// Pages in one direction as far as the line `to`; the lines on the screens on the way, the present one included.
fn reads_to(model: &mut Model, id: &str, up: bool, by_wheel: bool, to: usize) -> BTreeSet<usize> {
    let mut seen = BTreeSet::new();
    for _ in 0..60 {
        let now = lines_seen(model);
        seen.extend(now.iter().copied());
        if now.contains(&to) {
            break;
        }
        turns(model, id, up, by_wheel);
    }
    seen
}

fn left_out(count: usize, seen: &BTreeSet<usize>) -> Vec<usize> {
    (0..count).filter(|line| !seen.contains(line)).collect()
}

/// R-800: the last page is a short one, then the pane gets smaller or a question takes rows of it. PageUp and the wheel
/// back to the first line leave no line out.
#[test]
fn view1_r800_page_up_in_a_pane_that_got_smaller_leaves_no_line_out() {
    let mut wrong = Vec::new();
    for (height, count, smaller) in [(21, 13, true), (16, 9, false), (16, 25, false)] {
        for by_wheel in [false, true] {
            let (mut model, id) = paged((93, height), count);
            let down = reads_to(&mut model, &id, false, by_wheel, count - 1);
            if smaller {
                model.size.1 -= 3;
            } else {
                asks(&mut model, true);
            }
            let up = reads_to(&mut model, &id, true, by_wheel, 0);
            let missing = [left_out(count, &down), left_out(count, &up)];
            if missing.iter().any(|lines| !lines.is_empty()) {
                wrong.push(format!(
                    "height {height}, {count} lines, the wheel {by_wheel}: down, up {missing:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What happens between the way down and the way up, or during one of them.
const TURNS: [&str; 16] = [
    "nothing",
    "a question",
    "a question that leaves",
    "a question on the way down",
    "a question on the way up",
    "a receipt",
    "smaller",
    "larger",
    "smaller and back",
    "fullscreen",
    "fullscreen and back",
    "End",
    "End, a question",
    "End, smaller",
    "two keys at once",
    "there and back at once",
];

/// R-800 and what R-651 and R-704 promise, for every one of `TURNS`: down to the last line and up to the first one every
/// line is seen. Lines may be seen twice.
fn joins(by_wheel: bool) {
    let mut wrong = Vec::new();
    for how in TURNS {
        for height in [16, 17, 19, 21, 24, 28, 33] {
            for count in [25, 37, 50, 53] {
                let what = format!("{how}, height {height}, {count} lines, the wheel {by_wheel}");
                let (mut model, id) = paged((93, height), count);
                if how == "a question that leaves" {
                    asks(&mut model, true);
                }
                if how == "fullscreen" {
                    model.app.key(key(KeyCode::Char('f')));
                    assert!(text(&model).contains("全屏 "), "{what}");
                }
                let start = lines_seen(&model);
                assert_eq!(start.first(), Some(&0), "{what}");
                if how.ends_with("at once") {
                    let back = how == "there and back at once";
                    turns(&mut model, &id, false, by_wheel);
                    turns(&mut model, &id, back, by_wheel);
                    let to = if back {
                        0
                    } else {
                        (2 * start.len()).min(count - 1)
                    };
                    let now = lines_seen(&model);
                    if now.first() != Some(&to) {
                        wrong.push(format!("{what}: from {start:?} to {now:?}"));
                    }
                    continue;
                }
                if how.starts_with("End") {
                    model.app.key(key(KeyCode::End));
                    let now = lines_seen(&model);
                    if now.last() != Some(&(count - 1)) {
                        wrong.push(format!("{what}: {now:?}"));
                    }
                } else {
                    let mut down = BTreeSet::new();
                    if how == "a question on the way down" {
                        turns(&mut model, &id, false, by_wheel);
                        down.extend(start.into_iter().chain(lines_seen(&model)));
                        asks(&mut model, true);
                    }
                    down.extend(reads_to(&mut model, &id, false, by_wheel, count - 1));
                    let missing = left_out(count, &down);
                    if !missing.is_empty() {
                        wrong.push(format!("{what}: down {missing:?}"));
                    }
                }
                let mut up: BTreeSet<_> = lines_seen(&model).into_iter().collect();
                match how {
                    "a question" | "End, a question" => asks(&mut model, true),
                    "a question that leaves" => asks(&mut model, false),
                    "a question on the way up" => {
                        turns(&mut model, &id, true, by_wheel);
                        up.extend(lines_seen(&model));
                        asks(&mut model, true);
                    }
                    "a receipt" => {
                        let done = copy(&mut model);
                        model.app.block_job_done(done);
                    }
                    "smaller" | "End, smaller" => model.size.1 -= 3,
                    "larger" => model.size.1 += 3,
                    "smaller and back" => {
                        model.size = (78, height - 4);
                        model.draw();
                        model.size = (93, height);
                    }
                    "fullscreen and back" => {
                        model.app.key(key(KeyCode::Char('f')));
                        assert!(text(&model).contains("全屏 "), "{what}");
                        model.app.key(key(KeyCode::Esc));
                    }
                    _ => {}
                }
                up.extend(reads_to(&mut model, &id, true, by_wheel, 0));
                let missing = left_out(count, &up);
                if !missing.is_empty() {
                    wrong.push(format!("{what}: up {missing:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn view1_r800_page_keys_leave_no_line_out_whatever_comes_between() {
    joins(false);
}

#[test]
fn view1_r800_the_wheel_leaves_no_line_out_whatever_comes_between() {
    joins(true);
}

/// R-806: PageUp and PageDown from a short last page, both before a frame, end where they began, and so they do with a
/// frame between them when that page has one line.
#[test]
fn view1_r806_up_and_down_before_a_frame_end_where_they_began() {
    let mut wrong = Vec::new();
    for height in [16, 17, 19, 21, 22, 24] {
        for count in [9, 13, 25, 36, 37, 38, 53] {
            for by_wheel in [false, true] {
                for framed in [false, true] {
                    let (mut model, id) = paged((93, height), count);
                    reads_to(&mut model, &id, false, by_wheel, count - 1);
                    let start = lines_seen(&model);
                    if start.len() == count {
                        // One page has no way up.
                        continue;
                    }
                    turns(&mut model, &id, true, by_wheel);
                    if framed {
                        model.draw();
                    }
                    turns(&mut model, &id, false, by_wheel);
                    let end = lines_seen(&model);
                    if (!framed || start.len() == 1) && end != start {
                        wrong.push(format!(
                            "height {height}, {count} lines, the wheel {by_wheel}, a frame {framed}: {start:?} {end:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-801: at the end of the list a step that moves nothing is no way there: the first row of the selected block stays when
/// the block below grows late. After PageUp the same step moves, and the pane follows.
#[test]
fn view1_r801_a_step_that_moves_nothing_keeps_the_first_row() {
    let mut wrong = Vec::new();
    for keys in [false, true] {
        for way in ["PageDown", "the wheel", "End"] {
            for moves in [false, true] {
                let what = format!("the keys in the list {keys}, {way}, moves {moves}");
                let (mut model, gate, _opened, id, grows) = clicked((95, 17), false);
                if keys {
                    model.app.key(key(KeyCode::Tab));
                }
                // Up again, before the step or before the wheel that stands for End, which a folded block leaves alone.
                if moves {
                    let shown = model.draw();
                    wheel(&mut model, true, None);
                    assert_ne!(model.draw(), shown, "{what}");
                }
                let shown = model.draw();
                match way {
                    "PageDown" => _ = model.app.key(key(KeyCode::PageDown)),
                    "End" if !moves => _ = model.app.key(key(KeyCode::End)),
                    _ => wheel(&mut model, false, None),
                }
                assert_eq!(model.draw() != shown, moves, "{what}:\n{}", text(&model));
                gate.let_go();
                arrives(&mut model, &grows);
                assert!(text(&model).contains("south 00"), "{what}");
                if first(&model, &id).is_some() == moves {
                    wrong.push(format!("{what}:\n{}", text(&model)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-801: the selected block is open and its last line painted, the list at its end, and another open block below waits
/// for its body. End moves nothing, so the first row stays; from above the end it goes there, and the pane follows.
#[test]
fn view1_r801_end_over_a_block_that_is_whole_keeps_the_first_row() {
    let mut wrong = Vec::new();
    for keys in [true, false] {
        for moves in [false, true] {
            for times in [1, 2] {
                let what = format!("the keys in the list {keys}, moves {moves}, {times} times");
                let mut model = Model::bytes(false);
                model.size = (95, 21);
                let gate = Gate::on(&mut model);
                let _opened = Opened(gate.clone());
                rows(&mut model, 41);
                let whole = model.message("page 00\npage 01\npage 02".to_owned());
                model.app.event(&whole);
                let late = lines(&mut model, "south");
                gate.hold(&late);
                let (whole, late) = (id_of(&whole), id_of(&late));
                model.draw();
                for id in [&late, &whole] {
                    model.app.clicks.reset();
                    press(&mut model.app, id);
                    press(&mut model.app, id);
                    model.app.poll_blocks();
                    if *id == whole {
                        arrives(&mut model, id);
                    }
                    model.draw();
                }
                if keys {
                    model.app.key(key(KeyCode::Tab));
                }
                let end = model.draw();
                assert_eq!(lines_seen(&model), [0, 1, 2], "{what}:\n{}", end.join("\n"));
                assert!(first(&model, &whole).is_some() && model.app.body_scroll == 0);
                if moves {
                    wheel(&mut model, true, None);
                    assert_ne!(model.draw(), end, "{what}");
                    // End is the list's, the first one the block's still; the editor has its own.
                    if keys {
                        model.app.key(key(KeyCode::End));
                        assert_ne!(model.draw(), end, "{what}");
                        model.app.key(key(KeyCode::End));
                    } else {
                        wheel(&mut model, false, None);
                    }
                    assert_eq!(model.draw(), end, "{what}");
                }
                for _ in 0..times {
                    model.app.key(key(KeyCode::End));
                    assert_eq!(model.draw(), end, "{what}");
                }
                gate.let_go();
                arrives(&mut model, &late);
                let kept = first(&model, &whole).is_some();
                if kept == moves {
                    wrong.push(format!("{what}:\n{}", text(&model)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-801: a list that is pinned at its end keeps its order while the selected block grows. End lets it go: as far above the
/// end as before, the window has another row. That is a movement, and the pane follows.
#[test]
fn view1_r801_end_that_shows_another_row_at_the_same_end_moved() {
    let mut model = Model::bytes(false);
    model.size = (95, 21);
    let gate = Gate::on(&mut model);
    let _opened = Opened(gate.clone());
    rows(&mut model, 41);
    let whole = model.message("page 00\npage 01\npage 02".to_owned());
    model.app.event(&whole);
    let late = lines(&mut model, "south");
    gate.hold(&late);
    let (whole, late) = (id_of(&whole), id_of(&late));
    model.draw();
    press(&mut model.app, &late);
    press(&mut model.app, &late);
    model.app.poll_blocks();
    model.draw();
    model.app.clicks.reset();
    press(&mut model.app, &whole);
    model.app.key(key(KeyCode::Tab));
    model.draw();
    enter(&mut model);
    arrives(&mut model, &whole);
    let shown = model.draw();
    let place = |model: &Model| {
        let frame = model.app.frame_body.borrow();
        (model.app.body_scroll, frame.reveal.from_end)
    };
    assert_eq!(lines_seen(&model), [0, 1, 2], "{}", text(&model));
    assert_eq!(place(&model), (0, 0));
    model.app.key(key(KeyCode::End));
    assert_ne!(model.draw(), shown, "{}", text(&model));
    assert_eq!(place(&model), (0, 0));
    assert!(first(&model, &whole).is_some(), "{}", text(&model));
    gate.let_go();
    arrives(&mut model, &late);
    assert_eq!(first(&model, &whole), None, "{}", text(&model));
}

/// R-801: End over the selected open block is the block's, and it leads the window to the end of the list when the block is
/// the last one. From above the end that is a movement, and the pane follows when more of the block is read; at the end it
/// moves nothing, and the first row stays.
#[test]
fn view1_r801_end_of_the_last_block_leads_to_the_end_only_by_moving() {
    let mut wrong = Vec::new();
    for moves in [false, true] {
        let what = format!("moves {moves}");
        let mut model = Model::bytes(false);
        model.size = (95, 19);
        let gate = Gate::on(&mut model);
        let _opened = Opened(gate.clone());
        rows(&mut model, 40);
        let id = id_of(&part(&mut model, "parts", 0, "uno\ndos\n", false));
        model.draw();
        // The keys go to the list when the body is read: the order that they pin is the one of the end.
        press(&mut model.app, &id);
        press(&mut model.app, &id);
        arrives(&mut model, &id);
        model.app.key(key(KeyCode::Tab));
        let end = model.draw();
        assert!(first(&model, &id).is_some(), "{what}:\n{}", text(&model));
        if moves {
            wheel(&mut model, true, None);
            assert_ne!(model.draw(), end, "{what}");
        }
        model.app.key(key(KeyCode::End));
        assert_eq!(model.draw(), end, "{what}");
        let tail: String = (0..42).map(|n| format!("tail {n:02}\n")).collect();
        let more = part(&mut model, "parts", 8, &tail, true);
        gate.hold(&more);
        model.app.poll_blocks();
        seen_first(&model, &id, &what);
        model.app.key(key(KeyCode::Enter));
        gate.let_go();
        arrives(&mut model, &id);
        assert!(
            text(&model).contains("  tail "),
            "{what}:\n{}",
            text(&model)
        );
        if first(&model, &id).is_some() == moves {
            wrong.push(format!("{what}:\n{}", text(&model)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-852: End in the open last block turns to its last page, and that page is shorter: the window is at the end of the
/// list now, with other rows of the body in it. That is a movement too, and the pane follows when more of the body is read.
#[test]
fn view1_r852_end_that_turns_to_a_shorter_last_page_leads_to_the_end() {
    let mut wrong = Vec::new();
    for filler in [0, 40] {
        for lines in [9, 10] {
            for way in ["End", "End twice", "End, up, down", "End, up, End twice"] {
                let what = format!("{filler} events, {lines} lines, {way}");
                let mut model = Model::bytes(false);
                model.size = (95, 16);
                let gate = Gate::on(&mut model);
                let _opened = Opened(gate.clone());
                rows(&mut model, filler);
                let body: String = (0..lines).map(|n| format!("page {n:02}\n")).collect();
                let id = id_of(&part(&mut model, "parts", 0, &body, false));
                model.draw();
                press(&mut model.app, &id);
                press(&mut model.app, &id);
                arrives(&mut model, &id);
                model.app.key(key(KeyCode::Tab));
                let start = model.draw();
                assert_eq!(lines_seen(&model).first(), Some(&0), "{what}");
                model.app.key(key(KeyCode::End));
                let end = model.draw();
                assert_ne!(end, start, "{what}");
                assert_eq!(lines_seen(&model).last(), Some(&(lines - 1)), "{what}");
                match way {
                    "End twice" => {
                        model.app.key(key(KeyCode::End));
                    }
                    "End, up, down" => {
                        wheel(&mut model, true, None);
                        model.draw();
                        wheel(&mut model, false, None);
                    }
                    "End, up, End twice" => {
                        wheel(&mut model, true, None);
                        model.draw();
                        // The first one is the block's still.
                        model.app.key(key(KeyCode::End));
                        model.draw();
                        model.app.key(key(KeyCode::End));
                    }
                    _ => {}
                }
                // At the end of both, wherever the last page begins.
                model.draw();
                assert_eq!(lines_seen(&model).last(), Some(&(lines - 1)), "{what}");
                assert_eq!(model.app.body_scroll, 0, "{what}");
                let more = format!("page {lines:02}\n");
                let more = part(&mut model, "parts", body.len(), &more, true);
                gate.hold(&more);
                model.app.poll_blocks();
                model.draw();
                model.app.key(key(KeyCode::Enter));
                gate.let_go();
                arrives(&mut model, &id);
                if lines_seen(&model).last() != Some(&lines) {
                    wrong.push(format!("{what}:\n{}", text(&model)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// VR2: a text that is sent leads to the end of the list where nothing moves too: the selected block's first row is not
/// kept over the body that comes late below it.
#[test]
fn view1_vr2_a_text_that_is_sent_leads_to_the_end_without_a_movement() {
    let mut wrong = Vec::new();
    for sent in [false, true] {
        for keys in [false, true] {
            let what = format!("sent {sent}, the keys in the list then {keys}");
            let (mut model, gate, _opened, id, grows) = clicked((95, 19), false);
            if sent {
                model.submit_text("sent".to_owned());
            }
            if keys {
                model.app.key(key(KeyCode::Tab));
            }
            model.draw();
            assert!(first(&model, &id).is_some(), "{what}:\n{}", text(&model));
            gate.let_go();
            arrives(&mut model, &grows);
            assert!(text(&model).contains("south "), "{what}");
            if first(&model, &id).is_some() == sent {
                wrong.push(format!("{what}:\n{}", text(&model)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-701: the list is at its end and the open block out of sight: End is the block's still and brings its last line on the
/// screen, the next one is the list's.
#[test]
fn view1_r701_end_at_the_end_of_the_list_shows_the_last_line_first() {
    let mut wrong = Vec::new();
    for height in [13, 16, 20, 27] {
        let (mut model, _) = opened((95, height), 30, 24);
        for _ in 0..8 {
            wheel(&mut model, false, None);
            model.draw();
        }
        assert!(newest(&model) && lines_seen(&model).is_empty());
        model.app.key(key(KeyCode::End));
        if !lines_seen(&model).contains(&59) || newest(&model) {
            wrong.push(format!("height {height}: End\n{}", text(&model)));
        }
        model.app.key(key(KeyCode::End));
        if !newest(&model) {
            wrong.push(format!("height {height}: End again\n{}", text(&model)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What the walk found: the keys are in the list, the reader went to its end, the block was folded and as many new rows
/// came as it had. The document is as long as it was then, and the way to the end leads there still.
#[test]
fn view1_the_way_to_the_end_leaves_a_window_over_a_document_as_long_as_before() {
    let mut wrong = Vec::new();
    for way in ["PageDown", "the wheel", "End"] {
        let (mut model, _) = opened((94, 24), 30, 1);
        for _ in 0..2 {
            model.app.key(key(KeyCode::End));
            model.draw();
        }
        assert!(newest(&model), "{}", text(&model));
        let long = model.app.frame_body.borrow().doc_len;
        model.app.key(key(KeyCode::Char(' ')));
        model.draw();
        let folded = model.app.frame_body.borrow().doc_len;
        rows(&mut model, long - folded);
        assert!(!newest(&model), "{}", text(&model));
        for _ in 0..4 {
            match way {
                "PageDown" => _ = model.app.key(key(KeyCode::PageDown)),
                "End" => _ = model.app.key(key(KeyCode::End)),
                _ => wheel(&mut model, false, None),
            }
            model.draw();
        }
        if !newest(&model) {
            wrong.push(format!("{way}:\n{}", text(&model)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-703: a frame too small for the Focus beside a fullscreen block shows none: the wheel moves no row of it, and it is
/// where it was when there is room again. There the wheel moves it.
#[test]
fn view1_r703_the_focus_that_a_small_frame_left_out_does_not_move() {
    let mut wrong = Vec::new();
    for small in [(79, 22), (120, 11), (180, 2), (1, 1)] {
        let (mut model, _) = opened((180, 25), 75, 0);
        model.app.focus_target = Some(focus_target());
        model.app.apply_action(Action::Focus);
        model.app.apply_action(Action::Split);
        let query = model.app.take_pending_focus_read().expect("its page");
        let page = cities(41, model.log.len());
        model.app.accept_focus_page(&query, None, Ok(page));
        model.draw();
        body_keys(&mut model);
        model.app.key(key(KeyCode::Char('f')));
        let shown = |model: &Model| {
            let rows = model.draw().into_iter();
            let own = rows.filter_map(|row| Some(row.split_once("City ")?.1[..2].to_owned()));
            own.collect::<Vec<_>>()
        };
        let start = shown(&model);
        assert!(
            text(&model).contains("全屏 ") && start.len() > 5,
            "{start:?}"
        );
        model.size = small;
        assert!(shown(&model).is_empty());
        wheel(&mut model, true, None);
        model.draw();
        model.size = (180, 25);
        if shown(&model) != start {
            wrong.push(format!("{small:?}: {start:?}, then {:?}", shown(&model)));
        }
        wheel(&mut model, true, None);
        assert_ne!(shown(&model), start, "{small:?}: it is seen again");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The pane that a fullscreen block truly hides does not move: by the wheel, or by the page keys of the editor. It is seen
/// again as it was.
#[test]
fn view1_r650_the_pane_that_a_fullscreen_block_hides_does_not_move() {
    let ends = |keyed: bool, moved: bool| {
        let mut scene = protected("refused", "the list");
        let model = &mut scene.model;
        model.app.key(key(KeyCode::Char('f')));
        if keyed {
            model.app.key(key(KeyCode::Tab));
        }
        model.draw();
        for up in [true, true, false, true].into_iter().filter(|_| moved) {
            match (keyed, up) {
                (true, true) => _ = model.app.key(key(KeyCode::PageUp)),
                (true, false) => _ = model.app.key(key(KeyCode::PageDown)),
                (false, up) => wheel(model, up, None),
            }
            model.draw();
        }
        let guards = guards(model);
        uncovered(model);
        (guards, place(model))
    };
    for keyed in [false, true] {
        assert_eq!(ends(keyed, true), ends(keyed, false), "keyed {keyed}");
    }
    assert_eq!(ends(false, true).0, (true, true));
}

// The matrix (a): what a reader's movement does to a protection.

/// Where the list is, read off the screen: the last row that it shows, and the whole of it when that row is no event's.
/// A selection only marks a row.
fn place(model: &Model) -> Vec<String> {
    let mut rows = list_rows(model);
    if rows.last().is_some_and(|row| row.contains('#')) {
        rows.drain(..rows.len() - 1);
    }
    rows
}

/// The rows of the list on the screen, without the mark of a selection.
fn list_rows(model: &Model) -> Vec<String> {
    let shown = model.draw();
    let (x, y, width) = {
        let main = model.app.frame_body.borrow().main;
        (main.x, usize::from(main.y), usize::from(main.width))
    };
    let below = ["你：", "已接受", "> 焦点", "提交中"];
    let rows = shown[y..].iter().map(|row| {
        // The list is the left pane; its rows are ASCII but for the ones that end it and an event's head.
        assert_eq!(x, 0);
        row.chars().take(width).collect::<String>()
    });
    let rows = rows.take_while(|row| !below.iter().any(|end| row.starts_with(end)));
    rows.map(|row| said(&row)).collect()
}

/// The Timeline and a fullscreen block leave the pane that they hide: its rows are seen again.
fn uncovered(model: &mut Model) {
    model.draw();
    while model.app.timeline_active() || model.app.blocks.fullscreen().is_some() {
        if !model.app.timeline_active() && model.app.stack.last() != Some(&Layer::Body) {
            model.app.key(key(KeyCode::Tab));
        }
        model.app.key(key(KeyCode::Esc));
        model.draw();
    }
    // The event loop goes round: what the block covered is put back.
    for _ in 0..3 {
        model.app.poll_blocks();
        model.draw();
    }
}

const PLACES: [&str; 10] = [
    "the list",
    "the end of the list",
    "the end over new rows",
    "the Timeline's list",
    "the Timeline's detail",
    "the Focus alone",
    "the Focus split",
    "fullscreen",
    "the Timeline over fullscreen",
    "the Focus beside fullscreen",
];

/// An opened block whose body is waited for, was refused, or is to come back with the renewed connection, whose read of
/// the block's event is out; the block is #3 or #63.
struct Protected {
    model: Model,
    _opened: Option<Opened>,
    id: String,
    asked: Option<transcript::Bookmark>,
}

fn protected(state: &str, place: &str) -> Protected {
    let at_end = place.starts_with("the end");
    let mut opened = None;
    let (mut model, id) = if state == "waits" {
        if at_end {
            // The block below grew over the end: the window is kept above it.
            let mut scene = scene_in((100, 40), 24);
            let own = |e: &&Value| e["payload"]["block_id"].as_str() == Some(&*scene.a);
            let body = scene.model.log.iter().find(own).expect("its event").clone();
            scene.late();
            scene.keeps("grown");
            scene.gate.hold(&body);
            scene.enter();
            let Scene {
                model, _opened, a, ..
            } = scene;
            opened = Some(_opened);
            (model, a)
        } else {
            let mut model = Model::bytes(false);
            let gate = Gate::on(&mut model);
            let body = lines(&mut model, "alpha");
            gate.hold(&body);
            opened = Some(Opened(gate));
            rows(&mut model, 60);
            let id = id_of(&body);
            open(&mut model, &id);
            (model, id)
        }
    } else if at_end {
        let mut model = Model::bytes(false);
        let body = model.message("x".repeat(3 * BIG));
        model.live(&body);
        rows(&mut model, 4);
        summary(&mut model, 1_200_000);
        let id = id_of(&body);
        open(&mut model, &id);
        // Its first row is above the end of the pane: the reader goes down to that.
        model.app.scroll_body(false);
        for _ in 0..400 {
            if model.app.body_scroll == 0 {
                break;
            }
            model.draw();
            model.app.scroll_body(false);
        }
        assert_eq!(model.app.body_scroll, 0);
        model.app.key(key(KeyCode::Char(' ')));
        model.polls();
        model.draw();
        enter(&mut model);
        (model, id)
    } else {
        let (model, id, _, _) = pushed_off(31, true);
        (model, id)
    };
    model.app.poll_blocks();
    model.draw();
    model.app.poll_blocks();
    if place == "the Focus alone" {
        model.size = (90, 40);
        model.draw();
    }
    let asked = (state == "renewed").then(|| waits_for_its_event(&mut model));
    assert_eq!(model.app.body_scroll == 0, at_end, "{state}, {place}");
    match place {
        "the end over new rows" => {
            // The keys in the list hold the window over them (V7).
            rows(&mut model, 3);
            model.draw();
        }
        "the Timeline's list" => timeline_list(&mut model),
        "the Timeline over fullscreen" => {
            model.app.key(key(KeyCode::Char('f')));
            model.draw();
            timeline_list(&mut model);
            assert!(model.app.blocks.fullscreen().is_some());
            assert!(text(&model).contains("record "));
        }
        "the Timeline's detail" => {
            timeline_list(&mut model);
            assert!(!model.app.frame_body.borrow().hits.is_empty());
            model.app.key(key(KeyCode::Enter));
            model.draw();
            // A detail has no row of a block.
            assert!(model.app.frame_body.borrow().hits.is_empty());
        }
        "the Focus alone" | "the Focus split" | "the Focus beside fullscreen" => {
            model.app.focus_target = Some(focus_target());
            model.app.apply_action(Action::Focus);
            if place != "the Focus alone" {
                model.size = (180, 40);
                model.app.apply_action(Action::Split);
            }
            let query = model.app.take_pending_focus_read().expect("its page");
            let view = focus_items(3, &id, true, model.log.len());
            model.app.accept_focus_page(&query, None, Ok(view));
            model.draw();
            let split = model.app.focus_room.get().is_some();
            assert_eq!(split, place != "the Focus alone");
            if place == "the Focus beside fullscreen" {
                model.app.key(key(KeyCode::Char('f')));
                let shown = text(&model);
                assert!(shown.contains("全屏 ") && shown.contains("shown here"));
            }
        }
        "fullscreen" if asked.is_none() => {
            model.app.key(key(KeyCode::Char('f')));
            assert!(model.app.blocks.fullscreen().is_some());
        }
        _ => {}
    }
    model.draw();
    let expected = (asked.is_none(), state == "refused");
    assert_eq!(guards(&model), expected, "{state}, {place}");
    Protected {
        model,
        _opened: opened,
        id,
        asked,
    }
}

/// One movement of the reader. `Err`: why it cannot be made there.
fn moves(scene: &mut Protected, movement: &str) -> Result<(), &'static str> {
    let Protected { model, id, .. } = scene;
    let id = id.clone();
    let own = {
        let frame = model.app.frame_body.borrow();
        frame.hits.iter().any(|(_, hit)| *hit == id)
    };
    let code = match movement {
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "End" => KeyCode::End,
        "Tab" => KeyCode::Tab,
        "Esc" => KeyCode::Esc,
        // The keys are the editor's, the pane stays where it is: the page keys are the pane's, also beside an opened block.
        "the editor's PageUp" | "the editor's PageDown" => {
            if model.app.timeline_active() {
                return Err("the read-only Timeline gives its keys to no editor");
            }
            model.app.focus_bookmark = None;
            model.app.leave_body_focus();
            if movement == "the editor's PageUp" {
                KeyCode::PageUp
            } else {
                KeyCode::PageDown
            }
        }
        "wheel up beside" | "wheel down beside" => {
            wheel(model, movement == "wheel up beside", None);
            return Ok(());
        }
        "wheel up over" | "wheel down over" => {
            if !own {
                return Err("no row of the block is on the screen");
            }
            wheel(model, movement == "wheel up over", Some(&id));
            return Ok(());
        }
        "a click" => {
            let other = {
                let frame = model.app.frame_body.borrow();
                let other = frame.hits.iter().find(|(_, hit)| *hit != id);
                other.map(|(_, hit)| hit.clone())
            };
            let Some(other) = other else {
                return Err("no other block is on the screen");
            };
            press(&mut model.app, &other);
            return Ok(());
        }
        "a text" => {
            if model.app.timeline_active() {
                return Err("the read-only Timeline has no editor");
            }
            model.app.paste("ab");
            KeyCode::Enter
        }
        other => unreachable!("{other}"),
    };
    model.app.key(key(code));
    Ok(())
}

const MOVEMENTS: [&str; 15] = [
    "PageUp",
    "PageDown",
    "the editor's PageUp",
    "the editor's PageDown",
    "wheel up over",
    "wheel down over",
    "wheel up beside",
    "wheel down beside",
    "Up",
    "Down",
    "End",
    "Tab",
    "Esc",
    "a click",
    "a text",
];

/// What leads the reader elsewhere in the list that a fullscreen block hides: Tab goes back to where the keys came from,
/// a text to the end, another selected block (`selects`) to its rows.
fn leads(movement: &str, selects: bool) -> bool {
    selects || ["Tab", "a text"].contains(&movement)
}

/// The matrix (a), one state and one place: a movement of the reader ends the opening, the refusal and what is kept for
/// the bookmark's block exactly when the list shows another place after the whole of it, or another block is selected.
/// What it shows is read off the screen; a hidden list's rows are seen when what hides it has left, with the movement
/// and without. Under a fullscreen block that is every row of it: only [`leads`] may change them, and after Tab neither a
/// page key nor the wheel. Not a cell is left out silently: the returned list names the ones that cannot occur.
fn movements(state: &str, place_of: &str) -> (Vec<String>, Vec<String>) {
    let (mut wrong, mut cannot) = (Vec::new(), Vec::new());
    let hidden = place_of.contains("Timeline") || place_of.contains("fullscreen");
    if place_of.ends_with("fullscreen") && !place_of.contains("Timeline") {
        // After Tab nothing puts the list back when the block leaves: a movement that reached it would be seen.
        let after_tab = |movement: Option<&str>| {
            let mut scene = protected(state, place_of);
            scene.model.app.key(key(KeyCode::Tab));
            scene.model.draw();
            if let Some(movement) = movement {
                moves(&mut scene, movement).expect("a pane has its page keys and its wheel");
            }
            uncovered(&mut scene.model);
            list_rows(&scene.model)
        };
        let tab = after_tab(None);
        for movement in ["PageUp", "PageDown", "wheel up beside", "wheel down beside"] {
            let now = after_tab(Some(movement));
            if now != tab {
                let (then, now) = (tab.join("\n"), now.join("\n"));
                wrong.push(format!(
                    "{state}, {place_of}, Tab, {movement}: the hidden rows:\n{then}\n\n{now}"
                ));
            }
        }
    }
    let (still, rows) = {
        let mut scene = protected(state, place_of);
        uncovered(&mut scene.model);
        (place(&scene.model), list_rows(&scene.model))
    };
    for movement in MOVEMENTS {
        let cell = format!("{state}, {place_of}, {movement}");
        let mut scene = protected(state, place_of);
        let chosen = scene.model.app.blocks.anchored();
        let open = scene.model.app.blocks.is_expanded(&scene.id);
        let protects = guards(&scene.model);
        if let Err(why) = moves(&mut scene, movement) {
            cannot.push(format!("{cell}: {why}"));
            continue;
        }
        let guarded = guards(&scene.model);
        let selects = scene.model.app.blocks.anchored() != chosen;
        // Esc folds an open block, which takes its own rows along: the reader stays where they are.
        let folds = movement == "Esc" && open && !scene.model.app.blocks.is_expanded(&scene.id);
        let after = if hidden {
            let mut seen = protected(state, place_of);
            moves(&mut seen, movement).expect("as before");
            uncovered(&mut seen.model);
            let now = list_rows(&seen.model);
            if place_of.contains("fullscreen") && !leads(movement, selects) && now != rows {
                let (then, now) = (rows.join("\n"), now.join("\n"));
                wrong.push(format!("{cell}: the hidden rows:\n{then}\n\n{now}"));
            }
            place(&seen.model)
        } else {
            place(&scene.model)
        };
        let ended = (after != still || selects) && !folds;
        let expected = if ended { (false, false) } else { protects };
        let ends = |rows: &[String]| rows.last().cloned().unwrap_or_default();
        let told = format!("{cell}: {:?} -> {:?}", ends(&still), ends(&after));
        if guarded != expected {
            wrong.push(format!("{told}, protected {guarded:?}, not {expected:?}"));
        }
        // What is kept for the block shows when its event was read.
        if let Some(asked) = scene.asked.take() {
            its_event(&mut scene.model, &asked);
            let back = guards(&scene.model).0;
            if back == ended {
                wrong.push(format!("{told}, brought back: {back}"));
            }
        }
    }
    (wrong, cannot)
}

/// Every cell of one place, and why the ones that cannot occur do not.
fn movements_in(at: &str) {
    assert!(PLACES.contains(&at));
    let mut wrong = Vec::new();
    for state in ["waits", "refused", "renewed"] {
        if state == "renewed" && at.contains("fullscreen") {
            // The renewed connection has no selected block before the answer, so none covers the pane.
            continue;
        }
        let (bad, cannot) = movements(state, at);
        wrong.extend(bad);
        for cell in cannot {
            println!("cannot occur: {cell}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn view1_matrix_a_movements_in_the_list() {
    movements_in("the list");
}

#[test]
fn view1_matrix_a_movements_at_the_end_of_the_list() {
    movements_in("the end of the list");
}

#[test]
fn view1_matrix_a_movements_at_the_end_over_new_rows() {
    movements_in("the end over new rows");
}

#[test]
fn view1_matrix_a_movements_in_the_timelines_list() {
    movements_in("the Timeline's list");
}

#[test]
fn view1_matrix_a_movements_in_the_timelines_detail() {
    movements_in("the Timeline's detail");
}

#[test]
fn view1_matrix_a_movements_in_the_focus_alone() {
    movements_in("the Focus alone");
}

#[test]
fn view1_matrix_a_movements_in_the_focus_split() {
    movements_in("the Focus split");
}

#[test]
fn view1_matrix_a_movements_in_fullscreen() {
    movements_in("fullscreen");
}

#[test]
fn view1_matrix_a_movements_in_the_timeline_over_fullscreen() {
    movements_in("the Timeline over fullscreen");
}

#[test]
fn view1_matrix_a_movements_in_the_focus_beside_fullscreen() {
    movements_in("the Focus beside fullscreen");
}

// The matrix (b): the orders of what comes at the same time.

/// The orders of `events` in which `legal` holds.
fn orders(events: &[char], legal: impl Fn(&str) -> bool) -> Vec<String> {
    let mut all = vec![String::new()];
    for _ in events {
        all = all
            .iter()
            .flat_map(|order| {
                let left = events.iter().filter(|e| !order.contains(**e));
                left.map(move |e| format!("{order}{e}"))
            })
            .collect();
    }
    all.retain(|order| legal(order));
    all
}

fn comes_before(order: &str, first: char, then: char) -> bool {
    order.find(first) < order.find(then)
}

/// The page for the covered Focus (p), an input delivered to the same target (d) and the answer to the read it asks (a),
/// Esc (x). `a` is after `d`, which asks it, and after `p`: one read of the Focus is out at a time, a later one replaces
/// it and its answer is dropped (`pages::Reads::focus`). Every order ends as the one without a race: the page, the
/// refresh, both while the Focus is seen.
#[test]
fn view1_matrix_b_a_page_for_the_covered_focus_in_every_order() {
    let ends = |order: &str, older: bool| {
        let mut scene = focus_scene();
        scene.seek.older = older;
        scene.model.app.key(key(KeyCode::Char('f')));
        scene.model.draw();
        for event in order.chars() {
            match event {
                'p' => scene.answer(true),
                'd' => assert_eq!(delivered(&mut scene, "A").as_ref(), Some(&scene.query)),
                'a' => {
                    let view = focus_items(3, &scene.id, true, scene.model.log.len());
                    let app = &mut scene.model.app;
                    app.accept_focus_page(&scene.query, None, Ok(view));
                }
                _ => {
                    scene.model.app.key(key(KeyCode::Esc));
                }
            }
            scene.model.draw();
        }
        assert!(scene.model.app.blocks.fullscreen().is_none());
        let guards = guards(&scene.model);
        let screen = scene.model.draw();
        scene.model.polls();
        scene.model.draw();
        scene.model.polls();
        let loaded = scene.model.app.blocks.loaded_body(&scene.id).is_some();
        let selected = scene.model.app.blocks.anchored();
        assert_eq!(selected.as_ref(), Some(&scene.id), "{order}: the selection");
        (guards, screen, scene.model.draw(), loaded)
    };
    let all = orders(&['p', 'd', 'a', 'x'], |order| {
        comes_before(order, 'd', 'a') && comes_before(order, 'p', 'a')
    });
    assert_eq!(all.len(), 8);
    for older in [true, false] {
        let calm = ends("xpda", older);
        assert_eq!(calm.0, (false, false), "older: {older}");
        for order in &all {
            let end = ends(order, older);
            assert_eq!(end.0, calm.0, "{order}, older: {older}: the protection");
            assert_eq!(end.1, calm.1, "{order}, older: {older}: the screen");
            assert_eq!(
                (&end.2, end.3),
                (&calm.2, calm.3),
                "{order}, older: {older}"
            );
        }
    }
}

/// The window of the renewed connection (w), the answer to the read of the bookmark's event (a), a movement (m). `a` is
/// after `w`, which asks it. Every order ends in the same protection, on the same screen and with the same selection as
/// the one without a race, the movement last, but for two that rightly end elsewhere, each on a screen of its own:
/// - a page down before `w`: it ended inside the long text of #35, and a renewed window keeps the event that is read, not
///   the row in it (as before this package): the screen is the one without the movement;
/// - Up without a selection takes the last block of the list, not the one above the bookmark's: before `a` there is none.
///   Before `w` nothing is asked then: the block that the reader chose is the bookmark (R-105).
#[test]
fn view1_matrix_b_a_movement_beside_the_bookmarks_answer_in_every_order() {
    let ends = |order: &str, movement: &str| {
        let (mut model, id, _, _) = pushed_off(31, true);
        let events = model.log[3..].to_vec();
        model.app.reset_blocks();
        model.draw();
        let mut asked = None;
        for event in order.chars() {
            match event {
                'w' => {
                    let last = i64::try_from(model.log.len()).expect("seq");
                    let mut window = window(last, events.clone());
                    window.older = true;
                    model.app.install_window(window);
                    let chosen = order == "mwa" && movement == "Up";
                    assert_eq!(
                        model.app.anchor_back(&Default::default()),
                        chosen,
                        "{order}"
                    );
                    asked = model.app.take_anchor();
                }
                'a' => match asked.take() {
                    Some(asked) => its_event(&mut model, &asked),
                    // The block that the reader chose is in the window: its event is not read by itself.
                    None => assert_eq!((order, movement), ("mwa", "Up")),
                },
                _ => match movement {
                    "a page down" => wheel(&mut model, false, None),
                    "to the end" => {
                        for _ in 0..10 {
                            wheel(&mut model, false, None);
                            model.draw();
                        }
                    }
                    "Tab" => model.leave(),
                    "Up" => {
                        model.app.key(key(KeyCode::Up));
                    }
                    other => unreachable!("{other}"),
                },
            }
            model.draw();
        }
        let (guards, screen) = (guards(&model), model.draw());
        for _ in 0..2 {
            model.polls();
            model.draw();
        }
        let loaded = model.app.blocks.loaded_body(&id).is_some();
        let selected = model.app.blocks.anchored().expect("a selection");
        assert_eq!(id, "m3");
        (guards, (selected, loaded), screen, model.draw())
    };
    let all = orders(&['w', 'a', 'm'], |order| comes_before(order, 'w', 'a'));
    assert_eq!(all, ["wam", "wma", "mwa"]);
    for movement in ["a page down", "to the end", "Tab", "Up"] {
        let calm = ends("wam", movement);
        assert_eq!(calm.0, (false, false), "{movement}");
        let selected = if movement == "Up" { "m35" } else { "m3" };
        assert_eq!(calm.1.0, selected, "{movement}");
        for order in &all {
            let end = ends(order, movement);
            assert_eq!(end.0, calm.0, "{order}, {movement}: the protection");
            let expected = match (order.as_str(), movement) {
                ("mwa", "a page down") => {
                    let rests = ends("wa", movement);
                    assert_ne!(rests.2, calm.2, "the page moves the screen");
                    (calm.1.clone(), rests.2, rests.3)
                }
                ("wma" | "mwa", "Up") => {
                    let last = (block("C0"), false);
                    assert_eq!(end.1, last, "{order}, {movement}");
                    let marked = |row: &String| row.starts_with("> 你：same words");
                    assert!(end.2.iter().any(marked), "{}", end.2.join("\n"));
                    let other = ends(if order == "wma" { "mwa" } else { "wma" }, movement);
                    (last, other.2, other.3)
                }
                _ => (calm.1.clone(), calm.2.clone(), calm.3.clone()),
            };
            assert_eq!(end.1, expected.0, "{order}, {movement}: the selection");
            let same = |now: &[String], then: &[String], what: &str| {
                let (now, then) = (now.join("\n"), then.join("\n"));
                assert_eq!(now, then, "{order}, {movement}: {what}\n{now}\n\n{then}");
            };
            same(&end.2, &expected.1, "the screen");
            same(
                &end.3,
                &expected.2,
                "the screen when nothing is read any more",
            );
        }
    }
}

// The matrix (c): what grows.

/// Off the screen: the rows of the block whose first row is at `at`, up to the next event, the input or the pane's end,
/// and whether that end cut some of them off: the last one is none that ends a block of these scenes, folded, open with
/// the twelve lines of a page, with an error or with a receipt.
fn height(model: &Model, at: usize) -> (usize, bool) {
    const HEADS: [&str; 6] = ["#", "助手 ", "输入 ", "你：", "已接受", "> 焦点"];
    const ENDS: [&str; 9] = [
        "块引用",
        "TEST-901-03 +8",
        "alpha 11",
        "tail 10",
        "uno",
        "（正文为空）",
        "读取中",
        "actions retry return",
        RECEIPT[2],
    ];
    let shown = model.draw();
    let head = |row: &String| HEADS.iter().any(|head| said(row).starts_with(head));
    let rows = shown[at + 1..].iter().take_while(|row| !head(row)).count();
    let next = said(&shown[at + rows + 1]);
    let more = next.starts_with('#') || next.starts_with("助手 ") || next.starts_with("输入 ");
    let ends = ENDS.iter().any(|end| shown[at + rows].contains(end));
    (rows + 1, !more && !ends)
}

/// The first row of the selected block, at the top of the list when the block is taller than the window.
fn stays(model: &Model, id: &str, what: &str) -> Result<(), String> {
    let Some(at) = first(model, id) else {
        return Err(format!("{what}: gone:\n{}", text(model)));
    };
    if height(model, at).1 && at != top(model) {
        return Err(format!(
            "{what}: taller, its first row at {at}:\n{}",
            text(model)
        ));
    }
    Ok(())
}

const RECEIPT: [&str; 3] = [
    "copied to file alpha.txt",
    "sha256 of the copy",
    "bytes of it 539",
];

/// `y` on the selected block; the job's receipt, which is not shown yet.
fn copy(model: &mut Model) -> blocks::JobDone {
    model.app.blocks.copy();
    let jobs = model.app.take_block_jobs();
    assert_eq!(jobs.len(), 1);
    jobs[0].copied(RECEIPT.map(str::to_owned).to_vec())
}

/// The keys of the list are the selected block's.
fn body_keys(model: &mut Model) {
    if model.app.stack.last() != Some(&Layer::Body) {
        model.app.key(key(KeyCode::Tab));
    }
    assert_eq!(model.app.stack.last(), Some(&Layer::Body));
}

/// The Enter key on the selected block, through the App: the keys go to the list for it and back to where they were. On a
/// block that is open, read or still read, it changes nothing on the screen (R-755).
fn enters(model: &mut Model, id: &str, what: &str) -> Result<(), String> {
    let editor = model.app.stack.last() != Some(&Layer::Body);
    body_keys(model);
    assert_eq!(model.app.blocks.anchored().as_deref(), Some(id), "{what}");
    let before = text(model);
    assert!(before.contains("> 焦点 list"), "{what}:\n{before}");
    let open = model.app.blocks.is_expanded(id) && !before.contains("DB_BUSY");
    model.app.key(key(KeyCode::Enter));
    let after = text(model);
    if open && after != before {
        return Err(format!("{what}: Enter moves:\n{before}\n{after}"));
    }
    if editor {
        model.app.key(key(KeyCode::Tab));
    }
    Ok(())
}

/// One cell: `kind` grows, with `new` events below while the keys pin the window, or with the keys in the editor. Enter is
/// also pressed at `again`: before the events, between them and the growth, or after it, in every cell, by the key. Only a
/// new receipt of the block's own copy, and new rows under a pane that follows them, may take the first row of a block that
/// is taller than the window. Returns whether that Enter was pressed.
fn grows(
    kind: &str,
    size: (u16, u16),
    new: Option<usize>,
    again: &str,
    below: usize,
) -> Result<bool, String> {
    let what = format!("{kind}, {size:?}, new rows {new:?}, Enter {again}, {below} rows below");
    let mut model = Model::bytes(false);
    model.size = size;
    let gate = Gate::on(&mut model);
    let _opened = Opened(gate.clone());
    if kind == "its own retry" {
        Busy::on(&mut model);
    }
    rows(&mut model, 40);
    let above = lines(&mut model, "north");
    let above_block = above.clone();
    let own = match kind {
        "its own second part" => part(&mut model, "parts", 0, "uno\n", false),
        "an observation" => {
            let mut event = model.check();
            let seen: Vec<_> = (0..12)
                .map(|n| json!({"test_id":format!("TEST-901-{n:02}"),"status":"PASS"}))
                .collect();
            event["payload"]["observations"] = json!(seen);
            // A check of its own, with what it observed.
            event["seq"] = json!(model.log.len() + 1);
            event["payload"]["evidence_id"] = json!("observed");
            let event = model.record(event);
            model.app.event(&event);
            event
        }
        _ => lines(&mut model, "alpha"),
    };
    let id = blocks_of(&own).last().expect("its block").clone();
    rows(&mut model, below);
    // With no rows below, the block is the last one of the pane.
    let south = (below > 0 || kind == "the block below").then(|| lines(&mut model, "south"));
    let neighbour = match kind {
        "the block above" => Some(above),
        "the block below" => south,
        _ => None,
    };
    model.draw();
    if let Some(event) = &neighbour {
        gate.hold(event);
        let other = id_of(event);
        press(&mut model.app, &other);
        press(&mut model.app, &other);
        assert!(model.app.blocks.is_expanded(&other), "{what}");
        model.app.poll_blocks();
    }
    select(&mut model, &id);
    assert_eq!(model.app.body_scroll, 0, "{what}: at the end");
    if new.is_none() {
        // The keys are the editor's again: the pane follows its end.
        model.leave();
    }
    let receipt = (kind == "another block's receipt").then(|| {
        select(&mut model, &id_of(&above_block));
        model.draw();
        let done = copy(&mut model);
        select(&mut model, &id);
        if new.is_none() {
            model.leave();
        }
        done
    });
    model.draw();
    let _ = first(&model, &id).ok_or_else(|| format!("{what}: not there:\n{}", text(&model)))?;
    // What has to be there before the growth.
    match kind {
        "its own body" => {
            gate.hold(&own);
            enters(&mut model, &id, &what)?;
        }
        "its own body under an old receipt" => {
            let done = copy(&mut model);
            model.app.block_job_done(done);
            assert!(text(&model).contains(RECEIPT[2]), "{}", text(&model));
            gate.hold(&own);
            enters(&mut model, &id, &what)?;
        }
        "its own retry" => {
            enters(&mut model, &id, &what)?;
            model.polls();
            assert!(text(&model).contains("DB_BUSY"), "{}", text(&model));
        }
        "its own second part"
        | "a copy's receipt"
        | "another block's receipt"
        | "a receipt that the Timeline hid"
        | "a receipt that fullscreen hid" => {
            enters(&mut model, &id, &what)?;
            arrives(&mut model, &id);
            model.draw();
            if kind == "its own second part" {
                let tail: String = (0..42).map(|n| format!("tail {n:02}\n")).collect();
                let event = part(&mut model, "parts", 4, &tail, true);
                gate.hold(&event);
                model.app.poll_blocks();
                stays(&model, &id, &format!("{what}: the part came"))?;
                // This Enter reads the part, so lines may change under the first row; those after it change nothing.
                // It is an event of its own: a pane that follows would go on with it, so the reader clicks the block first.
                if new.is_none() {
                    press(&mut model.app, &id);
                }
                body_keys(&mut model);
                model.app.key(key(KeyCode::Enter));
                if new.is_none() {
                    model.leave();
                }
            }
        }
        _ => {}
    }
    model.app.poll_blocks();
    stays(&model, &id, &format!("{what}: before"))?;
    let mut pressed = false;
    let mut press = |model: &mut Model, when: &str| {
        if when == again {
            enters(model, &id, &what)?;
            model.app.poll_blocks();
            stays(model, &id, &format!("{what}: Enter {when}"))?;
            pressed = true;
        }
        Ok::<(), String>(())
    };
    press(&mut model, "before")?;
    rows(&mut model, new.unwrap_or(0));
    stays(&model, &id, &format!("{what}: the new rows"))?;
    press(&mut model, "between")?;
    match kind {
        "its own retry" | "an observation" => {
            enters(&mut model, &id, &what)?;
            model.polls();
        }
        "a copy's receipt" => {
            let done = copy(&mut model);
            model.app.block_job_done(done);
        }
        "another block's receipt" => {
            model.app.block_job_done(receipt.expect("its receipt"));
        }
        // It came, and was counted by the frame of the other view: back in the list it is no news.
        "a receipt that the Timeline hid" => {
            let done = copy(&mut model);
            timeline(&mut model);
            model.app.block_job_done(done);
            model.draw();
            model.app.key(key(KeyCode::Esc));
        }
        "a receipt that fullscreen hid" => {
            let done = copy(&mut model);
            body_keys(&mut model);
            model.app.key(key(KeyCode::Char('f')));
            assert!(text(&model).contains("全屏 "), "{}", text(&model));
            model.app.block_job_done(done);
            model.draw();
            model.app.key(key(KeyCode::Esc));
        }
        _ => {
            gate.let_go();
            let grown = neighbour.as_ref().map_or_else(|| id.clone(), id_of);
            arrives(&mut model, &grown);
        }
    }
    if kind == "a copy's receipt" {
        // The one growth that shows the end instead: of a block that is taller than the window.
        let shown = text(&model);
        for row in RECEIPT {
            if !shown.contains(row) {
                return Err(format!("{what}: its receipt is not seen:\n{shown}"));
            }
        }
        if first(&model, &id).is_none() {
            // It fills the window from the top down to the receipt.
            let (rows, _) = height(&model, top(&model));
            let end = &model.draw()[top(&model) + rows - 1];
            if !end.contains(RECEIPT[2]) {
                return Err(format!("{what}: there is room for its first row:\n{shown}"));
            }
        }
        if again == "after" {
            // The block is open and read: Enter changes nothing.
            enters(&mut model, &id, &what)?;
            pressed = true;
        }
        for _ in 0..3 {
            model.app.poll_blocks();
            if text(&model) != shown {
                return Err(format!("{what}: idle:\n{shown}\n{}", text(&model)));
            }
        }
        return Ok(pressed);
    }
    if kind == "a receipt that the Timeline hid" && new > Some(0) {
        // The keys are the editor's again: the pane follows the new rows (P6), which take the first row of a tall block.
        // Enter on it, open and read, changes nothing of that.
        let shown = text(&model);
        if again == "after" {
            enters(&mut model, &id, &what)?;
            model.app.poll_blocks();
            pressed = true;
        }
        if !newest(&model) || text(&model) != shown {
            return Err(format!("{what}: not followed:\n{}", text(&model)));
        }
        return Ok(pressed);
    }
    stays(&model, &id, &format!("{what}: grown"))?;
    press(&mut model, "after")?;
    // Enter opened it as well: its body comes when it is read, at the latest here.
    if neighbour.is_some() {
        arrives(&mut model, &id);
        stays(&model, &id, &format!("{what}: its body came"))?;
    }
    let shown = text(&model);
    for _ in 0..3 {
        model.app.poll_blocks();
        if text(&model) != shown {
            return Err(format!("{what}: idle:\n{shown}\n{}", text(&model)));
        }
    }
    Ok(pressed)
}

fn growths(kind: &str) {
    let (mut wrong, mut pressed) = (Vec::new(), 0);
    for size in [(100, 40), (94, 16)] {
        for new in [Some(0), Some(1), Some(3), None] {
            for again in ["before", "between", "after"] {
                for below in [0, 2] {
                    match grows(kind, size, new, again, below) {
                        Ok(enter) => pressed += usize::from(enter),
                        Err(why) => wrong.push(why),
                    }
                }
            }
        }
    }
    println!("{}", wrong.join("\n\n"));
    assert!(
        wrong.is_empty(),
        "{} cells:\n{}\n\nthe first:\n{}",
        wrong.len(),
        wrong
            .iter()
            .map(|cell| cell.lines().next().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n"),
        wrong[0]
    );
    // There is no cell that cannot press it.
    assert_eq!(pressed, 2 * 4 * 3 * 2, "{kind}: the key in every cell");
}

#[test]
fn view1_matrix_c_its_own_body_grows() {
    growths("its own body");
}

#[test]
fn view1_matrix_c_its_own_retry_grows() {
    growths("its own retry");
}

#[test]
fn view1_matrix_c_its_own_second_part_grows() {
    growths("its own second part");
}

#[test]
fn view1_matrix_c_the_block_above_grows() {
    growths("the block above");
}

#[test]
fn view1_matrix_c_the_block_below_grows() {
    growths("the block below");
}

#[test]
fn view1_matrix_c_an_observation_grows() {
    growths("an observation");
}

#[test]
fn view1_matrix_c_a_copys_receipt_grows() {
    growths("a copy's receipt");
}

#[test]
fn view1_matrix_c_its_body_grows_under_an_old_receipt() {
    growths("its own body under an old receipt");
}

#[test]
fn view1_matrix_c_another_blocks_receipt_grows() {
    growths("another block's receipt");
}

#[test]
fn view1_matrix_c_a_receipt_that_the_timeline_hid() {
    growths("a receipt that the Timeline hid");
}

#[test]
fn view1_matrix_c_a_receipt_that_fullscreen_hid() {
    growths("a receipt that fullscreen hid");
}

// THE RULE (Amendment 6), over every order of what can happen to a block that was selected with the mouse at the end of
// the list. What is expected comes from the acts alone: the newest event on the screen when the reader selected, whether
// they went to the end since, whether the keys are in the list, and whether the first row of the block was in the last
// frame of the list, at the same size. What is there is read off the screen.

/// An event (n), the late body (b), a frame (.), Tab (q), a renewed connection (r), one that missed an event (R), another
/// size and back (z), the Timeline and back (t), a click on the same block (c), End (e).
const ACTS: [char; 10] = ['n', 'b', '.', 'q', 'r', 'R', 'z', 't', 'c', 'e'];

/// The ways down of a page key (d) and of the wheel (w), as far as the end, and the wheel up and down again (u).
const WAYS: [char; 3] = ['d', 'w', 'u'];

/// What the table judges, each at least once.
const RULES: [&str; 8] = [
    "the first row: nothing newer than what they had seen",
    "the first row: the keys are in the list",
    "the end: a newer event",
    "the end: the reader went there",
    "the end: the first row was not in the last window of this size",
    "none: the reader went to the end, the keys are in the list",
    "none: not in the last window of this size, the keys are in the list",
    "the end: no block is known between two connections",
];

struct Told {
    model: Model,
    gate: Arc<Gate>,
    _opened: Opened,
    /// The selected block's event, and the block that waits for its body: itself or the one below.
    seq: i64,
    id: String,
    grows: String,
    size: (u16, u16),
    late: bool,
    /// The newest event on the screen at the end of the list, and what that was when the reader selected.
    painted: i64,
    seen: i64,
    gone: bool,
    keys: bool,
    /// The size of the last frame of the list, when it was at its end and had the first row.
    there: Option<(u16, u16)>,
    screen: Vec<String>,
    /// The rule of the last frame, and how often each was.
    rule: &'static str,
    judged: Judged,
}

impl Told {
    fn new(size: (u16, u16), own: bool) -> Self {
        let (mut model, gate, opened, id, grows) = clicked(size, own);
        // The newest row of the list is an event's own, which no body pushes up.
        rows(&mut model, 1);
        let screen = model.draw();
        let mut told = Self {
            seq: id[1..].parse().expect("its number"),
            painted: model.log.len() as i64,
            seen: 0,
            model,
            gate,
            _opened: opened,
            id,
            grows,
            size,
            late: false,
            gone: false,
            keys: false,
            there: Some(size),
            screen,
            rule: "",
            judged: Judged::new(),
        };
        told.clicks();
        told
    }

    fn has(&self, text: &str) -> bool {
        self.screen.iter().any(|row| row.contains(text))
    }

    fn newest(&self) -> bool {
        self.has(&format!("#{} run.mode_changed", self.model.log.len()))
    }

    /// The last row of the list on the screen, above the text of the last exchange.
    fn foot(&self) -> Option<String> {
        let text = self.screen.iter().position(|row| row.contains("你："))?;
        self.screen.get(text.checked_sub(1)?).cloned()
    }

    /// A press on the first row or a line of the block, when the last screen shows one: it is selected again. The press
    /// itself goes where the App has that row.
    fn clicks(&mut self) {
        let own = [
            format!("#{} public.message", self.seq),
            format!("展开 message {} ", self.id),
            "  tower ".to_owned(),
        ];
        let shown = own.iter().any(|own| self.has(own));
        let frame = self.model.app.frame_body.borrow();
        let hit = frame.hits.iter().any(|(_, hit)| *hit == self.id);
        drop(frame);
        assert_eq!(hit, shown, "the row to press:\n{}", self.screen.join("\n"));
        if shown {
            // No second press of a pair, which would open it.
            self.model.app.clicks.reset();
            press(&mut self.model.app, &self.id);
            (self.seen, self.gone) = (self.painted, false);
        }
    }

    /// A frame while the connection is renewed and no block is known: it ends at the newest event that the App has, and
    /// what it shows was seen (R-807).
    fn between(&mut self, last: i64, screen: Vec<String>) -> Result<(), String> {
        self.screen = screen;
        *self.judged.entry(RULES[7]).or_default() += 1;
        if !self.has(&format!("#{last} run.mode_changed")) {
            return Err(format!("{}:\n{}", RULES[7], self.screen.join("\n")));
        }
        self.painted = last;
        // Without that row it is the frame before, with it, that the block is brought back to.
        if self.has(&format!("#{} public.message", self.seq)) {
            self.there = Some(self.model.size);
        }
        Ok(())
    }

    /// A frame of the list, judged by the rule.
    fn frame(&mut self) -> Result<(), String> {
        self.screen = self.model.draw();
        assert_eq!(self.has("> 焦点 list"), self.keys, "{}", text(&self.model));
        let first = self.has(&format!("#{} public.message", self.seq));
        let newest = self.newest();
        let there = self.there == Some(self.model.size);
        let newer = self.model.log.len() as i64 > self.seen;
        let (rule, holds) = match (self.keys, self.gone) {
            (true, true) => (RULES[5], true),
            (false, true) => (RULES[3], newest),
            (true, _) if !there => (RULES[6], true),
            (false, _) if !there => (RULES[4], newest),
            (true, _) => (RULES[1], first),
            (false, _) if newer => (RULES[2], newest),
            (false, _) => (RULES[0], first),
        };
        self.rule = rule;
        *self.judged.entry(rule).or_default() += 1;
        if !holds {
            return Err(format!("{rule}:\n{}", self.screen.join("\n")));
        }
        self.there = first.then_some(self.model.size);
        if newest {
            self.painted = self.model.log.len() as i64;
        }
        Ok(())
    }

    /// End with the keys in the list. The open block takes it until its last line was on the screen; from there, and from
    /// a window that is kept over the end, it leads to the end of the list. The reader went there when the screen says so:
    /// it is another one than before the key, and the newest event is on it.
    fn ends(&mut self) -> Result<(), String> {
        self.frame()?;
        let (own, last) = (self.id == self.grows, self.has("tower 59"));
        let (held, foot) = (!self.newest(), self.foot());
        let before = self.screen.clone();
        self.model.app.key(key(KeyCode::End));
        self.model.app.poll_blocks();
        if !self.keys || own && !self.late {
            return self.frame();
        }
        self.screen = self.model.draw();
        if own && !last {
            // The block's: the list stands at its end when that is there too, or the first row, for which it is held. A
            // window that was pinned above a new event keeps its last row.
            let first = self.has(&format!("#{} public.message", self.seq));
            let stays = held && foot.is_some() && self.foot() == foot;
            if !self.has("tower 59") || !self.newest() && !first && !stays {
                return Err(format!(
                    "End, not its last line:\n{}",
                    self.screen.join("\n")
                ));
            }
        } else {
            self.gone |= self.screen != before;
            if !self.newest() {
                return Err(format!("End, not the end:\n{}", self.screen.join("\n")));
            }
        }
        self.frame()
    }

    /// PageDown, or the wheel beside the block, until the newest event is on the screen. By the two screens of a step, the
    /// one before it and the one after it, the reader went to the end, or nothing moved. An open block has the page keys
    /// of the list for itself.
    fn goes_down(&mut self, keyed: bool) -> Result<(), String> {
        let keyed = keyed && !(self.keys && self.id == self.grows);
        for _ in 0..40 {
            let before = std::mem::take(&mut self.screen);
            match keyed {
                true => _ = self.model.app.key(key(KeyCode::PageDown)),
                false => wheel(&mut self.model, false, None),
            }
            self.screen = self.model.draw();
            let moved = self.screen != before;
            self.gone |= moved && self.newest();
            if self.newest() || !moved {
                break;
            }
        }
        if !self.newest() {
            return Err(format!("not the end:\n{}", self.screen.join("\n")));
        }
        self.frame()
    }

    fn act(&mut self, act: char) -> Result<(), String> {
        match act {
            'n' => rows(&mut self.model, 1),
            'b' => {
                self.late = true;
                self.gate.let_go();
                if self.model.app.blocks.is_expanded(&self.grows) {
                    arrives(&mut self.model, &self.grows);
                }
            }
            '.' => self.frame()?,
            'q' => {
                self.model.app.key(key(KeyCode::Tab));
                self.keys = !self.keys;
            }
            'r' | 'R' => {
                for (last, screen) in renewed(&mut self.model, usize::from(act == 'R')) {
                    self.between(last, screen)?;
                }
                self.model.app.poll_blocks();
                if self.late && self.id == self.grows {
                    arrives(&mut self.model, &self.grows);
                }
            }
            'z' => {
                self.act('Z')?;
                self.frame()?;
                self.model.size = self.size;
                self.frame()?;
            }
            // Another size, to stay.
            'Z' => self.model.size = (self.size.0 - 10, self.size.1 + 2),
            't' => {
                timeline(&mut self.model);
                self.model.app.key(key(KeyCode::Esc));
                self.keys = false;
                self.frame()?;
            }
            'c' => self.clicks(),
            'd' | 'w' => {
                self.frame()?;
                self.goes_down(act == 'd')?;
            }
            'u' => {
                self.frame()?;
                wheel(&mut self.model, true, None);
                let up = self.model.draw();
                if up != self.screen {
                    self.screen = up;
                    self.goes_down(false)?;
                }
            }
            _ => self.ends()?,
        }
        Ok(())
    }

    /// The acts one after the other, the body at the end when it was not among them, and a last frame, which stays.
    fn goes(&mut self, order: &str) -> Result<(), String> {
        for (n, act) in order.chars().enumerate() {
            let what = |why| format!("{order:?}, act {n} {act:?}: {why}");
            self.act(act).map_err(what)?;
        }
        if !self.late {
            self.act('b')?;
        }
        self.frame()
            .map_err(|why| format!("{order:?}, the last frame: {why}"))?;
        self.model.app.poll_blocks();
        if self.model.draw() != self.screen {
            return Err(format!(
                "{order:?}: painted again\n{}",
                self.screen.join("\n")
            ));
        }
        Ok(())
    }
}

/// Every order of `acts` of up to `longest`, the body at most once, the shorter ones first.
fn orders_of(acts: &[char], longest: u32) -> Vec<String> {
    let mut all = Vec::new();
    let mut last = vec![String::new()];
    for _ in 0..longest {
        let longer = last.iter().flat_map(|order| {
            let next = acts
                .iter()
                .filter(|act| **act != 'b' || !order.contains('b'));
            next.map(move |act| format!("{order}{act}"))
        });
        last = longer.collect();
        all.extend(last.iter().cloned());
    }
    all
}

/// The orders in one scene: what failed, the shortest first, and how often each rule was judged.
fn table(size: (u16, u16), own: bool, orders: &[String]) -> (Vec<String>, Judged) {
    let (mut wrong, mut judged) = (Vec::new(), Judged::new());
    for order in orders {
        let mut told = Told::new(size, own);
        if let Err(why) = told.goes(order) {
            wrong.push(format!("{size:?}, own body {own}, {why}"));
        }
        for (rule, times) in told.judged {
            *judged.entry(rule).or_default() += times;
        }
    }
    (wrong, judged)
}

fn told(wrong: &[String]) -> String {
    let heads = wrong.iter().take(40).filter_map(|cell| cell.lines().next());
    let heads: Vec<_> = heads.collect();
    format!(
        "{} orders:\n{}\n\nthe first:\n{}",
        wrong.len(),
        heads.join("\n"),
        wrong[0]
    )
}

const SCENES: [((u16, u16), bool); 4] = [
    ((95, 17), true),
    ((95, 17), false),
    ((116, 28), true),
    ((116, 28), false),
];

/// All orders of up to three acts in the scene `n`; every one of `rules` was judged.
fn table_of(n: usize) {
    judges_all(n, &orders_of(&ACTS, 3), &[0, 1, 2, 7]);
}

fn judges_all(n: usize, orders: &[String], rules: &[usize]) {
    let (size, own) = SCENES[n];
    let (wrong, judged) = table(size, own, orders);
    println!("{judged:#?}");
    assert!(wrong.is_empty(), "{}", told(&wrong));
    for rule in rules.iter().map(|rule| RULES[*rule]) {
        assert!(judged.contains_key(rule), "{size:?}, {own}: {rule}");
    }
}

/// R-801: a page key, the wheel and the wheel up and down again among the other acts, up to three of them.
fn table_of_ways(n: usize) {
    let mut orders = orders_of(&[&ACTS[..], &WAYS].concat(), 3);
    orders.retain(|order| order.contains(WAYS));
    judges_all(n, &orders, &[0, 1, 2, 3, 5]);
}

#[test]
fn view1_table_the_ways_down_over_its_own_body() {
    table_of_ways(0);
}

#[test]
fn view1_table_the_ways_down_over_the_body_below() {
    table_of_ways(1);
}

#[test]
fn view1_table_its_own_body_in_a_small_pane() {
    table_of(0);
}

#[test]
fn view1_table_the_body_below_in_a_small_pane() {
    table_of(1);
}

#[test]
fn view1_table_its_own_body_in_a_large_pane() {
    table_of(2);
}

#[test]
fn view1_table_the_body_below_in_a_large_pane() {
    table_of(3);
}

/// The long form, by hand: all orders of up to `HOH_VIEW1_TABLE` acts, 5 without it.
#[test]
#[ignore = "runs for minutes"]
fn view1_table_long() {
    let longest = std::env::var("HOH_VIEW1_TABLE").map_or(5, |n| n.parse().expect("a number"));
    let (begin, orders) = (Instant::now(), orders_of(&ACTS, longest));
    // The shortest order that fails is the first one told.
    let parts: Vec<Vec<String>> = (0..2)
        .map(|part| orders.iter().skip(part).step_by(2).cloned().collect())
        .collect();
    let mut found = std::thread::scope(|threads| {
        let cells = SCENES
            .iter()
            .flat_map(|scene| parts.iter().map(move |part| (scene, part)));
        let cells: Vec<_> = cells
            .map(|((size, own), part)| threads.spawn(|| table(*size, *own, part)))
            .collect();
        let done = cells.into_iter().map(|cell| cell.join().expect("a table"));
        done.collect::<Vec<_>>()
    });
    let mut wrong: Vec<_> = found.iter_mut().flat_map(|cell| cell.0.drain(..)).collect();
    wrong.sort_by_key(|cell| cell.split('"').nth(1).map_or(0, str::len));
    println!(
        "{} orders in {} scenes: {:?}",
        orders.len(),
        SCENES.len(),
        begin.elapsed()
    );
    for rule in RULES {
        let times = found.iter().filter_map(|cell| cell.1.get(rule));
        println!("  {:>8} {rule}", times.sum::<usize>());
    }
    assert!(wrong.is_empty(), "{}", told(&wrong));
}

/// The orders of the review of round 4, a space of it a frame, each with the rule that its last frame was judged by.
fn reviewed(scenes: &[((u16, u16), bool)], orders: &[&str], last: &str) {
    let mut wrong = Vec::new();
    for (size, own) in scenes {
        for order in orders {
            let mut scene = Told::new(*size, *own);
            if let Err(why) = scene.goes(order) {
                wrong.push(format!("{size:?}, own body {own}, {why}"));
            } else if scene.rule != last {
                wrong.push(format!(
                    "{size:?}, own body {own}, {order:?}: {}",
                    scene.rule
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", told(&wrong));
}

/// Longer ones: the way to the end of the list ends what is kept, the next selection ends that, and no Tab does either.
#[test]
fn view1_table_the_reader_went_to_the_end_of_the_list() {
    let own = [SCENES[0], SCENES[2]];
    // The large pane has room for both blocks: End finds nothing below its window there.
    let below = [SCENES[1]];
    reviewed(&below, &["q.b.e.n.b"], RULES[5]);
    reviewed(&own, &["q.b.e.e.q", "q.b.ee.q.t"], RULES[3]);
    reviewed(&own[..1], &["qnb.e.eq.r"], RULES[3]);
    // In the large pane the block's End leads to the end of the list as well, and the second one moves nothing (R-801).
    reviewed(&own[1..], &["qnb.e.uq.r"], RULES[3]);
    reviewed(&own[1..], &["qnb.e.eq.r"], RULES[2]);
    // The first row had left before a new event came under the pinned window: the block's End moves neither.
    reviewed(&own[..1], &["bqzne", "qbzne", "bqzn.e"], RULES[6]);
    reviewed(&below, &["q.b.e.q", "q.n.e.q.b", "qnb.eq.r"], RULES[3]);
    reviewed(&below, &["q.n.e.c.b", "q.n.e.c.q.q.b"], RULES[1]);
    reviewed(
        &below,
        &["q.n.e.q.c.b", "q.n.e.c.q.b", "qq.b", "q.q.qq.b"],
        RULES[0],
    );
    // R-801: PageDown, the wheel and End where they move nothing, and the wheel after a way up.
    let still = ["d.b", "w.b", "db", "wwb", "ddw.b", "u.c.d.b", "q.e.q.b"];
    reviewed(&below, &still, RULES[0]);
    let still = ["q.d.b", "q.w.b", "q.e.b", "d.q.b", "q.eew.b", "q.u.c.e.b"];
    reviewed(&below, &still, RULES[1]);
    reviewed(&below, &["u.b", "ub", "u.n.b", "q.u.b.q"], RULES[3]);
    reviewed(&below, &["q.u.b", "u.q.b", "q.u.d.b"], RULES[5]);
}

const THREE: [((u16, u16), bool); 3] = [((95, 17), false), ((100, 21), false), ((79, 14), false)];

/// R-750: a new event was painted under a clicked block, then the keys go to the list: its first row stays there when the
/// block below grows late. Back in the editor the new event is followed again.
#[test]
fn view1_r750_the_keys_in_the_list_keep_the_first_row_over_events_that_were_seen() {
    let pinned = ["q.n.b", "n.q.b", "n.q.c.b", "n.q.n.b", "nq.b", "n.qb"];
    reviewed(&THREE, &pinned, RULES[1]);
    let left = ["n.q.b.q", "n.q.n.b.q", "n.q.bq", "n.b"];
    reviewed(&THREE, &left, RULES[2]);
}

/// The same in a window of events that is full: each new one takes an old one out, so the document does not grow.
#[test]
fn view1_r750_a_full_window_keeps_the_first_row_as_well() {
    let mut wrong = Vec::new();
    for keys in [true, false] {
        for (many, each) in [(12, 1), (12, 12), (30, 1), (30, 30)] {
            let mut model = Model::bytes(false);
            model.size = (95, 17);
            model.app.set_transcript_capacity(48);
            rows(&mut model, 70);
            let id = id_of(&lines(&mut model, "tower"));
            rows(&mut model, 4);
            model.draw();
            press(&mut model.app, &id);
            if keys {
                model.app.key(key(KeyCode::Tab));
            }
            assert!(first(&model, &id).is_some());
            for _ in 0..many / each {
                rows(&mut model, each);
                model.draw();
            }
            if (first(&model, &id).is_some(), newest(&model)) != (keys, !keys) {
                wrong.push(format!("{keys}, {many} by {each}:\n{}", text(&model)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// R-751: Tab and an event in one frame or in two, another size while the keys are in the list, the body in the frame of
/// that size or in the next one: back in the editor the pane ends at the end, on one screen.
#[test]
fn view1_r751_leaving_the_list_follows_what_came_whatever_was_painted_between() {
    let own = |own| [(95, 17), (87, 16), (98, 18)].map(|size| (size, own));
    let scenes = [own(true), own(false)].concat();
    reviewed(&scenes, &["qn.b.q", "q.n.b.q"], RULES[2]);
    // At another size nothing is kept for a frame.
    let orders = ["q.n.bZ.q.", "q.n.Z.b.q."];
    for (size, own) in scenes {
        let ends = orders.map(|order| {
            let mut scene = Told::new(size, own);
            scene
                .goes(order)
                .unwrap_or_else(|why| panic!("{size:?}, {own}, {why}"));
            assert!(scene.newest(), "{order}:\n{}", scene.screen.join("\n"));
            scene.screen.join("\n")
        });
        assert_eq!(ends[0], ends[1], "{size:?}, own body {own}");
    }
}

/// R-752: the connection is renewed (R: an event was missed) beside an event, the late body and Tab: the event is newer
/// than what the reader had seen, whatever was painted before the connection was lost.
#[test]
fn view1_r752_a_renewed_connection_forgets_no_event_that_is_followed() {
    let orders = [
        "n.r.b",
        "nr.b",
        "nrb",
        "r.n.b",
        "rnb",
        "R.b",
        "Rb",
        "q.R.q.b",
        "q.R.b.q",
        "q.n.r.q.b",
        "q.n.q.r.b",
        "q.n.rq.b",
        "q.n.q.b",
        "q.n.b.q",
    ];
    reviewed(&[((95, 17), true)], &orders, RULES[2]);
    // Nothing came: the notice of the renewal is no news, and what the reader had left stays left.
    let calm = ["r.b", "rb", "q.r.q.b", "r.r.b", "n.c.r.b", "R.c.r.b"];
    reviewed(&[((95, 17), true)], &calm, RULES[0]);
}

/// The same Run attached again keeps what the reader had seen and that they went to the end.
#[test]
fn view1_r752_the_same_run_attached_again_keeps_both_facts() {
    // R-801: a wheel that moves nothing is no way to the end.
    for (missed, wheels, gone) in [
        (0, &[][..], false),
        (1, &[], false),
        (0, &[false], false),
        (0, &[true, false], true),
    ] {
        let what = format!("missed {missed}, the wheel {wheels:?}");
        let (mut model, gate, _opened, id, _) = clicked((95, 17), true);
        rows(&mut model, 1);
        model.draw();
        model.app.clicks.reset();
        press(&mut model.app, &id);
        for up in wheels {
            let shown = model.draw();
            wheel(&mut model, *up, None);
            assert_eq!(model.draw() != shown, gone, "{what}");
        }
        model.draw();
        model.app.attach("R", "RUNNING");
        model.draw();
        for _ in 0..missed {
            model.filler();
        }
        installs(&mut model, "R");
        model.draw();
        assert!(model.app.anchor_back(&Default::default()), "{what}");
        gate.let_go();
        arrives(&mut model, &id);
        let kept = first(&model, &id).is_some();
        let follows = missed > 0 || gone;
        let shown = text(&model);
        assert_eq!(
            (kept, newest(&model)),
            (!follows, follows),
            "{what}:\n{shown}"
        );
    }
}

/// Another Run counts its events from the first one: what was seen of the former is nothing seen of it.
#[test]
fn view1_r752_another_run_starts_with_nothing_seen() {
    let (mut model, gate, _opened, id, _) = clicked((95, 17), true);
    let last = model.log.len() + 1;
    rows(&mut model, 10);
    model.draw();
    let mut events = model.log.clone();
    for event in &mut events {
        event["run_id"] = json!("Q");
    }
    model.app.attach("Q", "RUNNING");
    let seq = i64::try_from(last).expect("seq");
    let mut window = window(seq, events[..last].to_vec());
    window.snapshot["run_id"] = json!("Q");
    model.app.install_window(window);
    model.draw();
    model.app.clicks.reset();
    press(&mut model.app, &id);
    press(&mut model.app, &id);
    model.app.poll_blocks();
    model.draw();
    model.app.event(&events[last]);
    gate.let_go();
    arrives(&mut model, &id);
    let shown = text(&model);
    let new = format!("#{} run.mode_changed", last + 1);
    assert!(shown.contains(&new), "{new}:\n{shown}");
}

// The walk (DC-VIEW-1 Amendments 4 and 5): random keys, wheel, answers, events, receipts, views and sizes. What must hold
// is read off the drawn screen and nothing else, after every step, and it is counted how often each rule was judged.

/// One step of the walk. Its number chooses among what the screen offers, so a shorter sequence still means something.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Key(KeyCode),
    /// The same key twice before a frame.
    Twice(KeyCode),
    /// Up or down, over the selected block or beside every block.
    Wheel(bool, bool),
    /// One of the blocks with a row on the screen, by one press or two.
    Click(usize, bool),
    /// So many events without a block.
    Events(usize),
    /// A message of so many lines, its body held or not, and a row after it.
    Message(usize, bool),
    /// The held bodies come; so many events in the same frame.
    Late(usize),
    /// `y` on the selected block: its receipt comes with a later step.
    Copy,
    Receipt,
    Question,
    View(usize),
    Size(u16, u16),
    /// The scene of those rules: at the end of the list a message of so many lines is open and read, the keys are its own.
    Opens(usize),
    /// The rules that a sequence of keys states.
    ReadsThrough,
    Ends,
    Again,
    Hides,
    /// I5: every way to page in a view, over the open block in fullscreen or not.
    Pages(usize, bool),
    /// The scene of I6: so many lines wait, and one of the blocks on the screen is selected.
    Waits(usize, usize),
}

/// Whether the first row of the selected block was in the last frame of the list at its end.
#[derive(Clone, Copy, Debug, PartialEq)]
enum There {
    /// It was not.
    Nothing,
    /// The text of the last exchange is selected, which the walk does not follow.
    Text,
    /// The screen did not tell whether the list stood at its end.
    Unknown,
    First(i64),
}

/// What a step finds on the screen.
struct Stood {
    listed: bool,
    keys: bool,
    dialog: bool,
    /// Lines of the marked open block are there; its last one is; it is folded.
    reads: bool,
    last: bool,
    folded: bool,
    end: bool,
    draft: bool,
    timeline: bool,
}

struct Walk {
    model: Model,
    gate: Arc<Gate>,
    _opened: Opened,
    /// The messages: the number of the event, the lines of the body.
    texts: std::collections::BTreeMap<i64, usize>,
    held: Vec<String>,
    copies: Vec<(i64, blocks::JobDone)>,
    asked: bool,
    /// The newest event on the screen when the list stood at its end; none known when a small pane cut that end.
    painted: Option<i64>,
    /// The three facts of THE RULE. What that was when the reader selected, by the act, the same block too.
    seen: Option<i64>,
    /// They went to the end of the list by a key, the wheel or a text since; none known when the screen does not tell
    /// whether the open block or the list took the key.
    gone: Option<bool>,
    /// The keys are in the list. A question that waits leaves them there.
    keys: bool,
    /// The reader stands away from the end, by the screen after their own step, and did when the keys went to the list:
    /// leaving it brings that place back.
    away: bool,
    entered: bool,
    /// The selected block is not open: by the last screen that told, and no act since selected or opened one.
    shut: bool,
    /// The last frame of the list and its size, and whether the list stood at its end in it, as far as the screen told.
    last: (Vec<String>, (u16, u16), bool),
    shown: Vec<String>,
    /// The frames of the list that no rule and no reason was given for yet.
    drawn: usize,
    /// How often a rule was judged, by what it was judged of.
    judged: Judged,
}

type Judged = std::collections::BTreeMap<&'static str, usize>;

/// What the quick walk judges, each at least once.
const JUDGED: [&str; 23] = [
    "I1 every line of an open block, over pages",
    "I2 the last line of a block that did not show it",
    "I2 the end of the list after it",
    "I3 the newest event, when it came",
    "I3 the newest event, while a body is still read",
    "I3 the newest event, later",
    "I4 Enter on the open block",
    "I5 a page key in the list",
    "I5 the wheel in the list",
    "I5 a page key in the Timeline's list",
    "I5 the wheel in the Timeline's list",
    "I5 a page key in the Timeline's detail",
    "I5 the wheel in the Timeline's detail",
    "I5 a page key in the Focus alone",
    "I5 the wheel in the Focus alone",
    "I5 a page key in the Focus beside the list",
    "I5 the wheel in the Focus beside the list",
    "I5 a page key in the Focus beside fullscreen",
    "I5 the wheel in the Focus beside fullscreen",
    "I5 the pane that fullscreen hides",
    "I6 the first row in the pinned list, over new events",
    "I6 the first row in the pinned list",
    "I6 the first row in a pane at its end",
];

/// The line `n` of the body of the message #`seq`.
fn line_of(seq: i64, n: usize) -> String {
    format!("w{seq:04} {n:02}")
}

impl Walk {
    fn new(size: (u16, u16), before: usize) -> Self {
        let mut model = Model::bytes(false);
        model.size = size;
        let gate = Gate::on(&mut model);
        rows(&mut model, before);
        let shown = model.draw();
        Self {
            _opened: Opened(gate.clone()),
            gate,
            model,
            texts: std::collections::BTreeMap::new(),
            held: Vec::new(),
            copies: Vec::new(),
            asked: false,
            painted: Some(before as i64 + 3),
            seen: None,
            gone: Some(false),
            keys: false,
            away: false,
            entered: false,
            shut: false,
            last: (shown.clone(), size, true),
            shown,
            drawn: 0,
            judged: Judged::new(),
        }
    }

    fn judges(&mut self, rule: &'static str) {
        *self.judged.entry(rule).or_default() += 1;
    }

    /// The one rule or reason of a frame of the list.
    fn names(&mut self, rule: &'static str) {
        self.judges(rule);
        self.drawn -= 1;
    }

    /// Every read that is not held comes; then a frame.
    fn settles(&mut self) {
        let end = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let changed = self.model.app.poll_blocks();
            let waits = self.texts.keys().any(|seq| {
                let id = format!("m{seq}");
                let load = self.model.app.blocks.body_load(&id);
                let loads = matches!(load, Some(crate::block_cache::BodyLoad::Loading { .. }));
                loads && !self.held.contains(&id)
            });
            if !changed && !waits {
                break;
            }
            assert!(Instant::now() < end, "the reads do not end");
            std::thread::yield_now();
        }
        self.shown = self.model.draw();
        self.drawn += usize::from(self.listed());
    }

    fn key(&mut self, code: KeyCode) {
        self.model.app.key(key(code));
        self.settles();
    }

    fn has(&self, text: &str) -> bool {
        self.shown.iter().any(|row| row.contains(text))
    }

    /// The list of the Workspace is on the screen. Which view the reader asked for is no number that is judged.
    fn listed(&self) -> bool {
        let app = &self.model.app;
        app.view == View::Workspace && !app.timeline_active() && !self.has("全屏 ")
    }

    fn keys_in_the_list(&self) -> bool {
        self.has("> 焦点 list")
    }

    /// The event whose block is marked, with its first row on the screen.
    fn marked(&self) -> Option<i64> {
        let row = self
            .shown
            .iter()
            .find(|row| row.starts_with("> 助手 cto · #"));
        let row = row?.strip_prefix("> 助手 cto · #")?;
        row.split(' ').next()?.parse().ok()
    }

    /// The marked block is not open, for the row of another event follows its first row, or it is. None when the screen
    /// does not tell.
    fn folded(&self) -> Option<bool> {
        let mut rows = self.shown.iter();
        rows.any(|row| row.starts_with("> 助手 cto · #"));
        let next = rows.next()?;
        if next.starts_with("  展开 message ") {
            return Some(false);
        }
        (next.starts_with('#') || next.starts_with("助手 cto · #")).then_some(true)
    }

    /// Out of sight the block is as it was, until a step that selects or opens one (R-851).
    fn folds(&mut self, step: Step, was: &Stood) {
        use KeyCode::{Down, End, Esc, Home, PageDown, PageUp, Tab, Up};
        let told = self.folded().filter(|_| self.listed());
        let stays = match step {
            Step::Key(PageUp | PageDown | Home | End | Tab | Esc) => true,
            Step::Twice(code) => !matches!(code, Up | Down) || was.listed && !was.keys,
            Step::Key(_) => was.listed && !was.keys,
            Step::Wheel(..) | Step::Events(_) | Step::Message(..) | Step::Late(_) => true,
            Step::Copy | Step::Receipt | Step::Question | Step::View(_) | Step::Size(..) => true,
            _ => false,
        };
        self.shut = told.unwrap_or(self.shut && stays);
    }

    /// The marked block is open under its first row, and a line of its body is on the screen.
    fn reads(&self) -> Option<(i64, usize)> {
        let seq = self.marked()?;
        let lines = *self.texts.get(&seq)?;
        let open = self.has(&format!("  展开 message m{seq} "));
        let any = (0..lines).any(|n| self.has(&line_of(seq, n)));
        (open && any).then_some((seq, lines))
    }

    /// The row of the newest event is on the screen, and so is the end of the list: no row of it is below that. At its end
    /// the list has the row of the open input in its window, and the last exchange whole: from a draft or an answer on its
    /// way on that is in the list, and its state is its last row.
    fn at_its_end(&self) -> bool {
        let newest = format!("#{} run.mode_changed", self.model.log.len());
        let at = self.shown.iter().position(|row| row.starts_with(&newest));
        let below = self.shown.iter().skip(at.map_or(usize::MAX, |at| at + 1));
        let mut below = below.map(|row| row.trim_end().trim_start_matches("> "));
        let whole = match below.next() {
            Some(row) if row.starts_with("你：") => {
                let mut rest = below
                    .take_while(|row| !row.starts_with("你：") && !row.starts_with("已接受 · "));
                rest.any(|row| row == "已接受")
            }
            Some(row) => row == "已接受" || row.starts_with("焦点") || row.starts_with('>'),
            None => false,
        };
        whole && self.has("输入 C0/input ")
    }

    fn newest(&self) -> bool {
        let newest = format!("#{} run.mode_changed", self.model.log.len());
        self.shown.iter().any(|row| row.starts_with(&newest))
    }

    /// The layer of a question really takes the keys.
    fn questioned(&self) -> bool {
        let others = self.model.app.timeline_active();
        self.asked && !others && (self.has("> 焦点 dialog") || !self.has("> 焦点 "))
    }

    /// The rows of the list, without marks and without the bars that name the mode and the keys.
    fn list(rows: &[String]) -> Vec<String> {
        let rows = rows.iter().skip(1);
        let rows = rows.filter(|row| !row.contains("焦点 ") && !row.contains("已载入"));
        rows.map(|row| said(row)).collect()
    }

    /// A row of an event is on the screen. In a pane of a few rows the last exchange may take all of them.
    fn tells(&self) -> bool {
        let own = ["#", "助手 cto · #", "> 助手 cto · #", "  w"];
        self.shown
            .iter()
            .any(|row| own.iter().any(|own| row.starts_with(own)))
    }

    /// The first event of the log is on the screen.
    fn oldest(&self) -> bool {
        self.shown
            .iter()
            .any(|row| row.starts_with("#1 run.mode_changed"))
    }

    /// The pane that a page key or the wheel moves, as it is drawn: which one, its rows, and whether rows of it are out of
    /// sight above and below. None when no row of it tells.
    fn pane(&self) -> Option<(&'static str, Vec<String>, bool, bool)> {
        let rows = |own: &str| -> Vec<String> {
            let rows = self.shown.iter().filter(|row| row.contains(own));
            rows.map(|row| said(&row[row.find(own).unwrap_or(0)..]))
                .collect()
        };
        let row = |own: &str| self.shown.iter().any(|row| row.trim_end() == own);
        let (which, rows, up, down) = if self.model.app.timeline_active() {
            let (list, detail) = (rows(" record "), self.has("详情 #"));
            if !list.is_empty() && !detail {
                let (up, down) = (!self.has(" record 1."), !self.has(" record 60."));
                ("the Timeline's list", list, up, down)
            } else {
                let own = [
                    "evidence E",
                    "  spec ",
                    "  candidate ",
                    "  hash ",
                    "  来源 ",
                ];
                let own = |row: &&String| own.iter().any(|own| row.starts_with(own));
                let detail = self.shown.iter().filter(own).cloned().collect();
                let (up, down) = (!row("evidence E0"), !row("evidence E8"));
                ("the Timeline's detail", detail, up, down)
            }
        } else if self.model.app.view == View::Focus {
            let which = if self.has("全屏 ") {
                "the Focus beside fullscreen"
            } else if self.shown.iter().any(|row| row.contains("第三列"))
                || self.model.app.frame_body.borrow().extras.len() == 1
            {
                "the Focus beside the list"
            } else {
                "the Focus alone"
            };
            let (up, down) = (!self.has("City 03"), !self.has("City 50"));
            (which, rows("City "), up, down)
        } else if self.listed() && !self.questioned() {
            let last = self.model.log.len() as i64;
            // A small pane may have no row of an event: all of it is the row over the list or the last exchange.
            if !self.tells() {
                return None;
            }
            // The open text of the last exchange may be all that a small pane shows at its end.
            let end = self.has(&format!("#{last} "))
                || self.has("  展开 message C0/input/public ")
                || self.has(&line_of(last, 0));
            ("the list", self.shown.clone(), !self.oldest(), !end)
        } else {
            return None;
        };
        (!rows.is_empty()).then_some((which, rows, up, down))
    }

    /// I5: a page key or the wheel moved the pane that was drawn, when it had rows out of sight that way.
    fn pages(&mut self, older: bool, keyed: bool, before: &[String]) -> Result<(), String> {
        let now = std::mem::replace(&mut self.shown, before.to_vec());
        let was = self.pane();
        self.shown = now;
        let Some((which, rows, up, down)) = was else {
            return Ok(());
        };
        // A page may have none of its rows, as the head of the Focus.
        let after = self.pane().map(|(_, rows, ..)| rows);
        if !(if older { up } else { down }) || self.questioned() {
            return Ok(());
        }
        let own = |rule: &&&str| rule.contains(which) && rule.contains("page key") == keyed;
        let mut rules = JUDGED.iter().filter(|rule| rule.starts_with("I5 "));
        let rule = rules.find(|rule| own(rule) && rule.ends_with(which));
        self.judges(rule.expect("a rule of the pane"));
        if after.as_ref() == Some(&rows) {
            let what = if keyed { "a page key" } else { "the wheel" };
            return self.fails(&format!("I5: {what} moves nothing in {which}"), before);
        }
        Ok(())
    }

    fn fails(&self, rule: &str, before: &[String]) -> Result<(), String> {
        let screen = |rows: &[String]| {
            let rows = rows.iter().map(|row| format!("    |{}", row.trim_end()));
            rows.collect::<Vec<_>>().join("\n")
        };
        Err(format!(
            "{rule}\n  before:\n{}\n  after:\n{}",
            screen(before),
            screen(&self.shown)
        ))
    }

    fn takes(&mut self, step: Step) -> Result<(), String> {
        let before = self.shown.clone();
        let was = self.stood();
        // The one growth that may show the end of the block instead: the receipt of the reader's own copy (V8a).
        let mut receipt = None;
        let events = self.model.log.len();
        match step {
            Step::Key(code) => {
                self.key(code);
                self.page_keys(code, &was, &before)?;
            }
            Step::Twice(code) => {
                self.model.app.key(key(code));
                self.key(code);
                self.page_keys(code, &was, &before)?;
            }
            Step::Wheel(up, over) => {
                let id = self.model.app.blocks.anchored().filter(|_| over);
                let hit = {
                    let frame = self.model.app.frame_body.borrow();
                    id.filter(|id| frame.hits.iter().any(|(_, hit)| hit == id))
                };
                wheel(&mut self.model, up, hit.as_deref());
                self.settles();
                // Over a block that is not open it is the list's as well (R-803).
                if hit.is_none() || was.listed && was.folded {
                    self.pages(up, false, &before)?;
                }
            }
            Step::Click(n, twice) => {
                let ids = self.hits();
                if let Some(id) = ids.get(n % ids.len().max(1)) {
                    press(&mut self.model.app, id);
                    if twice {
                        press(&mut self.model.app, id);
                    }
                    if !self.model.app.timeline_active() {
                        self.selects();
                    }
                }
                self.settles();
            }
            Step::Events(n) => {
                rows(&mut self.model, n);
                self.settles();
            }
            Step::Message(lines, hold) => {
                let seq = self.model.log.len() as i64 + 1;
                let body: Vec<_> = (0..lines).map(|n| line_of(seq, n)).collect();
                let event = self.model.message(body.join("\n"));
                if hold && self.held.is_empty() {
                    self.gate.hold(&event);
                    self.held.push(id_of(&event));
                }
                self.model.app.event(&event);
                self.texts.insert(seq, lines);
                rows(&mut self.model, 1);
                self.settles();
            }
            Step::Late(n) => {
                self.gate.let_go();
                let came = std::mem::take(&mut self.held);
                // The bodies are read before the events of the same frame.
                let end = Instant::now() + std::time::Duration::from_secs(30);
                let loads = |app: &App, id: &String| {
                    let load = app.blocks.body_load(id);
                    matches!(load, Some(crate::block_cache::BodyLoad::Loading { .. }))
                };
                while came.iter().any(|id| loads(&self.model.app, id)) {
                    assert!(Instant::now() < end, "the held bodies do not come");
                    self.model.app.poll_blocks();
                    std::thread::yield_now();
                }
                rows(&mut self.model, n);
                self.settles();
            }
            Step::Copy => {
                let id = self.model.app.blocks.anchored();
                let seq = id.and_then(|id| id.strip_prefix('m')?.parse().ok());
                let out = self.copies.iter().any(|(own, _)| Some(*own) == seq);
                if let Some(seq) = seq.filter(|_| !out) {
                    self.model.app.blocks.copy();
                    for job in self.model.app.take_block_jobs() {
                        let lines = RECEIPT.map(str::to_owned).to_vec();
                        self.copies.push((seq, job.copied(lines)));
                    }
                }
                self.settles();
            }
            Step::Receipt => {
                if let Some((seq, done)) = self.copies.pop() {
                    let selected = self.model.app.blocks.anchored();
                    self.model.app.block_job_done(done);
                    receipt = Some(selected == Some(format!("m{seq}")));
                }
                self.settles();
            }
            Step::Question => {
                self.asked = !self.asked;
                let questions = if self.asked {
                    json!([{"question_id":"q","text":"which one ".repeat(12),"choices":[
                        {"choice_id":"a","label":"the first"},{"choice_id":"b","label":"the second"}]}])
                } else {
                    json!([])
                };
                self.model
                    .app
                    .projection(&json!({"run_id":"R","state":"RUNNING",
                    "projection":{"mode":"AUTO","questions":questions}}));
                self.settles();
            }
            Step::View(n) => {
                self.goes(n);
                self.settles();
            }
            Step::Size(width, height) => {
                self.model.size = (width, height);
                self.settles();
            }
            // Each of their steps is judged for itself.
            Step::Opens(lines) => return self.opens(lines),
            Step::Pages(view, full) => return self.pages_in(view, full),
            Step::Waits(lines, other) => return self.waits(lines, other),
            Step::ReadsThrough => self.reads_through()?,
            Step::Ends => self.ends()?,
            Step::Again => self.again()?,
            Step::Hides => self.hides()?,
        }
        let moved = self.stands(step, &was, &before);
        self.folds(step, &was);
        let came = self.model.log.len() > events;
        while self.drawn > usize::from(self.listed()) {
            self.names("- a key inside a rule of several keys");
        }
        if self.listed() && self.drawn == 0 {
            // A rule whose scene is not on the screen pressed no key: there is no frame.
            return Ok(());
        }
        let judged = self.judge(&before, moved, came, receipt);
        self.sees();
        judged?;
        // Nothing happens: the same screen.
        let shown = self.shown.clone();
        self.settles();
        if self.shown != shown {
            return self.fails("I0: painted again it is another screen", &shown);
        }
        if self.listed() {
            self.names("I0 painted again");
        }
        assert_eq!(
            self.drawn, 0,
            "{step:?}: a frame without a rule or a reason"
        );
        Ok(())
    }

    /// The reader selects a block: what they had seen by then is the newest event that was painted.
    fn selects(&mut self) {
        (self.seen, self.gone) = (self.painted, Some(false));
    }

    fn stood(&self) -> Stood {
        let reads = self.reads();
        let last = reads.is_some_and(|(seq, lines)| self.has(&line_of(seq, lines - 1)));
        Stood {
            listed: self.listed(),
            keys: self.keys_in_the_list(),
            dialog: self.questioned(),
            reads: reads.is_some(),
            last,
            folded: self.shut,
            end: self.newest(),
            draft: !self.model.app.editor_text().is_empty(),
            timeline: self.model.app.timeline_active(),
        }
    }

    /// Where the reader stands after a `step` of their own, by what is drawn, and whether it was one that can move them.
    fn stands(&mut self, step: Step, was: &Stood, before: &[String]) -> bool {
        use KeyCode::{Down, End, Enter, Home, PageDown, PageUp, Up};
        // Under a question that leaves the list no row the same screen does not tell that nothing moved.
        let hidden = self.asked && !self.tells();
        let same = !hidden && Self::list(before) == Self::list(&self.shown);
        // At the end of the list: yes, no, or a small pane that does not tell.
        let end = if !self.listed() {
            None
        } else if self.at_its_end() {
            Some(true)
        } else {
            (self.tells() && !self.newest()).then_some(false)
        };
        // Down in the open block turns its page, and the list is where it was; so it is when nothing moved.
        let block = was.keys && !was.folded;
        let mut moves = true;
        // GONE by the two screens (R-801): a step after which the list reads as before went nowhere, whoever had the key,
        // and one after which its end is not there did not go there. A key that may have been the open block's leaves it
        // open otherwise: its page can turn at the end of the list, where the list stands still.
        let lists = |gone: Option<bool>| match (same, gone, end) {
            (true, ..) | (_, Some(true), _) | (.., Some(false)) => gone,
            _ => end,
        };
        let open = |gone: Option<bool>| gone.filter(|gone| *gone || same || end == Some(false));
        match step {
            // The Timeline and the Focus share the place with the list; it is told when the list is seen again.
            Step::Key(Up | Down | PageUp | PageDown | Home | End)
            | Step::Twice(_)
            | Step::Wheel(..)
                if !was.listed =>
            {
                let selects = matches!(step, Step::Key(Up | Down) | Step::Twice(Up | Down));
                if selects && was.keys && !self.model.app.timeline_active() {
                    self.selects();
                }
                self.away = true;
            }
            // A list that is whole on the screen shows nothing of a place above its end.
            _ if !was.listed && self.away && self.listed() => {
                self.away = end != Some(true) || self.oldest();
            }
            Step::Key(Up | Down) | Step::Twice(Up | Down) if was.keys => {
                if !self.model.app.timeline_active() {
                    self.selects();
                }
                // A block that does not end in the window is shown from its first row on: that is above the end of the list.
                let cut = self
                    .reads()
                    .is_some_and(|(seq, n)| !self.has(&line_of(seq, n - 1)));
                self.away = if same && !cut {
                    self.away
                } else {
                    end != Some(true)
                };
            }
            // Beside every block the wheel is the list's; so are the page keys, but in the open block.
            Step::Wheel(false, false) if was.listed => {
                self.away = end != Some(true);
                self.gone = lists(self.gone);
            }
            Step::Key(PageDown) | Step::Twice(PageDown) if was.listed && !block => {
                self.away = end != Some(true);
                self.gone = lists(self.gone);
            }
            Step::Key(PageDown) | Step::Twice(PageDown) | Step::Wheel(false, true)
                if was.listed =>
            {
                if !(was.reads && was.keys && step != Step::Wheel(false, true)) {
                    self.away = if same { self.away } else { end != Some(true) };
                }
                self.gone = open(self.gone);
            }
            Step::Key(End) | Step::Twice(End) if was.keys && was.listed => {
                // The list's when the last line of the block was painted, or when it is folded and the window was held.
                let own = step == Step::Key(End) && (was.last || was.folded && !was.end);
                self.away = if same { self.away } else { end != Some(true) };
                self.gone = if own {
                    lists(self.gone)
                } else {
                    open(self.gone)
                };
            }
            Step::ReadsThrough | Step::Ends => {
                self.away = if same { self.away } else { end != Some(true) };
                // The way through a body and back may have led over the end, unless there was nothing to press for.
                self.gone = if step == Step::Ends || self.drawn == 0 {
                    open(self.gone)
                } else {
                    self.gone.filter(|gone| *gone)
                };
            }
            // A text that is sent leads to the end; a dialog's Enter is its own.
            Step::Key(Enter) if !was.keys => {
                moves = was.draft || was.dialog;
                if moves {
                    self.away = if same { self.away } else { end != Some(true) };
                    // Sending is a way to the end where nothing moves too (VR2).
                    self.gone = self.gone.filter(|gone| *gone);
                }
            }
            Step::Key(PageUp | Home) | Step::Twice(PageUp) | Step::Wheel(true, _) if was.listed => {
                self.away = if same { self.away } else { end != Some(true) };
            }
            _ => moves = false,
        }
        // The Timeline has the keys for itself: no place is kept when it takes them or gives them back.
        let keys = self.keys_in_the_list();
        if !was.timeline && !self.model.app.timeline_active() {
            match (self.keys, keys) {
                (false, true) => self.entered = self.away,
                (true, false) => self.away = self.entered,
                _ => {}
            }
        }
        self.keys = keys;
        // A list with more rows than its pane, and its end is there: that is the place, whatever was known of it (R-850).
        if self.listed() && self.tells() && self.at_its_end() && !self.oldest() {
            self.away = false;
        }
        moves
    }

    /// Each frame of the list is judged by one of I3 and I6, or it is counted why it is not.
    fn judge(
        &mut self,
        before: &[String],
        moved: bool,
        came: bool,
        receipt: Option<bool>,
    ) -> Result<(), String> {
        if !self.listed() {
            return Ok(());
        }
        let log = self.model.log.len() as i64;
        let there = self.there();
        let first = match there {
            There::First(seq) if self.last.1 == self.model.size => Some(seq),
            _ => None,
        };
        let newest = match (came, self.held.is_empty()) {
            (true, true) => "I3 the newest event, when it came",
            (true, false) => "I3 the newest event, while a body is still read",
            _ => "I3 the newest event, later",
        };
        let rule = if self.questioned() {
            "- a question has the keys"
        } else if self.away {
            "- the reader stands away from the end"
        } else if moved {
            "- a step of the reader"
        } else if receipt == Some(true) {
            "- the receipt of their own copy"
        } else if receipt.is_some() && self.asked {
            "- another block's receipt beside a question (VIEW1-STOP-3)"
        } else if !self.tells() {
            "- the last exchange fills the pane"
        } else if there == There::Text {
            "- the text of the last exchange is selected"
        } else if self.keys {
            match (self.gone, there, first) {
                (Some(true), ..) => "- GONE, the keys in the list",
                (None, ..) => "- the screen did not tell whose key it was",
                (_, There::Unknown, _) => "- the screen did not tell where the list stood",
                (_, There::Nothing, _) => "- F was not in the last window",
                (_, _, None) => "- another size",
                _ if came => "I6 the first row in the pinned list, over new events",
                _ => "I6 the first row in the pinned list",
            }
        } else {
            match (self.gone, there, first, self.seen) {
                // Nothing is kept: the pane ends at its end.
                (Some(true), ..) | (_, There::Nothing, ..) => newest,
                (_, There::First(..), None, _) => newest,
                (_, There::Unknown, ..) => "- the screen did not tell where the list stood",
                (.., Some(seen)) if self.gone.is_some() && log <= seen => {
                    "I6 the first row in a pane at its end"
                }
                (.., Some(seen)) if log > seen => newest,
                _ => "- the screen did not tell what they had seen",
            }
        };
        self.names(rule);
        if rule.starts_with("I3") && !self.newest() {
            return self.fails("I3: the newest event is not on the screen", before);
        }
        if rule.starts_with("I6") && self.marked() != first {
            return self.fails("I6: the first row of the selected block left", before);
        }
        Ok(())
    }

    /// Whether the block that is selected now had its first row in the last frame.
    fn there(&self) -> There {
        let Some(id) = self.model.app.blocks.anchored() else {
            return There::Nothing;
        };
        let Some(seq) = id.strip_prefix('m').and_then(|seq| seq.parse().ok()) else {
            return There::Text;
        };
        let (rows, _, end) = &self.last;
        let own = format!("助手 cto · #{seq} ");
        match rows.iter().any(|row| said(row).starts_with(&own)) {
            true if *end => There::First(seq),
            true => There::Unknown,
            false => There::Nothing,
        }
    }

    /// What this frame leaves for the next one to be judged by.
    fn sees(&mut self) {
        if !self.listed() {
            return;
        }
        // A question may leave the list no row: whether that was a window of the list the screen does not tell.
        if self.asked && !self.tells() {
            self.last.2 = false;
            return;
        }
        self.last = (self.shown.clone(), self.model.size, !self.away);
        if self.at_its_end() && !self.away {
            self.painted = Some(self.model.log.len() as i64);
        } else if self.newest() {
            self.painted = None;
        }
    }

    /// The blocks with a row on the screen.
    fn hits(&self) -> Vec<String> {
        let frame = self.model.app.frame_body.borrow();
        frame.hits.iter().map(|(_, id)| id.clone()).collect()
    }

    /// I5 for a key: the page keys are the pane's while the keys are not in the list, in the Timeline, and in the list
    /// when its selected block is not open (R-803).
    fn page_keys(&mut self, code: KeyCode, was: &Stood, before: &[String]) -> Result<(), String> {
        let older = code == KeyCode::PageUp;
        if older || code == KeyCode::PageDown {
            let own = self.model.app.timeline_active() || !was.keys || was.listed && was.folded;
            return if own {
                self.pages(older, true, before)
            } else {
                Ok(())
            };
        }
        Ok(())
    }

    /// I5: PageUp, the wheel up, PageDown and the wheel down in the list, the Timeline's list and detail, and the Focus.
    fn pages_in(&mut self, view: usize, full: bool) -> Result<(), String> {
        if full && self.keys_in_the_list() && self.reads().is_some() {
            self.takes(Step::Key(KeyCode::Char('f')))?;
        }
        let shown = [0, 1, 1, 2, 3][view % 5];
        self.takes(Step::View(shown))?;
        if view % 5 == 2 {
            self.takes(Step::Key(KeyCode::Enter))?;
        }
        if self.model.app.view == View::Focus && self.keys_in_the_list() {
            self.takes(Step::Key(KeyCode::Tab))?;
        }
        for step in [
            Step::Key(KeyCode::PageUp),
            Step::Wheel(true, false),
            Step::Key(KeyCode::PageDown),
            Step::Wheel(false, false),
        ] {
            self.takes(step)?;
        }
        Ok(())
    }

    fn goes(&mut self, n: usize) {
        let model = &mut self.model;
        match n % 4 {
            0 => model.app.apply_action(Action::Workspace),
            1 => {
                model.app.apply_action(Action::Timeline);
                let Some(query) = model.app.take_pending_timeline_read() else {
                    return;
                };
                let items: Vec<_> = (1..=60)
                    .map(|n| {
                        let refs: Vec<_> = (0..9)
                            .map(|n| json!({"type":"evidence","id":format!("E{n}")}))
                            .collect();
                        json!({"seq":n,"run_id":"R","block_id":format!("b{n}"),"kind":"run.mode_changed",
                        "summary":format!("record {n}."),"refs":refs})
                    })
                    .collect();
                let page: hoh_core::persistence::TimelinePage = serde_json::from_value(
                    json!({"items":items,"watermark":60,"next_cursor":null}),
                )
                .expect("page");
                let fold = crate::timeline::TimelineFold::from_snapshot(&[page]).expect("fold");
                model.app.apply_timeline_read(&query, Ok(fold));
            }
            n => {
                model.app.focus_target = Some(focus_target());
                model.app.apply_action(Action::Focus);
                if n == 3 {
                    model.app.apply_action(Action::Split);
                }
                let Some(query) = model.app.take_pending_focus_read() else {
                    return;
                };
                let items: Vec<Value> = (3..=50)
                    .map(|i| {
                        json!({"seq":i,"run_id":"R","level":"agent","event_id":format!("E{i}"),
                        "kind":"public.message","role":"developer","role_epoch":1,"attempt_id":"A",
                        "session_id":"S1","block_id":format!("f{i}"),"summary":format!("City {i:02}"),"refs":[]})
                    })
                    .collect();
                let page: hoh_core::persistence::TimelinePage = serde_json::from_value(
                    json!({"items":items,"watermark":50,"next_cursor":null}),
                )
                .expect("page");
                let mut view =
                    crate::focus::fold_focus_pages(std::slice::from_ref(&page), Some("A"))
                        .expect("a page of the Focus");
                view.edges = crate::focus::Edges::from_page(&page, None);
                model.app.accept_focus_page(&query, None, Ok(view));
            }
        }
    }

    /// I1: from the first row of an opened body to its end by PageDown, and back by PageUp: every line is seen.
    fn reads_through(&mut self) -> Result<(), String> {
        let Some((seq, lines)) = self.reads() else {
            return Ok(());
        };
        if !self.keys_in_the_list() || !self.has(&line_of(seq, 0)) {
            return Ok(());
        }
        for (code, to) in [(KeyCode::PageDown, lines - 1), (KeyCode::PageUp, 0)] {
            let start = self.shown.clone();
            if !self.has(&line_of(seq, to)) {
                self.judges("I1 every line of an open block, over pages");
            }
            let mut seen = BTreeSet::new();
            for _ in 0..2 * lines + 4 {
                seen.extend((0..lines).filter(|n| self.has(&line_of(seq, *n))));
                if self.has(&line_of(seq, to)) {
                    break;
                }
                self.key(code);
            }
            let missing: Vec<_> = (0..lines).filter(|n| !seen.contains(n)).collect();
            if !missing.is_empty() {
                let rule = format!("I1: {code:?} through #{seq} leaves out {missing:?}");
                return self.fails(&rule, &start);
            }
        }
        Ok(())
    }

    /// I2: the end of the open body is seen after at most two End keys and before the end of the list, which one more
    /// brings.
    fn ends(&mut self) -> Result<(), String> {
        let Some((seq, lines)) = self.reads() else {
            return Ok(());
        };
        if !self.keys_in_the_list() || self.questioned() {
            return Ok(());
        }
        let start = self.shown.clone();
        let there = self.newest();
        let last = line_of(seq, lines - 1);
        let filler = !self.texts.contains_key(&(self.model.log.len() as i64));
        let mut seen = self.has(&last);
        if !seen {
            self.judges("I2 the last line of a block that did not show it");
        }
        for n in 1..=3 {
            self.key(KeyCode::End);
            seen |= self.has(&last);
            if !seen && (n == 2 || !there && self.newest()) {
                return self.fails(&format!("I2: End {n}: no end of #{seq}"), &start);
            }
            // The end of the list; from there End would be the block's again (W2).
            if seen && self.newest() {
                break;
            }
        }
        if filler && self.listed() {
            self.judges("I2 the end of the list after it");
            if !self.newest() {
                return self.fails("I2: End does not reach the end of the list", &start);
            }
        }
        Ok(())
    }

    /// I4: Enter once more on the block that is open and read.
    fn again(&mut self) -> Result<(), String> {
        if self.reads().is_none() || !self.keys_in_the_list() {
            return Ok(());
        }
        let start = self.shown.clone();
        self.judges("I4 Enter on the open block");
        self.key(KeyCode::Enter);
        if self.shown != start {
            return self.fails("I4: Enter on the open block changes the screen", &start);
        }
        Ok(())
    }

    /// I6: at the end of the list a message that is open waits for its body, a block on the screen is selected with the
    /// mouse, this one or another, and the body comes.
    fn waits(&mut self, lines: usize, other: usize) -> Result<(), String> {
        self.takes(Step::Late(0))?;
        if !self.at_the_lists_end()? {
            return Ok(());
        }
        self.takes(Step::Message(lines, true))?;
        let own = format!("m{}", self.model.log.len() - 1);
        if let Some(at) = self.hits().iter().position(|id| *id == own) {
            self.takes(Step::Click(at, true))?;
        }
        self.takes(Step::Click(other, false))?;
        self.takes(Step::Late(0))
    }

    /// The wheel goes to the end of the list, when that is what the screen shows.
    fn at_the_lists_end(&mut self) -> Result<bool, String> {
        for _ in 0..40 {
            if !self.listed() || self.questioned() || self.at_its_end() {
                break;
            }
            self.takes(Step::Wheel(false, false))?;
        }
        Ok(self.listed() && !self.questioned() && self.at_its_end())
    }

    fn opens(&mut self, lines: usize) -> Result<(), String> {
        if self.asked {
            self.takes(Step::Question)?;
        }
        if self.has("全屏 ") {
            self.takes(Step::Key(KeyCode::Esc))?;
        }
        if !self.listed() {
            self.takes(Step::View(0))?;
        }
        if self.keys_in_the_list() {
            // The pinned list would keep the message below its window.
            self.takes(Step::Key(KeyCode::Tab))?;
        }
        if !self.at_the_lists_end()? {
            return Ok(());
        }
        self.takes(Step::Message(lines, false))?;
        let own = format!("m{}", self.model.log.len() - 1);
        if let Some(at) = self.hits().iter().position(|id| *id == own) {
            self.takes(Step::Click(at, true))?;
            self.takes(Step::Key(KeyCode::Tab))?;
        }
        Ok(())
    }

    /// I5: the pane under a fullscreen block is where it was when the block leaves.
    fn hides(&mut self) -> Result<(), String> {
        if self.reads().is_none() || !self.keys_in_the_list() || !self.listed() {
            return Ok(());
        }
        let start = self.shown.clone();
        self.key(KeyCode::Char('f'));
        for up in [true, true, false, true] {
            wheel(&mut self.model, up, None);
            self.settles();
        }
        self.key(KeyCode::Esc);
        self.judges("I5 the pane that fullscreen hides");
        if self.shown != start {
            return self.fails("I5: the hidden pane moved", &start);
        }
        Ok(())
    }
}

/// A sequence of numbers that a seed gives (splitmix64).
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn step(&mut self) -> Step {
        const KEYS: [KeyCode; 12] = [
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Up,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Enter,
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::End,
            KeyCode::Home,
            KeyCode::Esc,
            KeyCode::Char('f'),
        ];
        match self.below(49) {
            0..=11 => Step::Key(KEYS[self.below(KEYS.len())]),
            12 => Step::Twice([KeyCode::PageUp, KeyCode::PageDown, KeyCode::End][self.below(3)]),
            13..=16 => Step::Wheel(self.below(2) == 0, self.below(2) == 0),
            17 | 18 => Step::Click(self.below(40), self.below(2) == 0),
            19 | 20 => Step::Events(1 + self.below(3)),
            21..=24 => Step::Message(1 + self.below(45), self.below(2) == 0),
            25..=27 => Step::Late(self.below(3)),
            28 => Step::Copy,
            29 => Step::Receipt,
            30 => Step::Question,
            31 | 32 => Step::View(self.below(4)),
            33 => Step::Size(40 + self.below(141) as u16, 10 + self.below(31) as u16),
            34 | 35 => Step::ReadsThrough,
            36 | 37 => Step::Ends,
            38 => Step::Again,
            39 => Step::Hides,
            40..=43 => Step::Pages(self.below(5), self.below(2) == 0),
            44 | 45 => Step::Opens(1 + self.below(45)),
            _ => Step::Waits(1 + self.below(45), self.below(40)),
        }
    }
}

impl Dice {
    /// So many steps; before one that states a rule its scene may be set.
    fn steps(&mut self, n: usize) -> Vec<Step> {
        let mut steps = Vec::new();
        while steps.len() < n {
            let step = self.step();
            let rule = [Step::ReadsThrough, Step::Ends, Step::Again, Step::Hides].contains(&step);
            if rule && self.below(2) == 0 {
                steps.push(Step::Opens(1 + self.below(45)));
            }
            steps.push(step);
        }
        steps
    }
}

type Start = ((u16, u16), usize);

/// The steps in one new App; what was judged, or what failed and at which of them.
fn walks((size, before): Start, steps: &[Step]) -> Result<Judged, (usize, String)> {
    let mut walk = Walk::new(size, before);
    for (n, step) in steps.iter().enumerate() {
        walk.takes(*step).map_err(|why| (n, why))?;
    }
    Ok(walk.judged)
}

/// A shorter sequence that fails for the same rule.
fn shortened(start: Start, mut steps: Vec<Step>, why: String) -> (Vec<Step>, String) {
    let rule = |why: &str| why[..3].to_owned();
    let mut told = why;
    let mut size = steps.len().div_ceil(2);
    while size > 0 {
        let mut at = 0;
        let mut less = false;
        while at < steps.len() {
            let mut fewer = steps.clone();
            fewer.drain(at..(at + size).min(fewer.len()));
            match walks(start, &fewer) {
                Err((n, why)) if rule(&why) == rule(&told) => {
                    fewer.truncate(n + 1);
                    (steps, told, less) = (fewer, why, true);
                }
                _ => at += size,
            }
        }
        if size == 1 && !less {
            break;
        }
        size = if size == 1 { 1 } else { size.div_ceil(2) };
    }
    (steps, told)
}

/// Walks of [`STEPS_OF_A_WALK`] steps, each from its own seed, until `time` is over; at least `least` of them. The
/// failures, shortened, at most `most`. Returns how often each rule was judged.
fn walk_from(seed: u64, least: u64, time: std::time::Duration, most: usize) -> Judged {
    const STEPS_OF_A_WALK: usize = 60;
    let begin = Instant::now();
    let (mut walked, mut failures, mut judged) = (0, Vec::new(), Judged::new());
    while walked < least || begin.elapsed() < time {
        let own = seed.wrapping_add(walked);
        walked += 1;
        let mut dice = Dice(own.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let size = (40 + dice.below(141) as u16, 10 + dice.below(31) as u16);
        let start = (size, 2 + dice.below(50));
        let steps = dice.steps(STEPS_OF_A_WALK);
        let (n, why) = match walks(start, &steps) {
            Ok(own) => {
                for (rule, times) in own {
                    *judged.entry(rule).or_default() += times;
                }
                continue;
            }
            Err(failed) => failed,
        };
        let (steps, why) = shortened(start, steps[..=n].to_vec(), why);
        failures.push(format!("seed {own}, from {start:?}: {steps:?}\n  {why}"));
        if failures.len() == most {
            break;
        }
    }
    println!(
        "seed {seed}: {walked} walks of {STEPS_OF_A_WALK} steps in {:?}, {} failed",
        begin.elapsed(),
        failures.len()
    );
    for (rule, times) in &judged {
        println!("  {times:>8} {rule}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    judged
}

/// The permanent form: a fixed seed and a fixed number of walks, in which every rule was judged. Three threads share the
/// 24 paths (R-756).
#[test]
fn view1_walk_holds_what_the_screen_shows() {
    let judged = std::thread::scope(|threads| {
        let parts = [5038, 5046, 5054]
            .map(|seed| threads.spawn(move || walk_from(seed, 8, std::time::Duration::ZERO, 4)));
        let mut judged = Judged::new();
        for part in parts {
            for (rule, times) in part.join().expect("a part of the walks") {
                *judged.entry(rule).or_default() += times;
            }
        }
        judged
    });
    let never = JUDGED.iter().filter(|rule| !judged.contains_key(**rule));
    assert_eq!(never.collect::<Vec<_>>(), Vec::<&&str>::new());
}

/// R-707: what the walk let pass, by its own steps. A body that comes after a new event pushes nothing off the end of a
/// pane that follows it, with the event or a frame later.
#[test]
fn view1_r707_the_walk_judges_a_body_that_comes_after_an_event() {
    for (more, apart) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut walk = Walk::new((95, 17), 41);
        let what = format!("another message {more}, a frame between {apart}");
        let mut takes = |step| {
            let judged = walk.takes(step);
            judged.unwrap_or_else(|why| panic!("{what}, {step:?}: {why}"));
            (walk.hits(), walk.newest(), walk.judged.clone())
        };
        if more {
            takes(Step::Message(1, false));
        }
        // The last one with a row but for the input.
        let (hits, ..) = takes(Step::Message(45, true));
        let at = hits
            .iter()
            .rposition(|id| id.starts_with('m'))
            .expect("its row");
        takes(Step::Click(at, true));
        if apart {
            takes(Step::Events(1));
        }
        let (_, newest, judged) = takes(Step::Late(usize::from(!apart)));
        assert!(newest, "{what}");
        let later = if apart {
            "I3 the newest event, later"
        } else {
            "I3 the newest event, when it came"
        };
        assert!(judged.contains_key(later), "{what}: {judged:?}");
    }
}

/// The steps in one walk; how often `rule` was judged by the last one.
fn judged_last(start: Start, steps: &[Step], rule: &str) -> (Walk, usize) {
    let mut walk = Walk::new(start.0, start.1);
    let mut before = 0;
    for step in steps {
        before = walk.judged.get(rule).copied().unwrap_or_default();
        if let Err(why) = walk.takes(*step) {
            panic!("{steps:?}, {step:?}: {why}");
        }
    }
    let now = walk.judged.get(rule).copied().unwrap_or_default();
    (walk, now - before)
}

/// R-753: the keys were in the list when an event came, and at another size or at the same one they left it: the walk
/// judges that the pane goes on with it when the body comes.
#[test]
fn view1_r753_the_walk_judges_a_pane_that_the_keys_left() {
    let tab = Step::Key(KeyCode::Tab);
    let scene = [
        Step::Message(1, false),
        Step::Message(45, true),
        Step::Click(1, true),
        tab,
        Step::Events(1),
    ];
    for height in [Some(19), Some(17), Some(16), Some(12), None] {
        let size = height.map(|height| Step::Size(85, height));
        let rest = size.into_iter().chain([tab, Step::Late(0)]);
        let steps: Vec<_> = scene.into_iter().chain(rest).collect();
        let (walk, judged) = judged_last(((95, 17), 41), &steps, "I3 the newest event, later");
        assert!(
            walk.newest() && judged == 1,
            "{height:?}: {:?}",
            walk.judged
        );
    }
}

/// R-753: the same block is selected again after the reader went to the end: the walk judges that its first row stays.
#[test]
fn view1_r753_the_walk_judges_a_block_that_is_selected_again() {
    let again = [
        Step::Wheel(true, false),
        Step::Wheel(false, false),
        Step::Click(0, false),
    ];
    for again in [&again[..], &again[1..], &[]] {
        let mut steps = vec![
            Step::Message(1, false),
            Step::Message(45, true),
            Step::Click(1, true),
            Step::Click(0, false),
        ];
        steps.extend(again);
        steps.push(Step::Late(0));
        let rule = "I6 the first row in a pane at its end";
        let (walk, judged) = judged_last(((95, 17), 41), &steps, rule);
        assert!(judged == 1, "{again:?}: {:?}", walk.judged);
    }
}

/// R-754: a question waits, but the Timeline has the keys and the wheel: the walk judges what they move.
#[test]
fn view1_r754_the_walk_judges_the_timeline_while_a_question_waits() {
    let steps = [
        Step::Question,
        Step::View(1),
        Step::Key(KeyCode::PageUp),
        Step::Wheel(false, false),
    ];
    let rule = "I5 the wheel in the Timeline's list";
    let (walk, judged) = judged_last(((80, 19), 43), &steps, rule);
    assert!(judged == 1, "{:?}", walk.judged);
    let rule = "I5 a page key in the Timeline's list";
    let (walk, judged) = judged_last(((80, 19), 43), &steps[..3], rule);
    assert!(judged == 1, "{:?}", walk.judged);
}

/// R-802: End while the body of the open block is still read moves nothing, so the walk knows that the reader did not go to
/// the end, and judges that the first row stays when the body comes.
#[test]
fn view1_r802_the_walk_judges_a_body_that_comes_after_end() {
    let steps = [
        Step::Message(48, true),
        Step::Click(0, true),
        Step::Key(KeyCode::Tab),
        Step::Key(KeyCode::End),
        Step::Late(0),
    ];
    for steps in [
        &steps[..],
        &[&steps[..3], &[Step::Twice(KeyCode::End)], &steps[4..]].concat(),
        &[&steps[..3], &[Step::Key(KeyCode::PageDown)], &steps[4..]].concat(),
        &[&steps[..3], &[Step::Wheel(false, false)], &steps[4..]].concat(),
    ] {
        let rule = "I6 the first row in the pinned list";
        let (walk, judged) = judged_last(((92, 16), 20), steps, rule);
        assert!(
            judged == 1 && walk.marked() == Some(23),
            "{steps:?}: {:?}",
            walk.judged
        );
    }
}

/// R-850: the list was whole on the screen when the reader came back to it from the Timeline, where nothing tells their
/// place. Once it is longer than its pane and its end is there they stand at the end: the walk judges the first row again.
#[test]
fn view1_r850_the_walk_learns_the_place_when_the_screen_tells_it() {
    for events in [0, 3] {
        for lines in [9, 12, 45] {
            let mut steps = vec![Step::View(1), Step::Key(KeyCode::PageDown), Step::View(0)];
            steps.extend((events > 0).then_some(Step::Events(events)));
            steps.extend([
                Step::Message(lines, true),
                Step::Click(0, true),
                Step::Key(KeyCode::Tab),
                Step::Key(KeyCode::End),
                Step::Late(0),
            ]);
            let rule = "I6 the first row in the pinned list";
            let (walk, judged) = judged_last(((92, 16), 5), &steps, rule);
            let own = 8 + events as i64;
            assert!(
                judged == 1 && walk.marked() == Some(own),
                "{events} events, {lines} lines: {:?}",
                walk.judged
            );
        }
    }
}

/// R-803: a question waits, the keys are in the list and its selected block is not open: a page key and the wheel over
/// that block are the list's, and the walk judges what they move.
#[test]
fn view1_r803_the_walk_judges_the_list_over_a_folded_block() {
    for asked in [true, false] {
        for (last, rule) in [
            (Step::Key(KeyCode::PageUp), "I5 a page key in the list"),
            (Step::Wheel(true, true), "I5 the wheel in the list"),
            (Step::Wheel(true, false), "I5 the wheel in the list"),
        ] {
            let mut steps = vec![
                Step::Message(1, false),
                Step::Click(0, false),
                Step::Key(KeyCode::Tab),
            ];
            steps.extend(asked.then_some(Step::Question));
            steps.push(last);
            let (walk, judged) = judged_last(((92, 22), 28), &steps, rule);
            assert!(judged == 1, "asked {asked}, {last:?}: {:?}", walk.judged);
        }
    }
}

/// R-851: the selected block that is not open went out of sight with the first step: it is folded still, and the walk
/// judges the next step of the list, with a question that waits and without one.
#[test]
fn view1_r851_the_walk_knows_a_folded_block_that_is_out_of_sight() {
    for height in [17, 22] {
        for asked in [true, false] {
            for (last, rule) in [
                (Step::Key(KeyCode::PageUp), "I5 a page key in the list"),
                (Step::Wheel(true, true), "I5 the wheel in the list"),
                (Step::Wheel(true, false), "I5 the wheel in the list"),
            ] {
                let mut steps = vec![
                    Step::Message(1, false),
                    Step::Click(0, false),
                    Step::Key(KeyCode::Tab),
                    Step::Key(KeyCode::PageUp),
                ];
                steps.extend(asked.then_some(Step::Question));
                steps.push(last);
                let (walk, judged) = judged_last(((92, height), 48), &steps, rule);
                assert!(
                    judged == 1 && walk.marked().is_none(),
                    "height {height}, asked {asked}, {last:?}: {:?}",
                    walk.judged
                );
            }
        }
    }
}

/// R-707: the Timeline from #60, PageUp, the wheel down: the walk says that it does not judge the wheel there
/// (VIEW1-STOP-2), and judges the page key.
#[test]
fn view1_r707_the_walk_judges_a_wheel_in_the_timeline() {
    let mut walk = Walk::new((80, 14), 43);
    for step in [
        Step::View(1),
        Step::Key(KeyCode::PageUp),
        Step::Wheel(false, false),
    ] {
        walk.takes(step).unwrap_or_else(|why| panic!("{why}"));
    }
    assert_eq!(walk.judged["I5 a page key in the Timeline's list"], 1);
    assert_eq!(walk.judged["I5 the wheel in the Timeline's list"], 1);
}

/// The ends of a small pane: the walk takes neither a pane at its end or its top for one with more rows there, nor one
/// with the last exchange below for a pane at its end.
#[test]
fn view1_the_walk_knows_the_end_of_a_small_pane() {
    use KeyCode::{Char, Enter, Esc, PageDown, PageUp, Tab, Up};
    let at_its_end = [
        Step::Click(37, true),
        Step::Size(40, 11),
        Step::Key(Char('f')),
        Step::Key(Enter),
        Step::Key(Esc),
        Step::Key(Enter),
        Step::Opens(19),
    ];
    let above_its_end = [
        Step::Opens(39),
        Step::Click(14, true),
        Step::Opens(6),
        Step::Key(Up),
        Step::Key(Enter),
        Step::Key(Esc),
        Step::Wheel(true, false),
        Step::Key(Enter),
        Step::Wheel(true, false),
        Step::Waits(36, 20),
    ];
    // The one row of the list that has room is the one over its events.
    let at_its_top = [
        Step::Key(Up),
        Step::Opens(22),
        Step::View(2),
        Step::Key(Enter),
        Step::Click(6, true),
        Step::Key(PageDown),
        Step::Pages(0, true),
    ];
    // The last exchange is cut, and the row of the open input is the one below the newest event.
    let cut_exchange = [
        Step::Key(Up),
        Step::Opens(32),
        Step::View(3),
        Step::Click(22, true),
        Step::Pages(2, true),
        Step::Key(PageUp),
        Step::Size(64, 10),
        Step::View(2),
        Step::Key(Esc),
        Step::Key(Enter),
        Step::Opens(15),
    ];
    let one_row_above = [
        Step::Key(Up),
        Step::Waits(19, 25),
        Step::Key(Enter),
        Step::Wheel(true, true),
        Step::Key(Tab),
        Step::Key(Esc),
        Step::Opens(14),
    ];
    for (start, steps) in [
        (((42, 13), 44), &cut_exchange[..]),
        (((79, 10), 34), &one_row_above[..]),
        (((132, 33), 6), &at_its_end[..]),
        (((105, 10), 39), &above_its_end[..]),
        (((76, 11), 50), &at_its_top[..]),
    ] {
        walks(start, steps).unwrap_or_else(|(n, why)| panic!("{:?}: {why}", steps[n]));
    }
}

/// The long form, by hand, each seed in a thread of its own: `HOH_VIEW1_WALK=<minutes>:<seed>,<seed>`.
#[test]
#[ignore = "runs for minutes"]
fn view1_walk_long() {
    let given = std::env::var("HOH_VIEW1_WALK").unwrap_or("20:1000000,2000000".to_owned());
    let (minutes, seeds) = given.split_once(':').expect("<minutes>:<seed>,<seed>");
    let time = std::time::Duration::from_secs(60 * minutes.parse::<u64>().expect("minutes"));
    std::thread::scope(|threads| {
        for seed in seeds.split(',') {
            let seed = seed.parse().expect("a seed");
            threads.spawn(move || walk_from(seed, 1, time, 12));
        }
    });
}
