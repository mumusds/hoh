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
    assert!(app.refusal.as_ref().unwrap().contains("UI_INPUT_TOO_LARGE"));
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
