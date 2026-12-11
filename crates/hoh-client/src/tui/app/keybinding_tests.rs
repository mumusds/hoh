//! AC-016-03 through the real App dispatcher, with isolated project configuration.
use super::*;
use crate::tui::tests::{ctrl, key, screen, typed};

fn project(ui: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("m4t08s1-client-")
        .tempdir()
        .unwrap();
    std::fs::create_dir(dir.path().join(".hoh")).unwrap();
    std::fs::write(
        dir.path().join(hoh_core::config::FILE),
        format!("config_version = \"1.0\"\n{ui}"),
    )
    .unwrap();
    dir
}

fn choose(app: &mut App, id: &str) {
    let at = ACTIONS
        .iter()
        .position(|a| a.spec().id == id)
        .expect("registered action");
    app.palette = Some(at);
    app.push_layer(Layer::Palette);
    app.key(key(KeyCode::Enter));
}

#[test]
fn test_016_03_dispatch_rebinds_palette_and_keeps_reserved_keys_and_draft() {
    let dir =
        project("[ui]\nkeybindings = [{action='palette.open',scope='global',key='Ctrl+O'}]\n");
    let mut app = App::open(dir.path());
    typed(&mut app, "? / f y n");
    assert_eq!(app.editor_text(), "? / f y n");
    app.key(ctrl('p'));
    assert_eq!(app.palette, None, "old default must be removed");
    app.key(ctrl('o'));
    assert!(app.palette.is_some(), "configured key must open palette");
    let text = screen(&app, 120, 50).join("\n");
    assert!(text.contains("恢复默认键位"), "{text}");
    assert!(text.contains("Ctrl+O"), "{text}");
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "? / f y n");
    app.key(key(KeyCode::Enter));
    assert!(app.take_requests().is_empty(), "Esc must disarm");
    app.key(ctrl('j'));
    assert_eq!(app.editor_text(), "? / f y n\n");
    app.key(ctrl('c'));
    assert_eq!(app.editor_text(), "");
}

#[test]
fn test_016_03_tab_completes_only_unique_prefix_and_moves_visible_focus() {
    let dir = project("");
    let mut app = App::open(dir.path());
    typed(&mut app, "/he");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.editor_text(), "/help");
    assert!(app.take_requests().is_empty());
    let completed = screen(&app, 120, 30).join("\n");
    assert!(!completed.contains("焦点 list"), "{completed}");
    assert!(completed.contains("> 焦点 editor"), "{completed}");
    app.key(ctrl('c'));
    typed(&mut app, "/");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.editor_text(), "/");
    assert!(screen(&app, 120, 30).join("\n").contains("焦点 list"));
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "/");
    assert!(app.take_requests().is_empty());
    app.key(ctrl('c'));
    typed(&mut app, "draft ? / f y n");
    app.refusal = Some("prior submission refused".into());
    app.key(key(KeyCode::Tab));
    assert!(screen(&app, 120, 30).join("\n").contains("焦点 list"));
    app.key(key(KeyCode::Tab));
    assert!(screen(&app, 120, 30).join("\n").contains("焦点 editor"));
    app.key(ctrl('p'));
    let before = app.palette;
    app.key(key(KeyCode::Tab));
    assert_ne!(app.palette, before, "dialog Tab moves selected action");
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "draft ? / f y n");
}

#[test]
fn test_016_03_client_save_reload_restart_restore_and_mode_cycle() {
    let dir = project(
        "# keep me\n[team.developer]\nmodel = 'kept-model'\nprompt = '.hoh/prompts/developer.md'\n[ui]\nmode_cycle = ['BUILD','PLAN']\n[budget]\nmax_iterations = 7\n",
    );
    let path = dir.path().join(hoh_core::config::FILE);
    let original = std::fs::read(&path).unwrap();
    std::fs::create_dir_all(dir.path().join(".hoh/prompts")).unwrap();
    let prompt = dir.path().join(".hoh/prompts/developer.md");
    std::fs::write(&prompt, "fixture Prompt").unwrap();
    let mut app = App::open(dir.path());
    assert!(
        app.configuration_error.is_none(),
        "{:?}",
        app.configuration_error
    );
    assert_eq!(app.mode_cycle, ["BUILD", "PLAN"]);
    typed(&mut app, "draft");
    for line in [
        "palette.open global Ctrl+O",
        "list.search list Ctrl+F",
        "mode.cycle global Ctrl+T",
    ] {
        choose(&mut app, "keybindings.edit");
        typed(&mut app, line);
        app.key(key(KeyCode::Enter));
        assert_eq!(
            app.editor_text(),
            "draft",
            "settings must not alter the draft"
        );
    }
    app.key(ctrl('o'));
    assert!(app.palette.is_some());
    app.key(key(KeyCode::Esc));
    app.key(ctrl('t'));
    assert_eq!(app.mode(), "BUILD");
    app.key(ctrl('t'));
    assert_eq!(app.mode(), "PLAN");
    let mut reopened = App::open(dir.path());
    reopened.key(ctrl('o'));
    assert!(reopened.palette.is_some());
    choose(&mut reopened, "keybindings.reset");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_to_string(prompt).unwrap(), "fixture Prompt");
    reopened.key(ctrl('p'));
    assert!(reopened.palette.is_some());
}

#[test]
fn test_016_03_client_conflict_keeps_external_file_and_effective_map() {
    let dir = project("[ui]\nmouse = false\n");
    let mut app = App::open(dir.path());
    choose(&mut app, "keybindings.edit");
    let path = dir.path().join(hoh_core::config::FILE);
    let external = "config_version = '1.0'\n# concurrent editor\n[ui]\nmouse = true\n";
    std::fs::write(&path, external).unwrap();
    typed(&mut app, "palette.open global Ctrl+O");
    app.key(key(KeyCode::Enter));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
    assert!(screen(&app, 120, 30).join("\n").contains("concurrently"));
    app.key(key(KeyCode::Esc));
    app.key(ctrl('p'));
    assert!(app.palette.is_some());
}

#[test]
fn test_016_03_unknown_action_and_key_are_diagnosed_at_client_load() {
    for (action, binding) in [("unknown.action", "Ctrl+O"), ("palette.open", "F99")] {
        let dir = project(&format!(
            "[ui]\nkeybindings = [{{action='{action}',scope='global',key='{binding}'}}]\n"
        ));
        let app = App::open(dir.path());
        let text = screen(&app, 180, 30).join("\n");
        assert!(text.contains("ui.keybindings"), "{text}");
        assert!(text.contains("config.toml"), "{text}");
        assert!(text.contains(action) && text.contains(binding), "{text}");
    }
}

#[test]
fn test_016_03_list_search_override_and_escape_restore_the_original_anchor() {
    let dir = project("[ui]\nkeybindings = [{action='list.search',scope='list',key='Ctrl+F'}]\n");
    let mut app = App::open(dir.path());
    for i in 0..80 {
        app.say(format!("line {i}"));
    }
    app.anchor_identity = Some("project/event-7".into());
    app.anchor_pinned = true;
    app.anchor_offset = 7;
    typed(&mut app, "? / f y n");
    let _ = screen(&app, 80, 20);
    let place = |app: &App| {
        (
            app.anchor_identity.clone(),
            app.anchor_pinned,
            app.anchor_offset,
            app.body_scroll,
            app.scroll_doc,
        )
    };
    let original = place(&app);
    app.key(key(KeyCode::Tab));
    assert!(screen(&app, 80, 20).join("\n").contains("焦点 list"));
    app.key(key(KeyCode::PageUp));
    app.key(key(KeyCode::PageUp));
    let moved = place(&app);
    assert_ne!(moved, original, "list focus moved the reading position");
    app.key(ctrl('f'));
    let shown = screen(&app, 120, 30).join("\n");
    assert!(shown.contains("列表搜索"), "{shown}");
    typed(&mut app, "还没有");
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "? / f y n");
    assert_eq!(place(&app), original, "Esc returned to the original anchor");
    assert!(app.take_requests().is_empty());
}

#[test]
fn test_016_03_real_registry_override_replaces_defaults_in_every_scope() {
    let dir = project("[ui]\nkeybindings = [{action='focus.next',scope='dialog',key='Ctrl+G'}]\n");
    let mut app = App::open(dir.path());
    assert!(ACTIONS.iter().any(|a| a.spec().id == "focus.next"));
    typed(&mut app, "/he");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.editor_text(), "/he", "editor Tab default replaced too");
    app.key(ctrl('p'));
    let before = app.palette;
    app.key(key(KeyCode::Tab));
    assert_eq!(app.palette, before, "dialog Tab default replaced");
    app.key(ctrl('g'));
    assert_ne!(app.palette, before, "explicit dialog override works");
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "/he");
}

#[test]
fn s1_301_committed_warning_applies_and_reloads_the_client_map() {
    let dir = project("[ui]\nmouse=false\n");
    let mut app = App::open(dir.path());
    let outcome = hoh_core::config::ui_save::update_keybindings(
        dir.path(),
        &[hoh_core::config::Keybinding {
            action: "palette.open".into(),
            scope: "global".into(),
            key: "Ctrl+O".into(),
        }],
        |bindings| app.keymap.validate_overrides(bindings).map(|_| ()),
    )
    .unwrap();
    app.finish_key_save(Err(
        hoh_core::config::ui_save::UiSaveError::CommittedDirSyncFailed {
            outcome: Box::new(outcome),
            source: std::io::Error::other("injected directory fsync error"),
        },
    ));
    assert!(screen(&app, 160, 30).join("\n").contains("fsync"));
    app.key(ctrl('p'));
    assert!(app.palette.is_none());
    app.key(ctrl('o'));
    assert!(app.palette.is_some());
}

fn question(app: &mut App) {
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED", "projection":{
        "mode":"PLAN", "questions":[{"question_id":"Q-one", "text":"请选择发布方式",
        "choices":[{"choice_id":"first","label":"第一种方式"},
                   {"choice_id":"second","label":"第二种方式"}]}]}}));
}

/// T08S1-R-103 (P1, P2): unmodified printable and editing keys belong to the editor's text; a binding of one in the
/// editor or global scope is refused at load with its REQ-018 path, the map stays the default one and typing is text.
#[test]
fn s1_103_printable_and_editing_keys_are_refused_in_editor_and_global_scope() {
    for (action, scope, binding) in [
        ("anchor.next", "editor", "n"),
        ("mode.cycle", "global", "Space"),
        ("anchor.next", "editor", "7"),
        ("help", "global", "Q"),
        ("anchor.next", "editor", "Backspace"),
        ("help", "global", "Left"),
        ("anchor.next", "editor", "Ctrl+Home"),
        ("help", "editor", "Delete"),
    ] {
        let dir = project(&format!(
            "[ui]\nkeybindings = [{{action='{action}',scope='{scope}',key='{binding}'}}]\n"
        ));
        let mut app = App::open(dir.path());
        let text = screen(&app, 200, 30).join("\n");
        assert!(
            app.configuration_error.is_some(),
            "{action} {scope} {binding} must be refused"
        );
        assert!(text.contains("ui.keybindings"), "{text}");
        assert!(text.contains("config.toml"), "{text}");
        app.attach("R", "RUNNING");
        app.projection(&serde_json::json!({"state":"RUNNING","projection":{"mode":"BUILD"}}));
        let _ = app.take_requests();
        typed(&mut app, "? / f y n a b 7 Q");
        assert_eq!(app.editor_text(), "? / f y n a b 7 Q", "{binding}");
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.editor_text(), "? / f y n a b 7 ", "{binding}");
        assert!(app.take_requests().is_empty(), "{binding}");
    }
}

/// T08S1-R-103: the key dialog refuses the same keys before writing; the file keeps every byte.
#[test]
fn s1_103_dialog_refuses_editor_text_keys_and_keeps_the_file() {
    for line in [
        "anchor.next editor n",
        "mode.cycle global Space",
        "help global Home",
    ] {
        let dir = project("[ui]\nmouse = false\n");
        let path = dir.path().join(hoh_core::config::FILE);
        let original = std::fs::read(&path).unwrap();
        let mut app = App::open(dir.path());
        choose(&mut app, "keybindings.edit");
        typed(&mut app, line);
        app.key(key(KeyCode::Enter));
        let error = app
            .binding_dialog
            .as_ref()
            .and_then(|d| d.error_text().map(str::to_owned));
        assert!(
            error.as_deref().is_some_and(|e| e.contains("disallowed")),
            "{line}: {error:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original, "{line}");
    }
}

/// T08S1-R-104 (P3, P4) and every text-owning layer: a binding never takes text a text owner should receive. The
/// Plan question layer's text goes to the editor; the key-settings and list-search fields keep their text; the 1x1
/// diagnosis forwards text to the editor beneath it.
#[test]
fn s1_104_text_owning_layers_never_resolve_text_keys() {
    let dialog = |key: &str| {
        project(&format!(
            "[ui]\nkeybindings = [{{action='help',scope='dialog',key='{key}'}}]\n"
        ))
    };
    // Plan question: printable and editing keys are the draft's.
    for binding in ["?", "e", "Backspace"] {
        let dir = dialog(binding);
        let mut app = App::open(dir.path());
        assert!(app.configuration_error.is_none(), "{binding}");
        question(&mut app);
        typed(&mut app, "why? see / f y n");
        assert!(
            app.stack.contains(&Layer::Question),
            "{binding}: {:?}",
            app.stack
        );
        assert_eq!(app.editor_text(), "why? see / f y n", "{binding}");
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.editor_text(), "why? see / f y ", "{binding}");
    }
    // Key-settings field.
    let dir = dialog("e");
    let mut app = App::open(dir.path());
    choose(&mut app, "keybindings.edit");
    typed(&mut app, "palette.open global Ctrl+O");
    assert_eq!(
        app.binding_dialog.as_ref().map(|d| d.field().to_owned()),
        Some("palette.open global Ctrl+O".to_owned())
    );
    // List-search field.
    let mut app = App::open(dir.path());
    typed(&mut app, "draft ");
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Char('/')));
    assert_eq!(app.stack.last(), Some(&Layer::ListSearch));
    typed(&mut app, "need e");
    assert_eq!(
        app.list_filter.as_ref().map(|f| f.field().to_owned()),
        Some("need e".to_owned())
    );
    // 1x1 diagnosis over the editor forwards text to it.
    let mut app = App::open(dir.path());
    let _ = screen(&app, 1, 1);
    app.key(ctrl('p'));
    assert_eq!(app.stack.last(), Some(&Layer::Diagnosis));
    typed(&mut app, "e");
    assert_eq!(app.editor_text(), "e");
}

/// T08S1-R-105 (P11): list focus entered from the Team view and from the Focus selector is visible on the overlay.
#[test]
fn s1_105_focus_marker_is_visible_on_the_team_and_focus_overlays() {
    let dir = project("");
    let mut app = App::open(dir.path());
    choose(&mut app, "team");
    let before = screen(&app, 120, 30).join("\n");
    app.key(key(KeyCode::Tab));
    let listed = screen(&app, 120, 30).join("\n");
    assert_ne!(before, listed, "Tab must change what is seen");
    assert!(listed.contains("> 焦点 list"), "{listed}");
    app.key(key(KeyCode::Tab));
    let back = screen(&app, 120, 30).join("\n");
    assert!(back.contains("> 焦点 editor"), "{back}");
    let mut app = App::open(dir.path());
    choose(&mut app, "focus");
    assert_eq!(app.stack.last(), Some(&Layer::Focus));
    app.key(key(KeyCode::Tab));
    let listed = screen(&app, 120, 30).join("\n");
    assert!(listed.contains("> 焦点 list"), "{listed}");
}

/// T08S1-R-106: every hint names the effective binding, not a second key table.
#[test]
fn s1_106_hints_render_from_the_effective_bindings() {
    let dir = project(
        "[ui]\nkeybindings = [{action='mode.cycle',scope='global',key='Ctrl+T'},\
         {action='history.search',scope='editor',key='Ctrl+F'},\
         {action='focus.next',scope='dialog',key='Ctrl+G'}]\n",
    );
    let mut app = App::open(dir.path());
    assert!(
        app.configuration_error.is_none(),
        "{:?}",
        app.configuration_error
    );
    let bar = screen(&app, 200, 30).join("\n");
    assert!(bar.contains("Ctrl+F 搜索"), "{bar}");
    assert!(!bar.contains("Ctrl+R"), "{bar}");
    typed(&mut app, "/help");
    app.key(key(KeyCode::Enter));
    let help = screen(&app, 400, 40).join("\n");
    assert!(help.contains("Ctrl+T 切换模式"), "{help}");
    assert!(help.contains("Ctrl+F 搜索"), "{help}");
    assert!(
        !help.contains("Shift+Tab") && !help.contains("Ctrl+R"),
        "{help}"
    );
    app.key(ctrl('f'));
    let search = screen(&app, 200, 30).join("\n");
    assert!(search.contains("Ctrl+F 更早"), "{search}");
    assert!(!search.contains("Ctrl+R"), "{search}");
    app.key(key(KeyCode::Esc));
    choose(&mut app, "keybindings.edit");
    let dialog = screen(&app, 200, 30).join("\n");
    assert!(dialog.contains("Ctrl+G 移焦"), "{dialog}");
    assert!(!dialog.contains("Tab 移焦"), "{dialog}");
    app.key(key(KeyCode::Esc));
    question(&mut app);
    let asked = screen(&app, 200, 40).join("\n");
    assert!(asked.contains("Ctrl+G 选择答复"), "{asked}");
}

/// T08S1-R-107: keys a layer owns are known to validation: the Settings layer's `r` (restore the default Prompt) and
/// the history search's Ctrl+G (cancel) cannot be shadowed by a binding.
#[test]
fn s1_107_layer_intrinsic_keys_are_refused_by_validation() {
    for (action, scope, binding) in [("help", "dialog", "r"), ("anchor.next", "editor", "Ctrl+G")] {
        let dir = project(&format!(
            "[ui]\nkeybindings = [{{action='{action}',scope='{scope}',key='{binding}'}}]\n"
        ));
        let app = App::open(dir.path());
        assert!(
            app.configuration_error
                .as_ref()
                .is_some_and(|e| e.to_string().contains("disallowed")),
            "{action} {scope} {binding}: {:?}",
            app.configuration_error
        );
    }
}

/// T08S1-R-108 (P12): a paste in list focus returns focus to the editor and inserts there.
#[test]
fn s1_108_paste_in_list_focus_returns_to_the_editor() {
    let dir = project("");
    let mut app = App::open(dir.path());
    typed(&mut app, "draft ");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.stack.last(), Some(&Layer::Body));
    app.paste("pasted");
    assert_eq!(app.editor_text(), "draft pasted");
    assert!(!app.stack.contains(&Layer::Body));
    let shown = screen(&app, 120, 30).join("\n");
    assert!(shown.contains("> 焦点 editor"), "{shown}");
}

/// T08S1-R-111 (P7): with the palette rebound, a small window still reaches "restore default keybindings".
#[test]
fn s1_111_small_window_palette_reaches_restore_defaults() {
    let dir =
        project("[ui]\nkeybindings = [{action='palette.open',scope='global',key='Ctrl+O'}]\n");
    let path = dir.path().join(hoh_core::config::FILE);
    let mut app = App::open(dir.path());
    app.key(ctrl('o'));
    let mut found = false;
    for _ in 0..ACTIONS.len() {
        if screen(&app, 40, 10).join("\n").contains("> 恢复默认键位") {
            found = true;
            break;
        }
        app.key(key(KeyCode::Down));
    }
    assert!(found, "restore default keybindings reachable at 40x10");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "config_version = \"1.0\"\n[ui]\n"
    );
    app.key(ctrl('p'));
    assert!(app.palette.is_some());
}

/// T08S1-R-204 (S0-301 for the statusline callers of the same API): a save whose directory fsync failed is committed;
/// the in-memory statusline follows the saved outcome and the warning is said.
#[test]
fn s1_204_statusline_committed_warning_applies_the_saved_statusline() {
    let dir = project("[ui]\nstatusline = 'standard'\n");
    let mut app = App::open(dir.path());
    assert_eq!(app.statusline, "standard");
    let outcome =
        hoh_core::config::ui_save::update_statusline::<String>(dir.path(), "minimal", None)
            .unwrap();
    let said = app.statusline_saved(Err(
        hoh_core::config::ui_save::UiSaveError::CommittedDirSyncFailed {
            outcome: Box::new(outcome),
            source: std::io::Error::other("injected directory fsync error"),
        },
    ));
    assert!(
        said.as_ref()
            .is_ok_and(|w| w.as_deref().is_some_and(|w| w.contains("fsync"))),
        "{said:?}"
    );
    assert_eq!(app.statusline, "minimal");
}

fn seeded() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("t08s3a-client-")
        .tempdir()
        .unwrap();
    std::fs::create_dir(dir.path().join(".hoh")).unwrap();
    std::fs::write(
        dir.path().join(hoh_core::config::FILE),
        "config_version = \"1.0\"\n# keep me\n[team.developer]\nmodel = \"kept-model\"\n[ui]\nmouse = false\nmode_cycle = ['BUILD', 'PLAN']\n[budget]\nmax_iterations = 7\n",
    )
    .unwrap();
    dir
}

fn kb(action: &str, scope: &str, key: &str) -> hoh_core::config::Keybinding {
    hoh_core::config::Keybinding {
        action: action.into(),
        scope: scope.into(),
        key: key.into(),
    }
}

fn binding_rows(map: &crate::keymap::Keymap) -> Vec<(String, String, String)> {
    map.effective_bindings()
        .iter()
        .map(|binding| {
            (
                binding.action.clone(),
                binding.scope.as_str().to_owned(),
                binding.key.canonical_name(),
            )
        })
        .collect()
}

/// One refused `update_keybindings`. The effective map and the file bytes stay as they were.
fn refuse(
    dir: &std::path::Path,
    app: &App,
    bindings: &[hoh_core::config::Keybinding],
) -> crate::keymap::KeymapError {
    let before_map = app.keymap.clone();
    let before_rows = binding_rows(&app.keymap);
    let path = dir.join(hoh_core::config::FILE);
    let before_bytes = std::fs::read(&path).unwrap();
    let err = match hoh_core::config::ui_save::update_keybindings(dir, bindings, |bindings| {
        app.keymap.validate_overrides(bindings).map(|_| ())
    }) {
        Err(hoh_core::config::ui_save::UiSaveError::InvalidKeymap(err)) => err,
        other => panic!("expected InvalidKeymap, got {other:?}"),
    };
    assert_eq!(app.keymap, before_map);
    assert_eq!(binding_rows(&app.keymap), before_rows);
    assert_eq!(std::fs::read(&path).unwrap(), before_bytes);
    err
}

fn save_ok(dir: &std::path::Path, app: &App, bindings: &[hoh_core::config::Keybinding]) {
    hoh_core::config::ui_save::update_keybindings(dir, bindings, |bindings| {
        app.keymap.validate_overrides(bindings).map(|_| ())
    })
    .unwrap_or_else(|err| panic!("legal save refused: {err}"));
    let reloaded = App::open(dir);
    assert!(
        reloaded.configuration_error.is_none(),
        "{:?}",
        reloaded.configuration_error
    );
    let expected = super::super::actions::keymap(bindings).expect("legal table");
    assert_eq!(binding_rows(&reloaded.keymap), binding_rows(&expected));
    let text = std::fs::read_to_string(dir.join(hoh_core::config::FILE)).unwrap();
    assert!(text.contains("# keep me"), "{text}");
    assert!(text.contains("kept-model"), "{text}");
    assert!(text.contains("max_iterations = 7"), "{text}");
}

#[test]
fn test_016_02_same_scope_same_key_is_refused_and_the_save_is_wholly_rejected() {
    let dir = seeded();
    let app = App::open(dir.path());
    let err = refuse(
        dir.path(),
        &app,
        &[kb("list.search", "list", "c"), kb("help", "list", "c")],
    );
    let details = err.details_json();
    assert_eq!(details["a"]["action"], "list.search");
    assert_eq!(details["a"]["scope"], "list");
    assert_eq!(details["a"]["key"], "c");
    assert_eq!(details["b"]["action"], "help");
    assert_eq!(details["b"]["scope"], "list");
    assert_eq!(details["b"]["key"], "c");
}

#[test]
fn test_016_02_global_overlapping_editor_is_refused_and_the_save_is_wholly_rejected() {
    let dir = seeded();
    let app = App::open(dir.path());
    let err = refuse(
        dir.path(),
        &app,
        &[kb("history.search", "editor", "Ctrl+P")],
    );
    let details = err.details_json();
    assert_eq!(details["a"]["action"], "palette.open");
    assert_eq!(details["a"]["scope"], "global");
    assert_eq!(details["a"]["key"], "Ctrl+P");
    assert_eq!(details["b"]["action"], "history.search");
    assert_eq!(details["b"]["scope"], "editor");
    assert_eq!(details["b"]["key"], "Ctrl+P");
}

#[test]
fn test_016_02_unknown_key_action_and_scope_are_refused_with_exact_details() {
    let dir = seeded();
    let app = App::open(dir.path());
    let unknown_key = refuse(dir.path(), &app, &[kb("help", "list", "F99")]).details_json();
    assert_eq!(unknown_key["kind"], "unknown_key");
    assert_eq!(unknown_key["action"], "help");
    assert_eq!(unknown_key["scope"], "list");
    assert_eq!(unknown_key["key"], "F99");
    assert!(
        unknown_key["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("unknown key \"F99\"")),
        "{unknown_key}"
    );
    let unknown_action =
        refuse(dir.path(), &app, &[kb("not.an.action", "list", "c")]).details_json();
    assert_eq!(unknown_action["kind"], "unknown_action");
    assert_eq!(unknown_action["action"], "not.an.action");
    assert_eq!(unknown_action["scope"], "list");
    assert_eq!(unknown_action["key"], "c");
    let unknown_scope = refuse(dir.path(), &app, &[kb("help", "sidebar", "c")]).details_json();
    assert_eq!(unknown_scope["kind"], "unknown_scope");
    assert_eq!(unknown_scope["action"], "help");
    assert_eq!(unknown_scope["scope"], "sidebar");
    assert_eq!(unknown_scope["key"], "c");
}

#[test]
fn test_016_02_reserved_keys_are_refused_in_every_scope() {
    let dir = seeded();
    let app = App::open(dir.path());
    for key in ["Ctrl+C", "Esc", "Enter", "Ctrl+J"] {
        for scope in ["global", "editor", "list", "dialog"] {
            let details = refuse(dir.path(), &app, &[kb("help", scope, key)]).details_json();
            assert_eq!(details["kind"], "reserved_key", "{key} {scope}: {details}");
            assert_eq!(details["action"], "help", "{details}");
            assert_eq!(details["scope"], scope, "{details}");
            assert_eq!(details["key"], key, "{details}");
        }
    }
}

#[test]
fn test_016_02_editor_and_list_may_share_a_key_and_ctrl_o_rebind_is_allowed() {
    let shared = seeded();
    let app = App::open(shared.path());
    save_ok(
        shared.path(),
        &app,
        &[
            kb("list.search", "list", "Ctrl+K"),
            kb("history.search", "editor", "Ctrl+K"),
        ],
    );
    let rebound = seeded();
    let app = App::open(rebound.path());
    save_ok(
        rebound.path(),
        &app,
        &[kb("palette.open", "global", "Ctrl+O")],
    );
}

#[test]
fn test_016_02_a_map_with_no_palette_entry_is_refused() {
    let dir = seeded();
    let app = App::open(dir.path());
    let details = refuse(dir.path(), &app, &[kb("palette.open", "list", "Ctrl+O")]).details_json();
    assert_eq!(details["kind"], "missing_palette_global_key");
    assert_eq!(details["action"], "palette.open");
    assert_eq!(details["scope"], "global");
    assert!(details.get("key").is_none(), "{details}");
}

#[test]
fn test_016_02_every_default_action_is_reachable_from_the_palette() {
    let dir = seeded();
    let mut failures = Vec::new();
    for (index, action) in ACTIONS.iter().copied().enumerate() {
        let mut app = App::open(dir.path());
        // A1: each palette action is observed where it has an effect. AnchorNext
        // pins and advances only on an attached run that already has a resolved
        // block. Skipping the action leaves the anchor unpinned at offset 0.
        if matches!(action, Action::AnchorNext) {
            app.attach("R-anchor", "RUNNING");
            assert!(
                app.event(&serde_json::json!({
                    "seq": 4,
                    "project_id": "proj-anchor",
                    "kind": "public.activity",
                    "payload": {"block_id": "attempt-1/public/activity/turn"}
                })),
                "the block event was not folded"
            );
            assert!(
                !app.anchor_pinned && app.anchor_offset == 0,
                "the fixture must not pin before AnchorNext"
            );
        }
        let label = action.spec().label;
        app.key(ctrl('p'));
        for _ in 0..index {
            app.key(key(KeyCode::Down));
        }
        let shown = screen(&app, 120, 40).join("\n");
        let marker = format!("> {label} ");
        if !shown.contains(&marker) {
            failures.push(format!("{label}: palette row missing:\n{shown}"));
            continue;
        }
        let before_mode = app.mode().to_owned();
        app.key(key(KeyCode::Enter));
        let requests = app.take_requests();
        if !requests.is_empty() {
            failures.push(format!("{label}: queued {requests:?}"));
        }
        let ran = match action {
            Action::Timeline => app.timeline_active(),
            Action::Workspace => app.view == View::Workspace && !app.split,
            Action::Team => app.stack.contains(&Layer::Team),
            Action::Focus | Action::FocusSession => app.stack.contains(&Layer::Focus),
            Action::Split => app.split,
            Action::Status => app.status_page,
            Action::TeamSummary => app.team_collapsed,
            Action::BaselineDetail => app.stack.contains(&Layer::Baseline),
            Action::TaskDrawer => drawer_refused(&app, DrawerKind::Task),
            Action::IssueDrawer => drawer_refused(&app, DrawerKind::Issue),
            Action::EvidenceDrawer => drawer_refused(&app, DrawerKind::Evidence),
            Action::StatuslineCycle => app.statusline == "custom",
            Action::PaletteOpen => app.palette.is_some(),
            Action::KeybindingsEdit => {
                app.binding_dialog.is_some()
                    && screen(&app, 120, 40).join("\n").contains("键位设置")
            }
            Action::KeybindingsReset => screen(&app, 120, 40).join("\n").contains("键位已保存"),
            Action::ModeCycle => app.mode() != before_mode,
            Action::HistorySearch => app.search.is_some(),
            Action::AnchorNext => {
                app.anchor_pinned
                    && app.anchor_offset == 1
                    && app.anchor_identity.as_deref() == Some("attempt-1/public/activity/turn")
                    && screen(&app, 120, 40)
                        .join("\n")
                        .contains("锚 attempt-1/public/activity/turn/1")
            }
            Action::ListSearch => {
                app.stack.contains(&Layer::ListSearch)
                    && screen(&app, 120, 40).join("\n").contains("列表搜索")
            }
            Action::Help => !app.exchanges.is_empty(),
            Action::FocusNext => app.stack.contains(&Layer::Body),
        };
        if !ran {
            failures.push(format!(
                "{label}: Enter did not run it:\n{}",
                screen(&app, 120, 40).join("\n")
            ));
        }
        if !matches!(action, Action::PaletteOpen) && app.palette.is_some() {
            failures.push(format!("{label}: palette stayed open"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

fn drawer_refused(app: &App, kind: DrawerKind) -> bool {
    app.pending_drawer_read.is_none()
        && app.drawer.as_ref().is_some_and(|drawer| {
            drawer.read.kind == kind
                && drawer.page.as_ref().is_some_and(|page| {
                    page.as_ref()
                        .is_err_and(|error| error.contains("没有附着的 Run"))
                })
        })
}
