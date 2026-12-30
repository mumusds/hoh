//! M4-T07 S3c: clicks on the read-only Timeline's list through real SGR reports written into the application PTY
//! (the direct path, where no wrapper can intercept them; `ui.mouse = true`, so the client enabled 1000/1002/1006
//! first). A click selects a row as Up/Down do, a double click (two press/release pairs in one write) opens that row's
//! detail as Enter does. Every state is reached by its screen marker. The hidden draft `甲` and its armed guard are
//! unchanged and nothing is sent: back in the Workspace, Enter sends the draft exactly once. Product client and host,
//! scripted Team, no live agent. A self-test of the slice, not AC-015-02's matrix (no test_015_02_* name): the
//! tui_pty binary runs it through direct_names.

use super::evidence::{self, assert, assert_eq};
use super::{COLS, Client, Fixture, ROWS, WAIT};
use crate::pty::{self, R};
use serde_json::json;

/// One left press and its release at the 0-based cell (`column`, `row`), as SGR 1006 reports them (1-based).
fn click_at(column: usize, row: usize) -> Vec<u8> {
    let (x, y) = (column + 1, row + 1);
    format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").into_bytes()
}

/// The Timeline list rows on screen, top to bottom: (screen row, seq, selected).
fn list_rows(screen: &str) -> Vec<(usize, i64, bool)> {
    screen
        .lines()
        .enumerate()
        .filter_map(|(y, line)| {
            let (selected, rest) = if let Some(rest) = line.strip_prefix("> #") {
                (true, rest)
            } else {
                (false, line.strip_prefix("  #")?)
            };
            let seq = rest.split_whitespace().next()?.parse().ok()?;
            Some((y, seq, selected))
        })
        .collect()
}

fn selected(screen: &str) -> Option<i64> {
    list_rows(screen)
        .into_iter()
        .find(|(_, _, chosen)| *chosen)
        .map(|(_, seq, _)| seq)
}

impl Client {
    /// The decoder's events after entry `from`, mouse events only.
    fn mice_since(&self, from: usize) -> R<Vec<serde_json::Value>> {
        Ok(self.decoded()?[from..]
            .iter()
            .filter(|v| v.get("mouse").is_some())
            .cloned()
            .collect())
    }

    fn screen_until(&self, what: &str, until: impl Fn(&str) -> bool) -> R<String> {
        pty::screen_until(&self.pty, ROWS, COLS, WAIT, |s| until(s))
            .map_err(|error| format!("{}: {what}: {error}", self.label).into())
    }
}

fn press(column: usize, row: usize) -> serde_json::Value {
    json!({"mouse":"Down(Left)","column":column,"row":row,"modifiers":0})
}

fn release(column: usize, row: usize) -> serde_json::Value {
    json!({"mouse":"Up(Left)","column":column,"row":row,"modifiers":0})
}

pub(crate) fn s3c_click_selects_a_timeline_row_and_a_double_click_opens_its_detail() -> R {
    let f = Fixture::with_ui("[ui]\nmouse = true\n")?;
    let mut c = f.open("s3c-click")?;
    c.mouse_enabled()?;
    c.send("甲".as_bytes())?;
    c.wait_draft("甲")?;
    // The Timeline from the palette's last row, as T06 S5 enters it.
    c.send(b"\x10")?;
    for _ in 0..30 {
        c.send(b"\x1b[B")?;
    }
    c.send(b"\r")?;
    // A load selects the newest loaded event, and that row is in the follow view.
    let list = c.screen_until("the Timeline lists three rows", |s| {
        s.contains("Timeline Project") && list_rows(s).len() >= 3
    })?;
    let (y, seq, _) = *list_rows(&list)
        .iter()
        .find(|(_, _, chosen)| !chosen)
        .ok_or("an unselected row")?;
    // One click: that row is selected, no detail.
    let at = c.decoded()?.len();
    c.send(&click_at(6, y))?;
    let clicked = c.screen_until(&format!("the click selects #{seq}"), |s| {
        selected(s) == Some(seq)
    })?;
    assert!(
        !clicked.contains("详情 #"),
        "a click opens no detail:\n{clicked}"
    );
    assert_eq!(c.mice_since(at)?, [press(6, y), release(6, y)]);
    // A double click on another row, both pairs in one write: its detail.
    let (y2, seq2, _) = *list_rows(&clicked)
        .iter()
        .find(|(_, other, _)| *other != seq)
        .ok_or("another row")?;
    let at = c.decoded()?.len();
    c.send(&[click_at(6, y2), click_at(6, y2)].concat())?;
    let opened = c.screen_until(&format!("the double click opens #{seq2}"), |s| {
        s.contains(&format!("详情 #{seq2} ")) && s.contains("详情 · Esc 返回列表")
    })?;
    assert!(
        list_rows(&opened).is_empty(),
        "the detail replaces the list:\n{opened}"
    );
    assert_eq!(
        c.mice_since(at)?,
        [press(6, y2), release(6, y2), press(6, y2), release(6, y2)]
    );
    // Nothing was sent, the Run and its Attempt are as they were, the hidden draft is the same.
    c.no_bound_commands()?;
    f.untouched()?;
    assert_eq!(c.draft()?, "甲");
    // Back to the Workspace by the palette's first row (no Esc: Esc would disarm, CR-028 section 4).
    c.send(b"\x10")?;
    c.send(b"\r")?;
    c.screen_until("the Workspace with the draft", |s| {
        !s.contains("Timeline Project") && s.contains("> 甲")
    })?;
    c.no_bound_commands()?;
    // The guard is still armed: Enter sends the draft exactly once.
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("甲", 1)?;
    c.wait_draft("")?;
    f.untouched_but_sent(1)?;
    c.close()
}
