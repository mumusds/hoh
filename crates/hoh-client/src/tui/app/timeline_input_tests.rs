//! DC-T06S5-RO: while the read-only Timeline is the view, the editor is unreachable (I1), nothing is POSTed but the
//! allowed global actions (I2), the Timeline's Body stays the stack's base (I3) and Esc outside a detail leaves the
//! Timeline (I4). Regressions of T06S5-R-100 (Alt+Enter, Esc+Enter within 30 ms) and R-102 (history search, Ctrl+C).
//! The input universe is the sweep's (`.hoh-dev/self-tests/m4t06/s5-fix2/sweep.md`). No TEST id: these are the fix
//! round's own regressions; AC-013-01 stays with TEST-013-01.
use super::*;
use crate::timeline::TimelineFold;
use ratatui::crossterm::event::MouseButton;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn row(action: Action) -> usize {
    ACTIONS
        .iter()
        .position(|a| *a == action)
        .unwrap_or_else(|| panic!("{action:?} is a palette row"))
}

/// The palette's row for `action`, as the user opens it: Ctrl+P, Down to the row, Enter.
fn palette_keys(action: Action) -> Vec<KeyEvent> {
    let mut keys = vec![with(KeyCode::Char('p'), KeyModifiers::CONTROL)];
    keys.extend(std::iter::repeat_n(key(KeyCode::Down), row(action)));
    keys.push(key(KeyCode::Enter));
    keys
}

/// An attached Run with the Workspace draft `hi` (armed, or disarmed by an Esc), one history entry, and the Timeline
/// entered from the palette with one Project block read.
fn timeline_app(dir: &std::path::Path, armed: bool) -> App {
    let mut history = History::load(dir);
    history.append("earlier entry").expect("history entry");
    let mut app = App::new("demo".to_owned(), history).with_global_root(None);
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING", "revision": 7, "watermark": 40,
        "projection": {"mode": "BUILD", "active_roles": [], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
            {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"}
        ]}
    }));
    for c in "hi".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    if !armed {
        app.key(key(KeyCode::Esc));
    }
    assert_eq!(app.submit_guard.armed(), armed, "the start's guard");
    for k in palette_keys(Action::Timeline) {
        app.key(k);
    }
    assert!(app.timeline_active(), "the palette row opens the Timeline");
    load_one_timeline_block(&mut app);
    assert!(app.take_requests().is_empty(), "the setup posts nothing");
    assert_eq!(app.stack, vec![Layer::Body], "the Timeline's own stack");
    assert_eq!(app.editor.text(), "hi");
    app.closed_sinks.borrow_mut().clear();
    app
}

fn load_one_timeline_block(app: &mut App) {
    let query = app
        .take_pending_timeline_read()
        .expect("the Timeline reads on entry");
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
        "watermark": 5, "next_cursor": null,
        "items": [{"block_id": "R/run.created/1", "seq": 1, "kind": "run.created", "run_id": "R",
                   "iteration_id": null, "role": null, "attempt_id": null, "session_id": null,
                   "spec_id": null, "candidate_id": null, "role_epoch": null,
                   "summary": "run created", "refs": []}]
    }))
    .expect("timeline page");
    let fold = TimelineFold::from_snapshot(&[page]).expect("fold");
    app.apply_timeline_read(&query, Ok(fold));
}

/// Layers that may sit above the Timeline's Body: each takes its own text or none, never the editor's (I3).
fn over_timeline(layer: Layer) -> bool {
    matches!(
        layer,
        Layer::Body
            | Layer::Palette
            | Layer::Detach
            | Layer::Status
            | Layer::Baseline
            | Layer::Drawer
            | Layer::ListSearch
            | Layer::Keybindings
            | Layer::Settings
            | Layer::Diagnosis
            | Layer::RunPicker
    )
}

#[derive(Debug, Clone)]
enum Step {
    Key(KeyEvent),
    Paste,
    Refused,
    Mouse(MouseEventKind),
    Row(Action),
}

/// Every input class of the sweep (raw keys, paste, refused paste, mouse, each palette row).
fn universe() -> Vec<Step> {
    let ctrl = |c| Step::Key(with(KeyCode::Char(c), KeyModifiers::CONTROL));
    let mut steps = vec![
        Step::Key(key(KeyCode::Enter)),
        Step::Key(with(KeyCode::Enter, KeyModifiers::ALT)),
        Step::Key(with(KeyCode::Enter, KeyModifiers::SHIFT)),
        Step::Key(key(KeyCode::Esc)),
        Step::Key(key(KeyCode::Tab)),
        Step::Key(with(KeyCode::BackTab, KeyModifiers::SHIFT)),
        ctrl('c'),
        ctrl('p'),
        ctrl('r'),
        ctrl('n'),
        ctrl('j'),
        ctrl('g'),
    ];
    for code in [
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::F(5),
        KeyCode::Insert,
    ] {
        steps.push(Step::Key(key(code)));
    }
    for c in [
        'p', 'i', 'a', 'r', 'R', 'h', 'l', '[', ']', '/', '?', 'x', ' ', '中',
    ] {
        steps.push(Step::Key(key(KeyCode::Char(c))));
    }
    steps.push(Step::Key(with(KeyCode::Char('x'), KeyModifiers::ALT)));
    steps.extend([
        Step::Paste,
        Step::Refused,
        Step::Mouse(MouseEventKind::ScrollUp),
        Step::Mouse(MouseEventKind::ScrollDown),
        Step::Mouse(MouseEventKind::Down(MouseButton::Left)),
    ]);
    steps.extend(ACTIONS.iter().copied().map(Step::Row));
    steps
}

/// Run `step`; the exits it returned, each with whether the Detach layer had the key.
fn run(app: &mut App, step: &Step) -> Vec<(Exit, bool)> {
    let mut exits = Vec::new();
    let mut press = |app: &mut App, k: KeyEvent| {
        let detach = app.stack.last() == Some(&Layer::Detach);
        if let Some(exit) = app.key(k) {
            exits.push((exit, detach));
        }
    };
    match step {
        Step::Key(k) => press(app, *k),
        Step::Paste => app.paste("pasted"),
        Step::Refused => app.paste_refused(crate::input_model::multiline::InputTooLarge),
        Step::Mouse(kind) => app.mouse(MouseEvent {
            kind: *kind,
            column: 3,
            row: 3,
            modifiers: KeyModifiers::NONE,
        }),
        Step::Row(action) => {
            for k in palette_keys(*action) {
                press(app, k);
            }
        }
    }
    exits
}

/// A short name of `step` for failure reports.
fn label(step: &Step) -> String {
    match step {
        Step::Key(k) if k.modifiers.is_empty() => format!("{:?}", k.code),
        Step::Key(k) => format!("{:?}+{:?}", k.modifiers, k.code),
        Step::Paste => "Paste".to_owned(),
        Step::Refused => "PasteRefused".to_owned(),
        Step::Mouse(kind) => format!("Mouse {kind:?}"),
        Step::Row(action) => format!("Row {action:?}"),
    }
}

/// The broken invariants: each (input, invariant) class once, with one sequence that shows it.
#[derive(Default)]
struct Failures {
    classes: std::collections::BTreeMap<String, String>,
    count: usize,
}

impl Failures {
    fn push(&mut self, step: &Step, class: &str, what: &str) {
        self.count += 1;
        self.classes
            .entry(format!("{}: {class}", label(step)))
            .or_insert_with(|| what.to_owned());
    }
}

/// I1-I3 for one input given while the Timeline is the view.
fn check(app: &mut App, step: &Step, what: &str, failures: &mut Failures) {
    let (text, revision, armed) = (
        app.editor.text().to_owned(),
        app.editor.revision(),
        app.submit_guard.armed(),
    );
    let exits = run(app, step);
    let sinks = std::mem::take(&mut *app.closed_sinks.borrow_mut());
    if !sinks.is_empty() {
        failures.push(step, &format!("I1 reached editor sinks {sinks:?}"), what);
    }
    if (app.editor.text(), app.editor.revision()) != (text.as_str(), revision) {
        failures.push(step, "I1 changed the hidden draft", what);
    }
    if !armed && app.submit_guard.armed() {
        failures.push(step, "I1 armed the submit guard", what);
    }
    let requests: Vec<Request> = app
        .take_requests()
        .into_iter()
        .filter(|r| *r != Request::CycleMode)
        .collect();
    if !requests.is_empty() {
        failures.push(step, &format!("I2 queued {requests:?}"), what);
    }
    if let Some((exit, _)) = exits.iter().find(|(_, detach)| !detach) {
        failures.push(
            step,
            &format!("I2 returned {exit:?} outside the Detach menu"),
            what,
        );
    }
    if app.timeline_active()
        && (app.stack.first() != Some(&Layer::Body)
            || !app.stack.iter().all(|layer| over_timeline(*layer)))
    {
        failures.push(step, &format!("I3 left the stack {:?}", app.stack), what);
    }
}

/// Esc, outside a detail and after the overlays above the Body close, leaves the Timeline (I4).
fn leave(app: &mut App, what: &str, failures: &mut Failures) {
    let esc = Step::Key(key(KeyCode::Esc));
    for _ in 0..8 {
        if !app.timeline_active() {
            break;
        }
        check(app, &esc, what, failures);
    }
    if app.view != View::Workspace {
        failures.push(
            &esc,
            &format!("I4 does not leave the Timeline (view {:?})", app.view),
            what,
        );
    }
}

/// DC-T06S5-RO property: every single input and every ordered pair of the sweep's universe, from an armed and from a
/// disarmed draft, keeps I1-I3 for each input given in the Timeline and ends with Esc leaving it (I4).
#[test]
fn t06s5_fix2_every_input_and_pair_keeps_the_timeline_closed_to_the_editor() {
    let steps = universe();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut failures = Failures::default();
    let mut sequences = 0;
    for armed in [true, false] {
        let mut sequences_of = |prefix: &[Step]| {
            let mut app = timeline_app(dir.path(), armed);
            let what = format!(
                "armed={armed} [{}]",
                prefix.iter().map(label).collect::<Vec<_>>().join(", ")
            );
            for step in prefix {
                if !app.timeline_active() {
                    // A view switch left the Timeline: later inputs belong to that view.
                    run(&mut app, step);
                    continue;
                }
                check(&mut app, step, &what, &mut failures);
            }
            if app.timeline_active() {
                leave(&mut app, &what, &mut failures);
            }
        };
        for first in &steps {
            sequences_of(std::slice::from_ref(first));
            sequences += 1;
            for second in &steps {
                sequences_of(&[first.clone(), second.clone()]);
                sequences += 1;
            }
        }
    }
    let n = steps.len();
    assert_eq!(sequences, 2 * (n + n * n), "universe {n}");
    assert!(
        failures.classes.is_empty(),
        "{} broken checks over {sequences} sequences (universe {n}), {} classes (input: invariant <- one sequence):\n{}",
        failures.count,
        failures.classes.len(),
        failures
            .classes
            .iter()
            .map(|(class, what)| format!("{class} <- {what}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// T06S5-R-100: Alt+Enter (the decoder's Esc+Enter within 30 ms) in the Timeline keeps its Body; the characters and
/// Enter that follow reach the Timeline, never the hidden editor, and nothing is POSTed; Esc still leaves.
#[test]
fn t06s5_fix2_alt_enter_in_the_timeline_keeps_its_body_and_posts_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), true);
    app.key(with(KeyCode::Enter, KeyModifiers::ALT));
    let stack = app.stack.clone();
    for c in "zz".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app.key(key(KeyCode::Enter));
    assert_eq!(
        (app.take_requests(), app.editor.text()),
        (Vec::new(), "hi"),
        "after Alt+Enter, characters and Enter reach no editor and POST nothing"
    );
    assert_eq!(
        stack,
        vec![Layer::Body],
        "Alt+Enter keeps the Timeline's Body"
    );
    assert!(app.timeline_active(), "the view stays the Timeline");
    assert_eq!(
        app.closed_sinks.borrow().as_slice(),
        &[] as &[&str],
        "no editor sink is entered"
    );
    app.key(key(KeyCode::Esc)); // the Enter opened the block's detail
    app.key(key(KeyCode::Esc));
    assert_eq!(app.view, View::Workspace, "Esc still leaves the Timeline");
}

/// T06S5-R-102: the history search is unavailable in the Timeline. Its palette row stays (registry order) and says
/// why; no search layer opens and the hidden draft and the guard stay as they were.
#[test]
fn t06s5_fix2_history_search_in_the_timeline_leaves_the_hidden_draft() {
    for armed in [true, false] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = timeline_app(dir.path(), armed);
        let revision = app.editor.revision();
        for k in palette_keys(Action::HistorySearch) {
            app.key(k);
        }
        assert_eq!(
            app.stack,
            vec![Layer::Body],
            "no search layer opens over the Timeline"
        );
        assert!(
            app.input_hint
                .as_deref()
                .is_some_and(|hint| hint.contains("历史搜索不可用")),
            "the row says why: {:?}",
            app.input_hint
        );
        app.key(key(KeyCode::Char('e')));
        app.key(key(KeyCode::Enter));
        assert_eq!(
            (
                app.editor.text(),
                app.editor.revision(),
                app.submit_guard.armed()
            ),
            ("hi", revision, armed),
            "the hidden draft and the guard stay"
        );
        assert!(app.take_requests().is_empty());
    }
}

/// T06S5-R-102: Ctrl+C in the Timeline, and in each overlay above it that hands Ctrl+C on, opens the Detach layer as
/// with an empty draft; the hidden draft and the guard are untouched.
#[test]
fn t06s5_fix2_ctrl_c_in_the_timeline_opens_detach_and_keeps_the_hidden_draft() {
    let ctrl_c = with(KeyCode::Char('c'), KeyModifiers::CONTROL);
    for armed in [true, false] {
        for over in [
            None,
            Some(Action::PaletteOpen),
            Some(Action::Status),
            Some(Action::BaselineDetail),
            Some(Action::TaskDrawer),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut app = timeline_app(dir.path(), armed);
            let revision = app.editor.revision();
            if let Some(action) = over {
                app.apply_action(action);
            }
            app.key(ctrl_c);
            assert_eq!(
                (app.stack.last(), app.menu),
                (Some(&Layer::Detach), Some(0)),
                "Ctrl+C over {over:?} (armed={armed}) opens the Detach layer"
            );
            // Ctrl+C closing the palette is a cancelled layer: it disarms (CR-028 §4); nothing else changes the guard.
            let guard = armed && over != Some(Action::PaletteOpen);
            assert_eq!(
                (
                    app.editor.text(),
                    app.editor.revision(),
                    app.submit_guard.armed()
                ),
                ("hi", revision, guard),
                "Ctrl+C over {over:?} keeps the hidden draft and never arms the guard"
            );
            assert_eq!(app.stack.first(), Some(&Layer::Body));
            assert!(app.take_requests().is_empty());
        }
    }
}

/// The sink gate alone: called directly while the Timeline is the view (a future path that forgets the router), the
/// editor's key and paste sinks, `not_sent` and the guard's arming or sending steps have no effect.
#[test]
fn t06s5_fix2_editor_sinks_take_nothing_while_the_timeline_is_the_view() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), false);
    let revision = app.editor.revision();
    app.editor_key(key(KeyCode::Char('z')));
    app.editor_key(key(KeyCode::Backspace));
    app.editor_key(with(KeyCode::Char('c'), KeyModifiers::CONTROL));
    app.paste_into_editor("pasted");
    app.guard_step(guard::Input::Edit {
        kind: Edit::Insert,
        changed: true,
    });
    app.guard_step(guard::Input::CtrlC { draft_empty: false });
    app.editor_key(key(KeyCode::Enter));
    let sent = app.guard_step(guard::Input::Enter { draft_empty: false });
    app.not_sent();
    assert_eq!(
        (
            app.editor.text(),
            app.editor.revision(),
            app.submit_guard.armed()
        ),
        ("hi", revision, false),
        "no sink changes the hidden draft or arms the guard"
    );
    assert_eq!(
        sent,
        guard::Output::Nothing,
        "the guard sends nothing from the Timeline"
    );
    assert!(app.take_requests().is_empty(), "no sink POSTs");
    assert_eq!(
        app.stack,
        vec![Layer::Body],
        "not_sent keeps the Timeline's Body"
    );
    assert_ne!(
        app.input_hint.as_deref(),
        Some(guard::NOT_SENT_HINT),
        "the Timeline has no editor to return to"
    );
}

/// The router gate alone: a Timeline whose stack lost its Body (a future stack-clearing path) gets it back at the next
/// input, which reaches the Timeline and no editor sink; Esc still leaves.
#[test]
fn t06s5_fix2_a_timeline_that_lost_its_body_gets_it_back_at_the_next_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), true);
    app.stack.clear();
    app.key(key(KeyCode::Char('z')));
    app.paste("pasted");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.stack.first(),
        Some(&Layer::Body),
        "the Body is re-seated"
    );
    assert_eq!(
        app.closed_sinks.borrow().as_slice(),
        &[] as &[&str],
        "no input reaches an editor sink"
    );
    assert!(app.take_requests().is_empty(), "nothing is POSTed");
    assert_eq!(app.editor.text(), "hi", "the hidden draft stays");
    app.key(key(KeyCode::Esc)); // the Enter opened the block's detail
    app.key(key(KeyCode::Esc));
    assert_eq!(app.view, View::Workspace, "Esc still leaves the Timeline");
}

/// T06S5-R-200: an in-flight `ResolveTarget` landing on the Timeline pushes `Layer::Target` onto a non-empty stack.
/// `cover()` never draws it over the Timeline (before or after re-seating), the next input re-seats `Layer::Body` on
/// top (killing `M7-rv3-seat-only-empty`) so Enter opens the detail instead of POSTing `InputTo`, and leaving the
/// Timeline restores the intact Workspace target picker.
#[test]
fn t06s5_fix3_target_picker_on_timeline_reseats_body_and_never_draws() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), true);
    app.projection(&serde_json::json!({
        "state": "RUNNING", "revision": 8, "watermark": 41,
        "projection": {"mode": "BUILD", "active_roles": [], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
            {"role": "reviewer", "agent": "codex", "role_epoch": 2, "session_id": "s-reviewer"}
        ]}
    }));
    app.target("local-99", "codex", "secret", "@codex secret", false);
    assert_eq!(
        app.stack,
        vec![Layer::Body, Layer::Target],
        "ResolveTarget pushes Target onto the non-empty Timeline stack"
    );
    assert!(app.target_picker.is_some());

    let before_input = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        before_input.contains("Timeline Project") && !before_input.contains("选择目标职位"),
        "Target overlay must not be drawn over the Timeline before input:\n{before_input}"
    );

    // Non-empty stack with Layer::Target on top: seat_timeline_body() must re-seat Body on top.
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_requests().is_empty(),
        "Enter with Target on top in the Timeline must not POST InputTo"
    );
    assert_eq!(
        app.stack,
        vec![Layer::Target, Layer::Body],
        "seat_timeline_body() puts Body back on top of the non-empty stack"
    );
    assert_eq!(app.editor.text(), "hi", "hidden draft stays untouched");
    assert_eq!(
        app.closed_sinks.borrow().as_slice(),
        &[] as &[&str],
        "no editor sink is entered"
    );
    let after_seat = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        after_seat.contains("Timeline Project")
            && after_seat.contains("详情 · Esc 返回列表")
            && !after_seat.contains("选择目标职位"),
        "Enter opened the Timeline detail and Target lying below Body must not be drawn over the Timeline:\n{after_seat}"
    );

    app.key(key(KeyCode::Esc)); // close detail
    app.key(key(KeyCode::Esc)); // leave Timeline -> Workspace
    assert_eq!(app.view, View::Workspace);
    assert_eq!(app.stack, vec![Layer::Target]);
    let workspace = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        workspace.contains("选择目标职位"),
        "returning to the Workspace preserves the intact Target picker:\n{workspace}"
    );
}

/// T06S5-R-200 & T06S5-R-204: Search (`Ctrl+R`) opened in the Workspace before entering the Timeline via `Ctrl+P`
/// stays below Body and must never draw its reverse-search bar over the Timeline; if `Layer::Search` sits on top of
/// the non-empty Timeline stack, `seat_timeline_body()` puts Body back on top so input never reaches `search_dispatch`
/// (killing `M7-rv3-seat-only-empty`).
#[test]
fn t06s5_fix3_search_on_timeline_reseats_body_and_never_draws() {
    let dir = tempfile::tempdir().expect("tempdir");

    let mut history = History::load(dir.path());
    history.append("earlier entry").expect("history entry");
    let mut app = App::new("demo".to_owned(), history).with_global_root(None);
    app.attach("R", "RUNNING");
    for c in "hi".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app.key(with(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert_eq!(app.stack, vec![Layer::Search]);
    for k in palette_keys(Action::Timeline) {
        app.key(k);
    }
    assert!(app.timeline_active());
    load_one_timeline_block(&mut app);
    app.closed_sinks.borrow_mut().clear();
    assert_eq!(app.stack, vec![Layer::Search, Layer::Body]);

    let search_screen = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        search_screen.contains("Timeline Project") && !search_screen.contains("反向搜索"),
        "Search lying below Body must not draw over the Timeline:\n{search_screen}"
    );

    // Non-empty stack with Layer::Search on top: seat_timeline_body() must re-seat Body.
    app.push_layer(Layer::Search);
    assert_eq!(app.stack, vec![Layer::Body, Layer::Search]);
    app.key(key(KeyCode::Char('e')));
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.editor.text(),
        "hi",
        "Search on top of non-empty Timeline stack must not preview or accept into the hidden draft"
    );
    assert_eq!(app.stack, vec![Layer::Search, Layer::Body]);
    assert!(app.closed_sinks.borrow().is_empty());
    assert!(app.take_requests().is_empty());
    let search_after = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        !search_after.contains("反向搜索"),
        "Search still stays hidden while Timeline is active:\n{search_after}"
    );

    app.key(key(KeyCode::Esc)); // close detail
    app.key(key(KeyCode::Esc)); // leave Timeline -> Workspace
    assert_eq!(app.view, View::Workspace);
    assert_eq!(app.stack, vec![Layer::Search]);
    let search_ws = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        search_ws.contains("反向搜索"),
        "Search reappears cleanly back in the Workspace:\n{search_ws}"
    );
}

/// T06S5-R-200 & T06S5-R-204: Slash (`/`) opened in the Workspace before entering the Timeline via `Ctrl+P` stays
/// below Body and must never draw its command popup over the Timeline; if `Layer::Slash` sits on top of the non-empty
/// Timeline stack, `seat_timeline_body()` puts Body back on top so input never reaches `slash_dispatch` (killing
/// `M7-rv3-seat-only-empty`).
#[test]
fn t06s5_fix3_slash_on_timeline_reseats_body_and_never_draws() {
    let dir = tempfile::tempdir().expect("tempdir");

    let mut app2 = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    app2.attach("R", "RUNNING");
    app2.key(key(KeyCode::Char('/')));
    assert_eq!(app2.stack, vec![Layer::Slash]);
    assert_eq!(app2.editor.text(), "/");
    for k in palette_keys(Action::Timeline) {
        app2.key(k);
    }
    assert!(app2.timeline_active());
    load_one_timeline_block(&mut app2);
    app2.closed_sinks.borrow_mut().clear();
    assert_eq!(app2.stack, vec![Layer::Slash, Layer::Body]);

    let slash_screen = super::super::tests::screen(&app2, 120, 32).join("\n");
    assert!(
        slash_screen.contains("Timeline Project") && !slash_screen.contains("命令 · 输入筛选"),
        "Slash lying below Body must not draw over the Timeline:\n{slash_screen}"
    );

    // Non-empty stack with Layer::Slash on top: seat_timeline_body() must re-seat Body.
    app2.push_layer(Layer::Slash);
    assert_eq!(app2.stack, vec![Layer::Body, Layer::Slash]);
    app2.key(key(KeyCode::Enter));
    assert_eq!(
        app2.editor.text(),
        "/",
        "Slash on top of non-empty Timeline stack must not replace draft or submit"
    );
    assert_eq!(app2.stack, vec![Layer::Slash, Layer::Body]);
    assert!(app2.closed_sinks.borrow().is_empty());
    assert!(app2.take_requests().is_empty());
    let slash_after = super::super::tests::screen(&app2, 120, 32).join("\n");
    assert!(
        slash_after.contains("Timeline Project") && !slash_after.contains("命令 · 输入筛选"),
        "Slash still stays hidden while Timeline is active:\n{slash_after}"
    );

    app2.key(key(KeyCode::Esc)); // close detail
    app2.key(key(KeyCode::Esc)); // leave Timeline -> Workspace
    assert_eq!(app2.view, View::Workspace);
    assert_eq!(app2.stack, vec![Layer::Slash]);
    let slash_ws = super::super::tests::screen(&app2, 120, 32).join("\n");
    assert!(
        slash_ws.contains("命令 · 输入筛选"),
        "Slash reappears cleanly back in the Workspace:\n{slash_ws}"
    );
}

/// T06S5-R-201: the Timeline renders `input_hint` (such as `NO_HISTORY_SEARCH` after choosing history search from the
/// palette), both in the list view and while viewing a block detail.
#[test]
fn t06s5_fix3_timeline_renders_input_hint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), false);
    for k in palette_keys(Action::HistorySearch) {
        app.key(k);
    }
    let list_screen = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        list_screen.contains(timeline_view::NO_HISTORY_SEARCH),
        "Timeline list must render input_hint ({}):\n{list_screen}",
        timeline_view::NO_HISTORY_SEARCH
    );

    app.key(key(KeyCode::Enter));
    let detail_screen = super::super::tests::screen(&app, 120, 32).join("\n");
    assert!(
        detail_screen.contains("详情 · Esc 返回列表"),
        "Enter opened the Timeline detail:\n{detail_screen}"
    );
    assert!(
        detail_screen.contains(timeline_view::NO_HISTORY_SEARCH),
        "Timeline detail must also render input_hint ({}):\n{detail_screen}",
        timeline_view::NO_HISTORY_SEARCH
    );
}

/// T06S5-R-202: while `timeline_active()`, the status bar names what Ctrl+C does there (opens the detach menu, no
/// clear) instead of `Ctrl+C 清空/退出`, both attached and detached; Workspace keeps `Ctrl+C 清空/退出`.
#[test]
fn t06s5_fix3_timeline_status_bar_names_ctrl_c_detach_without_clear() {
    let dir = tempfile::tempdir().expect("tempdir");

    // Attached run in Timeline.
    let mut app = timeline_app(dir.path(), false);
    let rows = super::super::tests::screen(&app, 120, 32);
    let status = rows.last().expect("status row");
    assert!(
        status.contains("Ctrl+C 脱离/退出") && !status.contains("Ctrl+C 清空/退出"),
        "attached Timeline status bar must not claim Ctrl+C clears: {status:?}"
    );

    // Returning to Workspace keeps Ctrl+C 清空/退出.
    app.key(key(KeyCode::Esc));
    assert_eq!(app.view, View::Workspace);
    let ws_rows = super::super::tests::screen(&app, 120, 32);
    let ws_status = ws_rows.last().expect("workspace status row");
    assert!(
        ws_status.contains("Ctrl+C 清空/退出"),
        "Workspace status bar keeps Ctrl+C 清空/退出: {ws_status:?}"
    );

    // Unattached Timeline (no active run).
    let mut detached =
        App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    for k in palette_keys(Action::Timeline) {
        detached.key(k);
    }
    assert!(detached.timeline_active());
    let detached_rows = super::super::tests::screen(&detached, 120, 32);
    let detached_status = detached_rows.last().expect("detached status row");
    assert!(
        detached_status.contains("Ctrl+C 脱离/退出")
            && !detached_status.contains("Ctrl+C 清空/退出"),
        "detached Timeline status bar must not claim Ctrl+C clears: {detached_status:?}"
    );
}

/// T06S5-R-203(a): direct sink test starting from an ARMED submit guard; calling `guard_step(Enter)` and `submit()`
/// while the Timeline is active produces no `Output::Submit` and no POST (kills `M9-rv3-guard-allows-enter`).
#[test]
fn t06s5_fix3_armed_guard_and_submit_sinks_post_nothing_in_timeline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline_app(dir.path(), true);
    let revision = app.editor.revision();
    assert!(app.submit_guard.armed(), "precondition: guard is armed");

    let sent = app.guard_step(guard::Input::Enter { draft_empty: false });
    assert_eq!(
        sent,
        guard::Output::Nothing,
        "armed guard_step(Enter) must return Nothing in the Timeline"
    );
    app.submit();
    assert!(
        app.take_requests().is_empty(),
        "direct submit() from an armed guard must POST nothing in the Timeline"
    );
    assert_eq!(
        (
            app.editor.text(),
            app.editor.revision(),
            app.submit_guard.armed()
        ),
        ("hi", revision, true),
        "hidden draft and armed guard state stay intact"
    );
    assert_eq!(app.stack, vec![Layer::Body]);
}
