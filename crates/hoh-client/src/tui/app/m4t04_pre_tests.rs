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
    tests::{key, screen},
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

/// The host is asked for one exact event of the Run: the socket to answer and the seq asked for.
fn asked(peer: &Peer) -> R<(std::os::unix::net::UnixStream, i64)> {
    let (socket, path) = peer.accept()?;
    assert!(
        path.starts_with("/v1/runs/R/events?") && path.contains("limit=1"),
        "the bookmark's event is not read back exactly: {path}"
    );
    // The page of one exact event is pinned at that event.
    let seq = path.split("watermark=").nth(1).ok_or("no watermark")?;
    let seq = seq.split('&').next().ok_or("no watermark")?.parse()?;
    Ok((socket, seq))
}

/// Nothing is asked of the host. A read in its own thread connects within this time.
fn asks_nothing(app: &mut App, peer: &Peer, wait: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(wait) {
        pages::poll(app, &peer.conn);
        assert!(
            matches!(peer.listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "an event is read that nothing asks for"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The host answers the read of the event at `seq`: its items with 200, or that error status.
fn answers(
    app: &mut App,
    peer: &Peer,
    (mut socket, seq): (std::os::unix::net::UnixStream, i64),
    exact: Result<Vec<Value>, u16>,
) -> R {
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
    taken_in(app, peer)
}

/// The loop's reads until one answer is taken in, then its own step after them.
fn taken_in(app: &mut App, peer: &Peer) -> R {
    let start = Instant::now();
    while !pages::poll(app, &peer.conn) {
        assert!(
            start.elapsed() < Duration::from_secs(14),
            "the anchor read was not taken in (harness)"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    app.poll_blocks();
    Ok(())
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
        let read = asked(&peer)?;
        meanwhile(&mut app);
        answers(&mut app, &peer, read, exact)?;
    } else {
        // A block that is known by a newer version: its old one is not read.
        asks_nothing(&mut app, &peer, 50);
    }
    let met = met(&mut app, chosen);
    Ok((met, app))
}

/// What the person meets now, of the block `chosen`.
fn met(app: &mut App, chosen: &str) -> Met {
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
    Met {
        selected: app.blocks.anchored(),
        expanded: app.blocks.is_expanded(chosen),
        offset: app.blocks.anchor().map_or(0, |a| a.grapheme_offset),
        told: told(app),
    }
}

/// `b10` opened, at the grapheme `offset` of its body. (`Ctrl+N` moves the Workspace's own anchor, not a block's.)
fn open_at(app: &mut App, offset: usize) {
    let anchor = crate::block_action::Anchor {
        block_id: "b10".into(),
        grapheme_offset: offset,
    };
    app.blocks.restore(&anchor, 0, true);
    assert!(app.blocks.is_expanded("b10"));
    assert_eq!(app.blocks.anchor(), Some(&anchor), "the scene: its offset");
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
            open_at(app, 3);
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
            open_at(app, 20);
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
        at.into_iter().for_each(|at| open_at(&mut app, at));
        assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
        app.reset_blocks();
        app.attach("S", "RUNNING");
        app.install_window(feed::Window {
        events: vec![json!({"seq":1,"run_id":"S","project_id":"P","kind":"public.message","event_id":"S1",
            "payload":{"text":"other run","block_id":"s1","speaker":"system"}})],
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
        /// Its newer version comes while the old one is read, and leaves before that answer.
        NewerLeft,
        /// The read has no answer; the next renewal's window has the newer version.
        NoAnswerThenRenewed,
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
        NewerLeft,
        NoAnswerThenRenewed,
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
                NewerMeanwhile | Outside | NewerLeft => Some(Ok(vec![block_event(10, "b10", old)])),
                NoAnswerThenRenewed => Some(Err(503)),
                NoEvent => Some(Ok(vec![])),
                AnotherBlock => Some(Ok(vec![block_event(10, "other", "not that block")])),
            };
            let again = came_back.clone();
            let (mut m, mut app) = renewed_while(
                vec![block_event(7, "b7", "seven"), block_event(10, "b10", old)],
                "b10",
                |app| {
                    app.set_transcript_capacity(40);
                    app.blocks.select("b10");
                    at.into_iter().for_each(|at| open_at(app, at));
                },
                came_back,
                50,
                exact,
                |app| {
                    if matches!(became, NewerMeanwhile | NewerMeanwhileOldGone) {
                        app.event(&block_event(51, "b10", new));
                    }
                    if became == NewerLeft {
                        app.event(&block_event(51, "b10", new));
                        arrive(app, 52, 100);
                    }
                },
            )?;
            if matches!(became, NewerLeft | NoAnswerThenRenewed) {
                let peer = Peer::new()?;
                app.pages = Default::default();
                app.reset_blocks();
                let events = if became == NewerLeft {
                    again
                } else {
                    vec![block_event(51, "b10", new)]
                };
                app.install_window(window(100, events));
                pages::poll(&mut app, &peer.conn);
                if became == NewerLeft {
                    let read = asked(&peer)?;
                    assert_eq!(read.1, 51);
                    let new = vec![block_event(51, "b10", new)];
                    answers(&mut app, &peer, read, Ok(new))?;
                }
                m = met(&mut app, "b10");
            }
            let offset = at.unwrap_or(0);
            let (block, expanded, offset, words) = match became {
                Newer
                | NewerMeanwhile
                | NewerMeanwhileOldGone
                | NewerLeft
                | NoAnswerThenRenewed
                    if offset > last(new) =>
                {
                    ("b10", true, last(new), &["已钳到最后字素"][..])
                }
                Newer
                | NewerMeanwhile
                | NewerMeanwhileOldGone
                | Outside
                | NewerLeft
                | NoAnswerThenRenewed => ("b10", at.is_some(), offset, &[][..]),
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
            let newer = !matches!(became, Gone | NoEvent | AnotherBlock | Outside);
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
    // The block under the list's selection, fullscreen.
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    assert_eq!(app.key(key(KeyCode::Down)), None);
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    app.poll_blocks();
    // What is read when the block covers the pane: the lines Enter opened are among it.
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
    // The selected block stays while the keys are in the list (ADR-041 decision 45): End leads to the end of the list.
    assert_eq!(app.key(key(KeyCode::End)), None);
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

// ---------------------------------------------------------------------------
// DC-T04-PRE Amendment 1 (Codex's review round 1, T04PRE-R-100..R-108).
// ---------------------------------------------------------------------------

/// `b10` opened at `at` in the window, the connection renewed, nothing of `b10` in the window that came back.
fn waiting(at: usize, came_back: Vec<Value>, h: i64) -> R<(tempfile::TempDir, App, Peer)> {
    waiting_in(at, window(h, came_back))
}

fn waiting_in(at: usize, came_back: feed::Window) -> R<(tempfile::TempDir, App, Peer)> {
    let (dir, mut app) = app()?;
    app.set_transcript_capacity(40);
    app.install_window(window(10, vec![block_event(10, "b10", "STALE body")]));
    open_at(&mut app, at);
    app.reset_blocks();
    app.install_window(came_back);
    let peer = Peer::new()?;
    pages::poll(&mut app, &peer.conn);
    Ok((dir, app, peer))
}

fn shown(app: &App) -> String {
    screen(app, 120, 30).join("\n")
}

/// Lines of 64 bytes that name their place in the body, and what was read of it.
#[derive(Debug, Default)]
struct Lines(std::sync::Mutex<Vec<u64>>);

impl blocks::SegmentFetch for Lines {
    fn range(
        &self,
        segment: &crate::artifact::BodySegment,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, crate::block_cache::ReaderError> {
        let (start, end) = (segment.first_offset + start, segment.first_offset + end);
        self.0.lock().expect("reads").push(start);
        let lines = (start / 64..=end / 64).flat_map(|n| format!("line {n:0>58}\n").into_bytes());
        let skip = usize::try_from(start % 64).expect("a line");
        let len = usize::try_from(end - start + 1).expect("a page");
        Ok(lines.skip(skip).take(len).collect())
    }
    fn immediate(&self) -> bool {
        true
    }
}

/// A part of `b10` in an object: `bytes` from the body's byte `first` on.
fn part(seq: i64, first: u64, bytes: u64) -> Value {
    let mut event = block_event(seq, "b10", "");
    event["kind"] = json!("public.tool_completed");
    event["payload"] = json!({"block_id":"b10","name":"bash","stream":"text","first_offset":first,
        "refs":[{"artifact_id":format!("a{seq}"),"sha256":"0","bytes":bytes,"mime":"text/plain",
            "text_kind":"text","kind":"public_segment","name":"public text"}]});
    event
}

fn lines_of(app: &App) -> Vec<String> {
    let rows = screen(app, 120, 30);
    let rows = rows.iter().filter(|row| row.contains("line 0"));
    rows.map(|row| row.trim().to_owned()).collect()
}

fn read_on(app: &mut App) {
    let start = Instant::now();
    app.poll_blocks();
    while app.blocks.reading("b10") {
        assert!(start.elapsed() < Duration::from_secs(20), "read (harness)");
        app.poll_blocks();
    }
    let _ = screen(app, 120, 30);
}

/// What `b10` of `size` bytes, read near its end, came back as ([`came_back`]): `inside`: the place is still in it.
/// `folded`: it was closed before the renew; `again`: the connection is renewed once more before its body came.
fn place_kept(
    (what, size, came_back, inside): &(&str, u64, Vec<Value>, bool),
    (folded, again): (bool, bool),
) -> Option<String> {
    // A body that the first of two renewals loads at once is no such case.
    if again && *what == "beyond, short" {
        return None;
    }
    let fetch = std::sync::Arc::new(Lines::default());
    let (_dir, mut app) = app().expect("an app");
    app.set_block_fetch(fetch.clone());
    app.install_window(window(10, vec![part(10, 0, *size)]));
    let _ = screen(&app, 120, 30);
    let ups = [KeyCode::PageUp; 6].into_iter().filter(|_| *inside);
    for code in [KeyCode::Tab, KeyCode::Down, KeyCode::Enter, KeyCode::End]
        .into_iter()
        .chain(ups)
    {
        app.key(key(code));
        read_on(&mut app);
    }
    let before = lines_of(&app);
    let place = app.blocks.anchor().cloned().expect("selected");
    let base = fetch.0.lock().expect("reads").last().copied();
    let base = base.expect("the scene: read");
    assert!(base > 0 && place.grapheme_offset > 0 && before.len() > 5);
    if folded {
        app.blocks.fold();
    }
    let peer = Peer::new().expect("a peer");
    fetch.0.lock().expect("reads").clear();
    for _ in 0..1 + usize::from(again) {
        app.reset_blocks();
        app.install_window(window(31, came_back.clone()));
        pages::poll(&mut app, &peer.conn);
    }
    if folded {
        assert!(
            !app.blocks.is_expanded("b10"),
            "{what}: opened by the renew"
        );
        app.blocks.open();
    }
    read_on(&mut app);
    let first = fetch.0.lock().expect("reads").first().copied();
    let after = lines_of(&app);
    let met = met(&mut app, "b10");
    let last = app.blocks.loaded_body("b10");
    let last = last.map(crate::block_action::last_grapheme_offset);
    let kept = if *inside {
        after == before && met.told.is_empty() && (*what == "whole now" || first == Some(base))
    } else {
        last == Some(met.offset) && met.told.len() == 1
    };
    let line = |rows: &[String]| rows.first().cloned();
    (!kept || met.selected.as_deref() != Some("b10") || !met.expanded).then(|| {
        format!(
            "{}; folded {folded}, again {again}, asked first {first:?} of {base}, last grapheme {last:?}, first line {:?} -> {:?}",
            met.met(what), line(&before), line(&after)
        )
    })
}

/// R-100: a body above the bound is read by windows, and the place in it is the window and the offset in it: after the
/// renew the same lines are on the screen, that window is the first one asked for, and a place beyond the new body goes
/// to its last grapheme, which is said once.
#[test]
fn m4t04_pre_r100_the_place_in_a_body_above_the_bound_is_kept_over_the_renew() {
    const MIB: u64 = 1024 * 1024;
    let size = 4 * MIB + 1;
    let short = vec![block_event(31, "b10", "new body")];
    let cases = [
        (
            "longer",
            size,
            vec![part(10, 0, size), part(31, size, 20)],
            true,
        ),
        ("replaced", size, vec![part(31, 0, size + 4096)], true),
        ("whole now", size, vec![part(31, 0, 4_190_000)], true),
        (
            "beyond, by windows",
            5 * MIB,
            vec![part(31, 0, 4 * MIB + 9000)],
            false,
        ),
        ("beyond, whole", 5 * MIB, vec![part(31, 0, MIB)], false),
        ("beyond, short", 5 * MIB, short, false),
    ];
    let red: Vec<String> = std::thread::scope(|scope| {
        let cases = cases.iter().flat_map(|case| {
            let ways = [(false, false), (true, false), (false, true)];
            ways.map(|way| scope.spawn(move || place_kept(case, way)))
        });
        let cases: Vec<_> = cases.collect();
        let red = cases
            .into_iter()
            .filter_map(|case| case.join().expect("a case"));
        red.collect()
    });
    assert!(red.is_empty(), "T04PRE-R-100:\n{}", red.join("\n"));
}

/// R-101: the newest version that was seen while the bookmark waited is the one that is brought back, though its event
/// left the window before the old one's answer came, whatever that answer was.
#[test]
fn m4t04_pre_r101_the_newest_version_seen_is_read_and_never_an_older_one_shown() -> R {
    let old = || vec![block_event(10, "b10", "STALE body")];
    for answer in [Ok(old()), Ok(vec![]), Err(404), Err(503)] {
        let what = format!("{answer:?}");
        let (_dir, mut app, peer) = waiting(1, vec![block_event(50, "b50", "tail")], 50)?;
        let read = asked(&peer)?;
        assert_eq!(read.1, 10);
        app.event(&block_event(51, "b10", "NEW-BODY"));
        arrive(&mut app, 52, 100);
        assert_eq!(app.blocks.version("b10"), None, "the scene: #51 left");
        answers(&mut app, &peer, read, answer)?;
        assert!(!shown(&app).contains("STALE"), "{what}\n{}", shown(&app));
        let read = asked(&peer)?;
        assert_eq!(read.1, 51, "{what}");
        let met_first = met(&mut app, "b10");
        assert!(met_first.selected.is_none() && met_first.told.is_empty());
        let new = vec![block_event(51, "b10", "NEW-BODY")];
        answers(&mut app, &peer, read, Ok(new))?;
        let m = met(&mut app, "b10");
        assert_eq!(
            (m.selected.as_deref(), m.expanded, m.offset, m.told.len()),
            (Some("b10"), true, 1, 0),
            "{}",
            m.met(&what)
        );
        assert!(shown(&app).contains("EW-BODY"), "{}", shown(&app));
    }
    Ok(())
}

/// R-101: a version the window of a reader of older rows refused, and one only the Timeline or the Focus named, were
/// seen too.
#[test]
fn m4t04_pre_r101_a_version_that_never_was_in_the_window_was_seen() -> R {
    for named in ["refused", "Timeline", "Focus"] {
        let rows = (11..=50).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
        let (_dir, mut app, peer) = waiting(1, rows.collect(), 50)?;
        let read = asked(&peer)?;
        if named == "refused" {
            let _ = screen(&app, 120, 30);
            app.key(key(KeyCode::PageUp));
            let _ = screen(&app, 120, 30);
            arrive(&mut app, 51, 90);
            app.event(&block_event(91, "b10", "NEW-BODY"));
            assert!(!app.transcript.has(91), "the scene: refused");
        } else if named == "Focus" {
            let query = focus(&mut app);
            // A text without an object is no block of the Workspace until its event comes.
            let view = focus_read(&peer, &query, vec![descriptor("b10", 91)])?;
            app.accept_focus_page(&query, None, Ok(view));
            assert!(!app.blocks.knows("b10"));
        } else {
            palette(&mut app, Action::Timeline);
            let query = app.take_pending_timeline_read().ok_or("no read")?;
            let fold = list_read(&peer, &query, vec![descriptor("b10", 91)])?;
            app.apply_timeline_read(&query, Ok(fold));
            app.key(key(KeyCode::Esc));
        }
        let old = vec![block_event(10, "b10", "STALE body")];
        answers(&mut app, &peer, read, Ok(old))?;
        assert!(app.blocks.anchor().is_none(), "{named}");
        assert_eq!(asked(&peer)?.1, 91, "{named}");
    }
    Ok(())
}

/// R-101: an older page brings the block by the version it was left at, though a newer one was seen: it is not the block
/// that is selected again, the newest version is.
#[test]
fn m4t04_pre_r101_an_older_version_that_a_page_brings_selects_nothing() -> R {
    let rows = (11..=30).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
    let (_dir, mut app, peer) = waiting(1, vec![], 30)?;
    let _old = asked(&peer)?;
    app.reset_blocks();
    let mut came_back = window(30, rows.collect());
    came_back.older = true;
    app.install_window(came_back);
    palette(&mut app, Action::Timeline);
    let query = app.take_pending_timeline_read().ok_or("no read")?;
    let fold = list_read(&peer, &query, vec![descriptor("b10", 91)])?;
    app.apply_timeline_read(&query, Ok(fold));
    app.key(key(KeyCode::Esc));
    pages::poll(&mut app, &peer.conn);
    let _ = screen(&app, 120, 30);
    app.key(key(KeyCode::PageUp));
    let query = app.history_query().ok_or("the scene: an older page")?;
    let items = vec![block_event(10, "b10", "STALE body")];
    app.install_history(json!({"items":items,"next_cursor":null}), &query);
    assert_eq!(app.blocks.version("b10"), Some(10), "the scene");
    assert!(!app.anchor_back(&Default::default()) && app.blocks.anchor().is_none());
    let mark = app.transcript.bookmark.as_ref();
    assert_eq!(mark.map(|mark| mark.version), Some(91));
    Ok(())
}

/// The view of the block that was read back leaves when a newer version of it comes: its old text is not drawn again
/// once that version's row left the window.
#[test]
fn m4t04_pre_r101_the_text_read_back_is_not_drawn_after_a_newer_version_came() -> R {
    let (_dir, mut app, peer) = waiting(0, vec![block_event(50, "b50", "tail")], 50)?;
    let read = asked(&peer)?;
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, read, Ok(old))?;
    assert!(shown(&app).contains("锚点 #10 STALE"), "{}", shown(&app));
    app.event(&block_event(51, "b10", "NEW-BODY"));
    arrive(&mut app, 52, 100);
    assert!(!app.transcript.has(51), "the scene: #51 left");
    assert_eq!(app.blocks.version("b10"), Some(51));
    assert!(!shown(&app).contains("STALE"), "{}", shown(&app));
    Ok(())
}

/// R-101: the bookmark is of one Run. When another is attached nothing is selected in it and nothing is read for it.
#[test]
fn m4t04_pre_r101_another_run_ends_the_bookmark() -> R {
    let (_dir, mut app, peer) = waiting(1, vec![block_event(7, "b7", "seven")], 20)?;
    let _held = asked(&peer)?;
    app.attach("S", "S");
    let mut other = block_event(5, "s5", "of S");
    other["run_id"] = json!("S");
    app.install_window(window(9, vec![other]));
    asks_nothing(&mut app, &peer, 50);
    assert!(app.transcript.bookmark.is_none() && app.blocks.anchor().is_none());
    Ok(())
}

/// R-103: only an answer that says the block is not there selects its neighbour. A page that is malformed is no answer:
/// it is said, nothing is selected, and the bookmark waits.
#[test]
fn m4t04_pre_r103_a_bad_page_is_no_answer_and_a_valid_one_without_the_block_is() -> R {
    let old = || block_event(10, "b10", "ten");
    let with = |change: fn(&mut Value)| {
        let mut event = old();
        change(&mut event);
        event
    };
    let page = |items: Value| json!({"items":items,"watermark":10,"next_cursor":null});
    let other = || with(|e| e["payload"]["block_id"] = json!("other"));
    let mut more = page(json!([old()]));
    more["next_cursor"] = json!("more");
    let mut later = page(json!([old()]));
    later["watermark"] = json!(11);
    let oversize = |value: Value| {
        let mut page = page(json!([]));
        page["oversize"] = value;
        page
    };
    let nameless = |project: Value| {
        with(|e| {
            e["payload"]
                .as_object_mut()
                .expect("a payload")
                .remove("block_id");
        })
        .as_object_mut()
        .map(|e| {
            e.insert("project_id".into(), project);
            json!([e])
        })
    };
    let cases = [
        ("no event at that seq", page(json!([])), Some("b7")),
        ("another block", page(json!([other()])), Some("b7")),
        ("the event twice", page(json!([old(), old()])), None),
        ("two events", page(json!([other(), old()])), None),
        ("nothing in the event", page(json!([{}])), None),
        (
            "seq and Run only",
            page(json!([{"seq":10,"run_id":"R"}])),
            None,
        ),
        (
            "another seq",
            page(json!([with(|e| e["seq"] = json!(9))])),
            None,
        ),
        (
            "another Run",
            page(json!([with(|e| e["run_id"] = json!("S"))])),
            None,
        ),
        (
            "no event id",
            page(json!([with(|e| e["event_id"] = json!(null))])),
            None,
        ),
        (
            "no kind",
            page(json!([with(|e| e["kind"] = json!(""))])),
            None,
        ),
        (
            "no payload",
            page(json!([with(|e| e["payload"] = json!(null))])),
            None,
        ),
        ("no items", json!({"watermark":10,"next_cursor":null}), None),
        ("a further page", more, None),
        ("another watermark", later, None),
        // R-153: a page is judged only when it is one.
        ("no next_cursor", json!({"items":[],"watermark":10}), None),
        (
            "no next_cursor, the event",
            json!({"items":[old()],"watermark":10}),
            None,
        ),
        ("oversize a text", oversize(json!("false")), None),
        ("oversize null", oversize(json!(null)), None),
        ("oversize a boolean", oversize(json!(false)), Some("b7")),
        (
            "no project",
            page(json!([with(|e| {
                e.as_object_mut().expect("an event").remove("project_id");
            })])),
            None,
        ),
        (
            "no project, no block named",
            page(nameless(json!("")).expect("an event")),
            None,
        ),
        (
            "a project, no block named",
            page(nameless(json!("P")).expect("an event")),
            Some("b7"),
        ),
    ];
    let mut red = Vec::new();
    for (what, page, selected) in cases {
        let came_back = vec![block_event(7, "b7", "seven")];
        let (_dir, mut app, peer) = waiting(1, came_back, 20)?;
        let (mut socket, _) = asked(&peer)?;
        reply(&mut socket, 200, page)?;
        taken_in(&mut app, &peer)?;
        let m = met(&mut app, "b10");
        let lost = m.told.iter().any(|line| line.contains("不可恢复"));
        let said = m.told.iter().any(|line| line.contains("暂不可用"));
        let waits = app.transcript.bookmark.is_some();
        if m.selected.as_deref() != selected
            || lost != selected.is_some()
            || !said
            || waits == selected.is_some()
        {
            red.push(format!("{}, waits {waits}", m.met(what)));
        }
    }
    assert!(red.is_empty(), "T04PRE-R-103:\n{}", red.join("\n"));
    Ok(())
}

/// R-103: the judge does not lean on what the read refuses before it: an event of another Run is no answer.
#[test]
fn m4t04_pre_r103_the_judge_knows_the_run_by_itself() -> R {
    let (_dir, mut app, peer) = waiting(1, vec![block_event(7, "b7", "seven")], 20)?;
    let _held = asked(&peer)?;
    let mark = app.transcript.bookmark.clone().ok_or("no bookmark")?;
    let mut event = block_event(10, "b10", "of S");
    event["run_id"] = json!("S");
    let page = json!({"items":[event],"watermark":10,"next_cursor":null});
    assert!(
        app.anchor_read(&Default::default(), &mark, Ok(page))
            .is_some(),
        "it is said"
    );
    assert!(app.blocks.anchor().is_none());
    assert_eq!(app.transcript.bookmark.as_ref(), Some(&mark));
    Ok(())
}

/// R-104: the neighbour is chosen from the window as it stood when the answer came: an answer that is another block
/// makes no room, and takes nothing in.
#[test]
fn m4t04_pre_r104_an_answer_of_another_block_takes_nothing_from_a_full_window() -> R {
    let other = || vec![block_event(10, "other", "not that block")];
    for answer in [Err(404), Ok(other())] {
        let rows = (11..=50).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
        let (_dir, mut app, peer) = waiting(1, rows.collect(), 50)?;
        let read = asked(&peer)?;
        answers(&mut app, &peer, read, answer)?;
        assert_eq!(app.blocks.anchored().as_deref(), Some("b11"));
        assert!((11..=50).all(|seq| app.transcript.has(seq)));
        assert!(!app.blocks.knows("other"));
        assert!(shown(&app).contains("已选 b11"), "{}", shown(&app));
    }
    Ok(())
}

/// R-105: without an answer the bookmark stays as it was. It is asked again at the next renewed attachment, or when a
/// fact of the block comes; not by a timer, not by a frame.
#[test]
fn m4t04_pre_r105_without_an_answer_the_bookmark_waits_for_the_next_renewal_or_a_fact() -> R {
    let tail = || vec![block_event(12, "b12", "twelve")];
    let failed = || -> R<_> {
        let (dir, mut app, peer) = waiting(3, tail(), 20)?;
        let read = asked(&peer)?;
        answers(&mut app, &peer, read, Err(503))?;
        let m = met(&mut app, "b10");
        assert!(
            m.selected.is_none() && m.told.len() == 1,
            "{}",
            m.met("503")
        );
        Ok((dir, app, peer))
    };
    let back = |app: &mut App, what: &str| {
        let m = met(app, "b10");
        assert_eq!(
            (m.selected.as_deref(), m.expanded, m.offset),
            (Some("b10"), true, 3),
            "{}",
            m.met(what)
        );
    };
    let renew = |app: &mut App, events: Vec<Value>, h: i64| {
        app.reset_blocks();
        app.install_window(window(h, events));
    };
    // The window of the next renewal has it.
    let (_dir, mut app, peer) = failed()?;
    let new = || block_event(30, "b10", "available again");
    renew(&mut app, vec![new()], 30);
    assert!(pages::poll(&mut app, &peer.conn));
    back(&mut app, "in the next window");
    // It does not: asked once more.
    let (_dir, mut app, peer) = failed()?;
    asks_nothing(&mut app, &peer, 1300);
    renew(&mut app, tail(), 20);
    pages::poll(&mut app, &peer.conn);
    let read = asked(&peer)?;
    assert_eq!(read.1, 10);
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, read, Ok(old))?;
    back(&mut app, "asked again");
    // A fact of the block comes, and its event stays.
    let (_dir, mut app, peer) = failed()?;
    app.event(&new());
    assert!(pages::poll(&mut app, &peer.conn));
    back(&mut app, "its fact came");
    // Its event leaves: that one is read.
    let (_dir, mut app, peer) = failed()?;
    app.event(&new());
    arrive(&mut app, 31, 80);
    pages::poll(&mut app, &peer.conn);
    assert_eq!(asked(&peer)?.1, 30);
    // What the user selects ends it.
    let (_dir, mut app, peer) = failed()?;
    app.blocks.select("b12");
    pages::poll(&mut app, &peer.conn);
    assert!(app.transcript.bookmark.is_none(), "the user's selection");
    renew(&mut app, vec![block_event(12, "b12", "twelve"), new()], 30);
    pages::poll(&mut app, &peer.conn);
    assert_eq!(app.blocks.anchored().as_deref(), Some("b12"));
    Ok(())
}

/// R-106: inside one attachment each event of a block keeps its own row, and the selection marks every row of the
/// block. The window that came back shows the same rows: they are stored by the same code.
#[test]
fn m4t04_pre_r106_the_restored_window_shows_the_rows_of_the_live_one() -> R {
    let (old, new) = (
        block_event(10, "b10", "first text"),
        block_event(31, "b10", "NEW-CONTENT"),
    );
    let rows = |app: &App| -> Vec<String> {
        let rows = screen(app, 120, 30).into_iter();
        let rows = rows.filter(|row| row.contains("public.message") || row.contains("EW-CONTENT"));
        rows.map(|row| row.trim_end().to_owned()).collect()
    };
    let (_dir, mut live) = app()?;
    live.install_window(window(10, vec![old.clone()]));
    open_at(&mut live, 1);
    live.event(&new);
    live.blocks.open();
    live.poll_blocks();
    let before = vec![old.clone()];
    let (_, app) = renewed(
        before,
        "b10",
        |app| open_at(app, 1),
        vec![old, new],
        31,
        None,
    )?;
    assert_eq!(rows(&app), rows(&live));
    assert_eq!(rows(&app).len(), 3, "{:?}", rows(&app));
    Ok(())
}

/// R-107: the restore is a change of the screen, though no read was made for it.
#[test]
fn m4t04_pre_r107_the_restore_asks_for_a_new_frame() -> R {
    let (_dir, mut app) = app()?;
    app.install_window(window(10, vec![block_event(10, "b10", "something")]));
    open_at(&mut app, 7);
    app.reset_blocks();
    app.install_window(window(50, vec![block_event(50, "b10", "new")]));
    let peer = Peer::new()?;
    assert!(pages::poll(&mut app, &peer.conn), "no new frame");
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    assert!(!pages::poll(&mut app, &peer.conn), "a frame for nothing");
    Ok(())
}

/// R-108: a host that does not answer in time loses no block.
#[test]
fn m4t04_pre_r108_a_read_that_times_out_is_no_answer() -> R {
    let (_dir, mut app, peer) = waiting(3, vec![block_event(40, "b40", "tail")], 40)?;
    let _held = asked(&peer)?;
    taken_in(&mut app, &peer)?;
    let m = met(&mut app, "b10");
    assert!(m.selected.is_none(), "{}", m.met("timed out"));
    assert_eq!(m.told.len(), 1, "{}", m.met("timed out"));
    assert!(m.told[0].contains("暂不可用"), "{}", m.met("timed out"));
    Ok(())
}

/// R-108: `f` again on the block that covers the pane: the place is still what was read before the first one.
#[test]
fn m4t04_pre_r108_f_twice_keeps_the_place_under_the_block() -> R {
    let (_dir, mut app, read) = reader(1, "b160")?;
    for _ in 0..2 {
        app.key(key(KeyCode::Char('f')));
        let _ = screen(&app, 120, 30);
        assert_eq!(app.blocks.fullscreen(), Some("b160"));
    }
    arrive(&mut app, 201, 290);
    app.key(key(KeyCode::Esc));
    assert_eq!(body_rows(&screen(&app, 120, 30)), read);
    Ok(())
}

fn palette(app: &mut App, action: Action) {
    app.key(crate::tui::tests::ctrl('p'));
    let row = ACTIONS.iter().position(|known| *known == action);
    for _ in 0..row.expect("a palette row") {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
}

/// A descriptor of the block `id` of R at `seq`, as the Timeline and the Focus list it.
fn descriptor(id: &str, seq: i64) -> Value {
    json!({"block_id":id,"seq":seq,"kind":"public.message","run_id":"R","iteration_id":null,"role":"developer",
        "attempt_id":null,"session_id":"S1","spec_id":null,"candidate_id":null,"role_epoch":1,
        "summary":format!("listed {seq}"),"refs":[]})
}

/// The host answers the one request of `read`, a reader on its own thread, with `doc`: what it hands on.
fn over_the_wire<T: Send>(
    peer: &Peer,
    read: impl FnOnce(&crate::client::HostInfo) -> T + Send,
    doc: Value,
) -> R<T> {
    let host = peer.conn.host();
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || read(&host));
        let (mut socket, _) = peer.accept()?;
        reply(&mut socket, 200, doc)?;
        Ok(reader.join().map_err(|_| "the reader")?)
    })
}

fn page_of(items: Vec<Value>, h: i64) -> Value {
    json!({"items":items,"watermark":h,"next_cursor":null})
}

/// The Focus's reader gets the list `items`.
fn focus_read(
    peer: &Peer,
    query: &crate::focus::FocusQuery,
    items: Vec<Value>,
) -> R<crate::focus::FocusView> {
    let read = |host: &_| crate::focus::focus_page(host, query, None);
    Ok(over_the_wire(peer, read, page_of(items, 200))??)
}

/// The Timeline's reader gets the list `items`.
fn list_read(
    peer: &Peer,
    query: &crate::timeline::TimelineQuery,
    items: Vec<Value>,
) -> R<crate::timeline::TimelineFold> {
    let read = |host: &_| crate::timeline::load_timeline(host, query);
    Ok(over_the_wire(peer, read, page_of(items, 200))??)
}

/// The reader of event pages gets `items`, pinned at `h`.
fn events_read(peer: &Peer, h: i64, items: Vec<Value>) -> R<Value> {
    let read = |host: &_| feed::event_page(host, "R", h, "limit=3").map_err(|e| e.message);
    let mut page = page_of(items, h);
    page["next_cursor"] = json!("more");
    Ok(over_the_wire(peer, read, page)??)
}

fn listed(items: Vec<Value>, more: Value) -> R<hoh_core::persistence::TimelinePage> {
    let page = json!({"watermark":200,"next_cursor":more,"items":items});
    Ok(serde_json::from_value(page)?)
}

fn timeline(id: &str, seqs: std::ops::RangeInclusive<i64>) -> R<crate::timeline::TimelineFold> {
    let id = |seq: i64| {
        if id.is_empty() {
            format!("b{seq}")
        } else {
            id.to_owned()
        }
    };
    let items = seqs.map(|seq| descriptor(&id(seq), seq)).collect();
    let page = listed(items, Value::Null)?;
    Ok(crate::timeline::TimelineFold::from_snapshot(&[page]).expect("a fold"))
}

/// R-102: a Timeline answer that comes when its page is not on the screen moves nothing of the Workspace, whether a
/// block covers the pane or not, and the Timeline has it when the user is back there.
#[test]
fn m4t04_pre_r102_a_timeline_answer_after_the_page_was_left_moves_nothing_of_the_workspace() -> R {
    use ratatui::crossterm::event::MouseButton;
    for (covered, seek) in [
        (true, None),
        (false, None),
        (false, Some(true)),
        (true, Some(false)),
    ] {
        let what = format!("covered {covered}, seek {seek:?}");
        let on_page = || -> R<_> {
            let (dir, mut app) = app()?;
            let rows = (101..=200).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
            app.install_window(window(200, rows.collect()));
            let _ = screen(&app, 120, 30);
            palette(&mut app, Action::Timeline);
            let mut query = app.take_pending_timeline_read().ok_or("no read")?;
            if let Some(older) = seek {
                // The page key at the edge of a first page asks for the one on that side.
                app.apply_timeline_read(&query, Ok(timeline("", 150..=150)?));
                super::timeline_view::tests::anchor::queue_seek(&mut app, older);
                query = app.take_pending_timeline_read().ok_or("no page read")?;
                assert!(query.seek.is_some(), "the scene: a page read");
            }
            let _ = screen(&app, 120, 30);
            Ok((dir, app, query))
        };
        // The same answer when the page was not left.
        let (_dir, mut stayed, query) = on_page()?;
        stayed.apply_timeline_read(&query, Ok(timeline("", 101..=200)?));
        let list = |app: &App| -> Vec<String> {
            let rows = screen(app, 120, 30).into_iter();
            rows.filter(|row| row.contains("listed ")).collect()
        };
        let listed = list(&stayed);
        assert!(listed.len() > 5, "the scene: {listed:?}");
        let (_dir, mut app, query) = on_page()?;
        app.key(key(KeyCode::Esc));
        assert!(!app.timeline_active());
        let _ = screen(&app, 120, 30);
        app.key(key(KeyCode::PageUp));
        app.key(key(KeyCode::Tab));
        let _ = screen(&app, 120, 30);
        let hits = app.frame_body.borrow().hits.clone();
        let row = hits.iter().find(|(_, id)| id == "b160").ok_or("b160")?.0;
        app.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row.x,
            row: row.y,
            modifiers: KeyModifiers::NONE,
        });
        let before = screen(&app, 120, 30);
        let place = app.reading_bounds();
        if covered {
            app.key(key(KeyCode::Char('f')));
            let _ = screen(&app, 120, 30);
        }
        let scroll = (app.body_scroll, app.scroll_doc);
        assert!(scroll.0 > 0, "the scene: older rows are read");
        app.apply_timeline_read(&query, Ok(timeline("", 101..=200)?));
        assert_eq!((app.body_scroll, app.scroll_doc), scroll, "{what}");
        assert_eq!(app.reading_bounds(), place, "{what}");
        if covered {
            app.key(key(KeyCode::Esc));
        }
        assert_eq!(
            body_rows(&screen(&app, 120, 30)),
            body_rows(&before),
            "{what}"
        );
        palette(&mut app, Action::Timeline);
        assert_eq!(list(&app), listed, "{what}");
    }
    Ok(())
}

/// R-102: the descriptors of an answer nobody looks at make their room far from the rows that are read.
#[test]
fn m4t04_pre_r102_the_room_for_a_page_that_is_not_shown_is_not_the_rows_that_are_read() -> R {
    // At the start of the window, and in the middle of it: what leaves is below the rows that are read.
    for (covered, pages) in [(false, 5), (true, 5), (false, 2), (true, 2)] {
        let what = format!("covered {covered}, {pages} pages up");
        let (_dir, mut app, _) = reader(0, "b190")?;
        palette(&mut app, Action::Timeline);
        let query = app.take_pending_timeline_read().ok_or("no read")?;
        app.key(key(KeyCode::Esc));
        for _ in 0..pages {
            let _ = screen(&app, 120, 30);
            app.key(key(KeyCode::PageUp));
        }
        let read = body_rows(&screen(&app, 120, 30));
        let place = app.reading_bounds();
        let first = read.iter().any(|row| row.ends_with("row 101"));
        assert_eq!(first, pages == 5, "the scene: {read:?}");
        if covered {
            app.key(key(KeyCode::Tab));
            app.key(key(KeyCode::Char('f')));
            assert!(app.blocks.fullscreen().is_some(), "the scene");
            let _ = screen(&app, 120, 30);
        }
        app.apply_timeline_read(&query, Ok(timeline("", 181..=200)?));
        assert!(app.transcript_high_water().0 <= 100, "the bound");
        if covered {
            app.key(key(KeyCode::Esc));
        }
        assert!(
            !app.transcript.has(200),
            "the scene: the tail made the room"
        );
        assert_eq!(body_rows(&screen(&app, 120, 30)), read, "{what}");
        assert_eq!(app.reading_bounds(), place, "{what}");
    }
    Ok(())
}

/// R-102: the sources of a Timeline detail that come when the page is not on the screen are there when it is again.
#[test]
fn m4t04_pre_r102_a_detail_answer_after_the_page_was_left_is_there_on_return() -> R {
    // The first read of the sources, and the one that goes on from them.
    for goes_on in [false, true] {
        let (_dir, mut app) = app()?;
        app.install_window(window(10, vec![block_event(10, "b10", "ten")]));
        palette(&mut app, Action::Timeline);
        let query = app.take_pending_timeline_read().ok_or("no read")?;
        app.apply_timeline_read(&query, Ok(timeline("", 10..=10)?));
        let _ = screen(&app, 120, 30);
        app.key(key(KeyCode::Enter));
        let query = app.take_pending_timeline_detail().ok_or("no detail read")?;
        if goes_on {
            app.apply_timeline_detail(&query, Ok(Default::default()));
        }
        palette(&mut app, Action::Workspace);
        let before = screen(&app, 120, 30);
        let late = Err("LATE-DETAIL".to_owned());
        if goes_on {
            app.detail_arrived("b10", "R", &Default::default(), late);
        } else {
            app.apply_timeline_detail(&query, late);
        }
        assert_eq!(screen(&app, 120, 30), before);
        palette(&mut app, Action::Timeline);
        let shown = shown(&app);
        assert!(shown.contains("LATE-DETAIL"), "{goes_on}\n{shown}");
    }
    Ok(())
}

/// A Focus is pinned, though its page is not on the screen.
fn focus(app: &mut App) -> crate::focus::FocusQuery {
    app.focus_target = Some(FocusTarget {
        role: "developer".into(),
        agent: "codex".into(),
        epoch: 1,
        session: "S1".into(),
        removed: false,
        attempt_id: None,
        session_filter: true,
    });
    app.focus_query().expect("a query")
}

/// R-102: the page of a Focus that is not on the screen does not scroll the Workspace.
#[test]
fn m4t04_pre_r102_a_focus_page_after_the_page_was_left_scrolls_nothing() -> R {
    let (_dir, mut app, _) = reader(1, "b160")?;
    let query = focus(&mut app);
    let page = |seq| listed(vec![descriptor(&format!("f{seq}"), seq)], json!("more"));
    let view =
        |seq| -> R<_> { Ok(crate::focus::fold_focus_pages(&[page(seq)?], None).expect("a view")) };
    let seek = crate::focus::Edges::from_page(&page(90)?, None)
        .get(true)
        .ok_or("the scene: an older page")?;
    let before = screen(&app, 120, 30);
    let place = (app.body_scroll, app.reading_bounds());
    app.accept_focus_page(&query, Some(&seek), Ok(view(80)?));
    assert_eq!((app.body_scroll, app.reading_bounds()), place);
    assert_eq!(body_rows(&screen(&app, 120, 30)), body_rows(&before));
    let shown = app
        .focus_view
        .as_ref()
        .and_then(|(_, view)| view.as_ref().ok());
    assert!(
        shown.is_some_and(|view| view.blocks[0].seq == 80),
        "what came"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// DC-T04-PRE Amendment 3 (Codex's review round 2, T04PRE-R-150, R-152, R-153, R-155).
// ---------------------------------------------------------------------------

/// `b10` waits at #10 and its read is on the way. The window that came back is full (#111 to #150), older pages are there.
fn waiting_full() -> R<(tempfile::TempDir, App, Peer)> {
    let rows = (111..=150).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
    let mut came_back = window(150, rows.collect());
    came_back.older = true;
    waiting_in(1, came_back)
}

/// A Timeline read that is on the way, and the page left.
fn timeline_read(app: &mut App) -> R<crate::timeline::TimelineQuery> {
    palette(app, Action::Timeline);
    Ok(app.take_pending_timeline_read().ok_or("no read")?)
}

/// R-150: a version of the bookmark's block that came in a valid answer or by the stream was seen, whatever became of
/// it: refused, behind one that was refused, or in an answer nobody waits for any more. The old version's answer is
/// not shown, the newest one is read.
#[test]
fn m4t04_pre_r150_a_version_that_came_was_seen_whatever_became_of_it() -> R {
    type Way = fn(&mut App, &Peer) -> R<i64>;
    let ways: [(&str, Way); 6] = [
        ("live, refused", |app, _| {
            app.key(key(KeyCode::PageUp));
            let _ = screen(app, 120, 30);
            // The older page of that step is not this scene's.
            assert!(app.history_query().is_some());
            arrive(app, 151, 190);
            app.event(&block_event(191, "b10", "NEW-BODY"));
            assert!(!app.transcript.has(191), "the scene: refused");
            Ok(191)
        }),
        ("a history page, behind a refused one", |app, peer| {
            app.key(key(KeyCode::PageUp));
            let _ = screen(app, 120, 30);
            let query = app.history_query().ok_or("no older page")?;
            assert!(query.limit >= 3 && query.older && query.boundary == 111);
            app.key(key(KeyCode::PageDown));
            let _ = screen(app, 120, 30);
            assert_eq!(app.body_scroll, 0, "the scene: back at the end");
            let items = vec![
                block_event(110, "b110", "row 110"),
                block_event(109, "b10", "NEW-BODY"),
                block_event(108, "b10", "between"),
            ];
            app.install_history(events_read(peer, query.h, items)?, &query);
            assert!(!app.transcript.has(110) && !app.transcript.has(109));
            Ok(109)
        }),
        (
            "the page around an anchor that waits no more",
            |app, peer| {
                let mark = app.transcript.bookmark.clone().ok_or("no bookmark")?;
                let mut left = mark.clone();
                left.anchor.block_id = "entity:test:E1".into();
                left.version = 91;
                let mut event = block_event(91, "b10", "NEW-BODY");
                event["kind"] = json!("evidence.recorded");
                event["payload"]["kind"] = json!("check");
                event["payload"]["evidence_id"] = json!("E1");
                let mut page = events_read(peer, 91, vec![event])?;
                page["next_cursor"] = Value::Null;
                assert!(app.anchor_read(&peer.conn.note, &left, Ok(page)).is_none());
                Ok(91)
            },
        ),
        (
            "the Timeline's list, of a level that was left",
            |app, peer| {
                let query = timeline_read(app)?;
                app.key(key(KeyCode::Char('i')));
                app.apply_timeline_read(
                    &query,
                    Ok(list_read(peer, &query, vec![descriptor("b10", 91)])?),
                );
                assert_eq!(app.timeline_descriptors(), 0, "the scene: not taken in");
                app.key(key(KeyCode::Esc));
                Ok(91)
            },
        ),
        ("the Timeline's list, taken in", |app, peer| {
            let query = timeline_read(app)?;
            app.apply_timeline_read(
                &query,
                Ok(list_read(peer, &query, vec![descriptor("b10", 91)])?),
            );
            app.key(key(KeyCode::Esc));
            Ok(91)
        }),
        ("the Focus, of a target that was left", |app, peer| {
            let query = focus(app);
            if let Some(target) = &mut app.focus_target {
                target.session = "S2".into();
            }
            let view = focus_read(peer, &query, vec![descriptor("b10", 91)])?;
            app.accept_focus_page(&query, None, Ok(view));
            assert!(app.focus_view.is_none(), "the scene: not taken in");
            Ok(91)
        }),
    ];
    let mut red = Vec::new();
    for (what, way) in ways {
        let (_dir, mut app, peer) = waiting_full()?;
        let read = asked(&peer)?;
        let _ = screen(&app, 120, 30);
        let newest = way(&mut app, &peer)?;
        pages::poll(&mut app, &peer.conn);
        let mark = app.transcript.bookmark.as_ref().map(|mark| mark.version);
        let old = vec![block_event(10, "b10", "STALE body")];
        answers(&mut app, &peer, read, Ok(old))?;
        let stale = shown(&app).contains("TALE body");
        let selected = app.blocks.anchored();
        if stale || selected.is_some() || mark != u64::try_from(newest).ok() {
            red.push(format!(
                "{what}: seen {mark:?} of #{newest}, selected {selected:?}, the old text shown {stale}"
            ));
            continue;
        }
        assert_eq!(asked(&peer)?.1, newest, "{what}");
    }
    assert!(red.is_empty(), "T04PRE-R-150:\n{}", red.join("\n"));
    Ok(())
}

/// R-150: the same on the wire, as Codex found it: the exact read and the older page are both on the way.
#[test]
fn m4t04_pre_r150_an_older_page_that_finds_no_room_was_seen_before_the_old_answer() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let exact = asked(&peer)?;
    let _ = screen(&app, 120, 30);
    app.key(key(KeyCode::PageUp));
    let _ = screen(&app, 120, 30);
    pages::poll(&mut app, &peer.conn);
    let (mut history, path) = peer.accept()?;
    assert!(path.contains("order=desc&before_seq=111"), "{path}");
    app.key(key(KeyCode::PageDown));
    let _ = screen(&app, 120, 30);
    let items = vec![
        block_event(110, "b110", "row 110"),
        block_event(109, "b10", "NEW-BODY"),
    ];
    let page = json!({"items":items,"watermark":150,"next_cursor":"more"});
    reply(&mut history, 200, page)?;
    taken_in(&mut app, &peer)?;
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, exact, Ok(old))?;
    assert!(!shown(&app).contains("TALE body"), "{}", shown(&app));
    let read = asked(&peer)?;
    assert_eq!(read.1, 109);
    let new = vec![block_event(109, "b10", "NEW-BODY")];
    answers(&mut app, &peer, read, Ok(new))?;
    let m = met(&mut app, "b10");
    assert_eq!(
        (m.selected.as_deref(), m.expanded, m.offset),
        (Some("b10"), true, 1)
    );
    assert!(shown(&app).contains("EW-BODY"), "{}", shown(&app));
    Ok(())
}

/// R-150: one fact that is seen again asks for nothing, though its read had no answer.
#[test]
fn m4t04_pre_r150_a_fact_seen_twice_is_read_once() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let _old = asked(&peer)?;
    let query = timeline_read(&mut app)?;
    app.apply_timeline_read(
        &query,
        Ok(list_read(&peer, &query, vec![descriptor("b10", 91)])?),
    );
    app.pages = Default::default();
    pages::poll(&mut app, &peer.conn);
    let read = asked(&peer)?;
    assert_eq!(read.1, 91);
    answers(&mut app, &peer, read, Err(503))?;
    for seq in [91, 90] {
        app.timeline_changed();
        let query = app.take_pending_timeline_read().ok_or("no read")?;
        app.apply_timeline_read(
            &query,
            Ok(list_read(&peer, &query, vec![descriptor("b10", seq)])?),
        );
        asks_nothing(&mut app, &peer, 50);
    }
    let mark = app.transcript.bookmark.as_ref();
    assert_eq!(mark.map(|mark| mark.version), Some(91));
    Ok(())
}

/// R-150: what is no version of the block is not one because it was listed: another event that carries its id (the
/// host's `public.gap`), a block of another Run, and the rows of a detail's sources, which name no version.
#[test]
fn m4t04_pre_r150_what_is_no_version_of_the_block_does_not_raise_it() -> R {
    let mut gap = descriptor("b10", 91);
    gap["kind"] = json!("public.gap");
    let mut other = descriptor("b10", 91);
    other["run_id"] = json!("S");
    let mut red = Vec::new();
    for (what, row) in [
        ("a gap", Some(gap)),
        ("another Run", Some(other)),
        ("a detail", None),
    ] {
        for on_focus in [false, true] {
            let (_dir, mut app, peer) = waiting_full()?;
            let read = asked(&peer)?;
            match &row {
                Some(row) if on_focus => {
                    let query = focus(&mut app);
                    let view = focus_read(&peer, &query, vec![row.clone()])?;
                    app.accept_focus_page(&query, None, Ok(view));
                }
                Some(row) => {
                    let query = timeline_read(&mut app)?;
                    let fold = list_read(&peer, &query, vec![row.clone()])?;
                    app.apply_timeline_read(&query, Ok(fold));
                    app.key(key(KeyCode::Esc));
                }
                None => {
                    let query = timeline_read(&mut app)?;
                    app.apply_timeline_read(&query, Ok(timeline("", 91..=91)?));
                    let _ = screen(&app, 120, 30);
                    app.key(key(KeyCode::Enter));
                    let query = app.take_pending_timeline_detail().ok_or("no detail")?;
                    let sources = crate::timeline::detail::DetailSources {
                        evidence: vec![json!({"evidence_id":"b10","kind":"check"})],
                        ..Default::default()
                    };
                    app.apply_timeline_detail(&query, Ok(sources));
                    app.key(key(KeyCode::Esc));
                    app.key(key(KeyCode::Esc));
                }
            }
            pages::poll(&mut app, &peer.conn);
            let old = vec![block_event(10, "b10", "the body")];
            answers(&mut app, &peer, read, Ok(old))?;
            let m = met(&mut app, "b10");
            if m.selected.as_deref() != Some("b10") || !m.told.is_empty() {
                red.push(format!("{}, on the Focus {on_focus}", m.met(what)));
            }
        }
    }
    assert!(red.is_empty(), "T04PRE-R-150:\n{}", red.join("\n"));
    Ok(())
}

/// The descriptors held, and the events of the window.
#[cfg(debug_assertions)]
fn held(app: &App) -> (u64, u64) {
    let sample = app.owner_sample([0; 4], (0, 0)).expect("a sample");
    let resident = |at: usize| sample["resident"][at].as_u64().expect("a count");
    (resident(0), resident(19))
}

/// R-152: the room for a page that replaces another is what is there after it: its distinct blocks and the old anchor
/// that is kept. Not one more is held, and nothing leaves for what is not there.
#[cfg(debug_assertions)]
#[test]
fn m4t04_pre_r152_the_room_for_a_replacing_page_is_what_is_there_after_it() -> R {
    let mut red = Vec::new();
    // The page, and how many events leave the window for it.
    for (what, page, leave) in [
        ("as many others", timeline("", 1..=20)?, 1),
        ("one fewer", timeline("", 2..=20)?, 0),
        ("the anchor among them", timeline("", 11..=40)?, 10),
        ("one block many times", timeline("other", 1..=40)?, 0),
    ] {
        let (_dir, mut app) = app()?;
        app.set_transcript_capacity(100);
        let rows = (101..=200).map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")));
        app.install_window(window(200, rows.collect()));
        let _ = screen(&app, 120, 30);
        let query = timeline_read(&mut app)?;
        app.apply_timeline_read(&query, Ok(timeline("", 21..=40)?));
        let _ = screen(&app, 120, 30);
        super::timeline_view::tests::anchor::queue_seek(&mut app, true);
        let query = app.take_pending_timeline_read().ok_or("no page read")?;
        app.key(key(KeyCode::Esc));
        let _ = screen(&app, 120, 30);
        app.key(key(KeyCode::PageUp));
        let read = body_rows(&screen(&app, 120, 30));
        let before = held(&app);
        assert_eq!(before, (100, 80), "the scene: {what}");
        app.apply_timeline_read(&query, Ok(page));
        let after = held(&app);
        if after.0 > 100 || after.1 != before.1 - leave {
            red.push(format!("{what}: {before:?} -> {after:?}, to leave {leave}"));
        }
        assert_eq!(body_rows(&screen(&app, 120, 30)), read, "{what}");
    }
    assert!(red.is_empty(), "T04PRE-R-152:\n{}", red.join("\n"));
    Ok(())
}

/// The Run that is attached is chosen in the Resume picker, and its window comes back.
fn resumed(app: &mut App, peer: &Peer, next: feed::Window) -> R {
    app.list(&[json!({"run_id":"R","state":"RUNNING","created_at":"2026-12-27T20:00:00Z"})]);
    let _ = screen(app, 120, 30);
    palette(app, Action::Resume);
    app.key(key(KeyCode::Enter));
    let requests = app.take_held_requests();
    let [(_, Request::Attach(run))] = requests.as_slice() else {
        return Err(format!("the scene: {requests:?}").into());
    };
    // As `attach_to` does it.
    app.attach(run, "RUNNING");
    app.projection(&next.snapshot);
    app.mark_stale();
    app.install_window(next);
    pages::poll(app, &peer.conn);
    Ok(())
}

/// R-155: to attach the Run that is attached is a renewed attachment: the bookmark waits on, and is read once more.
#[test]
fn m4t04_pre_r155_the_same_run_attached_again_keeps_the_bookmark() -> R {
    let failed = || -> R<_> {
        let (dir, mut app, peer) = waiting(2, vec![block_event(30, "b30", "tail")], 30)?;
        let read = asked(&peer)?;
        answers(&mut app, &peer, read, Err(503))?;
        Ok((dir, app, peer))
    };
    let back = |app: &mut App, what: &str| {
        let m = met(app, "b10");
        assert_eq!(
            (m.selected.as_deref(), m.expanded, m.offset),
            (Some("b10"), true, 2),
            "T04PRE-R-155 {}",
            m.met(what)
        );
    };
    // Its window has the block.
    let (_dir, mut app, peer) = failed()?;
    let next = window(40, vec![block_event(40, "b10", "back again")]);
    resumed(&mut app, &peer, next)?;
    back(&mut app, "in the window");
    // The block that is selected when the Run is attached again is a bookmark as at any renewal.
    let next = window(50, vec![block_event(50, "b10", "and again")]);
    resumed(&mut app, &peer, next)?;
    back(&mut app, "it was selected");
    // Its window does not have it: it may be read again.
    let (_dir, mut app, peer) = failed()?;
    let next = window(40, vec![block_event(40, "b40", "tail")]);
    resumed(&mut app, &peer, next)?;
    let read = asked(&peer)?;
    assert_eq!(read.1, 10);
    let old = vec![block_event(10, "b10", "the body")];
    answers(&mut app, &peer, read, Ok(old))?;
    back(&mut app, "read again");
    // Another Run ends it, though a block is selected.
    app.attach("S", "RUNNING");
    assert!(app.transcript.bookmark.is_none(), "another Run");
    Ok(())
}

// ---------------------------------------------------------------------------
// DC-T04-PRE Amendment 4 (Codex's review round 3, T04PRE-R-200, R-201): the door is the reader.
// ---------------------------------------------------------------------------

/// getRun of R at #200, whose developer has the active attempt A1.
fn running() -> Value {
    json!({"run_id":"R","state":"RUNNING","watermark":200,"projection":{"mode":"AUTO","ui":{},
        "active_roles":["developer"],
        "active_attempts":[{"role":"developer","role_epoch":1,"attempt_id":"A1"}],
        "team":[{"role":"developer","agent":"claude","role_epoch":1,"session_id":"S1"}]}})
}

/// `b10` as the host lists it for A1.
fn listed_of_a1(seq: i64, kind: &str) -> Value {
    let mut row = descriptor("b10", seq);
    row["attempt_id"] = json!("A1");
    row["kind"] = json!(kind);
    row
}

/// The pages of a window at #200 in the order they are asked for: the tail, the lifecycle, the Timeline of A1.
const PAGES: [&str; 3] = ["limit=100", "attempt.created", "/timeline?"];

/// The host serves them (#101 to #200, the newest first); `more` stands in the page `place`.
fn serves_a_window(peer: &Peer, place: usize, more: &Value) -> R {
    for (at, name) in PAGES.into_iter().enumerate() {
        let (mut socket, path) = peer.accept()?;
        assert!(path.contains(name), "{path}");
        let mut items: Vec<Value> = match at {
            0 => (101..=200)
                .rev()
                .map(|n| block_event(n, &format!("b{n}"), &format!("row {n}")))
                .collect(),
            1 => vec![
                json!({"seq":100,"run_id":"R","project_id":"P","event_id":"E100","kind":"attempt.moved",
                    "payload":{"attempt_id":"A1","task_id":"T1","to":"RUNNING"}}),
            ],
            _ => vec![],
        };
        if at == place {
            items.push(more.clone());
        }
        let next = (at == 0).then_some("older");
        let page = json!({"items":items,"watermark":200,"next_cursor":next});
        reply(&mut socket, 200, page)?;
    }
    Ok(())
}

/// The window's own reader reads it: what it hands on.
fn window_read(peer: &Peer, place: usize, more: &Value, run: Value) -> R<feed::Window> {
    let connection = peer.conn.connection.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let send = feed::Sender(tx, std::sync::Arc::new(feed::Budget::default()));
    let reader = std::thread::spawn(move || {
        let (stop, outage) = (Default::default(), Default::default());
        let generation = connection.generation();
        feed::bootstrap(
            &connection,
            "R",
            Some(run),
            &send,
            &stop,
            generation,
            &outage,
        )
    });
    serves_a_window(peer, place, more)?;
    let end = reader.join().map_err(|_| "the reader")?;
    if end != feed::Boot::At(200) {
        return Err(format!("{end:?}").into());
    }
    match rx.try_recv()? {
        crate::tui::Got::Window(window) => Ok(*window),
        _ => Err("no window".into()),
    }
}

/// R-200, as Codex found it: the Timeline that names the binding of an active attempt names a version of the block
/// too, and the reader folds it away. The host's `public.gap` in its place is no version.
#[test]
fn m4t04_pre_r200_the_timeline_of_an_active_attempt_was_seen() -> R {
    let mut met = Vec::new();
    for kind in ["public.gap", "public.message"] {
        let (_dir, mut app) = app()?;
        let peer = Peer::new()?;
        let old = vec![block_event(10, "b10", "STALE body")];
        app.install_window(window(10, old.clone()));
        open_at(&mut app, 1);
        pages::poll(&mut app, &peer.conn);
        app.reset_blocks();
        let window = window_read(&peer, 2, &listed_of_a1(91, kind), running())?;
        assert_eq!(window.bindings.len(), 1, "the scene: it is folded");
        app.install_window(window);
        pages::poll(&mut app, &peer.conn);
        let read = asked(&peer)?;
        let seq = read.1;
        if seq == 10 {
            answers(&mut app, &peer, read, Ok(old))?;
        }
        met.push((kind, seq, shown(&app).contains("TALE body")));
    }
    assert_eq!(
        met,
        [("public.gap", 10, true), ("public.message", 91, false)],
        "T04PRE-R-200"
    );
    Ok(())
}

/// R-200, as a person meets it: the reader of the link reads the window again by itself (more was missed than a
/// stream replays), while the block is selected: there is no bookmark before that window is installed.
#[test]
fn m4t04_pre_r200_a_window_that_is_read_again_under_a_selected_block() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    app.install_window(window(10, vec![block_event(10, "b10", "STALE body")]));
    open_at(&mut app, 1);
    pages::poll(&mut app, &peer.conn);
    assert!(app.transcript.bookmark.is_none(), "the scene");
    let link = peer.conn.bootstrap(&running(), false);
    serves_a_window(&peer, 2, &listed_of_a1(91, "public.message"))?;
    let start = Instant::now();
    while app.transcript.h != 200 {
        assert!(start.elapsed() < Duration::from_secs(10), "no window");
        crate::tui::take_events(&mut app, &link);
        std::thread::sleep(Duration::from_millis(2));
    }
    // The link opens its stream meanwhile.
    pages::poll(&mut app, &peer.conn);
    let (mut _streams, mut exact) = (Vec::new(), None);
    while exact.is_none() {
        let (socket, path) = peer.accept()?;
        match path.split_once("/events?watermark=") {
            Some((_, rest)) => exact = rest.split('&').next().map(str::to_owned),
            None => _streams.push(socket),
        }
    }
    assert_eq!(exact.as_deref(), Some("91"), "T04PRE-R-200");
    Ok(())
}

/// R-201, as Codex found it: a Focus read has its answer, and another Focus read takes its receiver's place before the
/// App polls. With the exact read on the way, and after it had no answer.
#[cfg(debug_assertions)]
#[test]
fn m4t04_pre_r201_a_focus_answer_that_another_focus_read_replaced_was_seen() -> R {
    let mut red = Vec::new();
    for waits in [true, false] {
        let (_dir, mut app, peer) = waiting_full()?;
        let mut read = Some(asked(&peer)?);
        if !waits && let Some(read) = read.take() {
            answers(&mut app, &peer, read, Err(503))?;
        }
        let first = focus(&mut app);
        app.pages.focus(&peer.conn.connection, first, None);
        let (mut socket, _) = peer.accept()?;
        let items = vec![descriptor("b10", 91), descriptor("b10", 10)];
        reply(&mut socket, 200, page_of(items, 200))?;
        let start = Instant::now();
        while peer.conn.connection.page_counts().0 != usize::from(waits) {
            assert!(start.elapsed() < Duration::from_secs(5), "the transport");
            std::thread::sleep(Duration::from_millis(2));
        }
        // The transport is done; its reader has only to look at the page.
        std::thread::sleep(Duration::from_millis(100));
        if let Some(target) = &mut app.focus_target {
            target.session = "S2".into();
        }
        let second = app.focus_query().ok_or("no query")?;
        app.pages.focus(&peer.conn.connection, second, None);
        let (mut socket, path) = peer.accept()?;
        assert!(path.contains("session_id=S2"), "{path}");
        reply(&mut socket, 200, page_of(vec![], 200))?;
        taken_in(&mut app, &peer)?;
        if let Some(read) = read {
            let old = vec![block_event(10, "b10", "STALE body")];
            answers(&mut app, &peer, read, Ok(old))?;
        }
        pages::poll(&mut app, &peer.conn);
        let mark = app.transcript.bookmark.as_ref().map(|mark| mark.version);
        let stale = shown(&app).contains("TALE body");
        if mark != Some(91) || stale {
            red.push(format!(
                "the exact read waits {waits}: seen {mark:?} of #91, the old text shown {stale}"
            ));
            continue;
        }
        assert_eq!(asked(&peer)?.1, 91);
    }
    assert!(red.is_empty(), "T04PRE-R-201:\n{}", red.join("\n"));
    Ok(())
}

/// What becomes of an answer that its reader has checked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    Used,
    /// Nobody polls it.
    Dropped,
    Refused,
}

/// The window's reader reads #91 of `b10` in the page `place`; then a window without it is installed.
fn window_then(app: &mut App, peer: &Peer, place: usize, run: Value, then: Then) -> R<bool> {
    let more = if place == 2 {
        listed_of_a1(91, "public.message")
    } else {
        block_event(91, "b10", "NEW-BODY")
    };
    let mut read = window_read(peer, place, &more, run)?;
    let other = window(200, vec![block_event(200, "b200", "tail")]);
    match then {
        // Forty events have room: #91 leaves at once.
        Then::Used => app.install_window(read),
        Then::Dropped => {
            drop(read);
            app.install_window(other);
        }
        Then::Refused => {
            read.snapshot["run_id"] = json!("S");
            app.install_window(read);
            app.install_window(other);
        }
    }
    Ok(true)
}

/// Amendment 4's table: every reader of a Run's events or Timeline, and what becomes of its answer. The answer holds
/// #91 of the block, the bookmark says #10: #91 is what is read back, and the old text is never shown.
#[test]
fn m4t04_pre_r200_r201_what_a_reader_saw_was_seen_whatever_becomes_of_its_answer() -> R {
    use blocks::SegmentFetch;
    // Whether a window was installed after the answer: the exact read that was on the way is nobody's then.
    type Reader = fn(&mut App, &Peer, Then) -> R<bool>;
    let readers: [(&str, Reader); 10] = [
        ("the window's tail", |app, peer, then| {
            window_then(app, peer, 0, running(), then)
        }),
        ("the window's lifecycle", |app, peer, then| {
            window_then(app, peer, 1, running(), then)
        }),
        ("an active attempt's Timeline", |app, peer, then| {
            window_then(app, peer, 2, running(), then)
        }),
        ("the same, no member for it", |app, peer, then| {
            let mut run = running();
            run["projection"]["team"][0]["role_epoch"] = json!(2);
            window_then(app, peer, 2, run, then)
        }),
        ("a history page", |app, peer, then| {
            app.key(key(KeyCode::PageUp));
            let _ = screen(app, 120, 30);
            let query = app.history_query().ok_or("no older page")?;
            if then == Then::Refused {
                app.key(key(KeyCode::PageDown));
                let _ = screen(app, 120, 30);
            }
            let items = vec![
                block_event(110, "b110", "row 110"),
                block_event(91, "b10", "NEW-BODY"),
            ];
            let page = events_read(peer, query.h, items)?;
            if then != Then::Dropped {
                app.install_history(page, &query);
                // A reader of older rows gets it; at the end of the pane it finds no room.
                assert_eq!(app.transcript.has(91), then == Then::Used);
            }
            Ok(false)
        }),
        ("the exact read, of another bookmark", |app, peer, then| {
            let mut left = app.transcript.bookmark.clone().ok_or("no bookmark")?;
            left.anchor.block_id = "b91".into();
            left.version = 91;
            let mut page = events_read(peer, 91, vec![block_event(91, "b10", "NEW-BODY")])?;
            page["next_cursor"] = Value::Null;
            if then != Then::Dropped {
                assert!(app.anchor_read(&peer.conn.note, &left, Ok(page)).is_none());
            }
            Ok(false)
        }),
        ("the Focus", |app, peer, then| {
            let query = focus(app);
            let view = focus_read(peer, &query, vec![descriptor("b10", 91)])?;
            if then == Then::Refused {
                app.focus_target = None;
            }
            if then != Then::Dropped {
                app.accept_focus_page(&query, None, Ok(view));
                assert_eq!(app.focus_view.is_some(), then == Then::Used);
            }
            Ok(false)
        }),
        ("the Timeline's list", |app, peer, then| {
            let query = timeline_read(app)?;
            let fold = list_read(peer, &query, vec![descriptor("b10", 91)])?;
            if then == Then::Refused {
                app.key(key(KeyCode::Char('i')));
            }
            if then != Then::Dropped {
                app.apply_timeline_read(&query, Ok(fold));
                assert_eq!(app.timeline_descriptors() > 0, then == Then::Used);
            }
            app.key(key(KeyCode::Esc));
            Ok(false)
        }),
        ("the earlier parts of another block", |_, peer, then| {
            let mut own = block_event(120, "b120", "text");
            if then == Then::Refused {
                own["payload"]["text"] = Value::Null;
            }
            let page = page_of(vec![own, block_event(91, "b10", "NEW-BODY")], 120);
            let fetch = blocks::HostFetch::new(peer.conn.connection.clone());
            let read = |_: &_| fetch.earlier(Some("R"), 120, "b120", 0, 4);
            let bytes = over_the_wire(peer, read, page)?;
            assert_eq!(bytes.is_ok(), then != Then::Refused, "{bytes:?}");
            Ok(false)
        }),
        ("an event read again for a body", |_, peer, then| {
            let page = page_of(vec![block_event(91, "b10", "NEW-BODY")], 91);
            let fetch = blocks::HostFetch::new(peer.conn.connection.clone());
            let refused = || crate::block_cache::ReaderError {
                kind: crate::block_cache::ReaderErrorKind::NotFound,
                detail: "not taken".into(),
            };
            let read = |_: &_| {
                fetch.replay(Some("R"), &[91], &mut |_| {
                    (then != Then::Refused).then_some(()).ok_or_else(refused)
                })
            };
            assert_eq!(
                over_the_wire(peer, read, page)?.is_ok(),
                then != Then::Refused
            );
            Ok(false)
        }),
    ];
    let mut red = Vec::new();
    for (what, reader) in readers {
        for then in [Then::Used, Then::Dropped, Then::Refused] {
            let (_dir, mut app, peer) = waiting_full()?;
            let read = asked(&peer)?;
            let _ = screen(&app, 120, 30);
            let renewed = reader(&mut app, &peer, then)?;
            pages::poll(&mut app, &peer.conn);
            let old = || vec![block_event(10, "b10", "STALE body")];
            let mut next = None;
            if !renewed {
                answers(&mut app, &peer, read, Ok(old()))?;
            } else {
                let read = asked(&peer)?;
                next = Some(read.1);
                if read.1 == 10 {
                    answers(&mut app, &peer, read, Ok(old()))?;
                }
            }
            if shown(&app).contains("TALE body") || app.blocks.version("b10") == Some(10) {
                red.push(format!("{what}, {then:?}: the old text is shown"));
                continue;
            }
            // It is known by #91 where a page was taken into the window; else it is read back.
            if app.blocks.version("b10") != Some(91) {
                let next = next.map_or_else(|| asked(&peer).map(|read| read.1), Ok)?;
                if next != 91 {
                    red.push(format!("{what}, {then:?}: #{next} is read back"));
                }
            }
        }
    }
    assert!(red.is_empty(), "T04PRE-R-200, R-201:\n{}", red.join("\n"));
    Ok(())
}

/// The Run of the connection's note, and the blocks it holds, each with the newest version seen.
fn noted(peer: &Peer) -> String {
    let note = format!("{:?}", peer.conn.note);
    let held = note.split_once("data: ").expect("what it holds").1;
    held.split_once(", poisoned").expect("its end").0.to_owned()
}

/// Amendment 4: the note holds the bookmark's block while it waits, raised or not; at each of its four ends it holds
/// what is selected then and nothing else. The same Run attached again keeps it.
#[test]
fn m4t04_pre_r200_the_note_is_held_while_the_bookmark_waits_and_no_longer() -> R {
    let tail = || vec![block_event(30, "b30", "tail")];
    let scene = || -> R<_> {
        let (dir, mut app, peer) = waiting(1, tail(), 30)?;
        let read = asked(&peer)?;
        assert_eq!(noted(&peer), r#"("R", {"b10": 10})"#);
        let query = focus(&mut app);
        let rows = [91, 40].map(|seq| descriptor("b10", seq));
        focus_read(&peer, &query, rows.to_vec())?;
        assert_eq!(
            noted(&peer),
            r#"("R", {"b10": 91})"#,
            "an older one after it"
        );
        Ok((dir, app, peer, read))
    };
    let mut red = Vec::new();
    let mut told = |peer: &Peer, holds: &str, what: &str| {
        let note = noted(peer);
        if note != holds {
            red.push(format!("{what}: {note}, not {holds}"));
        }
    };
    // It is selected again: known by a live event, or read back.
    let (_dir, mut app, peer, _read) = scene()?;
    app.event(&block_event(92, "b10", "NEW-BODY"));
    pages::poll(&mut app, &peer.conn);
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    app.blocks.select("b30");
    pages::poll(&mut app, &peer.conn);
    told(&peer, r#"("R", {"b30": 30})"#, "selected again");
    // It is gone: its neighbour is selected.
    let (_dir, mut app, peer, read) = scene()?;
    pages::poll(&mut app, &peer.conn);
    answers(&mut app, &peer, read, Err(404))?;
    let read = asked(&peer)?;
    assert_eq!(read.1, 91);
    answers(&mut app, &peer, read, Err(404))?;
    pages::poll(&mut app, &peer.conn);
    told(&peer, r#"("R", {"b30": 30})"#, "gone");
    // The user selects another.
    let (_dir, mut app, peer, _read) = scene()?;
    app.blocks.select("b30");
    pages::poll(&mut app, &peer.conn);
    pages::poll(&mut app, &peer.conn);
    told(&peer, r#"("R", {"b30": 30})"#, "another selected");
    // The same Run attached again, then another: what a reader of the former saw is not for this one.
    let (_dir, mut app, peer, _read) = scene()?;
    app.attach("R", "RUNNING");
    app.install_window(window(30, tail()));
    pages::poll(&mut app, &peer.conn);
    told(&peer, r#"("R", {"b10": 91})"#, "the same Run");
    assert_eq!(asked(&peer)?.1, 91);
    app.attach("S", "RUNNING");
    pages::poll(&mut app, &peer.conn);
    told(&peer, r#"("S", {})"#, "another Run");
    let block = || [("b10".to_owned(), 5)].into_iter();
    assert_eq!(peer.conn.note.hold("S", block())["b10"], 5);
    let query = focus(&mut app);
    focus_read(&peer, &query, vec![descriptor("b10", 91)])?;
    assert_eq!(peer.conn.note.hold("S", block())["b10"], 5, "R's version");
    assert_eq!(peer.conn.note.hold("R", block())["b10"], 5, "S's note");
    assert!(
        red.is_empty(),
        "DC-T04-PRE A4:
{}",
        red.join(
            "
"
        )
    );
    Ok(())
}

/// Amendment 4: an answer to a read of an earlier attachment of the same Run raises the note, though nobody waits for it.
#[test]
fn m4t04_pre_r201_an_answer_of_an_earlier_attachment_of_the_run_was_seen() -> R {
    let (_dir, mut app, peer) = waiting(1, vec![block_event(30, "b30", "tail")], 30)?;
    let read = asked(&peer)?;
    answers(&mut app, &peer, read, Err(503))?;
    let query = focus(&mut app);
    app.pages.focus(&peer.conn.connection, query, None);
    let (mut socket, _) = peer.accept()?;
    app.attach("R", "RUNNING");
    app.install_window(window(30, vec![block_event(30, "b30", "tail")]));
    let page = page_of(vec![descriptor("b10", 91)], 200);
    reply(&mut socket, 200, page)?;
    let start = Instant::now();
    while !noted(&peer).contains("91") {
        assert!(start.elapsed() < Duration::from_secs(5), "not seen");
        std::thread::sleep(Duration::from_millis(2));
    }
    pages::poll(&mut app, &peer.conn);
    assert_eq!(asked(&peer)?.1, 91);
    Ok(())
}

/// Amendment 4: the note is taken before the answers of its round are judged: the old version's answer is there, and a
/// reader saw a newer one, when the App polls.
#[cfg(debug_assertions)]
#[test]
fn m4t04_pre_r201_the_note_is_taken_before_the_answers_of_its_round_are_judged() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let (mut socket, seq) = asked(&peer)?;
    let query = focus(&mut app);
    focus_read(&peer, &query, vec![descriptor("b10", 91)])?;
    let old = vec![block_event(10, "b10", "STALE body")];
    reply(&mut socket, 200, page_of(old, seq))?;
    let start = Instant::now();
    while peer.conn.connection.page_counts().0 != 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "the transport");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(pages::poll(&mut app, &peer.conn), "the scene: it is there");
    assert!(app.blocks.anchor().is_none() && !shown(&app).contains("TALE body"));
    assert_eq!(asked(&peer)?.1, 91);
    Ok(())
}

/// Amendment 4: the note is set where the bookmark is made, before the reader of the renewed attachment is started: the
/// block was selected in the same round, no poll came between.
#[test]
fn m4t04_pre_r200_a_renewal_sets_the_note_before_its_reader_starts() -> R {
    for again in [false, true] {
        let (_dir, mut app) = app()?;
        let peer = Peer::found_again()?;
        app.install_window(window(10, vec![block_event(10, "b10", "STALE body")]));
        open_at(&mut app, 1);
        let mut link = None;
        let done = std::sync::atomic::AtomicBool::new(false);
        let (done, listener) = (&done, &peer.listener);
        std::thread::scope(|scope| -> R {
            // The host: healthy, and a snapshot of R; the reader's own pages wait.
            scope.spawn(move || {
                let mut held = Vec::new();
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    let Ok((mut socket, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    let _ = socket.set_nonblocking(false);
                    let mut head = [0; 4096];
                    let n = std::io::Read::read(&mut socket, &mut head).unwrap_or(0);
                    let head = String::from_utf8_lossy(&head[..n]).into_owned();
                    if head.contains("/events") {
                        held.push(socket);
                    } else if head.starts_with("GET /v1/runs?") {
                        let _ = reply(&mut socket, 200, json!({"items":[],"next_cursor":null}));
                    } else {
                        let _ = reply(&mut socket, 200, running());
                    }
                }
            });
            let renewed = if again {
                crate::tui::attach_to(&mut app, &peer.conn, &mut link, "R")
            } else {
                crate::tui::reconnect(&mut app, &peer.conn, &mut link)
            };
            done.store(true, std::sync::atomic::Ordering::Release);
            Ok(renewed?)
        })?;
        assert!(link.is_some() && app.transcript.bookmark.is_some());
        assert_eq!(noted(&peer), r#"("R", {"b10": 10})"#, "again {again}");
    }
    Ok(())
}

/// Amendment 4: what was seen of a block in one Run says nothing of the block of that id in another.
#[test]
fn m4t04_pre_r200_a_version_seen_in_one_run_is_none_of_another() -> R {
    let peer = Peer::new()?;
    let held = |run: &str, seq| {
        let blocks = [("b10".to_owned(), seq)];
        peer.conn.note.hold(run, blocks.into_iter())["b10"]
    };
    assert_eq!(held("R", 10), 10);
    events_read(&peer, 200, vec![block_event(91, "b10", "NEW-BODY")])?;
    assert_eq!((held("R", 10), held("S", 20)), (91, 20));
    Ok(())
}

/// Amendment 4: an answer that does not pass its reader's own checks was not seen.
#[test]
fn m4t04_pre_r200_an_answer_that_its_reader_refuses_was_not_seen() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let _read = asked(&peer)?;
    let version = || block_event(91, "b10", "NEW-BODY");
    let two = vec![descriptor("b10", 91), descriptor("b11", 91)];
    let query = focus(&mut app);
    assert!(focus_read(&peer, &query, two.clone()).is_err());
    let query = timeline_read(&mut app)?;
    assert!(list_read(&peer, &query, two).is_err());
    // Pinned at another event than the one that was asked for.
    let wrong = || page_of(vec![version()], 92);
    let read = |host: &_| feed::event_page(host, "R", 91, "limit=1").is_ok();
    assert!(!over_the_wire(&peer, read, wrong())?);
    let fetch = blocks::HostFetch::new(peer.conn.connection.clone());
    use blocks::SegmentFetch;
    let read = |_: &_| fetch.earlier(Some("R"), 91, "b10", 0, 4).is_ok();
    assert!(!over_the_wire(&peer, read, wrong())?);
    let read = |_: &_| fetch.replay(Some("R"), &[91], &mut |_| Ok(())).is_ok();
    assert!(!over_the_wire(&peer, read, wrong())?);
    assert_eq!(noted(&peer), r#"("R", {"b10": 10})"#);
    // The Timeline of an active attempt lists another attempt's row.
    let mut other = listed_of_a1(91, "public.message");
    other["attempt_id"] = json!("A2");
    assert!(window_read(&peer, 2, &other, running()).is_err());
    assert_eq!(noted(&peer), r#"("R", {"b10": 10})"#);
    Ok(())
}

/// Amendment 4: the old text that was read back leaves when a reader saw a newer version, though another block is
/// selected by then, and only then.
#[test]
fn m4t04_pre_r201_the_text_read_back_leaves_when_a_reader_saw_a_newer_version() -> R {
    let (_dir, mut app, peer) = waiting(0, vec![block_event(50, "b50", "tail")], 50)?;
    let read = asked(&peer)?;
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, read, Ok(old))?;
    app.blocks.select("b50");
    pages::poll(&mut app, &peer.conn);
    let row = |app: &App| app.transcript_preview.is_some();
    assert!(row(&app), "nothing newer came");
    let query = focus(&mut app);
    focus_read(&peer, &query, vec![descriptor("b10", 91)])?;
    pages::poll(&mut app, &peer.conn);
    assert!(!row(&app), "a newer version was seen");
    Ok(())
}

/// The sources of the client that are no tests: the path under `src`, and the text without comments and test modules.
fn sources() -> R<Vec<(String, String)>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut dirs, mut found) = (vec![root.clone()], Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path.strip_prefix(&root)?.to_string_lossy().into_owned();
            if name.contains("tests") {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else if name.ends_with(".rs") {
                found.push((name, std::fs::read_to_string(&path)?));
            }
        }
    }
    Ok(found)
}

/// What reads a page or opens the stream and raises no note, by its bare name (T04PRE-R-301).
const LOWER: [&str; 5] = [
    "fetch_path",
    "read_window",
    "fetch_page",
    "load_focus",
    "open_scope",
];

/// Where `sources` ask for a Run's events or Timeline: each function that writes such a path, builds one, or has the
/// name of what reads one without a note ([`LOWER`]) anywhere in it; and whether it raises the note. An import of such
/// a name is one more place, `use`; what stands in no function (a constant, T04PRE-R-401) is another, `item`.
fn requests(sources: &[(String, String)]) -> std::collections::BTreeMap<String, bool> {
    let lower = |line: &str| {
        let mut names = line.split(|c: char| !c.is_alphanumeric() && c != '_');
        names.any(|name| LOWER.contains(&name))
    };
    let names = |line: &str| {
        let builds = line
            .split(".path(")
            .skip(1)
            .any(|rest| !rest.starts_with(')'));
        let words = [
            "/events",
            "/timeline",
            "\"events\"",
            "\"timeline\"",
            "Events::open",
            "EventStream::open",
        ];
        builds || words.iter().any(|word| line.contains(word)) || lower(line)
    };
    let mut found = std::collections::BTreeMap::new();
    for (file, text) in sources {
        let (mut test, mut inside, mut import) = (false, false, false);
        let mut functions: Vec<(String, bool, bool)> = Vec::new();
        // The functions that the line stands in: each its place in `functions`, and its margin.
        let mut open: Vec<(usize, String)> = Vec::new();
        for line in text.lines() {
            // An inline test module ends at the first `}` that stands at its margin.
            inside |= test && line.contains("mod ") && line.ends_with('{');
            test = line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test");
            if inside {
                inside = line != "}";
                continue;
            }
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            import |= code.starts_with("use ") || code.starts_with("pub") && code.contains(" use ");
            if import {
                if lower(code) || code.contains("Events") || code.contains("EventStream") {
                    found.insert(format!("{file} use"), false);
                }
                import = !code.contains(';');
                continue;
            }
            let head = code.split_once("fn ").filter(|(before, _)| {
                let words = [
                    "pub",
                    "pub(crate)",
                    "pub(super)",
                    "pub(in",
                    "crate::tui)",
                    "const",
                ];
                before.split_whitespace().all(|word| words.contains(&word))
            });
            if let Some((_, rest)) = head {
                let name = rest.split(['(', '<']).next().unwrap_or_default();
                let margin = &line[..line.len() - code.len()];
                open.push((functions.len(), margin.to_owned()));
                functions.push((format!("{file} {name}"), false, false));
            }
            if let Some((at, _)) = open.last() {
                let (_, asks, raises) = &mut functions[*at];
                *asks |= names(line);
                *raises |= line.contains("saw(");
            } else if names(line) {
                found.insert(format!("{file} item"), false);
            }
            // rustfmt's text: a function ends where `}` stands at its margin, one without a body with its signature.
            let ends = |(_, margin): &mut (usize, String)| {
                let rest = line.strip_prefix(margin.as_str()).unwrap_or_default();
                rest == "}" || rest.starts_with(')') && rest.ends_with(';')
            };
            if open.pop_if(ends).is_none() && head.is_some() && code.ends_with(['}', ';']) {
                open.pop();
            }
        }
        for (name, _, raises) in functions.into_iter().filter(|(_, asks, _)| *asks) {
            *found.entry(name).or_insert(true) &= raises;
        }
    }
    found
}

/// Amendment 4: the class is closed. Every request of a Run's events or Timeline is a listed reader's, and that one
/// raises the note; a new one fails here.
#[test]
fn m4t04_pre_r200_r201_every_request_of_events_or_a_timeline_is_a_reader_that_raises_the_note() -> R
{
    let expected = [
        ("client.rs exact_events", true),
        ("focus.rs focus_page", true),
        ("timeline.rs load_timeline", true),
        ("tui/app/blocks.rs earlier_bytes", true),
        ("tui/feed.rs active_attempts", true),
        ("tui/feed.rs read_events", true),
        // They hand the page to the readers above, unread.
        ("focus.rs fetch_path", false),
        ("focus.rs path", false),
        ("focus.rs read_window", false),
        ("timeline.rs path", false),
        // The library's: nothing of the shell calls them (a call would stand here).
        ("focus.rs fetch_page", false),
        ("focus.rs load_focus", false),
        // The stream: its events come to the App in order.
        ("client.rs open_with", false),
        // The project's newest event: only the watermark of that page is read.
        ("tui.rs reader", false),
        ("tui/feed.rs read_window", false),
        ("tui/feed.rs bootstrap", false),
        // The library's and the command line's streams: no shell, no note.
        ("client.rs open", false),
        ("client.rs open_scope", false),
        ("lib.rs open", false),
        ("follow.rs follow", false),
        // Another function of that name: the segments of an artifact.
        ("artifact.rs fetch_page", false),
        ("artifact.rs start", false),
        // No request: the transport's deadline, the view's name, a debug record.
        ("client.rs request_until", false),
        ("tui.rs write_debug_draft_at", false),
        ("tui/actions.rs spec", false),
        ("tui/app.rs open", false),
    ];
    let expected = expected.map(|(name, raises)| (name.to_owned(), raises));
    let mut sources = sources()?;
    assert!(sources.len() > 40, "the scene: {}", sources.len());
    assert_eq!(requests(&sources), expected.into());
    // Planted: each way to ask without a reader is found, and a reader that no longer raises.
    for sneaks in [
        r#"    let page = call(host, "GET", &format!("/v1/runs/{run}/events?limit=1"), None)?;"#,
        r#"    let page = call(host, "GET", &format!("{route}/timeline?limit=1"), None)?;"#,
        r#"    let page = read("events", None)?;"#,
        r#"    let page = call(host, "GET", &query.path(None, None), None)?;"#,
        r#"    let page = crate::focus::fetch_path(host, &path)?;"#,
        r#"    let page = crate::focus::read_window(host, None, None, build)?;"#,
        r#"    let view = crate::focus::load_focus(host, &query)?;"#,
        // Codex's Msource (T04PRE-R-301): however the name is written.
        "    use crate::focus::fetch_page;\n    let page = fetch_page(host, &query, None, None)?;",
        "    let page = page_reader(crate::focus::fetch_page);",
        "    let mut events = client::Events::open(&host, &run, 0)?;",
        "    let mut events = Events::open_scope(&host, None, 0)?;",
    ] {
        let text = format!("// saw(\nfn sneaks(host: &HostInfo) {{\n{sneaks}\n}}\n");
        sources.push(("tui/planted.rs".to_owned(), text));
        let found = requests(&sources);
        assert_eq!(found.get("tui/planted.rs sneaks"), Some(&false), "{sneaks}");
        sources.pop();
    }
    // Codex's Mconst (T04PRE-R-401): one that stands in no function, before the first or after another.
    for item in [
        "const READ: Page =\n    crate::focus::fetch_page;",
        "static READ: [Page; 1] = [\n    crate::focus::fetch_page,\n];",
        "impl Reads {\n    const READ: Page = {\n        let a = 1;\n        crate::focus::fetch_page\n    };\n}",
    ] {
        for text in [
            format!("{item}\nfn sneaks() {{\n    READ;\n}}\n"),
            format!("fn sneaks() {{\n    saw(host);\n}}\n{item}\n"),
            format!(
                "trait Asks {{\n    fn asks(\n        host: &HostInfo,\n    ) -> bool;\n}}\n{item}\n"
            ),
        ] {
            sources.push(("tui/planted.rs".to_owned(), text.clone()));
            let found = requests(&sources);
            assert_eq!(found.get("tui/planted.rs item"), Some(&false), "{text}");
            sources.pop();
        }
    }
    // An import of one, grouped or by another name: it is found itself, whatever its calls are called.
    for import in [
        "use crate::focus::fetch_page;",
        "use crate::focus::{FocusQuery, fetch_page as page};",
        "use crate::focus::{\n    FocusQuery,\n    read_window as window,\n};",
        "pub(super) use crate::client::Events as Stream;",
    ] {
        let text = format!("{import}\nfn sneaks() {{}}\n");
        sources.push(("tui/planted.rs".to_owned(), text));
        let found = requests(&sources);
        assert_eq!(found.get("tui/planted.rs use"), Some(&false), "{import}");
        sources.pop();
    }
    for (file, text) in &mut sources {
        if file == "focus.rs" {
            *text = text.replace("saw(host", "drop((host");
        }
    }
    assert!(
        !requests(&sources)["focus.rs focus_page"],
        "it raises nothing"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// DC-T04-PRE Amendment 6 (Codex's review round 4, T04PRE-R-300): the note decides when the bookmark ends.
// ---------------------------------------------------------------------------

/// A Focus read is on the way: the host lists #91 of `b10` when this is called, and its reader notes it before it is
/// over. Nobody polls it.
fn a_late_reader(app: &mut App, peer: &Peer) -> R<Box<dyn FnOnce()>> {
    let (query, host) = (focus(app), peer.conn.host());
    let reader = std::thread::spawn(move || crate::focus::focus_page(&host, &query, None).is_ok());
    let (mut socket, path) = peer.accept()?;
    assert!(path.contains("/timeline?"), "{path}");
    Ok(Box::new(move || {
        let page = page_of(vec![descriptor("b10", 91)], 200);
        reply(&mut socket, 200, page).expect("the host's answer");
        assert!(reader.join().expect("the reader"), "the scene: a page");
    }))
}

/// When the note is raised: before the round, after its start and before the answer is taken, after that and before the
/// answer is judged.
const MOMENTS: [&str; 3] = [
    "before the round",
    "the round began",
    "the answer was taken",
];

/// One round, in which the note is raised at `moment`; then the rounds up to the read of #91, and its answer. What is
/// wrong: the old block is selected, shown or told of, or another read is made than one of #91. (A row of the window
/// itself is drawn as inside one attachment, R-106: `old` is no text of one.)
fn raised_at(app: &mut App, peer: &Peer, moment: &'static str) -> R<Vec<String>> {
    let old = "TALE body";
    let raise = a_late_reader(app, peer)?;
    let told = met(app, "b10").told;
    if moment == MOMENTS[0] {
        raise();
    } else {
        pages::seam::put(moment, raise);
    }
    let mut red = Vec::new();
    pages::poll(app, &peer.conn);
    assert!(noted(peer).contains(": 91"), "the scene: {}", noted(peer));
    for round in 1..=3 {
        let m = met(app, "b10");
        if m.selected.is_some() || m.told != told {
            red.push(format!("round {round}: {}", m.met("not #91")));
        }
        if shown(app).contains(old) {
            red.push(format!("round {round}: the old text is shown"));
        }
        pages::poll(app, &peer.conn);
    }
    let Ok(read) = asked(peer) else {
        red.push("#91 is not read".to_owned());
        return Ok(red);
    };
    assert_eq!(read.1, 91);
    let new = vec![block_event(91, "b10", "NEW-BODY")];
    answers(app, peer, read, Ok(new))?;
    let m = met(app, "b10");
    let back = (m.selected.as_deref(), m.expanded, m.offset) == (Some("b10"), true, 1);
    let frame = shown(app);
    if !back || frame.contains(old) || !frame.contains("EW-BODY") {
        red.push(m.met("after #91"));
    }
    asks_nothing(app, peer, 50);
    Ok(red)
}

/// R-300: a reader notes #91 at any moment of the round that takes the answer to the read of #10. Whatever that answer
/// is, the note decides: the bookmark waits for #91, which is read once, and nothing of #10 is shown or said.
#[test]
fn m4t04_pre_r300_the_note_decides_at_the_place_where_the_answer_is_judged() -> R {
    type Answer = Result<Vec<Value>, u16>;
    let answers: [(&str, Answer); 5] = [
        ("this block", Ok(vec![block_event(10, "b10", "STALE body")])),
        ("not there: 404", Err(404)),
        ("not there: an empty page", Ok(vec![])),
        (
            "not there: another block",
            Ok(vec![block_event(10, "b11", "other")]),
        ),
        ("no answer: 503", Err(503)),
    ];
    let mut red = Vec::new();
    for (what, answer) in answers {
        for moment in MOMENTS {
            let (_dir, mut app, peer) = waiting_full()?;
            let (mut socket, seq) = asked(&peer)?;
            assert_eq!(seq, 10);
            match &answer {
                Ok(items) => reply(&mut socket, 200, page_of(items.clone(), seq))?,
                Err(status) => {
                    let why = json!({"code":"ERROR","message":"no event","retryable":false});
                    reply(&mut socket, *status, why)?;
                }
            }
            pages::answered(&mut app);
            for wrong in raised_at(&mut app, &peer, moment)? {
                red.push(format!("{what}, {moment}: {wrong}"));
            }
        }
    }
    assert!(red.is_empty(), "T04PRE-R-300:\n{}", red.join("\n"));
    Ok(())
}

/// R-300: the same where the block is back by itself, by the window or by a live event of #50: the note knows #91.
#[test]
fn m4t04_pre_r300_the_note_decides_whether_the_block_is_back() -> R {
    let mut red = Vec::new();
    for live in [false, true] {
        for moment in &MOMENTS[..2] {
            let (_dir, mut app) = app()?;
            let peer = Peer::new()?;
            app.install_window(window(10, vec![block_event(10, "b10", "STALE body")]));
            open_at(&mut app, 1);
            app.reset_blocks();
            let back = block_event(50, "b10", "OLDER-BODY");
            if live {
                app.install_window(window(40, vec![block_event(40, "b40", "tail")]));
                pages::poll(&mut app, &peer.conn);
                let read = asked(&peer)?;
                answers(&mut app, &peer, read, Err(503))?;
                app.event(&back);
            } else {
                app.take_note(&peer.conn.note);
                app.install_window(window(50, vec![back]));
            }
            for wrong in raised_at(&mut app, &peer, moment)? {
                red.push(format!("live {live}, {moment}: {wrong}"));
            }
        }
    }
    assert!(red.is_empty(), "T04PRE-R-300:\n{}", red.join("\n"));
    Ok(())
}

/// R-300, as Codex found it by the keys: the exact read waits, Ctrl+P to the Focus, Enter, Ctrl+P back to the Workspace.
/// The old answer is there when the round begins, the Focus page comes while the round is busy.
#[test]
fn m4t04_pre_r300_a_focus_page_that_comes_while_the_round_is_busy() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    app.install_window(window(10, vec![block_event(10, "b10", "STALE body")]));
    open_at(&mut app, 1);
    app.reset_blocks();
    app.take_note(&peer.conn.note);
    let mut tail = window(200, vec![block_event(200, "b200", "tail")]);
    tail.snapshot = running();
    app.install_window(tail);
    pages::poll(&mut app, &peer.conn);
    let (mut exact, seq) = asked(&peer)?;
    palette(&mut app, Action::Focus);
    let _ = screen(&app, 120, 30);
    app.key(key(KeyCode::Enter));
    let query = app.take_pending_focus_read().ok_or("no Focus read")?;
    app.pages.focus(&peer.conn.connection, query, None);
    let _ = screen(&app, 120, 30);
    palette(&mut app, Action::Workspace);
    let (mut focus, path) = peer.accept()?;
    assert!(path.contains("/timeline?"), "{path}");
    let old = vec![block_event(10, "b10", "STALE body")];
    reply(&mut exact, 200, page_of(old, seq))?;
    pages::answered(&mut app);
    let note = peer.conn.note.clone();
    let listed = page_of(vec![descriptor("b10", 91), descriptor("b10", 10)], 200);
    let raise = move || {
        reply(&mut focus, 200, listed).expect("the host's answer");
        let start = Instant::now();
        while !format!("{note:?}").contains(": 91") {
            assert!(start.elapsed() < Duration::from_secs(10), "not noted");
            std::thread::yield_now();
        }
    };
    pages::seam::put(MOMENTS[1], Box::new(raise));
    pages::poll(&mut app, &peer.conn);
    app.poll_blocks();
    let frame = shown(&app);
    assert!(
        app.blocks.version("b10") != Some(10) && !frame.contains("TALE body"),
        "T04PRE-R-300: {frame}"
    );
    let read = asked(&peer)?;
    assert_eq!(read.1, 91);
    let new = vec![block_event(91, "b10", "NEW-BODY")];
    answers(&mut app, &peer, read, Ok(new))?;
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Char('f')));
    app.poll_blocks();
    let frame = shown(&app);
    assert!(
        frame.contains("EW-BODY") && !frame.contains("TALE body"),
        "{frame}"
    );
    asks_nothing(&mut app, &peer, 50);
    Ok(())
}

/// Amendment 6: where the bookmark's life ends, the rule ends. A version noted after the block was selected again is as
/// inside one attachment: the block stays selected as it is, nothing is read, only the text read back leaves.
#[test]
fn m4t04_pre_r300_a_version_noted_after_the_block_is_back_moves_nothing() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let read = asked(&peer)?;
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, read, Ok(old))?;
    assert!(app.transcript.bookmark.is_none() && app.transcript_preview.is_some());
    a_late_reader(&mut app, &peer)?();
    asks_nothing(&mut app, &peer, 50);
    let m = met(&mut app, "b10");
    assert_eq!(
        (m.selected.as_deref(), m.expanded, m.offset),
        (Some("b10"), true, 1),
        "{}",
        m.met("noted later")
    );
    assert_eq!(app.blocks.version("b10"), Some(10));
    assert!(app.transcript.bookmark.is_none() && app.transcript_preview.is_none());
    Ok(())
}

/// Amendment 6: nothing is judged before the window of the attachment is there: a Focus page that names the block
/// between the Run attached again and its window leaves the bookmark waiting.
#[test]
fn m4t04_pre_r300_nothing_is_judged_before_the_window_is_there() -> R {
    let (_dir, mut app, peer) = waiting_full()?;
    let _read = asked(&peer)?;
    app.attach("R", "RUNNING");
    known_to_the_focus(&mut app, "b10", 91);
    assert_eq!(app.blocks.version("b10"), Some(91), "the scene");
    pages::poll(&mut app, &peer.conn);
    assert!(app.transcript.bookmark.is_some() && app.blocks.anchor().is_none());
    Ok(())
}

/// T04PRE-R-400: the text read back leaves for a newer version that a page of history brings, though that page is
/// installed before the round asks the note; it is not there again when that version's row has left the window.
#[test]
fn m4t04_pre_r400_the_text_read_back_leaves_for_a_version_that_history_installs() -> R {
    let row = |seq: i64| block_event(seq, &format!("b{seq}"), &format!("row {seq}"));
    let mut came_back = window(300, (271..=300).map(row).collect());
    came_back.older = true;
    let (_dir, mut app, peer) = waiting_in(1, came_back)?;
    let read = asked(&peer)?;
    let old = vec![block_event(10, "b10", "STALE body")];
    answers(&mut app, &peer, read, Ok(old))?;
    assert!(app.transcript.bookmark.is_none());
    assert!(shown(&app).contains("锚点 #10"), "{}", shown(&app));
    app.key(key(KeyCode::PageUp));
    let _ = shown(&app);
    pages::poll(&mut app, &peer.conn);
    let (mut socket, path) = peer.accept()?;
    assert!(path.contains("before_seq=271"), "{path}");
    let mut events = vec![block_event(270, "b10", "NEW-BODY")];
    events.extend((265..270).rev().map(row));
    let page = json!({"items": events, "watermark": 300, "next_cursor": "more"});
    reply(&mut socket, 200, page)?;
    pages::history_answered(&mut app);
    pages::poll(&mut app, &peer.conn);
    app.poll_blocks();
    assert!(app.transcript.has(270), "the scene: the page is installed");
    assert_eq!(app.blocks.version("b10"), Some(270));
    for _ in 0..10 {
        let _ = shown(&app);
        app.key(key(KeyCode::PageDown));
    }
    for from in (301..=371).step_by(10) {
        arrive(&mut app, from, from + 9);
        pages::poll(&mut app, &peer.conn);
        app.poll_blocks();
        let _ = shown(&app);
    }
    assert!(!app.transcript.has(270), "the scene: its row has left");
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    let frame = shown(&app);
    assert!(!frame.contains("锚点 #10"), "{frame}");
    assert!(app.transcript_preview.is_none());
    Ok(())
}
