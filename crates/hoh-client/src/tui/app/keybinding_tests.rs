//! AC-016-03 through the real App dispatcher, with isolated project configuration.
use super::*;
use crate::tui::style_tests::evidence::{self, assert, assert_eq, assert_ne, claim_eq, wrong_if};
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
fn test_016_01_restore_leaves_c_unbound_in_the_effective_list_map() {
    let dir = project("[ui]\nkeybindings = [{action='list.copy',scope='list',key='c'}]\n");
    let mut app = App::open(dir.path());
    app.key(key(KeyCode::Tab));
    let c = key(KeyCode::Char('c'));
    assert_eq!(app.active_scope(), crate::keymap::Scope::List);
    assert_eq!(app.bound_action(c), Some(Action::BlockCopy));
    choose(&mut app, "keybindings.reset");
    assert_eq!(app.active_scope(), crate::keymap::Scope::List);
    assert_eq!(app.bound_action(c), None);
    assert_eq!(
        app.bound_action(key(KeyCode::Char('y'))),
        Some(Action::BlockCopy)
    );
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

/// Whether a request for an exclusive flock on `file`'s inode waits (`/proc/locks`, a `->` row).
fn a_writer_waits_for(file: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let inode = format!(":{}", file.metadata().unwrap().ino());
    let locks = std::fs::read_to_string("/proc/locks").unwrap();
    locks.lines().any(|row| {
        let fields: Vec<_> = row.split_whitespace().collect();
        fields.get(1) == Some(&"->")
            && fields.get(2) == Some(&"FLOCK")
            && fields.iter().any(|field| field.ends_with(&inode))
    })
}

/// T07AU-R-101: the save behind the user's Enter in the key dialog (or behind the reset action) takes the writers'
/// lock. Another writer holds it, sees the App wait without touching the file, writes and lets go: the App refuses.
fn saved_against_a_writer_with_the_lock(act: impl FnOnce(&mut App) + Send) {
    use rustix::fs::{FlockOperation, flock};
    let dir = project("[ui]\nkeybindings = [{action='list.search',scope='list',key='Ctrl+F'}]\n");
    let path = dir.path().join(hoh_core::config::FILE);
    let before = std::fs::read(&path).unwrap();
    let external = "config_version = '1.0'\n# the other writer\n[ui]\nmouse = true\n";
    let mut app = App::open(dir.path());
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.path().join(".hoh/config.toml.lock"))
        .unwrap();
    flock(&lock, FlockOperation::LockExclusive).unwrap();
    std::thread::scope(|scope| {
        let saving = scope.spawn(|| act(&mut app));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !a_writer_waits_for(&lock) && !saving.is_finished() {
            assert!(
                std::time::Instant::now() < end,
                "the save neither waits nor ends"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let waited = !saving.is_finished();
        let meanwhile = std::fs::read(&path).unwrap();
        std::fs::write(&path, external).unwrap();
        flock(&lock, FlockOperation::Unlock).unwrap();
        saving.join().unwrap();
        assert!(
            waited,
            "the save did not wait for the writer that holds the lock"
        );
        assert_eq!(
            meanwhile, before,
            "the file changed under the other writer's lock"
        );
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
    let shown = screen(&app, 120, 30).join("\n");
    assert!(shown.contains("concurrently"), "{shown}");
    assert_eq!(bound_key(&app, "palette.open"), "Ctrl+P");
    assert_eq!(bound_key(&app, "list.search"), "Ctrl+F");
}

#[test]
fn test_016_03_the_key_dialogs_enter_saves_under_the_writers_lock() {
    saved_against_a_writer_with_the_lock(|app| {
        choose(app, "keybindings.edit");
        typed(app, "palette.open global Ctrl+O");
        app.key(key(KeyCode::Enter));
    });
}

#[test]
fn test_016_03_the_reset_action_saves_under_the_writers_lock() {
    saved_against_a_writer_with_the_lock(|app| choose(app, "keybindings.reset"));
}

/// T07AU-R-101: the same save replaces the file by a rename: who opened it before still reads every old byte, and the
/// name shows a new file with the whole new text; no temporary file stays.
#[test]
fn test_016_03_the_key_dialogs_enter_replaces_the_file_in_one_step() {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    let dir = project("# keep me\n[ui]\nmouse = false\n");
    let path = dir.path().join(hoh_core::config::FILE);
    let before = std::fs::read(&path).unwrap();
    let mut reader = std::fs::File::open(&path).unwrap();
    let mut app = App::open(dir.path());
    choose(&mut app, "keybindings.edit");
    typed(&mut app, "palette.open global Ctrl+O");
    app.key(key(KeyCode::Enter));
    assert_eq!(bound_key(&app, "palette.open"), "Ctrl+O");
    let mut old = Vec::new();
    reader.read_to_end(&mut old).unwrap();
    assert_eq!(old, before, "a reader of the old file saw the save");
    let now = std::fs::metadata(&path).unwrap();
    assert_ne!(now.ino(), reader.metadata().unwrap().ino());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# keep me") && text.contains("Ctrl+O"),
        "{text}"
    );
    let mut names: Vec<_> = std::fs::read_dir(dir.path().join(".hoh"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("config") || name.starts_with(".config"))
        .collect();
    names.sort();
    assert_eq!(names, ["config.toml", "config.toml.lock"]);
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
    let config = "config_version = \"1.0\"\n# keep me\n[team.developer]\nmodel = \"kept-model\"\n[ui]\nmouse = false\nmode_cycle = ['BUILD', 'PLAN']\n[budget]\nmax_iterations = 7\n";
    evidence::input(format!("the project's configuration {config:?}"));
    std::fs::write(dir.path().join(hoh_core::config::FILE), config).unwrap();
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

/// One effective binding and what `resolve()` returns for it (AC-016-02).
#[derive(Debug, PartialEq, Eq)]
struct ResolvedBinding {
    action: String,
    scope: String,
    key: String,
    resolved: Option<String>,
}

/// `resolve()` of every effective binding, one row per registry action (AC-016-02).
fn action_resolutions(map: &crate::keymap::Keymap) -> Vec<ResolvedBinding> {
    let mut rows = Vec::new();
    for action in ACTIONS {
        let id = action.spec().id;
        for binding in map.effective_bindings() {
            if binding.action == id {
                rows.push(ResolvedBinding {
                    action: id.to_owned(),
                    scope: binding.scope.as_str().to_owned(),
                    key: binding.key.canonical_name(),
                    resolved: map.resolve(binding.scope, binding.key).map(str::to_owned),
                });
            }
        }
    }
    rows
}

/// One refused save through the key dialog (`finish_key_save`), starting from a non-default
/// `list.search` override. `binding_rows` and `resolve()` for every action stay as they were.
fn refuse(
    dir: &std::path::Path,
    app: &mut App,
    bindings: &[hoh_core::config::Keybinding],
) -> crate::keymap::KeymapError {
    app.keymap
        .apply_overrides(&[kb("list.search", "list", "Ctrl+F")])
        .expect("list.search list Ctrl+F is a legal non-default override");
    if app.binding_dialog.is_none() {
        choose(app, "keybindings.edit");
    }
    assert!(
        app.binding_dialog.is_some(),
        "the refusal goes through the open key dialog"
    );
    let before_map = app.keymap.clone();
    let before_rows = binding_rows(&app.keymap);
    let before_resolved = action_resolutions(&app.keymap);
    for row in &before_resolved {
        assert_eq!(
            row.resolved.as_deref(),
            Some(row.action.as_str()),
            "{} {} {} did not resolve to itself before the refusal",
            row.action,
            row.scope,
            row.key
        );
    }
    let ctrl_f = crate::keys::KeySpec::parse("Ctrl+F").expect("Ctrl+F");
    assert_eq!(
        app.keymap.resolve(crate::keymap::Scope::List, ctrl_f),
        Some("list.search"),
        "the non-default override must be live before the refusal"
    );
    let path = dir.join(hoh_core::config::FILE);
    let before_bytes = std::fs::read(&path).unwrap();
    evidence::action(format!("save refused in the key dialog: {bindings:?}"));
    evidence::file("project-config.toml", before_bytes.clone());
    let check = |bindings: &[_]| bindings::accepts(&app.keymap, bindings);
    let err = match hoh_core::config::ui_save::update_keybindings(dir, bindings, check) {
        Err(hoh_core::config::ui_save::UiSaveError::InvalidKeymap(err)) => err,
        other => panic!("expected InvalidKeymap, got {other:?}"),
    };
    app.finish_key_save(Err(hoh_core::config::ui_save::UiSaveError::InvalidKeymap(
        err.clone(),
    )));
    assert_eq!(app.keymap, before_map, "a refused save changed the keymap");
    assert_eq!(binding_rows(&app.keymap), before_rows);
    assert_eq!(
        action_resolutions(&app.keymap),
        before_resolved,
        "resolve() changed after a refused save"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before_bytes);
    assert!(
        app.binding_dialog.is_some(),
        "a refused save closed the key dialog"
    );
    let said = screen(app, 120, 40);
    evidence::screen("dialog", &said.join("\n"), serde_json::Value::Null);
    let details = format!("{err}: {}", err.details_json());
    evidence::action(format!("the refusal: {details}"));
    err
}

fn save_ok(dir: &std::path::Path, app: &App, bindings: &[hoh_core::config::Keybinding]) {
    hoh_core::config::ui_save::update_keybindings(dir, bindings, |bindings| {
        app.keymap.validate_overrides(bindings).map(|_| ())
    })
    .unwrap_or_else(|err| panic!("legal save refused: {err}"));
    evidence::action(format!("saved: {bindings:?}"));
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
    evidence::file("project-config.toml", text);
}

#[test]
fn test_016_02_same_scope_same_key_is_refused_and_the_save_is_wholly_rejected() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "same_scope_same_key_is_refused_and_the_save_is_wholly_rejected",
        "fixture",
    );
    let dir = seeded();
    let mut app = App::open(dir.path());
    let err = refuse(
        dir.path(),
        &mut app,
        &[kb("list.search", "list", "c"), kb("help", "list", "c")],
    );
    let details = err.details_json();
    assert_eq!(details["a"]["action"], "list.search");
    assert_eq!(details["a"]["scope"], "list");
    assert_eq!(details["a"]["key"], "c");
    assert_eq!(details["b"]["action"], "help");
    assert_eq!(details["b"]["scope"], "list");
    assert_eq!(details["b"]["key"], "c");
    case.done().unwrap();
}

#[test]
fn test_016_02_global_overlapping_editor_is_refused_and_the_save_is_wholly_rejected() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "global_overlapping_editor_is_refused_and_the_save_is_wholly_rejected",
        "fixture",
    );
    let dir = seeded();
    let mut app = App::open(dir.path());
    let err = refuse(
        dir.path(),
        &mut app,
        &[kb("history.search", "editor", "Ctrl+P")],
    );
    let details = err.details_json();
    assert_eq!(details["a"]["action"], "palette.open");
    assert_eq!(details["a"]["scope"], "global");
    assert_eq!(details["a"]["key"], "Ctrl+P");
    assert_eq!(details["b"]["action"], "history.search");
    assert_eq!(details["b"]["scope"], "editor");
    assert_eq!(details["b"]["key"], "Ctrl+P");
    case.done().unwrap();
}

#[test]
fn test_016_02_unknown_key_action_and_scope_are_refused_with_exact_details() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "unknown_key_action_and_scope_are_refused_with_exact_details",
        "fixture",
    );
    let dir = seeded();
    let mut app = App::open(dir.path());
    let unknown_key = refuse(dir.path(), &mut app, &[kb("help", "list", "F99")]).details_json();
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
        refuse(dir.path(), &mut app, &[kb("not.an.action", "list", "c")]).details_json();
    assert_eq!(unknown_action["kind"], "unknown_action");
    assert_eq!(unknown_action["action"], "not.an.action");
    assert_eq!(unknown_action["scope"], "list");
    assert_eq!(unknown_action["key"], "c");
    let unknown_scope = refuse(dir.path(), &mut app, &[kb("help", "sidebar", "c")]).details_json();
    assert_eq!(unknown_scope["kind"], "unknown_scope");
    assert_eq!(unknown_scope["action"], "help");
    assert_eq!(unknown_scope["scope"], "sidebar");
    assert_eq!(unknown_scope["key"], "c");
    case.done().unwrap();
}

#[test]
fn test_016_02_reserved_keys_are_refused_in_every_scope() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "reserved_keys_are_refused_in_every_scope",
        "fixture",
    );
    let dir = seeded();
    let mut app = App::open(dir.path());
    for key in ["Ctrl+C", "Esc", "Enter", "Ctrl+J"] {
        for scope in ["global", "editor", "list", "dialog"] {
            let details = refuse(dir.path(), &mut app, &[kb("help", scope, key)]).details_json();
            assert_eq!(details["kind"], "reserved_key", "{key} {scope}: {details}");
            assert_eq!(details["action"], "help", "{details}");
            assert_eq!(details["scope"], scope, "{details}");
            assert_eq!(details["key"], key, "{details}");
        }
    }
    case.done().unwrap();
}

#[test]
fn test_016_02_editor_and_list_may_share_a_key_and_ctrl_o_rebind_is_allowed() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "editor_and_list_may_share_a_key_and_ctrl_o_rebind_is_allowed",
        "fixture",
    );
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
    case.done().unwrap();
}

#[test]
fn t08au_r006_load_names_the_override_that_moved_the_palette() {
    for scope in ["editor", "list", "dialog"] {
        let dir = project(&format!(
            "[ui]\nkeybindings = [{{action='help',scope='list',key='c'}},\n\
             {{action='palette.open',scope='{scope}',key='Ctrl+O'}}]\n"
        ));
        let Err(error) = crate::tui::actions::load(dir.path()) else {
            panic!("loaded a map without a global palette key");
        };
        assert_eq!(error.key.as_deref(), Some("ui.keybindings[1].key"));
        assert!(
            error
                .message
                .contains(&format!("(palette.open, {scope}, Ctrl+O)"))
        );
    }
}

#[test]
fn test_016_02_a_map_with_no_palette_entry_is_refused() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "a_map_with_no_palette_entry_is_refused",
        "fixture",
    );
    // T08AU-R-006: the override that took the palette's key away is the one to name, with its action, scope and key.
    for (scope, moved) in [
        ("list", "Ctrl+O"),
        ("editor", "Ctrl+Y"),
        ("dialog", "Ctrl+Y"),
    ] {
        let dir = seeded();
        let mut app = App::open(dir.path());
        let taken = [kb("help", "list", "c"), kb("palette.open", scope, moved)];
        let refusal = refuse(dir.path(), &mut app, &taken);
        let details = refusal.details_json();
        assert_eq!(details["kind"], "missing_palette_global_key", "{details}");
        assert_eq!(details["action"], "palette.open");
        assert_eq!(details["scope"], scope);
        assert_eq!(details["key"], moved);
        assert_eq!(details["missing"]["action"], "palette.open");
        assert_eq!(details["missing"]["scope"], "global");
        let said = refusal.to_string();
        let named = format!("(palette.open, {scope}, {moved})");
        assert!(said.contains(&named), "{said}");
        // What the user reads in the key dialog, from the keys typed there.
        app.key(key(KeyCode::Esc));
        choose(&mut app, "keybindings.edit");
        assert!(!screen(&app, 180, 40).join("\n").contains(&named));
        typed(&mut app, &format!("palette.open {scope} {moved}"));
        app.key(key(KeyCode::Enter));
        let shown = screen(&app, 180, 40).join("\n");
        assert!(shown.contains(&named), "{shown}");
    }
    // Nothing took it: the list has no entry for the palette at all, so there is no override and no key to name.
    let unbound = [kb("help", "list", "c")];
    let known = ["help", "palette.open"];
    let error =
        crate::keymap::Keymap::validate_complete(known, "palette.open", &unbound).unwrap_err();
    let refusal = error.with_overrides(&unbound);
    let details = refusal.details_json();
    assert_eq!(details["kind"], "missing_palette_global_key");
    assert_eq!(details["action"], "palette.open");
    assert_eq!(details["scope"], "global");
    assert_eq!(
        details.get("key"),
        Some(&serde_json::Value::Null),
        "{details}"
    );
    case.done().unwrap();
}

/// DC-T08S3A-EFFECT E1. Registry order. `(id, precondition, observable name)`.
const PALETTE_EFFECTS: &[(&str, &str, &str)] = &[
    (
        "workspace",
        "team view, split, team and focus layers",
        "view split layers focus_at",
    ),
    ("team", "default workspace", "view and team layer"),
    ("focus", "team view", "view team layer focus layer focus_at"),
    ("split", "split off", "split"),
    ("status", "status page closed", "status page and layer"),
    ("team.summary", "team summary expanded", "team_collapsed"),
    ("baseline.detail", "baseline layer absent", "baseline layer"),
    ("drawer.task", "no drawer", "drawer kind"),
    ("drawer.issue", "no drawer", "drawer kind"),
    ("drawer.evidence", "no drawer", "drawer kind"),
    (
        "focus.session",
        "workspace, no focus target",
        "view focus_at focus layer",
    ),
    ("statusline.cycle", "statusline standard", "statusline"),
    (
        "palette.open",
        "palette highlighting its own row",
        "palette reopened at row 0",
    ),
    ("keybindings.edit", "key dialog closed", "binding dialog"),
    (
        "keybindings.reset",
        "list.search bound to Ctrl+F",
        "list.search key",
    ),
    ("mode.cycle", "unattached mode AUTO", "mode"),
    ("history.search", "not on the timeline", "search"),
    (
        "anchor.next",
        "attached run with an unpinned block",
        "anchor pin offset identity",
    ),
    (
        "list.search",
        "list search closed",
        "list search layer and filter",
    ),
    ("help", "no exchange", "exchange count"),
    (
        "focus.next",
        "no body focus",
        "body layer and focus_visible",
    ),
    (
        "list.expand",
        "a message block selected, folded, body not loaded",
        "block expanded, action layers, body loaded",
    ),
    (
        "list.fold",
        "the selected message block expanded and loaded",
        "block expanded, action layers, body loaded",
    ),
    (
        "list.fullscreen",
        "a message block selected, not fullscreen",
        "fullscreen block and action layers",
    ),
    (
        "list.copy",
        "a message block selected, no copy record",
        "copy records",
    ),
    (
        "list.next",
        "the selected block's search for X at its first match",
        "current match offset",
    ),
    (
        "list.prev",
        "the selected block's search for X at its second match",
        "current match offset",
    ),
    (
        "list.retry",
        "the selected task block folded, its resolution failed",
        "the block's rows, expanded, layers, fullscreen, copy records, and load state",
    ),
    (
        "resume",
        "a run attached, a run not ended listed, draft 甲, no selector",
        "run selector and draft",
    ),
    (
        "connection.reconnect",
        "connection stale (403)",
        "reconnect_pending",
    ),
    (
        "timeline",
        "focus view, split on",
        "timeline view split focus layer body",
    ),
];

fn bound_key(app: &App, action: &str) -> String {
    app.keymap
        .effective_bindings()
        .iter()
        .find(|binding| binding.action == action)
        .map(|binding| binding.key.canonical_name())
        .unwrap_or_default()
}

fn drawer_observable(app: &App) -> String {
    match app.drawer.as_ref() {
        None => "closed".to_owned(),
        Some(drawer) => format!(
            "{:?} unattached={}",
            drawer.read.kind,
            drawer.page.as_ref().is_some_and(|page| page.is_err())
        ),
    }
}

/// The S5a block rows' fixture (rebase 2 onto T08 S3a): one message block with three `X` and one task block.
const PALETTE_BLOCK: &str = "blk-palette";
const PALETTE_BODY: &str = "X 第一 X 第二 X";
const PALETTE_TASK: &str = "entity:task:T-palette";
const PALETTE_ROOM: super::blocks::Room = super::blocks::Room {
    width: 80,
    rows: 12,
};

/// An attached run whose Workspace shows the message block `PALETTE_BLOCK`, selected: folded, body not loaded, no
/// search, no copy. Its text is cached at the event, so opening it loads it in the call (no page, no job).
fn palette_block(app: &mut App) {
    app.attach("R-blocks", "RUNNING");
    assert!(
        app.event(&serde_json::json!({
            "seq": 1,
            "project_id": "proj-blocks",
            "run_id": "R-blocks",
            "kind": "public.message",
            "payload": {"block_id": PALETTE_BLOCK, "speaker": "assistant", "role": "developer",
                "attempt_id": "A1", "stream": "text", "first_offset": 0, "text": PALETTE_BODY,
                "complete": true}
        })),
        "the message event was not folded"
    );
    app.blocks.select(PALETTE_BLOCK);
    assert!(
        app.blocks.anchored().as_deref() == Some(PALETTE_BLOCK)
            && !app.blocks.is_expanded(PALETTE_BLOCK)
            && app.blocks.loaded_body(PALETTE_BLOCK).is_none(),
        "the fixture must select the folded, unloaded block"
    );
}

/// The byte offsets of `X` in `PALETTE_BODY`: three, so `list.next` and `list.prev` go to different matches.
fn palette_matches() -> Vec<usize> {
    PALETTE_BODY.match_indices('X').map(|(at, _)| at).collect()
}

fn match_offset(app: &App) -> Option<usize> {
    app.blocks
        .search()
        .and_then(|search| search.current_match())
        .map(|found| found.byte_offset)
}

fn retry_load_word(app: &App) -> &'static str {
    #[cfg(debug_assertions)]
    {
        app.blocks.load_word()
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = app;
        "release"
    }
}

fn retry_load_is(app: &App, want: &str) -> bool {
    #[cfg(debug_assertions)]
    {
        app.blocks.load_word() == want
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (app, want);
        true
    }
}

/// What an action leaves for the event loop besides host requests: the content blocks' jobs by kind and block, and a
/// reconnect. Taken once.
fn loop_work(app: &mut App) -> Vec<String> {
    let mut work: Vec<String> = app
        .take_block_jobs()
        .iter()
        .map(|job| match job {
            super::blocks::Job::Resolve { tag, .. } => format!("resolve {}", tag.block_id),
            super::blocks::Job::Copy { tag, .. } => format!("copy {}", tag.block_id),
        })
        .collect();
    if app.take_pending_reconnect() {
        work.push("reconnect".to_owned());
    }
    work
}

/// Exactly the loop work each action leaves from its precondition (kind and count): a copy job, a resolution job or a
/// reconnect for the three S5a rows that queue one; nothing for every other row.
fn expected_work(action: Action) -> Vec<String> {
    match action {
        Action::BlockCopy => vec![format!("copy {PALETTE_BLOCK}")],
        Action::BlockRetry => vec![format!("resolve {PALETTE_TASK}")],
        Action::Reconnect => vec!["reconnect".to_owned()],
        Action::Workspace
        | Action::Team
        | Action::Focus
        | Action::Split
        | Action::Status
        | Action::TeamSummary
        | Action::BaselineDetail
        | Action::TaskDrawer
        | Action::IssueDrawer
        | Action::EvidenceDrawer
        | Action::FocusSession
        | Action::StatuslineCycle
        | Action::PaletteOpen
        | Action::KeybindingsEdit
        | Action::KeybindingsReset
        | Action::ModeCycle
        | Action::HistorySearch
        | Action::AnchorNext
        | Action::ListSearch
        | Action::Help
        | Action::FocusNext
        | Action::BlockExpand
        | Action::BlockFold
        | Action::BlockFullscreen
        | Action::BlockNext
        | Action::BlockPrev
        | Action::Resume
        | Action::Timeline => Vec::new(),
    }
}

/// State in which `action` changes something the palette preamble does not (E1).
fn prepare_effect(app: &mut App, action: Action) {
    match action {
        Action::Workspace => {
            app.view = View::Team;
            app.split = true;
            app.focus_at = Some(0);
            app.push_layer(Layer::Team);
            app.push_layer(Layer::Focus);
        }
        Action::Focus => {
            app.view = View::Team;
            app.push_layer(Layer::Team);
        }
        Action::Timeline => {
            app.view = View::Focus;
            app.split = true;
            app.focus_at = Some(0);
            app.push_layer(Layer::Focus);
        }
        Action::KeybindingsReset => {
            app.keymap
                .apply_overrides(&[kb("list.search", "list", "Ctrl+F")])
                .expect("list.search list Ctrl+F is a legal non-default override");
        }
        Action::AnchorNext => {
            // Pins and advances only on an attached run that already has a resolved
            // block. Skipping the action leaves the anchor unpinned at offset 0.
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
        Action::BlockExpand | Action::BlockFullscreen | Action::BlockCopy => palette_block(app),
        Action::BlockFold => {
            palette_block(app);
            app.blocks.open();
            assert!(
                app.blocks.is_expanded(PALETTE_BLOCK)
                    && app.blocks.loaded_body(PALETTE_BLOCK) == Some(PALETTE_BODY),
                "the fixture must expand and load the block before list.fold"
            );
        }
        Action::BlockNext | Action::BlockPrev => {
            palette_block(app);
            app.blocks.open();
            app.blocks.search_for("X");
            let at = if action == Action::BlockPrev {
                app.blocks.next_match(true);
                1
            } else {
                0
            };
            assert_eq!(
                match_offset(app),
                Some(palette_matches()[at]),
                "the fixture's search must stand at match {at}"
            );
        }
        Action::BlockRetry => {
            // A task block is resolved by a job; after failing and folding it shows a 读取失败 marker that
            // list.retry clears without expanding, opening fullscreen, or starting a copy.
            app.attach("R-blocks", "RUNNING");
            assert!(
                app.event(&serde_json::json!({
                    "seq": 2,
                    "project_id": "proj-blocks",
                    "run_id": "R-blocks",
                    "kind": "task.moved",
                    "payload": {"task_id": "T-palette", "from": "READY", "to": "RUNNING"}
                })),
                "the task event was not folded"
            );
            app.blocks.select(PALETTE_TASK);
            app.blocks.open();
            let jobs = app.take_block_jobs();
            assert_eq!(
                jobs.len(),
                1,
                "opening the task block resolves it: {jobs:?}"
            );
            app.block_job_done(jobs[0].resolved(Err(crate::block_cache::ReaderError {
                kind: crate::block_cache::ReaderErrorKind::Transport,
                detail: "palette fixture: the task read failed".to_owned(),
            })));
            assert!(
                app.blocks
                    .rows(PALETTE_TASK, PALETTE_ROOM)
                    .iter()
                    .any(|row| row.contains("status error")),
                "the fixture must leave the task block's error view"
            );
            app.blocks.fold();
            assert!(
                !app.blocks.is_expanded(PALETTE_TASK)
                    && app.blocks.layers().is_empty()
                    && app.blocks.fullscreen().is_none()
                    && app.blocks.copy_records() == 0
                    && app
                        .blocks
                        .rows(PALETTE_TASK, PALETTE_ROOM)
                        .iter()
                        .any(|row| row.contains("读取失败"))
                    && retry_load_is(app, "failed"),
                "the fixture must fold the failed task block with its 读取失败 marker"
            );
        }
        Action::Resume => {
            // CTO ruling G2: the row opens `/resume`'s selector over the runs not ended, the draft untouched.
            app.attach("R-resume-a", "RUNNING");
            app.list(&[
                resume_listed("R-resume-a", "RUNNING", "2026-11-01T00:00:00Z"),
                resume_listed("R-resume-b", "INCOMPLETE", "2026-11-02T00:00:00Z"),
            ]);
            typed(app, "甲");
            assert!(
                app.picker.is_none() && app.editor_text() == "甲",
                "the fixture must hold the draft with no selector open"
            );
        }
        Action::Reconnect => {
            app.set_connection(Some("403"));
            assert!(
                !app.reconnect_pending,
                "the fixture must not ask for a reconnect"
            );
        }
        Action::Team
        | Action::Split
        | Action::Status
        | Action::TeamSummary
        | Action::BaselineDetail
        | Action::TaskDrawer
        | Action::IssueDrawer
        | Action::EvidenceDrawer
        | Action::FocusSession
        | Action::StatuslineCycle
        | Action::PaletteOpen
        | Action::KeybindingsEdit
        | Action::ModeCycle
        | Action::HistorySearch
        | Action::ListSearch
        | Action::Help
        | Action::FocusNext => {}
    }
}

/// The named observable. A skipped action arm leaves this string unchanged.
fn effect_observable(app: &App, action: Action) -> String {
    match action {
        Action::Workspace => format!(
            "view={:?} split={} team={} focus_layer={} focus_at={:?}",
            app.view,
            app.split,
            app.stack.contains(&Layer::Team),
            app.stack.contains(&Layer::Focus),
            app.focus_at
        ),
        Action::Team => format!(
            "view={:?} team={}",
            app.view,
            app.stack.contains(&Layer::Team)
        ),
        Action::Focus => format!(
            "view={:?} team={} focus_layer={} focus_at={:?}",
            app.view,
            app.stack.contains(&Layer::Team),
            app.stack.contains(&Layer::Focus),
            app.focus_at
        ),
        Action::Split => format!("split={}", app.split),
        Action::Status => format!(
            "status_page={} status_layer={}",
            app.status_page,
            app.stack.contains(&Layer::Status)
        ),
        Action::TeamSummary => format!("team_collapsed={}", app.team_collapsed),
        Action::BaselineDetail => format!("baseline={}", app.stack.contains(&Layer::Baseline)),
        Action::TaskDrawer | Action::IssueDrawer | Action::EvidenceDrawer => drawer_observable(app),
        Action::FocusSession => format!(
            "view={:?} focus_at={:?} focus_layer={}",
            app.view,
            app.focus_at,
            app.stack.contains(&Layer::Focus)
        ),
        Action::StatuslineCycle => format!("statusline={}", app.statusline),
        // Highlighted at its own row before Enter. Only the action reopens the palette at 0;
        // the preamble clears it, so a skipped arm stays false.
        Action::PaletteOpen => format!(
            "reopened_at_0={}",
            app.palette == Some(0) && app.stack.contains(&Layer::Palette)
        ),
        Action::KeybindingsEdit => format!("binding_dialog={}", app.binding_dialog.is_some()),
        Action::KeybindingsReset => format!("list.search={}", bound_key(app, "list.search")),
        Action::ModeCycle => format!("mode={}", app.mode()),
        Action::HistorySearch => format!("search={}", app.search.is_some()),
        Action::AnchorNext => format!(
            "pinned={} offset={} identity={:?}",
            app.anchor_pinned, app.anchor_offset, app.anchor_identity
        ),
        Action::ListSearch => format!(
            "list_search={} filter={}",
            app.stack.contains(&Layer::ListSearch),
            app.list_filter.is_some()
        ),
        Action::Help => format!("exchanges={}", app.exchanges.len()),
        Action::FocusNext => format!(
            "body={} focus_visible={}",
            app.stack.contains(&Layer::Body),
            app.focus_visible
        ),
        Action::BlockExpand | Action::BlockFold => format!(
            "expanded={} layers={:?} body_loaded={}",
            app.blocks.is_expanded(PALETTE_BLOCK),
            app.blocks.layers(),
            app.blocks.loaded_body(PALETTE_BLOCK).is_some()
        ),
        Action::BlockFullscreen => format!(
            "fullscreen={:?} layers={:?}",
            app.blocks.fullscreen(),
            app.blocks.layers()
        ),
        Action::BlockCopy => format!("copy_records={}", app.blocks.copy_records()),
        Action::BlockNext | Action::BlockPrev => format!("match={:?}", match_offset(app)),
        Action::BlockRetry => format!(
            "rows={:?} expanded={} layers={:?} fullscreen={:?} copy_records={} load={}",
            app.blocks.rows(PALETTE_TASK, PALETTE_ROOM),
            app.blocks.is_expanded(PALETTE_TASK),
            app.blocks.layers(),
            app.blocks.fullscreen(),
            app.blocks.copy_records(),
            retry_load_word(app)
        ),
        Action::Resume => format!(
            "picker={} layer={} draft={:?}",
            app.picker.is_some(),
            app.stack.contains(&Layer::RunPicker),
            app.editor_text()
        ),
        Action::Reconnect => format!("reconnect_pending={}", app.reconnect_pending),
        Action::Timeline => format!(
            "timeline={} view={:?} split={} focus_layer={} body={}",
            app.timeline_active(),
            app.view,
            app.split,
            app.stack.contains(&Layer::Focus),
            app.stack.contains(&Layer::Body)
        ),
    }
}

#[test]
fn test_016_02_every_default_action_is_reachable_from_the_palette() {
    let case = evidence::case(
        "TEST-016-02",
        "app",
        "every_default_action_is_reachable_from_the_palette",
        "fixture",
    );
    assert_eq!(
        PALETTE_EFFECTS.iter().map(|row| row.0).collect::<Vec<_>>(),
        ACTIONS
            .iter()
            .map(|action| action.spec().id)
            .collect::<Vec<_>>(),
        "E1 table must list every default action in registry order"
    );
    let dir = seeded();
    let mut failures = Vec::new();
    for ((index, action), row) in ACTIONS.iter().copied().enumerate().zip(PALETTE_EFFECTS) {
        let (id, precondition, observable_name) = *row;
        let mut app = App::open(dir.path());
        prepare_effect(&mut app, action);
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
        let preamble = loop_work(&mut app);
        wrong_if!(
            failures,
            !preamble.is_empty(),
            format!("{label}: loop work before Enter {preamble:?}")
        );
        let before = effect_observable(&app, action);
        let before_mode = app.mode().to_owned();
        app.key(key(KeyCode::Enter));
        let requests = app.take_requests();
        wrong_if!(
            failures,
            !requests.is_empty(),
            format!("{label}: queued {requests:?}")
        );
        let after = effect_observable(&app, action);
        evidence::action(format!(
            "{id}: Ctrl+P, Down {index} times, Enter, from [{precondition}]"
        ));
        evidence::screen("palette", &shown, serde_json::Value::Null);
        let now = screen(&app, 120, 40).join("\n");
        evidence::screen("after", &now, serde_json::Value::Null);
        evidence::compared(
            observable_name,
            &after,
            &evidence::Not(&before),
            before != after,
        );
        wrong_if!(
            failures,
            before == after,
            format!(
                "{id} ({label}) precondition [{precondition}] observable {observable_name} unchanged: {before}"
            )
        );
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
            Action::BlockExpand => {
                app.blocks.is_expanded(PALETTE_BLOCK)
                    && app.blocks.layers() == [crate::block_action::ActionLayer::Expand]
                    && app.blocks.loaded_body(PALETTE_BLOCK) == Some(PALETTE_BODY)
            }
            Action::BlockFold => {
                !app.blocks.is_expanded(PALETTE_BLOCK)
                    && app.blocks.layers().is_empty()
                    && app.blocks.anchored().as_deref() == Some(PALETTE_BLOCK)
            }
            Action::BlockFullscreen => app.blocks.fullscreen() == Some(PALETTE_BLOCK),
            Action::BlockCopy => app.blocks.copy_records() == 1,
            Action::BlockNext => match_offset(&app) == Some(palette_matches()[1]),
            Action::BlockPrev => match_offset(&app) == Some(palette_matches()[0]),
            Action::BlockRetry => {
                let rows = app.blocks.rows(PALETTE_TASK, PALETTE_ROOM);
                // `Blocks::retry` retries the failed resolution without expanding, entering fullscreen, or
                // copying; while folded, clearing the failure marker empties `rows` and moves `load_word` to
                // `"resolving"`, while `expected_work` checks that `["resolve entity:task:T-palette"]` was queued.
                rows.is_empty()
                    && !rows.iter().any(|row| row.contains("读取失败"))
                    && !rows.iter().any(|row| row.contains("status error"))
                    && !app.blocks.is_expanded(PALETTE_TASK)
                    && app.blocks.layers().is_empty()
                    && app.blocks.fullscreen().is_none()
                    && app.blocks.copy_records() == 0
                    && retry_load_is(&app, "resolving")
            }
            Action::Resume => {
                app.stack.contains(&Layer::RunPicker)
                    && app.editor_text() == "甲"
                    && app.picker.as_ref().is_some_and(|picker| {
                        !picker.leaves && picker.runs.iter().any(|run| run.run_id == "R-resume-b")
                    })
                    && screen(&app, 120, 40).join("\n").contains("选择 Run")
            }
            Action::Reconnect => app.reconnect_pending,
        };
        wrong_if!(
            failures,
            !ran,
            format!(
                "{label}: Enter did not run it:\n{}",
                screen(&app, 120, 40).join("\n")
            )
        );
        let work = loop_work(&mut app);
        let want = expected_work(action);
        claim_eq!(
            failures,
            work,
            want,
            format!("{label}: loop work {work:?}, want exactly {want:?}")
        );
        wrong_if!(
            failures,
            !matches!(action, Action::PaletteOpen) && app.palette.is_some(),
            format!("{label}: palette stayed open")
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
    case.done().unwrap();
}

/// A run as list_runs gives it (docs/adr/ADR-031.md decision 13).
fn resume_listed(run_id: &str, state: &str, created_at: &str) -> serde_json::Value {
    serde_json::json!({
        "run_id": run_id, "state": state, "label": state, "mode": "AUTO", "revision": 1,
        "resume_state": null, "blocked_reason": null, "created_at": created_at, "goal": null,
    })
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
