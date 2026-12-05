//! M4-T07 S3 fix1 (T07S3-102): the wheel in each layer that hands PageUp/PageDown to a scroll (ruling 108; REQ-012
//! "键盘与鼠标调用同一动作"): Team, Focus, the slash menu, a question, a reject note and the settings page. Each
//! step of the wheel gives the frame that layer's own PageUp/PageDown gives, and closes no layer, changes no choice,
//! no draft and no arming. No TEST id: the four-path matrix of AC-015-02 is S3b.
use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::MouseButton;
use unicode_width::UnicodeWidthStr;

const W: u16 = 100;
const H: u16 = 24;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn wheel(kind: MouseEventKind) -> MouseEvent {
    MouseEvent {
        kind,
        column: 299,
        row: 3,
        modifiers: KeyModifiers::NONE,
    }
}

/// The frame as text; the placeholder cell after a wide character is skipped.
fn screen(app: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(W, H)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    let buffer = terminal.backend().buffer();
    (0..H)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < W {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
}

/// An attached Run with a body far taller than the frame, drawn once so the scroll has its page.
fn attached(dir: &std::path::Path, state: &str) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir)).with_global_root(None);
    app.attach("R", state);
    for i in 0..80 {
        app.say(format!("message-{i:03}"));
    }
    let _ = screen(&app);
    app
}

/// What a mouse event must leave as it was.
#[derive(Debug, PartialEq)]
struct Kept {
    stack: Vec<Layer>,
    choice: Option<(String, String)>,
    draft: String,
    armed: bool,
    reject_note: Option<String>,
}

fn kept(app: &App) -> Kept {
    Kept {
        stack: app.stack.clone(),
        choice: app.question_choice.clone(),
        draft: app.editor.text().to_owned(),
        armed: app.submit_guard.armed(),
        reject_note: app.reject_note.clone(),
    }
}

/// Wheel up, up, down, up, down on `wheel` and the matching PageUp/PageDown on `keys`, both opened by `open` on
/// `layer`: after each step the two frames and body offsets are equal and the wheel left the layer stack, the choice,
/// the draft, the arming and the reject note as they were; the first step moved something (the body under an overlay
/// that covers it, or the frame). Esc then closes the layer in both, and what is under it is equal too.
fn wheel_is_the_layers_paging(name: &str, layer: Layer, open: &dyn Fn(&std::path::Path) -> App) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut keys = open(dir.path());
    let mut wheels = open(dir.path());
    assert_eq!(wheels.stack.last(), Some(&layer), "{name}: setup");
    assert_eq!(screen(&wheels), screen(&keys), "{name}: setup");
    let before = kept(&wheels);
    let start = screen(&wheels);
    let start_scroll = wheels.body_scroll;
    for (i, (code, kind)) in [
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(keys.key(key(code)), None, "{name}");
        wheels.mouse(wheel(kind));
        assert_eq!(kept(&wheels), before, "{name}: {kind:?} #{i}");
        assert_eq!(
            wheels.body_scroll, keys.body_scroll,
            "{name}: {kind:?} #{i}"
        );
        let shown = screen(&wheels);
        assert_eq!(shown, screen(&keys), "{name}: {kind:?} #{i}");
        if i == 0 {
            assert!(
                shown != start || wheels.body_scroll != start_scroll,
                "{name}: the wheel moved nothing"
            );
        }
    }
    for app in [&mut keys, &mut wheels] {
        assert_eq!(app.key(key(KeyCode::Esc)), None, "{name}");
    }
    assert_eq!(screen(&wheels), screen(&keys), "{name}: after Esc");
    assert_eq!(wheels.body_scroll, keys.body_scroll, "{name}: after Esc");
    assert!(wheels.take_requests().is_empty(), "{name}");
    assert!(keys.take_requests().is_empty(), "{name}");
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_in_team() {
    wheel_is_the_layers_paging("Team", Layer::Team, &|dir| {
        let mut app = attached(dir, "RUNNING");
        app.apply_action(Action::Team);
        let _ = screen(&app);
        app
    });
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_in_focus() {
    wheel_is_the_layers_paging("Focus", Layer::Focus, &|dir| {
        let mut app = attached(dir, "RUNNING");
        app.apply_action(Action::Focus);
        let _ = screen(&app);
        app
    });
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_under_the_slash_menu() {
    wheel_is_the_layers_paging("Slash", Layer::Slash, &|dir| {
        let mut app = attached(dir, "RUNNING");
        typed(&mut app, "/");
        let _ = screen(&app);
        app
    });
}

fn question(app: &mut App, reason: &str) {
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{
        "question_id":"Q","reason":reason,"text":"批准草稿",
        "choices":[{"choice_id":"approve","label":"批准"},{"choice_id":"reject","label":"退回修改"}]}]}}));
    let _ = screen(app);
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_over_a_question_and_keeps_its_choice() {
    let open = |dir: &std::path::Path| {
        let mut app = attached(dir, "BLOCKED");
        question(&mut app, "plan");
        typed(&mut app, "甲");
        // A typed key syncs the question layer above the editor.
        let _ = screen(&app);
        app
    };
    wheel_is_the_layers_paging("Question", Layer::Question, &open);
    // A selected choice survives the wheel, which pages the body as PageUp does (PageUp itself drops the choice).
    let dir = tempfile::tempdir().expect("tempdir");
    let mut keys = open(dir.path());
    let mut wheels = open(dir.path());
    for app in [&mut keys, &mut wheels] {
        assert_eq!(app.key(key(KeyCode::Tab)), None);
        assert_eq!(app.key(key(KeyCode::Down)), None);
    }
    let before = kept(&wheels);
    assert_eq!(before.choice, Some(("Q".to_owned(), "reject".to_owned())));
    for (code, kind) in [
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
    ] {
        assert_eq!(keys.key(key(code)), None);
        wheels.mouse(wheel(kind));
        assert_eq!(kept(&wheels), before, "{kind:?}");
        assert_eq!(wheels.body_scroll, keys.body_scroll, "{kind:?}");
        let _ = (screen(&keys), screen(&wheels));
    }
    assert_ne!(wheels.body_scroll, 0, "the wheel moved nothing");
    // The kept choice is the one Enter answers.
    assert_eq!(wheels.key(key(KeyCode::Enter)), None);
    assert_eq!(
        wheels.take_requests(),
        [Request::Answer {
            question_id: "Q".to_owned(),
            choice: "reject".to_owned()
        }]
    );
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_in_a_reject_note() {
    wheel_is_the_layers_paging("RejectNote", Layer::RejectNote, &|dir| {
        let mut app = attached(dir, "BLOCKED");
        question(&mut app, "spec_approval");
        for k in [KeyCode::Tab, KeyCode::Down, KeyCode::Enter] {
            assert_eq!(app.key(key(k)), None);
        }
        typed(&mut app, "补充边界");
        let _ = screen(&app);
        app
    });
}

#[test]
fn s3_fix1_the_wheel_is_page_up_and_page_down_on_the_settings_page() {
    wheel_is_the_layers_paging("Settings", Layer::Settings, &|dir| {
        let path = dir.join(".hoh/prompts/developer.md");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("prompts dir");
        let long: String = (0..200).map(|i| format!("custom line {i:03}\n")).collect();
        std::fs::write(&path, long).expect("override");
        let mut app = App::open(dir).with_global_root(None);
        typed(&mut app, "/settings developer");
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        let _ = app.take_requests();
        // Scrolled down first, so the first wheel step up has somewhere to go.
        for _ in 0..3 {
            app.key(key(KeyCode::PageDown));
        }
        let _ = screen(&app);
        app
    });
}

/// Clicks, drags and moves do nothing in any of these layers either.
#[test]
fn s3_fix1_other_mouse_events_leave_every_scroll_layer_as_it_was() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = attached(dir.path(), "BLOCKED");
    question(&mut app, "plan");
    typed(&mut app, "/");
    let _ = screen(&app);
    let before = kept(&app);
    let shown = screen(&app);
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Moved,
        MouseEventKind::ScrollLeft,
        MouseEventKind::ScrollRight,
    ] {
        app.mouse(wheel(kind));
        assert_eq!(kept(&app), before, "{kind:?}");
        assert_eq!(screen(&app), shown, "{kind:?}");
    }
    assert!(app.take_requests().is_empty());
}
