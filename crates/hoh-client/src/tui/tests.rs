//! The TUI shell's editor, history, keys and screen (ADR-014), without a terminal.

use super::app::{App, Exit, Fact, Outcome, Request, State, mode_of};
use super::editor::Editor;
use super::history::History;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

pub(super) fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
}

/// The screen as text, one string per row.
pub(super) fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    let buffer = terminal.backend().buffer();
    // Each head owns the measured number of columns.
    (0..height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += observed_span(&buffer[(x, y)]);
            }
            row
        })
        .collect()
}

fn app_in(dir: &std::path::Path) -> App {
    App::new("demo".to_owned(), History::load(dir)).with_global_root(None)
}

fn open_app(dir: &std::path::Path) -> App {
    App::open(dir).with_global_root(None)
}

#[test]
fn test_047_02_settings_fixture_ignores_process_global_on_open_and_restore() {
    const CHILD: &str = "HOH_M3LC_SETTINGS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::Builder::new()
            .prefix("m3lc-100-settings-home-")
            .tempdir()
            .unwrap();
        let global = dir.path().join(".config/hoh/prompts");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(global.join("developer.md"), "USER_GLOBAL_LEAK\n").unwrap();
        for xdg in [false, true] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "tui::tests::test_047_02_settings_fixture_ignores_process_global_on_open_and_restore", "--nocapture"])
                .env(CHILD, "1").env("HOME", dir.path()).env_remove("XDG_CONFIG_HOME");
            if xdg {
                child.env("XDG_CONFIG_HOME", dir.path().join(".config"));
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "XDG={xdg}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(stdout.contains("1 passed"), "child ran no test: {stdout}");
        }
        return;
    }
    let dir = tempfile::Builder::new()
        .prefix("m3lc-100-settings-project-")
        .tempdir()
        .unwrap();
    for project_override in [false, true] {
        let path = dir.path().join(".hoh/prompts/developer.md");
        if project_override {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "PROJECT_OVERRIDE\n").unwrap();
        }
        let mut app = open_app(dir.path());
        typed(&mut app, "/settings developer");
        app.key(key(KeyCode::Enter));
        let shown = screen(&app, 110, 30).join("\n");
        assert!(shown.contains("设置：developer"), "{shown}");
        assert!(
            !shown.contains("+++ global"),
            "open read the process global: {shown}"
        );
        app.key(key(KeyCode::Char('r')));
        let shown = screen(&app, 110, 30).join("\n");
        assert!(
            !shown.contains("+++ global"),
            "restore read the process global: {shown}"
        );
        assert!(!path.exists());
    }
}

fn role_app(dir: &std::path::Path, active: serde_json::Value) -> App {
    let mut app = app_in(dir);
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state":"RUNNING", "revision":7,
        "projection":{"mode":"AUTO", "active_roles":active, "team":[
            {"role":"cto","agent":"claude","model":"model-c","role_epoch":1},
            {"role":"developer","agent":"claude","model":"model-d","role_epoch":2}
        ]}
    }));
    app
}

/// The event loop supplies a fresh projection before resolving; these tests supply role_app's snapshot.
fn resolve_targets(app: &mut App) -> Vec<Request> {
    for (exchange_id, request) in app.take_bound_requests() {
        let Request::ResolveTarget {
            name,
            text,
            draft,
            role_only,
        } = request
        else {
            panic!("not a target resolution: {request:?}");
        };
        app.target(&exchange_id, &name, &text, &draft, role_only);
    }
    app.take_requests()
}

#[test]
fn test_017_04_agent_alias_uses_the_current_task_role() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!(["developer"]));
    typed(&mut app, "@claude 先写测试");
    app.key(key(KeyCode::Enter));
    let requests = resolve_targets(&mut app);
    let shown = screen(&app, 110, 24).join("\n");
    assert!(shown.contains("→ developer"), "{shown}");
    assert_eq!(
        requests,
        vec![Request::InputTo {
            role: "developer".into(),
            text: "先写测试".into()
        }]
    );
}

#[test]
fn test_017_04_ambiguous_alias_requires_a_choice_and_escape_preserves_the_draft() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!(["cto", "developer"]));
    typed(&mut app, "@claude 先写测试");
    app.key(key(KeyCode::Enter));
    assert!(
        resolve_targets(&mut app).is_empty(),
        "ambiguous input was submitted"
    );
    let shown = screen(&app, 110, 24).join("\n");
    assert!(
        shown.contains("选择目标职位") && shown.contains("developer"),
        "{shown}"
    );
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "@claude 先写测试");
    assert!(app.take_requests().is_empty());
}

#[test]
fn test_017_04_explicit_roles_win_and_unknown_or_empty_targets_submit_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!(["cto"]));
    typed(&mut app, "@developer /compact");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        resolve_targets(&mut app),
        vec![Request::InputTo {
            role: "developer".into(),
            text: "/compact".into()
        }]
    );
    for text in [
        "@absent hello",
        "@claude",
        "@ hello",
        "/agent claude /compact",
    ] {
        typed(&mut app, text);
        app.key(key(KeyCode::Enter));
        assert!(resolve_targets(&mut app).is_empty(), "{text}");
    }
    let mut unattached = app_in(dir.path());
    typed(&mut unattached, "@developer hello");
    unattached.key(key(KeyCode::Enter));
    assert!(resolve_targets(&mut unattached).is_empty());
}

#[test]
fn test_017_04_target_resolution_observes_the_fresh_projection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!(["developer"]));
    typed(&mut app, "@claude current task");
    app.key(key(KeyCode::Enter));
    // The runtime's GET observes that developer ended and cto started before Enter is performed.
    app.projection(
        &serde_json::json!({"projection":{"mode":"AUTO","active_roles":["cto"],"team":[
            {"role":"cto","agent":"claude"},{"role":"developer","agent":"claude"}
        ]}}),
    );
    assert_eq!(
        resolve_targets(&mut app),
        vec![Request::InputTo {
            role: "cto".into(),
            text: "current task".into()
        }]
    );
}

#[test]
fn test_007_03_slash_opens_a_filterable_command_picker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "/");
    let shown = screen(&app, 110, 24).join("\n");
    for command in [
        "/plan", "/build", "/auto", "/team", "/model", "/status", "/resume", "/help",
    ] {
        assert!(shown.contains(command), "missing {command}: {shown}");
    }
    typed(&mut app, "st");
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert!(app.take_requests().is_empty());
    let shown = screen(&app, 110, 24).join("\n");
    assert!(shown.contains("状态 RUNNING"), "{shown}");
}

#[test]
fn test_007_03_team_and_model_show_current_values_without_editing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    for command in ["/team", "/model"] {
        typed(&mut app, command);
        app.key(key(KeyCode::Enter));
        let shown = screen(&app, 110, 24).join("\n");
        assert!(
            shown.contains("developer") && shown.contains("model-d"),
            "{shown}"
        );
        assert!(shown.contains("编辑属后续任务"), "{shown}");
        assert!(app.take_requests().is_empty());
    }
}

#[test]
fn the_editor_moves_by_grapheme_and_measures_display_width() {
    let mut e = Editor::default();
    e.insert("a中e\u{301}b");
    assert_eq!(e.text(), "a中e\u{301}b");
    assert_eq!(e.cursor_column(), 5, "a=1, 中=2, e+combining=1, b=1");
    e.left();
    e.left();
    assert_eq!(
        e.cursor_column(),
        3,
        "the combining mark moves with its letter"
    );
    e.backspace();
    assert_eq!(e.text(), "ae\u{301}b");
    e.home();
    assert_eq!(e.cursor_column(), 0);
    e.delete();
    assert_eq!(e.text(), "e\u{301}b");
    e.end();
    e.insert("x");
    assert_eq!(e.text(), "e\u{301}bx");
    assert_eq!(e.take(), "e\u{301}bx");
    assert!(e.is_empty());
    assert_eq!(e.cursor_column(), 0);
}

#[test]
fn pasted_line_breaks_are_normalised_to_lf_in_the_multiline_editor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.paste("one\r\ntwo\nthree\rfour");
    assert_eq!(app.editor_text(), "one\ntwo\nthree\nfour");
}

#[test]
fn history_lives_in_the_project_and_survives_bad_lines() {
    let dir = tempfile::tempdir().expect("tempdir");
    let empty = History::load(dir.path());
    assert!(empty.entries().is_empty());
    assert!(empty.notice().is_none());
    assert!(!dir.path().join(".hoh").exists(), "loading creates nothing");
    let mut h = History::load(dir.path());
    h.append("hello").expect("append");
    h.append("说 \"hi\"\n").expect("append");
    let file = dir.path().join(".hoh/input-history.jsonl");
    // The `.hoh/` it made is kept out of git (docs/adr/ADR-027.md decision 3).
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".hoh/.gitignore")).expect("read"),
        hoh_core::state_dir::IGNORE_ALL
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "{\"text\":\"hello\"}\n{\"text\":\"说 \\\"hi\\\"\\n\"}\n"
    );
    let mut bytes = std::fs::read(&file).expect("read");
    bytes.extend_from_slice(b"not json\n{\"other\":1}\n\xff\n{\"text\":\"last\"}\n");
    std::fs::write(&file, bytes).expect("write");
    let again = History::load(dir.path());
    assert_eq!(again.entries(), ["hello", "说 \"hi\"\n", "last"]);
    assert!(
        again.notice().is_some_and(|n| n.contains('3')),
        "three lines skipped: {:?}",
        again.notice()
    );
}

#[test]
fn an_unreadable_history_is_reported_and_the_shell_still_opens() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/input-history.jsonl"))
        .expect("a directory in its place");
    let h = History::load(dir.path());
    assert!(h.entries().is_empty());
    assert!(h.notice().is_some());
    let app = App::new("demo".to_owned(), h).with_global_root(None);
    assert!(
        screen(&app, 100, 30)
            .iter()
            .any(|row| row.contains("输入历史"))
    );
}

#[test]
fn a_history_mode_warning_is_visible_and_does_not_prevent_input() {
    use std::os::unix::fs::PermissionsExt as _;
    assert!(
        !rustix::process::geteuid().is_root(),
        "file modes require a non-root test user"
    );
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join(".hoh");
    std::fs::create_dir(&dir).expect("state dir");
    std::fs::write(dir.join(".gitignore"), "*\n").expect("ignore");
    std::fs::write(dir.join("input-history.jsonl"), "not json\n").expect("history");
    let mut app = app_in(root.path());
    // Write/search are allowed, but the no-follow read descriptor for mode tightening is refused. Real I/O,
    // no chmod privilege or global fault switch: appending to the existing history file can still succeed.
    struct Restore(std::path::PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }
    let restore = Restore(dir.clone());
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o333)).expect("mode");
    typed(&mut app, "first");
    app.key(key(KeyCode::Enter));
    // The first Enter is still in flight. Draining it is the library stand-in for its result,
    // so the next Enter is a separate user action (ADR-041 S4 decision 35).
    assert!(!app.take_requests().is_empty());
    typed(&mut app, "second");
    app.key(key(KeyCode::Enter));
    // History is written on acceptance (M4T02S4-202); draining is that stand-in here too.
    assert!(!app.take_requests().is_empty());
    drop(restore);
    assert_eq!(History::load(root.path()).entries(), ["first", "second"]);
    let rows = screen(&app, 180, 30).join("\n");
    assert!(rows.contains("权限未能收紧"), "{rows}");
    assert!(
        rows.contains("无法解析"),
        "the earlier history notice remains: {rows}"
    );
    assert!(!rows.contains("输入历史未能保存"), "{rows}");
}

#[test]
fn enter_records_the_input_and_asks_to_start_a_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert!(
        !dir.path().join(".hoh").exists(),
        "an empty Enter records nothing"
    );
    assert_eq!(app.take_requests(), [], "and asks for nothing");
    typed(&mut app, "hi");
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    // A new-run goal stays in the editor until the host accepts it (ADR-041 S4 decision 35).
    // Before acceptance nothing is recorded or drawn as the user's (M4T02S4-202).
    assert_eq!(app.editor_text(), "hi");
    assert!(History::load(dir.path()).entries().is_empty());
    let rows = screen(&app, 100, 30);
    assert!(!rows.iter().any(|r| r.contains("你：hi")), "{rows:#?}");
    assert!(rows.iter().any(|r| r.contains("提交中")), "{rows:#?}");
    // Unattached, the text is the goal of a new run (docs/adr/ADR-031.md decision 13).
    assert_eq!(
        app.take_requests(),
        [Request::Start {
            goal: "hi".to_owned(),
            mode: "AUTO".to_owned()
        }]
    );
    // Accepted (the library stand-in for the 202): recorded and drawn once.
    assert_eq!(app.editor_text(), "");
    assert_eq!(History::load(dir.path()).entries(), ["hi"]);
    let rows = screen(&app, 100, 30);
    assert!(rows.iter().any(|r| r.contains("你：hi")), "{rows:#?}");
    assert!(!rows.iter().any(|r| r.contains("提交中")), "{rows:#?}");
}

#[test]
fn up_and_down_browse_the_history_and_restore_the_draft() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut h = History::load(dir.path());
    h.append("first").expect("append");
    h.append("second").expect("append");
    let mut app = App::new("demo".to_owned(), h).with_global_root(None);
    typed(&mut app, "draft");
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor_text(), "second");
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor_text(), "first");
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor_text(), "first", "the oldest stays");
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor_text(), "second");
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor_text(), "draft");
}

#[test]
fn ctrl_r_fills_the_editor_and_neither_enter_nor_esc_sends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut h = History::load(dir.path());
    for line in ["hello", "other", "help me"] {
        h.append(line).expect("append");
    }
    let mut app = App::new("demo".to_owned(), h).with_global_root(None);
    typed(&mut app, "draft");
    app.key(ctrl('r'));
    typed(&mut app, "hel");
    assert_eq!(app.editor_text(), "help me", "the newest match first");
    app.key(ctrl('r'));
    assert_eq!(app.editor_text(), "hello", "Ctrl+R again: an older one");
    app.key(ctrl('r'));
    assert_eq!(app.editor_text(), "hello", "no older match: it stays");
    assert!(screen(&app, 100, 30).iter().any(|r| r.contains("反向搜索")));
    app.key(key(KeyCode::Enter));
    assert_eq!(app.editor_text(), "hello", "Enter ends the search");
    assert_eq!(
        History::load(dir.path()).entries().len(),
        3,
        "and sends nothing"
    );
    assert_eq!(
        app.take_requests(),
        [],
        "Enter that ends the search sends nothing"
    );
    assert!(!screen(&app, 100, 30).iter().any(|r| r.contains("你：")));
    // Esc gives back the draft from before the search.
    app.key(ctrl('c'));
    typed(&mut app, "mine");
    app.key(ctrl('r'));
    typed(&mut app, "oth");
    assert_eq!(app.editor_text(), "other");
    app.key(key(KeyCode::Backspace));
    assert_eq!(app.editor_text(), "other", "a shorter query still matches");
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor_text(), "mine");
}

#[test]
fn ctrl_c_clears_first_and_then_offers_to_detach() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    typed(&mut app, "x");
    assert_eq!(app.key(ctrl('c')), None);
    assert_eq!(app.editor_text(), "");
    assert!(!screen(&app, 100, 30).iter().any(|r| r.contains("脱离")));
    assert_eq!(app.key(ctrl('c')), None);
    let rows = screen(&app, 100, 30);
    assert!(rows.iter().any(|r| r.contains("脱离")), "{rows:#?}");
    assert!(
        !rows
            .iter()
            .any(|r| r.contains("暂停") || r.contains("取消任务")),
        "no run to pause or cancel"
    );
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(!screen(&app, 100, 30).iter().any(|r| r.contains("脱离")));
    app.key(ctrl('c'));
    assert_eq!(app.key(key(KeyCode::Enter)), Some(Exit::Detach));
}

#[test]
fn the_workspace_shows_the_project_the_mode_and_a_connected_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = app_in(dir.path());
    let rows = screen(&app, 100, 30);
    let top = &rows[0];
    for part in ["demo", "AUTO", "run 无", "baseline 无", "host 已连接"] {
        assert!(top.contains(part), "{part:?} in {top:?}");
    }
    // Below 80×12 the shell is the compact one (AC-011-04).
    let rows = screen(&app, 40, 8);
    assert!(rows.iter().any(|r| r.contains("窗口过小")), "{rows:?}");
    assert!(
        rows.iter().any(|r| r.contains("输入 / Ctrl+C退出")),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|r| r.contains("host 已连接")), "{rows:?}");
}

/// A line wider than the editor shows its end, with the cursor right after it (whole graphemes dropped in front).
#[test]
fn a_long_input_keeps_its_end_and_the_cursor_on_screen() {
    for (long, tail) in [
        (format!("{}END", "a".repeat(100)), "END"),
        (format!("{}尾", "中".repeat(30)), "尾"),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app_in(dir.path());
        app.paste(&long);
        let mut terminal = Terminal::new(TestBackend::new(40, 10)).expect("terminal");
        terminal.draw(|f| app.draw(f)).expect("draw");
        let cursor = terminal.get_cursor_position().expect("cursor");
        let rows = screen(&app, 40, 10);
        let row = rows[usize::from(cursor.y)].trim_end().to_owned();
        assert!(row.ends_with(tail), "{row:?}");
        assert_eq!(
            usize::from(cursor.x),
            expected_width(&row),
            "the cursor right after the text: {row:?}"
        );
        assert!(cursor.x < 40);
    }
}

/// An insert that joins the graphemes around the cursor (a zero-width joiner between two emoji, M1T08R-03) leaves
/// the cursor on a boundary of the whole text, so moving, deleting and drawing in a narrow editor stay safe.
#[test]
fn an_edit_that_joins_graphemes_keeps_the_cursor_on_a_boundary() {
    let mut e = Editor::default();
    e.insert("👩👩");
    e.left();
    e.insert("\u{200d}");
    assert_eq!(e.text(), "👩\u{200d}👩");
    assert_eq!(
        e.cursor_column(),
        // No U+1F469 U+200D U+1F469 entry on any of the four paths.
        "<U+1F469 U+200D U+1F469>".len(),
        "the cursor is after the joined grapheme"
    );
    for width in 0..8 {
        let (shown, column) = e.view(width);
        assert!(column <= expected_width(&shown));
    }
    e.backspace();
    assert_eq!(e.text(), "", "one grapheme, one backspace");
    // A delete that lets a combining mark join the letter before it: a zero-width space (a control) kept them apart.
    e.insert("e\u{200b}\u{301}");
    e.home();
    e.right();
    e.delete();
    assert_eq!(e.text(), "e\u{301}");
    assert_eq!(e.cursor_column(), 1);
    let (shown, _) = e.view(1);
    assert!(shown.is_empty() || shown == "e\u{301}");
    e.left();
    assert_eq!(e.cursor_column(), 0);
}

/// A history whose last line has no line break (a crash mid-write, an edit by hand) does not swallow the next entry
/// (M1T08R-02).
#[test]
fn an_entry_after_an_unterminated_last_line_stays_its_own_line() {
    for (tail, before) in [
        ("{\"text\":\"a\"}", vec!["a"]),
        ("{\"text\":\"trunc", vec![]),
        ("garbage", vec![]),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join(".hoh/input-history.jsonl");
        std::fs::create_dir_all(file.parent().expect("dir")).expect("dir");
        std::fs::write(&file, tail).expect("write");
        let mut h = History::load(dir.path());
        h.append("b").expect("append");
        let mut want: Vec<&str> = before.clone();
        want.push("b");
        assert_eq!(History::load(dir.path()).entries(), want, "after {tail:?}");
    }
}

/// Restoring undoes the screen, then raw mode even if the screen failed; a raw mode that fails stays marked, its
/// error is returned, and the next call tries it again (M1T08R-01).
#[test]
fn a_restore_step_that_fails_is_reported_and_retried() {
    use super::terminal::undo;
    use std::sync::atomic::{AtomicBool, Ordering};
    let raw = AtomicBool::new(true);
    let order = std::cell::RefCell::new(Vec::new());
    let failed = undo(
        || {
            order.borrow_mut().push("screen");
            Err(std::io::Error::other("screen EIO"))
        },
        &raw,
        || {
            order.borrow_mut().push("raw");
            Err(std::io::Error::other("raw EIO"))
        },
    );
    assert_eq!(
        failed.map_err(|e| e.to_string()),
        Err("screen EIO".to_owned()),
        "the first error"
    );
    assert_eq!(
        *order.borrow(),
        ["screen", "raw"],
        "raw mode is tried although the screen failed"
    );
    assert!(raw.load(Ordering::SeqCst), "still to undo");
    assert!(undo(|| Ok(()), &raw, || Ok(())).is_ok());
    assert!(!raw.load(Ordering::SeqCst));
    assert!(
        undo(
            || Ok(()),
            &raw,
            || panic!("raw mode is not given back twice")
        )
        .is_ok()
    );
}

/// A writer that takes at most `limit` bytes per write and fails once at each byte count in `fail_at`.
struct Flaky {
    out: Vec<u8>,
    limit: usize,
    fail_at: Vec<usize>,
    interrupt_at: Vec<usize>,
}

impl Flaky {
    fn new(limit: usize) -> Flaky {
        Flaky {
            out: Vec::new(),
            limit,
            fail_at: Vec::new(),
            interrupt_at: Vec::new(),
        }
    }
}

impl std::io::Write for Flaky {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.interrupt_at.first() == Some(&self.out.len()) {
            self.interrupt_at.remove(0);
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        if self.fail_at.first() == Some(&self.out.len()) {
            self.fail_at.remove(0);
            return Err(std::io::Error::other("EIO"));
        }
        let n = bytes.len().min(self.limit);
        self.out.extend_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The control sequences a VT-style parser carries out from `bytes` (test oracle): ESC starts a sequence, aborting
/// one under way; CAN aborts; a CSI ends at its final byte (0x40..=0x7e); other bytes in the ground state are text.
/// It models only what the shell sends, CSI sequences and the ground state; OSC and DCS, where terminals differ on
/// CAN, are not modelled and the shell sends none (M1T08R-11).
fn carried_out(bytes: &[u8]) -> Vec<String> {
    enum State {
        Ground,
        Escape,
        Csi(Vec<u8>),
    }
    let mut state = State::Ground;
    let mut done = Vec::new();
    for &b in bytes {
        state = match (state, b) {
            (_, 0x1b) => State::Escape,
            (_, 0x18) => State::Ground,
            (State::Escape, b'[') => State::Csi(Vec::new()),
            (State::Escape, _) | (State::Ground, _) => State::Ground,
            (State::Csi(mut p), b) if (0x40..=0x7e).contains(&b) => {
                p.push(b);
                done.push(String::from_utf8_lossy(&p).into_owned());
                State::Ground
            }
            (State::Csi(mut p), b) => {
                p.push(b);
                State::Csi(p)
            }
        };
    }
    done
}

/// True when a VT-style parse of `bytes` is back in the ground state (no CSI left open).
fn ends_in_ground(bytes: &[u8]) -> bool {
    enum State {
        Ground,
        Escape,
        Csi,
    }
    let mut state = State::Ground;
    for &b in bytes {
        state = match (state, b) {
            (_, 0x1b) => State::Escape,
            (_, 0x18) => State::Ground,
            (State::Escape, b'[') => State::Csi,
            (State::Escape, _) | (State::Ground, _) => State::Ground,
            (State::Csi, b) if (0x40..=0x7e).contains(&b) => State::Ground,
            (State::Csi, _) => State::Csi,
        };
    }
    matches!(state, State::Ground)
}

/// Each restore sequence takes effect exactly once, whatever fails in between: one that went out is never sent again
/// (a second "leave the alternate screen" puts the saved cursor back over what was printed since; M1T08R-07); one cut
/// short is sent again from its start after a CAN, which ends what the terminal was still parsing, so a diagnostic
/// printed in between (after `settle`) neither breaks it nor is swallowed by it (M1T08R-08).
#[test]
fn restore_sequences_take_effect_once_whatever_fails_in_between() {
    use super::terminal::{Steps, close, open, settle_on};
    for (fail_at, label) in [(27, "inside the leave"), (32, "at the start of the cursor")] {
        let steps = Steps::new();
        let mut out = Flaky::new(3);
        open(&mut out, &steps).expect("entered");
        // close: paste off 16..24, leave 24..32, cursor 32..38 in writes of 3 bytes (24, 27, 30, 32, 35, 38).
        out.fail_at = vec![fail_at];
        out.interrupt_at = vec![19];
        assert!(
            close(&mut out, &steps).is_err(),
            "{label}: the first try fails"
        );
        settle_on(&mut out, &steps);
        out.out.extend_from_slice("hoh：终端未能恢复".as_bytes());
        close(&mut out, &steps).expect("the retry finishes");
        assert!(
            out.fail_at.is_empty() && out.interrupt_at.is_empty(),
            "{label}: every fault was hit"
        );
        assert_eq!(
            carried_out(&out.out),
            ["?1049h", "?2004h", "?2004l", "?1049l", "?25h"],
            "{label}: {:?}",
            String::from_utf8_lossy(&out.out)
        );
        // Nothing is left: a further restore sends nothing.
        let before = out.out.len();
        close(&mut out, &steps).expect("nothing to send");
        assert_eq!(out.out.len(), before, "{label}");
    }
}

/// An undo is sent only once what it undoes is out (M1T08R-09): an entry that sent nothing leaves nothing to undo,
/// one cut short is ended with a CAN, and a leave never goes to a terminal that never entered the alternate screen.
#[test]
fn only_what_was_entered_is_undone() {
    use super::terminal::{Steps, close, open};
    // Nothing out: nothing to undo.
    let steps = Steps::new();
    let mut out = Flaky::new(64);
    out.fail_at = vec![0];
    assert!(open(&mut out, &steps).is_err());
    close(&mut out, &steps).expect("closed");
    assert_eq!(out.out, b"", "nothing at all is sent");
    // The alternate screen cut short: ended with a CAN, no leave.
    let steps = Steps::new();
    let mut out = Flaky::new(3);
    out.fail_at = vec![3];
    assert!(open(&mut out, &steps).is_err());
    close(&mut out, &steps).expect("closed");
    assert_eq!(out.out, b"\x1b[?\x18");
    assert!(carried_out(&out.out).is_empty());
    // The screen entered, bracketed paste cut short: the paste sequence ended, the screen left, no paste-off.
    let steps = Steps::new();
    let mut out = Flaky::new(3);
    out.fail_at = vec![11];
    assert!(open(&mut out, &steps).is_err());
    close(&mut out, &steps).expect("closed");
    assert_eq!(
        carried_out(&out.out),
        ["?1049h", "?1049l", "?25h"],
        "{:?}",
        String::from_utf8_lossy(&out.out)
    );
}

/// The start reset never leaves the screen, and mouse pairing enables 1000/1002/1006 only after `1049h`, each once,
/// with one matching off on the way out. A second close sends nothing (AC-015-04).
#[test]
fn start_reset_and_mouse_pairing_do_not_leave_the_screen_early() {
    use super::terminal::{Steps, close, open_with, reset_private_modes};
    let steps = Steps::new();
    let mut out = Vec::new();
    reset_private_modes(&mut out, &steps).expect("reset");
    open_with(&mut out, &steps, true).expect("entered");
    close(&mut out, &steps).expect("left");
    let text = String::from_utf8(out.clone()).expect("utf8");
    let enter = text.find("\u{1b}[?1049h").expect("1049h");
    assert!(
        !text[..enter].contains("\u{1b}[?1049") && !text[..enter].contains("\u{1b}[?1047"),
        "screen switch before entry: {text:?}"
    );
    assert_eq!(
        &text[..enter],
        "\u{1b}[?1000l\u{1b}[?1002l\u{1b}[?1003l\u{1b}[?1006l\u{1b}[?2004l\u{1b}[?25h",
        "the bytes before 1049h are the six reset sequences and nothing else (CSI 4 l would not match)"
    );
    assert_eq!(text.matches("\u{1b}[?1049h").count(), 1);
    assert_eq!(text.matches("\u{1b}[?1049l").count(), 1);
    assert_eq!(text.matches("\u{1b}[?1003h").count(), 0);
    assert_eq!(text.matches("\u{1b}[?1003l").count(), 1);
    for mode in ["1000", "1002", "1006", "2004"] {
        assert_eq!(
            text.matches(&format!("\u{1b}[?{mode}h")).count(),
            1,
            "{mode}h"
        );
        assert_eq!(
            text.matches(&format!("\u{1b}[?{mode}l")).count(),
            2,
            "{mode}l"
        );
        let on = text.find(&format!("\u{1b}[?{mode}h")).expect(mode);
        assert!(on > enter, "{mode}h before 1049h");
        assert!(
            text[on..].contains(&format!("\u{1b}[?{mode}l")),
            "{mode} not turned off"
        );
    }
    let before = out.len();
    close(&mut out, &steps).expect("second close");
    assert_eq!(out.len(), before, "a second restore sends nothing");
}

/// A failure at every byte of the start reset and of `open_with(true)` must not leave a sequence
/// open, and must not turn off a mode whose enable never completed (T07S2-103). Arming an off
/// before its enable is fully out, or dropping the CAN that ends a cut reset, fails here.
#[test]
fn a_cut_reset_and_mouse_enable_leave_no_open_sequence_and_no_unarmed_off() {
    use super::terminal::{Steps, close, open_with, reset_private_modes};
    let steps = Steps::new();
    let mut full = Vec::new();
    reset_private_modes(&mut full, &steps).expect("reset");
    let reset_len = full.len();
    let steps = Steps::new();
    let mut full = Vec::new();
    open_with(&mut full, &steps, true).expect("open");
    let open_len = full.len();
    assert!(
        reset_len > 1 && open_len > 1,
        "reset {reset_len} open {open_len}"
    );
    for at in 0..reset_len {
        let steps = Steps::new();
        let mut out = Flaky::new(1);
        out.fail_at = vec![at];
        assert!(
            reset_private_modes(&mut out, &steps).is_err(),
            "reset fails at byte {at}"
        );
        close(&mut out, &steps).unwrap_or_else(|e| panic!("close after reset {at}: {e}"));
        assert!(
            ends_in_ground(&out.out),
            "reset cut at {at} left a sequence open: {:?}",
            String::from_utf8_lossy(&out.out)
        );
        let done = carried_out(&out.out);
        assert!(
            done.iter().all(|s| !s.contains("1049")),
            "reset at {at} switched screens: {done:?}"
        );
    }
    for at in 0..open_len {
        let steps = Steps::new();
        let mut out = Flaky::new(1);
        out.fail_at = vec![at];
        assert!(
            open_with(&mut out, &steps, true).is_err(),
            "open fails at byte {at}"
        );
        close(&mut out, &steps).unwrap_or_else(|e| panic!("close after open {at}: {e}"));
        assert!(
            ends_in_ground(&out.out),
            "open cut at {at} left a sequence open: {:?}",
            String::from_utf8_lossy(&out.out)
        );
        let done = carried_out(&out.out);
        for mode in ["1000", "1002", "1006", "2004", "1049"] {
            let on = done.iter().filter(|s| *s == &format!("?{mode}h")).count();
            let off = done.iter().filter(|s| *s == &format!("?{mode}l")).count();
            assert!(
                off <= on,
                "mode {mode} off {off} after {on} complete enable(s) at byte {at}: {done:?}"
            );
        }
    }
}

/// A normal exit tries the restore a bounded number of times (M1T08R-05).
#[test]
fn a_restore_is_retried_a_bounded_number_of_times() {
    use super::terminal::with_retries;
    let mut tries = 0;
    assert!(
        with_retries(3, || {
            tries += 1;
            if tries < 3 {
                Err(std::io::Error::other("EIO"))
            } else {
                Ok(())
            }
        })
        .is_ok()
    );
    assert_eq!(tries, 3);
    let mut tries = 0;
    assert!(
        with_retries(3, || {
            tries += 1;
            Err(std::io::Error::other("EIO"))
        })
        .is_err()
    );
    assert_eq!(tries, 3);
}

/// The exit code and the message of each way out (ADR-014 decision 3): a restore that failed is 74 with a message
/// unless a signal decided; a signal's code wins over a failing terminal.
#[test]
fn every_way_out_has_its_code_and_a_failed_restore_is_not_0() {
    use super::{End, outcome};
    let eio = || std::io::Error::other("EIO");
    assert_eq!(outcome(Ok(End::Left(Exit::Detach)), Ok(()), 0), (0, None));
    let (code, message) = outcome(Ok(End::Left(Exit::Detach)), Err(eio()), 0);
    assert_eq!(code, 74);
    assert!(message.is_some_and(|m| m.contains("EIO") && m.contains("stty sane")));
    assert_eq!(outcome(Ok(End::Signal(15)), Ok(()), 15), (143, None));
    let (code, message) = outcome(Ok(End::Signal(1)), Err(eio()), 1);
    assert_eq!(code, 129);
    assert!(message.is_some());
    assert_eq!(
        outcome(Err(eio()), Ok(()), 1).0,
        129,
        "a hangup also fails the terminal"
    );
    assert_eq!(outcome(Ok(End::Signal(2)), Ok(()), 2), (130, None));
    let (code, message) = outcome(Err(eio()), Ok(()), 0);
    assert_eq!(code, 74);
    assert!(message.is_some_and(|m| m.contains("EIO")));
    // A terminal that failed on the way in and a restore that failed too: both said, with the way out.
    let (code, message) = outcome(Err(eio()), Err(eio()), 0);
    assert_eq!(code, 74);
    assert!(message.is_some_and(|m| m.contains("stty sane")));
    // A signal that comes while a detach is being restored still decides (M1T08R-06).
    assert_eq!(outcome(Ok(End::Left(Exit::Detach)), Ok(()), 1), (129, None));
    let (code, message) = outcome(Ok(End::Left(Exit::Detach)), Err(eio()), 1);
    assert_eq!(code, 129);
    assert!(message.is_some_and(|m| m.contains("stty sane")));
}

/// Every frame gives ratatui a cursor position, the open choice included, so ratatui never hides the cursor and has
/// nothing to show again when it is dropped. Its drop would write that outside the restore's care and print a failure
/// straight to stderr (M1T08R-10). The restore shows the cursor in any case.
#[test]
fn the_cursor_is_never_hidden_by_ratatui() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    let mut terminal = Terminal::new(TestBackend::new(60, 12)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    assert!(terminal.backend().cursor_visible());
    app.key(ctrl('c'));
    terminal.draw(|f| app.draw(f)).expect("draw");
    assert!(terminal.backend().cursor_visible(), "with the choice open");
    let rows = screen(&app, 60, 12);
    let at = terminal.get_cursor_position().expect("cursor");
    assert!(
        rows[usize::from(at.y)].contains("脱离"),
        "on the selected choice: {at:?}"
    );
}

/// A frame cut short leaves the terminal inside one of its sequences: `settle` then ends it with a CAN before a
/// diagnostic; a frame that went out leaves nothing to end (M1T08R-10).
#[test]
fn a_frame_cut_short_is_ended_before_a_diagnostic() {
    use super::terminal::{Output, Steps, settle_on};
    use std::io::Write;
    let steps = Steps::new();
    let mut out = Output::over(Flaky::new(3), &steps);
    out.write_all(b"\x1b[2;5Hhello").expect("buffered");
    out.inner_mut().fail_at = vec![3];
    assert!(out.flush().is_err());
    let mut tty = Flaky::new(64);
    settle_on(&mut tty, &steps);
    assert_eq!(tty.out, b"\x18");
    out.write_all(b"\x1b[3;1Hok").expect("buffered");
    out.flush().expect("the next frame goes out");
    let mut tty = Flaky::new(64);
    settle_on(&mut tty, &steps);
    assert_eq!(tty.out, b"", "nothing left open");
}

/// `close` emits CAN when the frame was cut. ESC would already restart that CSI (the next teardown
/// byte is ESC), so the CAN is redundant defence, not the only interrupt (T07S2-105).
#[test]
fn a_cut_frame_is_cancelled_on_close_before_teardown() {
    use super::terminal::{Output, Steps, close};
    use std::io::Write;
    // The CUP completes. The following `\x1b[` is cut, and the next ESC restarts it, so `?1006l`
    // is carried out without a CAN. CAN is still what `close` sends (checked below).
    let without_can = b"\x1b[1;1H\x1b[\x1b[?1006l";
    assert_eq!(carried_out(without_can), ["1;1H", "?1006l"]);
    assert!(
        ends_in_ground(without_can),
        "ESC alone returns a cut CSI to ground"
    );
    let steps = Steps::new();
    // One byte per write, so the fault at offset 4 lands inside the cut CSI.
    let mut out = Output::over(Flaky::new(1), &steps);
    out.write_all(b"\x1b[1;1H\x1b[").expect("buffered");
    out.inner_mut().fail_at = vec![4];
    assert!(out.flush().is_err(), "the frame is cut");
    let mut tty = Vec::new();
    close(&mut tty, &steps).expect("close");
    assert_eq!(
        tty.first().copied(),
        Some(0x18),
        "close emits CAN before teardown: {tty:?}"
    );
}

/// A signal ends the handling of a batch between two events: what was read after it is not acted on, so a long batch
/// (each Enter writes the history) cannot hold up the exit (M1T08R-21).
#[test]
fn a_signal_ends_a_batch_between_two_events() {
    use super::{End, handle, input::Decoder};
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::new("p".to_owned(), History::load(dir.path())).with_global_root(None);
    let mut decoder = Decoder::default();
    decoder.feed(b"x\ry\rz\r");
    // The flag is raised once two events (x, Enter) have been handled.
    let looks = std::cell::Cell::new(0);
    let signal = || {
        looks.set(looks.get() + 1);
        if looks.get() > 2 { 15 } else { 0 }
    };
    let mut dirty = false;
    let mut deferred = std::collections::VecDeque::new();
    assert_eq!(
        handle(
            &mut app,
            &mut decoder,
            false,
            signal,
            &mut dirty,
            &mut deferred
        ),
        Some(End::Signal(15))
    );
    assert!(dirty);
    // The first Enter is still in flight. Draining it is this test's stand-in for the
    // worker result, so the next batch is not the same user command (ADR-041 S4).
    // History is written on that acceptance (M4T02S4-202).
    assert!(!app.take_requests().is_empty());
    assert_eq!(History::load(dir.path()).entries(), ["x"]);
    // The Enter that sends `y` holds the draft. `z` and the next Enter were already in
    // this read, so they wait instead of being glued onto `y` or becoming a command now.
    let mut decoder = Decoder::default();
    decoder.feed(b"y\rz\r");
    assert_eq!(
        handle(
            &mut app,
            &mut decoder,
            false,
            || 0,
            &mut dirty,
            &mut deferred
        ),
        None
    );
    assert_eq!(app.editor_text(), "y");
    assert!(!deferred.is_empty());
    assert!(!app.take_requests().is_empty());
    assert_eq!(History::load(dir.path()).entries(), ["x", "y"]);
}

/// Independent display units from the committed raw snapshots (CR-028
/// rule 3, option A). An ASCII fallback can cross a viewport boundary.
pub(super) fn expected_span(g: &str) -> Option<u16> {
    use hoh_width_oracle::{IndependentVerdict, RawCommittedTable, verdict};
    static TABLES: std::sync::OnceLock<Vec<RawCommittedTable>> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/terminal-width");
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base.join("manifest.json")).expect("manifest"))
                .expect("json");
        let mut tables = Vec::new();
        for platform in manifest["measurements"]
            .as_object()
            .expect("platforms")
            .keys()
        {
            for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes = std::fs::read(base.join(platform).join(format!("{path}.json")))
                    .expect("raw table");
                tables.push(RawCommittedTable::from_json_bytes(&bytes));
            }
        }
        assert!(!tables.is_empty());
        tables
    });
    thread_local! {
        static SPANS: std::cell::RefCell<std::collections::HashMap<String, Option<u16>>> = Default::default();
    }
    SPANS.with_borrow_mut(|cache| {
        if let Some(&span) = cache.get(g) {
            return span;
        }
        let item: Vec<_> = g.chars().map(u32::from).collect();
        let span = match verdict(&item, tables) {
            // The exception of CR-048 decision 2 is adopted: an eligible sequence is drawn as itself.
            IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => Some(n),
            IndependentVerdict::Fallback => None,
        };
        cache.insert(g.to_owned(), span);
        span
    })
}

/// Read what the backend received. A blank untouched cell occupies one
/// column. This is an observation, never an expected span.
pub(super) fn observed_span(cell: &ratatui::buffer::Cell) -> u16 {
    match cell.diff_option {
        ratatui::buffer::CellDiffOption::ForcedWidth(n) => n.get(),
        _ => {
            assert_eq!(cell.symbol(), " ", "painted head without a forced width");
            1
        }
    }
}

pub(super) fn expected_width(text: &str) -> usize {
    expected_units(text, usize::MAX)
        .iter()
        .map(|(_, n)| n)
        .sum()
}

pub(crate) fn expected_units(text: &str, width: usize) -> Vec<(String, usize)> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out = Vec::new();
    for g in text
        .graphemes(true)
        .filter(|g| !g.chars().any(char::is_control))
    {
        match expected_span(g) {
            Some(n) if usize::from(n) <= width => out.push((g.to_owned(), usize::from(n))),
            _ => {
                let points = g
                    .chars()
                    .map(|c| format!("U+{:04X}", u32::from(c)))
                    .collect::<Vec<_>>()
                    .join(" ");
                out.extend(format!("<{points}>").chars().map(|c| (c.to_string(), 1)));
            }
        }
    }
    out
}

/// The view of a long line is found walking back from the cursor, once per draw: 64 KiB takes far less than a
/// second, where dropping graphemes from the front one by one took tens of seconds, all that time without looking at
/// the signal flags (M1T08R-31).
#[test]
fn the_view_of_a_long_line_is_found_in_linear_time() {
    let mut e = Editor::default();
    e.insert(&"x".repeat(64 << 10));
    let started = std::time::Instant::now();
    let (shown, column) = e.view(100);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert_eq!((shown.len(), column), (99, 99));
}

/// The visible suffix is maximal, the following glyph begins under
/// the cursor, and the entire window matches independent measurements.
#[test]
fn the_view_is_measured_as_ratatui_draws_it() {
    use unicode_segmentation::UnicodeSegmentation;
    for text in [
        "abلاcd",
        "xｶﾞｷﾞy",
        "ab草稿e\u{301}👩\u{200d}👩c草",
        "a\tb\u{7}c",
        "א\u{200d}לב",
    ] {
        let mut e = Editor::default();
        e.insert(text);
        let graphemes = text.graphemes(true).count();
        for left in 0..=graphemes {
            let before = &e.text()[..e.cursor_byte()];
            for width in 1..14 {
                let room = width - 1;
                let (shown, column) = e.view(width);
                let prefix = expected_units(before, width);
                let mut drawn = 0;
                let mut start = prefix.len();
                while start > 0 && drawn + prefix[start - 1].1 <= room {
                    start -= 1;
                    drawn += prefix[start].1;
                }
                assert_eq!(column, drawn, "{text:?} left {left} width {width}");
                assert!(column <= room);
                assert!(start == 0 || column + prefix[start - 1].1 > room);
                let mut expected: String =
                    prefix[start..].iter().map(|(s, _)| s.as_str()).collect();
                let next = expected_units(&text[e.cursor_byte()..], width);
                for (s, n) in &next {
                    if drawn + n > width {
                        break;
                    }
                    expected.push_str(s);
                    drawn += n;
                }
                assert_eq!(shown, expected, "{text:?} left {left} width {width}");
                if let Some((g, _)) = next.first().filter(|(_, n)| column + n <= width) {
                    let mut term =
                        Terminal::new(TestBackend::new(width as u16, 1)).expect("terminal");
                    term.draw(|f| super::canvas::line(f, f.area(), shown.as_str()))
                        .expect("draw");
                    assert_eq!(
                        term.backend().buffer()[(column as u16, 0)].symbol(),
                        g,
                        "{text:?} left {left} width {width}"
                    );
                }
            }
            e.left();
        }
    }
    // abلاcd with the cursor at the end in five columns: ratatui draws ل and ا in a cell each, so four cells come
    // before the cursor, not the three the whole string measures.
    let mut e = Editor::default();
    e.insert("abلاcd");
    assert_eq!(e.view(5), ("لاcd".to_owned(), 4));
}

/// The prompt and the text are drawn apart: a halfwidth sound mark at the start of the text, which would join the
/// prompt's space into one grapheme three cells wide, stays the text's own, and the cursor lands on the cell of the
/// character after it (M1T08R-38).
#[test]
fn the_prompt_and_the_text_are_drawn_apart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.paste("\u{ff9e}x");
    assert_eq!(app.key(key(KeyCode::Left)), None);
    let mut terminal = Terminal::new(TestBackend::new(40, 10)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    let cursor = terminal.get_cursor_position().expect("cursor");
    let cell = terminal.backend().buffer()[(cursor.x, cursor.y)]
        .symbol()
        .to_owned();
    assert_eq!(cell, "x", "the cursor is on the x after the mark");
    assert_eq!(
        terminal.backend().buffer()[(1, cursor.y)].symbol(),
        " ",
        "the prompt's space"
    );
}

#[test]
fn a_links_get_answered_403_goes_once_more_to_the_host_found_again() -> crate::client::tests::R {
    // M2T06R-155 (docs/adr/ADR-021.md decision 10), as lead ruling Q2 (M4-T05 S5a-2) and the ruling S5A2-001 of the S5a
    // review round 1 changed it for the TUI: the link holds a host that stopped, and another started (another token)
    // on the same socket before the reader noticed. The links GET is answered 403: the connection is stale, host.json
    // is not read again and no request goes out with the old token; after `connection.reconnect` the links GET reaches
    // the host found again and is answered 200.
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let first = runtime.block_on(hoh_app::host::Host::start(crate::client::tests::config(
        &project,
    )?))?;
    let stale = crate::client::running(&project).ok_or("no host")?;
    runtime.block_on(first.shutdown());
    let second = runtime.block_on(crate::client::tests::start_when_free(
        crate::client::tests::config(&project)?,
    ))?;
    let (_events_in, events) = std::sync::mpsc::channel();
    let link = super::Link {
        project_events: false,
        connection: crate::connection::Connection::open(&project, stale.clone()),
        run_id: "R".to_owned(),
        events,
        budget: Default::default(),
        stop: Arc::new(AtomicBool::new(false)),
    };
    let reply = link.get("/v1/runs")?;
    assert_eq!(reply.status, 403, "the old token is answered 403");
    assert!(
        link.connection.refused().is_some(),
        "the 403 marks the connection stale"
    );
    assert_eq!(
        link.host().token,
        stale.token,
        "a 403 does not read host.json again"
    );
    let again = link.get("/v1/runs");
    assert!(
        again.is_err(),
        "no request goes out with the old token: {:?}",
        again.map(|r| r.status)
    );
    assert_eq!(link.host().token, stale.token);
    let path = "/v1/runs".to_owned();
    let status = link.connection.reconnect(|found| {
        crate::client::call(found, "GET", &path, None)
            .map(|reply| reply.status)
            .map_err(|e| e.to_string())
    })?;
    assert_eq!(status, 200, "the reconnect's snapshot is answered");
    assert!(link.connection.refused().is_none(), "no longer stale");
    let reply = link.get("/v1/runs")?;
    assert_eq!(
        reply.status, 200,
        "after the reconnect the links GET reaches the host found again"
    );
    assert_ne!(
        link.host().token,
        stale.token,
        "the link keeps the host found again"
    );
    drop(link);
    runtime.block_on(second.shutdown());
    Ok(())
}

#[test]
fn the_top_bar_shows_the_projects_configured_mode() {
    // M2T07R-355 (ADR-014, docs/adr/ADR-022.md decision 6): the mode on the top bar is the project's configured
    // default_mode; with no configuration file, or an invalid one, it is the built-in AUTO.
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(mode_of(dir.path()), "AUTO");
    std::fs::create_dir_all(dir.path().join(".hoh")).expect("mkdir");
    let file = dir.path().join(".hoh/config.toml");
    std::fs::write(
        &file,
        "config_version = \"1.0\"\n[project]\ndefault_mode = \"PLAN\"\n",
    )
    .expect("write");
    assert_eq!(mode_of(dir.path()), "PLAN");
    let app = open_app(dir.path());
    assert!(
        screen(&app, 100, 30)[0].contains("模式 PLAN"),
        "{:?}",
        screen(&app, 100, 30)[0]
    );
    std::fs::write(
        &file,
        "config_version = \"1.0\"\n[project]\ndefault_mode = \"plan\"\n",
    )
    .expect("write");
    assert_eq!(mode_of(dir.path()), "AUTO");
}

/// A run as list_runs gives it (docs/adr/ADR-031.md decision 13): no goal, no blocked reason.
fn listed(run_id: &str, state: &str, created_at: &str) -> serde_json::Value {
    serde_json::json!({
        "run_id": run_id, "state": state,
        "label": if state == "CANCEL_REQUESTED" { "CANCELLING" } else { state },
        "mode": "AUTO", "revision": 1, "resume_state": null, "blocked_reason": null,
        "created_at": created_at, "goal": null,
    })
}

/// A COMPLETED run whose candidate accepted last is `commit`'s, accepted at `seq` (or none: null).
fn completed(run_id: &str, created_at: &str, accepted: Option<(&str, i64)>) -> serde_json::Value {
    let mut run = listed(run_id, "COMPLETED", created_at);
    run["accepted"] = accepted.map_or(serde_json::Value::Null, |(commit, seq)| {
        serde_json::json!({"candidate_id": format!("c-{run_id}"), "git_commit": commit, "seq": seq})
    });
    run
}

#[test]
fn the_top_bar_shows_the_baseline_of_the_candidate_accepted_last_among_completed_runs() {
    // Decision 13: the project's baseline is the git commit of the candidate accepted last (greatest seq) among the
    // COMPLETED runs' ACCEPTED candidates, its first 12 hex digits; "无" without one.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
    // A run not COMPLETED gives no baseline, even with an accepted candidate (the host gives it none).
    let mut running = listed("r", "RUNNING", "2026-11-05T00:00:00Z");
    running["accepted"] = serde_json::json!({"candidate_id": "x", "git_commit": c, "seq": 99});
    app.list(&[
        running,
        completed("c3", "2026-11-04T00:00:00Z", None),
        completed("c2", "2026-11-02T00:00:00Z", Some((&b, 10))),
        completed("c1", "2026-11-03T00:00:00Z", Some((&a, 20))),
    ]);
    let top = screen(&app, 120, 16)[0].clone();
    assert!(top.contains(&format!("baseline {} ", &a[..12])), "{top:?}");
    // The same while attached.
    app.attach("c1", "COMPLETED");
    let top = screen(&app, 120, 16)[0].clone();
    assert!(top.contains(&format!("baseline {} ", &a[..12])), "{top:?}");
    for runs in [
        vec![],
        vec![listed("r", "RUNNING", "2026-11-05T00:00:00Z")],
        vec![completed("c3", "2026-11-04T00:00:00Z", None)],
    ] {
        let mut app = app_in(dir.path());
        app.list(&runs);
        let top = screen(&app, 120, 16)[0].clone();
        assert!(top.contains("baseline 无"), "{runs:?}: {top:?}");
    }
}

#[test]
fn the_workspace_lists_the_runs_not_ended_first_and_the_newest_first_one_line_each() {
    // Decision 13: `<short id>  <label>  <blocked reason?>  <goal cut short>`, the short id the run id's first 8
    // characters, the label through the status presentation (decision 80: `BLOCKED [#]`, other words as they are);
    // the runs not in a terminal state first, each group newest first; a goal of several lines on one.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    let mut paused = listed("aaaaaaaa-1", "PAUSED", "2026-11-01T00:00:00Z");
    paused["goal"] = "暂停的目标".into();
    let mut blocked = listed("bbbbbbbb-2", "BLOCKED", "2026-11-03T00:00:00Z");
    blocked["blocked_reason"] = "NEED_DECISION".into();
    blocked["goal"] = "一行\n两行".into();
    let mut long = listed("dddddddd-4", "RUNNING", "2026-11-02T00:00:00Z");
    long["goal"] = format!("{}END", "长".repeat(100)).into();
    let cancelling = listed("eeeeeeee-5", "CANCEL_REQUESTED", "2026-10-01T00:00:00Z");
    let done = listed("cccccccc-3", "COMPLETED", "2026-11-04T00:00:00Z");
    let failed = listed("ffffffff-6", "FAILED", "2026-11-05T00:00:00Z");
    app.list(&[done, failed, blocked, long, paused, cancelling]);
    let rows = screen(&app, 80, 20);
    let order: Vec<&str> = rows[1..7].iter().map(|r| &r[..8]).collect();
    assert_eq!(
        order,
        [
            "bbbbbbbb", "dddddddd", "aaaaaaaa", "eeeeeeee", "ffffffff", "cccccccc"
        ],
        "{rows:#?}"
    );
    assert_eq!(
        rows[1].trim_end(),
        "bbbbbbbb  BLOCKED [#]  NEED_DECISION  一行 两行"
    );
    assert_eq!(rows[3].trim_end(), "aaaaaaaa  PAUSED  暂停的目标");
    assert_eq!(rows[4].trim_end(), "eeeeeeee  CANCELLING");
    assert_eq!(rows[6].trim_end(), "cccccccc  COMPLETED");
    let cut = rows[2].trim_end();
    assert!(cut.starts_with("dddddddd  RUNNING  长长"), "{cut:?}");
    assert!(cut.ends_with('…') && !cut.contains("END"), "{cut:?}");
    assert!(expected_width(cut) <= 80, "{cut:?}");
}

#[test]
fn a_slash_command_is_the_workspaces_own_and_resume_chooses_among_the_runs_not_ended() {
    // Decision 13, E11: `/resume` opens the selector of the runs not ended (the one of attach); any other `/…` is
    // "未知命令"; neither asks the host for anything. Esc closes the selector; Enter on a run attaches it.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.list(&[
        listed("cccccccc-3", "COMPLETED", "2026-11-04T00:00:00Z"),
        listed("bbbbbbbb-2", "PAUSED", "2026-11-02T00:00:00Z"),
        listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z"),
    ]);
    typed(&mut app, "/plan x");
    app.key(key(KeyCode::Enter));
    assert!(screen(&app, 80, 20).iter().any(|r| r.contains("未知命令")));
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    let rows = screen(&app, 80, 20);
    assert!(rows.iter().any(|r| r.contains("选择 Run")), "{rows:#?}");
    let offered: Vec<&String> = rows
        .iter()
        .filter(|r| r.contains("aaaaaaaa") || r.contains("bbbbbbbb") || r.contains("cccccccc"))
        .collect();
    assert_eq!(offered.len(), 2, "{rows:#?}");
    assert!(offered[0].contains("bbbbbbbb") && offered[1].contains("aaaaaaaa"));
    assert_eq!(app.key(key(KeyCode::Esc)), None, "Esc only closes it");
    assert!(!screen(&app, 80, 20).iter().any(|r| r.contains("选择 Run")));
    assert_eq!(app.take_requests(), []);
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Down));
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert_eq!(
        app.take_requests(),
        [Request::Attach("aaaaaaaa-1".to_owned())]
    );
    assert!(!screen(&app, 80, 20).iter().any(|r| r.contains("选择 Run")));
    // With no run to resume there is nothing to choose.
    let mut app = app_in(dir.path());
    app.list(&[listed("cccccccc-3", "COMPLETED", "2026-11-04T00:00:00Z")]);
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    let rows = screen(&app, 80, 20);
    assert!(
        rows.iter().any(|r| r.contains("没有可附着的 Run")),
        "{rows:#?}"
    );
    assert!(!rows.iter().any(|r| r.contains("选择 Run")));
}

#[test]
fn attachs_selector_leaves_on_esc_or_on_the_ctrl_c_choice() {
    // Decision 12: the selector `hoh attach` opens with two runs on a terminal leaves with Esc, or with Ctrl+C's
    // "脱离"; there is no run to pause or cancel.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.list(&[
        listed("bbbbbbbb-2", "PAUSED", "2026-11-02T00:00:00Z"),
        listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z"),
    ]);
    app.pick();
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Exit::Detach));
    app.pick();
    assert_eq!(app.key(ctrl('c')), None);
    let rows = screen(&app, 80, 20);
    assert!(rows.iter().any(|r| r.contains("脱离")), "{rows:#?}");
    assert!(!rows.iter().any(|r| r.contains("取消任务")));
    assert_eq!(app.key(key(KeyCode::Enter)), Some(Exit::Detach));
    app.pick();
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert_eq!(
        app.take_requests(),
        [Request::Attach("bbbbbbbb-2".to_owned())]
    );
}

#[test]
fn enter_after_start_sends_plain_text_as_input() {
    // ADR-036 still sends plain text as SendInput once a run is attached. ADR-041 S4
    // decision 35: a second Enter while that submit is in flight is not another command.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    typed(&mut app, "a");
    app.key(key(KeyCode::Enter));
    typed(&mut app, "followup");
    app.key(key(KeyCode::Enter));
    // The keys typed while `a` is in flight belong to the editor (M4T02S4-103).
    assert_eq!(app.editor_text(), "afollowup");
    assert_eq!(
        app.take_requests(),
        [Request::Start {
            goal: "a".to_owned(),
            mode: "AUTO".to_owned()
        }]
    );
    // Acceptance removes only the accepted `a`; the edit stays and is not resent.
    assert_eq!(app.editor_text(), "followup");
    app.attach("R", "RUNNING");
    app.key(ctrl('c'));
    typed(&mut app, "b");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.take_requests(), [Request::Input("b".to_owned())]);
    assert_eq!(History::load(dir.path()).entries(), ["a", "b"]);
}

/// The status bar: the last row of a screen of `height` rows. Shorter than 12 is the compact shell, which has no bar.
fn status(app: &App, height: u16) -> String {
    let height = height.max(12);
    screen(app, 100, height)[usize::from(height) - 1].clone()
}

#[test]
fn the_attached_runs_status_shows_its_attempts_tracked_degraded_and_says_which_and_why() {
    // M2T06R-560 (docs/adr/ADR-021.md decision 8d): an attempt tracked by the degraded /proc scan shows in the run's
    // status: the status bar counts the run's such attempts (getRun's `degraded_tracking` at the attach, then each
    // attempt.tracking event with `proc`, an attempt counted once), and the event's line says which attempt and why. One
    // tracked by its cgroup is not degraded.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    assert!(
        !status(&app, 10).contains("跟踪降级"),
        "{:?}",
        status(&app, 10)
    );
    app.tracking(&serde_json::json!([{"attempt_id": "T1/attempt-1", "reason": "the host has no delegated cgroup"}]));
    assert!(
        status(&app, 10).contains("事件 0 · #0 · 跟踪降级 1 [-] │"),
        "{:?}",
        status(&app, 10)
    );
    for (seq, attempt, tracking) in [
        (1, "T2/attempt-1", "cgroup"),
        (2, "T3/attempt-1", "proc"),
        (3, "T1/attempt-1", "proc"),
    ] {
        app.event(
            &serde_json::json!({"seq": seq, "run_id": "R", "kind": "attempt.tracking",
            "payload": {"attempt_id": attempt, "tracking": tracking, "reason": "no cgroup"}}),
        );
    }
    assert!(
        status(&app, 10).contains("事件 3 · #3 · 跟踪降级 2 [-] │"),
        "{:?}",
        status(&app, 10)
    );
    let rows = screen(&app, 100, 16);
    assert!(
        rows.iter().any(|r| r.contains("#2 attempt.tracking")
            && r.contains("T3/attempt-1")
            && r.contains("proc（no cgroup）")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.trim_end() == "#1 attempt.tracking"),
        "a cgroup one is an event like any other: {rows:?}"
    );
    // Attached again: the count is the new run's.
    app.attach("S", "RUNNING");
    assert!(
        !status(&app, 10).contains("跟踪降级"),
        "{:?}",
        status(&app, 10)
    );
}

#[test]
fn the_status_bar_counts_each_event_of_the_attached_run_once_and_shows_the_latest_seq() {
    // Decision 13: "事件 <events received> · #<latest seq>"; the client keeps seq strictly increasing, so an event
    // seen again (a stream opened again after the last one) is not counted twice.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    assert!(!status(&app, 10).contains("事件"), "unattached: no count");
    app.attach("R", "RUNNING");
    assert!(
        status(&app, 10).contains("事件 0 · #0"),
        "{:?}",
        status(&app, 10)
    );
    for seq in [1, 2, 2, 4, 3, 7] {
        app.event(
            &serde_json::json!({"seq": seq, "run_id": "R", "kind": "task.ready", "payload": {}}),
        );
    }
    assert!(
        status(&app, 10).contains("事件 4 · #7"),
        "{:?}",
        status(&app, 10)
    );
    assert!(
        app.event(
            &serde_json::json!({"seq": 8, "run_id": "R", "kind": "run.paused", "payload": {}})
        ),
        "a run event: its label is read again"
    );
    assert!(
        !app.event(
            &serde_json::json!({"seq": 8, "run_id": "R", "kind": "run.paused", "payload": {}})
        )
    );
}

/// AC-011-01. The anchor is `event:<project_id>:<seq>:0` from the SSE event, not the directory
/// name. A public block uses `payload.block_id` (`<input_id>/public`, `<attempt_id>/public/...`).
#[test]
fn anchor_uses_the_event_project_id_and_a_public_block_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "watermark": 3,
        "projection": {"mode": "BUILD"}
    }));
    app.event(&serde_json::json!({
        "seq": 3,
        "project_id": "proj-9",
        "kind": "run.paused",
        "payload": {}
    }));
    app.key(ctrl('n'));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("锚 event:proj-9:3:0/1"),
        "engineering anchor:\n{shown}"
    );
    assert!(
        !shown.contains("event:demo:"),
        "the directory name is not the anchor project:\n{shown}"
    );

    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "watermark": 8,
        "projection": {"mode": "BUILD"}
    }));
    app.event(&serde_json::json!({
        "seq": 8,
        "project_id": "proj-9",
        "kind": "public.message",
        "payload": {"text": "你好", "block_id": "input-9/public"}
    }));
    app.key(ctrl('n'));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("锚 input-9/public/1"),
        "public block anchor:\n{shown}"
    );
    assert!(
        !shown.contains("event:proj-9:8") && !shown.contains("event:demo:"),
        "a public block does not use the event id:\n{shown}"
    );

    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "watermark": 9,
        "projection": {"mode": "BUILD"}
    }));
    app.event(&serde_json::json!({
        "seq": 9,
        "project_id": "proj-9",
        "kind": "public.activity",
        "payload": {"block_id": "attempt-1/public/activity/turn"}
    }));
    app.key(ctrl('n'));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("锚 attempt-1/public/activity/turn/1"),
        "attempt public block:\n{shown}"
    );
}

/// M4T02P-105. One Ctrl+N pins `(block_id, grapheme_offset)` of the newest seq whose
/// block identity is already resolved. A snapshot watermark that is not folded is not
/// that pin, and an event id with an empty `project_id` is never shown. Delivering the
/// pinned seq again as a `public.message`, then an SSE event that carries `project_id`,
/// leaves the anchor line unchanged.
#[test]
fn anchor_line_stays_when_the_pinned_seq_arrives_late() {
    let anchor_of = |shown: &str| {
        shown
            .lines()
            .find(|line| line.trim_start().starts_with("锚 "))
            .map(|line| line.trim().to_owned())
            .unwrap_or_default()
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.event(&serde_json::json!({
        "seq": 4,
        "project_id": "proj-9",
        "kind": "public.activity",
        "payload": {"block_id": "attempt-1/public/activity/turn"}
    }));
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "watermark": 8,
        "projection": {"mode": "BUILD"}
    }));
    app.key(ctrl('n'));
    let pinned = anchor_of(&screen(&app, 120, 24).join("\n"));
    assert!(
        pinned.contains("锚 attempt-1/public/activity/turn/1"),
        "the pin is the resolved block, not the unfolded watermark:\n{pinned}"
    );
    assert!(
        !pinned.contains("event::"),
        "an event id with an empty project_id:\n{pinned}"
    );
    // The pinned seq, delivered late. A different block id must not retarget the pin.
    app.event(&serde_json::json!({
        "seq": 4,
        "project_id": "proj-9",
        "kind": "public.message",
        "payload": {"text": "late", "block_id": "input-4/public", "speaker": "assistant"}
    }));
    let after_pinned = anchor_of(&screen(&app, 120, 24).join("\n"));
    assert_eq!(
        after_pinned, pinned,
        "the late public.message changed the anchor line"
    );
    // A later SSE event carries project_id. The unfolded watermark is not adopted.
    app.event(&serde_json::json!({
        "seq": 8,
        "project_id": "proj-late",
        "kind": "public.message",
        "payload": {"text": "watermark", "block_id": "input-8/public", "speaker": "assistant"}
    }));
    let after_sse = anchor_of(&screen(&app, 120, 24).join("\n"));
    assert_eq!(after_sse, pinned, "a later event changed the anchor line");

    // Nothing resolved yet: Ctrl+N must not show `event::` for the watermark.
    let mut bare = app_in(dir.path());
    bare.attach("R", "RUNNING");
    bare.projection(&serde_json::json!({
        "state": "RUNNING",
        "watermark": 8,
        "projection": {"mode": "BUILD"}
    }));
    bare.event(&serde_json::json!({"seq": 2, "kind": "run.paused", "payload": {}}));
    bare.key(ctrl('n'));
    let early = screen(&bare, 120, 24).join("\n");
    let early_anchor = anchor_of(&early);
    assert!(
        !early.contains("event::"),
        "empty project_id on the anchor:\n{early}"
    );
    bare.event(&serde_json::json!({
        "seq": 8,
        "project_id": "proj-9",
        "kind": "public.message",
        "payload": {"text": "late", "block_id": "input-8/public"}
    }));
    bare.event(&serde_json::json!({
        "seq": 9,
        "project_id": "proj-9",
        "kind": "run.paused",
        "payload": {}
    }));
    let later = anchor_of(&screen(&bare, 120, 24).join("\n"));
    assert_eq!(
        later, early_anchor,
        "the anchor line moved after the pin was shown"
    );
    assert!(!later.contains("event::"), "empty project_id:\n{later}");
}

/// M4T02P-106. One accepted user input is one body row. A `speaker=user`
/// `public.message` whose `input_id` names a local exchange is that exchange's
/// accepted fact and is not its own event row. The same text with another input
/// id (another client, or history after reopen) is one user message block.
/// Match is by input identity, not by the text.
#[test]
fn one_accepted_user_input_is_displayed_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    typed(&mut app, "local-echo");
    app.key(key(KeyCode::Enter));
    let id = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id, "cmd-local");
    let input_id = hoh_core::ids::child_id("cmd-local", "input");
    app.event(&serde_json::json!({
        "seq": 1,
        "project_id": "proj-9",
        "kind": "public.message",
        "payload": {
            "text": "local-echo",
            "block_id": format!("{input_id}/public"),
            "input_id": input_id,
            "speaker": "user"
        }
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert_eq!(
        shown.matches("local-echo").count(),
        1,
        "the accepted input is on more than one row:\n{shown}"
    );
    assert!(
        shown.contains("已接受"),
        "the echo was not folded into the exchange:\n{shown}"
    );
    assert!(
        !shown.contains("public.message"),
        "the user echo kept an event row:\n{shown}"
    );
    // A later payload for the same input id, with different text, is the same fact.
    app.event(&serde_json::json!({
        "seq": 2,
        "kind": "public.message",
        "payload": {
            "text": "HOST-BODY",
            "block_id": "cmd-local/input/public",
            "input_id": hoh_core::ids::child_id("cmd-local", "input"),
            "speaker": "user"
        }
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert_eq!(shown.matches("local-echo").count(), 1, "{shown}");
    assert!(
        !shown.contains("HOST-BODY"),
        "a different body was shown beside the exchange:\n{shown}"
    );
    assert_eq!(shown.matches("已接受").count(), 1, "{shown}");
    // No local exchange: one user block, even when the text matches the exchange.
    app.event(&serde_json::json!({
        "seq": 3,
        "kind": "public.message",
        "payload": {
            "text": "local-echo",
            "block_id": "other-input/public",
            "input_id": "other-input",
            "speaker": "user"
        }
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert_eq!(
        shown.matches("local-echo").count(),
        2,
        "the other input was dropped or merged by text:\n{shown}"
    );
    assert!(
        !shown.contains("#3 public.message"),
        "history without a local exchange stayed an event row:\n{shown}"
    );
    assert_eq!(
        shown.matches("已接受").count(),
        1,
        "the other input was folded into this exchange:\n{shown}"
    );
    // A non-user public message keeps its event row.
    app.event(&serde_json::json!({
        "seq": 4,
        "kind": "public.message",
        "payload": {
            "text": "agent-says",
            "block_id": "attempt-1/public/text/k",
            "speaker": "assistant"
        }
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("#4 public.message agent-says"),
        "a non-user message lost its event row:\n{shown}"
    );
}

/// AC-010-04. An unknown kind's Workspace line shows `UI_UNKNOWN_EVENT`, the seq, the kind and the
/// public summary. Inline `public.message` text is on that line; a message with no `text` is a
/// block reference. A registered kind is not labelled unknown.
#[test]
fn test_010_04_workspace_event_line_shows_unknown_code_and_inline_or_block_reference() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.event(&serde_json::json!({
        "seq": 4,
        "kind": "widget.frobnicate",
        "payload": {"summary": "公开摘要\u{1b}[31m"}
    }));
    app.event(&serde_json::json!({
        "seq": 5,
        "kind": "public.tool_started",
        "payload": {"summary": "tool"}
    }));
    app.event(&serde_json::json!({
        "seq": 6,
        "kind": "public.message",
        "payload": {"text": "你好", "block_id": "in-1/public"}
    }));
    app.event(&serde_json::json!({
        "seq": 7,
        "kind": "public.message",
        "payload": {"block_id": "attempt-1/public/text/k", "refs": [{"sha256": "abc"}]}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    let unknown = shown
        .lines()
        .find(|line| line.contains("widget.frobnicate"))
        .unwrap_or("");
    assert!(
        unknown.contains("#4")
            && unknown.contains("UI_UNKNOWN_EVENT")
            && unknown.contains("公开摘要<ESC>[31m")
            && !unknown.contains('\u{1b}'),
        "unknown event line:\n{shown}"
    );
    assert!(
        shown.contains("#5 public.tool_started")
            && !shown
                .lines()
                .any(|line| { line.contains("#5") && line.contains("UI_UNKNOWN_EVENT") }),
        "a registered kind is not an unknown event:\n{shown}"
    );
    assert!(
        shown.contains("#6 public.message 你好"),
        "inline public text is shown:\n{shown}"
    );
    assert!(
        shown.contains("#7 public.message 块引用 attempt-1/public/text/k"),
        "an external body is a block reference:\n{shown}"
    );
    assert!(
        !shown.contains("abc"),
        "the artifact ref is not the body:\n{shown}"
    );
}

#[test]
fn the_acceptance_of_an_input_says_whether_it_answered_a_question() {
    // Decision 13 (Enter, attached): once the acceptance event of the client's SendInput comes (its payload names the
    // command), the exchange says "已答复 <question_id>", or "已排队" when it answered none. The awaited ids are
    // the bound submissions' attempts (M4T02S4-500, 601): each input here is a submission with its command bound.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    let bind = |app: &mut App, text: &str, command: &str| {
        typed(app, text);
        app.key(key(KeyCode::Enter));
        let (id, _) = app.take_held_requests().into_iter().next().expect("input");
        app.bind_command(&id, command);
    };
    bind(&mut app, "first", "c1");
    app.event(
        &serde_json::json!({"seq": 3, "kind": "run.result", "payload": {"command_id": "c1"}}),
    );
    assert!(!screen(&app, 100, 20).iter().any(|r| r.contains("已答复")));
    app.event(&serde_json::json!({"seq": 4, "kind": "input.accepted",
        "payload": {"command_id": "c1", "question_id": "q-7"}}));
    assert!(
        screen(&app, 100, 20)
            .iter()
            .any(|r| r.contains("已答复 q-7"))
    );
    bind(&mut app, "second", "c2");
    app.event(
        &serde_json::json!({"seq": 5, "kind": "input.accepted", "payload": {"command_id": "c2"}}),
    );
    let rows = screen(&app, 100, 20);
    assert!(rows.iter().any(|r| r.contains("已排队")), "{rows:#?}");
    app.event(&serde_json::json!({"seq": 6, "kind": "x", "payload": {"command_id": "c2"}}));
    assert_eq!(
        screen(&app, 100, 20)
            .iter()
            .filter(|r| r.contains("已排队"))
            .count(),
        1,
        "said once"
    );
}

/// A run's host as a script: getRun's successive answers (the last repeats) and the answers to the commands, which
/// it records.
struct Scripted {
    runs: std::cell::RefCell<std::collections::VecDeque<serde_json::Value>>,
    replies: std::cell::RefCell<
        std::collections::VecDeque<Result<serde_json::Value, crate::client::Failure>>,
    >,
    sent: std::cell::RefCell<Vec<serde_json::Value>>,
}

impl Scripted {
    fn new(
        runs: Vec<serde_json::Value>,
        replies: Vec<Result<serde_json::Value, crate::client::Failure>>,
    ) -> Scripted {
        Scripted {
            runs: std::cell::RefCell::new(runs.into()),
            replies: std::cell::RefCell::new(replies.into()),
            sent: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl super::Port for Scripted {
    fn run(&self) -> Result<Option<serde_json::Value>, crate::client::Failure> {
        let mut runs = self.runs.borrow_mut();
        Ok(if runs.len() > 1 {
            runs.pop_front()
        } else {
            runs.front().cloned()
        })
    }

    fn submit(
        &self,
        command: serde_json::Value,
    ) -> Result<serde_json::Value, crate::client::Failure> {
        self.sent.borrow_mut().push(command);
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Err(crate::client::Failure::unreachable("no more replies")))
    }
}

fn refused(status: u16, code: &str, details: serde_json::Value) -> crate::client::Failure {
    crate::client::Failure {
        status: Some(status),
        details,
        ..crate::client::Failure::new(code, format!("{code} said"), 1)
    }
}

#[test]
fn an_input_to_an_incomplete_run_resumes_it_after_and_a_refused_resume_names_the_stop() {
    // Decisions 13 and 16 (the same as `--resume`): SendInput{text, target_role: null, REPLY} at the run's revision,
    // then, the run being INCOMPLETE, ResumeRun at the revision the input left; a resume refused because the stop
    // still holds is said with that stop.
    let port = Scripted::new(
        vec![serde_json::json!({"run_id": "R", "state": "INCOMPLETE", "revision": 4})],
        vec![
            Ok(
                serde_json::json!({"command_id": "c1", "run_id": "R", "revision": 5, "status": "ACCEPTED"}),
            ),
            Err(refused(
                409,
                "ILLEGAL_TRANSITION",
                serde_json::json!({"state": "INCOMPLETE", "stop": "deadline"}),
            )),
        ],
    );
    let sent = super::input(&port, "R", "继续");
    let commands = port.sent.borrow();
    assert_eq!(commands.len(), 2, "{commands:#?}");
    assert_eq!(
        (
            &commands[0]["kind"],
            &commands[0]["expected_revision"],
            &commands[0]["run_id"],
            &commands[0]["payload"]
        ),
        (
            &serde_json::json!("SendInput"),
            &serde_json::json!(4),
            &serde_json::json!("R"),
            &serde_json::json!({"text": "继续", "target_role": null, "input_kind": "REPLY"})
        )
    );
    assert_eq!(
        (&commands[1]["kind"], &commands[1]["expected_revision"]),
        (&serde_json::json!("ResumeRun"), &serde_json::json!(5))
    );
    assert_eq!(sent.awaiting.as_deref(), Some("c1"));
    assert!(
        sent.said
            .iter()
            .any(|s| s.contains("未恢复") && s.contains("deadline")),
        "{:?}",
        sent.said
    );
}

#[test]
fn an_input_to_a_working_run_is_sent_alone_and_again_at_a_fresh_revision() {
    let port = Scripted::new(
        vec![
            serde_json::json!({"run_id": "R", "state": "RUNNING", "revision": 2}),
            serde_json::json!({"run_id": "R", "state": "RUNNING", "revision": 3}),
        ],
        vec![
            Err(refused(409, "STALE_REVISION", serde_json::Value::Null)),
            Ok(
                serde_json::json!({"command_id": "c2", "run_id": "R", "revision": 4, "status": "ACCEPTED"}),
            ),
        ],
    );
    let sent = super::input(&port, "R", "x");
    let commands = port.sent.borrow();
    let revisions: Vec<(&serde_json::Value, &serde_json::Value)> = commands
        .iter()
        .map(|c| (&c["kind"], &c["expected_revision"]))
        .collect();
    assert_eq!(
        revisions,
        [
            (&serde_json::json!("SendInput"), &serde_json::json!(2)),
            (&serde_json::json!("SendInput"), &serde_json::json!(3))
        ]
    );
    assert_eq!(sent.awaiting.as_deref(), Some("c2"));
    assert!(sent.said.is_empty(), "{:?}", sent.said);
}

#[test]
fn a_refused_input_is_said_with_its_code_and_nothing_follows() {
    let port = Scripted::new(
        vec![serde_json::json!({"run_id": "R", "state": "INCOMPLETE", "revision": 2})],
        vec![Err(refused(
            422,
            "CAPABILITY_UNSUPPORTED",
            serde_json::Value::Null,
        ))],
    );
    let sent = super::input(&port, "R", "x");
    assert_eq!(
        port.sent.borrow().len(),
        1,
        "no ResumeRun after a refused input"
    );
    assert_eq!(sent.awaiting, None);
    assert!(
        sent.said
            .iter()
            .any(|s| s.contains("CAPABILITY_UNSUPPORTED")),
        "{:?}",
        sent.said
    );
}

#[test]
fn test_034_03_m3b07_tui_preserves_source_failure_code() {
    // Mock host port after the product client's retry budget: the message bar must retain the source diagnosis.
    let port = Scripted::new(
        vec![serde_json::json!({"run_id":"R","state":"INCOMPLETE","revision":2})],
        vec![Err(refused(
            503,
            "SPEC_SOURCE_UNAVAILABLE",
            serde_json::Value::Null,
        ))],
    );
    let sent = super::input(&port, "R", "approve");
    assert_eq!(
        port.sent.borrow().len(),
        1,
        "a failed approval cannot resume the run"
    );
    assert_eq!(sent.awaiting, None);
    assert!(
        sent.said
            .iter()
            .any(|s| s.contains("SPEC_SOURCE_UNAVAILABLE")),
        "{:?}",
        sent.said
    );
}

/// A host that answers `/healthz` and serves one event stream of `events` (SSE blocks), then keeps it open; how many
/// event streams were asked for. Named by the project's `host.json`, so a link that looks for its host again finds
/// this one (never starts one).
fn sse_host(
    project: &std::path::Path,
    socket: &std::path::Path,
    events: &'static [&'static str],
) -> crate::client::tests::R<std::sync::Arc<std::sync::atomic::AtomicUsize>> {
    use std::io::{BufRead as _, Write as _};
    let listener = std::os::unix::net::UnixListener::bind(socket)?;
    std::fs::create_dir_all(project.join(".hoh"))?;
    std::fs::write(
        project.join(".hoh/host.json"),
        serde_json::json!({"pid": std::process::id(), "socket": socket, "token": "t"}).to_string(),
    )?;
    let streams = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = streams.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let counted = counted.clone();
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(&stream);
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let mut out = &stream;
                if first.contains("/healthz") {
                    let _ = out.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                    return;
                }
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = out.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                );
                for block in events {
                    let _ = write!(out, "{:x}\r\n{block}\r\n", block.len());
                }
                let _ = out.flush();
                std::thread::sleep(std::time::Duration::from_secs(5));
            });
        }
    });
    Ok(streams)
}

#[test]
fn an_event_the_link_cannot_read_is_said_with_its_id_and_nothing_after_it_is_followed()
-> crate::client::tests::R {
    // docs/adr/ADR-031.md decision 10, in the TUI: an event whose data does not parse is never skipped silently; the
    // message bar names its SSE id, and the link follows no further (no event after it, no new stream).
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    let socket = dir.path().join("s");
    let streams = sse_host(
        &project,
        &socket,
        &[
            "id: 1\ndata: {\"seq\":1,\"run_id\":\"R\",\"kind\":\"task.created\",\"payload\":{}}\n\n",
            "id: 2\ndata: {\"seq\":2,\"run_id\":\n\n",
            "id: 3\ndata: {\"seq\":3,\"run_id\":\"R\",\"kind\":\"task.ready\",\"payload\":{}}\n\n",
        ],
    )?;
    let conn = super::Conn::new(
        &project,
        crate::client::HostInfo {
            pid: std::process::id(),
            socket: socket.clone(),
            token: "t".to_owned(),
        },
    );
    let link = conn.resume("R", false, 5);
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    let said = |app: &App| {
        screen(app, 100, 20)
            .iter()
            .any(|r| r.contains("事件 2 的数据无法解析"))
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !said(&app) && std::time::Instant::now() < end {
        super::take_events(&mut app, &link);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let rows = screen(&app, 100, 20);
    assert!(said(&app), "{rows:#?}");
    // Nothing after it: event 3 is not shown, and the link asks for no new stream.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    super::take_events(&mut app, &link);
    let rows = screen(&app, 100, 20);
    assert!(
        rows.iter().any(|r| r.contains("#1 task.created")),
        "{rows:#?}"
    );
    assert!(!rows.iter().any(|r| r.contains("task.ready")), "{rows:#?}");
    assert!(
        rows.last().is_some_and(|r| r.contains("事件 1 · #1")),
        "{rows:#?}"
    );
    assert_eq!(streams.load(std::sync::atomic::Ordering::SeqCst), 1);
    drop(link);
    Ok(())
}

#[test]
fn the_status_bar_says_that_enter_sends() {
    // Decision 13: Enter sends (StartRun unattached, SendInput attached), so the hint says so, not that it only records.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    for state in ["unattached", "attached"] {
        let bar = status(&app, 10);
        assert!(bar.contains("Enter 发送"), "{state}: {bar:?}");
        assert!(!bar.contains("Enter 记录"), "{state}: {bar:?}");
        app.attach("R", "RUNNING");
    }
}

#[test]
fn test_047_02_settings_diff_restore_and_cancel() {
    let dir = tempfile::Builder::new()
        .prefix("m3t03-settings-")
        .tempdir()
        .unwrap();
    let path = dir.path().join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "custom developer\n").unwrap();
    let mut app = open_app(dir.path());
    app.attach("R", "RUNNING");
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 110, 30).join("\n");
    assert!(shown.contains("设置：developer"), "{shown}");
    assert!(shown.contains("--- builtin"), "{shown}");
    assert!(shown.contains("+++ project"), "{shown}");
    assert!(
        app.take_requests().is_empty(),
        "settings is local even when attached"
    );
    app.key(key(KeyCode::Esc));
    assert!(path.exists(), "closing settings never restores");
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Char('r')));
    assert!(!path.exists(), "restore deletes the project override");
    assert!(screen(&app, 110, 30).join("\n").contains("已恢复默认"));
}

#[test]
fn test_047_02_restore_says_when_nothing_was_deleted_and_drops_the_override_diff() {
    // M3G-01: Ok(false) is not "the project override was deleted", and a real delete
    // recomputes the diff so the removed override is no longer shown.
    let dir = tempfile::Builder::new()
        .prefix("m3t03-settings-none-")
        .tempdir()
        .unwrap();
    let mut app = open_app(dir.path());
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Char('r')));
    let shown = screen(&app, 110, 30).join("\n");
    assert!(
        !shown.contains("project 覆盖已删除"),
        "nothing was deleted: {shown}"
    );
    assert!(shown.contains("没有 project 覆盖可删除"), "{shown}");

    let path = dir.path().join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "custom developer\n").unwrap();
    let mut app = open_app(dir.path());
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Char('r')));
    let shown = screen(&app, 110, 30).join("\n");
    assert!(!path.exists());
    assert!(shown.contains("已恢复默认"), "{shown}");
    assert!(
        !shown.contains("custom developer"),
        "diff must be recomputed after the delete: {shown}"
    );
    assert!(!shown.contains("+++ project"), "{shown}");
}

#[test]
fn test_047_03_settings_exposes_drift_and_both_diffs() {
    let dir = tempfile::Builder::new()
        .prefix("m3t03-drift-ui-")
        .tempdir()
        .unwrap();
    let mut old = hoh_core::resource_bundle::Bundle::current();
    old.insert_file(
        "resources/prompts/developer.md".to_owned(),
        "old developer\n".to_owned(),
    );
    hoh_core::prompt_files::save_override_based_on(
        dir.path(),
        ".hoh/prompts/developer.md",
        "custom\n",
        "developer",
        &old,
    )
    .unwrap();
    let mut app = open_app(dir.path());
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 120, 400).join("\n");
    assert!(shown.contains("漂移"), "{shown}");
    assert!(shown.contains("--- old-builtin"));
    assert!(shown.contains("+++ new-builtin"));
    assert!(shown.contains("+++ override"));
}

#[test]
fn test_047_03_settings_drift_follows_the_injected_bundle() {
    // M3G-54: an override saved against the host bundle is not drift when settings uses that bundle.
    let dir = tempfile::Builder::new()
        .prefix("m3t03-drift-host-")
        .tempdir()
        .unwrap();
    let mut host = hoh_core::resource_bundle::Bundle::current();
    host.insert_file(
        "resources/prompts/developer.md".to_owned(),
        "host developer\n".to_owned(),
    );
    hoh_core::prompt_files::save_override_based_on(
        dir.path(),
        ".hoh/prompts/developer.md",
        "custom\n",
        "developer",
        &host,
    )
    .unwrap();
    let mut app = open_app(dir.path());
    app.set_resource_bundle(host);
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 120, 400).join("\n");
    assert!(
        !shown.contains("漂移"),
        "injected bundle matches the saved base: {shown}"
    );
    assert!(shown.contains("-host developer"), "{shown}");
    assert!(shown.contains("+custom"), "{shown}");
}

#[test]
fn test_047_02_settings_noop_restore_reloads_externally_deleted_override() {
    let dir = tempfile::Builder::new()
        .prefix("m3low-c-noop-")
        .tempdir()
        .unwrap();
    let path = dir.path().join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "external delete sentinel\n").unwrap();
    let mut app = open_app(dir.path());
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    assert!(
        screen(&app, 120, 400)
            .join("\n")
            .contains("+external delete sentinel")
    );
    std::fs::remove_file(&path).unwrap();
    app.key(key(KeyCode::Char('r')));
    let shown = screen(&app, 120, 400).join("\n");
    assert!(shown.contains("没有 project 覆盖可删除"), "{shown}");
    assert!(!shown.contains("+++ project"), "{shown}");
    assert!(!shown.contains("external delete sentinel"), "{shown}");
}

#[test]
fn test_047_02_settings_restore_keeps_injected_builtin_diff_base() {
    let dir = tempfile::Builder::new()
        .prefix("m3low-c-settings-")
        .tempdir()
        .unwrap();
    let project = dir.path().join(".hoh/prompts/developer.md");
    let run = dir.path().join(".hoh/runs/R/prompts/developer.md");
    for (path, text) in [(&project, "project override\n"), (&run, "run override\n")] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut host = hoh_core::resource_bundle::Bundle::current();
    host.insert_file(
        "resources/prompts/developer.md",
        "HOST_CUSTOM_BUILTIN_SENTINEL\n",
    );
    let mut app = open_app(dir.path());
    app.set_resource_bundle(host);
    app.attach("R", "RUNNING");
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Char('r')));
    let shown = screen(&app, 120, 400).join("\n");
    assert!(!project.exists());
    assert!(shown.contains("+++ run"), "{shown}");
    // Main diff, before any drift report, must use the injected old-side bytes.
    let main_diff = shown.split("覆盖漂移：").next().unwrap();
    assert!(
        main_diff.contains("-HOST_CUSTOM_BUILTIN_SENTINEL"),
        "{shown}"
    );
    assert!(main_diff.contains("+run override"), "{shown}");
}

#[test]
fn unattached_modes_are_local_and_slashes_never_become_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = open_app(dir.path());
    typed(&mut app, "/plan");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.mode(), "PLAN");
    assert!(app.take_requests().is_empty());
    app.key(key(KeyCode::BackTab));
    assert_eq!(app.mode(), "BUILD");
    typed(&mut app, "/auto");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.mode(), "AUTO");
    assert_eq!(mode_of(dir.path()), "AUTO", "project default is untouched");
    app.attach("R", "RUNNING");
    for command in ["/plan", "/build", "/auto"] {
        typed(&mut app, command);
        app.key(key(KeyCode::Enter));
        let requests = app.take_requests();
        assert_eq!(requests.len(), 1);
        assert!(
            !matches!(requests[0], Request::Input(_)),
            "HoH command was forwarded: {requests:?}"
        );
    }
    typed(&mut app, "/unknown-mode-command");
    app.key(key(KeyCode::Enter));
    assert!(app.take_requests().is_empty());
    assert!(screen(&app, 120, 30).iter().any(|r| r.contains("未知命令")));
}

/// M4A-001. More input states than a 120×24 body (21 rows) must not cover the newest message
/// or a command error. The input list is bounded; those two lines stay on screen.
#[test]
fn m4a_001_latest_message_and_command_error_stay_visible_past_a_screen_of_inputs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    for seq in 1..=40 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": "input.queued",
            "payload": {
                "input_id": format!("input-{seq:02}"),
                "to": "QUEUED",
                "target_role": "commander",
                "role_epoch": 1
            }
        }));
    }
    app.say("LATEST_COMMANDER_RESPONSE".into());
    typed(&mut app, "/missing-command");
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("LATEST_COMMANDER_RESPONSE"),
        "latest message is not on screen:\n{shown}"
    );
    assert!(
        shown.contains("你：/missing-command"),
        "the submitted line is not on screen:\n{shown}"
    );
    assert!(
        shown.contains("未知命令"),
        "command error is not on screen:\n{shown}"
    );
}

/// M4A-002. The slash menu is painted over Team, so the menu owns Enter.
/// `/plan` then Enter submits SetMode and does not focus a member.
#[test]
fn test_007_01_slash_over_team_owns_enter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    app.key(ctrl('p'));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let opened = screen(&app, 120, 24).join("\n");
    assert!(opened.contains("团队"), "{opened}");
    typed(&mut app, "/plan");
    let menu = screen(&app, 120, 24).join("\n");
    assert!(menu.contains("Enter 执行"), "{menu}");
    app.key(key(KeyCode::Enter));
    let requests = app.take_requests();
    assert!(
        matches!(requests.first(), Some(Request::SetMode(mode)) if mode == "PLAN"),
        "Enter must run SetMode, got {requests:?}"
    );
    let after = screen(&app, 120, 24).join("\n");
    assert!(
        !after.contains("聚焦内容为空"),
        "Enter focused a member instead of SetMode:\n{after}"
    );
}

#[test]
fn top_bar_follows_the_attached_runs_mode_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = open_app(dir.path());
    app.attach("R", "RUNNING");
    app.event(&serde_json::json!({"seq":1, "kind":"run.mode_changed", "payload":{"from":"AUTO", "to":"PLAN"}}));
    assert!(screen(&app, 120, 30)[0].contains("模式 PLAN"));
}

#[test]
fn a_key_batch_keeps_start_mode_and_ordered_cycles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = open_app(dir.path());
    for line in ["/plan", "goal", "/auto"] {
        typed(&mut app, line);
        app.key(key(KeyCode::Enter));
    }
    app.key(key(KeyCode::BackTab));
    app.key(key(KeyCode::BackTab));
    // `/plan` sets the local mode. `goal` starts a run and holds the editor. `/auto` is
    // typed into that draft and its Enter is not a second command (ADR-041 S4 decision 35).
    // BackTab still cycles because the start is queued.
    assert_eq!(app.editor_text(), "goal/auto");
    assert_eq!(
        app.take_requests(),
        [
            Request::Start {
                goal: "goal".to_owned(),
                mode: "PLAN".to_owned()
            },
            Request::CycleMode,
            Request::CycleMode,
        ]
    );
}

#[test]
fn status_counts_the_hosts_trace_and_computes_nothing() {
    use super::app::trace_summary;
    use serde_json::json;
    assert_eq!(trace_summary(&serde_json::Value::Null), None);
    let trace =
        json!({"spec_revision": 2, "broken": [{"node": "test"}], "orphan": [{}, {}], "stale": []});
    assert_eq!(
        trace_summary(&trace).as_deref(),
        Some("追踪 · 规格修订 2 · broken 1 · orphan 2 · stale 0")
    );
}

#[test]
fn test_008_03_questions_survive_projection_and_require_explicit_selection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED", "projection":{
        "mode":"PLAN", "questions":[{"question_id":"Q-one", "text":"请选择发布方式",
        "choices":[{"choice_id":"first","label":"第一种方式"},
                   {"choice_id":"second","label":"第二种方式"}]}]}}));
    let shown = screen(&app, 100, 24).join("\n");
    assert!(shown.contains("请选择发布方式"), "{shown}");
    assert!(
        shown.contains("第一种方式") && shown.contains("第二种方式"),
        "{shown}"
    );
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_requests().is_empty(),
        "empty Enter must not approve"
    );
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        vec![Request::Answer {
            question_id: "Q-one".into(),
            choice: "second".into()
        }]
    );
    app.key(key(KeyCode::Tab));
    app.projection(&serde_json::json!({"projection":{"questions":[]}}));
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_requests().is_empty(),
        "replaced questions cannot be answered"
    );
}

#[test]
fn test_008_03_s8_reject_requests_a_note_before_answering() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{"question_id":"Q","reason":"spec_approval","text":"批准草稿","choices":[{"choice_id":"approve","label":"批准"},{"choice_id":"reject","label":"退回修改"}]}]}}));
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_requests().is_empty(),
        "reject must wait for the user's note"
    );
    assert!(screen(&app, 100, 24).join("\n").contains("修改意见"));
    app.key(key(KeyCode::Enter));
    assert!(app.take_requests().is_empty(), "empty note must not submit");
    typed(&mut app, "补充边界条件");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        vec![Request::RejectDraft {
            question_id: "Q".into(),
            note: "补充边界条件".into()
        }]
    );
}

/// A notice flood must not push the question block off Compact or Standard. A 1×1 frame stays `!`.
#[test]
fn questions_stay_visible_in_every_size_class() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED", "projection":{
        "mode":"PLAN", "questions":[{"question_id":"Q-one", "text":"请选择发布方式",
        "choices":[{"choice_id":"first","label":"第一种方式"},
                   {"choice_id":"second","label":"第二种方式"}]}]}}));
    for index in 0..40 {
        app.say(format!("flood {index}"));
    }
    for (width, height) in [(40, 8), (80, 12), (120, 24)] {
        let shown = screen(&app, width, height).join("\n");
        assert!(
            shown.contains("请选择发布方式") && shown.contains("第一种方式"),
            "{width}x{height}\n{shown}"
        );
    }
    assert_eq!(screen(&app, 1, 1).join("\n"), "!");
}

/// M4A-050. A reserved question must not push the wrapped head past one PageUp.
#[test]
fn page_up_reaches_a_wrapped_head_while_a_question_is_reserved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"BUILD","questions":[{
        "question_id":"Q","reason":"no_spec",
        "text":"项目还没有已批准的规格。答复 draft：HoH 先只读地了解项目，再由 Plan 起草规格并请你批准，批准之前不改产品代码；项目有了已批准的规格之后，也可以答复 adopt 采用它。",
        "choices":[
            {"choice_id":"adopt","label":"采用项目已批准的规格"},
            {"choice_id":"draft","label":"由 Plan 起草规格并请我批准"}
        ]
    }]}}));
    for seq in 1..=30 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": "input.queued",
            "payload": {
                "input_id": format!("input-{seq:02}"),
                "to": "QUEUED",
                "target_role": "commander",
                "role_epoch": 1
            }
        }));
    }
    typed(&mut app, &format!("OLD_HEAD{}", "x".repeat(3000)));
    app.key(key(KeyCode::Enter));
    let _ = app.take_requests();
    typed(&mut app, "/nope");
    app.key(key(KeyCode::Enter));
    let _ = app.take_requests();
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("未知命令")
            && shown.contains("问题：")
            && shown.contains("Tab 选择答复")
            && !shown.contains("OLD_HEAD"),
        "follow view:\n{shown}"
    );
    // A live attach keeps delivering short events after that frame. They must
    // not hand the input rows back and push the wrapped head past one PageUp.
    for seq in 31..=38 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": "public.message",
            "payload": {"text": "later"}
        }));
    }
    let mut found_at = None;
    for step in 1..=6 {
        app.key(key(KeyCode::PageUp));
        let older = screen(&app, 120, 24).join("\n");
        if older.contains("OLD_HEAD") {
            found_at = Some(step);
            break;
        }
    }
    assert_eq!(
        found_at,
        Some(1),
        "OLD_HEAD first appeared after {found_at:?} PageUps"
    );
}

/// M4T02P-001. A notice at least twice the body height must not spend the input-row
/// budget. After it settles, the follow view at 120×24, 80×12 and 40×8 still shows
/// an input state row. 6000 ASCII cells wrap past twice the body at each of those
/// widths (50 / 75 / 150 lines against bodies of 21 / 9 / 5).
#[test]
fn a_notice_taller_than_two_body_pages_keeps_an_input_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    let queued = |seq: i64| {
        serde_json::json!({
            "seq": seq,
            "kind": "input.queued",
            "payload": {
                "input_id": format!("input-{seq:02}"),
                "to": "QUEUED",
                "target_role": "commander",
                "role_epoch": 1
            }
        })
    };
    for seq in 1..=30 {
        app.event(&queued(seq));
    }
    typed(&mut app, "q");
    app.key(key(KeyCode::Enter));
    let bound = app.take_bound_requests();
    app.outcome(
        &bound[0].0,
        Outcome::answer(format!("Commander：{}", "y".repeat(6000))),
    );
    typed(&mut app, "q2");
    app.key(key(KeyCode::Enter));
    let bound = app.take_bound_requests();
    app.outcome(&bound[0].0, Outcome::answer("ok".to_owned()));
    for seq in 31..=40 {
        app.event(&queued(seq));
    }
    for (width, height) in [(120u16, 24u16), (80, 12), (40, 8)] {
        let shown = screen(&app, width, height).join("\n");
        assert!(
            shown.contains("输入 input-"),
            "{width}x{height}: the input state row left the follow view\n{shown}"
        );
    }
    // The long notice is still inside the last two pages. A question that holds
    // rows may shrink the input share, but not to zero.
    app.projection(&serde_json::json!({"state":"RUNNING","projection":{"mode":"PLAN","questions":[{
        "question_id":"Q","text":"发布方式",
        "choices":[{"choice_id":"first","label":"第一种"},{"choice_id":"second","label":"第二种"}]
    }]}}));
    let with_question = screen(&app, 120, 24).join("\n");
    assert!(
        with_question.contains("输入 input-"),
        "a reserved question dropped the input row\n{with_question}"
    );
    // Forty one-line notices push that answer above the two-page window. The
    // cap must not keep using it, so the follow view shows more than the floor.
    for n in 0..40 {
        app.say(format!("later-{n:02}"));
    }
    let later = screen(&app, 120, 24).join("\n");
    let inputs = later.matches("输入 input-").count();
    assert!(
        inputs >= 2,
        "a notice outside the two-page window still left only {inputs} input row(s)\n{later}"
    );
}

/// M4T02P-004. RejectNote owns Esc. Esc cancels the note, so the next Enter does not
/// submit it.
#[test]
fn reject_note_owns_esc() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{"question_id":"Q","reason":"spec_approval","text":"批准草稿","choices":[{"choice_id":"approve","label":"批准"},{"choice_id":"reject","label":"退回修改"}]}]}}));
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    typed(&mut app, "不要");
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Enter));
    let requests = app.take_requests();
    assert!(
        !requests
            .iter()
            .any(|item| matches!(item, Request::RejectDraft { .. })),
        "Esc must cancel the note before Enter, got {requests:?}"
    );
}

/// M4T02P-004. `/status` writes the host trace into the exchange. Counting the trace
/// value alone does not cover this wiring.
#[test]
fn status_command_wires_the_projection_trace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "revision": 4,
        "projection": {
            "mode": "AUTO",
            "trace": {
                "spec_revision": 2,
                "broken": [{"node": "test"}],
                "orphan": [{}, {}],
                "stale": []
            }
        }
    }));
    typed(&mut app, "/status");
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("追踪 · 规格修订 2 · broken 1 · orphan 2 · stale 0"),
        "{shown}"
    );
}

/// M4T02P-004. A `question.*` event asks the loop to refresh the projection.
/// A public message does not.
#[test]
fn a_question_event_asks_for_a_projection_refresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    let refresh = app.event(&serde_json::json!({
        "seq": 1,
        "kind": "question.asked",
        "payload": {"question_id": "Q"}
    }));
    assert!(refresh, "question.asked must refresh the projection");
    let quiet = app.event(&serde_json::json!({
        "seq": 2,
        "kind": "public.message",
        "payload": {"text": "hello"}
    }));
    assert!(!quiet, "a public message is not a projection refresh");
}

/// RejectNote owns Enter, including a note that starts with `/`. Slash must not take that key.
#[test]
fn reject_note_owns_enter_even_when_the_note_starts_with_a_slash() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{"question_id":"Q","reason":"spec_approval","text":"批准草稿","choices":[{"choice_id":"approve","label":"批准"},{"choice_id":"reject","label":"退回修改"}]}]}}));
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    typed(&mut app, "/plan");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        vec![Request::RejectDraft {
            question_id: "Q".into(),
            note: "/plan".into()
        }]
    );
}

/// DC-M4T02. Draw order and key ownership come from one stack: the layer opened last is the one
/// on screen and the one that receives the probe key. A covered layer keeps neither.
#[test]
fn test_dc_m4t02_draw_order_equals_key_order_for_every_layer_combination() {
    fn shown(app: &App) -> String {
        screen(app, 120, 24).join("\n")
    }
    fn open_item(app: &mut App, downs: usize) {
        app.key(ctrl('p'));
        for _ in 0..downs {
            app.key(key(KeyCode::Down));
        }
        app.key(key(KeyCode::Enter));
    }
    fn list_two(app: &mut App) {
        app.list(&[
            listed("bbbbbbbb-2", "PAUSED", "2026-11-02T00:00:00Z"),
            listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z"),
        ]);
    }
    let mut failures = Vec::new();
    let mut fail = |name: &str, detail: String| failures.push(format!("{name}: {detail}"));

    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "/");
    let slash = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !slash.contains("命令 ·") || !moved.contains("> /build") || moved.contains("团队 ·") {
        fail(
            "slash",
            format!("slash does not own Down\nbefore:\n{slash}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    app.key(ctrl('p'));
    let palette = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !palette.contains("命令面板") || !moved.contains("> 团队") || moved.contains("团队 ·")
    {
        fail(
            "palette",
            format!("palette does not own Down\nbefore:\n{palette}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    let team = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !team.contains("团队 ·") || !team.contains("> cto") || !moved.contains("> developer") {
        fail(
            "team",
            format!("team does not own Down\nbefore:\n{team}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    typed(&mut app, "/plan");
    let menu = shown(&app);
    app.key(key(KeyCode::Enter));
    let requests = app.take_requests();
    let after = shown(&app);
    if !menu.contains("Enter 执行")
        || menu.contains("团队 ·")
        || !matches!(requests.first(), Some(Request::SetMode(mode)) if mode == "PLAN")
        || after.contains("聚焦内容为空")
    {
        fail(
            "team+slash",
            format!("slash over team does not own Enter\n{menu}\n{requests:?}\n{after}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    list_two(&mut app);
    open_item(&mut app, 1);
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    let picker = shown(&app);
    if !picker.contains("选择 Run · Enter 附着") || picker.contains("团队 ·") {
        fail(
            "team+run-picker",
            format!("the run picker opened from Team is not the top layer:\n{picker}"),
        );
    } else {
        app.key(key(KeyCode::Down));
        let moved = shown(&app);
        app.take_requests();
        app.key(key(KeyCode::Enter));
        let requests = app.take_requests();
        if !moved.contains("> aaaaaaaa") || requests != [Request::Attach("aaaaaaaa-1".to_owned())] {
            fail(
                "team+run-picker",
                format!("the run picker does not own Down and Enter\n{moved}\n{requests:?}"),
            );
        }
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    app.key(key(KeyCode::Enter));
    let focus = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !focus.contains("选择聚焦") || focus.contains("团队 ·") || !moved.contains("> developer")
    {
        fail(
            "focus",
            format!("the focus picker does not own Down\nbefore:\n{focus}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    list_two(&mut app);
    open_item(&mut app, 1);
    app.key(key(KeyCode::Enter));
    typed(&mut app, "/resume");
    let menu = shown(&app);
    if !menu.contains("命令 ·") || menu.contains("选择聚焦") {
        fail(
            "focus+resume",
            format!("/resume from the focus picker did not open the slash menu:\n{menu}"),
        );
    } else {
        app.key(key(KeyCode::Enter));
        let picker = shown(&app);
        if !picker.contains("选择 Run · Enter 附着") || picker.contains("选择聚焦") {
            fail(
                "focus+resume",
                format!("the run picker is not above Focus:\n{picker}"),
            );
        } else {
            app.key(key(KeyCode::Down));
            let moved = shown(&app);
            app.take_requests();
            app.key(key(KeyCode::Enter));
            let requests = app.take_requests();
            if !moved.contains("> aaaaaaaa")
                || requests != [Request::Attach("aaaaaaaa-1".to_owned())]
            {
                fail(
                    "focus+resume",
                    format!("Focus kept Enter\n{moved}\n{requests:?}"),
                );
            }
        }
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 2);
    let focus = shown(&app);
    app.key(key(KeyCode::Esc));
    let back = shown(&app);
    if !focus.contains("选择聚焦") || !back.contains("团队 ·") || back.contains("选择聚焦")
    {
        fail(
            "focus-esc",
            format!("Esc did not restore Team under Focus\nbefore:\n{focus}\nafter:\n{back}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 4);
    let status = shown(&app);
    app.key(key(KeyCode::Esc));
    let back = shown(&app);
    if !status.contains("requirements unknown") || back.contains("requirements unknown") {
        fail(
            "status",
            format!("status does not own Esc\nbefore:\n{status}\nafter:\n{back}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!(["cto", "developer"]));
    typed(&mut app, "@claude 先写测试");
    app.key(key(KeyCode::Enter));
    let resolved = resolve_targets(&mut app);
    let target = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !resolved.is_empty()
        || !target.contains("选择目标职位")
        || !moved.contains("> developer")
        || moved.contains("> cto")
    {
        fail(
            "target",
            format!("the target picker does not own Down\n{resolved:?}\n{target}\n{moved}"),
        );
    }

    let mut app = App::open(dir.path());
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    let settings = shown(&app);
    app.key(key(KeyCode::Esc));
    let back = shown(&app);
    if !settings.contains("设置：") || back.contains("设置：") {
        fail(
            "settings",
            format!("settings does not own Esc\nbefore:\n{settings}\nafter:\n{back}"),
        );
    }

    let mut app = app_in(dir.path());
    app.key(ctrl('c'));
    let menu = shown(&app);
    app.key(key(KeyCode::Esc));
    let back = shown(&app);
    if !menu.contains("> 脱离") || back.contains("脱离") {
        fail(
            "detach",
            format!("the detach menu does not own Esc\nbefore:\n{menu}\nafter:\n{back}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    app.key(ctrl('c'));
    let menu = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !menu.contains("> 脱离") || !moved.contains("> 暂停") {
        fail(
            "team+detach",
            format!("Team kept Down over the detach menu\nbefore:\n{menu}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    list_two(&mut app);
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    app.key(ctrl('c'));
    let menu = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !menu.contains("> 脱离") || !moved.contains("> 暂停") {
        fail(
            "run-picker+detach",
            format!("the run picker kept Down over detach\nbefore:\n{menu}\nafter:\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    app.key(ctrl('p'));
    let palette = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !palette.contains("命令面板") || palette.contains("团队 ·") || !moved.contains("> 团队")
    {
        fail(
            "palette-over-team",
            format!("palette opened over Team does not own Down\n{palette}\n{moved}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    typed(&mut app, "/");
    let menu = shown(&app);
    app.key(key(KeyCode::Esc));
    let back = shown(&app);
    if !menu.contains("命令 ·") || menu.contains("团队 ·") || !back.contains("团队 ·") {
        fail(
            "slash-esc-restores-team",
            format!("Esc did not restore Team\nbefore:\n{menu}\nafter:\n{back}"),
        );
    }

    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_item(&mut app, 1);
    app.key(ctrl('r'));
    let search = shown(&app);
    app.key(key(KeyCode::Down));
    let moved = shown(&app);
    if !search.contains("反向搜索") || moved.contains("反向搜索") || !moved.contains("> developer")
    {
        fail(
            "team+search",
            format!(
                "search opened over Team does not take Down\nbefore:\n{search}\nafter:\n{moved}"
            ),
        );
    }

    // M4T02P-003. Question sits above Slash. With the menu open, Tab/Down/Enter
    // answers the question. Placing Question under Slash makes Enter run SetMode.
    let mut app = app_in(dir.path());
    app.attach("R", "BLOCKED");
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{
        "question_id":"Q","text":"请选择发布方式",
        "choices":[{"choice_id":"first","label":"第一种方式"},{"choice_id":"second","label":"第二种方式"}]
    }]}}));
    typed(&mut app, "/");
    let menu = shown(&app);
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let requests = app.take_requests();
    let answered = matches!(
        requests.first(),
        Some(Request::Answer { question_id, choice })
            if question_id == "Q" && choice == "second"
    );
    let set_mode = requests
        .iter()
        .any(|item| matches!(item, Request::SetMode(_)));
    if !menu.contains("命令 ·") || !answered || set_mode {
        fail(
            "question-above-slash",
            format!(
                "Tab/Down/Enter with the menu open did not answer\nmenu:\n{menu}\nrequests: {requests:?}"
            ),
        );
    }

    assert!(
        failures.is_empty(),
        "draw order and key order disagree:\n{}",
        failures.join("\n---\n")
    );
}

/// DC-M4T02c (M4A-150). Twenty-four events after `/qq` are later items. The user line and the
/// command error stay on a 120×24 screen because the exchange is reserved by identity.
#[test]
fn test_dc_m4t02c_events_after_qq_keep_the_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    app.paste("/qq");
    app.key(key(KeyCode::Enter));
    for seq in 1..=24 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": "input.queued",
            "payload": {
                "input_id": format!("queued-{seq}"),
                "to": "QUEUED",
                "target_role": "commander",
                "role_epoch": 1
            }
        }));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("你：/qq"),
        "the user line was pushed out by later events:\n{shown}"
    );
    assert!(
        shown.contains("未知命令"),
        "the command error was pushed out by later events:\n{shown}"
    );
}

/// DC-M4T02c (M4A-150). One long unknown command does not fit. The follow view keeps a one-line
/// summary, error title first, so both the title and the user line stay visible.
#[test]
fn test_dc_m4t02c_long_unknown_command_keeps_its_title() {
    for (width, height, len) in [(120u16, 24u16, 2600usize), (40, 8, 250)] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app_in(dir.path());
        app.paste(&format!("/{}", "q".repeat(len)));
        app.key(key(KeyCode::Enter));
        let shown = screen(&app, width, height).join("\n");
        assert!(
            shown.contains("你："),
            "{width}x{height}: the user line is not on screen:\n{shown}"
        );
        assert!(
            shown.contains("未知命令"),
            "{width}x{height}: the error title is not on screen:\n{shown}"
        );
    }
}

/// DC-M4T02c (M4A-151). The search layer draws its query in the compact size class. The no-match
/// state is on that same screen, not only after the terminal grows.
#[test]
fn test_dc_m4t02c_compact_search_draws_its_query() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    let _ = screen(&app, 40, 8);
    app.key(ctrl('r'));
    app.paste("NEEDLE");
    let shown = screen(&app, 40, 8).join("\n");
    assert!(
        shown.contains("反向搜索：NEEDLE"),
        "compact search did not draw the query:\n{shown}"
    );
    assert!(
        shown.contains("无匹配"),
        "compact search did not draw the miss:\n{shown}"
    );
    assert!(
        shown.contains("窗口过小") && shown.contains("输入 / Ctrl+C退出"),
        "compact chrome was replaced by the search layer:\n{shown}"
    );
}

/// DC-M4T02c (M4A-152). A 120×8 Focus frame paints the body at 120 columns. The scroll bound is
/// that same layout, so the first PageDown from the top moves the text.
#[test]
fn test_dc_m4t02c_focus_paging_uses_the_painted_width() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "projection": {
            "mode": "AUTO",
            "team": [{
                "role": "developer",
                "agent": "claude",
                "role_epoch": 1,
                "session_id": "S"
            }]
        }
    }));
    let _ = screen(&app, 120, 24);
    app.key(ctrl('p'));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Enter));
    for i in 0..20 {
        app.say(format!("message-{i:03} {}", "x".repeat(80)));
    }
    let _ = screen(&app, 120, 8);
    for _ in 0..30 {
        app.key(key(KeyCode::PageUp));
    }
    let top = screen(&app, 120, 8);
    let top_text = top.join("\n");
    assert!(
        top_text.contains("message-000"),
        "PageUp did not reach the first message:\n{top_text}"
    );
    app.key(key(KeyCode::PageDown));
    let next = screen(&app, 120, 8).join("\n");
    assert_ne!(
        top_text, next,
        "the first PageDown did not move; the scroll bound does not match the painted width:\n{top_text}"
    );
}

fn progress(seq: i64) -> serde_json::Value {
    serde_json::json!({"seq": seq, "kind": "task.progress", "payload": {}})
}

/// DC-M4T02d (M4A-203). A one-line summary keeps the answer. The user text yields first, so a
/// long submission does not cut the answer off the follow view.
#[test]
fn test_dc_m4t02d_summary_keeps_the_answer() {
    for (width, height, words) in [(120u16, 24u16, 600usize), (40, 8, 40)] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        for seq in 1..=30 {
            app.event(&progress(seq));
        }
        app.paste(&format!("LONGMSG {}", "word ".repeat(words)));
        app.key(key(KeyCode::Enter));
        let bound = app.take_bound_requests();
        let id = bound
            .first()
            .map(|(id, _)| id.clone())
            .expect("the submission queues an input");
        app.bind_command(&id, "cmd-1");
        app.event(&serde_json::json!({
            "seq": 31,
            "kind": "input.accepted",
            "payload": {"command_id": "cmd-1", "input_id": "i1"}
        }));
        app.event(&serde_json::json!({
            "seq": 32,
            "kind": "input.applied",
            "payload": {"input_id": "i1", "answer": "ANSWER-XYZ"}
        }));
        for seq in 33..=60 {
            app.event(&progress(seq));
        }
        let shown = screen(&app, width, height).join("\n");
        assert!(
            shown.contains("ANSWER-XYZ"),
            "{width}x{height}: the answer was cut out of the summary:\n{shown}"
        );
        assert!(
            shown.contains("你："),
            "{width}x{height}: the user line is not on screen:\n{shown}"
        );
    }
}

/// DC-M4T02d (M4A-204). An exchange that would occupy every body row is summarised, so PageUp
/// still reaches the older document. 40×8 has five body rows.
#[test]
fn test_dc_m4t02d_exact_fit_leaves_a_scroll_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    for i in 0..10 {
        app.say(format!("OLDER-{i:02}"));
    }
    app.paste(&format!("/{}", "q".repeat(36)));
    app.key(key(KeyCode::Enter));
    let first = screen(&app, 40, 8).join("\n");
    assert!(
        first.contains("未知命令"),
        "the command error is not on the first screen:\n{first}"
    );
    let mut saw_older = false;
    for _ in 0..30 {
        app.key(key(KeyCode::PageUp));
        if screen(&app, 40, 8).join("\n").contains("OLDER-00") {
            saw_older = true;
            break;
        }
    }
    assert!(
        saw_older,
        "PageUp never reached the older rows; the exchange took every body row:\n{first}"
    );
}

/// DC-M4T02d (M4A-205). Compact Team still forwards a paste to the editor, and that editor row
/// is visible at 40×8. The assertion reads this size, not a later 120×24 frame.
#[test]
fn test_dc_m4t02d_compact_team_paste_is_visible() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let _ = screen(&app, 120, 24);
    app.key(ctrl('p'));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let _ = screen(&app, 40, 8);
    app.paste("NEEDLE");
    let shown = screen(&app, 40, 8).join("\n");
    assert_eq!(app.editor_text(), "NEEDLE");
    assert!(
        shown.contains("NEEDLE"),
        "the paste is in the editor but not on the 40×8 screen:\n{shown}"
    );
    assert!(
        shown.contains("团队"),
        "the team layer is not drawn at 40×8:\n{shown}"
    );
}

/// DC-M4T02d (M4A-200). A SetMode refusal is the outcome of the `/plan` exchange, so later events
/// cannot push it off the reserved rows.
#[test]
fn test_dc_m4t02d_setmode_refusal_stays_with_the_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "/plan");
    app.key(key(KeyCode::Enter));
    let bound = app.take_bound_requests();
    let (id, request) = bound.first().expect("SetMode").clone();
    assert!(
        matches!(request, Request::SetMode(ref mode) if mode == "PLAN"),
        "{request:?}"
    );
    app.outcome(
        &id,
        Outcome::error(
            "模式未切换",
            "模式未切换：STALE_REVISION：revision 7 is stale",
        ),
    );
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("你：/plan"), "{shown}");
    assert!(shown.contains("模式未切换"), "{shown}");
}

/// DC-M4T02d (M4A-200). An unknown target is the outcome of that submission.
#[test]
fn test_dc_m4t02d_unknown_target_stays_with_the_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "@nobody hi");
    app.key(key(KeyCode::Enter));
    let _ = resolve_targets(&mut app);
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("未知目标"), "{shown}");
    assert!(shown.contains("你："), "{shown}");
}

/// DC-M4T02d (M4A-201). Attaching clears the notice list and leaves the `/resume` exchange.
#[test]
fn test_dc_m4t02d_attach_keeps_the_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.list(&[listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z")]);
    typed(&mut app, "/help");
    app.key(key(KeyCode::Enter));
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Enter));
    let bound = app.take_bound_requests();
    let (id, request) = bound
        .iter()
        .find(|(_, request)| matches!(request, Request::Attach(_)))
        .cloned()
        .expect("attach");
    assert!(matches!(request, Request::Attach(run) if run == "aaaaaaaa-1"));
    app.attach("aaaaaaaa-1", "RUNNING");
    app.outcome(&id, Outcome::answer("已附着 Run aaaaaaaa-1"));
    for seq in 1..=30 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": format!("task.k{seq}"),
            "payload": {}
        }));
    }
    let rows = screen(&app, 120, 24);
    let shown = rows.join("\n");
    assert!(shown.contains("已附着"), "{shown}");
    assert!(shown.contains("你：/resume"), "{shown}");
    let body: Vec<&String> = rows.iter().skip(1).take(21).collect();
    assert!(
        body.last().is_none_or(|line| !line.contains("#3")),
        "the reserved row is a stale event:\n{shown}"
    );
}

/// DC-M4T02d (M4A-202). Each answer stays on the submission whose input id it names.
#[test]
fn test_dc_m4t02d_answers_bind_to_their_submission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "first question A");
    app.key(key(KeyCode::Enter));
    let id_a = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_a, "cmd-a");
    typed(&mut app, "second question B");
    app.key(key(KeyCode::Enter));
    let id_b = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_b, "cmd-b");
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-a", "input_id": "in-a"}
    }));
    app.event(&serde_json::json!({
        "seq": 2,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-b", "input_id": "in-b"}
    }));
    app.event(&serde_json::json!({
        "seq": 3,
        "kind": "input.applied",
        "payload": {"input_id": "in-a", "answer": "ANSWER-TO-A"}
    }));
    app.event(&serde_json::json!({
        "seq": 4,
        "kind": "input.applied",
        "payload": {"input_id": "in-b", "answer": "ANSWER-TO-B"}
    }));
    for seq in 5..=40 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("ANSWER-TO-B"), "{shown}");
    assert!(shown.contains("你：second"), "{shown}");
    assert!(
        !shown.contains("ANSWER-TO-A"),
        "the first answer was bound to the latest submission:\n{shown}"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "first question A");
    app.key(key(KeyCode::Enter));
    let id_a = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_a, "cmd-a");
    typed(&mut app, "second question B");
    app.key(key(KeyCode::Enter));
    let _ = app.take_bound_requests();
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-a", "input_id": "in-a"}
    }));
    app.event(&serde_json::json!({
        "seq": 2,
        "kind": "input.rejected",
        "payload": {"input_id": "in-a", "reason": "stale"}
    }));
    for seq in 3..=40 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("你：second"), "{shown}");
    assert!(
        !shown.contains("输入未应用"),
        "the first rejection landed on the second submission:\n{shown}"
    );
}

/// M4A-250. The acceptance receipt of a plain submission stays on that exchange after an
/// event flood. It is not a loose notice.
#[test]
fn test_m4a_250_accepted_receipt_stays_on_the_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "adopt plan A");
    app.key(key(KeyCode::Enter));
    // The product's order (fix3, M4T02S4-500): the draw thread binds the id before the POST,
    // then the worker's 202 opens the exchange. A `Bound` after the acceptance only records
    // an alias, so a bind after the 202 stand-in would leave nothing awaiting the receipt.
    let (id, _) = app.take_held_requests().into_iter().next().expect("input");
    app.bind_command(&id, "cmd-1");
    app.settle(&id, Fact::Accepted { command_id: None });
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-1", "input_id": "cmd-1/input", "question_id": "Q-1"}
    }));
    for seq in 2..=30 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("已答复 Q-1") && shown.contains("你：adopt plan A"),
        "{shown}"
    );
}

/// A receipt that arrives after its submission has settled stays on that exchange.
/// Writing it back quotes the user text, so the head of a wrapped message sits beside
/// the next command's error (the follow view of test_010_02).
#[test]
fn test_m4a_250_settled_receipt_does_not_restate_the_submission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, &format!("OLD_HEAD{}", "x".repeat(3000)));
    app.key(key(KeyCode::Enter));
    let id = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id, "cmd-long");
    typed(&mut app, "/nope");
    app.key(key(KeyCode::Enter));
    let _ = app.take_requests();
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-long", "input_id": "cmd-long/input"}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("未知命令"), "{shown}");
    assert!(
        !shown.contains("已排队") && !shown.contains("答复「"),
        "the settled receipt was written back onto the follow view:\n{shown}"
    );
}

/// M4A-251. A host intake rejection names only `child_id(command_id, "input")`, not the command.
/// The refusal stays on the submission, and that command is no longer awaiting.
#[test]
fn test_m4a_251_intake_rejection_binds_by_input_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "hello there");
    app.key(key(KeyCode::Enter));
    let id = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id, "cmd-hello");
    let input_id = hoh_core::ids::child_id("cmd-hello", "input");
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.rejected",
        "payload": {"input_id": input_id, "reason": "illegal_transition"}
    }));
    for seq in 2..=30 {
        app.event(&progress(seq));
    }
    app.event(&serde_json::json!({
        "seq": 31,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-hello"}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("输入未应用") && shown.contains("你：hello there"),
        "{shown}"
    );
    assert!(
        !shown.contains("已排队"),
        "the rejected command was still awaiting:\n{shown}"
    );
}

/// M4A-252. With no editor row (1×1, or a compact frame shorter than three rows) "/" must not
/// open a menu that drops the rest of the draft and submits item 0.
#[test]
fn test_m4a_252_slash_without_editor_submits_what_was_typed() {
    for (width, height, label) in [(1u16, 1u16, "1x1"), (40, 2, "40x2")] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let _ = screen(&app, width, height);
        typed(&mut app, "/build");
        let draft = app.editor_text().to_owned();
        app.key(key(KeyCode::Enter));
        let requests = app.take_requests();
        let draft_ok = draft == "/build";
        let request_ok = matches!(requests.as_slice(), [Request::SetMode(mode)] if mode == "BUILD");
        assert!(
            draft_ok && request_ok,
            "{label} draft={draft:?} requests={requests:?}"
        );
    }
}

/// M4A-253. A result that arrives after its exchange has settled names that submission.
/// B is answered first; A's later answer is not a bare line above B.
#[test]
fn test_m4a_253_late_answer_names_its_submission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "question A");
    app.key(key(KeyCode::Enter));
    let id_a = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_a, "cmd-a");
    typed(&mut app, "question B");
    app.key(key(KeyCode::Enter));
    let id_b = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_b, "cmd-b");
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-a", "input_id": "in-a"}
    }));
    app.event(&serde_json::json!({
        "seq": 2,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-b", "input_id": "in-b"}
    }));
    app.event(&serde_json::json!({
        "seq": 3,
        "kind": "input.applied",
        "payload": {"input_id": "in-b", "answer": "YES"}
    }));
    app.event(&serde_json::json!({
        "seq": 4,
        "kind": "input.applied",
        "payload": {"input_id": "in-a", "answer": "NO"}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("答复「question A」：Commander：NO"),
        "{shown}"
    );
    assert!(
        shown.contains("你：question B") && shown.contains("YES"),
        "{shown}"
    );
    for seq in 5..=30 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("你：question B") && shown.contains("YES"),
        "{shown}"
    );
}

/// A late answer names its submission with a short quote. The whole user text of a
/// wrapped message is not copied back into the follow view.
#[test]
fn test_m4a_253_late_answer_quotes_a_short_summary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, &format!("OLD_HEAD{}", "x".repeat(3000)));
    app.key(key(KeyCode::Enter));
    let id_a = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_a, "cmd-a");
    typed(&mut app, "question B");
    app.key(key(KeyCode::Enter));
    let _ = app.take_bound_requests();
    let input_id = hoh_core::ids::child_id("cmd-a", "input");
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.applied",
        "payload": {"input_id": input_id, "answer": "NO"}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("答复「") && shown.contains("…」：Commander：NO"),
        "{shown}"
    );
    assert!(
        !shown.contains(&format!("OLD_HEAD{}", "x".repeat(40))),
        "the late answer restated the submission:\n{shown}"
    );
}

/// M4A-254. Pause/Cancel from the Ctrl+C menu is a submission. The loop must not `say` the
/// host line, and `control` records it on its exchange through `outcome`. Since fix2 (DC-M4T02S4b
/// item 1) `control` hands the line to the one transition, `App::settle` with `Fact::Control`,
/// which opens the exchange and records through `outcome`: the same proof, one entry further in.
#[test]
fn test_m4a_254_control_is_not_a_plain_notice() {
    let tui_src = include_str!("../tui.rs");
    let fns = extract_functions(tui_src).expect("parse tui.rs");
    let event_loop = fn_named(&fns, "event_loop").expect("event_loop");
    assert!(
        !event_loop.interior.contains(".say("),
        "Pause/Cancel is recorded with say"
    );
    let control = fn_named(&fns, "control").expect("control");
    assert!(
        control.interior.contains(".settle(") && control.interior.contains("Fact::Control"),
        "control does not hand its line to the state machine"
    );
    assert!(
        !control.interior.contains(".say(") && !control.interior.contains("messages.push"),
        "control bypasses the state machine"
    );
    let app_fns = extract_functions(include_str!("app.rs")).expect("parse app.rs");
    let settle = fn_named(&app_fns, "settle").expect("settle");
    assert!(
        settle.interior.contains("Fact::Control { kind, line }")
            && settle.interior.contains("open_control(")
            && settle.interior.contains(".outcome("),
        "the Control transition does not open the exchange and record through outcome"
    );
}

/// M4A-254. A refused Pause stays on its own exchange after later events. The earlier submission
/// does not keep the reserved rows.
#[test]
fn test_m4a_254_pause_refusal_stays_on_its_exchange() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "keep going");
    app.key(key(KeyCode::Enter));
    let _ = app.take_bound_requests();
    let id = app.open_control("暂停");
    app.outcome(
        &id,
        Outcome::error(
            "PauseRun 未受理",
            "PauseRun 未受理：ILLEGAL_TRANSITION：busy",
        ),
    );
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("你：暂停"), "{shown}");
    assert!(shown.contains("未受理"), "{shown}");
}

/// DC-M4T02d. Submission, response and control paths call `outcome`. They do not call `say`
/// or push onto `messages`. A notice that answers no submission uses `note`.
#[test]
fn test_dc_m4t02d_source_pin_say_not_in_submission_paths() {
    let app_src = include_str!("app.rs");
    let tui_src = include_str!("../tui.rs");
    let app_fns = extract_functions(app_src).expect("parse app.rs");
    let tui_fns = extract_functions(tui_src).expect("parse tui.rs");
    let mut failures = Vec::new();
    for name in ["submit", "target", "information", "event", "send_to"] {
        match fn_named(&app_fns, name) {
            Some(item) => {
                if item.interior.contains(".say(") {
                    failures.push(format!("fn {name} calls say"));
                }
                if item.interior.contains("messages.push") {
                    failures.push(format!("fn {name} pushes messages"));
                }
            }
            None => failures.push(format!("fn {name} is missing")),
        }
    }
    for name in ["target", "information", "send_to"] {
        if let Some(item) = fn_named(&app_fns, name)
            && item.interior.contains("note(")
        {
            failures.push(format!("fn {name} records a notice"));
        }
    }
    // `target` reports its local refusals to the machine and writes nothing itself (fix3,
    // M4T02S4-600): the refusal's text is written in `settle` only.
    for name in ["submit", "information", "event", "send_to"] {
        match fn_named(&app_fns, name) {
            Some(item) if !item.interior.contains(".outcome(") => {
                failures.push(format!("fn {name} does not call outcome"));
            }
            Some(_) => {}
            None => {}
        }
    }
    if let Some(item) = fn_named(&app_fns, "target")
        && (!item.interior.contains(".settle(") || item.interior.contains(".outcome("))
    {
        failures.push("fn target does not go through settle alone".to_owned());
    }
    if let Some(item) = fn_named(&app_fns, "settle")
        && !item.interior.contains(".outcome(")
    {
        failures.push("fn settle does not write the machine's results".to_owned());
    }
    for name in [
        "perform",
        "resolve_target",
        "set_mode",
        "deliver_input",
        "answer_question",
    ] {
        match fn_named(&tui_fns, name) {
            Some(item) => {
                if item.interior.contains(".say(") {
                    failures.push(format!("fn {name} calls say"));
                }
                if item.interior.contains("messages.push") {
                    failures.push(format!("fn {name} pushes messages"));
                }
                if item.interior.contains("note(") {
                    failures.push(format!("fn {name} records a notice"));
                }
                // The target resolution reports facts to the machine only (fix3, M4T02S4-600):
                // a refusal's text is written by `settle`, never a second time by the caller.
                if name == "resolve_target" {
                    if !item.interior.contains(".settle(") || item.interior.contains(".outcome(") {
                        failures
                            .push("fn resolve_target does not go through settle alone".to_owned());
                    }
                } else if !item.interior.contains(".outcome(") {
                    failures.push(format!("fn {name} does not call outcome"));
                }
                // A draft submission's handlers go through the state machine (fix2).
                if matches!(name, "resolve_target" | "deliver_input")
                    && !item.interior.contains(".settle(")
                {
                    failures.push(format!("fn {name} does not call settle"));
                }
            }
            None => failures.push(format!("fn {name} is missing")),
        }
    }
    // `control` records through the one transition (fix2, DC-M4T02S4b item 1): see
    // `test_m4a_254_control_is_not_a_plain_notice` for its `settle` arm's `outcome`.
    match fn_named(&tui_fns, "control") {
        Some(item) => {
            if item.interior.contains(".say(") || item.interior.contains("messages.push") {
                failures.push("fn control says or pushes messages".to_owned());
            }
            if !item.interior.contains(".settle(") {
                failures.push("fn control does not call settle".to_owned());
            }
        }
        None => failures.push("fn control is missing".to_owned()),
    }
    match fn_named(&tui_fns, "event_loop") {
        Some(item) if item.interior.contains(".say(") => {
            failures.push("fn event_loop calls say".to_owned());
        }
        Some(_) => {}
        None => failures.push("fn event_loop is missing".to_owned()),
    }
    if app_src.contains("user_at") || app_src.contains("outcome_at") {
        failures.push("app.rs still indexes an exchange into the message list".to_owned());
    }
    assert!(
        failures.is_empty(),
        "submission paths:\n{}",
        failures.join("\n")
    );
}

/// DC-M4T02b (M4A-100..103) and DC-M4T02c (M4A-150..152). Every size class and every body prefix
/// goes through one layout, and every key or paste is owned by the top of the same stack. The
/// latest exchange stays on screen when the body has a row, including after an event flood, and
/// the search layer draws in the compact size class. Older runs stay reachable by scrolling.
#[test]
fn test_dc_m4t02b_body_and_stack_hold_for_every_branch() {
    const SIZES: [(u16, u16); 4] = [(1, 1), (40, 8), (80, 12), (120, 24)];
    let mut failures = Vec::new();

    for mix in [Mix::Runs, Mix::Inputs, Mix::Wrapped, Mix::InputsWrapped] {
        for &(width, height) in &SIZES {
            for overlay in [Overlay::None, Overlay::Search] {
                let (_keep, mut app) = prepare(mix);
                if overlay == Overlay::Search {
                    let _ = screen(&app, 120, 24);
                    app.key(ctrl('r'));
                }
                let shown = screen(&app, width, height).join("\n");
                let rows = body_rows(width, height);
                let name = format!("{mix:?}/{overlay:?}/{width}x{height}");
                if rows > 0 {
                    if !shown.contains("你：/qq") || !shown.contains("未知命令") {
                        failures.push(format!("{name}: newest dialogue is not on screen\n{shown}"));
                    }
                    if overlay == Overlay::Search && !shown.contains("反向搜索") {
                        failures.push(format!(
                            "{name}: the search layer draws nothing at this size\n{shown}"
                        ));
                    }
                    if matches!(mix, Mix::Wrapped | Mix::InputsWrapped)
                        && shown.contains("OLD_HEAD")
                    {
                        failures.push(format!(
                            "{name}: the older wrapped message is still in the follow view\n{shown}"
                        ));
                    }
                    if matches!(mix, Mix::Runs | Mix::Wrapped) {
                        let ids = run_numbers(&shown);
                        let decreasing = ids.windows(2).all(|pair| pair[0] > pair[1]);
                        if ids.is_empty() || !decreasing || !ids.contains(&0) || ids.contains(&24) {
                            failures.push(format!(
                                "{name}: run list is not the capped tail in order {ids:?}\n{shown}"
                            ));
                        }
                    }
                } else if !shown.starts_with('!') {
                    failures.push(format!("{name}: a 1×1 frame is not '!'\n{shown}"));
                }
                if is_compact(width, height)
                    && (!shown.contains("窗口过小")
                        || !shown.contains("输入 / Ctrl+C退出")
                        || shown.contains("host 已连接"))
                {
                    failures.push(format!("{name}: compact chrome is wrong\n{shown}"));
                }
                if rows > 0
                    && overlay == Overlay::None
                    && matches!(mix, Mix::Wrapped | Mix::InputsWrapped)
                {
                    let need_run = mix == Mix::Wrapped;
                    let mut saw_old = false;
                    let mut saw_run = !need_run;
                    for _ in 0..80 {
                        let page = screen(&app, width, height).join("\n");
                        saw_old |= page.contains("OLD_HEAD");
                        saw_run |= page.contains("run-24");
                        if saw_old && saw_run {
                            break;
                        }
                        app.key(key(KeyCode::PageUp));
                    }
                    if !saw_old || !saw_run {
                        failures.push(format!(
                            "{name}: PageUp did not reach the older rows (old={saw_old}, run={saw_run})"
                        ));
                    }
                    let mut back = false;
                    for _ in 0..80 {
                        app.key(key(KeyCode::PageDown));
                        let page = screen(&app, width, height).join("\n");
                        if page.contains("未知命令") && !page.contains("OLD_HEAD") {
                            back = true;
                            break;
                        }
                    }
                    if !back {
                        failures.push(format!(
                            "{name}: PageDown did not return to the command error"
                        ));
                    }
                }
            }
        }
    }

    for view in [StackView::Workspace, StackView::Team, StackView::Focus] {
        for overlay in [
            Overlay::None,
            Overlay::Search,
            Overlay::Slash,
            Overlay::Palette,
            Overlay::Status,
            Overlay::Detach,
            Overlay::RunPicker,
        ] {
            if view != StackView::Workspace && overlay == Overlay::RunPicker {
                continue;
            }
            if view == StackView::Workspace && overlay == Overlay::RunPicker {
                // The picker is also opened from Team below.
            }
            for &(width, height) in &SIZES {
                probe_stack(&mut failures, view, overlay, width, height);
            }
        }
    }
    for &(width, height) in &SIZES {
        probe_stack(
            &mut failures,
            StackView::Team,
            Overlay::RunPicker,
            width,
            height,
        );
        probe_target(&mut failures, width, height);
        probe_settings(&mut failures, width, height);
        probe_diagnosis(&mut failures, width, height);
    }
    probe_team_does_not_lose_ctrl_p_to_diagnosis(&mut failures);
    for &(width, height) in &SIZES {
        if body_rows(width, height) == 0 {
            continue;
        }
        probe_host_refusal(&mut failures, width, height);
        probe_unknown_target(&mut failures, width, height);
        probe_out_of_order_answers(&mut failures, width, height);
        probe_acceptance_receipt(&mut failures, width, height);
        probe_intake_rejection(&mut failures, width, height);
        probe_control_refusal(&mut failures, width, height);
        probe_attach_keeps_exchange(&mut failures, width, height);
        probe_exact_fit(&mut failures, width, height);
    }
    // M4T02P-002. Questions join the composition. A long question leaves the
    // latest exchange on screen at 40×8, 80×5 and 80×12, and PageUp reaches
    // the question head that the follow view does not show.
    probe_question_leaves_an_exchange_row(&mut failures);

    let names: Vec<String> = failures
        .iter()
        .map(|item| item.lines().next().unwrap_or(item).to_owned())
        .collect();
    assert!(
        failures.is_empty(),
        "{} DC-M4T02b failures (showing 40):\n{}\nNAMES:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n---\n"),
        names.join("\n")
    );
}

/// M4T02P-002. While an exchange exists, a question taller than the body still leaves that
/// exchange on screen. The question head is not in the follow view; PageUp scrolls to it
/// and the exchange stays.
fn probe_question_leaves_an_exchange_row(failures: &mut Vec<String>) {
    let text = format!("HEADMARK{}", "问".repeat(500));
    let question = serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{
        "question_id":"Q-long","text": text,
        "choices":[
            {"choice_id":"adopt","label":"采用项目已批准的规格"},
            {"choice_id":"draft","label":"由 Plan 起草规格并请我批准"}
        ]
    }]}});
    for (width, height) in [(40u16, 8u16), (80, 5), (80, 12)] {
        for kind in ["refusal", "command"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut app = app_in(dir.path());
            app.attach("R", "BLOCKED");
            app.projection(&question);
            let marker = if kind == "refusal" {
                app.key(key(KeyCode::Tab));
                app.key(key(KeyCode::Enter));
                let bound = app.take_bound_requests();
                if bound.is_empty() {
                    failures.push(format!(
                        "questions/{kind}/{width}x{height}: Tab+Enter did not answer"
                    ));
                    continue;
                }
                app.outcome(
                    &bound[0].0,
                    Outcome::error(
                        "答复未受理",
                        "答复未受理：STALE_REVISION：run revision 3 != 2",
                    ),
                );
                "答复未受理"
            } else {
                typed(&mut app, "/nope");
                app.key(key(KeyCode::Enter));
                let _ = app.take_requests();
                "未知命令"
            };
            let name = format!("questions/{kind}/{width}x{height}");
            let shown = screen(&app, width, height).join("\n");
            if !shown.contains(marker) {
                failures.push(format!(
                    "{name}: the exchange row is not on screen\n{shown}"
                ));
                continue;
            }
            if shown.contains("HEADMARK") {
                failures.push(format!(
                    "{name}: the question head is pinned, so the block does not scroll\n{shown}"
                ));
                continue;
            }
            let mut reached = false;
            for _ in 0..80 {
                app.key(key(KeyCode::PageUp));
                let page = screen(&app, width, height).join("\n");
                if page.contains("HEADMARK") {
                    reached = true;
                    if !page.contains(marker) {
                        failures.push(format!(
                            "{name}: scrolling the question dropped the exchange\n{page}"
                        ));
                    }
                    break;
                }
            }
            if !reached {
                failures.push(format!(
                    "{name}: PageUp never reached the question head\n{shown}"
                ));
            }
        }
    }
}

/// DC-M4T02b point 3. Render helpers are only reached from the layout, and input handlers are
/// only reached from the stack dispatch. This reads the source; it does not draw.
#[test]
fn test_dc_m4t02b_source_pin_layout_and_stack() {
    let app_src = include_str!("app.rs");
    let tui_src = include_str!("../tui.rs");
    let mut failures = Vec::new();
    let app_fns = match extract_functions(app_src) {
        Ok(fns) => fns,
        Err(error) => {
            panic!("source pin could not parse app.rs: {error}");
        }
    };
    let tui_fns = match extract_functions(tui_src) {
        Ok(fns) => fns,
        Err(error) => {
            panic!("source pin could not parse tui.rs: {error}");
        }
    };
    for required in [
        "draw",
        "key",
        "paste",
        "paste_refused",
        "layout_body",
        "dispatch_top",
    ] {
        if !app_fns.iter().any(|item| item.name == required) {
            failures.push(format!("extractor missed fn {required} in app.rs"));
        }
    }
    if !tui_fns.iter().any(|item| item.name == "handle") {
        failures.push("extractor missed fn handle in tui.rs".to_owned());
    }

    if let Some(draw) = fn_named(&app_fns, "draw") {
        let code = strip_code(&draw.interior);
        if code != "self.layout(frame);" && code != "self.layout(frame)" {
            failures.push(format!("fn draw is not only the layout call: {code}"));
        }
        for banned in [
            "draw_tiny",
            "draw_compact",
            "draw_columns",
            "pane_lines",
            "layout_body",
            "render_widget",
            "return",
        ] {
            if draw.interior.contains(banned) {
                failures.push(format!("fn draw contains {banned}"));
            }
        }
    }
    for paint in ["paint_tiny", "paint_compact", "paint_standard"] {
        match callers(&app_fns, paint) {
            None => failures.push(format!("fn {paint} is missing")),
            Some(found) if found.as_slice() == ["layout"] => {}
            Some(found) => {
                failures.push(format!("fn {paint} callers are {found:?}, not only layout"))
            }
        }
    }
    // DC-M4T02c. One layout result per frame. Painting and paging do not compute widths or
    // line counts, and the layout input is typed blocks.
    for banned_fn in [
        "protected_rows",
        "wrapped_rows",
        "main_pane_width",
        "body_scroll_max",
        "body_page",
    ] {
        if app_fns.iter().any(|item| item.name == banned_fn) {
            failures.push(format!(
                "fn {banned_fn} recomputes width or line counts outside the layout"
            ));
        }
    }
    match fn_named(&app_fns, "scroll_body") {
        Some(item)
            if item.interior.contains("scroll_max")
                && !code_calls(&item.interior, "body_scroll_max")
                && !code_calls(&item.interior, "wrap_text")
                && !code_calls(&item.interior, "main_pane_width") => {}
        Some(_) => failures.push("fn scroll_body does not page from the stored layout".to_owned()),
        None => failures.push("fn scroll_body is missing".to_owned()),
    }
    match callers(&app_fns, "plan_frame") {
        Some(found) if found.as_slice() == ["layout"] => {}
        Some(found) => failures.push(format!("plan_frame callers are {found:?}")),
        None => failures.push("fn plan_frame is missing".to_owned()),
    }
    match callers(&app_fns, "pane_lines") {
        Some(found) if found.as_slice() == ["plan_frame"] => {}
        Some(found) => failures.push(format!(
            "pane_lines callers are {found:?}, not only plan_frame"
        )),
        None => failures.push("fn pane_lines is missing".to_owned()),
    }
    match callers(&app_fns, "layout_body") {
        Some(found)
            if found
                .iter()
                .all(|name| matches!(name.as_str(), "pane_lines" | "plan_frame"))
                && found.iter().any(|name| name == "pane_lines") => {}
        Some(found) => failures.push(format!("layout_body callers are {found:?}")),
        None => failures.push("fn layout_body is missing".to_owned()),
    }
    if let Some(item) = fn_named(&app_fns, "layout_body") {
        for word in ["Prefix", "Input", "Notice", "Exchange", "Questions"] {
            if !item.full.contains(word) {
                failures.push(format!("layout_body does not mention {word}"));
            }
        }
    }
    match callers(&app_fns, "wrap_text") {
        Some(found)
            if found.iter().all(|name| {
                matches!(
                    name.as_str(),
                    "wrap_blocks" | "protected_tail_rows" | "layout_body"
                )
            }) => {}
        Some(found) => failures.push(format!("wrap_text callers are {found:?}")),
        None => failures.push("fn wrap_text is missing".to_owned()),
    }
    match callers(&app_fns, "cut") {
        Some(found)
            if found.iter().all(|name| {
                matches!(name.as_str(), "layout_body" | "line" | "exchange_summary")
            }) => {}
        Some(found) => failures.push(format!("cut callers are {found:?}")),
        None => failures.push("fn cut is missing".to_owned()),
    }
    match callers(&app_fns, "cells") {
        Some(found)
            if found.iter().all(|name| {
                matches!(
                    name.as_str(),
                    "place_space" | "place_word" | "cut" | "text_width"
                )
            }) => {}
        Some(found) => failures.push(format!("cells callers are {found:?}")),
        None => failures.push("cells( is missing from app.rs".to_owned()),
    }
    for paint in [
        "paint_tiny",
        "paint_compact",
        "paint_standard",
        "draw_columns",
        "cover",
    ] {
        if let Some(item) = fn_named(&app_fns, paint) {
            for banned in [
                "pane_lines",
                "layout_body",
                "wrap_text",
                "wrapped_rows",
                "main_pane_width",
                "protected_rows",
            ] {
                if code_calls(&item.interior, banned) {
                    failures.push(format!("fn {paint} calls {banned}"));
                }
            }
        }
    }
    match fn_named(&app_fns, "draw_search") {
        Some(item) if item.interior.contains("反向搜索") => {}
        Some(_) => failures.push("fn draw_search does not draw the query".to_owned()),
        None => failures.push("fn draw_search is missing".to_owned()),
    }
    match callers(&app_fns, "draw_search") {
        Some(found) if found.as_slice() == ["cover"] => {}
        Some(found) => failures.push(format!("draw_search callers are {found:?}")),
        None => {}
    }
    for banned in ["draw_tiny", "draw_compact"] {
        if app_fns.iter().any(|item| item.name == banned) {
            failures.push(format!("fn {banned} still exists"));
        }
    }
    if app_src.contains("diag_open") {
        failures.push("app.rs still has diag_open".to_owned());
    }
    // S1: a decoder refusal is an input too; it has the same dispatch-only wrapper contract.
    for name in ["key", "paste", "paste_refused", "mouse"] {
        match fn_named(&app_fns, name) {
            None => failures.push(format!("fn {name} is missing")),
            Some(item) => {
                if !item.interior.contains("self.dispatch(") {
                    failures.push(format!("fn {name} does not call self.dispatch"));
                }
                for banned in [
                    "diag_open",
                    "self.menu",
                    "editor.insert",
                    "dispatch_top",
                    "editor_key",
                    "menu_key",
                    "drawn",
                ] {
                    if item.interior.contains(banned) {
                        failures.push(format!("fn {name} contains {banned}"));
                    }
                }
            }
        }
    }
    match fn_named(&app_fns, "dispatch") {
        None => failures.push("fn dispatch is missing".to_owned()),
        Some(item) => {
            for needle in ["dispatch_top", "paste_top", "mouse_top"] {
                if !item.interior.contains(needle) {
                    failures.push(format!("fn dispatch does not call {needle}"));
                }
            }
        }
    }
    match callers(&app_fns, "dispatch") {
        Some(found)
            if found.iter().all(|name| {
                matches!(name.as_str(), "key" | "paste" | "paste_refused" | "mouse")
            }) => {}
        Some(found) => failures.push(format!("dispatch callers are {found:?}")),
        None => {}
    }
    const HANDLERS: &[&str] = &[
        "menu_key",
        "settings_key",
        "slash_dispatch",
        "focus_dispatch",
        "search_dispatch",
        "editor_key",
        "picker_key",
        "palette_key",
        "status_key",
        "target_key",
        "team_key",
        "focus_key",
        "diagnosis_key",
        "question_key",
        "reject_note_key",
    ];
    for handler in HANDLERS {
        if let Some(found) = callers(&app_fns, handler) {
            let allowed = |name: &str| name == "dispatch_top" || HANDLERS.contains(&name);
            if found.iter().any(|name| !allowed(name)) {
                failures.push(format!("fn {handler} callers are {found:?}"));
            }
        } else {
            failures.push(format!("fn {handler} is missing"));
        }
    }
    match callers(&app_fns, "dispatch_top") {
        Some(found)
            if found.iter().all(|name| {
                matches!(
                    name.as_str(),
                    "dispatch"
                        | "forward_under"
                        | "menu_key"
                        | "slash_dispatch"
                        | "search_dispatch"
                        | "question_key"
                        | "reject_note_key"
                )
            }) => {}
        Some(found) => failures.push(format!("dispatch_top callers are {found:?}")),
        None => failures.push("fn dispatch_top is missing".to_owned()),
    }
    match callers(&app_fns, "editor_key") {
        Some(found)
            if found.iter().all(|name| {
                matches!(
                    name.as_str(),
                    "dispatch_top" | "slash_dispatch" | "focus_dispatch" | "reject_note_key"
                )
            }) => {}
        Some(found) => failures.push(format!("editor_key callers are {found:?}")),
        None => {}
    }
    if let Some(handle) = fn_named(&tui_fns, "handle")
        && (!handle.interior.contains("Event::Mouse") || !handle.interior.contains("app.mouse("))
    {
        failures.push("fn handle does not route Event::Mouse through app.mouse".to_owned());
    }

    assert!(
        failures.is_empty(),
        "{} source-pin failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mix {
    Runs,
    Inputs,
    Wrapped,
    InputsWrapped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    None,
    Search,
    Slash,
    Palette,
    Status,
    Detach,
    RunPicker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StackView {
    Workspace,
    Team,
    Focus,
}

fn body_rows(width: u16, height: u16) -> usize {
    if width < 2 || height < 2 {
        0
    } else {
        usize::from(height.saturating_sub(3))
    }
}

fn is_compact(width: u16, height: u16) -> bool {
    body_rows(width, height) > 0 && (width < 80 || height < 12)
}

fn run_numbers(shown: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for line in shown.lines() {
        let Some(at) = line.find("run-") else {
            continue;
        };
        let digits: String = line[at + 4..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.len() == 2
            && let Ok(id) = digits.parse()
        {
            ids.push(id);
        }
    }
    ids
}

fn prepare(mix: Mix) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("tempdir");
    let attached = matches!(mix, Mix::Inputs | Mix::InputsWrapped);
    let mut app = if attached {
        role_app(dir.path(), serde_json::json!([]))
    } else {
        app_in(dir.path())
    };
    if !attached {
        let runs: Vec<serde_json::Value> = (0..25)
            .map(|i| {
                listed(
                    &format!("run-{i:02}"),
                    "PAUSED",
                    &format!("2026-11-01T00:{i:02}:00Z"),
                )
            })
            .collect();
        app.list(&runs);
    } else {
        for seq in 1..=40 {
            app.event(&serde_json::json!({
                "seq": seq,
                "kind": "input.queued",
                "payload": {
                    "input_id": format!("input-{seq:02}"),
                    "to": "QUEUED",
                    "target_role": "commander",
                    "role_epoch": 1
                }
            }));
        }
    }
    if matches!(mix, Mix::Wrapped | Mix::InputsWrapped) {
        app.say(format!("OLD_HEAD{}", "w".repeat(1800)));
    }
    typed(&mut app, "/qq");
    app.key(key(KeyCode::Enter));
    // DC-M4T02c. Items that arrive after the exchange must not take its rows.
    for n in 1..=24 {
        app.say(format!("FLOOD-{n:02}"));
        if attached {
            app.event(&serde_json::json!({
                "seq": 1000 + n,
                "kind": "input.queued",
                "payload": {
                    "input_id": format!("flood-{n:02}"),
                    "to": "QUEUED",
                    "target_role": "commander",
                    "role_epoch": 1
                }
            }));
        }
    }
    (dir, app)
}

fn open_view(app: &mut App, view: StackView) {
    let _ = screen(app, 120, 24);
    if view == StackView::Workspace {
        return;
    }
    app.key(ctrl('p'));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    if view == StackView::Focus {
        app.key(key(KeyCode::Enter));
    }
}

fn open_overlay(app: &mut App, overlay: Overlay) {
    let _ = screen(app, 120, 24);
    match overlay {
        Overlay::None => {}
        Overlay::Search => {
            app.key(ctrl('r'));
        }
        Overlay::Slash => typed(app, "/"),
        Overlay::Palette => {
            app.key(ctrl('p'));
        }
        Overlay::Status => {
            app.key(ctrl('p'));
            for _ in 0..4 {
                app.key(key(KeyCode::Down));
            }
            app.key(key(KeyCode::Enter));
        }
        Overlay::Detach => {
            app.key(ctrl('c'));
        }
        Overlay::RunPicker => {
            app.list(&[
                listed("bbbbbbbb-2", "PAUSED", "2026-11-02T00:00:00Z"),
                listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z"),
            ]);
            typed(app, "/resume");
            app.key(key(KeyCode::Enter));
        }
    }
}

fn probe_stack(
    failures: &mut Vec<String>,
    view: StackView,
    overlay: Overlay,
    width: u16,
    height: u16,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_view(&mut app, view);
    open_overlay(&mut app, overlay);
    let tiny = width < 2 || height < 2;
    let before = screen(&app, width, height).join("\n");
    let name = format!("stack {view:?}/{overlay:?}/{width}x{height}");
    match overlay {
        Overlay::None if view == StackView::Workspace => {
            app.key(key(KeyCode::Char('q')));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            // A 1×1 cell stays `!`. The draft is the editor itself, so the key and the paste
            // stay in it and show up once the frame is tall enough (test_011_04).
            if tiny {
                if shown != "!" || app.editor_text() != "qZEDPASTE" {
                    failures.push(format!(
                        "{name}: a 1×1 workspace keeps the draft and shows only ! ({})\n{shown}",
                        app.editor_text()
                    ));
                }
            } else if app.editor_text() != "qZEDPASTE" || !shown.contains("ZEDPASTE") {
                failures.push(format!(
                    "{name}: the editor did not take the key and the paste ({})\n{shown}",
                    app.editor_text()
                ));
            }
        }
        Overlay::None => {
            app.key(key(KeyCode::Down));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("ZEDPASTE") || shown != "!" {
                    failures.push(format!(
                        "{name}: the hidden editor took the paste ({})\n{shown}",
                        app.editor_text()
                    ));
                }
            } else if !shown.contains("> developer") || !shown.contains("ZEDPASTE") {
                failures.push(format!(
                    "{name}: {view:?} did not show the selection and the paste\n{shown}"
                ));
            }
        }
        Overlay::Search => {
            app.key(key(KeyCode::Char('q')));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if shown != "!" {
                    failures.push(format!("{name}: a 1×1 search frame is not '!'\n{shown}"));
                }
            } else if !shown.contains("反向搜索：qZEDPASTE") {
                failures.push(format!("{name}: search did not keep the paste\n{shown}"));
            }
        }
        Overlay::Slash => {
            app.paste("build");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("build") || shown != "!" {
                    failures.push(format!(
                        "{name}: the hidden editor took the paste ({})\n{shown}",
                        app.editor_text()
                    ));
                }
            } else if app.editor_text() != "/build" || !shown.contains("/build") {
                failures.push(format!(
                    "{name}: slash did not take the paste ({})\n{shown}",
                    app.editor_text()
                ));
            }
        }
        Overlay::Palette => {
            app.key(key(KeyCode::Down));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("ZEDPASTE") || shown != "!" {
                    failures.push(format!("{name}: the hidden editor took the paste\n{shown}"));
                }
            } else if app.editor_text().contains("ZEDPASTE")
                || !shown.contains("命令面板")
                || !shown.contains("> 团队")
            {
                failures.push(format!(
                    "{name}: palette does not own the key and the paste\n{shown}"
                ));
            }
        }
        Overlay::Status => {
            app.key(key(KeyCode::Down));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("ZEDPASTE") || shown != "!" {
                    failures.push(format!("{name}: the hidden editor took the paste\n{shown}"));
                }
            } else if app.editor_text().contains("ZEDPASTE")
                || !shown.contains("requirements unknown")
                || shown == before
            {
                failures.push(format!(
                    "{name}: status does not own the key and the paste\n{shown}"
                ));
            }
        }
        Overlay::Detach => {
            app.key(key(KeyCode::Down));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("ZEDPASTE") || shown != "!" {
                    failures.push(format!("{name}: the hidden editor took the paste\n{shown}"));
                }
            } else if app.editor_text().contains("ZEDPASTE") || !shown.contains("> 暂停") {
                failures.push(format!(
                    "{name}: detach does not own the key and the paste\n{shown}"
                ));
            }
        }
        Overlay::RunPicker => {
            app.key(key(KeyCode::Down));
            app.paste("ZEDPASTE");
            let shown = screen(&app, width, height).join("\n");
            if tiny {
                if app.editor_text().contains("ZEDPASTE") || shown != "!" {
                    failures.push(format!("{name}: the hidden editor took the paste\n{shown}"));
                }
            } else if app.editor_text().contains("ZEDPASTE") || !shown.contains("> aaaaaaaa") {
                failures.push(format!(
                    "{name}: the run picker does not own the key and the paste\n{shown}"
                ));
            }
        }
    }
}

fn probe_target(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!(["cto", "developer"]));
    let _ = screen(&app, 120, 24);
    typed(&mut app, "@claude 先写测试");
    app.key(key(KeyCode::Enter));
    assert!(
        resolve_targets(&mut app).is_empty(),
        "ambiguous input was submitted"
    );
    let tiny = width < 2 || height < 2;
    let _ = screen(&app, width, height);
    app.key(key(KeyCode::Down));
    app.paste("ZEDPASTE");
    let shown = screen(&app, width, height).join("\n");
    if tiny {
        if app.editor_text().contains("ZEDPASTE") || shown != "!" {
            failures.push(format!(
                "target/{width}x{height}: the hidden editor took the paste\n{shown}"
            ));
        }
    } else if app.editor_text().contains("ZEDPASTE") || !shown.contains("> developer") {
        failures.push(format!(
            "target/{width}x{height}: the target picker does not own the key and the paste\n{shown}"
        ));
    }
}

fn probe_settings(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::open(dir.path());
    let _ = screen(&app, 120, 24);
    typed(&mut app, "/settings developer");
    app.key(key(KeyCode::Enter));
    let tiny = width < 2 || height < 2;
    let _ = screen(&app, width, height);
    app.key(key(KeyCode::Char('q')));
    app.paste("ZEDPASTE");
    let shown = screen(&app, width, height).join("\n");
    if tiny {
        if app.editor_text().contains('q') || app.editor_text().contains("ZEDPASTE") || shown != "!"
        {
            failures.push(format!(
                "settings/{width}x{height}: the hidden editor took input ({})\n{shown}",
                app.editor_text()
            ));
        }
    } else if app.editor_text().contains('q')
        || app.editor_text().contains("ZEDPASTE")
        || !shown.contains("设置：")
    {
        failures.push(format!(
            "settings/{width}x{height}: settings does not own the key and the paste ({})\n{shown}",
            app.editor_text()
        ));
    }
}

fn probe_host_refusal(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "/plan");
    app.key(key(KeyCode::Enter));
    let Some((id, _)) = app.take_bound_requests().into_iter().next() else {
        failures.push(format!("refusal/{width}x{height}: /plan queued nothing"));
        return;
    };
    app.outcome(
        &id,
        Outcome::error(
            "模式未切换",
            "模式未切换：STALE_REVISION：revision 7 is stale",
        ),
    );
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("模式未切换") || !shown.contains("你：") {
        failures.push(format!(
            "refusal/{width}x{height}: the host refusal left the exchange\n{shown}"
        ));
    }
}

fn probe_unknown_target(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "@nobody hi");
    app.key(key(KeyCode::Enter));
    let _ = resolve_targets(&mut app);
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("未知目标") || !shown.contains("你：") {
        failures.push(format!(
            "target-miss/{width}x{height}: the unknown target left the exchange\n{shown}"
        ));
    }
}

fn probe_out_of_order_answers(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "A");
    app.key(key(KeyCode::Enter));
    let id_a = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_a, "cmd-a");
    typed(&mut app, "B");
    app.key(key(KeyCode::Enter));
    let id_b = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id_b, "cmd-b");
    app.event(&serde_json::json!({
        "seq": 1, "kind": "input.accepted",
        "payload": {"command_id": "cmd-a", "input_id": "in-a"}
    }));
    app.event(&serde_json::json!({
        "seq": 2, "kind": "input.accepted",
        "payload": {"command_id": "cmd-b", "input_id": "in-b"}
    }));
    // B is answered first. A's later answer must name A (M4A-253).
    app.event(&serde_json::json!({
        "seq": 3, "kind": "input.applied",
        "payload": {"input_id": "in-b", "answer": "ANSWER-TO-B"}
    }));
    app.event(&serde_json::json!({
        "seq": 4, "kind": "input.applied",
        "payload": {"input_id": "in-a", "answer": "ANSWER-TO-A"}
    }));
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("ANSWER-TO-B")
        || !shown.contains("你：B")
        || !shown.contains("答复「A」")
        || !shown.contains("ANSWER-TO-A")
    {
        failures.push(format!(
            "answers/{width}x{height}: a late answer is not attributed to its submission\n{shown}"
        ));
    }
    for seq in 5..=48 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("ANSWER-TO-B") || !shown.contains("你：B") {
        failures.push(format!(
            "answers/{width}x{height}: the latest answer left after the flood\n{shown}"
        ));
    }
    if shown.contains("ANSWER-TO-A") && !shown.contains("答复「A」") {
        failures.push(format!(
            "answers/{width}x{height}: the late answer is visible without its submission\n{shown}"
        ));
    }
}

fn probe_acceptance_receipt(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "adopt plan A");
    app.key(key(KeyCode::Enter));
    // The product's order (fix3, M4T02S4-500): the draw thread binds the id before the POST,
    // then the worker's 202 opens the exchange. A `Bound` after the acceptance only records
    // an alias, so a bind after the 202 stand-in would leave nothing awaiting the receipt.
    let (id, _) = app.take_held_requests().into_iter().next().expect("input");
    app.bind_command(&id, "cmd-1");
    app.settle(&id, Fact::Accepted { command_id: None });
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.accepted",
        "payload": {"command_id": "cmd-1", "input_id": "cmd-1/input", "question_id": "Q-1"}
    }));
    for seq in 2..=30 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("已答复 Q-1") || !shown.contains("你：") {
        failures.push(format!(
            "receipt/{width}x{height}: the acceptance left the exchange\n{shown}"
        ));
    }
}

fn probe_intake_rejection(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "hello there");
    app.key(key(KeyCode::Enter));
    let id = app.take_bound_requests()[0].0.clone();
    app.bind_command(&id, "cmd-hello");
    let input_id = hoh_core::ids::child_id("cmd-hello", "input");
    app.event(&serde_json::json!({
        "seq": 1,
        "kind": "input.rejected",
        "payload": {"input_id": input_id, "reason": "illegal_transition"}
    }));
    for seq in 2..=30 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("输入未应用") || !shown.contains("你：") {
        failures.push(format!(
            "intake/{width}x{height}: the rejection left the exchange\n{shown}"
        ));
    }
}

fn probe_control_refusal(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "keep going");
    app.key(key(KeyCode::Enter));
    let _ = app.take_bound_requests();
    let id = app.open_control("暂停");
    app.outcome(
        &id,
        Outcome::error(
            "PauseRun 未受理",
            "PauseRun 未受理：ILLEGAL_TRANSITION：busy",
        ),
    );
    for seq in 1..=24 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("你：暂停") || !shown.contains("未受理") {
        failures.push(format!(
            "control/{width}x{height}: the pause refusal left the exchange\n{shown}"
        ));
    }
}

fn probe_attach_keeps_exchange(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.list(&[listed("aaaaaaaa-1", "RUNNING", "2026-11-01T00:00:00Z")]);
    typed(&mut app, "/help");
    app.key(key(KeyCode::Enter));
    typed(&mut app, "/resume");
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Enter));
    let Some((id, _)) = app
        .take_bound_requests()
        .into_iter()
        .find(|(_, request)| matches!(request, Request::Attach(_)))
    else {
        failures.push(format!("attach/{width}x{height}: /resume queued no attach"));
        return;
    };
    app.attach("aaaaaaaa-1", "RUNNING");
    app.outcome(&id, Outcome::answer("已附着 Run aaaaaaaa-1"));
    for seq in 1..=30 {
        app.event(&serde_json::json!({
            "seq": seq,
            "kind": format!("task.k{seq}"),
            "payload": {}
        }));
    }
    let shown = screen(&app, width, height).join("\n");
    if !shown.contains("已附着") || !shown.contains("你：/resume") {
        failures.push(format!(
            "attach/{width}x{height}: the exchange did not survive attach\n{shown}"
        ));
    }
}

fn probe_exact_fit(failures: &mut Vec<String>, width: u16, height: u16) {
    let rows = body_rows(width, height);
    if rows < 2 {
        return;
    }
    let limit = usize::from(width)
        .saturating_mul(rows)
        .saturating_add(8)
        .min(240);
    for n in 0..=limit {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app_in(dir.path());
        app.attach("R", "RUNNING");
        app.say("OLDER-MARK".to_owned());
        app.paste(&format!("/{}", "q".repeat(n)));
        app.key(key(KeyCode::Enter));
        let shown = screen(&app, width, height).join("\n");
        if shown.contains("未知命令") && !shown.contains("OLDER-MARK") && !shown.contains(" · ")
        {
            failures.push(format!(
                "exact-fit/{width}x{height} n={n}: the exchange took every body row\n{shown}"
            ));
            return;
        }
    }
    if width == 40 && height == 8 {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = app_in(dir.path());
        for i in 0..10 {
            app.say(format!("OLDER-{i:02}"));
        }
        app.paste(&format!("/{}", "q".repeat(36)));
        app.key(key(KeyCode::Enter));
        let mut saw = false;
        for _ in 0..30 {
            app.key(key(KeyCode::PageUp));
            if screen(&app, 40, 8).join("\n").contains("OLDER-00") {
                saw = true;
                break;
            }
        }
        if !saw {
            failures.push("exact-fit/40x8 n=36: PageUp did not reach OLDER-00".to_owned());
        }
    }
}

fn probe_diagnosis(failures: &mut Vec<String>, width: u16, height: u16) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    let _ = screen(&app, 1, 1);
    app.key(ctrl('p'));
    let cell = screen(&app, 1, 1).join("\n");
    app.paste("ZEDPASTE");
    let _ = screen(&app, width, height);
    let large = screen(&app, 120, 24).join("\n");
    if cell != "s" || app.editor_text().contains("ZEDPASTE") || !large.contains("small terminal") {
        failures.push(format!(
            "diagnosis/{width}x{height}: diagnosis is not a layer (cell={cell:?}, editor={})\n{large}",
            app.editor_text()
        ));
    }
    app.key(key(KeyCode::Esc));
    let back = screen(&app, 1, 1).join("\n");
    if back != "!" {
        failures.push(format!(
            "diagnosis/{width}x{height}: Esc did not return to '!'\n{back}"
        ));
    }
}

fn probe_team_does_not_lose_ctrl_p_to_diagnosis(failures: &mut Vec<String>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    open_view(&mut app, StackView::Team);
    let _ = screen(&app, 1, 1);
    app.key(ctrl('p'));
    app.key(key(KeyCode::Down));
    let shown = screen(&app, 120, 24).join("\n");
    if !shown.contains("命令面板") || !shown.contains("> 团队") {
        failures.push(format!(
            "team at 1×1: Ctrl+P was intercepted before the stack\n{shown}"
        ));
    }
}

/// T07S3B-R-350. The loop's step before its wait is one function, `paint_then_wait`, which the decoder's R-209 tests
/// drive with a slow draw. `event_loop` waits only through it, asks for no wait of its own, and calls no decoder
/// method but `feed`: a credit or any other change to an open sequence's deadline cannot sit in the loop where those
/// tests do not see it (fix 1's busy-time credit there passed every test: the re-review's mutant M1a).
#[test]
fn s3b_fix3_350_the_loop_waits_only_through_paint_then_wait() {
    let fns = extract_functions(include_str!("../tui.rs")).expect("parse tui.rs");
    let event_loop = fn_named(&fns, "event_loop").expect("event_loop");
    let code = strip_code(&event_loop.interior);
    assert_eq!(
        code.matches("paint_then_wait(").count(),
        1,
        "event_loop does not wait through paint_then_wait once"
    );
    assert!(
        !code_calls(&event_loop.interior, "input_wait"),
        "event_loop computes its own wait"
    );
    let decoder_calls: Vec<String> = code
        .match_indices("decoder.")
        .filter(|(at, _)| *at == 0 || !is_ident(code.as_bytes()[at - 1]))
        .map(|(at, found)| {
            code[at + found.len()..]
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect()
        })
        .collect();
    assert_eq!(
        decoder_calls,
        ["feed"],
        "event_loop calls a decoder method outside paint_then_wait and handle"
    );
    assert_eq!(
        callers(&fns, "paint_then_wait"),
        Some(vec!["event_loop".to_owned()]),
        "paint_then_wait is the loop's step"
    );
}

/// FLAKE-113. The two lines that let a round go on while events are queued sit in `event_loop`, which no test runs
/// without a terminal: it hands what the round says to the wait, and that wait is asked nowhere else.
#[test]
fn t10tx_the_loop_hands_a_round_left_behind_to_its_wait() {
    let fns = extract_functions(include_str!("../tui.rs")).expect("parse tui.rs");
    let event_loop = fn_named(&fns, "event_loop").expect("event_loop");
    let code: String = strip_code(&event_loop.interior)
        .split_whitespace()
        .collect();
    let once = |what: &str| assert_eq!(code.matches(what).count(), 1, "{what} in event_loop");
    once("letround=take_events_until(app,link,||stdin_ready(&stdin));");
    once("behind=round.behind;");
    assert_eq!(
        code.matches("behind=").count(),
        2,
        "behind is set elsewhere"
    );
    once("wait_behind(&stdin,left,(!left.is_zero()).then_some(&block_queue),behind,)");
    once("Wait::Interrupted|Wait::Blocks|Wait::Events=>continue,");
    assert_eq!(
        callers(&fns, "wait_behind"),
        Some(vec!["event_loop".to_owned()])
    );
}

struct FnItem {
    name: String,
    full: String,
    interior: String,
}

fn fn_named<'a>(fns: &'a [FnItem], name: &str) -> Option<&'a FnItem> {
    fns.iter().find(|item| item.name == name)
}

fn callers(fns: &[FnItem], name: &str) -> Option<Vec<String>> {
    if !fns.iter().any(|item| item.name == name) {
        return None;
    }
    let mut found: Vec<String> = fns
        .iter()
        .filter(|item| item.name != name && code_calls(&item.interior, name))
        .map(|item| item.name.clone())
        .collect();
    found.sort();
    found.dedup();
    Some(found)
}

fn code_calls(body: &str, name: &str) -> bool {
    let code = strip_code(body);
    let bytes = code.as_bytes();
    let needle = name.as_bytes();
    let mut index = 0;
    while index + needle.len() < bytes.len() {
        if bytes[index..].starts_with(needle) {
            let before_ok = index == 0 || !is_ident(bytes[index - 1]);
            let after = index + needle.len();
            if before_ok && bytes.get(after) == Some(&b'(') {
                return true;
            }
        }
        index += 1;
    }
    false
}

fn strip_code(src: &str) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < src.len() {
        if src[index..].starts_with("//") {
            index = src[index..]
                .find('\n')
                .map_or(src.len(), |at| index + at + 1);
            out.push(' ');
            continue;
        }
        if src[index..].starts_with("/*") {
            index = src[index + 2..]
                .find("*/")
                .map_or(src.len(), |at| index + 2 + at + 2);
            out.push(' ');
            continue;
        }
        if src[index..].starts_with('"') {
            let end = skip_string(src, index).unwrap_or(src.len());
            out.push_str(&src[index..end]);
            index = end;
            continue;
        }
        if src[index..].starts_with('\'') {
            let end = skip_tick(src, index);
            out.push_str(&src[index..end]);
            index = end;
            continue;
        }
        let ch = src[index..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            out.push(' ');
        } else {
            out.push(ch);
        }
        index += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join("")
}

fn extract_functions(src: &str) -> Result<Vec<FnItem>, String> {
    let mut items = Vec::new();
    let mut index = 0;
    while index < src.len() {
        if src[index..].starts_with("//") {
            index = src[index..]
                .find('\n')
                .map_or(src.len(), |at| index + at + 1);
            continue;
        }
        if src[index..].starts_with("/*") {
            index = src[index + 2..]
                .find("*/")
                .map_or(src.len(), |at| index + 2 + at + 2);
            continue;
        }
        if src[index..].starts_with('"') {
            index = skip_string(src, index)?;
            continue;
        }
        if src[index..].starts_with('\'') {
            index = skip_tick(src, index);
            continue;
        }
        if is_fn_at(src, index) {
            let start = index;
            let name = fn_name_at(src, index);
            let (end, interior) = fn_body_at(src, index)?;
            items.push(FnItem {
                name,
                full: src[start..end].to_owned(),
                interior,
            });
            index = end;
            continue;
        }
        let ch = src[index..].chars().next().unwrap_or(' ');
        index += ch.len_utf8();
    }
    Ok(items)
}

fn is_fn_at(src: &str, index: usize) -> bool {
    if !src[index..].starts_with("fn") {
        return false;
    }
    let before_ok = index == 0
        || src[..index]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_ident_char(ch));
    let after = index + 2;
    let after_ok = src[after..]
        .chars()
        .next()
        .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_');
    before_ok && after_ok
}

fn fn_name_at(src: &str, index: usize) -> String {
    let rest = src[index + 2..].trim_start();
    let mut name = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            name.push(ch);
        } else {
            break;
        }
    }
    name
}

fn fn_body_at(src: &str, index: usize) -> Result<(usize, String), String> {
    let mut cursor = index;
    let mut depth = 0;
    let mut opened = None;
    while cursor < src.len() {
        if src[cursor..].starts_with("//") {
            cursor = src[cursor..]
                .find('\n')
                .map_or(src.len(), |at| cursor + at + 1);
            continue;
        }
        if src[cursor..].starts_with("/*") {
            cursor = src[cursor + 2..]
                .find("*/")
                .map_or(src.len(), |at| cursor + 2 + at + 2);
            continue;
        }
        if src[cursor..].starts_with('"') {
            cursor = skip_string(src, cursor)?;
            continue;
        }
        if src[cursor..].starts_with('\'') {
            cursor = skip_tick(src, cursor);
            continue;
        }
        let ch = src[cursor..].chars().next().unwrap_or(' ');
        if ch == '{' {
            depth += 1;
            if opened.is_none() {
                opened = Some(cursor + 1);
            }
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                let start = opened.ok_or_else(|| "fn body never opened".to_owned())?;
                return Ok((cursor + 1, src[start..cursor].to_owned()));
            }
        }
        cursor += ch.len_utf8();
    }
    Err(format!("unclosed fn at byte {index}"))
}

fn skip_string(src: &str, index: usize) -> Result<usize, String> {
    let mut cursor = index + 1;
    while cursor < src.len() {
        let ch = src[cursor..].chars().next().unwrap_or('"');
        if ch == '\\' {
            cursor += ch.len_utf8();
            if let Some(escaped) = src[cursor..].chars().next() {
                cursor += escaped.len_utf8();
            }
            continue;
        }
        cursor += ch.len_utf8();
        if ch == '"' {
            return Ok(cursor);
        }
    }
    Err(format!("unclosed string at byte {index}"))
}

fn skip_tick(src: &str, index: usize) -> usize {
    let rest = &src[index + 1..];
    let Some(first) = rest.chars().next() else {
        return src.len().min(index + 1);
    };
    if first == '\\' {
        let after = index + 1 + first.len_utf8();
        let Some(escaped) = src[after..].chars().next() else {
            return src.len();
        };
        let close = after + escaped.len_utf8();
        if src[close..].starts_with('\'') {
            return close + 1;
        }
        return index + 1;
    }
    let after = index + 1 + first.len_utf8();
    if src[after..].starts_with('\'') {
        return after + 1;
    }
    let mut cursor = index + 1;
    while cursor < src.len() {
        let ch = src[cursor..].chars().next().unwrap_or(' ');
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cursor += ch.len_utf8();
        } else {
            break;
        }
    }
    cursor
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[test]
fn s3_top_bar_reads_projection_ui_baseline_at_same_h() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::open(dir.path());
    app.list(&[serde_json::json!({
        "run_id": "run-old",
        "state": "COMPLETED",
        "created_at": "2026-11-28T00:00:00Z",
        "accepted": {
            "candidate_id": "cand-old",
            "git_commit": "1111111111111111111111111111111111111111",
            "seq": 5
        }
    })]);
    app.attach("run-cur", "RUNNING");
    app.projection(&serde_json::json!({
        "run_id": "run-cur",
        "state": "RUNNING",
        "revision": 2,
        "watermark": 20,
        "projection": {
            "mode": "BUILD",
            "team": [],
            "ui": {
                "spec": null,
                "baseline": {
                    "commit": "abcdef1234567890abcdef1234567890abcdef12",
                    "source": "run:run-prev/candidate:cand-new/seq:18"
                },
                "run_baseline": {
                    "head": "9999999999999999999999999999999999999999",
                    "baseline_complete": true
                },
                "task": null,
                "last_activity": null,
                "input_states": [{"run_id": "run-cur", "watermark": 20, "limit": 100, "cursor": null}],
                "team_revision": 0,
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 20}
            }
        }
    }));
    let top = screen(&app, 120, 24).into_iter().next().unwrap_or_default();
    assert!(
        top.contains("baseline abcdef123456"),
        "top bar must use projection.ui.baseline at same H, not list_runs or run_baseline: {top}"
    );
    assert!(!top.contains("111111111111"), "{top}");
    assert!(!top.contains("999999999999"), "{top}");

    // When projection.ui.baseline.commit is null at H, top bar shows 无 rather than stale list_runs.
    app.projection(&serde_json::json!({
        "run_id": "run-cur",
        "state": "RUNNING",
        "revision": 3,
        "watermark": 21,
        "projection": {
            "mode": "BUILD",
            "team": [],
            "ui": {
                "spec": null,
                "baseline": {"commit": null, "source": null},
                "run_baseline": {"head": "9999999999999999999999999999999999999999"},
                "task": null,
                "last_activity": null,
                "input_states": [{"run_id": "run-cur", "watermark": 21, "limit": 100, "cursor": null}],
                "team_revision": 0,
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 21}
            }
        }
    }));
    let top_null = screen(&app, 120, 24).into_iter().next().unwrap_or_default();
    assert!(
        top_null.contains("baseline 无"),
        "null projection.ui.baseline must display 无, not stale list_runs: {top_null}"
    );
}

#[test]
fn s3_status_page_and_diagnosis_show_ui_task_and_phase() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::open(dir.path());
    app.attach("run-cur", "RUNNING");
    app.projection(&serde_json::json!({
        "run_id": "run-cur",
        "state": "RUNNING",
        "revision": 2,
        "watermark": 20,
        "projection": {
            "mode": "BUILD",
            "team": [],
            "ui": {
                "spec": null,
                "baseline": {"commit": null, "source": null},
                "run_baseline": null,
                "task": {"task_id": "T-42", "phase": "implementing"},
                "last_activity": null,
                "input_states": [{"run_id": "run-cur", "watermark": 20, "limit": 100, "cursor": null}],
                "team_revision": 0,
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 20}
            }
        }
    }));
    // Open status page through Ctrl+P palette.
    app.key(ctrl('p'));
    for _ in 0..4 {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    let shown = screen(&app, 80, 12).join("\n");
    assert!(
        shown.contains("task T-42") && shown.contains("phase implementing"),
        "status page must render ui.task.task_id and ui.task.phase:\n{shown}"
    );

    // 1x1 diagnosis uses the same ui.task.task_id and ui.task.phase.
    app.key(key(KeyCode::Esc));
    let _ = screen(&app, 1, 1);
    app.key(ctrl('p'));
    let mut diag = String::new();
    for _ in 0..160 {
        let cell = screen(&app, 1, 1).join("");
        diag.push_str(&cell);
        app.key(key(KeyCode::Down));
    }
    assert!(
        diag.contains("task=T-42") && diag.contains("phase=implementing"),
        "1x1 diagnosis must render ui.task.task_id and ui.task.phase: {diag}"
    );
}

#[test]
fn s3_app_seed_inputs_renders_paged_history_and_post_watermark_increments() {
    use hoh_core::persistence::{InputSourceRef, InputStateItem};
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::open(dir.path());
    app.attach("run-cur", "RUNNING");
    let src = |seq: i64, kind: &str| InputSourceRef {
        event_seq: seq,
        event_id: format!("ev-{seq}"),
        kind: kind.to_owned(),
    };
    app.seed_inputs(
        10,
        &[
            InputStateItem {
                input_id: "in-paged".into(),
                kind: Some("REPLY".into()),
                state: "APPLIED".into(),
                accept_seq: 3,
                last_seq: 6,
                role: Some("commander".into()),
                role_epoch: Some(1),
                boundary: Some("turn".into()),
                attempt_id: Some("att-1".into()),
                rejection_reason: None,
                rejection_source: None,
                accept_source: src(3, "input.accepted"),
                state_source: src(6, "input.applied"),
                public_block_id: Some("in-paged/public".into()),
            },
            InputStateItem {
                input_id: "in-refused".into(),
                kind: Some("REPLY".into()),
                state: "REJECTED".into(),
                accept_seq: 7,
                last_seq: 9,
                role: Some("commander".into()),
                role_epoch: Some(1),
                boundary: None,
                attempt_id: Some("att-2".into()),
                rejection_reason: Some("empty_answer".into()),
                rejection_source: Some(src(9, "input.rejected")),
                accept_source: src(7, "input.accepted"),
                state_source: src(9, "input.rejected"),
                public_block_id: None,
            },
        ],
    );
    let shown = screen(&app, 140, 24).join("\n");
    assert!(
        shown.contains(
            "输入 in-paged QUEUED→DELIVERED→APPLIED role=commander epoch=1 boundary=turn"
        ),
        "Workspace must render paged applied input:\n{shown}"
    );
    assert!(
        shown.contains(
            "输入 in-refused QUEUED→REJECTED role=commander epoch=1 boundary=无 reason=empty_answer"
        ),
        "Workspace must render paged rejected input with reason:\n{shown}"
    );
}

fn s3_q6_run_json(run_id: &str, watermark: i64) -> serde_json::Value {
    serde_json::json!({
        "run_id": run_id,
        "state": "RUNNING",
        "watermark": watermark,
        "projection": {
            "label": "RUNNING",
            "mode": "BUILD",
            "ui": {
                "spec": null,
                "baseline": {"commit": null, "source": null},
                "run_baseline": null,
                "task": null,
                "last_activity": null,
                "input_states": [{
                    "run_id": run_id,
                    "watermark": watermark,
                    "limit": 100,
                    "cursor": null
                }],
                "team_revision": 0,
                "index_status": {
                    "state": "ready",
                    "generation": 1,
                    "indexed_through": watermark
                }
            }
        }
    })
}

fn s3_q6_item_json(id: &str, seq: i64) -> serde_json::Value {
    serde_json::json!({
        "input_id": id,
        "kind": "REPLY",
        "state": "APPLIED",
        "accept_seq": seq,
        "last_seq": seq,
        "role": "commander",
        "role_epoch": 1,
        "boundary": "turn",
        "attempt_id": "att-1",
        "rejection_reason": null,
        "rejection_source": null,
        "accept_source": {"event_seq": seq, "event_id": format!("e-{seq}"), "kind": "input.accepted"},
        "state_source": {"event_seq": seq, "event_id": format!("e-{seq}"), "kind": "input.applied"},
        "public_block_id": null
    })
}

struct Q6InputsServer {
    dir: tempfile::TempDir,
    host: crate::client::HostInfo,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    handle: std::thread::JoinHandle<()>,
}

fn spawn_q6_inputs_server(responses: Vec<(&'static str, serde_json::Value)>) -> Q6InputsServer {
    use std::io::{BufRead, BufReader, Write as _};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("host.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let stop_srv = stop.clone();
    let seen_srv = seen.clone();
    let handle = std::thread::spawn(move || {
        let mut idx = 0usize;
        while !stop_srv.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let mut first = String::new();
                    let _ = reader.read_line(&mut first);
                    let target = first.split_whitespace().nth(1).unwrap_or("").to_owned();
                    seen_srv.lock().expect("lock").push(target);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0
                            || line == "\r\n"
                            || line == "\n"
                        {
                            break;
                        }
                    }
                    let (status, body_val) = responses.get(idx).cloned().unwrap_or((
                        "200 OK",
                        serde_json::json!({"items": [], "next_cursor": null, "watermark": 0}),
                    ));
                    idx += 1;
                    let body = body_val.to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    let host = crate::client::HostInfo {
        pid: 1,
        socket,
        token: "tok".to_owned(),
    };
    Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    }
}

#[test]
fn s3_m4t02s3_102_attach_loads_first_page_only() {
    use std::sync::atomic::Ordering;
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    } = spawn_q6_inputs_server(vec![
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-p1", 2)],
                "next_cursor": "cur-2",
                "watermark": 10
            }),
        ),
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-p2", 5)],
                "next_cursor": null,
                "watermark": 10
            }),
        ),
    ]);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    let run = s3_q6_run_json("R-1", 10);
    app.attach("R-1", "RUNNING");
    app.projection(&run);
    super::load_inputs_history(&mut app, &conn, &run);
    super::pages::drain(&mut app, &conn);

    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");

    let paths = seen.lock().expect("seen").clone();
    assert_eq!(
        paths.len(),
        1,
        "Q6: attach must fetch ONLY the first input-history page, got requests: {paths:?}"
    );
}

#[test]
fn s3_m4t02s3_102_mismatched_watermark_page_is_ignored() {
    use std::sync::atomic::Ordering;
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen: _,
        handle,
    } = spawn_q6_inputs_server(vec![(
        "200 OK",
        serde_json::json!({
            "items": [s3_q6_item_json("in-wrong-h", 2)],
            "next_cursor": null,
            "watermark": 99
        }),
    )]);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    let run = s3_q6_run_json("R-1", 10);
    app.attach("R-1", "RUNNING");
    app.projection(&run);
    super::load_inputs_history(&mut app, &conn, &run);
    super::pages::drain(&mut app, &conn);

    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");

    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        !shown.contains("in-wrong-h"),
        "page with watermark != requested H must be ignored:\n{shown}"
    );
}

#[test]
fn s3_m4t02s3_102_scroll_loads_next_page_and_refresh_loads_first_page_only() {
    use std::sync::atomic::Ordering;
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    } = spawn_q6_inputs_server(vec![
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-p1", 2)],
                "next_cursor": "cur-2",
                "watermark": 10
            }),
        ),
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-bad-scroll", 4)],
                "next_cursor": "cur-bad",
                "watermark": 999
            }),
        ),
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-p2", 5)],
                "next_cursor": null,
                "watermark": 10
            }),
        ),
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-h20-p1", 15)],
                "next_cursor": "cur-h20-2",
                "watermark": 20
            }),
        ),
        (
            "200 OK",
            serde_json::json!({
                "items": [s3_q6_item_json("in-h20-p2", 18)],
                "next_cursor": null,
                "watermark": 20
            }),
        ),
    ]);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    let run_h10 = s3_q6_run_json("R-1", 10);
    app.attach("R-1", "RUNNING");
    app.projection(&run_h10);
    super::load_inputs_history(&mut app, &conn, &run_h10);
    super::pages::drain(&mut app, &conn);

    // Same-H refresh keeps scrolled state without extra request.
    super::load_inputs_history(&mut app, &conn, &run_h10);
    super::pages::drain(&mut app, &conn);
    assert_eq!(seen.lock().expect("seen").len(), 1);
    let s1 = screen(&app, 120, 24).join("\n");
    assert!(s1.contains("in-p1"), "{s1}");
    assert!(s1.contains("PageUp 加载更多"), "{s1}");
    assert!(!s1.contains("in-p2"), "{s1}");

    // Scroll PageUp -> fetches cur-2, receives mismatched watermark 999 -> ignored and cursor retained.
    app.key(key(KeyCode::PageUp));
    let req1 = app
        .take_pending_inputs_page()
        .expect("PageUp must queue next inputs page");
    assert_eq!(req1.cursor, "cur-2");
    assert_eq!(req1.watermark, 10);
    super::load_next_inputs_page(&mut app, &conn, req1);
    super::pages::drain(&mut app, &conn);
    let s_bad = screen(&app, 120, 24).join("\n");
    assert!(!s_bad.contains("in-bad-scroll"), "{s_bad}");
    assert!(s_bad.contains("in-p1"), "{s_bad}");

    // Scroll PageUp again -> matching watermark 10 -> in-p2 appended.
    app.key(key(KeyCode::PageUp));
    let req2 = app
        .take_pending_inputs_page()
        .expect("cursor must remain available after watermark mismatch");
    assert_eq!(req2.cursor, "cur-2");
    super::load_next_inputs_page(&mut app, &conn, req2);
    super::pages::drain(&mut app, &conn);
    let s2 = screen(&app, 120, 24).join("\n");
    assert!(s2.contains("in-p1") && s2.contains("in-p2"), "{s2}");
    assert!(app.take_pending_inputs_page().is_none());

    // Snapshot refresh at newer H=20 -> loads ONLY page 1 at H=20.
    let run_h20 = s3_q6_run_json("R-1", 20);
    app.projection(&run_h20);
    super::load_inputs_history(&mut app, &conn, &run_h20);
    super::pages::drain(&mut app, &conn);

    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");

    let paths = seen.lock().expect("seen").clone();
    assert_eq!(
        paths,
        vec![
            "/v1/runs/R-1/inputs?limit=100&watermark=10",
            "/v1/runs/R-1/inputs?limit=100&watermark=10&cursor=cur-2",
            "/v1/runs/R-1/inputs?limit=100&watermark=10&cursor=cur-2",
            "/v1/runs/R-1/inputs?limit=100&watermark=20",
        ]
    );
    let s3 = screen(&app, 120, 24).join("\n");
    assert!(s3.contains("in-h20-p1"), "{s3}");
    assert!(!s3.contains("in-h20-p2"), "{s3}");
}

#[test]
fn s3_m4t02s3_102_scrolling_past_1000_keeps_newest_and_shows_eviction_notice() {
    use std::sync::atomic::Ordering;
    let mut pages = Vec::new();
    for p in 0..12usize {
        let items: Vec<serde_json::Value> = (0..100usize)
            .map(|j| {
                let id = p * 100 + j;
                s3_q6_item_json(&format!("in-{id:04}"), (id as i64) + 1)
            })
            .collect();
        let next = if p < 11 {
            serde_json::Value::String(format!("cur-{}", p + 1))
        } else {
            serde_json::Value::Null
        };
        pages.push((
            "200 OK",
            serde_json::json!({
                "items": items,
                "next_cursor": next,
                "watermark": 2000
            }),
        ));
    }
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    } = spawn_q6_inputs_server(pages);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    let run = s3_q6_run_json("R-big", 2000);
    app.attach("R-big", "RUNNING");
    app.projection(&run);
    super::load_inputs_history(&mut app, &conn, &run);
    super::pages::drain(&mut app, &conn);
    assert_eq!(seen.lock().expect("seen").len(), 1);

    for _ in 0..11 {
        let _ = screen(&app, 140, 24);
        app.key(key(KeyCode::PageUp));
        let req = app.take_pending_inputs_page().expect("next scroll page");
        super::load_next_inputs_page(&mut app, &conn, req);
        super::pages::drain(&mut app, &conn);
    }

    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");

    assert_eq!(seen.lock().expect("seen").len(), 12);
    for _ in 0..200 {
        app.key(key(KeyCode::PageDown));
    }
    let tail = screen(&app, 140, 24).join("\n");
    assert!(
        tail.contains("in-1199"),
        "newest input in-1199 must remain visible after 1200 inputs:\n{tail}"
    );
    assert!(
        tail.contains("已淘汰更早 200 条"),
        "cache eviction above 1000 must be surfaced explicitly, never silent:\n{tail}"
    );
}

// Independent reviewer diagnostics, synthetic pages; not live acceptance.
#[test]
fn reviewer_r2_refresh_must_keep_live_input_beyond_page_one() {
    use std::sync::atomic::Ordering;
    let items: Vec<_> = (1..=100)
        .map(|i| s3_q6_item_json(&format!("old-{i:03}"), i))
        .collect();
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    } = spawn_q6_inputs_server(vec![
        (
            "200 OK",
            serde_json::json!({"items": items, "next_cursor": "h200-p2", "watermark": 200}),
        ),
        (
            "200 OK",
            serde_json::json!({"items": items, "next_cursor": "h202-p2", "watermark": 202}),
        ),
    ]);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    app.attach("R-live", "RUNNING");
    let first = s3_q6_run_json("R-live", 200);
    app.projection(&first);
    super::load_inputs_history(&mut app, &conn, &first);
    super::pages::drain(&mut app, &conn);
    app.event(&serde_json::json!({
        "seq": 201, "project_id": "p", "kind": "input.queued",
        "payload": {"input_id": "live-101", "to": "QUEUED", "target_role": "commander", "role_epoch": 1}
    }));
    let before = screen(&app, 180, 40).join("\n");
    assert!(app.event(&serde_json::json!({"seq": 202, "project_id": "p", "kind": "run.mode_change_pending", "payload": {"to": "PLAN"}})));
    let newer = s3_q6_run_json("R-live", 202);
    app.projection(&newer);
    super::load_inputs_history(&mut app, &conn, &newer);
    super::pages::drain(&mut app, &conn);
    let after = screen(&app, 180, 40).join("\n");
    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(
        before.contains("输入 live-101 QUEUED"),
        "precondition: {before}"
    );
    assert!(
        after.contains("输入 live-101 QUEUED"),
        "new-H refresh silently removed the latest committed input, despite cache < 1000:\n{after}"
    );
}

#[test]
fn reviewer_r2_expired_cursor_same_h_refresh_must_restart_paging() {
    use std::sync::atomic::Ordering;
    let Q6InputsServer {
        dir,
        host,
        stop,
        seen,
        handle,
    } = spawn_q6_inputs_server(vec![
        (
            "200 OK",
            serde_json::json!({"items": [s3_q6_item_json("old", 1)], "next_cursor": "generation1-page2", "watermark": 10}),
        ),
        (
            "410 Gone",
            serde_json::json!({"code": "CURSOR_EXPIRED", "message": "generation expired", "snapshot_watermark": 10}),
        ),
        // ADR-041 S4: the 410 handler getRuns, then refetches the first page at the same H.
        ("200 OK", s3_q6_run_json("R-expired", 10)),
        (
            "200 OK",
            serde_json::json!({"items": [s3_q6_item_json("old", 1)], "next_cursor": "generation2-page2", "watermark": 10}),
        ),
    ]);
    let conn = super::Conn::new(dir.path(), host);
    let mut app = App::open(dir.path());
    app.attach("R-expired", "RUNNING");
    let snapshot = s3_q6_run_json("R-expired", 10);
    app.projection(&snapshot);
    super::load_inputs_history(&mut app, &conn, &snapshot);
    super::pages::drain(&mut app, &conn);
    let _ = screen(&app, 120, 24);
    app.key(key(KeyCode::PageUp));
    let req = app.take_pending_inputs_page().expect("first continuation");
    super::load_next_inputs_page(&mut app, &conn, req);
    super::pages::drain(&mut app, &conn);
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("分页已过期，快照水位 10"),
        "410 must name the top-level snapshot watermark:\n{shown}"
    );
    app.key(key(KeyCode::PageUp));
    let retry = app.take_pending_inputs_page();
    stop.store(true, Ordering::SeqCst);
    handle.join().expect("server join");
    let paths = seen.lock().unwrap().clone();
    assert_eq!(
        paths.len(),
        4,
        "410 must getRun and re-fetch the first page at the same H: {paths:?}"
    );
    assert!(
        paths[2].contains("/v1/runs/") && !paths[2].contains("/inputs"),
        "the refetch starts with getRun: {paths:?}"
    );
    assert!(
        paths[3].contains("/inputs") && !paths[3].contains("cursor="),
        "the same-H refresh restarts at the first page: {paths:?}"
    );
    assert_eq!(
        retry.expect("new generation continuation").cursor,
        "generation2-page2"
    );
}

#[test]
fn reviewer_r2_new_page_must_not_evict_seed_of_recent_live_input() {
    use hoh_core::persistence::{InputStateItem, InputsPage};
    let items: Vec<InputStateItem> = (1..=1000)
        .map(|i| {
            let mut value = s3_q6_item_json(&format!("in-{i:04}"), i);
            value["state"] = serde_json::json!("QUEUED");
            serde_json::from_value(value).unwrap()
        })
        .collect();
    let mut proj = super::fold::Projection::default();
    proj.seed_inputs(2000, &items);
    proj.absorb_all(&[serde_json::json!({"seq": 2001, "kind": "input.delivered", "payload": {"input_id": "in-0001", "to": "DELIVERED"}})]);
    assert_eq!(proj.inputs["in-0001"].path, vec!["QUEUED", "DELIVERED"]);
    let page = InputsPage {
        items: vec![serde_json::from_value(s3_q6_item_json("in-1001", 1001)).unwrap()],
        next_cursor: None,
        watermark: 2000,
    };
    assert!(proj.append_inputs_page(2000, &page));
    assert_eq!(proj.inputs.len(), 1000);
    assert_eq!(
        proj.inputs["in-0001"].path,
        vec!["QUEUED", "DELIVERED"],
        "latest live input loses its seeded QUEUED state when an older page arrives"
    );
    assert_eq!(proj.inputs["in-0001"].role.as_deref(), Some("commander"));
}

/// A link whose reader is this test: `send` is what the reader thread would hand the shell.
/// The host is never asked (no run event is sent), so nothing is started or read.
fn s4_manual_link(dir: &std::path::Path) -> (super::Link, std::sync::mpsc::Sender<super::Got>) {
    let (send, events) = std::sync::mpsc::channel();
    let link = super::Link {
        project_events: false,
        connection: crate::connection::Connection::open(
            dir,
            crate::client::HostInfo {
                pid: 1,
                socket: dir.join("no-host.sock"),
                token: "t".to_owned(),
            },
        ),
        run_id: "R".to_owned(),
        events,
        budget: Default::default(),
        stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    (link, send)
}

fn s4_note(seq: i64) -> serde_json::Value {
    serde_json::json!({
        "seq": seq, "run_id": "R", "project_id": "p", "kind": "public.message",
        "payload": {"text": format!("note-{seq}"), "speaker": "system"}
    })
}

/// T07S4B2-R-1352: the attach window is on screen once before the events that came after it. The reader has filled the
/// queue while the measured table was loading; without the yield the first frame already shows the backlog and the
/// pinned window is never drawn. Nothing is lost: the next call takes the backlog. A window of a later reconnect
/// (events were applied before it) does not yield.
#[test]
fn t07s4b2b_the_first_window_is_drawn_before_its_backlog() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (link, send) = s4_manual_link(dir.path());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    let window = |seq: i64| {
        super::Got::Window(Box::new(super::feed::Window {
            snapshot: serde_json::json!({"run_id": "R", "watermark": seq}),
            events: vec![s4_note(seq)],
            older: false,
            bindings: Vec::new(),
            mode: None,
            inputs: None,
        }))
    };
    let shows = |app: &App, text: &str| screen(app, 100, 24).iter().any(|r| r.contains(text));
    for got in [
        window(5),
        super::Got::Up,
        super::Got::Event(s4_note(6)),
        super::Got::Event(s4_note(7)),
    ] {
        send.send(got).expect("send");
    }
    assert!(
        super::take_events(&mut app, &link),
        "the window changes the screen"
    );
    assert!(shows(&app, "note-5"), "{:#?}", screen(&app, 100, 24));
    assert!(
        !shows(&app, "note-6"),
        "the backlog is applied before the attach window was drawn: {:#?}",
        screen(&app, 100, 24)
    );
    assert!(super::take_events(&mut app, &link));
    assert!(
        shows(&app, "note-6") && shows(&app, "note-7"),
        "{:#?}",
        screen(&app, 100, 24)
    );

    for got in [window(9), super::Got::Event(s4_note(10))] {
        send.send(got).expect("send");
    }
    assert!(super::take_events(&mut app, &link));
    assert!(
        shows(&app, "note-9") && shows(&app, "note-10"),
        "a later window waits for no frame: {:#?}",
        screen(&app, 100, 24)
    );
}

/// M4T02S4-101 / M4T02S4-205, the yield path. A key is waiting after every message, so the
/// loop yields at `Up`, at the last catch-up event and at the host's `upto`. Stale is a pending
/// re-check, so the yields only postpone it: once the stream has delivered everything up to
/// the reconnect point, stale is gone, with no getRun and no project-wide watermark.
#[test]
fn s4_stale_clears_although_a_key_waits_at_up_and_at_the_last_catch_up_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (link, send) = s4_manual_link(dir.path());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    for got in [
        super::Got::Up,
        super::Got::Event(s4_note(1)),
        super::Got::Event(s4_note(2)),
        super::Got::Caught(2),
        super::Got::Down,
    ] {
        send.send(got).expect("send");
    }
    super::take_events(&mut app, &link);
    assert!(app.is_stale(), "the drop marks stale");
    // Reconnect: Up, 2 again, 3, then the host's `upto 9` (another run's events reach 9).
    for got in [
        super::Got::Up,
        super::Got::Event(s4_note(2)),
        super::Got::Event(s4_note(3)),
    ] {
        send.send(got).expect("send");
    }
    let one_then_yield = || {
        let calls = std::cell::Cell::new(0u32);
        move || {
            let n = calls.get();
            calls.set(n + 1);
            n > 0
        }
    };
    for _ in 0..3 {
        super::take_events_until(&mut app, &link, one_then_yield());
    }
    assert!(
        app.is_stale(),
        "up and the replay alone do not end stale before the stream is caught up"
    );
    send.send(super::Got::Caught(9)).expect("send");
    super::take_events_until(&mut app, &link, one_then_yield());
    // A key is still waiting on the next turn and nothing more comes from the link. The
    // pending re-check runs before that yield, so stale cannot stay for want of a new event.
    super::take_events_until(&mut app, &link, || true);
    assert!(
        !app.is_stale(),
        "a key waiting at the catch-up point must not skip the stale re-check"
    );
    let rows = screen(&app, 100, 20);
    assert!(
        rows.last()
            .is_some_and(|r| r.contains("#3") && !r.contains("stale")),
        "{rows:#?}"
    );
}

/// The pending submission of `text` on a role app, resolved to `developer`, drained the way
/// the product loop drains it (no library acceptance). Returns its exchange id.
fn s4_pending_to_developer(app: &mut App, text: &str) -> String {
    app.paste(text);
    app.key(key(KeyCode::Enter));
    let taken = app.take_held_requests();
    let (id, request) = taken.into_iter().next().expect("a target resolution");
    let Request::ResolveTarget {
        name,
        text,
        draft,
        role_only,
    } = request
    else {
        panic!("not a target resolution: {request:?}");
    };
    app.target(&id, &name, &text, &draft, role_only);
    let queued = app.take_held_requests();
    assert!(
        matches!(queued.as_slice(), [(qid, Request::InputTo { role, .. })] if qid == &id && role == "developer"),
        "{queued:?}"
    );
    id
}

/// M4T02S4-202 item 1. Before its 202 a submission is not in the transcript: no `你：`, no
/// `→ role`, no history entry; only the neutral `提交中…`. The 202 opens it once.
#[test]
fn s4_a_pending_submission_has_no_user_block_history_or_target_line_before_202() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    let shown = screen(&app, 120, 24).join("\n");
    assert!(!shown.contains("你："), "{shown}");
    assert!(!shown.contains("→ developer"), "{shown}");
    assert!(shown.contains("提交中"), "{shown}");
    assert!(History::load(dir.path()).entries().is_empty());
    assert_eq!(app.editor_text(), "@developer first");
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some("cmd-1".to_owned()),
        }),
    );
    let shown = screen(&app, 120, 24).join("\n");
    assert_eq!(shown.matches("你：@developer first").count(), 1, "{shown}");
    assert!(shown.contains("→ developer"), "{shown}");
    assert!(!shown.contains("提交中"), "{shown}");
    assert_eq!(History::load(dir.path()).entries(), ["@developer first"]);
    assert_eq!(app.editor_text(), "");
}

/// M4T02S4-103, experiment E2. Keys typed while the submission is in flight belong to the
/// editor. The 202 removes only the accepted text, so nothing accepted is sent again.
#[test]
fn s4_e2_a_202_removes_only_the_accepted_text_and_keeps_the_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    typed(&mut app, "second");
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_held_requests().is_empty(),
        "Enter while in flight is not a new command"
    );
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some("cmd-1".to_owned()),
        }),
    );
    assert_eq!(app.editor_text(), "second");
}

#[cfg(debug_assertions)]
/// M4T02S4-103 / M4T02S4-202, experiment E3. A pre-acceptance 503 leaves the editor as the
/// user left it: their in-flight edit stays, nothing is overwritten. The target stays, no user
/// block or history entry is added, and the refusal is pinned so later events keep it on screen.
#[test]
fn s4_e3_a_503_keeps_the_edit_and_the_target_and_pins_the_refusal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    typed(&mut app, "second");
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: vec!["输入未接受：DB_FULL：the database is full".to_owned()],
            awaiting: None,
        }),
    );
    assert_eq!(app.editor_text(), "@developer firstsecond");
    assert_eq!(app.target_debug(), "developer");
    for seq in 1..=40 {
        app.event(&progress(seq));
    }
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("输入未接受：DB_FULL"), "{shown}");
    assert!(!shown.contains("你："), "{shown}");
    assert!(!shown.contains("提交中"), "{shown}");
    assert!(History::load(dir.path()).entries().is_empty());
    // An unchanged editor still holds the draft verbatim.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: vec!["输入未接受：DB_BUSY：busy".to_owned()],
            awaiting: None,
        }),
    );
    assert_eq!(app.editor_text(), "@developer first");
}

/// M4T02S4-106 / M4T02S4-202 (the interleaved exchange). While the input is in flight the user
/// cycles the mode, which opens its own exchange. The refusal names the input by its exchange
/// id: the mode exchange stays, and the refused input never appears as `你：`.
#[test]
fn s4_a_refusal_names_its_exchange_when_another_one_opened_meanwhile() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    app.key(key(KeyCode::BackTab));
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: vec!["输入未接受：DB_FULL：full".to_owned()],
            awaiting: None,
        }),
    );
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("你：切换模式"), "{shown}");
    assert!(!shown.contains("你：@developer first"), "{shown}");
    assert!(shown.contains("输入未接受：DB_FULL"), "{shown}");
    assert_eq!(
        app.take_held_requests()
            .into_iter()
            .map(|(_, request)| request)
            .collect::<Vec<_>>(),
        [Request::CycleMode]
    );
}

/// M4T02S4-104, experiment E4. `@developer first⏎tail⏎` in one read: the tail waits. After a
/// refusal it is dropped, so its Enter cannot carry the refused text into a new command. After
/// an acceptance the same tail is typed and its Enter is the next command.
#[test]
fn s4_e4_the_same_read_tail_is_dropped_after_a_refusal_and_typed_after_a_202() {
    use super::input::Decoder;
    for accepted in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let mut decoder = Decoder::default();
        decoder.feed(b"@developer first\rtail\r");
        let mut deferred = std::collections::VecDeque::new();
        let mut dirty = false;
        assert_eq!(
            super::handle(
                &mut app,
                &mut decoder,
                false,
                || 0,
                &mut dirty,
                &mut deferred
            ),
            None
        );
        assert!(!deferred.is_empty(), "the tail waits for the hold");
        let taken = app.take_held_requests();
        let (id, request) = taken.into_iter().next().expect("resolution");
        let Request::ResolveTarget {
            name,
            text,
            draft,
            role_only,
        } = request
        else {
            panic!("{request:?}");
        };
        app.target(&id, &name, &text, &draft, role_only);
        let _ = app.take_held_requests();
        let sent = if accepted {
            super::Sent {
                said: Vec::new(),
                awaiting: Some("cmd-1".to_owned()),
            }
        } else {
            super::Sent {
                said: vec!["输入未接受：DB_BUSY：busy".to_owned()],
                awaiting: None,
            }
        };
        super::deliver_input(&mut app, &id, Some(sent));
        let (jobs, _effects) = std::sync::mpsc::channel();
        let mut in_flight = 0u64;
        assert_eq!(
            super::settle_tail(
                &mut app,
                &None,
                &jobs,
                &mut in_flight,
                &mut deferred,
                &mut dirty
            ),
            None
        );
        assert!(deferred.is_empty());
        let next = app.take_held_requests();
        if accepted {
            assert_eq!(
                next.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
                [Request::Input("tail".to_owned())]
            );
        } else {
            assert!(
                next.is_empty(),
                "the refused tail became a command: {next:?}"
            );
            assert_eq!(app.editor_text(), "@developer first");
        }
    }
}

/// M4T02S4-109 / 300 / 302 (DC-M4T02S4b items 1 and 2). An echo is bound to the pending
/// submission by its id only. One under an id no submission knows is the host fact it is, drawn
/// once whatever its text and seq: the old input another client committed while the stream was
/// down, and a retry's echo that beat its 202. The submission stays pending and the draft stays.
/// When the 202 names the retry's id, the exchange binds to that block: no second user block.
#[test]
fn s4_an_echo_under_an_unknown_id_is_a_host_fact_until_the_202_links_its_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    typed(&mut app, "继续");
    app.key(key(KeyCode::Enter));
    let (id, request) = app.take_held_requests().into_iter().next().expect("input");
    assert_eq!(request, Request::Input("继续".to_owned()));
    app.bind_command(&id, "cmd-bound");
    let echo = |seq: i64, input: &str| {
        serde_json::json!({
            "seq": seq, "run_id": "R", "project_id": "p", "kind": "public.message",
            "payload": {"text": "继续", "speaker": "user", "input_id": input}
        })
    };
    // Committed by another client after Enter, same text: not this submission's.
    app.event(&echo(60, "old-input"));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(
        shown.contains("提交中"),
        "an echo under an unknown id accepted the submission:\n{shown}"
    );
    assert_eq!(app.editor_text(), "继续");
    assert_eq!(
        shown.matches("你：继续").count(),
        1,
        "the host fact is drawn once:\n{shown}"
    );
    assert!(History::load(dir.path()).entries().is_empty());
    // The retry's echo, under the id its new UUID minted, beats the worker's 202.
    let retry = "cmd-retry";
    let input = hoh_core::ids::child_id(retry, "input");
    app.event(&echo(61, &input));
    let shown = screen(&app, 120, 24).join("\n");
    assert!(shown.contains("提交中"), "{shown}");
    assert_eq!(app.editor_text(), "继续");
    assert_eq!(app.submission_state(), Some(State::Pending));
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some(retry.to_owned()),
        }),
    );
    let shown = screen(&app, 120, 24).join("\n");
    assert!(!shown.contains("提交中"), "{shown}");
    assert_eq!(app.editor_text(), "");
    assert_eq!(app.submission_state(), Some(State::Accepted));
    // The retry's block is the exchange; the old echo stays a host fact. No second block.
    assert_eq!(
        shown.matches("你：继续").count(),
        2,
        "one old fact and one accepted exchange:\n{shown}"
    );
    assert!(
        shown.contains("已接受"),
        "the bound echo is the accepted fact:\n{shown}"
    );
    assert_eq!(
        app.exchange_aliases(),
        [(
            "你：继续".to_owned(),
            vec![
                "cmd-bound".to_owned(),
                "cmd-bound/input".to_owned(),
                "cmd-retry".to_owned(),
                "cmd-retry/input".to_owned(),
            ],
            Some("已接受".to_owned()),
            None,
        )]
    );
    // The first POST's id was refused (409): its receipt is no longer awaited; the retry's is.
    assert_eq!(app.awaiting_ids(), ["cmd-retry"]);
    assert_eq!(History::load(dir.path()).entries(), ["继续"]);
}

/// M4T02S4-401 (mutant R2-M6). The acceptance event names the bound id before the worker's 202:
/// the event alone opens the exchange, and the 202 that follows neither opens a second exchange
/// nor puts the consumed id back into `awaiting`; a later event under that id records no second
/// receipt. Intake rejections name only the input child id (M4A-251); so does an echo.
#[test]
fn s4_an_acceptance_event_before_the_202_opens_the_exchange_once_and_the_202_awaits_nothing() {
    let accepted = serde_json::json!({
        "seq": 10, "run_id": "R", "project_id": "p", "kind": "input.accepted",
        "payload": {"command_id": "C", "input_id": "C/input"}
    });
    let rejected = serde_json::json!({
        "seq": 10, "run_id": "R", "project_id": "p", "kind": "input.rejected",
        "payload": {"input_id": "C/input", "reason": "no such role"}
    });
    let echo = serde_json::json!({
        "seq": 10, "run_id": "R", "project_id": "p", "kind": "public.message",
        "payload": {"text": "first", "speaker": "user", "input_id": "C/input"}
    });
    // (event, the answer after it, the error after it, what is still awaited, the answer after
    // one more event under C: the receipt still awaited is recorded once, never twice)
    for (event, answer, error, awaited, later_answer) in [
        (
            accepted,
            "→ developer · 已排队",
            None,
            vec![],
            "→ developer · 已排队",
        ),
        (
            rejected,
            "→ developer",
            Some("输入未应用：no such role"),
            vec![],
            "→ developer",
        ),
        (
            echo,
            "→ developer · 已接受",
            None,
            vec!["C".to_owned()],
            "→ developer · 已接受 · 已排队",
        ),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let id = s4_pending_to_developer(&mut app, "@developer first");
        app.bind_command(&id, "C");
        assert_eq!(app.awaiting_ids(), ["C"]);
        app.event(&event);
        assert_eq!(app.submission_state(), Some(State::Accepted), "{event}");
        let shown = screen(&app, 120, 24).join("\n");
        assert_eq!(shown.matches("你：@developer first").count(), 1, "{shown}");
        assert!(!shown.contains("提交中"), "{shown}");
        super::deliver_input(
            &mut app,
            &id,
            Some(super::Sent {
                said: Vec::new(),
                awaiting: Some("C".to_owned()),
            }),
        );
        assert_eq!(
            app.awaiting_ids(),
            awaited,
            "the 202 re-inserted a consumed id"
        );
        assert_eq!(
            app.exchange_aliases(),
            [(
                "你：@developer first".to_owned(),
                vec!["C".to_owned(), "C/input".to_owned()],
                Some(answer.to_owned()),
                error.map(str::to_owned),
            )],
            "{event}"
        );
        // A later event under the same id is not a second receipt.
        let later = serde_json::json!({
            "seq": 11, "run_id": "R", "project_id": "p", "kind": "input.queued",
            "payload": {"command_id": "C", "input_id": "C/input"}
        });
        app.event(&later);
        assert_eq!(app.awaiting_ids(), Vec::<String>::new(), "{event}");
        let (_, _, late_answer, _) = app.exchange_aliases()[0].clone();
        assert_eq!(
            late_answer.as_deref(),
            Some(later_answer),
            "a receipt was recorded twice (or not once) after the 202: {event}"
        );
        assert_eq!(app.submission_state(), Some(State::Accepted));
    }
}

/// M4T02S4-402 (DC-M4T02S4b item 1). The target resolution's getRun ends in a host error, or
/// the host no longer knows the run: a pre-acceptance failure of the worker path. The draft and
/// the target stay, there is no user block, no history entry and no `InputTo`; the reason is
/// pinned. Only a shell with no attached Run refuses locally and clears the draft.
#[test]
fn s4_a_host_error_resolving_the_target_keeps_the_draft_and_the_target() {
    use crate::client::{Failure, HostInfo};
    for run in [
        Err(Failure::unreachable("the host did not answer")),
        Ok(None),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let id = s4_pending_unresolved(&mut app, "@developer kept");
        let conn = super::Conn::new(
            dir.path(),
            HostInfo {
                pid: 1,
                socket: dir.path().join("no-host.sock"),
                token: "t".to_owned(),
            },
        );
        let request = Request::ResolveTarget {
            name: "developer".to_owned(),
            text: "kept".to_owned(),
            draft: "@developer kept".to_owned(),
            role_only: false,
        };
        super::resolve_target(&mut app, &conn, &id, request, Some(run), Some("R"));
        assert_eq!(app.submission_state(), Some(State::Refused));
        assert_eq!(app.editor_text(), "@developer kept");
        assert_eq!(app.selected_target(), "developer");
        assert!(
            app.refusal_line()
                .is_some_and(|line| line.starts_with("输入未发送"))
        );
        assert!(app.take_held_requests().is_empty(), "an InputTo was queued");
        let shown = screen(&app, 120, 24).join("\n");
        assert!(!shown.contains("你："), "{shown}");
        assert!(!shown.contains("提交中"), "{shown}");
        assert!(History::load(dir.path()).entries().is_empty());
    }
    // No attached Run at all: local, as before AC-010-03.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    typed(&mut app, "@developer kept");
    app.key(key(KeyCode::Enter));
    let (id, request) = app
        .take_held_requests()
        .into_iter()
        .next()
        .expect("resolution");
    let conn = super::Conn::new(
        dir.path(),
        HostInfo {
            pid: 1,
            socket: dir.path().join("no-host.sock"),
            token: "t".to_owned(),
        },
    );
    super::resolve_target(&mut app, &conn, &id, request, None, None);
    assert_eq!(app.submission_state(), Some(State::Discarded));
    assert_eq!(app.editor_text(), "");
    assert_eq!(History::load(dir.path()).entries(), ["@developer kept"]);
}

/// M4T02S4-404. `App::attach` resets the pinned refusal and the dropped tail of the run left
/// behind: the old refusal is not drawn on the new run, and a tail typed on the new run is typed.
#[test]
fn s4_attach_resets_the_refusal_and_the_drop_tail() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = role_app(dir.path(), serde_json::json!([]));
    let id = s4_pending_to_developer(&mut app, "@developer first");
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: vec!["输入未接受：DB_FULL：full".to_owned()],
            awaiting: None,
        }),
    );
    assert!(app.refusal_line().is_some());
    assert!(screen(&app, 120, 24).join("\n").contains("输入未接受"));
    let mut deferred = std::collections::VecDeque::new();
    deferred.push_back(super::HeldInput::Key(key(KeyCode::Char('x'))));
    app.attach("R2", "RUNNING");
    assert_eq!(app.refusal_line(), None);
    assert!(
        !screen(&app, 120, 24).join("\n").contains("输入未接受"),
        "the old run's refusal is drawn on the new one"
    );
    let (jobs, _effects) = std::sync::mpsc::channel();
    let mut in_flight = 0u64;
    let mut dirty = false;
    assert_eq!(
        super::settle_tail(
            &mut app,
            &None,
            &jobs,
            &mut in_flight,
            &mut deferred,
            &mut dirty
        ),
        None
    );
    assert!(deferred.is_empty());
    assert_eq!(
        app.editor_text(),
        "@developer firstx",
        "the tail was dropped"
    );
}

/// M4T02S4-114 / M4T02S4-403 (mutant R2-M7). A Ctrl+C menu choice in a same-read tail after an
/// accepted submission goes to the worker as PauseRun or CancelRun, as if chosen now; the shell
/// stays and the exchange opens when the effect comes back. Ctrl+C is never queued: in the tail
/// the first one clears the editor that holds the draft (decision 35) and the second opens the
/// menu at once; the arrow and Enter wait for the hold and are applied by `settle_tail`.
#[test]
fn s4_the_tail_pause_and_cancel_after_an_acceptance_are_sent_not_left() {
    use super::input::Decoder;
    for (tail, keys, kind, label) in [
        (&b"\x03\x03\x1b[B\r"[..], 4, "PauseRun", "暂停"),
        (&b"\x03\x03\x1b[B\x1b[B\r"[..], 5, "CancelRun", "取消任务"),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let (link, _send) = s4_manual_link(dir.path());
        let mut link = Some(link);
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let mut decoder = Decoder::default();
        let mut read = b"@developer first\r".to_vec();
        read.extend_from_slice(tail);
        decoder.feed(&read);
        let mut deferred = std::collections::VecDeque::new();
        let mut dirty = false;
        assert_eq!(
            super::handle(
                &mut app,
                &mut decoder,
                false,
                || 0,
                &mut dirty,
                &mut deferred
            ),
            None
        );
        assert_eq!(
            deferred.len(),
            keys - 2,
            "the arrow and Enter wait for the hold; the two Ctrl+C do not"
        );
        assert_eq!(app.editor_text(), "", "the first Ctrl+C cleared the draft");
        assert!(
            screen(&app, 120, 24).join("\n").contains("脱离"),
            "the second Ctrl+C did not open the menu"
        );
        // The draw thread resolves the target; the queued InputTo is drained, not typed.
        let (id, request) = app
            .take_held_requests()
            .into_iter()
            .next()
            .expect("resolution");
        let Request::ResolveTarget {
            name,
            text,
            draft,
            role_only,
        } = request
        else {
            panic!("{request:?}")
        };
        app.target(&id, &name, &text, &draft, role_only);
        assert!(
            matches!(
                app.take_held_requests().as_slice(),
                [(qid, Request::InputTo { .. })] if qid == &id
            ),
            "the InputTo was not queued"
        );
        assert_eq!(
            deferred.len(),
            keys - 2,
            "resolving the target applied the tail"
        );
        super::deliver_input(
            &mut app,
            &id,
            Some(super::Sent {
                said: Vec::new(),
                awaiting: Some("cmd-1".to_owned()),
            }),
        );
        let (jobs, effects) = std::sync::mpsc::channel();
        let mut in_flight = 0u64;
        assert_eq!(
            super::settle_tail(
                &mut app,
                &link,
                &jobs,
                &mut in_flight,
                &mut deferred,
                &mut dirty
            ),
            None,
            "{kind}: the shell left instead of sending"
        );
        assert!(deferred.is_empty());
        assert_eq!(in_flight, 1, "{kind} was not sent");
        let job = effects
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("a job");
        assert!(matches!(job.work, super::worker::Work::Control(k) if k == kind));
        assert_eq!(job.exchange_id, "");
        assert!(
            !screen(&app, 120, 24).join("\n").contains("脱离"),
            "the menu stayed open"
        );
        // The exchange opens with the worker's line, as for a choice made now.
        let conn = super::Conn::new(
            dir.path(),
            crate::client::HostInfo {
                pid: 1,
                socket: dir.path().join("no-host.sock"),
                token: "t".to_owned(),
            },
        );
        super::apply_effect(
            &mut app,
            &conn,
            &mut link,
            super::worker::Effect {
                exchange_id: String::new(),
                work: super::worker::Work::Control(kind.to_owned()),
                done: super::worker::Done::Control {
                    kind: kind.to_owned(),
                    line: format!("{kind} 已受理"),
                },
            },
        );
        let shown = screen(&app, 120, 24).join("\n");
        assert_eq!(shown.matches(label).count(), 1, "{shown}");
        assert!(shown.contains(&format!("{kind} 已受理")), "{shown}");
    }
}

/// The pending submission of `text` to `developer`, with its target resolved and the `InputTo`
/// drained, but no id bound: the state between resolution and dispatch.
fn s4_pending_unresolved(app: &mut App, text: &str) -> String {
    app.paste(text);
    app.key(key(KeyCode::Enter));
    assert_eq!(app.editor_text(), text, "the draft stays in the editor");
    let mut id = None;
    for (exchange_id, request) in app.take_held_requests() {
        let Request::ResolveTarget {
            name,
            text,
            draft,
            role_only,
        } = request
        else {
            panic!("not a target resolution: {request:?}");
        };
        app.target(&exchange_id, &name, &text, &draft, role_only);
        id = Some(exchange_id);
    }
    let queued = app.take_held_requests();
    assert!(
        matches!(queued.as_slice(), [(qid, Request::InputTo { role, .. })] if Some(qid) == id.as_ref() && role == "developer"),
        "{queued:?}"
    );
    id.expect("a resolution")
}

/// One exchange as the tests compare it: user line, aliases, answer, error.
type Ex = super::app::ExchangeSummary;

/// What the state machine's tests observe after a fact.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    state: Option<State>,
    editor: String,
    target: String,
    history: Vec<String>,
    /// Rows of the 120×24 screen that start a user block.
    user_blocks: usize,
    /// The neutral `提交中…` marker is on screen.
    marker: bool,
    refusal: Option<String>,
    /// The refusal asked for its same-read tail to be dropped (M4T02S4-602).
    drop_tail: bool,
    /// The transcript's notices, oldest first (M4T02S4-602: a refusal written a second time
    /// into the transcript is a red row).
    notices: Vec<String>,
    awaiting: Vec<String>,
    exchanges: Vec<Ex>,
}

fn observe(app: &App, dir: &std::path::Path) -> Seen {
    let shown = screen(app, 120, 24).join("\n");
    Seen {
        state: app.submission_state(),
        editor: app.editor_text().to_owned(),
        target: app.selected_target().to_owned(),
        history: History::load(dir).entries().to_vec(),
        user_blocks: shown
            .lines()
            .filter(|row| row.trim_start().starts_with("你："))
            .count(),
        marker: shown.contains("提交中"),
        refusal: app.refusal_line().map(str::to_owned),
        drop_tail: app.drop_tail_pending(),
        notices: app.notices().to_vec(),
        awaiting: app.awaiting_ids().to_vec(),
        exchanges: app.exchange_aliases(),
    }
}

/// The states a submission can be in when a fact comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// No submission in this shell.
    None,
    /// Enter and resolution done, no command bound yet.
    Unbound,
    /// The draw thread bound `C` before the POST.
    Bound,
    /// The 202 for `C` came.
    Accepted202,
    /// `input.accepted` naming `C` came before the 202.
    AcceptedEvent,
    /// The worker's refusal came.
    Refused,
    /// A local refusal (no attached Run) came.
    Discarded,
}

/// The facts, applied through the handler that carries each in the product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// `bind_command` of a second id.
    Bound,
    /// The 202 for the bound id.
    AcceptedBound,
    /// The 202 for a new id (a stale revision's retry).
    AcceptedRetry,
    /// A StartRun's 202.
    AcceptedNone,
    /// `input.accepted` carrying the command id.
    EventCommand,
    /// The intake's rejection naming the input child id (M4A-251).
    EventRejected,
    /// The user echo carrying the input child id.
    EventEcho,
    /// A user echo under an id no submission knows, with the same text.
    EventUnknown,
    /// `input.accepted` under the retry's ids, before its 202.
    EventRetry,
    /// A pre-acceptance 503.
    Failed,
    /// The draw thread found no attached Run.
    LocalRefusal,
    /// The target picker was closed.
    Withdrawn,
    /// The worker's PauseRun result.
    Control,
}

const ECHO_ROW: &str = "你：first";

/// M4T02S4-602. The table is built from the machine's own variants. No `_` arm: a new
/// `app::State` fails to compile here until the table has a row for it.
fn start_of(state: State) -> Start {
    match state {
        State::Pending => Start::Unbound,
        State::Accepted => Start::Accepted202,
        State::Refused => Start::Refused,
        State::Discarded => Start::Discarded,
    }
}

/// M4T02S4-602. No `_` arm: a new `app::Fact` fails to compile here until the table has a row
/// for it.
fn act_of(fact: Fact) -> Act {
    match fact {
        Fact::Bound { .. } => Act::Bound,
        Fact::Accepted { .. } => Act::AcceptedBound,
        Fact::Event { .. } => Act::EventCommand,
        Fact::Failed { .. } => Act::Failed,
        Fact::LocalRefusal { .. } => Act::LocalRefusal,
        Fact::Withdrawn => Act::Withdrawn,
        Fact::Control { .. } => Act::Control,
    }
}

const DRAFT: &str = "@developer first";
const USER: &str = "你：@developer first";
const C: &str = "C";
const CI: &str = "C/input";
const C2: &str = "C2";
const C2I: &str = "C2/input";
const CR: &str = "CR";
const CRI: &str = "CR/input";
const PAUSE: &str = "你：暂停";
const FAILED: &str = "输入未接受：DB_BUSY：busy";
const LOCAL: &str = "输入未发送：没有附着的 Run";

fn ex(user: &str, aliases: &[&str], answer: Option<&str>, error: Option<&str>) -> Ex {
    (
        user.to_owned(),
        aliases.iter().map(|id| (*id).to_owned()).collect(),
        answer.map(str::to_owned),
        error.map(str::to_owned),
    )
}

fn ids(aliases: &[&str]) -> Vec<String> {
    aliases.iter().map(|id| (*id).to_owned()).collect()
}

fn build(start: Start, dir: &std::path::Path) -> (App, String) {
    let mut app = role_app(dir, serde_json::json!([]));
    let mut id = "local-9".to_owned();
    if start != Start::None {
        id = s4_pending_unresolved(&mut app, DRAFT);
    }
    if matches!(
        start,
        Start::Bound | Start::Accepted202 | Start::AcceptedEvent | Start::Refused
    ) {
        app.bind_command(&id, C);
    }
    match start {
        Start::Accepted202 => super::deliver_input(
            &mut app,
            &id,
            Some(super::Sent {
                said: Vec::new(),
                awaiting: Some(C.to_owned()),
            }),
        ),
        Start::AcceptedEvent => {
            app.event(&serde_json::json!({
                "seq": 10, "run_id": "R", "project_id": "p", "kind": "input.accepted",
                "payload": {"command_id": C, "input_id": CI}
            }));
        }
        Start::Refused => super::deliver_input(
            &mut app,
            &id,
            Some(super::Sent {
                said: vec![FAILED.to_owned()],
                awaiting: None,
            }),
        ),
        Start::Discarded => super::deliver_input(&mut app, &id, None),
        _ => {}
    }
    (app, id)
}

fn apply(app: &mut App, id: &str, act: Act) {
    match act {
        Act::Bound => app.bind_command(id, C2),
        Act::AcceptedBound => super::deliver_input(
            app,
            id,
            Some(super::Sent {
                said: Vec::new(),
                awaiting: Some(C.to_owned()),
            }),
        ),
        Act::AcceptedRetry => super::deliver_input(
            app,
            id,
            Some(super::Sent {
                said: Vec::new(),
                awaiting: Some(CR.to_owned()),
            }),
        ),
        Act::AcceptedNone => app.settle(id, Fact::Accepted { command_id: None }),
        Act::EventCommand => {
            app.event(&serde_json::json!({
                "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.accepted",
                "payload": {"command_id": C, "input_id": CI}
            }));
        }
        Act::EventRejected => {
            app.event(&serde_json::json!({
                "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.rejected",
                "payload": {"input_id": CI, "reason": "no such role"}
            }));
        }
        Act::EventEcho => {
            app.event(&serde_json::json!({
                "seq": 20, "run_id": "R", "project_id": "p", "kind": "public.message",
                "payload": {"text": "first", "speaker": "user", "input_id": CI}
            }));
        }
        Act::EventUnknown | Act::EventRetry => {
            app.event(&serde_json::json!({
                "seq": 20, "run_id": "R", "project_id": "p",
                "kind": if act == Act::EventUnknown { "public.message" } else { "input.accepted" },
                "payload": {"text": "first", "speaker": "user", "input_id": CRI, "command_id": CR}
            }));
        }
        Act::Failed => super::deliver_input(
            app,
            id,
            Some(super::Sent {
                said: vec!["输入未接受：DB_FULL：full".to_owned()],
                awaiting: None,
            }),
        ),
        Act::LocalRefusal => super::deliver_input(app, id, None),
        Act::Withdrawn => app.settle(id, Fact::Withdrawn),
        Act::Control => super::control(app, "PauseRun", "PauseRun 已受理".to_owned()),
    }
}

/// DC-M4T02S4b item 3. The submission state machine, table-driven: each state by each effect,
/// event and failure kind, with the transition, the draft and target, the history, the drawn
/// user blocks, the `提交中…` marker, the pinned refusal, whether its same-read tail is dropped,
/// the transcript's notices, `awaiting` and the exchanges. Every fact goes through the handler
/// that carries it in the product. Every (state, fact) pair has its own expected row: none falls
/// through a default.
///
/// M4T02S4-602: the iterated states and facts are the machine's own variants, through
/// [`start_of`] and [`act_of`], which have no `_` arm. A new `State` or `Fact` fails to compile
/// here until the table has a row for it. `Seen` carries the notices and `drop_tail`, so a
/// refusal written twice (M4T02S4-600) is a red row, not an unseen one.
///
/// Mutants: no promote (R2-M6) fails `Bound x EventCommand` and `Bound x EventEcho`; promoting on
/// body equality fails `Unbound x EventUnknown` and `Bound x EventUnknown`; re-inserting a
/// consumed id (401, 500) fails `AcceptedEvent x AcceptedBound` and `AcceptedEvent x Bound`; a
/// local refusal that discards after a POST fails `Bound x LocalRefusal`; a refusal that leaves
/// its ids awaited (601) fails `Bound x Failed`; an intake rejection of a retired id said as an
/// unattributed notice (601, decision 49) fails `Refused x EventRejected`.
#[test]
fn s4_the_submission_state_machine_each_state_by_each_fact() {
    /// One expected observation: every field of `Seen`, spelled out per row.
    #[allow(clippy::too_many_arguments)]
    fn s(
        state: Option<State>,
        editor: &str,
        target: &str,
        history: &[&str],
        user_blocks: usize,
        marker: bool,
        refusal: Option<&str>,
        drop_tail: bool,
        notices: &[&str],
        awaiting: &[&str],
        exchanges: &[Ex],
    ) -> Seen {
        Seen {
            state,
            editor: editor.to_owned(),
            target: target.to_owned(),
            history: history.iter().map(|h| (*h).to_owned()).collect(),
            user_blocks,
            marker,
            refusal: refusal.map(str::to_owned),
            drop_tail,
            notices: notices.iter().map(|n| (*n).to_owned()).collect(),
            awaiting: ids(awaiting),
            exchanges: exchanges.to_vec(),
        }
    }
    let full = "输入未接受：DB_FULL：full";
    let arrow = Some("→ developer");
    let accepted = [ex(USER, &[C, CI], arrow, None)];
    let queued = [ex(USER, &[C, CI], Some("→ developer · 已排队"), None)];
    let echo = [ex(USER, &[C, CI], Some("→ developer · 已接受"), None)];
    let pause = ex(PAUSE, &[], Some("PauseRun 已受理"), None);
    let discarded = [ex(USER, &[], None, Some(LOCAL))];
    let receipt_row = "#20 input.accepted";
    // The row the `AcceptedEvent` start itself wrote: `input.accepted` (seq 10) naming `C` is
    // the event that opened the exchange, and like every committed event of the run it has its
    // own row in the transcript (the user echo alone is folded into its exchange instead).
    let accepting_row = "#10 input.accepted";
    let rejection_row = "#20 input.rejected";
    let rejected = "输入未应用：no such role";
    let fact = 1;
    // Every mismatching row is collected and the test fails once with the whole list (fix4):
    // stopping at the first red row left the rows after it unjudged, and a fix of that row
    // revealed the next one only after another slot session.
    let mut reds = Vec::new();
    let mut rows = 0;
    for start in [
        Start::None,
        start_of(State::Pending),
        // The same `Pending` state with `C` bound and POSTed. `start_of` names one start per
        // state, so this one is listed here: from 9fbcf947 (the table built from the variants)
        // to 09843aaa it was left out, and the twelve `Bound` rows were written but never run.
        Start::Bound,
        start_of(State::Accepted),
        start_of(State::Refused),
        start_of(State::Discarded),
        // The other way a submission reaches `Accepted`: by the event before the 202.
        Start::AcceptedEvent,
    ] {
        for act in [
            act_of(Fact::Bound {
                command_id: String::new(),
            }),
            act_of(Fact::Accepted { command_id: None }),
            // The other ways the 202 and the event name a submission.
            Act::AcceptedRetry,
            Act::AcceptedNone,
            Act::EventEcho,
            Act::EventUnknown,
            Act::EventRetry,
            act_of(Fact::Event {
                command_id: None,
                input_id: None,
            }),
            Act::EventRejected,
            act_of(Fact::Failed {
                line: String::new(),
            }),
            act_of(Fact::LocalRefusal {
                line: String::new(),
            }),
            act_of(Fact::Withdrawn),
            act_of(Fact::Control {
                kind: String::new(),
                line: String::new(),
            }),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let (mut app, id) = build(start, dir.path());
            apply(&mut app, &id, act);
            let after = observe(&app, dir.path());
            let want = match (start, act) {
                // ---------------- no submission in the shell
                (Start::None, Act::Bound) => {
                    s(None, "", "", &[], 0, false, None, false, &[], &[], &[])
                }
                (Start::None, Act::AcceptedBound | Act::AcceptedRetry | Act::AcceptedNone) => {
                    s(None, "", "", &[], 0, false, None, false, &[], &[], &[])
                }
                (Start::None, Act::EventCommand | Act::EventRetry) => s(
                    None,
                    "",
                    "",
                    &[],
                    0,
                    false,
                    None,
                    false,
                    &[receipt_row],
                    &[],
                    &[],
                ),
                // The id is nobody's: the intake's reason is a host fact, said once.
                (Start::None, Act::EventRejected) => s(
                    None,
                    "",
                    "",
                    &[],
                    0,
                    false,
                    None,
                    false,
                    &[rejection_row, rejected],
                    &[],
                    &[],
                ),
                (Start::None, Act::EventEcho | Act::EventUnknown) => s(
                    None,
                    "",
                    "",
                    &[],
                    fact,
                    false,
                    None,
                    false,
                    &[ECHO_ROW],
                    &[],
                    &[],
                ),
                (Start::None, Act::Failed) => {
                    s(None, "", "", &[], 0, false, None, false, &[full], &[], &[])
                }
                (Start::None, Act::LocalRefusal) => {
                    s(None, "", "", &[], 0, false, None, false, &[LOCAL], &[], &[])
                }
                (Start::None, Act::Withdrawn) => {
                    s(None, "", "", &[], 0, false, None, false, &[], &[], &[])
                }
                (Start::None, Act::Control) => s(
                    None,
                    "",
                    "",
                    &[],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    std::slice::from_ref(&pause),
                ),
                // ---------------- pending, resolved, nothing bound
                (Start::Unbound, Act::Bound) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[],
                    &[C2],
                    &[],
                ),
                (Start::Unbound, Act::AcceptedBound) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &accepted,
                ),
                (Start::Unbound, Act::AcceptedRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[CR],
                    &[ex(USER, &[CR, CRI], arrow, None)],
                ),
                (Start::Unbound, Act::AcceptedNone) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &[ex(USER, &[], arrow, None)],
                ),
                (Start::Unbound, Act::EventCommand | Act::EventRetry) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[receipt_row],
                    &[],
                    &[],
                ),
                // No id is bound, so the rejected id is nobody's: as with no submission.
                (Start::Unbound, Act::EventRejected) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[rejection_row, rejected],
                    &[],
                    &[],
                ),
                (Start::Unbound, Act::EventEcho | Act::EventUnknown) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    fact,
                    true,
                    None,
                    false,
                    &[ECHO_ROW],
                    &[],
                    &[],
                ),
                (Start::Unbound, Act::Failed) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(full),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Unbound, Act::LocalRefusal) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &discarded,
                ),
                (Start::Unbound, Act::Withdrawn) => s(
                    None,
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Unbound, Act::Control) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    1,
                    true,
                    None,
                    false,
                    &[],
                    &[],
                    std::slice::from_ref(&pause),
                ),
                // ---------------- pending, C bound and POSTed
                (Start::Bound, Act::Bound) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[],
                    &[C, C2],
                    &[],
                ),
                (Start::Bound, Act::AcceptedBound | Act::AcceptedNone) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &accepted,
                ),
                (Start::Bound, Act::AcceptedRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[CR],
                    &[ex(USER, &[C, CI, CR, CRI], arrow, None)],
                ),
                (Start::Bound, Act::EventCommand) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[receipt_row],
                    &[],
                    &queued,
                ),
                // The rejection names the bound id: it opens the exchange with its error, and
                // the id is no longer awaited (M4A-251).
                (Start::Bound, Act::EventRejected) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[rejection_row],
                    &[],
                    &[ex(USER, &[C, CI], arrow, Some(rejected))],
                ),
                (Start::Bound, Act::EventEcho) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &echo,
                ),
                (Start::Bound, Act::EventUnknown) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    fact,
                    true,
                    None,
                    false,
                    &[ECHO_ROW],
                    &[C],
                    &[],
                ),
                (Start::Bound, Act::EventRetry) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[receipt_row],
                    &[C],
                    &[],
                ),
                (Start::Bound, Act::Failed) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(full),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Bound, Act::LocalRefusal) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(LOCAL),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Bound, Act::Withdrawn) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    true,
                    None,
                    false,
                    &[],
                    &[C],
                    &[],
                ),
                (Start::Bound, Act::Control) => s(
                    Some(State::Pending),
                    DRAFT,
                    "developer",
                    &[],
                    1,
                    true,
                    None,
                    false,
                    &[],
                    &[C],
                    std::slice::from_ref(&pause),
                ),
                // ---------------- accepted by the 202 for C
                (Start::Accepted202, Act::Bound) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &[ex(USER, &[C, CI, C2, C2I], arrow, None)],
                ),
                (Start::Accepted202, Act::AcceptedBound | Act::AcceptedNone) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &accepted,
                ),
                (Start::Accepted202, Act::AcceptedRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C, CR],
                    &[ex(USER, &[C, CI, CR, CRI], arrow, None)],
                ),
                (Start::Accepted202, Act::EventCommand) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[receipt_row],
                    &[],
                    &queued,
                ),
                // The open exchange takes the error; the rejected id is retired with it.
                (Start::Accepted202, Act::EventRejected) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[rejection_row],
                    &[],
                    &[ex(USER, &[C, CI], arrow, Some(rejected))],
                ),
                (Start::Accepted202, Act::EventEcho) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &echo,
                ),
                (Start::Accepted202, Act::EventUnknown) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[ECHO_ROW],
                    &[C],
                    &accepted,
                ),
                (Start::Accepted202, Act::EventRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[receipt_row],
                    &[C],
                    &accepted,
                ),
                (Start::Accepted202, Act::Failed) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &[ex(USER, &[C, CI], arrow, Some(full))],
                ),
                (Start::Accepted202, Act::LocalRefusal) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &[ex(USER, &[C, CI], arrow, Some(LOCAL))],
                ),
                (Start::Accepted202, Act::Withdrawn) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[C],
                    &accepted,
                ),
                (Start::Accepted202, Act::Control) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[USER, "→ developer"],
                    &[C],
                    &[accepted[0].clone(), pause.clone()],
                ),
                // ---------------- accepted by input.accepted naming C before the 202
                // The start itself wrote the accepting event's row, `#10 input.accepted`: every
                // committed event of the run has its own row (`Bound x EventCommand` expects
                // the same row for the same event one step earlier), and a retired id's receipt
                // "is only its own event row" (ADR-041 decision 49). Each row below is that row
                // and then exactly what the fact adds: a second receipt row, or none.
                (Start::AcceptedEvent, Act::Bound) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &[ex(
                        USER,
                        &[C, CI, C2, C2I],
                        Some("→ developer · 已排队"),
                        None,
                    )],
                ),
                (Start::AcceptedEvent, Act::AcceptedBound | Act::AcceptedNone) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &queued,
                ),
                (Start::AcceptedEvent, Act::AcceptedRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[CR],
                    &[ex(
                        USER,
                        &[C, CI, CR, CRI],
                        Some("→ developer · 已排队"),
                        None,
                    )],
                ),
                (Start::AcceptedEvent, Act::EventCommand) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row, receipt_row],
                    &[],
                    &queued,
                ),
                (Start::AcceptedEvent, Act::EventRejected) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row, rejection_row],
                    &[],
                    &[ex(
                        USER,
                        &[C, CI],
                        Some("→ developer · 已排队"),
                        Some(rejected),
                    )],
                ),
                (Start::AcceptedEvent, Act::EventEcho) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &[ex(
                        USER,
                        &[C, CI],
                        Some("→ developer · 已排队 · 已接受"),
                        None,
                    )],
                ),
                (Start::AcceptedEvent, Act::EventUnknown) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[accepting_row, ECHO_ROW],
                    &[],
                    &queued,
                ),
                (Start::AcceptedEvent, Act::EventRetry) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row, receipt_row],
                    &[],
                    &queued,
                ),
                (Start::AcceptedEvent, Act::Failed) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &[ex(USER, &[C, CI], Some("→ developer · 已排队"), Some(full))],
                ),
                (Start::AcceptedEvent, Act::LocalRefusal) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &[ex(
                        USER,
                        &[C, CI],
                        Some("→ developer · 已排队"),
                        Some(LOCAL),
                    )],
                ),
                (Start::AcceptedEvent, Act::Withdrawn) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[accepting_row],
                    &[],
                    &queued,
                ),
                (Start::AcceptedEvent, Act::Control) => s(
                    Some(State::Accepted),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[accepting_row, USER, "→ developer · 已排队"],
                    &[],
                    &[queued[0].clone(), pause.clone()],
                ),
                // ---------------- refused before acceptance: its ids are retired (601)
                (Start::Refused, Act::Bound) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::AcceptedBound | Act::AcceptedRetry | Act::AcceptedNone) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::EventCommand) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[receipt_row],
                    &[],
                    &[],
                ),
                // A retired id's intake rejection is its own event row, like its receipt (601,
                // decision 49: an event naming a retired id is only a host fact): never an
                // unattributed `输入未应用` beside the pinned refusal.
                (Start::Refused, Act::EventRejected) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[rejection_row],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::EventRetry) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[receipt_row],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::EventEcho | Act::EventUnknown) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    fact,
                    false,
                    Some(FAILED),
                    true,
                    &[ECHO_ROW],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::Failed) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[full],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::LocalRefusal) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[LOCAL],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::Withdrawn) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    0,
                    false,
                    Some(FAILED),
                    true,
                    &[],
                    &[],
                    &[],
                ),
                (Start::Refused, Act::Control) => s(
                    Some(State::Refused),
                    DRAFT,
                    "developer",
                    &[],
                    1,
                    false,
                    Some(FAILED),
                    true,
                    &[],
                    &[],
                    std::slice::from_ref(&pause),
                ),
                // ---------------- discarded by a local refusal
                (Start::Discarded, Act::Bound) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &[ex(USER, &[C2, C2I], None, Some(LOCAL))],
                ),
                (Start::Discarded, Act::AcceptedBound | Act::AcceptedRetry | Act::AcceptedNone) => {
                    s(
                        Some(State::Discarded),
                        "",
                        "",
                        &[DRAFT],
                        1,
                        false,
                        None,
                        false,
                        &[],
                        &[],
                        &discarded,
                    )
                }
                (Start::Discarded, Act::EventCommand | Act::EventRetry) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[receipt_row],
                    &[],
                    &discarded,
                ),
                // Nothing was POSTed, so the rejected id is nobody's (the discarded exchange has
                // no alias for it): the reason is said, as with no submission.
                (Start::Discarded, Act::EventRejected) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[rejection_row, rejected],
                    &[],
                    &discarded,
                ),
                (Start::Discarded, Act::EventEcho | Act::EventUnknown) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[ECHO_ROW],
                    &[],
                    &discarded,
                ),
                (Start::Discarded, Act::Failed) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &[ex(USER, &[], None, Some(full))],
                ),
                (Start::Discarded, Act::LocalRefusal | Act::Withdrawn) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    1,
                    false,
                    None,
                    false,
                    &[],
                    &[],
                    &discarded,
                ),
                (Start::Discarded, Act::Control) => s(
                    Some(State::Discarded),
                    "",
                    "",
                    &[DRAFT],
                    2,
                    false,
                    None,
                    false,
                    &[USER, LOCAL],
                    &[],
                    &[discarded[0].clone(), pause.clone()],
                ),
            };
            rows += 1;
            for gap in gaps(&after, &want) {
                reds.push(format!("{start:?} x {act:?}: {gap}"));
            }
        }
    }
    // 7 starts x 13 facts. A start left out of the list above is 13 rows nobody runs: from
    // 9fbcf947 to 09843aaa `Bound` was (fix4), and the table still reported only one red row.
    assert_eq!(
        rows, 91,
        "a start or a fact is missing from the table's lists"
    );
    assert!(
        reds.is_empty(),
        "{} of {rows} rows of the transition table are red:\n{}",
        reds.len(),
        reds.join("\n")
    );
}

/// The fields in which the observed and the expected row of the transition table differ, each
/// with both values (fix4: the whole list of red rows is reported, field by field).
fn gaps(after: &Seen, want: &Seen) -> Vec<String> {
    let field = |name: &str, observed: &dyn std::fmt::Debug, expected: &dyn std::fmt::Debug| {
        (format!("{observed:?}") != format!("{expected:?}"))
            .then(|| format!("{name}: observed {observed:?}, expected {expected:?}"))
    };
    [
        field("state", &after.state, &want.state),
        field("editor", &after.editor, &want.editor),
        field("target", &after.target, &want.target),
        field("history", &after.history, &want.history),
        field("user_blocks", &after.user_blocks, &want.user_blocks),
        field("marker", &after.marker, &want.marker),
        field("refusal", &after.refusal, &want.refusal),
        field("drop_tail", &after.drop_tail, &want.drop_tail),
        field("notices", &after.notices, &want.notices),
        field("awaiting", &after.awaiting, &want.awaiting),
        field("exchanges", &after.exchanges, &want.exchanges),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// M4T02S4-500, 601 (Codex's terminal-rebind-probe, agy's PROBE4). `Accepted`, `Refused` and
/// `Discarded` are final for the submission's ids: a `Bound` fact after the final state records
/// the alias of an open exchange and nothing else, and an id whose receipt the event already
/// carried is never awaited again.
#[test]
fn s4_a_bound_fact_on_a_final_submission_records_the_alias_and_awaits_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::AcceptedEvent, dir.path());
    assert!(app.awaiting_ids().is_empty());
    app.bind_command(&id, C);
    app.bind_command(&id, C2);
    assert_eq!(app.submission_state(), Some(State::Accepted));
    assert!(
        app.awaiting_ids().is_empty(),
        "a consumed id was awaited again, or the new one awaited after the final state: {:?}",
        app.awaiting_ids()
    );
    assert_eq!(
        app.exchange_aliases(),
        [(
            USER.to_owned(),
            ids(&[C, CI, C2, C2I]),
            Some("→ developer · 已排队".to_owned()),
            None,
        )],
        "Bound after the acceptance records the alias only"
    );
    let (mut app, id) = build(Start::Refused, dir.path());
    app.bind_command(&id, C2);
    assert_eq!(app.submission_state(), Some(State::Refused));
    assert!(
        app.awaiting_ids().is_empty(),
        "a refused submission's id is awaited: {:?}",
        app.awaiting_ids()
    );
    assert!(app.exchange_aliases().is_empty());
    let (mut app, id) = build(Start::Discarded, dir.path());
    app.bind_command(&id, C2);
    assert_eq!(app.submission_state(), Some(State::Discarded));
    assert!(
        app.awaiting_ids().is_empty(),
        "a discarded submission's id is awaited: {:?}",
        app.awaiting_ids()
    );
    assert_eq!(
        app.exchange_aliases(),
        [(
            USER.to_owned(),
            ids(&[C2, C2I]),
            None,
            Some(LOCAL.to_owned()),
        )]
    );
}

/// M4T02S4-500 (Codex's retry-receipt-probe). The retry's receipt and echo arrive before the
/// worker's 202 names the retry's id. The 202 binds the exchange to that echo, and a receipt that
/// was already seen is never awaited again.
#[test]
fn s4_a_retry_receipt_seen_before_its_id_is_linked_is_never_awaited_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    app.event(&serde_json::json!({
        "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.accepted",
        "payload": {"command_id": CR, "input_id": CRI}
    }));
    app.event(&serde_json::json!({
        "seq": 21, "run_id": "R", "project_id": "p", "kind": "public.message",
        "payload": {"input_id": CRI, "speaker": "user", "text": "first"}
    }));
    assert_eq!(app.submission_state(), Some(State::Pending));
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some(CR.to_owned()),
        }),
    );
    assert_eq!(app.submission_state(), Some(State::Accepted));
    assert!(
        app.awaiting_ids().is_empty(),
        "the already-seen retry receipt was awaited again: {:?}",
        app.awaiting_ids()
    );
    assert_eq!(
        app.exchange_aliases(),
        [(
            USER.to_owned(),
            ids(&[C, CI, CR, CRI]),
            Some("→ developer · 已接受".to_owned()),
            None,
        )]
    );
}

/// M4T02S4-601 (agy's PROBE3). A refusal retires the submission's ids: nothing of a refused
/// submission stays awaited, and a later receipt under such an id (the outcome was unknown: the
/// host may have committed it) is a host fact on its own event row, never an unattributed
/// `已排队` notice. The refusal stays pinned.
#[test]
fn s4_a_refusal_retires_its_ids_and_a_retired_receipt_is_no_notice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: vec![FAILED.to_owned()],
            awaiting: None,
        }),
    );
    assert_eq!(app.submission_state(), Some(State::Refused));
    let mut broken = Vec::new();
    if !app.awaiting_ids().is_empty() {
        broken.push(format!(
            "a refused submission's ids are still awaited: {:?}",
            app.awaiting_ids()
        ));
    }
    app.event(&serde_json::json!({
        "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.accepted",
        "payload": {"command_id": C, "input_id": CI}
    }));
    let shown = screen(&app, 120, 24).join("\n");
    if shown.contains("已排队") {
        broken.push(format!(
            "a receipt for a retired id was an unattributed notice:\n{shown}"
        ));
    }
    let notices: Vec<String> = app.notices().to_vec();
    if notices.iter().any(|line| line.contains("已排队")) {
        broken.push(format!(
            "the retired receipt was written to the transcript: {notices:?}"
        ));
    }
    if notices.iter().any(|line| line.contains(FAILED)) {
        broken.push(format!(
            "the refusal was written to the transcript instead of the pin only: {notices:?}"
        ));
    }
    if app.refusal_line() != Some(FAILED) {
        broken.push(format!(
            "the refusal is no longer pinned: {:?}",
            app.refusal_line()
        ));
    }
    assert_eq!(app.submission_state(), Some(State::Refused));
    assert!(
        broken.is_empty(),
        "the refused submission is not retired:\n{}",
        broken.join("\n")
    );
}

/// M4T02S4-601 (fix4). An event that names an id a refusal retired is only a host fact, on its
/// own event row: the intake's rejection of such an id, like its receipt, is never an
/// unattributed notice beside the pinned refusal (ADR-041 decision 49: "an event naming a retired
/// id is only a host fact"). The outcome was unknown to the client (a transport failure after the
/// host committed), so the host may still reject the input at intake; the user has the pinned
/// refusal and the event row, not a second `输入未应用` that answers no exchange.
#[test]
fn s4_an_intake_rejection_of_a_retired_id_is_its_own_event_row_not_a_notice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _id) = build(Start::Refused, dir.path());
    for (seq, kind, payload) in [
        (
            20,
            "input.rejected",
            serde_json::json!({"input_id": CI, "reason": "no such role"}),
        ),
        (
            21,
            "input.applied",
            serde_json::json!({"command_id": C, "input_id": CI, "answer": "done"}),
        ),
    ] {
        app.event(&serde_json::json!({
            "seq": seq, "run_id": "R", "project_id": "p", "kind": kind,
            "payload": payload
        }));
    }
    assert_eq!(app.submission_state(), Some(State::Refused));
    assert!(app.awaiting_ids().is_empty());
    assert_eq!(
        app.notices(),
        ["#20 input.rejected", "#21 input.applied"],
        "an intake result of a retired id was said as a notice"
    );
    assert_eq!(app.exchange_aliases(), Vec::<Ex>::new());
    assert_eq!(app.refusal_line(), Some(FAILED));
}

/// M4T02S4-600 (agy's PROBE1). The target resolution's host error, or a run the host no longer
/// knows, is a refusal of the machine: its text is written once, pinned, and never again as a
/// notice. After the next Enter clears the pin, nothing of it remains in the transcript.
#[test]
fn s4_a_host_error_resolving_the_target_writes_the_refusal_once() {
    use crate::client::{Failure, HostInfo};
    for run in [
        Err(Failure::unreachable("the host did not answer")),
        Ok(None),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = role_app(dir.path(), serde_json::json!([]));
        let id = s4_pending_unresolved(&mut app, "@developer kept");
        let conn = super::Conn::new(
            dir.path(),
            HostInfo {
                pid: 1,
                socket: dir.path().join("no-host.sock"),
                token: "t".to_owned(),
            },
        );
        let request = Request::ResolveTarget {
            name: "developer".to_owned(),
            text: "kept".to_owned(),
            draft: "@developer kept".to_owned(),
            role_only: false,
        };
        super::resolve_target(&mut app, &conn, &id, request, Some(run), Some("R"));
        assert_eq!(app.submission_state(), Some(State::Refused));
        let refusal = app.refusal_line().unwrap_or_default().to_owned();
        assert!(refusal.starts_with("输入未发送"), "{refusal}");
        let mut broken = Vec::new();
        let shown = screen(&app, 120, 24).join("\n");
        let drawn = shown.matches(&refusal).count();
        if drawn != 1 {
            broken.push(format!("the refusal is drawn {drawn} times:\n{shown}"));
        }
        let notices: Vec<String> = app.notices().to_vec();
        if notices.iter().any(|line| line.contains(&refusal)) {
            broken.push(format!(
                "the refusal was also written as a notice: {notices:?}"
            ));
        }
        // The next Enter starts a new submission and clears the pin.
        typed(&mut app, "@developer next");
        app.key(key(KeyCode::Enter));
        assert_eq!(app.refusal_line(), None);
        let shown = screen(&app, 120, 24).join("\n");
        if shown.contains(&refusal) {
            broken.push(format!(
                "after the next Enter the old refusal is still on screen:\n{shown}"
            ));
        }
        let notices: Vec<String> = app.notices().to_vec();
        if notices.iter().any(|line| line.contains(&refusal)) {
            broken.push(format!(
                "after the next Enter the refusal leaked into the transcript: {notices:?}"
            ));
        }
        assert!(
            broken.is_empty(),
            "the refusal's text is not written only by the machine:\n{}",
            broken.join("\n")
        );
    }
}

/// M4T02S4-600 (agy's PROBE2). A local refusal after a command was bound is a failure of the
/// machine: written once, pinned, never again as a notice. The same for the local refusals the
/// target resolution decides: the discarded exchange's error is written once.
#[test]
fn s4_a_local_refusal_after_a_post_writes_the_refusal_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    super::deliver_input(&mut app, &id, None);
    assert_eq!(app.submission_state(), Some(State::Refused));
    assert_eq!(app.refusal_line(), Some(LOCAL));
    let mut broken = Vec::new();
    let shown = screen(&app, 120, 24).join("\n");
    let drawn = shown.matches(LOCAL).count();
    if drawn != 1 {
        broken.push(format!("the refusal is drawn {drawn} times:\n{shown}"));
    }
    let notices: Vec<String> = app.notices().to_vec();
    if notices.iter().any(|line| line.contains(LOCAL)) {
        broken.push(format!(
            "the refusal was also written as a notice: {notices:?}"
        ));
    }
    let (mut app, id) = build(Start::Unbound, dir.path());
    super::deliver_input(&mut app, &id, None);
    assert_eq!(app.submission_state(), Some(State::Discarded));
    let shown = screen(&app, 120, 24).join("\n");
    let drawn = shown.matches(LOCAL).count();
    if drawn != 1 {
        broken.push(format!(
            "the discarded exchange's error is drawn {drawn} times:\n{shown}"
        ));
    }
    let notices: Vec<String> = app.notices().to_vec();
    if notices.iter().any(|line| line.contains(LOCAL)) {
        broken.push(format!(
            "the discarded exchange's error was also written as a notice: {notices:?}"
        ));
    }
    assert!(
        broken.is_empty(),
        "a refusal's text was written outside the machine:\n{}",
        broken.join("\n")
    );
}

/// M4T02S4-501 (Codex's body-identity-probe). Two echoes with the same text under different
/// ids, with a host event between. When the 202 links the earlier one, that row leaves the
/// transcript by its identity; the later one, another client's fact, stays where it was.
#[test]
fn s4_linking_an_echo_removes_its_own_row_not_the_last_row_with_the_same_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    let echo = |seq: i64, input: &str| {
        serde_json::json!({
            "seq": seq, "run_id": "R", "project_id": "p", "kind": "public.message",
            "payload": {"text": "first", "speaker": "user", "input_id": input}
        })
    };
    app.event(&echo(20, CRI));
    app.event(&serde_json::json!({
        "seq": 21, "run_id": "R", "project_id": "p", "kind": "public.message",
        "payload": {"text": "BETWEEN-ECHOES", "speaker": "system"}
    }));
    app.event(&echo(22, "other-client/input"));
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some(CR.to_owned()),
        }),
    );
    let mut broken = Vec::new();
    let shown = screen(&app, 120, 24).join("\n");
    let drawn = shown.matches(ECHO_ROW).count();
    if drawn != 1 {
        broken.push(format!(
            "the other client's host fact must remain, once; drawn {drawn} times:\n{shown}"
        ));
    } else if shown.find(ECHO_ROW) < shown.find("BETWEEN-ECHOES") {
        broken.push(format!(
            "binding CR removed the later other-client echo, leaving CR's earlier row:\n{shown}"
        ));
    }
    let notices: Vec<String> = app.notices().to_vec();
    if notices != ["#21 public.message BETWEEN-ECHOES", ECHO_ROW] {
        broken.push(format!(
            "the transcript after the bind is not the separator then the other client's fact: {notices:?}"
        ));
    }
    assert!(
        broken.is_empty(),
        "a transcript row was removed by its text, not its identity:\n{}",
        broken.join("\n")
    );
}

#[test]
fn cr046_rev2_baseline_rebuilding_and_ready_render_distinctly() {
    let dir = tempfile::Builder::new()
        .prefix("cr046-rev2-client-")
        .tempdir()
        .unwrap();
    for (state, expected, forbidden) in [
        ("rebuilding", "baseline 重建中", "baseline 无"),
        ("ready", "baseline 无", "baseline 重建中"),
    ] {
        let mut app = App::open(dir.path());
        app.attach("run-cur", "RUNNING");
        let mut snapshot = s3_q6_run_json("run-cur", 42);
        snapshot["projection"]["ui"]["index_status"] = if state == "ready" {
            serde_json::json!({"state":state,"generation":1,"indexed_through":42})
        } else {
            serde_json::json!({"state":state,"generation":null,"indexed_through":null})
        };
        snapshot["projection"]["ui"]["baseline"] = serde_json::json!({"commit":null,"source":null});
        app.projection(&snapshot);
        let shown = screen(&app, 120, 32).join("\n");
        eprintln!("CR046_RENDER state={state}\n{shown}");
        assert!(shown.contains(expected), "missing {expected}: {shown}");
        assert!(
            !shown.contains(forbidden),
            "unexpected {forbidden}: {shown}"
        );
    }
}

#[test]
fn the_attached_runs_status_counts_what_holds_its_attempts_proofs_and_says_which() {
    // DC-FLAKE35 (docs/adr/ADR-021.md decision 8d, "用户看到什么"): beside 跟踪降级 the status bar shows 证明等待 N, the
    // processes holding each attempt's termination proof (its holders and `more`), from getRun's `proof_held` at the
    // attach, each event with `holders` replacing its attempt's; an event that ends its proof (cancel.reaped,
    // runner.outside, runner.reaped, runner.cgroup_reaped, a reconcile.attempt without holders), `holders: []` or the
    // run's end clears it. The event's line says which processes: pid, name (a control character shown as ?) and why.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "CANCELLING");
    app.proof_held(&serde_json::json!([
        {"attempt_id": "T1/attempt-1", "since": "2026-12-02T00:00:00Z", "observed_at": "2026-12-02T00:00:01Z",
         "holders": [{"pid": 41, "comm": "codex", "start_ticks": 9, "started_at": null,
                      "reason": "unreadable_not_excluded"}], "more": 0}
    ]));
    assert!(
        status(&app, 10).contains("事件 0 · #0 · 证明等待 1 │"),
        "{:?}",
        status(&app, 10)
    );
    let held = |seq: i64, kind: &str, attempt: &str, holders: serde_json::Value, more: u64| {
        serde_json::json!({"seq": seq, "run_id": "R", "kind": kind,
            "payload": {"code": "PROOF_HELD", "attempt_id": attempt, "holders": holders, "more": more}})
    };
    let one = |pid: u64, comm: &str| {
        serde_json::json!({"pid": pid, "comm": comm, "start_ticks": pid, "started_at": null,
            "reason": "unreadable_not_excluded"})
    };
    app.event(&held(
        1,
        "cancel.diagnostic",
        "T2/attempt-1",
        serde_json::json!([one(52, "py\u{1b}thon3"), {"reason": "scan_incomplete"}]),
        3,
    ));
    assert!(
        status(&app, 10).contains("事件 1 · #1 · 证明等待 6 │"),
        "{:?}",
        status(&app, 10)
    );
    let rows = screen(&app, 200, 10);
    assert!(
        rows.iter().any(|r| r.contains("#1 cancel.diagnostic")
            && r.contains("T2/attempt-1")
            && r.contains("pid 52 py?thon3（unreadable_not_excluded）")
            && r.contains("（scan_incomplete）")
            && r.contains("另 3 个")),
        "{rows:?}"
    );
    // Replaced by its attempt's next record; ended by its proof's end.
    app.event(&held(
        2,
        "runner.unreaped",
        "T2/attempt-1",
        serde_json::json!([one(52, "python3")]),
        0,
    ));
    assert!(
        status(&app, 10).contains("证明等待 2 │"),
        "{:?}",
        status(&app, 10)
    );
    app.event(
        &serde_json::json!({"seq": 3, "run_id": "R", "kind": "reconcile.attempt",
        "payload": {"attempt_id": "T2/attempt-1", "disposition": "ended"}}),
    );
    assert!(
        status(&app, 10).contains("证明等待 1 │"),
        "{:?}",
        status(&app, 10)
    );
    app.event(&held(
        4,
        "cancel.diagnostic",
        "T1/attempt-1",
        serde_json::json!([]),
        0,
    ));
    assert!(
        !status(&app, 10).contains("证明等待"),
        "{:?}",
        status(&app, 10)
    );
    for (seq, kind) in [
        (5, "cancel.reaped"),
        (6, "runner.outside"),
        (7, "runner.reaped"),
        (8, "runner.cgroup_reaped"),
    ] {
        app.event(&held(
            seq * 10,
            "cancel.diagnostic",
            "T3/attempt-1",
            serde_json::json!([one(7, "x")]),
            0,
        ));
        assert!(
            status(&app, 10).contains("证明等待 1 │"),
            "{:?}",
            status(&app, 10)
        );
        app.event(
            &serde_json::json!({"seq": seq * 10 + 1, "run_id": "R", "kind": kind,
            "payload": {"attempt_id": "T3/attempt-1"}}),
        );
        assert!(
            !status(&app, 10).contains("证明等待"),
            "{kind}: {:?}",
            status(&app, 10)
        );
    }
    app.event(&held(
        90,
        "cancel.diagnostic",
        "T3/attempt-1",
        serde_json::json!([one(7, "x")]),
        0,
    ));
    app.event(
        &serde_json::json!({"seq": 91, "run_id": "R", "kind": "run.cancelled", "payload": {}}),
    );
    assert!(
        !status(&app, 10).contains("证明等待"),
        "the run's end: {:?}",
        status(&app, 10)
    );
    // Attached again: the count is the new run's.
    app.event(&held(
        92,
        "cancel.diagnostic",
        "T3/attempt-1",
        serde_json::json!([one(7, "x")]),
        0,
    ));
    app.attach("S", "RUNNING");
    assert!(
        !status(&app, 10).contains("证明等待"),
        "{:?}",
        status(&app, 10)
    );
}

#[test]
fn a_get_run_refresh_replaces_the_counts_of_what_holds_the_proofs_and_an_empty_list_clears_them() {
    // DCF35I-200: getRun's `proof_held` lists every attempt held now and omits one no longer held, so each refresh
    // replaces the run's counts: an attempt it no longer lists is no longer counted, and `[]` clears them all. A reply
    // without the field (not a list) leaves them as the events made them.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "CANCELLING");
    let entry = |attempt: &str, pids: &[u64]| {
        let holders: Vec<serde_json::Value> = pids
            .iter()
            .map(|pid| {
                serde_json::json!({"pid": pid, "comm": "codex", "start_ticks": pid, "started_at": null,
                    "reason": "unreadable_not_excluded"})
            })
            .collect();
        serde_json::json!({"attempt_id": attempt, "since": "2026-12-02T00:00:00Z",
            "observed_at": "2026-12-02T00:00:01Z", "holders": holders, "more": 0})
    };
    app.proof_held(&serde_json::json!([
        entry("T1/attempt-1", &[41]),
        entry("T2/attempt-1", &[42, 43])
    ]));
    assert!(
        status(&app, 10).contains("证明等待 3 │"),
        "{:?}",
        status(&app, 10)
    );
    // T1 no longer listed: only T2's two.
    app.proof_held(&serde_json::json!([entry("T2/attempt-1", &[42, 43])]));
    assert!(
        status(&app, 10).contains("证明等待 2 │"),
        "{:?}",
        status(&app, 10)
    );
    // Not a list: unchanged.
    app.proof_held(&serde_json::Value::Null);
    assert!(
        status(&app, 10).contains("证明等待 2 │"),
        "{:?}",
        status(&app, 10)
    );
    // Nothing held any more.
    app.proof_held(&serde_json::json!([]));
    assert!(
        !status(&app, 10).contains("证明等待"),
        "a refresh with proof_held [] left a count: {:?}",
        status(&app, 10)
    );
}

#[test]
fn a_runner_unreaped_that_names_no_holder_says_nothing_of_holders_and_its_attempt_is_no_longer_counted()
 {
    // DCF35I-202: `runner.unreaped` names what holds the proof only when a holder is named. Without `holders` the
    // proof is still incomplete (its cgroup, or a process of its own alive) but no process holds it by being unreadable,
    // as getRun's proof_held then shows (its book dropped the attempt): its attempt is no longer counted, and its line
    // never says that the proof no longer waits for any process.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "CANCELLING");
    app.event(
        &serde_json::json!({"seq": 1, "run_id": "R", "kind": "cancel.diagnostic",
        "payload": {"code": "PROOF_HELD", "attempt_id": "T1/attempt-1", "more": 0,
            "holders": [{"pid": 41, "comm": "codex", "start_ticks": 9, "started_at": null,
                         "reason": "unreadable_not_excluded"}]}}),
    );
    assert!(
        status(&app, 10).contains("证明等待 1 │"),
        "{:?}",
        status(&app, 10)
    );
    app.event(&serde_json::json!({"seq": 2, "run_id": "R", "kind": "runner.unreaped",
        "payload": {"attempt_id": "T1/attempt-1", "steps": [], "detail": "its group was emptied but processes of it \
            outside the group live on or could not be read; the attempt and its slot stay"}}));
    assert!(
        !status(&app, 10).contains("证明等待"),
        "{:?}",
        status(&app, 10)
    );
    let rows = screen(&app, 200, 10);
    assert!(
        rows.iter().any(|r| r.contains("#2 runner.unreaped")),
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains("不再在等任何进程")),
        "{rows:?}"
    );
}

/// S4 observation A (reports/reviews/M4-T02-S4.md, deferred to S5): `App::attach` clears
/// `unlinked` but not `seen_receipts`. Refuted as a defect: an unlinked echo is a transcript row of
/// the run left behind (attach clears the transcript), whereas a seen receipt is a fact about a
/// command id, a fresh UUID never reused, and submissions outlive an attach (decision 44). A retry
/// receipt the stream carried before an attach is still seen when the 202 links its id after the
/// attach, so nothing waits for a receipt that came already. Clearing it on attach would leave
/// that id awaited forever (the mutant turns this red).
#[test]
fn s5_a_receipt_seen_before_an_attach_is_not_awaited_after_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    app.event(&serde_json::json!({
        "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.accepted",
        "payload": {"command_id": CR, "input_id": CRI}
    }));
    app.attach("R2", "RUNNING");
    super::deliver_input(
        &mut app,
        &id,
        Some(super::Sent {
            said: Vec::new(),
            awaiting: Some(CR.to_owned()),
        }),
    );
    assert_eq!(app.submission_state(), Some(State::Accepted));
    assert!(
        app.awaiting_ids().is_empty(),
        "a receipt seen before the attach was awaited after it: {:?}",
        app.awaiting_ids()
    );
}

/// S4 observation B, reachability: only the newest submission can be pending. Enter while one is
/// pending is not a new user command (decision 35), so no handler makes a second pending one.
#[test]
fn s5_enter_while_a_submission_is_pending_is_not_a_second_submission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, id) = build(Start::Bound, dir.path());
    app.paste(" more");
    app.key(key(KeyCode::Enter));
    assert!(app.take_held_requests().is_empty());
    assert_eq!(app.submission_states(), [(id, State::Pending)]);
}

/// S4 observation B (reports/reviews/M4-T02-S4.md, deferred to S5): `settle(Event)` checked that
/// some pending submission names one of the event's ids and then accepted the newest pending
/// one. Unreachable today (the test above), but it is acceptance by position, not by identity
/// (DC-M4T02S4b item 1). With a second pending submission made only for this test, the event
/// naming the older one's id accepts the older one and leaves the newer pending.
#[test]
fn s5_an_event_accepts_the_submission_its_ids_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, older) = build(Start::Bound, dir.path());
    let newer = app.push_second_pending_for_tests("@developer second", C2);
    app.event(&serde_json::json!({
        "seq": 20, "run_id": "R", "project_id": "p", "kind": "input.accepted",
        "payload": {"command_id": C, "input_id": CI}
    }));
    assert_eq!(
        app.submission_states(),
        [(older, State::Accepted), (newer, State::Pending)]
    );
}

/// S4 observation B, the adjacent paths: a pre-acceptance failure and a withdrawal find the
/// pending submission by its exchange id, not the newest pending one filtered by that id. With a
/// second pending submission made only for this test, the failure naming the older one refuses
/// the older one and leaves the newer pending.
#[test]
fn s5_a_failure_refuses_the_submission_it_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, older) = build(Start::Bound, dir.path());
    let newer = app.push_second_pending_for_tests("@developer second", C2);
    app.settle(
        &older,
        Fact::Failed {
            line: FAILED.to_owned(),
        },
    );
    assert_eq!(
        app.submission_states(),
        [(older, State::Refused), (newer, State::Pending)]
    );
}

/// The palette rows the S5 registry must give, in order, written from CR-028 §4 and CTO Q13/Q14
/// (the first five keep ADR-041 decision 2's order), not read from the registry.
const S5_PALETTE: [&str; 31] = [
    "工作区",
    "团队",
    "聚焦",
    "分屏",
    "状态",
    "团队摘要 收起/展开",
    "基线详情",
    "Task 清单",
    "Issue 清单",
    "Evidence 清单",
    "聚焦 会话筛选",
    "状态行 切换档位",
    "打开命令面板",
    "键位设置",
    "恢复默认键位",
    "切换模式",
    "历史搜索",
    "下一个锚点",
    "列表搜索",
    "帮助",
    "切换焦点",
    // M4-T05 S5a: the content block list actions (plan section 2, A2-A10), before the Timeline row.
    "展开",
    "折叠",
    "全屏",
    "复制到文件",
    "下一处",
    "上一处",
    "重试",
    // M4-T08 S3b (CTO ruling G2): `/resume`'s run selector from the palette, before the reconnect row.
    "附着 Run /resume",
    // M4-T05 S5a-2 (lead ruling Q2): the stale connection's reconnect, before the Timeline row.
    "重新连接",
    "Timeline 时间线",
];

/// The palette row of each action. No wildcard arm: a new `Action` fails to compile here until
/// the test names its row.
fn s5_row_of(action: super::actions::Action) -> usize {
    use super::actions::Action;
    match action {
        Action::Workspace => 0,
        Action::Team => 1,
        Action::Focus => 2,
        Action::Split => 3,
        Action::Status => 4,
        Action::TeamSummary => 5,
        Action::BaselineDetail => 6,
        Action::TaskDrawer => 7,
        Action::IssueDrawer => 8,
        Action::EvidenceDrawer => 9,
        Action::FocusSession => 10,
        Action::StatuslineCycle => 11,
        Action::PaletteOpen => 12,
        Action::KeybindingsEdit => 13,
        Action::KeybindingsReset => 14,
        Action::ModeCycle => 15,
        Action::HistorySearch => 16,
        Action::AnchorNext => 17,
        Action::ListSearch => 18,
        Action::Help => 19,
        Action::FocusNext => 20,
        Action::BlockExpand => 21,
        Action::BlockFold => 22,
        Action::BlockFullscreen => 23,
        Action::BlockCopy => 24,
        Action::BlockNext => 25,
        Action::BlockPrev => 26,
        Action::BlockRetry => 27,
        Action::Resume => 28,
        Action::Reconnect => 29,
        Action::Timeline => 30,
    }
}

/// An attached Run whose getRun snapshot has three roles, a project baseline B and a run
/// baseline B0 at H=40, and a ui.task.
fn s5_attached(dir: &std::path::Path, task: serde_json::Value) -> App {
    let mut app = app_in(dir);
    app.attach("R", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING", "revision": 7, "watermark": 40,
        "projection": {"mode": "BUILD", "active_roles": [], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
            {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"},
            {"role": "qa", "agent": "pi", "role_epoch": 1, "session_id": "s-qa"}
        ], "ui": {
            "baseline": {"commit": "a".repeat(40), "source": "candidate:cand-b"},
            "run_baseline": {"head": "b".repeat(40), "baseline_complete": true, "dirty": []},
            "task": task,
            "index_status": {"state": "ready", "generation": 1, "indexed_through": 40}
        }}
    }));
    app
}

fn s5_open_row(app: &mut App, row: usize) {
    app.key(ctrl('p'));
    for _ in 0..row {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
}

/// CR-028 §4 / CTO Q13: the palette lists every implemented action from the one registry, in
/// order. Local actions queue nothing; the added mode action queues exactly one CycleMode.
#[test]
fn s5_action_registry_palette_equals_every_implemented_action() {
    use super::actions::ACTIONS;
    let mut failures = Vec::new();
    if ACTIONS.len() != S5_PALETTE.len() {
        failures.push(format!(
            "{} actions, {} rows",
            ACTIONS.len(),
            S5_PALETTE.len()
        ));
    }
    let mut rows: Vec<usize> = ACTIONS.iter().map(|a| s5_row_of(*a)).collect();
    for (at, action) in ACTIONS.iter().enumerate() {
        if s5_row_of(*action) != at {
            failures.push(format!("{action:?} at row {at}"));
        }
        if action.spec().label != S5_PALETTE[s5_row_of(*action)] {
            failures.push(format!("{action:?} label {}", action.spec().label));
        }
    }
    rows.sort_unstable();
    rows.dedup();
    if rows.len() != ACTIONS.len() {
        failures.push("an action is listed twice".to_owned());
    }
    let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.spec().id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != ACTIONS.len() {
        failures.push("two actions share an id".to_owned());
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    app.key(ctrl('p'));
    let shown = screen(&app, 120, 50);
    let drawn: Vec<usize> = S5_PALETTE
        .iter()
        .map(|label| {
            shown
                .iter()
                .position(|row| row.contains(&format!(" {label} ")) || row.ends_with(label))
                .unwrap_or(usize::MAX)
        })
        .collect();
    if drawn.contains(&usize::MAX) || drawn.windows(2).any(|w| w[0] >= w[1]) {
        failures.push(format!("palette rows {drawn:?}:\n{}", shown.join("\n")));
    }
    app.key(key(KeyCode::Esc));
    for row in 0..S5_PALETTE.len() {
        s5_open_row(&mut app, row);
        app.key(key(KeyCode::Esc));
        let posted = app.take_requests();
        if posted
            != if row == 15 {
                vec![Request::CycleMode]
            } else {
                vec![]
            }
        {
            failures.push(format!("row {row} queued {posted:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// CTO Q14: the Workspace shows the team summary under the top bar (frames of 30 rows or more),
/// one row per role as getRun gives it, and the palette's 团队摘要 collapses it to one row and
/// back. Not in the Team view, not on a 24-row frame.
#[test]
fn s5_team_summary_band_lists_the_three_roles_and_collapses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    let expected = [
        "commander · codex · epoch 3 · session s-commander",
        "developer · claude · epoch 2 · session s-developer",
        "qa · pi · epoch 1 · session s-qa",
    ];
    let shown = screen(&app, 120, 32);
    let mut failures = Vec::new();
    for (at, row) in expected.iter().enumerate() {
        if shown[at + 1].trim_end() != *row {
            failures.push(format!("row {}: {:?}", at + 1, shown[at + 1]));
        }
    }
    s5_open_row(&mut app, 5);
    let collapsed = screen(&app, 120, 32);
    if collapsed[1].trim_end() != "团队 3 个职位 · 已收起"
        || expected
            .iter()
            .any(|row| collapsed.iter().any(|r| r.contains(row)))
    {
        failures.push(format!("collapsed:\n{}", collapsed.join("\n")));
    }
    s5_open_row(&mut app, 5);
    if screen(&app, 120, 32)[1].trim_end() != expected[0] {
        failures.push("expanding again".to_owned());
    }
    // A standard frame under 30 rows keeps its body rows: no summary there.
    if screen(&app, 120, 24)
        .iter()
        .any(|row| row.trim_end() == expected[0])
    {
        failures.push("a summary on a 24-row frame".to_owned());
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// ADR-041 decision 63 (M4T02S5-101): the Team view draws no summary band, expanded or
/// collapsed. At 120×32 the Workspace shows the band under the top bar (three member rows, or
/// one collapsed row); the Team view's own popup then starts on row 1 with its title, so row 1
/// is never a member row of the band and no row is the collapsed line. Without the view check in
/// `team_band_lines` the band takes the Team view's first rows and its popup moves down.
#[test]
fn s5_team_view_draws_no_summary_band_collapsed_or_expanded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    let members = [
        "commander · codex · epoch 3 · session s-commander",
        "developer · claude · epoch 2 · session s-developer",
        "qa · pi · epoch 1 · session s-qa",
    ];
    let collapsed = "团队 3 个职位 · 已收起";
    let title = "团队 · ↑↓ 选择 · Enter 聚焦 · Esc 工作区";
    let mut failures = Vec::new();
    // Open the Team view: its popup's title is on row 1, no row is a band row, Esc returns.
    fn check(app: &mut App, title: &str, band: &[&str], state: &str, failures: &mut Vec<String>) {
        s5_open_row(app, 1);
        let team = screen(app, 120, 32);
        let rows: Vec<String> = team.iter().map(|r| r.trim_end().to_owned()).collect();
        if !rows[1].contains(title) {
            failures.push(format!(
                "{state}: the Team view's row 1 is not its popup's title: {:?}",
                rows[1]
            ));
        }
        for row in band {
            if rows.iter().any(|r| r == row) {
                failures.push(format!(
                    "{state}: a summary-band row in the Team view: {row}"
                ));
            }
        }
        app.key(key(KeyCode::Esc));
        if screen(app, 120, 32).iter().any(|r| r.contains(title)) {
            failures.push(format!("{state}: Esc did not leave the Team view"));
        }
    }
    // Expanded: the Workspace shows the three member rows on rows 1..=3; the Team view none.
    let workspace = screen(&app, 120, 32);
    for (at, row) in members.iter().enumerate() {
        if workspace[at + 1].trim_end() != *row {
            failures.push(format!("workspace row {}: {:?}", at + 1, workspace[at + 1]));
        }
    }
    check(&mut app, title, &members, "expanded", &mut failures);
    // Collapsed: the Workspace shows the one collapsed row on row 1; the Team view does not.
    s5_open_row(&mut app, 5);
    let workspace = screen(&app, 120, 32);
    if workspace[1].trim_end() != collapsed {
        failures.push(format!("workspace collapsed row 1: {:?}", workspace[1]));
    }
    check(&mut app, title, &[collapsed], "collapsed", &mut failures);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// AC-010-01 then-clauses 「默认一个主区」「项目」「输入/statusline」(ADR-041 decision 72;
/// M4T02S5-102, diagnostic on TestBackend): the attached Workspace frame at 120×32 is one main
/// area (the top bar's layout label is `布局 主区`, no detail column), its top bar names the
/// project, the Run and the baseline, and the editor row and the status line are the last two
/// rows. The S5 PTY scenario asserts none of these on the real screen (decision 72).
#[test]
fn s5_workspace_frame_has_one_main_area_the_project_the_input_and_the_statusline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = s5_attached(dir.path(), serde_json::Value::Null);
    let shown = screen(&app, 120, 32);
    let rows: Vec<String> = shown.iter().map(|r| r.trim_end().to_owned()).collect();
    let mut failures = Vec::new();
    let top = &rows[0];
    if !top.starts_with("布局 主区 │ HoH │ demo │ 模式 ") {
        failures.push(format!("top bar: {top:?}"));
    }
    for want in ["run R ", "baseline aaaaaaaaaaaa"] {
        if !top.contains(want) {
            failures.push(format!("top bar lacks {want:?}: {top:?}"));
        }
    }
    if top.contains("主区+详情") || top.contains("三列") {
        failures.push(format!("not one main area: {top:?}"));
    }
    if !shown[30].starts_with("> ") {
        failures.push(format!("editor row: {:?}", rows[30]));
    }
    if !rows[31].contains("Enter 发送") {
        failures.push(format!("status line: {:?}", rows[31]));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// AC-010-01 (one then-clause, diagnostic on TestBackend): the baseline detail shows this Run's
/// run_baseline B0 and the project baseline B with its source; the top bar keeps B before,
/// during and after it, and Esc returns.
#[test]
fn s5_baseline_detail_shows_b0_and_the_top_bar_keeps_b() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    let (b, b0) = ("a".repeat(40), "b".repeat(40));
    let top_b = format!("baseline {}", &b[..12]);
    let mut failures = Vec::new();
    let before = screen(&app, 120, 24);
    if !before[0].contains(&top_b) {
        failures.push(format!("top bar before: {}", before[0]));
    }
    s5_open_row(&mut app, 6);
    let detail = screen(&app, 120, 24).join("\n");
    for want in [
        top_b.clone(),
        format!("项目基线（顶部）：{b} · 来源 candidate:cand-b"),
        "本 Run 的 run.baseline（@H40）：".to_owned(),
        format!("head {b0}"),
        "baseline_complete true".to_owned(),
    ] {
        if !detail.contains(&want) {
            failures.push(format!("detail lacks {want}"));
        }
    }
    if detail
        .lines()
        .next()
        .is_some_and(|top| top.contains(&b0[..12]))
    {
        failures.push("B0 replaced the top bar's B".to_owned());
    }
    app.key(key(KeyCode::Esc));
    let after = screen(&app, 120, 24).join("\n");
    if after.contains("基线详情 ·") || !after.lines().next().unwrap_or("").contains(&top_b) {
        failures.push(format!("after Esc:\n{after}"));
    }
    assert!(failures.is_empty(), "{failures:#?}\n{detail}");
}

/// S5b: a drawer row longer than the 120-column frame is wrapped, not clipped: an Evidence row of
/// the product's id shapes (a candidate id of 69 characters, a 64-hex artifact digest) shows its
/// outcome and its whole evidence reference (AC-010-01 「三抽屉列host对应ID/状态/证据引用」).
#[test]
fn s5b_a_drawer_row_wider_than_the_frame_is_wrapped_and_its_evidence_reference_visible() {
    use super::app::{DrawerKind, DrawerRead};
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    let candidate = format!("CAND-{}", "c".repeat(64));
    let evidence = format!("{candidate}/round/1/task/qa/attempt-1/check/check-ac-901-01");
    let digest = "d".repeat(64);
    let path = ".hoh/evidence/run/check-ac-901-01/output.log";
    s5_open_row(&mut app, 9);
    let read = DrawerRead {
        run_id: "R".to_owned(),
        kind: DrawerKind::Evidence,
    };
    assert_eq!(app.take_pending_drawer_read(), Some(read.clone()));
    app.apply_drawer_page(
        &read,
        Ok(serde_json::json!({"watermark": 41, "items": [
            {"evidence_id": evidence, "candidate_id": candidate, "check_id": "check-ac-901-01",
             "outcome": "PASS", "artifact": {"sha256": digest, "path": path}}]})),
    );
    let shown = screen(&app, 120, 32);
    let flat = shown
        .iter()
        .map(|row| row.trim_matches(|c| c == '│' || c == ' '))
        .collect::<String>();
    let row = format!("{evidence} · {candidate} · check-ac-901-01 · PASS · 产物 {digest} {path}");
    assert!(
        flat.replace(' ', "").contains(&row.replace(' ', "")),
        "the evidence row is not all on the screen:\n{}",
        shown.join("\n")
    );
}

/// AC-010-01 (one then-clause, diagnostic on TestBackend): each drawer asks the event loop for
/// one read of its own route (never a command), lists the host's ids, states and evidence
/// references from that page, and Esc returns. The Task drawer names ui.task at getRun's H.
#[test]
fn s5_drawers_list_host_rows_and_esc_returns() {
    use super::app::{DrawerKind, DrawerRead};
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(
        dir.path(),
        serde_json::json!({"task_id": "T-2", "phase": "implement"}),
    );
    let mut failures = Vec::new();
    let cases = [
        (
            7,
            DrawerKind::Task,
            serde_json::json!({"watermark": 41, "items": [
                {"task_id": "T-1", "state": "COMPLETED", "role": "developer", "lease_holder": null},
                {"task_id": "T-2", "state": "RUNNING", "role": "developer", "lease_holder": "A-7"}]}),
            vec![
                "当前 Task（ui.task @H40）：T-2 · implement",
                "Task 清单 2 条 @H41",
                "T-1 · COMPLETED · developer · lease 无",
                "T-2 · RUNNING · developer · lease A-7",
            ],
        ),
        (
            8,
            DrawerKind::Issue,
            serde_json::json!({"watermark": 41, "items": [
                {"issue_id": "I-1", "severity": "high", "state": "OPEN", "report_id": "rep-1", "finding_id": "F-9"}]}),
            vec![
                "Issue 清单 1 条 @H41",
                "I-1 · high · OPEN · 报告 rep-1 · finding F-9",
            ],
        ),
        (
            9,
            DrawerKind::Evidence,
            serde_json::json!({"watermark": 41, "next_cursor": "c2", "items": [
                {"evidence_id": "E-1", "candidate_id": "cand-1", "check_id": "unit", "outcome": "PASS",
                 "artifact": {"sha256": "ab12", "path": "logs/unit.log"}}]}),
            vec![
                "Evidence 清单 1 条 @H41",
                "E-1 · cand-1 · unit · PASS · 产物 ab12 logs/unit.log",
                "更多条目未显示",
            ],
        ),
    ];
    for (row, kind, page, want) in cases {
        s5_open_row(&mut app, row);
        let read = app.take_pending_drawer_read();
        let expected_read = DrawerRead {
            run_id: "R".to_owned(),
            kind,
        };
        if read.as_ref() != Some(&expected_read) {
            failures.push(format!("row {row}: read {read:?}"));
        }
        app.apply_drawer_page(&expected_read, Ok(page));
        let shown = screen(&app, 120, 24).join("\n");
        for line in want {
            if !shown.contains(line) {
                failures.push(format!("row {row} lacks {line}:\n{shown}"));
            }
        }
        app.key(key(KeyCode::Esc));
        let back = screen(&app, 120, 24).join("\n");
        if back.contains("清单 ·") {
            failures.push(format!("row {row}: Esc left the drawer:\n{back}"));
        }
        if !app.take_requests().is_empty() {
            failures.push(format!("row {row} queued a command"));
        }
    }
    // ui.task null at H: no RUNNING Task, said as 无, not unknown.
    let mut none = s5_attached(dir.path(), serde_json::Value::Null);
    s5_open_row(&mut none, 7);
    if !screen(&none, 120, 24)
        .join("\n")
        .contains("当前 Task（ui.task @H40）：无")
    {
        failures.push("ui.task null is not 无".to_owned());
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Committed events in the shapes their producers write (decide.rs `apply`/`rejected`/
/// `retrigger`, plan.rs `import`, outputs.rs `person`, questions.rs answer, blockers.rs claims),
/// with the SSE envelope's seq and event_id.
fn s5_decision_events(seqs: std::ops::RangeInclusive<i64>) -> Vec<serde_json::Value> {
    use serde_json::json;
    let all = [
        (
            10,
            "d1/applied",
            "decision.applied",
            json!({"decision_id": "d1", "kind": "dispatch",
            "payload": {"kind": "dispatch", "task_id": "T1", "role": "developer", "note": "T1 的依赖都已接受"},
            "task": {"task_id": "T1", "from": "READY", "to": "LEASED"}, "attempt_id": "T1/attempt-1",
            "lease": {"kind": "writer", "epoch": 3, "expires_at": "2026-12-02T10:00:00Z"}}),
        ),
        (
            11,
            "d2/applied",
            "decision.applied",
            json!({"decision_id": "d2", "kind": "dispatch",
            "payload": {"kind": "dispatch", "task_id": "T2", "role": "qa"},
            "task": {"task_id": "T2", "from": "READY", "to": "LEASED"}, "attempt_id": "T2/attempt-1",
            "lease": {"kind": "reader", "epoch": 1, "expires_at": "2026-12-02T10:00:00Z"}}),
        ),
        (
            12,
            "d3/applied",
            "decision.applied",
            json!({"decision_id": "d3", "kind": "record_assumption",
            "payload": {"kind": "record_assumption", "basis": "assumptions.timeout"}}),
        ),
        (
            13,
            "d4/rejected",
            "decision.rejected",
            json!({"decision_id": "d4", "kind": "transition_task",
            "payload": {"kind": "transition_task", "task_id": "T1", "to": "COMPLETED", "reason": "测试已过"},
            "reason_code": "ILLEGAL_TRANSITION", "detail": "LEASED cannot become COMPLETED"}),
        ),
        (
            14,
            "d5/applied",
            "decision.applied",
            json!({"decision_id": "d5", "kind": "create_tasks",
            "payload": {"kind": "create_tasks", "plan": {"tasks": []}, "basis": "REQ-1 未覆盖"}}),
        ),
        (
            15,
            "R/plan/2",
            "plan.imported",
            json!({"run_id": "R", "decision_id": "d5",
            "tasks": [{"task_id": "P1", "title": "a"}, {"task_id": "P2", "title": "b"}]}),
        ),
        (
            16,
            "R/plan/3",
            "plan.imported",
            json!({"run_id": "R", "tasks": [{"task_id": "P3"}]}),
        ),
        (
            17,
            "R/blocker/1",
            "run.blocker_claimed",
            json!({"reason": "NEED_DECISION",
            "source": "commander:d6", "open": [], "n": 1}),
        ),
        (
            18,
            "d6/question",
            "question.asked",
            json!({"question_id": "d6", "commander_question_id": "q1",
            "question": "选哪一个？", "choices": [], "requires_user": true, "basis": "需要用户选择"}),
        ),
        (
            19,
            "d7/rejected",
            "decision.rejected",
            json!({"decision_id": "d7", "kind": "dispatch",
            "payload": {"kind": "dispatch", "task_id": "T3", "role": "developer"},
            "reason_code": "STALE_REVISION"}),
        ),
        (
            20,
            "d7/retrigger",
            "supervisor.retrigger",
            json!({"decision_id": "d7", "reason": "STALE_REVISION"}),
        ),
        (
            21,
            "m1/rejected",
            "decision.rejected",
            json!({"decision_id": "m1", "kind": "steer",
            "reason_code": "STALE_ROLE_EPOCH"}),
        ),
        (
            22,
            "c9/answered",
            "question.answered",
            json!({"question_id": "d6", "choice_id": "a",
            "answer": "A", "command_id": "c9"}),
        ),
        (
            23,
            "d6/applied",
            "decision.applied",
            json!({"decision_id": "d6", "kind": "request_user_decision",
            "answered_by": "c9", "payload": {"kind": "request_user_decision", "question_id": "q1",
            "question": "选哪一个？", "requires_user": true, "basis": "需要用户选择"}}),
        ),
        (
            24,
            "c9/need_decision",
            "need_decision",
            json!({"run_id": "R", "reason": "answered",
            "question_id": "d6", "decision_id": "d6"}),
        ),
        (
            25,
            "R/blocker/2",
            "run.blocker_released",
            json!({"reason": "NEED_DECISION",
            "source": "commander:d6", "open": [], "n": 2}),
        ),
        // The Runtime's own run-level question (need.rs `run_question`, stall.rs): its claim is
        // `runtime:<reason>` and its `question.asked` has no `commander_question_id`. Only the
        // Commander's request is a pending decision (CR-051 decision 3; M4T02S5-100).
        (
            26,
            "R/blocker/3",
            "run.blocker_claimed",
            json!({"reason": "NEED_DECISION",
            "source": "runtime:stalled", "open": [], "n": 3}),
        ),
        (
            27,
            "R/stalled/m2/question/1",
            "question.asked",
            json!({"question_id": "R/stalled/m2/question/1", "reason": "stalled", "progress": "m2", "turns": 3,
            "text": "Commander 连续 3 个 turn 没有让 Run 前进：答复 retry（可附指示）让它再试，或答复 cancel 取消本 Run",
            "choices": ["retry", "cancel"]}),
        ),
    ];
    all.into_iter()
        .filter(|(seq, ..)| seqs.contains(seq))
        .map(|(seq, id, kind, payload)| {
            json!({"seq": seq, "event_id": id, "run_id": "R", "project_id": "p", "kind": kind,
                "payload": payload})
        })
        .collect()
}

fn s5_decision_lines(events: &[serde_json::Value]) -> Vec<String> {
    let folded = super::fold::fold_events(events);
    super::decisions::rows(
        folded
            .seqs
            .iter()
            .filter_map(|(seq, view)| view.decision.as_ref().map(|fact| (*seq, fact))),
    )
    .iter()
    .flat_map(super::decisions::lines)
    .collect()
}

/// REQ-010 C2 / CR-051 decisions 2-4 (diagnostic on the fold; the PTY scenario drives the
/// producers): each decision shows its basis and its effects with their own event's seq and
/// event_id, or `unknown`; record_assumption and a rejection without a retrigger say why;
/// a rejection's retrigger is its effect; a plan import is linked by decision_id only (the
/// adjacent unnamed import is not); a non-decision rejection is no row; a pending request
/// becomes applied when its answer comes. Expected lines are written here from CR-051.
#[test]
fn s5_decision_rows_show_basis_effects_sources_and_unknown() {
    let pending = s5_decision_lines(&s5_decision_events(10..=21));
    let expected_pending = [
        "决策 d1 · dispatch · 已应用",
        "  依据 T1 的依赖都已接受 [#10 d1/applied]",
        "  影响 Task T1 READY→LEASED [#10 d1/applied]",
        "  影响 Attempt T1/attempt-1 [#10 d1/applied]",
        "  影响 租约 writer epoch 3 [#10 d1/applied]",
        "决策 d2 · dispatch · 已应用",
        "  依据 unknown",
        "  影响 Task T2 READY→LEASED [#11 d2/applied]",
        "  影响 Attempt T2/attempt-1 [#11 d2/applied]",
        "  影响 租约 reader epoch 1 [#11 d2/applied]",
        "决策 d3 · record_assumption · 已应用",
        "  依据 assumptions.timeout [#12 d3/applied]",
        "  影响 unknown（只记录假设，未改 Task/Run/计划 [#12 d3/applied]）",
        "决策 d4 · transition_task · 未应用 ILLEGAL_TRANSITION",
        "  依据 测试已过 [#13 d4/rejected]",
        "  影响 unknown（未应用：ILLEGAL_TRANSITION [#13 d4/rejected]）",
        "决策 d5 · create_tasks · 已应用",
        "  依据 REQ-1 未覆盖 [#14 d5/applied]",
        "  影响 导入 Task P1, P2 [#15 R/plan/2]",
        "决策 d6 · request_user_decision · 待答复",
        "  依据 需要用户选择 [#18 d6/question]",
        "  影响 阻塞 NEED_DECISION [#17 R/blocker/1]",
        "  影响 问题已公开 question.asked [#18 d6/question]",
        "决策 d7 · dispatch · 未应用 STALE_REVISION",
        "  依据 unknown",
        "  影响 重新唤醒该轮 supervisor.retrigger STALE_REVISION [#20 d7/retrigger]",
    ];
    assert_eq!(pending, expected_pending);
    let answered = s5_decision_lines(&s5_decision_events(10..=25));
    let at = answered
        .iter()
        .position(|line| line.starts_with("决策 d6"))
        .expect("d6");
    assert_eq!(
        answered[at..at + 7],
        [
            "决策 d6 · request_user_decision · 已应用",
            "  依据 需要用户选择 [#23 d6/applied]",
            "  影响 阻塞 NEED_DECISION [#17 R/blocker/1]",
            "  影响 问题已公开 question.asked [#18 d6/question]",
            "  影响 已答复 a [#22 c9/answered]",
            "  影响 need_decision answered [#24 c9/need_decision]",
            "  影响 释放 NEED_DECISION [#25 R/blocker/2]",
        ]
    );
    // Any batching of the same events gives the same rows (the fold's AC-010-04 property).
    let events = s5_decision_events(10..=25);
    let mut batched = super::fold::Projection::default();
    for chunk in events.chunks(4).rev() {
        batched.absorb_all(chunk);
    }
    let rebatched: Vec<String> = super::decisions::rows(
        batched
            .seqs
            .iter()
            .filter_map(|(seq, view)| view.decision.as_ref().map(|fact| (*seq, fact))),
    )
    .iter()
    .flat_map(super::decisions::lines)
    .collect();
    assert_eq!(rebatched, answered);
}

/// CR-051 decision 3 (M4T02S5-100): only a Commander's request, whose `question.asked` carries
/// `commander_question_id`, is a pending decision. The Runtime's own run-level question (seqs
/// 26-27: its claim `runtime:stalled`, its `question.asked` without that key) makes no decision
/// row: the rows of 10..=27 are those of 10..=25, and the fold keeps no decision fact for its
/// events. Without the `commander_question_id` guard in `decisions::fact_of` the Runtime's
/// question becomes a `request_user_decision · 待答复` row: the host never made that decision.
#[test]
fn s5_a_runtime_question_without_commander_question_id_is_no_decision_row() {
    let events = s5_decision_events(10..=27);
    let with_runtime_question = s5_decision_lines(&events);
    let without = s5_decision_lines(&s5_decision_events(10..=25));
    assert_eq!(
        with_runtime_question, without,
        "the Runtime's own question made a decision row"
    );
    assert!(
        !with_runtime_question
            .iter()
            .any(|line| line.contains("R/stalled/m2/question/1")),
        "{:?}",
        with_runtime_question
    );
    let folded = super::fold::fold_events(&events);
    for seq in [26, 27] {
        assert!(
            folded.seqs[&seq].decision.is_none(),
            "seq {seq} kept a decision fact: {:?}",
            folded.seqs[&seq].decision
        );
    }
}

/// AC-010-01 (U/A and activity rows, diagnostic on TestBackend): an assistant's public message
/// names its role next to its event row; task, attempt, candidate, plan and public activity rows
/// name their ids and states; the decision rows are in the Workspace body.
#[test]
fn s5_workspace_names_the_assistant_and_the_activity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = s5_attached(dir.path(), serde_json::Value::Null);
    for event in [
        serde_json::json!({"seq": 41, "event_id": "m/41", "kind": "public.message", "payload":
            {"speaker": "assistant", "role": "developer", "text": "我在改 T1", "block_id": "A1/public/text/0"}}),
        serde_json::json!({"seq": 42, "event_id": "a/42", "kind": "attempt.moved", "payload":
            {"attempt_id": "T1/attempt-2", "task_id": "T1", "from": "STARTING", "to": "RUNNING"}}),
        serde_json::json!({"seq": 43, "event_id": "c/43", "kind": "candidate.frozen", "payload":
            {"candidate_id": "cand-7", "git_commit": "c".repeat(40)}}),
        serde_json::json!({"seq": 44, "event_id": "act/44", "kind": "public.activity", "payload":
            {"role": "developer", "role_epoch": 2, "activity": "compacting", "block_id": "A1/public/act/1"}}),
    ] {
        app.event(&event);
    }
    for event in s5_decision_events(10..=12) {
        // Lower seqs than the applied ones: the fold keeps them, the body shows their rows.
        app.event(&event);
    }
    let shown = screen(&app, 140, 40).join("\n");
    let mut failures = Vec::new();
    for want in [
        "助手 developer · #41 public.message 我在改 T1",
        "#42 attempt.moved T1/attempt-2 STARTING→RUNNING task T1",
        &format!("#43 candidate.frozen cand-7 {}", "c".repeat(12)),
        "#44 public.activity developer epoch 2 compacting",
        "决策 d1 · dispatch · 已应用",
        "  依据 T1 的依赖都已接受 [#10 d1/applied]",
    ] {
        if !shown.contains(want) {
            failures.push(want.to_owned());
        }
    }
    assert!(failures.is_empty(), "{failures:#?}\n{shown}");
}

/// AC-011-02 (S6 unit): Team pending card shows current claude/A1 and pending codex; pinned
/// historical Focus stays on A1/epoch 1 after projection moves to A2/epoch 2 until current is
/// explicitly chosen; Action::FocusSession toggles reused-session view with Attempt boundaries
/// and attempt_id on every block.
#[test]
fn s6_team_pending_historical_focus_and_session_boundaries() {
    use crate::focus::{FocusQuery, fold_focus_pages};
    use hoh_core::persistence::TimelinePage;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R1", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING", "revision": 2, "watermark": 10,
        "projection": {"mode": "AUTO", "active_roles": ["developer"], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 1, "session_id": "R1/session/commander/1"},
            {"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "R1/session/developer/1",
             "pending": {"agent": "codex", "remove": false}},
            {"role": "security_reviewer", "agent": "codex", "role_epoch": 1, "session_id": "R1/session/security_reviewer/1"}
        ]}
    }));
    app.event(&serde_json::json!({
        "seq": 1, "event_id": "e1", "kind": "plan.imported",
        "payload": {"tasks": [{"task_id": "R1-t1", "role": "developer"}]}
    }));
    app.event(&serde_json::json!({
        "seq": 2, "event_id": "e2", "kind": "attempt.created",
        "payload": {"attempt_id": "R1-t1/attempt-1", "task_id": "R1-t1", "state": "PREPARED", "session_id": "R1/session/developer/1"}
    }));
    app.event(&serde_json::json!({
        "seq": 3, "event_id": "e3", "kind": "attempt.moved",
        "payload": {"attempt_id": "R1-t1/attempt-1", "task_id": "R1-t1", "from": "PREPARED", "to": "RUNNING"}
    }));

    // 1. Open Team -> pending card keeps claude + A1 + 待换绑 codex.
    s5_open_row(&mut app, s5_row_of(super::actions::Action::Team));
    let team = screen(&app, 120, 32).join("\n");
    assert!(team.contains("security_reviewer"), "{team}");
    assert!(
        team.contains("developer · claude · epoch 1")
            && team.contains("在途 R1-t1/attempt-1 · 待换绑 codex"),
        "pending card must keep claude, A1 and 待换绑 codex:\n{team}"
    );

    // 2. Select developer -> Focus pins A1/epoch 1 and requests attempt query.
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let q1 = app.take_pending_focus_read().expect("focus read for A1");
    assert_eq!(
        q1,
        FocusQuery::for_attempt(
            "R1",
            "developer",
            1,
            "R1-t1/attempt-1",
            Some("R1/session/developer/1".to_owned()),
        )
    );
    let page = |watermark: i64, items: serde_json::Value| -> TimelinePage {
        serde_json::from_value(serde_json::json!({
            "watermark": watermark,
            "items": items,
            "next_cursor": null
        }))
        .expect("timeline page")
    };
    let v1 = fold_focus_pages(
        &[page(
            10,
            serde_json::json!([{
                "seq": 4, "event_id": "e4", "kind": "public.message", "level": "agent",
                "role": "developer", "role_epoch": 1, "session_id": "R1/session/developer/1",
                "attempt_id": "R1-t1/attempt-1", "block_id": "R1-t1/attempt-1/public/text/0",
                "summary": "A1_UNIT_MSG", "refs": []
            }]),
        )],
        Some("R1-t1/attempt-1"),
    )
    .expect("v1");
    app.apply_focus_view(&q1, Ok(v1));

    // 3. Projection moves developer to codex/epoch 2/S2 and A2 runs -> historical Focus stays A1/epoch 1.
    app.event(&serde_json::json!({
        "seq": 5, "event_id": "e5", "kind": "attempt.moved",
        "payload": {"attempt_id": "R1-t1/attempt-1", "task_id": "R1-t1", "from": "RUNNING", "to": "SETTLED"}
    }));
    app.projection(&serde_json::json!({
        "state": "RUNNING", "revision": 3, "watermark": 20,
        "projection": {"mode": "AUTO", "active_roles": [], "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 1, "session_id": "R1/session/commander/1"},
            {"role": "developer", "agent": "codex", "role_epoch": 2, "session_id": "R1/session/developer/2"},
            {"role": "security_reviewer", "agent": "codex", "role_epoch": 1, "session_id": "R1/session/security_reviewer/1"}
        ]}
    }));
    app.event(&serde_json::json!({
        "seq": 6, "event_id": "e6", "kind": "attempt.created",
        "payload": {"attempt_id": "R1-t2/attempt-1", "task_id": "R1-t2", "state": "PREPARED", "session_id": "R1/session/developer/2"}
    }));
    let hist = screen(&app, 120, 32).join("\n");
    assert!(
        hist.contains("聚焦 developer · 历史")
            && hist.contains("epoch 1 · claude")
            && hist.contains("R1-t1/attempt-1")
            && hist.contains("A1_UNIT_MSG"),
        "historical Focus must stay on A1/epoch 1:\n{hist}"
    );
    assert!(!hist.contains("epoch 2 · codex"), "{hist}");

    // 4. Explicitly re-select developer from Team -> codex Focus picker -> developer (row 1).
    s5_open_row(&mut app, s5_row_of(super::actions::Action::Team));
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let q2 = app.take_pending_focus_read().expect("focus read for A2");
    assert_eq!(
        q2,
        FocusQuery::for_attempt(
            "R1",
            "developer",
            2,
            "R1-t2/attempt-1",
            Some("R1/session/developer/2".to_owned()),
        )
    );
    let v2 = fold_focus_pages(
        &[page(
            20,
            serde_json::json!([{
                "seq": 7, "event_id": "e7", "kind": "public.message", "level": "agent",
                "role": "developer", "role_epoch": 2, "session_id": "R1/session/developer/2",
                "attempt_id": "R1-t2/attempt-1", "block_id": "R1-t2/attempt-1/public/text/0",
                "summary": "A2_UNIT_MSG", "refs": []
            }]),
        )],
        Some("R1-t2/attempt-1"),
    )
    .expect("v2");
    app.apply_focus_view(&q2, Ok(v2));
    let cur = screen(&app, 120, 32).join("\n");
    assert!(
        cur.contains("epoch 2 · codex")
            && cur.contains("A2_UNIT_MSG")
            && !cur.contains("A1_UNIT_MSG"),
        "current Focus must show A2/epoch 2 without A1:\n{cur}"
    );

    // 5. Toggle Action::FocusSession -> session query across A2 & A3 with boundaries and per-block attempt_id.
    s5_open_row(&mut app, s5_row_of(super::actions::Action::FocusSession));
    let q_sess = app.take_pending_focus_read().expect("session focus read");
    assert_eq!(
        q_sess,
        FocusQuery::for_session("R1", "R1/session/developer/2")
    );
    let v_sess = fold_focus_pages(
        &[page(
            30,
            serde_json::json!([
                {
                    "seq": 7, "event_id": "e7", "kind": "public.message", "level": "agent",
                    "role": "developer", "role_epoch": 2, "session_id": "R1/session/developer/2",
                    "attempt_id": "R1-t2/attempt-1", "block_id": "R1-t2/attempt-1/public/text/0",
                    "summary": "A2_UNIT_MSG", "refs": []
                },
                {
                    "seq": 9, "event_id": "e9", "kind": "public.message", "level": "agent",
                    "role": "developer", "role_epoch": 2, "session_id": "R1/session/developer/2",
                    "attempt_id": "R1-t3/attempt-1", "block_id": "R1-t3/attempt-1/public/text/0",
                    "summary": "A3_UNIT_MSG", "refs": []
                }
            ]),
        )],
        None,
    )
    .expect("v_sess");
    app.apply_focus_view(&q_sess, Ok(v_sess));
    let sess = screen(&app, 120, 32).join("\n");
    assert!(
        sess.contains("会话筛选")
            && sess.contains("边界 R1-t2/attempt-1")
            && sess.contains("边界 R1-t3/attempt-1")
            && sess.contains("块 R1-t2/attempt-1")
            && sess.contains("块 R1-t3/attempt-1")
            && sess.contains("A2_UNIT_MSG")
            && sess.contains("A3_UNIT_MSG"),
        "session filter must show Attempt boundaries and attempt_id per block:\n{sess}"
    );
    assert!(
        app.take_requests().is_empty(),
        "Focus navigation must post nothing"
    );
}

#[test]
fn s4_statusline_levels_wrapping_focus_isolation_and_persistence() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh")).expect("mkdir .hoh");
    std::fs::write(
        dir.path().join(".hoh/config.toml"),
        "# keep-unit-comment\nconfig_version = \"1.0\"\n[ui]\nstatusline = \"standard\"\nstatusline_fields = []\n",
    )
    .expect("write config");
    let mut app = App::open(dir.path());
    app.attach("R-s4", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "revision": 5,
        "watermark": 42,
        "projection": {
            "mode": "BUILD",
            "blocked_reason": "NEED_DECISION",
            "active_roles": ["developer"],
            "team": [
                {"role": "commander", "agent": "codex", "model": null, "role_epoch": 1, "session_id": "s-cmd"},
                {"role": "developer", "agent": "claude", "model": "req-dev", "role_epoch": 1, "session_id": "s-dev"},
                {"role": "qa", "agent": "pi", "model": "requested-X", "role_epoch": 1, "session_id": "s-qa"}
            ],
            "acceptance": {"candidate_id": "CAND-1", "candidate_state": "ACCEPTED", "spec_revision": 1, "accepted": 3, "passing": 3, "total": 4},
            "ui": {
                "baseline": {"commit": null, "source": null},
                "run_baseline": {"head": "abcdef1234567890", "baseline_complete": true, "dirty": []},
                "task": {"task_id": "T-1", "phase": "implement"},
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 42}
            },
            "progress": {
                "spec_id": "spec-1",
                "spec_revision": 1,
                "candidate_id": "CAND-1",
                "requirements_total": 3,
                "requirements_accepted": 2,
                "requirements_degraded": 0,
                "issues_open": 2,
                "issues_reopened": 1,
                "scope_added": 0,
                "scope_removed": 0
            },
            "status": {
                "blocked_tasks": 2,
                "started_at": "2026-12-04T00:00:00Z",
                "git_branch": "feature/s4",
                "budget": {
                    "deadline_at": null,
                    "caps": [{"kind": "iterations", "limit": 7.0, "used": 6.0, "reserved": 0.0, "price_known": true}],
                    "risks": [{"seq": 40, "kind": "iterations", "used": 6, "limit": 7, "unit": "iterations", "threshold": 0.8, "at": "2026-12-04T01:00:00Z"}]
                },
                "last_accepted": {
                    "candidate_id": "CAND-1",
                    "spec_id": "spec-1",
                    "spec_revision": 1,
                    "requirements_total": 3,
                    "requirements_accepted": 2,
                    "requirements_degraded": 0
                }
            },
            "activity": {
                "bindings": [
                    {
                        "role": "commander",
                        "role_epoch": 1,
                        "agent": "codex",
                        "resolved_model": null,
                        "state": "monitoring",
                        "reason": null,
                        "last_activity_at": "unknown",
                        "analysis": null,
                        "context": null,
                        "context_unknown_reason": "no_usage"
                    },
                    {
                        "role": "developer",
                        "role_epoch": 1,
                        "agent": "claude",
                        "resolved_model": "claude-real",
                        "state": "tool_running",
                        "reason": null,
                        "last_activity_at": "2026-12-04T01:02:03Z",
                        "analysis": "任务已完成",
                        "context": {"used": 25, "limit": 100, "percent": 25},
                        "context_unknown_reason": null
                    },
                    {
                        "role": "qa",
                        "role_epoch": 1,
                        "agent": "pi",
                        "resolved_model": "resolved-Y",
                        "state": "idle",
                        "reason": null,
                        "last_activity_at": "2026-12-04T01:03:00Z",
                        "analysis": null,
                        "context": null,
                        "context_unknown_reason": "missing_limit"
                    }
                ],
                "cost": {
                    "status": "known_partial",
                    "known": [{"role": "developer", "role_epoch": 1, "agent": "claude", "cost_usd": 1.25}],
                    "missing": [
                        {"role": "commander", "role_epoch": 1, "agent": "codex", "reason": "no_usage"},
                        {"role": "qa", "role_epoch": 1, "agent": "pi", "reason": "no_cost_usd"}
                    ]
                }
            }
        }
    }));

    // Wide standard (180×24): requirement 2/3 (not AC 3/4), blocked=2 (not 3), git, candidate, elapsed, budget, H42.
    let wide = screen(&app, 180, 24).join("\n");
    assert!(
        wide.contains("2/3 accepted") && !wide.contains("3/4 accepted"),
        "{wide}"
    );
    assert!(
        wide.contains("blocked=2 open=2 reopened=1") && !wide.contains("blocked=3"),
        "{wide}"
    );
    assert!(
        wide.contains("git feature/s4")
            && wide.contains("candidate CAND-1")
            && wide.contains("H42"),
        "{wide}"
    );
    assert!(wide.contains("风险 iterations 6/7"), "{wide}");

    // Narrow standard (80×24): mandatory fields stay intact; omitted fields move to Status page.
    let narrow = screen(&app, 80, 24).join("\n");
    assert!(
        narrow.contains("2/3 accepted") && narrow.contains("blocked=2 open=2 reopened=1"),
        "{narrow}"
    );
    let facts = app.status_facts().join("\n");
    assert!(
        facts.contains("phase implement") && facts.contains("task T-1"),
        "{facts}"
    );
    assert!(facts.contains("requirements 2/3 accepted"), "{facts}");
    assert!(
        facts.contains("blocked 2") && facts.contains("open 2") && facts.contains("reopened 1"),
        "{facts}"
    );
    assert!(facts.contains("run_blocked NEED_DECISION"), "{facts}");
    assert!(
        facts.contains("费用 已知部分") && facts.contains("$1.25") && !facts.contains("总计"),
        "{facts}"
    );
    let diag = app.diagnosis();
    assert!(
        diag.is_ascii()
            && diag.contains("phase=implement")
            && diag.contains("task=T-1")
            && diag.contains("requirements=2/3")
            && diag.contains("blocked=2")
            && diag.contains("open=2")
            && diag.contains("reopened=1"),
        "{diag}"
    );

    // Switch to minimal via /statusline minimal -> persists atomically and preserves comment.
    for c in "/statusline minimal".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app.key(key(KeyCode::Enter));
    let min_screen = screen(&app, 180, 24).join("\n");
    assert!(
        min_screen.contains("2/3 accepted") && !min_screen.contains("git feature/s4"),
        "{min_screen}"
    );
    let saved = std::fs::read_to_string(dir.path().join(".hoh/config.toml")).expect("read config");
    assert!(
        saved.contains("# keep-unit-comment") && saved.contains("statusline = \"minimal\""),
        "{saved}"
    );

    // Invalid /statusline custom with unknown/duplicate field refused without overwriting config.
    for bad in ["/statusline custom bogus", "/statusline custom git git"] {
        for c in bad.chars() {
            app.key(key(KeyCode::Char(c)));
        }
        app.key(key(KeyCode::Enter));
    }
    let after_bad =
        std::fs::read_to_string(dir.path().join(".hoh/config.toml")).expect("read config");
    assert_eq!(
        after_bad, saved,
        "invalid statusline must keep previous valid config"
    );

    // Custom Focus-only fields (agent/model/context): absent without Focus, shown in Focus on qa.
    for c in "/statusline custom agent model context".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    app.key(key(KeyCode::Enter));
    let ws = screen(&app, 180, 24).join("\n");
    assert!(
        !ws.contains("model resolved-Y") && !ws.contains("agent qa/pi"),
        "{ws}"
    );

    // Focus qa: shows resolved-Y (never requested-X) and explicit unknown with reason.
    s5_open_row(&mut app, s5_row_of(super::actions::Action::Team));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let qa_screen = screen(&app, 180, 24).join("\n");
    assert!(
        qa_screen.contains("model resolved-Y") && !qa_screen.contains("requested-X"),
        "{qa_screen}"
    );
    assert!(
        qa_screen.contains("未知（qa/pi，缺上下文上限）")
            && qa_screen.contains("未知（qa/pi，底座未提供费用）"),
        "{qa_screen}"
    );
    assert!(
        !qa_screen.contains("$0") && !qa_screen.contains("0%"),
        "{qa_screen}"
    );
}

/// T08S1-R-114 (ADR-041 decision 79): `hoh attach` and the run picker read the configuration with the client's own
/// registry before the terminal changes; an invalid file ends them with the configuration exit (78), never a
/// fallback to the default mouse setting.
#[test]
fn s1_114_attach_and_pick_exit_with_the_config_code_on_an_invalid_file() {
    let dir = tempfile::Builder::new()
        .prefix("m4t08s1-attach-config-")
        .tempdir()
        .unwrap();
    std::fs::create_dir(dir.path().join(".hoh")).unwrap();
    let file = dir.path().join(hoh_core::config::FILE);
    std::fs::write(&file, "config_version = \"1.0\"\n[ui]\nmouse = false\n").unwrap();
    let mut app = App::open(dir.path());
    assert_eq!(super::terminal_mouse(&mut app), Ok(false));
    std::fs::write(
        &file,
        "config_version = \"1.0\"\n[ui]\nmouse = false\nkeybindings = [{action='palette.open',scope='global',key='F99'}]\n",
    )
    .unwrap();
    assert_eq!(super::terminal_mouse(&mut app), Err(78));
}

/// FLAKE-26: within a single `App::draw` with `Layer::Status` open, `render_statusline_rows`,
/// `draw_status_page`, and `draw_status_overflow` all use the same captured draw instant even when
/// successive wall-clock reads would straddle an integer second boundary.
#[test]
fn flake26_single_draw_uses_one_instant_for_statusline_and_status_page() {
    const STARTED: &str = "2026-12-07T00:00:00Z";
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::new("flake26".to_owned(), History::load(dir.path()));
    app.attach("run-flake26", "RUNNING");
    app.projection(&serde_json::json!({
        "state": "RUNNING",
        "revision": 2,
        "watermark": 46,
        "projection": {
            "mode": "BUILD",
            "blocked_reason": null,
            "active_roles": ["developer"],
            "team": [
                {"role": "commander", "agent": "codex", "model": null, "role_epoch": 1, "session_id": "s-cmd"},
                {"role": "developer", "agent": "claude", "model": null, "role_epoch": 1, "session_id": "s-dev"}
            ],
            "ui": {
                "baseline": {"commit": null, "source": null},
                "run_baseline": {"head": "abcdef1234567890", "baseline_complete": true, "dirty": []},
                "task": {"task_id": "T-1", "phase": "implement"},
                "index_status": {"state": "ready", "generation": 1, "indexed_through": 46}
            },
            "progress": {
                "spec_id": "spec-1",
                "spec_revision": 1,
                "candidate_id": null,
                "requirements_total": 1,
                "requirements_accepted": 0,
                "requirements_degraded": 0,
                "issues_open": 0,
                "issues_reopened": 0,
                "scope_added": 0,
                "scope_removed": 0
            },
            "status": {
                "blocked_tasks": 0,
                "started_at": STARTED,
                "git_branch": "master",
                "budget": {
                    "deadline_at": null,
                    "caps": [{"kind": "iterations", "limit": 100.0, "used": 0.0, "reserved": 0.0, "price_known": true}],
                    "risks": []
                }
            }
        }
    }));
    s5_open_row(&mut app, s5_row_of(super::actions::Action::Status));
    let started = hoh_core::time::parse_rfc3339(STARTED).expect("started");
    let _clock = super::statusline::test_clock::install([
        started + std::time::Duration::from_millis(12_999),
        started + std::time::Duration::from_millis(13_001),
        started + std::time::Duration::from_millis(14_001),
    ]);
    let shown = screen(&app, 120, 32).join("\n");
    let elapsed_lines: Vec<&str> = shown
        .lines()
        .filter(|line| line.contains("elapsed "))
        .collect();
    assert_eq!(
        elapsed_lines.len(),
        2,
        "expected elapsed in both status page and factual statusline:\n{shown}"
    );
    assert!(
        elapsed_lines
            .iter()
            .all(|line| line.contains("elapsed 12s")),
        "statusline and status page read different seconds in one draw: {elapsed_lines:?}\n{shown}"
    );
}

/// T06S5-R-001: the Timeline is read-only. Tab (focus.next) or a paste there keeps the Timeline's
/// keyboard: text typed and Enter afterwards reach no editor and queue no command.
#[test]
fn t06s5_fix1_tab_or_paste_in_timeline_never_reaches_the_editor_or_posts() {
    for step in ["tab", "paste"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = s5_attached(dir.path(), serde_json::Value::Null);
        app.take_requests();
        s5_open_row(&mut app, s5_row_of(super::actions::Action::Timeline));
        assert!(app.timeline_active(), "the palette row opens the Timeline");
        match step {
            "tab" => {
                app.key(key(KeyCode::Tab));
            }
            _ => app.paste("pasted"),
        }
        for c in "hi".chars() {
            app.key(key(KeyCode::Char(c)));
        }
        app.key(key(KeyCode::Enter));
        assert_eq!(
            (app.take_requests(), app.editor_text().to_owned()),
            (Vec::new(), String::new()),
            "after {step} in the read-only Timeline, typing and Enter must reach no editor and send no command"
        );
        assert!(app.timeline_active(), "{step} keeps the Timeline view");
    }
}
