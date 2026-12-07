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
    assert!(!screen(&app, 120, 30).join("\n").contains("焦点 list"));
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
    app.anchor_identity = Some("project/event-7".into());
    app.anchor_pinned = true;
    app.anchor_offset = 7;
    typed(&mut app, "? / f y n");
    app.key(key(KeyCode::Tab));
    app.key(ctrl('f'));
    let shown = screen(&app, 120, 30).join("\n");
    assert!(shown.contains("列表搜索"), "{shown}");
    typed(&mut app, "还没有");
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "? / f y n");
    assert_eq!(app.anchor_identity.as_deref(), Some("project/event-7"));
    assert_eq!(app.anchor_offset, 7);
    assert!(app.anchor_pinned);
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
