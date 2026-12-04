//! The common dispatcher must disarm before a later editor Enter regardless of the overlay.
//! PTY tests exercise real populated overlays; these also cover empty/stale overlays, whose
//! early returns must not skip the guard. No TEST id: the four-path/mouse clauses are S3.
use super::*;

#[test]
fn s1_escape_disarms_even_when_any_layer_has_no_items_left() {
    let dir = tempfile::tempdir().unwrap();
    for layer in [
        None,
        Some(Layer::Team),
        Some(Layer::Focus),
        Some(Layer::RunPicker),
        Some(Layer::Slash),
        Some(Layer::Question),
        Some(Layer::RejectNote),
        Some(Layer::Palette),
        Some(Layer::Status),
        Some(Layer::Target),
        Some(Layer::Settings),
        Some(Layer::Search),
        Some(Layer::Detach),
        Some(Layer::Diagnosis),
        Some(Layer::Baseline),
        Some(Layer::Drawer),
    ] {
        let mut app = App::new("S1".into(), History::load(dir.path()));
        app.editor.set("甲");
        app.stack.extend(layer);
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.submit_guard.armed(), "Esc at {layer:?}");
        assert_eq!(app.editor.text(), "甲");
        // Enter later reaches the editor. It must not send even if the old overlay's own
        // state disappeared during an asynchronous refresh.
        app.stack.clear();
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            app.take_requests().is_empty(),
            "Enter after Esc at {layer:?}"
        );
        assert_eq!(app.editor.text(), "甲");
    }
}

#[test]
fn s1_refused_oversize_edit_does_not_arm() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new("S1".into(), History::load(dir.path()));
    app.editor.set("甲");
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.paste(&"x".repeat(crate::input_model::multiline::BODY_LIMIT));
    assert_eq!(app.editor.text(), "甲");
    assert!(!app.submit_guard.armed());
    assert!(app.body_blocks(false).iter().any(|block| matches!(
        block, BodyBlock::Pinned(text) if text.contains("UI_INPUT_TOO_LARGE")
    )));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.take_requests().is_empty());
}

#[test]
fn s1_alt_enter_and_shift_enter_never_invoke_a_layers_enter_action() {
    let dir = tempfile::tempdir().unwrap();
    for modifiers in [KeyModifiers::ALT, KeyModifiers::SHIFT] {
        for layer in [
            Layer::Detach,
            Layer::Palette,
            Layer::Search,
            Layer::Slash,
            Layer::Team,
            Layer::Focus,
            Layer::RunPicker,
            Layer::Target,
            Layer::Question,
            Layer::RejectNote,
            Layer::Settings,
            Layer::Status,
            Layer::Diagnosis,
            Layer::Baseline,
            Layer::Drawer,
        ] {
            let mut app = App::new("S1".into(), History::load(dir.path()));
            app.editor.set("甲");
            app.stack.push(layer);
            app.menu = Some(0);
            let exit = app.key(KeyEvent::new(KeyCode::Enter, modifiers));
            assert_eq!(exit, None, "{layer:?} {modifiers:?}");
            assert!(app.take_requests().is_empty());
            assert_eq!(app.editor.text(), "甲");
            assert_eq!(app.submit_guard.armed(), modifiers == KeyModifiers::SHIFT);
        }
    }
}

fn refused_submission(dir: &std::path::Path) -> App {
    let mut app = App::new("S1".into(), History::load(dir));
    app.paste("draft");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let requests = app.take_held_requests();
    assert_eq!(requests.len(), 1);
    app.settle(
        &requests[0].0,
        Fact::Failed {
            line: "DB_FULL: refused submission".to_owned(),
        },
    );
    assert_eq!(app.submission_state(), Some(State::Refused));
    app
}

fn assert_refusal_pinned(app: &App) {
    assert!(
        app.body_blocks(false).iter().any(|block| matches!(
            block, BodyBlock::Pinned(text) if text == "DB_FULL: refused submission"
        )),
        "the rendered pinned submission refusal was overwritten: {:?}",
        app.refusal
    );
    assert_eq!(app.submission_state(), Some(State::Refused));
    assert_eq!(app.editor.text(), "draft");
    assert!(app.requests.is_empty());
}

#[test]
fn fix1_not_sent_preserves_pinned_submission_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = refused_submission(dir.path());
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
    assert_refusal_pinned(&app);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_refusal_pinned(&app);
}

#[test]
fn fix1_decoder_paste_refusal_preserves_pinned_submission_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = refused_submission(dir.path());
    app.dispatch(Input::PasteRefused(
        crate::input_model::multiline::InputTooLarge,
    ));
    assert_refusal_pinned(&app);
}

#[test]
fn fix1_editor_limit_preserves_pinned_submission_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = refused_submission(dir.path());
    app.paste(&"x".repeat(crate::input_model::multiline::BODY_LIMIT));
    assert_refusal_pinned(&app);
}

#[test]
fn fix1_history_limit_preserves_pinned_submission_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::load(dir.path());
    history
        .append(&"x".repeat(crate::input_model::multiline::BODY_LIMIT + 1))
        .unwrap();
    let mut app = refused_submission(dir.path());
    app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(app.search.as_ref().unwrap().found.is_none());
    assert_refusal_pinned(&app);
}

#[test]
fn fix1_local_notices_replace_each_other_without_a_pinned_refusal() {
    let dir = tempfile::tempdir().unwrap();
    for reattach in [false, true] {
        let mut app = if reattach {
            let mut app = refused_submission(dir.path());
            app.attach("R2", "next run");
            assert!(app.refusal.is_none());
            app
        } else {
            let mut app = App::new("S1".into(), History::load(dir.path()));
            app.paste("draft");
            app
        };
        for (input, expected) in [
            (
                Input::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
                guard::NOT_SENT_HINT,
            ),
            (
                Input::PasteRefused(crate::input_model::multiline::InputTooLarge),
                crate::input_model::multiline::InputTooLarge.message(),
            ),
            (
                Input::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                guard::NOT_SENT_HINT,
            ),
        ] {
            app.dispatch(input);
            assert!(
                app.body_blocks(false).iter().any(|block| matches!(
                    block, BodyBlock::Pinned(text) if text == expected
                )),
                "missing current notice after reattach={reattach}: {expected}"
            );
            assert!(app.take_requests().is_empty());
        }
    }
}

fn pending_target_picker(dir: &std::path::Path) -> (App, String) {
    let mut app = App::new("S1".into(), History::load(dir));
    app.attach("R", "run");
    app.projection(&serde_json::json!({"run_id":"R","projection":{"team":[
        {"role":"cto","agent":"claude"}, {"role":"developer","agent":"claude"}
    ]}}));
    app.paste("@claude draft");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let requests = app.take_held_requests();
    assert_eq!(requests.len(), 1);
    let id = requests[0].0.clone();
    app.target(&id, "claude", "draft", "@claude draft", false);
    assert!(app.target_picker.is_some());
    assert!(app.submit_is_in_flight());
    (app, id)
}

#[test]
fn fix1_attach_withdraws_the_closed_target_picker() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = pending_target_picker(dir.path());
    app.attach("R2", "next run");
    assert!(app.target_picker.is_none());
    assert!(
        !app.submit_is_in_flight(),
        "attach left the closed picker pending"
    );
    assert_eq!(app.editor.text(), "@claude draft");
    app.paste("!");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.take_requests().len(), 1);
}

#[test]
fn fix1_target_picker_cancel_paths_settle_only_unposted_submissions() {
    let dir = tempfile::tempdir().unwrap();
    for key in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
    ] {
        for posted in [false, true] {
            let (mut app, id) = pending_target_picker(dir.path());
            if posted {
                app.settle(
                    &id,
                    Fact::Bound {
                        command_id: "posted".into(),
                    },
                );
            }
            app.key(key);
            assert!(app.target_picker.is_none());
            assert!(!app.stack.contains(&Layer::Target));
            assert_eq!(
                app.submit_is_in_flight(),
                posted,
                "{key:?}, posted={posted}"
            );
            assert_eq!(
                app.editor.text(),
                if key.code == KeyCode::Char('c') {
                    ""
                } else {
                    "@claude draft"
                }
            );
            assert!(app.take_requests().is_empty());
        }
    }
}
