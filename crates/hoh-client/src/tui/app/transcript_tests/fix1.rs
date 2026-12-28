//! Round-one reproductions. Keep the visual viewport distinct from the resident window.
use super::*;

fn row(seq: i64) -> Value {
    message(seq, &format!("item-{seq}"))
}

fn resident(app: &App) -> Vec<i64> {
    app.run
        .as_ref()
        .expect("attached")
        .folded
        .seqs
        .keys()
        .copied()
        .collect()
}

// Retain just the given islands of a 30-event Run. Keep true Run ordinals.
fn islands(app: &mut App, keep: &[i64]) {
    app.install_window(window(30, (1..=30).map(row).collect()));
    for seq in 1..=30 {
        if !keep.contains(&seq) {
            app.evict_transcript_seq(seq);
        }
    }
    app.set_transcript_capacity(keep.len());
    assert_eq!(resident(app), keep);
}

fn visible(app: &App) -> Vec<i64> {
    app.pane_lines(true, 80, 2)
        .lines
        .into_iter()
        .filter_map(|line| line.to_string().split_once("item-")?.1.trim().parse().ok())
        .collect()
}

// Position the viewport exactly as it is when the key has scrolled the
// document and the page worker takes the pending demand.
fn reading(app: &mut App, first: i64) {
    let pane = app.pane_lines(true, 80, 2);
    app.scroll_doc = pane.doc_len;
    for scroll in 0..=pane.scroll_max {
        app.body_scroll = scroll;
        if visible(app) == [first, first + 1] {
            return;
        }
    }
    panic!("cannot position the viewport at {first}");
}

fn page(app: &mut App, older: bool, boundary: i64, count: usize) {
    app.transcript.demand = Some(older);
    let read = app.history_query().expect("page request");
    assert_eq!(read.boundary, boundary, "wrong side of the viewport");
    assert!(read.limit >= count);
    let events = (1..=count as i64)
        .map(|i| row(if older { boundary - i } else { boundary + i }))
        .collect::<Vec<_>>();
    app.install_history(
        json!({"items":events,"watermark":read.h,"next_cursor":"more"}),
        &read,
    );
}

#[test]
fn t10tx_page_up_after_live_31_keeps_older_history() -> R {
    let (_dir, mut app) = app()?;
    islands(&mut app, &(11..=20).collect::<Vec<_>>());
    reading(&mut app, 11);
    app.event(&row(31));
    page(&mut app, true, 11, 8);
    assert_eq!(resident(&app), (3..=12).collect::<Vec<_>>());
    assert_eq!(visible(&app), [11, 12]);
    Ok(())
}

#[test]
fn t10tx_page_down_ignores_the_distant_older_gap() -> R {
    let (_dir, mut app) = app()?;
    islands(&mut app, &[1, 11, 12, 13, 14, 15, 16, 17, 18, 19]);
    reading(&mut app, 18);
    page(&mut app, false, 19, 8);
    assert_eq!(resident(&app), (18..=27).collect::<Vec<_>>());
    assert_eq!(visible(&app), [18, 19]);
    Ok(())
}

#[test]
fn t10tx_history_interleaves_live_rows_and_both_directions() -> R {
    let (_dir, mut app) = app()?;
    islands(&mut app, &(11..=18).collect::<Vec<_>>());
    for (live, older, boundary, after, anchor) in [
        (31, true, 11, [9, 10, 11, 12, 13, 14, 15, 16], 11),
        (32, false, 16, [12, 13, 14, 15, 16, 17, 18, 32], 14),
        (33, true, 12, [10, 11, 12, 13, 14, 15, 16, 17], 12),
        (34, false, 17, [13, 14, 15, 16, 17, 18, 19, 34], 15),
    ] {
        reading(&mut app, anchor);
        app.event(&row(live));
        page(&mut app, older, boundary, 2);
        assert_eq!(resident(&app), after, "live {live}");
        assert_eq!(visible(&app), [anchor, anchor + 1], "live {live}");
    }
    Ok(())
}

#[test]
fn t10tx_late_page_preserves_the_new_viewport_and_near_edge() -> R {
    for older in [true, false] {
        let (_dir, mut app) = app()?;
        islands(&mut app, &(11..=20).collect::<Vec<_>>());
        reading(&mut app, if older { 11 } else { 19 });
        app.transcript.demand = Some(older);
        let read = app.history_query().expect("page request");
        let anchor = if older { 18 } else { 12 };
        reading(&mut app, anchor);
        // The nearest new row is at d8. Neither the opposite row at d1
        // nor the intervening rows at d1..7 may pay for it (DC-R3 I4).
        let page = if older { [10, 9] } else { [21, 22] };
        app.install_history(
            json!({"items":page.map(row),"watermark":30,"next_cursor":null}),
            &read,
        );
        let expected = 11..=20;
        assert_eq!(resident(&app), expected.collect::<Vec<_>>());
        assert_eq!(visible(&app), [anchor, anchor + 1]);
        reading(&mut app, if older { 11 } else { 19 });
        app.transcript.demand = Some(older);
        let retry = app.history_query().expect("unfinished page");
        assert_eq!(retry.boundary, if older { 11 } else { 20 });
        app.install_history(
            json!({"items":page.map(row),"watermark":30,"next_cursor":null}),
            &retry,
        );
        assert!(page.iter().all(|s| resident(&app).contains(s)));
        reading(&mut app, if older { 9 } else { 21 });
        assert_eq!(visible(&app), if older { [9, 10] } else { [21, 22] });
    }
    Ok(())
}

#[test]
fn t10tx_bootstrap_caps_lifecycle_pages_without_guessing() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    let conn = Conn {
        note: Default::default(),
        connection: peer.conn.connection.clone(),
    };
    let run = json!({"run_id":"R","state":"RUNNING","watermark":3010,"projection":{"mode":"AUTO","active_roles":["developer"],
      "team":[{"agent":"claude","role":"developer","role_epoch":1,"session_id":"same"}],"ui":{}}});
    let link = conn.bootstrap(&run, false);
    let worker = std::thread::spawn(move || -> Result<i64, String> {
        let mut pages = 0;
        for _ in 0..12 {
            let (mut s, path) = peer.accept().map_err(|e| e.to_string())?;
            if path.starts_with("/v1/events?") {
                return Ok(pages);
            }
            assert!(path.contains("watermark=3010"), "{path}");
            let mut next = None;
            let items = if path.contains("attempt.created") {
                assert!(path.contains("order=desc") && path.contains("limit=100"));
                pages += 1;
                if pages < 5 {
                    next = Some(format!("cursor-{pages}"));
                }
                (0..100)
                    .map(|n| {
                        let seq = 3000 - (pages - 1) * 100 - n;
                        json!({"seq":seq,"run_id":"R","kind":"attempt.ended",
                      "payload":{"attempt_id":format!("old-{seq}"),"session_id":"same"}})
                    })
                    .collect()
            } else if path.contains("kinds=") {
                vec![]
            } else {
                vec![
                    json!({"seq":3010,"run_id":"R","kind":"attempt.ended","payload":{"attempt_id":"prior","role":"developer","role_epoch":1,"session_id":"same"}}),
                ]
            };
            reply(
                &mut s,
                200,
                json!({"items":items,"watermark":3010,"next_cursor":next}),
            )
            .map_err(|e| e.to_string())?;
        }
        Err("bootstrap did not start SSE".into())
    });
    let pages = worker.join().map_err(|_| "peer panic")??;
    take_events(&mut app, &link);
    drop(link);
    assert_eq!(pages, 2, "lifecycle page cap per bootstrap");
    app.pin_focus(app.members().remove(0));
    assert!(app.focus_query().is_none());
    app.view = View::Focus;
    assert!(
        app.focus_rows()
            .iter()
            .any(|(line, _)| line.contains("当前 Attempt 未解析"))
    );
    Ok(())
}

fn cache_block(app: &mut App, bytes: usize) {
    let body = message(90, &"x".repeat(bytes));
    app.blocks
        .observe("P", Some("R"), 90, "public.message", &body["payload"]);
    assert_eq!(app.blocks.held().bytes, bytes);
}

#[test]
fn t10tx_cold_block_yields_before_transcript_rows() -> R {
    let (_dir, mut app) = app()?;
    cache_block(&mut app, 3800 * 1024);
    assert!(app.blocks.anchor().is_none());
    for seq in 1..=10 {
        app.event(&message(seq, &"x".repeat(16 * 1024)));
    }
    assert_eq!(resident(&app), (1..=10).collect::<Vec<_>>());
    assert!(app.blocks.cached_offsets("b90").is_empty());
    Ok(())
}

#[test]
fn t10tx_anchor_keeps_identity_when_loaded_body_must_yield() -> R {
    let (_dir, mut app) = app()?;
    let bytes = 4045 * 1024;
    cache_block(&mut app, bytes);
    app.blocks.select("b90");
    app.blocks.open();
    let anchor = app.blocks.anchor().cloned().expect("selected");
    assert_eq!(app.blocks.loaded_body("b90").map(str::len), Some(bytes));
    app.event(&json!({"seq":91,"run_id":"R","kind":"run.waiting","payload":{"summary":"y".repeat(64*1024)}}));
    assert_eq!(resident(&app), [91]);
    assert_eq!(app.blocks.anchor(), Some(&anchor));
    assert_eq!(app.blocks.version("b90"), Some(90));
    let peak = app.transcript_high_water().1;
    assert!(peak <= 4 * 1024 * 1024, "body ledger {peak}");
    assert!(app.blocks.loaded_body("b90").is_none());
    Ok(())
}

#[test]
fn t10tx_known_oversize_summary_is_explicit_and_bounded() -> R {
    let event = json!({"seq":91,"run_id":"R","project_id":"P","kind":"run.waiting",
        "payload":{"summary":format!("prefix{}","界".repeat(1_500_000))}});
    for history in [false, true] {
        let (_dir, mut app) = app()?;
        if history {
            app.history_page(std::slice::from_ref(&event));
        } else {
            app.event(&event);
        }
        let view = &app.run.as_ref().expect("attached").folded.seqs[&91];
        assert!(view.code.is_none());
        let peak = app.transcript_high_water().1;
        assert!(peak <= 4 * 1024 * 1024, "body ledger {peak}");
        assert!(view.text.starts_with("prefix") && view.text.ends_with("…[摘要过长，仅显示前段]"));
        assert!(
            screen(&app, 100, 30)
                .join("\n")
                .contains("…[摘要过长，仅显示前段]")
        );
        app.event(&row(92));
        assert!(resident(&app).contains(&92));
    }
    Ok(())
}
