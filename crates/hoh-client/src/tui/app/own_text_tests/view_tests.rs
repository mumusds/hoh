//! T05-VIEW-1 (AC-012-01, AC-012-04) and T07S5B-R-581, T04PRE-R-450, R-451, R-452 (AC-015-03, AC-064-02): what a reader
//! sees of a selected block stays (ADR-041 decision 45). The scenes run on the model of [`super`], through the App's own
//! keys, clicks and answers; what is seen is read off the drawn screen.
use super::*;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};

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
    let own = |row: &str| said(row).contains("public.message") || row.contains("你：");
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

/// The connection is lost and renewed, `missed` events later, with frames in between; the window has the whole log.
fn renewed(model: &mut Model, missed: usize) {
    model.app.set_connection(Some("host answered 403"));
    model.app.reset_blocks();
    model.draw();
    model.app.set_connection(None);
    model.draw();
    for _ in 0..missed {
        model.filler();
    }
    installs(model, "R");
    model.draw();
    model.app.anchor_back(&Default::default());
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
