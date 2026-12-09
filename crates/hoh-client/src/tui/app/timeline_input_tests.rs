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
    assert!(app.take_requests().is_empty(), "the setup posts nothing");
    assert_eq!(app.stack, vec![Layer::Body], "the Timeline's own stack");
    assert_eq!(app.editor.text(), "hi");
    app.closed_sinks.borrow_mut().clear();
    app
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
