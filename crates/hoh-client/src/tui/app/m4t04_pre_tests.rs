//! M4-T04 pre-checks (delegated developer, 2026-12-27): does an open question of the client break an acceptance
//! criterion? Each red stays in the tree with its finding id; nothing here changes the product. Self-tests, not
//! acceptance.
//!
//! FLKE-R-101 (AC-012-04, REQ-012): a block is selected, the connection is renewed, and the window that came back
//! knows the block by a newer version (a later event of the same `block_id`). The AC: `block_id` and
//! `grapheme_offset` do not drift; an offset beyond the new body goes to the last grapheme and is told; a block
//! that cannot be brought back is told and the nearest earlier one by seq is selected (none: the nearest later one).

use super::*;
use crate::tui::t10tx_tests::{Peer, reply};
use crate::tui::{
    feed, pages,
    tests::{ctrl, key, screen},
};
use serde_json::json;
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn app() -> R<(tempfile::TempDir, App)> {
    let dir = tempfile::Builder::new().prefix("m4t04-pre-").tempdir()?;
    let mut app = App::new("test".into(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    Ok((dir, app))
}

fn block_event(seq: i64, block_id: &str, text: &str) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"P","kind":"public.message","event_id":format!("E{seq}"),
        "payload":{"text":text,"block_id":block_id,"speaker":"system"}})
}

fn window(h: i64, events: Vec<Value>) -> feed::Window {
    feed::Window {
        events,
        mode: None,
        bindings: Vec::new(),
        older: false,
        inputs: None,
        snapshot: json!({"run_id":"R","state":"RUNNING","watermark":h,"projection":{"mode":"AUTO","ui":{}}}),
    }
}

/// What the person meets after the renew: the selected block (its id), whether it is expanded, its grapheme offset,
/// and what was told about the anchor.
#[derive(Debug)]
struct Met {
    selected: Option<String>,
    expanded: bool,
    offset: usize,
    told: Vec<String>,
}

impl Met {
    fn met(&self, what: &str) -> String {
        format!(
            "{what}: selected {:?}, expanded {}, offset {}, told {:?}",
            self.selected, self.expanded, self.offset, self.told
        )
    }
}

/// The run's window holds `before`; `prepare` selects the block `chosen` in it; the connection is renewed
/// ([`App::reset_blocks`], what `connection.reconnect` and the bootstrap do); the window that came back holds
/// `came_back` at watermark `h`; the host's exact read of the bookmark's event answers `exact` (its items with 200,
/// or that error status). Runs until the anchor read is answered.
fn renewed(
    before: Vec<Value>,
    chosen: &str,
    prepare: impl FnOnce(&mut App),
    came_back: Vec<Value>,
    h: i64,
    exact: Result<Vec<Value>, u16>,
) -> R<(Met, App)> {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    app.install_window(window(10, before));
    prepare(&mut app);
    assert_eq!(
        app.blocks.anchored().as_deref(),
        Some(chosen),
        "the scene: selected before the renew"
    );
    app.reset_blocks();
    app.install_window(window(h, came_back));
    pages::poll(&mut app, &peer.conn);
    let (mut socket, path) = peer.accept()?;
    assert!(
        path.starts_with("/v1/runs/R/events?") && path.contains("limit=1"),
        "the bookmark's event is not read back exactly: {path}"
    );
    match exact {
        Ok(items) => reply(
            &mut socket,
            200,
            json!({"items":items,"watermark":10,"next_cursor":null}),
        )?,
        Err(status) => reply(
            &mut socket,
            status,
            json!({"code":"ARTIFACT_NOT_FOUND","message":"event 10 is gone","retryable":false}),
        )?,
    }
    let settled = |app: &App| {
        app.blocks.anchored().is_some()
            || app
                .notices()
                .iter()
                .any(|line| line.contains("锚点") || line.contains("暂不可用"))
    };
    let start = Instant::now();
    while !settled(&app) {
        pages::poll(&mut app, &peer.conn);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the anchor read was not taken in (harness)"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let met = Met {
        selected: app.blocks.anchored(),
        expanded: app.blocks.is_expanded(chosen),
        offset: app.blocks.anchor().map_or(0, |a| a.grapheme_offset),
        told: app
            .notices()
            .into_iter()
            .filter(|line| line.contains("锚点") || line.contains("暂不可用"))
            .collect(),
    };
    Ok((met, app))
}

/// The block is still there, by a newer version: the same `block_id` is selected again, folded or expanded as it
/// was; an offset inside the new body stays; one beyond it goes to the last grapheme and is told.
#[test]
fn m4t04_pre_flke_r101_a_selected_block_known_by_a_newer_version_is_selected_again_after_the_renew()
-> R {
    let old = "old body of forty characters, long enough";
    let new = "new body";
    let came_back = vec![
        block_event(50, "b50", "another block"),
        block_event(51, "b10", new),
    ];
    let exact = Ok(vec![block_event(10, "b10", old)]);
    let mut red = Vec::new();

    let m = renewed(
        vec![block_event(10, "b10", old)],
        "b10",
        |app| app.blocks.select("b10"),
        came_back.clone(),
        51,
        exact.clone(),
    )?
    .0;
    if m.selected.as_deref() != Some("b10") || m.expanded {
        red.push(m.met("folded"));
    }

    let m = renewed(
        vec![block_event(10, "b10", old)],
        "b10",
        |app| {
            app.blocks.select("b10");
            app.blocks.open();
        },
        came_back.clone(),
        51,
        exact.clone(),
    )?
    .0;
    if m.selected.as_deref() != Some("b10") || !m.expanded {
        red.push(m.met("expanded"));
    }

    let m = renewed(
        vec![block_event(10, "b10", old)],
        "b10",
        |app| {
            app.blocks.select("b10");
            app.blocks.open();
            for _ in 0..3 {
                assert_eq!(app.key(ctrl('n')), None);
            }
        },
        came_back.clone(),
        51,
        exact.clone(),
    )?
    .0;
    if m.selected.as_deref() != Some("b10") || m.offset != 3 {
        red.push(m.met("offset 3 inside the new body of 8"));
    }

    let m = renewed(
        vec![block_event(10, "b10", old)],
        "b10",
        |app| {
            app.blocks.select("b10");
            app.blocks.open();
            for _ in 0..20 {
                assert_eq!(app.key(ctrl('n')), None);
            }
        },
        came_back,
        51,
        exact,
    )?
    .0;
    if m.selected.as_deref() != Some("b10") || m.offset > new.chars().count() || m.told.is_empty() {
        red.push(m.met("offset 20 beyond the new body of 8"));
    }

    assert!(
        red.is_empty(),
        "FLKE-R-101 (AC-012-04): a block that is still there by a newer version is not selected again after the renew:\n{}",
        red.join("\n")
    );
    Ok(())
}

/// The block cannot be brought back (its event is not on the host any more): it is told, and the nearest earlier
/// block by seq is selected; with no earlier one, the nearest later one.
#[test]
fn m4t04_pre_flke_r101_a_block_that_cannot_be_brought_back_is_told_and_the_nearest_earlier_one_is_selected()
-> R {
    let mut red = Vec::new();

    // Selected: b10. Came back: b3, b7, b12. The AC names b7 (the nearest earlier by seq).
    let m = renewed(
        vec![
            block_event(3, "b3", "three"),
            block_event(7, "b7", "seven"),
            block_event(10, "b10", "ten"),
            block_event(12, "b12", "twelve"),
        ],
        "b10",
        |app| app.blocks.select("b10"),
        vec![
            block_event(3, "b3", "three"),
            block_event(7, "b7", "seven"),
            block_event(12, "b12", "twelve"),
        ],
        12,
        Err(404),
    )?
    .0;
    if m.told.is_empty() || m.selected.as_deref() != Some("b7") {
        red.push(m.met("the nearest earlier block is b7"));
    }

    // Selected: b3, the earliest. Came back: b7, b12. The AC names b7 (no earlier one: the nearest later).
    let m = renewed(
        vec![
            block_event(3, "b3", "three"),
            block_event(7, "b7", "seven"),
            block_event(12, "b12", "twelve"),
        ],
        "b3",
        |app| app.blocks.select("b3"),
        vec![
            block_event(7, "b7", "seven"),
            block_event(12, "b12", "twelve"),
        ],
        12,
        Err(404),
    )?
    .0;
    if m.told.is_empty() || m.selected.as_deref() != Some("b7") {
        red.push(m.met("no earlier block: the nearest later is b7"));
    }

    assert!(
        red.is_empty(),
        "FLKE-R-101 (AC-012-04): a block that cannot be brought back is not replaced by the nearest one by seq:\n{}",
        red.join("\n")
    );
    Ok(())
}

/// The block is outside the window that came back, and its event reads back as it was: the same block, expanded as
/// it was, is selected again and drawn (the case that works).
#[test]
fn m4t04_pre_flke_r101_a_block_outside_the_window_that_came_back_is_read_back_and_selected_again()
-> R {
    let (m, app) = renewed(
        vec![block_event(10, "b10", "old body")],
        "b10",
        |app| {
            app.blocks.select("b10");
            app.blocks.open();
        },
        vec![block_event(2011, "b2011", "new-tail")],
        2011,
        Ok(vec![block_event(10, "b10", "old body")]),
    )?;
    assert_eq!(
        (m.selected.as_deref(), m.expanded, m.told.is_empty()),
        (Some("b10"), true, true),
        "{}",
        m.met("outside the window")
    );
    assert!(
        crate::tui::tests::screen(&app, 120, 30)
            .join("\n")
            .contains("old body"),
        "{}",
        m.met("outside the window")
    );
    Ok(())
}

/// The bookmark belongs to the Run left behind: nothing of it is selected in the next Run, and nothing is asked of
/// the host for it (the AC: not jumping to an unrelated Run).
#[test]
fn m4t04_pre_flke_r101_a_bookmark_of_the_run_left_behind_selects_nothing_in_the_next_run() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    app.install_window(window(10, vec![block_event(10, "b10", "old body")]));
    app.blocks.select("b10");
    app.blocks.open();
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    app.reset_blocks();
    app.attach("S", "RUNNING");
    app.install_window(feed::Window {
        events: vec![json!({"seq":1,"run_id":"S","project_id":"P","kind":"public.message","event_id":"S1",
            "payload":{"text":"other run","block_id":"s1","speaker":"system"}})],
        mode: None,
        bindings: Vec::new(),
        older: false,
        inputs: None,
        snapshot: json!({"run_id":"S","state":"RUNNING","watermark":1,"projection":{"mode":"AUTO","ui":{}}}),
    });
    for _ in 0..5 {
        pages::poll(&mut app, &peer.conn);
    }
    assert!(
        app.blocks.anchored().is_none(),
        "nothing of R is selected in S: {:?}",
        app.block_view_ids()
    );
    assert!(
        !app.blocks.anchored().is_some_and(|id| id == "b10"),
        "R's block is not brought back into S"
    );
    assert!(
        app.notices().iter().all(|line| !line.contains("锚点")),
        "no word of a lost anchor of the Run left behind: {:?}",
        app.notices()
    );
    assert_eq!(app.attached_run_id(), Some("S"));
    Ok(())
}

// ---------------------------------------------------------------------------
// FLK118-OBS (REQ-010, REQ-012, REQ-015): a reader scrolled into history opens a block in fullscreen; more events
// arrive than the resident window holds; Esc. Is the place they were reading still there?
// ---------------------------------------------------------------------------

fn body_rows(rows: &[String]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.contains("row "))
        .map(|row| row.trim_end().to_owned())
        .collect()
}

#[test]
fn m4t04_pre_flk118_obs_a_reading_place_survives_the_events_that_arrive_while_a_block_is_fullscreen()
-> R {
    let (_dir, mut app) = app()?;
    app.set_transcript_capacity(40);
    let feed = |app: &mut App, from: i64, to: i64| {
        for seq in from..=to {
            app.event(&block_event(seq, &format!("b{seq}"), &format!("row {seq}")));
        }
    };
    feed(&mut app, 1, 40);
    let _ = screen(&app, 120, 30);
    for _ in 0..3 {
        assert_eq!(app.key(key(KeyCode::PageUp)), None);
    }
    let before = screen(&app, 120, 30);
    let place_before = app.reading_bounds();
    let read_before = body_rows(&before);
    assert!(
        read_before
            .iter()
            .any(|row| row.contains("row 2") || row.contains("row 3")),
        "the scene: scrolled into history, reading {:?}",
        read_before
    );
    assert!(app.body_scroll > 0, "the scene: not following the end");
    // The block under the list's selection, fullscreen.
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    assert_eq!(app.key(key(KeyCode::Down)), None);
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    app.poll_blocks();
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    assert!(
        app.blocks().fullscreen().is_some(),
        "the scene: a block is fullscreen (selected {:?}, layers {:?})",
        app.blocks().anchored(),
        app.blocks().layers()
    );
    // More events than the window holds (40) arrive while the block is open.
    feed(&mut app, 41, 90);
    assert!(app.blocks().fullscreen().is_some(), "still fullscreen");
    // Back.
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(app.blocks().fullscreen().is_none(), "back from fullscreen");
    let after = screen(&app, 120, 30);
    let place_after = app.reading_bounds();
    let read_after = body_rows(&after);
    let gone: Vec<String> = read_before
        .iter()
        .filter(|row| !read_after.contains(row))
        .cloned()
        .collect();
    assert!(
        gone.is_empty(),
        "FLK118-OBS (REQ-012: 全屏、返回保留滚动锚点): the place read before the fullscreen is gone after Esc ({} of {} rows read before are not on the screen)\n  place before {place_before:?}, after {place_after:?}; body_scroll {}; read before {read_before:?}; after {read_after:?}",
        gone.len(),
        read_before.len(),
        app.body_scroll
    );
    Ok(())
}
