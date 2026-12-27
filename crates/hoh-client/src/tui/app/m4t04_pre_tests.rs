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
/// `came_back` at watermark `h`; the host's exact read of the bookmark's event answers `exact`: its items with 200,
/// that error status, or `None`: nothing is asked, the window that came back knows the block (DC-T04-PRE R1: the old
/// version is not read). Runs until the block or its loss is known.
fn renewed(
    before: Vec<Value>,
    chosen: &str,
    prepare: impl FnOnce(&mut App),
    came_back: Vec<Value>,
    h: i64,
    exact: Option<Result<Vec<Value>, u16>>,
) -> R<(Met, App)> {
    renewed_while(before, chosen, prepare, came_back, h, exact, |_| ())
}

/// [`renewed`], and `meanwhile` comes between the anchor read's request and its answer.
fn renewed_while(
    before: Vec<Value>,
    chosen: &str,
    prepare: impl FnOnce(&mut App),
    came_back: Vec<Value>,
    h: i64,
    exact: Option<Result<Vec<Value>, u16>>,
    meanwhile: impl FnOnce(&mut App),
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
    let _ = screen(&app, 120, 30);
    pages::poll(&mut app, &peer.conn);
    if let Some(exact) = exact {
        let (mut socket, path) = peer.accept()?;
        assert!(
            path.starts_with("/v1/runs/R/events?") && path.contains("limit=1"),
            "the bookmark's event is not read back exactly: {path}"
        );
        meanwhile(&mut app);
        // The page of one exact event is pinned at that event.
        let seq = path.split("watermark=").nth(1).ok_or("no watermark")?;
        let seq: i64 = seq.split('&').next().ok_or("no watermark")?.parse()?;
        match exact {
            Ok(items) => reply(
                &mut socket,
                200,
                json!({"items":items,"watermark":seq,"next_cursor":null}),
            )?,
            Err(status) => reply(
                &mut socket,
                status,
                json!({"code":"ARTIFACT_NOT_FOUND","message":"event 10 is gone","retryable":false}),
            )?,
        }
        let start = Instant::now();
        while !pages::poll(&mut app, &peer.conn) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the anchor read was not taken in (harness)"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    } else {
        // A read in its own thread connects within this time.
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            matches!(peer.listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "the old version of a block that is known by a newer one is read"
        );
    }
    let told = |app: &App| -> Vec<String> {
        // `提示：` is the word of a clamped offset and of a lost block inside one attachment.
        let words = ["锚点", "暂不可用", "提示："];
        let notices = app.notices().into_iter();
        notices
            .filter(|line| words.iter().any(|word| line.contains(word)))
            .collect()
    };
    // The event loop's own step after the reads.
    app.poll_blocks();
    let met = Met {
        selected: app.blocks.anchored(),
        expanded: app.blocks.is_expanded(chosen),
        offset: app.blocks.anchor().map_or(0, |a| a.grapheme_offset),
        told: told(&app),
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
    let mut red = Vec::new();

    let m = renewed(
        vec![block_event(10, "b10", old)],
        "b10",
        |app| app.blocks.select("b10"),
        came_back.clone(),
        51,
        None,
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
        None,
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
        None,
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
        None,
    )?
    .0;
    let last = new.chars().count() - 1;
    if m.selected.as_deref() != Some("b10") || m.offset != last || m.told.is_empty() {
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
        Some(Err(404)),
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
        Some(Err(404)),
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
        Some(Ok(vec![block_event(10, "b10", "old body")])),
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
    // Folded, or expanded at this offset, as in the table below.
    for at in [None, Some(0), Some(3), Some(10)] {
        let (_dir, mut app) = app()?;
        let peer = Peer::new()?;
        app.install_window(window(10, vec![block_event(10, "b10", "an old body")]));
        app.blocks.select("b10");
        if let Some(at) = at {
            app.blocks.open();
            for _ in 0..at {
                assert_eq!(app.key(ctrl('n')), None);
            }
        }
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
    }
    Ok(())
}

/// AC-012-04 over a renewed connection, as one table: what became of the selected block x how it was selected. The same
/// `block_id` at the same place wherever the block still is, its neighbour where it is not, nothing in another Run.
#[test]
fn m4t04_pre_flke_r101_every_case_of_a_selected_block_after_the_renew() -> R {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Became {
        /// The window that came back has its newer version.
        Newer,
        /// Its newer version comes while the old one is read.
        NewerMeanwhile,
        /// As that, and the host does not have the old one any more.
        NewerMeanwhileOldGone,
        /// The host answers 404.
        Gone,
        /// The host answers with no event at that seq.
        NoEvent,
        /// The host answers with an event of another block.
        AnotherBlock,
        /// Outside the window, on the host as it was.
        Outside,
    }
    use Became::*;
    let old = "0123456789 old e\u{301}界 body";
    let new = "新e\u{301} body";
    let last = |text| crate::block_action::last_grapheme_offset(text);
    let mut red = Vec::new();
    for became in [
        Newer,
        NewerMeanwhile,
        NewerMeanwhileOldGone,
        Gone,
        NoEvent,
        AnotherBlock,
        Outside,
    ] {
        // Folded, or expanded at this offset.
        for at in [None, Some(0), Some(3), Some(last(old))] {
            let mut came_back = vec![
                block_event(7, "b7", "seven"),
                block_event(12, "b12", "twelve"),
            ];
            if became == Newer {
                came_back.push(block_event(51, "b10", new));
            }
            let exact = match became {
                Newer => None,
                NewerMeanwhileOldGone | Gone => Some(Err(404)),
                NewerMeanwhile | Outside => Some(Ok(vec![block_event(10, "b10", old)])),
                NoEvent => Some(Ok(vec![])),
                AnotherBlock => Some(Ok(vec![block_event(10, "other", "not that block")])),
            };
            let (m, app) = renewed_while(
                vec![block_event(7, "b7", "seven"), block_event(10, "b10", old)],
                "b10",
                |app| {
                    app.blocks.select("b10");
                    if let Some(at) = at {
                        app.blocks.open();
                        for _ in 0..at {
                            assert_eq!(app.key(ctrl('n')), None);
                        }
                        assert_eq!(app.blocks.anchor().map(|a| a.grapheme_offset), Some(at));
                    }
                },
                came_back,
                50,
                exact,
                |app| {
                    if matches!(became, NewerMeanwhile | NewerMeanwhileOldGone) {
                        app.event(&block_event(51, "b10", new));
                    }
                },
            )?;
            let offset = at.unwrap_or(0);
            let (block, expanded, offset, words) = match became {
                Newer | NewerMeanwhile | NewerMeanwhileOldGone if offset > last(new) => {
                    ("b10", true, last(new), &["已钳到最后字素"][..])
                }
                Newer | NewerMeanwhile | NewerMeanwhileOldGone | Outside => {
                    ("b10", at.is_some(), offset, &[][..])
                }
                Gone | NoEvent => ("b7", false, 0, &["暂不可用", "b10 已不可恢复"][..]),
                AnotherBlock => (
                    "b7",
                    false,
                    0,
                    &["锚点 b10 #10 暂不可用", "b10 已不可恢复"][..],
                ),
            };
            let said = |word: &&str| m.told.iter().any(|line| line.contains(*word));
            let shown = screen(&app, 120, 30).join("\n");
            let newer = matches!(became, Newer | NewerMeanwhile | NewerMeanwhileOldGone);
            if m.selected.as_deref() != Some(block)
                || app.blocks.is_expanded(block) != expanded
                || m.offset != offset
                || m.told.len() != words.len()
                || !words.iter().all(said)
                || newer && shown.contains("old")
            {
                red.push(m.met(&format!("{became:?}, {at:?}")));
            }
        }
    }
    assert!(
        red.is_empty(),
        "FLKE-R-101 (AC-012-04):\n{}",
        red.join("\n")
    );
    Ok(())
}

/// The Focus's slice names the block `id` at `seq`; no row of the window does.
fn known_to_the_focus(app: &mut App, id: &str, seq: i64) {
    let block = json!({"block_id":id,"seq":seq,"run_id":"R","kind":"public.message","iteration_id":null,
        "role":null,"attempt_id":null,"session_id":null,"spec_id":null,"candidate_id":null,"role_epoch":null,
        "summary":"part","refs":[{"type":"artifact","id":"a","sha256":"0"}]});
    let block = serde_json::from_value(block).expect("a descriptor");
    app.blocks.observe_descriptor(&block);
    assert_eq!(app.blocks.version(id), u64::try_from(seq).ok());
}

/// The neighbour of a block that cannot be brought back is one of the same Run that is in the window: not a nearer one
/// of another Run, nor a nearer one only the Focus knows. It is folded, nothing is read for it, and it is in view.
#[test]
fn m4t04_pre_flke_r101_the_neighbour_is_of_the_same_run_in_the_window_folded_and_in_view() -> R {
    let mut other_run = block_event(9, "s9", "of another Run");
    other_run["run_id"] = json!("S");
    let mut came_back = vec![block_event(7, "b7", "seven"), other_run];
    came_back.extend((12..=70).map(|seq| block_event(seq, &format!("b{seq}"), "later")));
    let (m, mut app) = renewed_while(
        vec![block_event(10, "b10", "ten")],
        "b10",
        |app| {
            app.blocks.select("b10");
            app.blocks.open();
        },
        came_back,
        70,
        Some(Err(404)),
        |app| {
            known_to_the_focus(app, "f8", 8);
            assert!(app.blocks.knows("f8") && app.blocks.knows("s9"));
            let rows = screen(app, 120, 30).join("\n");
            assert!(!rows.contains("seven"), "the scene: b7 is above the pane");
        },
    )?;
    assert_eq!(m.selected.as_deref(), Some("b7"), "{}", m.met("b7"));
    assert!(!app.blocks.is_expanded("b7") && !app.blocks.reading("b7"));
    assert!(app.take_block_jobs().is_empty(), "nothing is read for it");
    let rows = screen(&app, 120, 30).join("\n");
    assert!(rows.contains("seven") && rows.contains("已选 b7"), "{rows}");
    Ok(())
}

/// The newer version may be known without a row of the window (a Focus slice names it): the old text is not drawn for it.
#[test]
fn m4t04_pre_flke_r101_no_row_shows_the_old_text_of_a_block_known_by_a_newer_version() -> R {
    let (m, app) = renewed_while(
        vec![block_event(10, "b10", "old text")],
        "b10",
        |app| app.blocks.select("b10"),
        vec![block_event(50, "b50", "another block")],
        50,
        Some(Ok(vec![block_event(10, "b10", "old text")])),
        |app| known_to_the_focus(app, "b10", 51),
    )?;
    assert_eq!(m.selected.as_deref(), Some("b10"), "{}", m.met("newer"));
    assert!(m.told.is_empty(), "{}", m.met("newer"));
    let rows = screen(&app, 120, 30).join("\n");
    assert!(!rows.contains("old text"), "{rows}");
    Ok(())
}

/// Without a block of the Run in the window nothing is selected, and that is said. A read that only failed loses no
/// block: it is said, and nothing takes its place.
#[test]
fn m4t04_pre_flke_r101_nothing_takes_the_place_without_a_block_or_without_an_answer() -> R {
    let select = |app: &mut App| app.blocks.select("b10");
    let before = || vec![block_event(10, "b10", "ten")];
    let plain = json!({"seq":12,"run_id":"R","project_id":"P","kind":"attempt.moved","event_id":"E12",
        "payload":{"attempt_id":"A","to":"RUNNING"}});
    let gone = Some(Err(404));
    let (m, _) = renewed(before(), "b10", select, vec![plain], 12, gone)?;
    assert!(m.selected.is_none(), "{}", m.met("no block"));
    assert!(m.told.iter().any(|line| line.contains("暂不可用")));
    let other = vec![block_event(7, "b7", "seven")];
    let (m, _) = renewed(before(), "b10", select, other, 12, Some(Err(503)))?;
    assert!(m.selected.is_none(), "{}", m.met("503"));
    assert_eq!(m.told.len(), 1, "{}", m.met("503"));
    assert!(m.told[0].contains("暂不可用"), "{}", m.met("503"));
    Ok(())
}

/// What the person selected while the anchor was read stands, whatever became of the anchor.
#[test]
fn m4t04_pre_flke_r101_a_selection_made_meanwhile_stands() -> R {
    let old = || Some(Ok(vec![block_event(10, "b10", "old")]));
    for (exact, newer) in [
        (old(), false),
        (old(), true),
        (Some(Err(404)), false),
        (Some(Err(404)), true),
    ] {
        let (m, _) = renewed_while(
            vec![block_event(7, "b7", "seven"), block_event(10, "b10", "old")],
            "b10",
            |app| app.blocks.select("b10"),
            vec![
                block_event(7, "b7", "seven"),
                block_event(12, "b12", "twelve"),
            ],
            12,
            exact,
            |app| {
                if newer {
                    app.event(&block_event(51, "b10", "new"));
                }
                app.blocks.select("b12");
            },
        )?;
        assert_eq!(m.selected.as_deref(), Some("b12"), "{}", m.met("meanwhile"));
    }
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
    // The host's window: before one is installed there is no place to read, and everything follows the end.
    let first = (1..=40).map(|seq| block_event(seq, &format!("b{seq}"), &format!("row {seq}")));
    app.install_window(window(40, first.collect()));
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

/// A reader of a window of 100 events, `pages` pages above its end, the drawn block `chosen` selected: the rows they
/// read, before [`KeyCode::Char`]`('f')` is pressed.
fn reader(pages: usize, chosen: &str) -> R<(tempfile::TempDir, App, Vec<String>)> {
    let (dir, mut app) = app()?;
    app.set_transcript_capacity(100);
    let events = (101..=200).map(|seq| block_event(seq, &format!("b{seq}"), &format!("row {seq}")));
    let mut held = window(200, events.collect());
    held.older = true;
    app.install_window(held);
    let _ = screen(&app, 120, 30);
    for _ in 0..pages {
        assert_eq!(app.key(key(KeyCode::PageUp)), None);
        let _ = screen(&app, 120, 30);
    }
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    app.blocks.select(chosen);
    let read = body_rows(&screen(&app, 120, 30));
    let row = chosen.replace('b', "row ");
    assert!(
        read.iter().any(|line| line.ends_with(&row)),
        "the scene: {chosen} is on the screen: {read:?}"
    );
    assert_eq!(app.body_scroll > 0, pages > 0, "the scene");
    Ok((dir, app, read))
}

fn arrive(app: &mut App, from: i64, to: i64) {
    for seq in from..=to {
        app.event(&block_event(seq, &format!("b{seq}"), &format!("row {seq}")));
    }
}

/// Beside the place the farthest leave first, and a live event that finds no room is kept out: the bound stays, no
/// live event lays the pane out, and what leaves above and comes below does not move the rows that were read.
#[test]
fn m4t04_pre_flk118_obs_what_is_far_from_the_place_makes_room_while_the_block_covers_it() -> R {
    let (_dir, mut app, read) = reader(1, "b160")?;
    let place = app.reading_bounds();
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    let _ = screen(&app, 120, 30);
    assert_eq!(app.reading_bounds(), place, "the place under the block");
    app.paint_cost.set([0; 6]);
    arrive(&mut app, 201, 290);
    assert_eq!(app.paint_cost.get()[0], 0, "a layout for a live event");
    assert_eq!(app.reading_bounds(), place, "the place under the block");
    let (first, last) = place.ok_or("a place")?;
    assert!((first..=last).all(|seq| app.transcript.has(seq)));
    assert!(!app.transcript.has(101), "the farthest left");
    assert!(app.transcript.has(201), "its place was taken");
    assert!(!app.transcript.has(290), "no room beside the place");
    assert!(app.transcript_high_water().0 <= 100, "the bound");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(body_rows(&screen(&app, 120, 30)), read);
    // Seen again, the pane is the reader's: the place is not brought back at the next step.
    assert_eq!(app.key(key(KeyCode::PageUp)), None);
    let above = body_rows(&screen(&app, 120, 30));
    assert_ne!(above, read);
    app.poll_blocks();
    assert_eq!(body_rows(&screen(&app, 120, 30)), above);
    // The next block covers what is read now.
    let place = app.reading_bounds();
    let chosen = format!("b{}", place.ok_or("a place")?.0 + 3);
    app.blocks.select(&chosen);
    let above = body_rows(&screen(&app, 120, 30));
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    assert_eq!(app.reading_bounds(), place);
    arrive(&mut app, 291, 330);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(body_rows(&screen(&app, 120, 30)), above);
    Ok(())
}

/// A reader at the end of the pane follows it, and so does one whose step under the block went there.
#[test]
fn m4t04_pre_flk118_obs_a_reader_at_the_end_follows_it_under_a_block() -> R {
    let follows = |app: &mut App| {
        arrive(app, 201, 290);
        assert!(app.transcript.has(290) && !app.transcript.has(190));
        assert_eq!(app.key(key(KeyCode::Esc)), None);
        let rows = body_rows(&screen(app, 120, 30));
        assert!(rows.iter().any(|row| row.ends_with("row 290")), "{rows:?}");
    };
    let (_dir, mut app, _) = reader(0, "b190")?;
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    follows(&mut app);
    // What a 202 does.
    let (_dir, mut app, _) = reader(1, "b160")?;
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    app.go_to_end();
    follows(&mut app);
    Ok(())
}

/// The wheel beside the block's rows scrolls nothing the reader sees: the place under the block stays.
#[test]
fn m4t04_pre_flk118_obs_the_wheel_beside_a_fullscreen_block_does_not_lose_the_place() -> R {
    for kind in [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
        let (_dir, mut app, read) = reader(1, "b160")?;
        assert_eq!(app.key(key(KeyCode::Char('f'))), None);
        let _ = screen(&app, 120, 30);
        app.mouse_top(
            MouseEvent {
                kind,
                column: 299,
                row: 3,
                modifiers: KeyModifiers::NONE,
            },
            Instant::now(),
        );
        arrive(&mut app, 201, 290);
        assert_eq!(app.key(key(KeyCode::Esc)), None);
        assert_eq!(body_rows(&screen(&app, 120, 30)), read, "{kind:?}");
    }
    Ok(())
}

/// A page the reader asked for that arrives under the block makes its room far from the place too.
#[test]
fn m4t04_pre_flk118_obs_a_page_that_arrives_under_a_block_leaves_the_place() -> R {
    let (_dir, mut app, read) = reader(3, "b110")?;
    let query = app.history_query().ok_or("the scene: an older page")?;
    assert!(query.older);
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    let first = 101 - i64::try_from(query.limit)?;
    let items = (first..=100).rev();
    let items = items.map(|seq| block_event(seq, &format!("b{seq}"), &format!("row {seq}")));
    let items: Vec<_> = items.collect();
    app.install_history(json!({"items":items,"next_cursor":"more"}), &query);
    assert!(app.transcript.has(100), "the page came in");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(body_rows(&screen(&app, 120, 30)), read);
    Ok(())
}

#[derive(Debug)]
struct Collected;

impl blocks::SegmentFetch for Collected {
    fn range(
        &self,
        _: &crate::artifact::BodySegment,
        _: u64,
        _: u64,
    ) -> Result<Vec<u8>, crate::block_cache::ReaderError> {
        Err(crate::block_cache::ReaderError {
            kind: crate::block_cache::ReaderErrorKind::NotFound,
            detail: "HTTP 404 ARTIFACT_NOT_FOUND (collected)".into(),
        })
    }
}

/// The block that covers the pane is lost (its object was collected): no key uncovers the pane, and the place is back.
#[test]
fn m4t04_pre_flk118_obs_the_place_is_back_when_the_covering_block_is_lost() -> R {
    let (_dir, mut app, _) = reader(0, "b190")?;
    app.set_block_fetch(std::sync::Arc::new(Collected));
    let mut object = block_event(201, "b201", "");
    object["payload"] = json!({"block_id":"b201","speaker":"system","refs":[{"artifact_id":"a","sha256":"0",
        "bytes":9,"mime":"text/plain","text_kind":"text"}]});
    app.event(&object);
    arrive(&mut app, 202, 240);
    let _ = screen(&app, 120, 30);
    assert_eq!(app.key(key(KeyCode::PageUp)), None);
    app.blocks.select("b201");
    let read = body_rows(&screen(&app, 120, 30));
    let place = app.reading_bounds().ok_or("a place")?;
    assert!((place.0..=place.1).contains(&201), "the scene: {place:?}");
    assert_eq!(app.key(key(KeyCode::Char('f'))), None);
    let _ = screen(&app, 120, 30);
    arrive(&mut app, 241, 330);
    let start = Instant::now();
    while app.blocks.fullscreen().is_some() {
        app.poll_blocks();
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    let after = body_rows(&screen(&app, 120, 30));
    let kept = read.iter().filter(|row| after.contains(row)).count();
    // The word of the loss takes a row or two of the pane.
    assert!(kept + 2 >= read.len(), "read {read:?}\nafter {after:?}");
    Ok(())
}
