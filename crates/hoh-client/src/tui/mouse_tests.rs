//! M4-T07 S3: what the Workspace does with a decoded mouse event (ruling 108; CR-028 section 4 "滚轮滚动"; REQ-012
//! "键盘与鼠标调用同一动作"). No TEST id: the four-path matrix of AC-015-02 is S3b.

use super::app::{App, Request};
use super::history::History;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use unicode_width::UnicodeWidthStr;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn mouse(kind: MouseEventKind) -> MouseEvent {
    MouseEvent {
        kind,
        column: 299,
        row: 3,
        modifiers: KeyModifiers::NONE,
    }
}

/// The screen as text, as `tests.rs`'s helper reads it: the placeholder cell after a wide character is skipped, so
/// Chinese titles read as written.
fn screen(app: &App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw(f)).expect("draw");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An attached Run with a body far taller than an 80x24 frame.
fn long_body(dir: &std::path::Path) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir)).with_global_root(None);
    app.attach("R", "RUNNING");
    for i in 0..60 {
        app.say(format!("message-{i:03}"));
    }
    let _ = screen(&app, 80, 24);
    app
}

const KINDS: [MouseEventKind; 9] = [
    MouseEventKind::Down(MouseButton::Left),
    MouseEventKind::Up(MouseButton::Left),
    MouseEventKind::Down(MouseButton::Right),
    MouseEventKind::Drag(MouseButton::Left),
    MouseEventKind::Moved,
    MouseEventKind::ScrollUp,
    MouseEventKind::ScrollDown,
    MouseEventKind::ScrollLeft,
    MouseEventKind::ScrollRight,
];

/// The wheel is the body's PageUp and PageDown: the same action, so the same frame, step by step.
#[test]
fn s3_the_wheel_scrolls_the_body_as_page_up_and_page_down_do() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut keys = long_body(dir.path());
    let mut wheel = long_body(dir.path());
    let tail = screen(&wheel, 80, 24);
    for (code, kind) in [
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
        (KeyCode::PageUp, MouseEventKind::ScrollUp),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
        (KeyCode::PageDown, MouseEventKind::ScrollDown),
    ] {
        assert_eq!(keys.key(key(code)), None);
        wheel.mouse(mouse(kind));
        assert_eq!(screen(&wheel, 80, 24), screen(&keys, 80, 24), "{kind:?}");
    }
    wheel.mouse(mouse(MouseEventKind::ScrollUp));
    assert_ne!(screen(&wheel, 80, 24), tail, "the wheel moved nothing");
    assert!(wheel.take_requests().is_empty());
}

/// In a role's Focus view (the setup of `test_dc_m4t02c_focus_paging_uses_the_painted_width`, where PageUp is
/// known to page), the wheel pages exactly as PageUp and PageDown do.
#[test]
fn s3_the_wheel_pages_the_focus_view_as_page_up_and_page_down_do() {
    let dir = tempfile::tempdir().expect("tempdir");
    let focused = || {
        let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
        app.attach("R", "RUNNING");
        app.projection(&serde_json::json!({
            "state": "RUNNING",
            "projection": {
                "mode": "AUTO",
                "team": [{"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "S"}]
            }
        }));
        let _ = screen(&app, 120, 24);
        for k in [
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            key(KeyCode::Down),
            key(KeyCode::Enter),
            key(KeyCode::Enter),
        ] {
            assert_eq!(app.key(k), None);
        }
        for i in 0..20 {
            app.say(format!("message-{i:03} {}", "x".repeat(80)));
        }
        let _ = screen(&app, 120, 8);
        app
    };
    let (mut keys, mut wheel) = (focused(), focused());
    let tail = screen(&wheel, 120, 8);
    for _ in 0..30 {
        assert_eq!(keys.key(key(KeyCode::PageUp)), None);
        wheel.mouse(mouse(MouseEventKind::ScrollUp));
        assert_eq!(screen(&wheel, 120, 8), screen(&keys, 120, 8));
    }
    let top = screen(&wheel, 120, 8);
    assert!(
        top.contains("message-000"),
        "the wheel did not reach the first message:\n{top}"
    );
    assert_ne!(top, tail);
    assert_eq!(keys.key(key(KeyCode::PageDown)), None);
    wheel.mouse(mouse(MouseEventKind::ScrollDown));
    assert_eq!(screen(&wheel, 120, 8), screen(&keys, 120, 8));
    assert_ne!(screen(&wheel, 120, 8), top);
    assert!(wheel.take_requests().is_empty());
}

/// No mouse event edits the draft, closes a layer, changes the submit arming or asks anything of the host.
#[test]
fn s3_mouse_events_never_edit_close_a_layer_change_arming_or_send() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = long_body(dir.path());
    for c in "甲".chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
    // Armed: every kind, then Enter sends exactly once.
    for kind in KINDS {
        app.mouse(mouse(kind));
    }
    assert_eq!(app.editor_text(), "甲");
    assert!(app.take_requests().is_empty());
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    let sent = app.take_requests();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent, [Request::Input("甲".to_owned())]);
    // Disarmed by Esc: no mouse event re-arms it.
    for c in "乙".chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    for kind in KINDS {
        app.mouse(mouse(kind));
    }
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert!(app.take_requests().is_empty(), "a mouse event re-armed");
    assert_eq!(app.editor_text(), "乙");
    // A layer stays open under every kind.
    assert_eq!(
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
        None
    );
    assert!(screen(&app, 80, 24).contains("命令面板"));
    for kind in KINDS {
        app.mouse(mouse(kind));
        assert!(
            screen(&app, 80, 24).contains("命令面板"),
            "{kind:?} closed the palette"
        );
    }
    assert!(app.take_requests().is_empty());
    assert_eq!(app.editor_text(), "乙");
}
