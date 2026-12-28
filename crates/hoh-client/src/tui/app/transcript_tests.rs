//! Adversarial cache, reactivation and history ordering cases for CR-062.
use super::*;
use crate::tui::t10tx_tests::{Peer, reply};
use crate::tui::{
    Conn, feed, fold, pages, take_events,
    tests::{screen, typed},
};
use serde_json::json;
use std::time::{Duration, Instant};
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn app() -> R<(tempfile::TempDir, App)> {
    let dir = tempfile::Builder::new().prefix("t10c-window-").tempdir()?;
    let mut app = App::new("test".into(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    Ok((dir, app))
}

fn message(seq: i64, text: &str) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"P","kind":"public.message","event_id":format!("E{seq}"),
        "payload":{"text":text,"block_id":format!("b{seq}"),"speaker":"system"}})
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

#[test]
fn t10tx_resident_bytes_include_rows_folds_and_transient_replacement() -> R {
    let (_dir, mut app) = app()?;
    for seq in 1..=1150 {
        let event = if seq == 1090 {
            json!({"seq":seq,"run_id":"R","project_id":"P","kind":"future.oversize","payload":{"summary":"z".repeat(2 * 1024 * 1024)}})
        } else if seq % 11 == 0 {
            json!({"seq":seq,"run_id":"R","project_id":"P","kind":"future.opaque","payload":{"summary":"字".repeat(16000)}})
        } else {
            message(seq, &"a".repeat(16384))
        };
        app.event(&event);
        let run = app.run.as_ref().expect("attached");
        let bytes = app
            .messages
            .iter()
            .map(|r| r.text.capacity())
            .sum::<usize>()
            + run
                .folded
                .seqs
                .values()
                .map(|v| v.text.capacity())
                .sum::<usize>()
            + app.blocks.held().bytes;
        assert!(
            bytes <= 4 * 1024 * 1024,
            "{seq}: rows + fold + blocks hold {bytes}"
        );
        assert!(run.folded.seqs.len() <= 1000);
        assert!(
            run.folded.seqs.contains_key(&seq),
            "unknown or current event was skipped"
        );
        if seq == 1090 {
            assert!(run.folded.seqs[&seq].text.len() == 2 * 1024 * 1024);
            assert!(
                app.notices()
                    .iter()
                    .any(|row| row.contains("UI_UNKNOWN_EVENT")
                        && row.ends_with(&"z".repeat(2 * 1024 * 1024)))
            );
        }
        let (descriptors, bodies, metadata, parts) = app.transcript_high_water();
        assert!(
            descriptors <= 1000
                && bodies >= bytes
                && bodies <= 4 * 1024 * 1024
                && metadata <= 8 * 1024 * 1024
                && parts <= 1000
        );
    }
    assert!(screen(&app, 130, 32).join("\n").contains("#1150"));
    Ok(())
}

#[test]
fn t10tx_paged_normalization_equals_replay_for_every_field() -> R {
    let events=(1..=1153).map(|seq|{
        let (kind,payload)=match seq%11 {
            0=>("future.kind",json!({"summary":"a\u{1b}]8;;link\u{7}b"})),
            1=>("run.mode_change_pending",json!({"to":"BUILD"})),
            2=>("run.mode_changed",json!({"to":"BUILD"})),
            3=>("input.rejected",json!({"input_id":format!("i{seq}"),"role":"qa","role_epoch":7,"boundary":"turn","reason":"denied"})),
            4=>("decision.applied",json!({"decision_id":format!("d{seq}"),"kind":"cancel","basis":"basis"})),
            5=>("run.cancelled",json!({"decision_id":format!("d{}",seq-1)})),
            _=>return message(seq,&format!("visible-{seq}")),
        };
        json!({"run_id":"R","project_id":"P","event_id":format!("E{seq}"),"seq":seq,"kind":kind,"payload":payload})
    }).collect::<Vec<_>>();
    let truth = fold::fold_events(&events);
    assert_eq!(truth.seqs.len(), events.len());
    for capacity in [3, 7, 17, 1000] {
        let (_dir, mut app) = app()?;
        app.set_transcript_capacity(capacity);
        let mut received = std::collections::BTreeMap::new();
        let mut seed = 0x52acf30a9014u64;
        let mut order = (0..events.len()).collect::<Vec<_>>();
        for i in 1..order.len() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            order.swap(i, (seed as usize) % (i + 1));
        }
        for chunk in order.chunks(capacity.min(9)) {
            let mut page = chunk.iter().map(|i| events[*i].clone()).collect::<Vec<_>>();
            page.sort_by_key(|e| e["seq"].as_i64());
            for _ in 0..2 {
                app.history_page(&page);
                let run = app.run.as_ref().expect("attached");
                assert!(
                    run.folded.seqs.len() <= capacity,
                    "capacity {capacity} was exceeded"
                );
                for event in &page {
                    let seq = event["seq"].as_i64().ok_or("seq")?;
                    assert_eq!(
                        run.folded.seqs.get(&seq),
                        truth.seqs.get(&seq),
                        "cap={capacity}, seq={seq}"
                    );
                    received.insert(seq, run.folded.seqs[&seq].clone());
                }
            }
        }
        assert_eq!(received, truth.seqs);
    }
    Ok(())
}

#[test]
fn t10tx_one_block_many_parts_has_bounded_reference_state() -> R {
    for segment in [false, true] {
        let (_dir, mut app) = app()?;
        for offset in 0..2301 {
            let mut event = message(offset + 1, "x");
            let payload = &mut event["payload"];
            payload["block_id"] = json!("stream");
            payload["first_offset"] = json!(offset);
            if segment {
                payload["text"] = Value::Null;
                payload["refs"] = json!([{"artifact_id":format!("id-{offset}"),"bytes":1,"sha256":"a".repeat(64),"mime":"text/plain"}]);
            }
            app.event(&event);
            if offset % 50 == 0 {
                let pieces = app.blocks.piece_offsets("stream");
                assert!(
                    !pieces.is_empty() && pieces.len() <= 1000,
                    "offset {offset}, {} refs",
                    pieces.len()
                );
                assert!(pieces.contains(&(offset as u64)));
            }
        }
        assert!(app.blocks.knows("stream"));
        // A second block cannot allocate its first reference on top of the
        // first block's entire budget.
        for seq in 2302..=2306 {
            app.event(&message(seq, "new"));
            assert!(
                app.blocks.part_count() <= 1000,
                "references across blocks at {seq}"
            );
            assert!(app.blocks.knows(&format!("b{seq}")));
        }
    }
    Ok(())
}

#[test]
fn t10tx_noncontiguous_loaded_ranges_show_their_gap() -> R {
    let (_dir, mut app) = app()?;
    // Deliberately sparse Run: three committed Run rows, not 42 missing project seqs.
    app.set_transcript_capacity(4);
    for s in [4, 12, 40, 77] {
        app.event(&message(s, &format!("m{s}")));
    }
    app.evict_transcript_seq(12);
    app.evict_transcript_seq(40);
    let text = screen(&app, 130, 26).join("\n");
    let gap = text
        .find("未载入 2 条")
        .ok_or_else(|| format!("adjacent ranges: {text}"))?;
    assert!(text.find("m4").is_some_and(|i| i < gap) && text.find("m77").is_some_and(|i| i > gap));
    app.history_page(&[message(12, "m12"), message(40, "m40")]);
    let text = screen(&app, 130, 26).join("\n");
    assert!(!text.contains("未载入"));
    for s in [4, 12, 40, 77] {
        assert_eq!(text.matches(&format!("m{s} ")).count(), 1, "{text}");
    }
    Ok(())
}

#[test]
fn t10tx_status_snapshot_facts_survive_history_eviction() -> R {
    let (_dir, mut app) = app()?;
    app.set_transcript_capacity(3);
    let mut w = window(9900, vec![message(50, "tail")]);
    w.mode = Some(json!({"seq":3,"kind":"run.mode_change_pending","payload":{"to":"BUILD"}}));
    app.install_window(w);
    for s in [9901, 9905, 9907, 9913] {
        app.event(&message(s, "current"));
    }
    app.mark_stream_up();
    app.stream_caught_up(9999);
    app.maybe_clear_stale();
    let text = screen(&app, 160, 32).join("\n");
    assert!(text.contains("AUTO") && text.contains("待 BUILD"), "{text}");
    assert!(text.contains("已载入事件 3 · #9913"), "{text}");
    assert!(!text.contains("事件 9999") && !text.contains("#9999"));
    assert!(text.contains("已跟到 9999"), "{text}");
    assert_eq!(app.run.as_ref().expect("attached").folded.seqs.len(), 3);
    Ok(())
}

#[test]
fn t10tx_timeline_facts_bounded_while_view_closed() -> R {
    let (_dir, mut app) = app()?;
    for seq in 1..=3100 {
        app.timeline_fact(&json!({"run_id":"R","seq":seq,"kind":"candidate.frozen",
            "payload":{"candidate_id":format!("c{seq}"),"details":"d".repeat(1024)}}));
    }
    assert!(!app.timeline_active());
    assert!(
        app.timeline_fact_count() <= 1000,
        "{} resident facts",
        app.timeline_fact_count()
    );
    Ok(())
}

#[test]
fn t10tx_evicted_anchor_refetches_original_identity_and_version() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    let old = message(10, "a界e\u{301}z");
    app.install_window(window(40, vec![old.clone()]));
    app.blocks.select("b10");
    app.blocks.open();
    typed(&mut app, "草稿");
    app.evict_transcript_seq(10);
    app.reset_blocks();
    app.install_window(window(2011, vec![message(2011, "new-tail")]));
    pages::poll(&mut app, &peer.conn);
    let (mut socket, path) = peer.accept()?;
    assert!(
        path.starts_with("/v1/runs/R/events?")
            && path.contains("after_seq=9")
            && path.contains("before_seq=11"),
        "anchor lost: {path}"
    );
    reply(
        &mut socket,
        200,
        json!({"items":[old],"watermark":10,"next_cursor":null}),
    )?;
    let start = Instant::now();
    while !app.blocks.knows("b10") {
        pages::poll(&mut app, &peer.conn);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    assert_eq!(app.editor_text(), "草稿");
    assert!(screen(&app, 120, 30).join("\n").contains("a界"));
    app.event(&message(2020, "live-after-jump"));
    assert_eq!(app.blocks.anchored().as_deref(), Some("b10"));
    let shown = screen(&app, 120, 30).join("\n");
    assert!(shown.contains("a界") && shown.contains("live-after-jump"));
    assert_eq!(app.editor_text(), "草稿");
    Ok(())
}

#[test]
fn t10tx_focus_active_attempt_known_when_its_creation_is_outside_the_window() -> R {
    let (_dir, mut app) = app()?;
    let peer = Peer::new()?;
    let conn = Conn {
        note: Default::default(),
        connection: peer.conn.connection.clone(),
    };
    let run = json!({"run_id":"R","state":"RUNNING","watermark":3010,"projection":{"mode":"AUTO","active_roles":["developer"],
        "team":[{"agent":"claude","role":"developer","role_epoch":1,"session_id":"same"}],"ui":{}}});
    let link = conn.bootstrap(&run, false);
    let thread = std::thread::spawn(move || -> Result<bool, String> {
        let mut lifecycle = false;
        for _ in 0..10 {
            let (mut s, path) = peer.accept().map_err(|e| e.to_string())?;
            if path.starts_with("/v1/events?") {
                return Ok(lifecycle);
            }
            assert!(path.contains("watermark=3010"), "not pinned: {path}");
            let events = if path.contains("attempt.created") {
                lifecycle = true;
                assert!(path.contains("order=desc"));
                vec![
                    json!({"seq":4,"run_id":"R","kind":"attempt.moved","payload":{"attempt_id":"live","to":"RUNNING"}}),
                    json!({"seq":3,"run_id":"R","kind":"attempt.created","payload":{"attempt_id":"live","task_id":"T","session_id":"same","state":"PREPARED"}}),
                    json!({"seq":2,"run_id":"R","kind":"attempt.moved","payload":{"attempt_id":"old","to":"COMPLETED"}}),
                    json!({"seq":1,"run_id":"R","kind":"attempt.created","payload":{"attempt_id":"old","session_id":"same","state":"PREPARED"}}),
                ]
            } else if path.contains("/timeline?") {
                assert!(
                    path.contains("attempt_id=live")
                        && path.contains("order=desc")
                        && !path.contains("level=agent")
                        && path.contains("limit=1"),
                    "{path}"
                );
                vec![
                    json!({"seq":3,"event_id":"E3","kind":"attempt.created","level":"iteration","role":"developer","role_epoch":1,
                    "session_id":"same","attempt_id":"live","run_id":"R","block_id":"b3","summary":"live","refs":[]}),
                ]
            } else if path.contains("kinds=") {
                vec![]
            } else {
                vec![message(3010, "tail")]
            };
            reply(
                &mut s,
                200,
                json!({"items":events,"watermark":3010,"next_cursor":null}),
            )
            .map_err(|e| e.to_string())?;
        }
        Err("lifecycle probe read through the history".into())
    });
    let did_probe = thread.join().map_err(|_| "peer panic")??;
    take_events(&mut app, &link);
    drop(link);
    assert!(did_probe, "no attempt lifecycle query at snapshot H");
    assert_eq!(app.members()[0].active_attempt.as_deref(), Some("live"));
    for n in 1..1100 {
        app.event(&json!({"run_id":"R","seq":3010+n,"kind":"attempt.ended","payload":{"attempt_id":format!("other-{n}")}}));
    }
    let member = app.members().into_iter().next().ok_or("member")?;
    assert_eq!(member.active_attempt.as_deref(), Some("live"));
    app.pin_focus(member);
    let query = app.focus_query().ok_or("focus query")?;
    assert_eq!(query.attempt_id.as_deref(), Some("live"));
    assert!(app.run.as_ref().expect("attached").attempts.len() <= 1000);
    // Simulate a lifecycle fact not yet backed by an exact identity in T.
    // Even with an older attempt known for this same session, do not mix it in.
    app.run.as_mut().expect("attached").attempts.clear();
    app.event(&json!({"run_id":"R","seq":5000,"kind":"attempt.ended",
        "payload":{"attempt_id":"old","session_id":"same","role":"developer","role_epoch":1}}));
    let member = app.members().into_iter().next().ok_or("member")?;
    app.pin_focus(member);
    assert!(app.focus_query().is_none());
    app.view = View::Focus;
    assert!(
        app.focus_rows()
            .iter()
            .any(|(line, _)| line.contains("未解析"))
    );
    Ok(())
}

#[test]
fn t10tx_input_reactivation_fetches_its_own_covered_base() -> R {
    use hoh_core::persistence::InputStateItem;
    for capacity in [3, 7, 17, 1000] {
        let (_dir, mut app) = app()?;
        let peer = Peer::new()?;
        app.install_window(window(1100, Vec::new()));
        let item = |id: &str, n: i64| -> InputStateItem {
            serde_json::from_value(json!({
                "input_id":id,"accept_seq":n,"last_seq":n,"kind":"REPLY","state":"QUEUED","role":"qa",
                "role_epoch":3,"boundary":"turn","attempt_id":null,"rejection_reason":null,"rejection_source":null,
                "accept_source":{"event_seq":n,"event_id":format!("e{n}"),"kind":"input.accepted"},
                "state_source":{"event_seq":n,"event_id":format!("e{n}"),"kind":"input.queued"},"public_block_id":null
            })).expect("item")
        };
        app.run
            .as_mut()
            .expect("attached")
            .folded
            .set_input_capacity_for_test(capacity);
        app.seed_inputs(1, &[item("A", 1)]);
        let ids = (0..capacity)
            .map(|i| item(&format!("i-{i}"), i as i64 + 2))
            .collect::<Vec<_>>();
        for page in ids.chunks(100) {
            app.seed_inputs(1100, page);
        }
        assert!(
            !app.run
                .as_ref()
                .expect("attached")
                .folded
                .inputs
                .contains_key("A")
        );
        app.event(&json!({"run_id":"R","event_id":"r","seq":1201,"kind":"input.rejected","payload":{"input_id":"A","to":"REJECTED","reason":"limit"}}));
        let line = app
            .input_texts()
            .into_iter()
            .find(|l| l.contains("输入 A "))
            .ok_or("no input row")?;
        assert!(
            line.contains("更早状态载入中")
                && line.contains("REJECTED")
                && !line.contains("QUEUED"),
            "{line}"
        );
        app.event(&message(1205, "another event"));
        pages::poll(&mut app, &peer.conn);
        let (mut socket, path) = peer.accept()?;
        assert!(
            path.starts_with("/v1/runs/R/inputs?")
                && path.contains("input_id=A")
                && path.contains("watermark=1205"),
            "coverage must be the last applied seq: {path}"
        );
        let mut covered = serde_json::to_value(item("A", 1))?;
        covered["last_seq"] = json!(1201);
        covered["state"] = json!("REJECTED");
        covered["rejection_reason"] = json!("limit");
        covered["state_source"] = json!({"event_id":"r","event_seq":1201,"kind":"input.rejected"});
        covered["rejection_source"] = covered["state_source"].clone();
        reply(
            &mut socket,
            200,
            json!({"items":[covered],"watermark":1205,"next_cursor":null}),
        )?;
        let start = Instant::now();
        loop {
            pages::poll(&mut app, &peer.conn);
            if !app
                .input_texts()
                .iter()
                .any(|l| l.contains("更早状态载入中"))
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
        }
        app.seed_inputs(1100, &[item("A", 1)]);
        let store = &app.run.as_ref().expect("attached").folded;
        let a = &store.inputs["A"];
        assert_eq!(a.path, ["QUEUED", "REJECTED"]);
        assert_eq!(a.role.as_deref(), Some("qa"));
        assert_eq!(a.role_epoch, Some(3));
        assert_eq!(a.boundary.as_deref(), Some("turn"));
        assert_eq!(a.reason.as_deref(), Some("limit"));
        assert_eq!(a.last_seq, 1201);
        assert_eq!(store.input_stats("A"), (capacity, 0, Some(1205), Some("r")));
    }
    Ok(())
}

#[test]
fn t10tx_workspace_focus_timeline_page_without_hidden_archives() -> R {
    check_sparse_focus_frontier()?;
    use crate::{
        focus::{FocusQuery, load_focus},
        timeline::{
            TimelineQuery,
            detail::{DetailQuery, load_detail},
            load_timeline,
        },
    };
    for view in ["Focus", "Timeline", "Detail"] {
        let peer = Peer::new()?;
        let host = peer.conn.host();
        let work = std::thread::spawn(move || -> Result<(), String> {
            match view {
                "Focus" => {
                    load_focus(
                        &host,
                        &FocusQuery::for_attempt("R", "developer", 1, "A", None),
                    )
                    .map_err(|e| e.to_string())?;
                }
                "Timeline" => {
                    load_timeline(&host, &TimelineQuery::default()).map_err(|e| e.to_string())?;
                }
                _ => {
                    load_detail(&host, &DetailQuery { run_id: "R".into() })?;
                }
            }
            Ok(())
        });
        let mut paths = Vec::new();
        for _ in 0..if view == "Detail" { 3 } else { 1 } {
            let (mut socket, path) = peer.accept()?;
            if path == "/v1/runs/R" {
                reply(&mut socket, 200, json!({"run_id":"R","watermark":6200}))?;
            } else {
                let rows = if view == "Detail" {
                    json!([{"issue_id":"I","evidence_id":"E"}])
                } else {
                    json!([{"seq":6200,"event_id":"e","kind":"public.message","level":"agent","role":"developer",
                        "role_epoch":1,"attempt_id":"A","run_id":"R","block_id":"b","summary":"tail","refs":[]}])
                };
                reply(
                    &mut socket,
                    200,
                    json!({"watermark":6200,"items":rows,"next_cursor":"older"}),
                )?;
            }
            paths.push(path);
        }
        let begin = Instant::now();
        while !work.is_finished() && begin.elapsed() < Duration::from_secs(3) {
            assert!(
                peer.listener.accept().is_err(),
                "{view} followed a cursor without demand: {paths:?}"
            );
            std::thread::sleep(Duration::from_millis(4));
        }
        assert!(work.is_finished(), "waiting for unsolicited page");
        work.join().map_err(|_| "read panic")??;
        assert!(
            !paths.iter().any(|p| p.contains("cursor=")),
            "{view} read all: {paths:?}"
        );
        if view != "Detail" {
            assert!(
                paths[0].contains("order=desc"),
                "{view} did not seek: {paths:?}"
            );
        }
        if view == "Focus" {
            for key in ["attempt_id=A", "role=developer", "role_epoch=1"] {
                assert!(paths[0].contains(key));
            }
        }
    }
    Ok(())
}

/// AC-064-01 permits empty pages when the Timeline index scan window is
/// exhausted. H and the cursor's *original* filter must survive such a page.
fn check_sparse_focus_frontier() -> R {
    use crate::focus::{FocusQuery, focus_page};
    let peer = Peer::new()?;
    let host = peer.conn.host();
    let work = std::thread::spawn(move || -> Result<(), String> {
        let q = FocusQuery::for_attempt("R", "developer", 1, "A", None);
        let mut slice = focus_page(&host, &q, None).map_err(|e| e.to_string())?;
        assert_eq!(slice.blocks[0].seq, 6200);
        for older in [true, true, false] {
            let edge = slice.seek(older).ok_or("lost the sparse frontier")?;
            slice = focus_page(&host, &q, Some(&edge)).map_err(|e| e.to_string())?;
            assert_eq!(slice.watermark, 6200);
        }
        assert_eq!(slice.blocks[0].seq, 6200);
        Ok(())
    });
    for (step, (seq, cursor)) in [(6200, Some("c1")), (0, Some("c2")), (3, None), (6200, None)]
        .into_iter()
        .enumerate()
    {
        let (mut socket, path) = peer.accept()?;
        assert!(path.contains("attempt_id=A") && path.contains("role_epoch=1"));
        if step > 0 {
            assert!(path.contains("watermark=6200"), "{path}");
        }
        if step == 3 {
            assert!(
                path.contains("order=asc")
                    && path.contains("after_seq=3")
                    && !path.contains("cursor="),
                "{path}"
            );
        } else {
            assert!(
                path.contains("order=desc") && !path.contains("before_seq="),
                "{path}"
            );
            if step > 0 {
                assert!(path.ends_with(&format!("cursor=c{step}")), "{path}");
            }
        }
        let mut rows = Vec::new();
        if seq != 0 {
            rows.push(json!({"seq":seq,"event_id":format!("e-{seq}"),"kind":"public.message","level":"agent","role":"developer",
                "role_epoch":1,"attempt_id":"A","run_id":"R","block_id":format!("b-{seq}"),"summary":"visible","refs":[]}));
        }
        reply(
            &mut socket,
            200,
            json!({"watermark":6200,"items":rows,"next_cursor":cursor}),
        )?;
    }
    work.join().map_err(|_| "focus worker failed")??;
    Ok(())
}

#[test]
fn t10tx_prepending_wrapped_history_does_not_skip_a_screen_row() -> R {
    use crate::tui::tests::key;
    let (_dir, mut app) = app()?;
    let mut w = window(
        120,
        (61..=120)
            .map(|seq| message(seq, &format!("keep-{seq}")))
            .collect(),
    );
    w.older = true;
    app.install_window(w);
    let visible = |app: &App| {
        screen(app, 80, 24)
            .into_iter()
            .filter(|s| s.contains("public.message keep-"))
            .collect::<Vec<_>>()
    };
    let mut previous = visible(&app);
    let query = loop {
        app.key(key(KeyCode::PageUp));
        let next = visible(&app);
        assert_ne!(next, previous);
        previous = next;
        if let Some(query) = app.history_query() {
            break query;
        }
    };
    assert!(!previous.is_empty());
    let older = (1..61)
        .rev()
        .map(|seq| message(seq, &format!("older-{seq} {}", "x".repeat(112))))
        .collect::<Vec<_>>();
    app.install_history(
        json!({"items":older,"watermark":120,"next_cursor":null}),
        &query,
    );
    assert_eq!(
        visible(&app),
        previous,
        "inserting rows above the viewport moved the page"
    );
    app.event(&message(121, "new-live-row"));
    assert_eq!(
        visible(&app),
        previous,
        "a live row below displaced the page"
    );
    Ok(())
}

/// FLAKE-118 (REQ-015). A fullscreen block owns the pane. There are no transcript rows
/// to locate, even when the underlying document is scrolled away from the tail.
#[test]
fn t10tx_live_events_do_not_lay_out_a_fullscreen_block_to_find_history_rows() -> R {
    use crate::tui::tests::key;
    for (width, height) in [(80, 24), (180, 40)] {
        let (_dir, mut app) = app()?;
        app.install_window(window(
            100,
            (1..=100).map(|seq| message(seq, "history")).collect(),
        ));
        screen(&app, width, height);
        app.key(key(KeyCode::PageUp));
        assert!(app.body_scroll > 0);
        app.blocks.select("b50");
        app.blocks.full();
        app.poll_blocks();
        let shown = screen(&app, width, height);
        assert!(shown.iter().any(|line| line.contains("b50")));
        assert!(app.paint_cost.get()[0] > 0);

        app.paint_cost.set([0; 6]);
        app.event(&message(101, "live"));
        assert_eq!(app.paint_cost.get()[0], 0, "rows prepared during an event");
        assert_eq!(app.reading_bounds(), Some((101, 101)));
        assert_eq!(app.blocks.fullscreen(), Some("b50"));

        assert!(app.blocks.back());
        let visible = |app: &App| {
            screen(app, width, height)
                .into_iter()
                .filter(|line| line.contains("public.message history"))
                .collect::<Vec<_>>()
        };
        let before = visible(&app);
        assert!(!before.is_empty());
        app.event(&message(102, "next"));
        assert_eq!(visible(&app), before);
    }
    Ok(())
}

/// AC-010-04, AC-064-02. Identical tail at 100x history. Count all rows
/// prepared, including those eventually clipped, and check the actual grid.
#[test]
fn t10tx_render_cost_tracks_viewport_not_history() -> R {
    use crate::tui::tests::key;
    let mut costs = Vec::new();
    for n in [10, 1000] {
        let (_dir, mut app) = app()?;
        for seq in 2000 - n..2000 {
            app.event(&message(
                seq,
                &format!(
                    "event-{seq} {} \u{1b}]x e\u{301}界 END-{seq}",
                    // Two full tail messages must exceed the 21-row pane.
                    // Keep END-1997 entirely on the previous page.
                    "a".repeat(800)
                ),
            ));
        }
        let shown = screen(&app, 80, 24).join("\n");
        assert!(
            shown.contains("END-1999") && shown.contains("e\u{301}界"),
            "{shown}"
        );
        assert!(shown.contains("<OSC>") && !shown.contains('\u{1b}'));
        let again = screen(&app, 80, 24).join("\n");
        assert_eq!(again, shown);
        let [rows, bytes, scratch, peak, prefetched, room] = app.paint_cost.get();
        assert!(
            rows > 0 && rows <= 2 * room,
            "N={n} prepared {rows} rows for {room}"
        );
        assert!(
            bytes > 0 && bytes <= 2 * room * 80 * 4,
            "N={n} materialized {bytes} bytes"
        );
        assert!(
            peak >= scratch && peak <= 512 * 1024,
            "N={n} scratch {scratch} peak {peak}"
        );
        assert!(room > 0 && room <= 24);
        assert_eq!(prefetched, room, "missing one screen of overscan");
        costs.push((rows, bytes, prefetched));
        let hits = app.frame_body.borrow().hits.clone();
        assert!(hits.iter().any(|(_, id)| id == "b1999"));
        for (rect, id) in hits {
            let line = again
                .lines()
                .nth(usize::from(rect.y))
                .ok_or("outside grid")?;
            if line.contains("END-1999") {
                assert_eq!(id, "b1999");
            }
            assert_ne!(id, "b1995", "overscan must not get hits");
        }
        app.key(key(KeyCode::PageUp));
        let older = screen(&app, 80, 24).join("\n");
        assert!(older.contains("END-1997"), "{older}");
        assert!(!again.contains("END-1997"));
        let wrapped = app
            .messages
            .iter()
            .rev()
            .take(6)
            .rev()
            .flat_map(|row| wrap_text(&row.text, 80))
            .collect::<Vec<_>>();
        let previous = older.lines().skip(1).take(room);
        let tail = again.lines().skip(1).take(room);
        assert_eq!(
            previous.chain(tail).map(str::trim_end).collect::<Vec<_>>(),
            wrapped[wrapped.len() - 2 * room..]
                .iter()
                .map(|s| s.trim_end())
                .collect::<Vec<_>>()
        );
        app.key(key(KeyCode::PageDown));
        assert_eq!(screen(&app, 80, 24).join("\n"), again);
        // Long words and escaped, combining and double-width graphemes,
        // including a logical body much larger than the scratch observation.
        let summary = format!(
            "{} {} HUGE-END",
            "y".repeat(2 * 1024 * 1024 - 256),
            "\u{1}".repeat(16)
        );
        app.event(
            &json!({"seq":2000,"run_id":"R","kind":"future.huge","payload":{"summary":summary}}),
        );
        let end = screen(&app, 96, 30).join("\n");
        assert!(end.contains("HUGE-END") && end.contains("<C0:01>"), "{end}");
        assert!(app.paint_cost.get()[3] <= 512 * 1024);
        app.key(key(KeyCode::PageUp));
        assert!(screen(&app, 96, 30).join("\n").contains(&"y".repeat(60)));
    }
    assert_eq!(costs[0], costs[1]);
    let (_dir, mut app) = app()?;
    for seq in 1..=800 {
        let event = if seq % 2 == 0 {
            json!({"seq":seq,"run_id":"R","kind":"input.queued","payload":{"input_id":format!("i{seq}")}})
        } else {
            json!({"seq":seq,"run_id":"R","kind":"decision.applied","event_id":format!("e{seq}"),
                "payload":{"kind":"dispatch","decision_id":format!("d{seq}"),"payload":{"note":"visible-basis"}}})
        };
        app.event(&event);
    }
    let last = screen(&app, 120, 32).join("\n");
    assert!(last.contains("i800") && last.contains("QUEUED"), "{last}");
    let _ = screen(&app, 120, 32);
    let [rows, bytes, _, peak, _, room] = app.paint_cost.get();
    assert!(
        rows <= 2 * room && bytes <= 2 * room * 120 * 4 && peak <= 512 * 1024,
        "eager inputs or decisions: {rows} {bytes} {peak}"
    );
    let [inputs, decisions] = app.formatted.get();
    assert!(
        inputs > 0 && inputs <= room && decisions == 0,
        "eager formatting: {inputs} inputs, {decisions} decisions"
    );
    let mut found = false;
    for _ in 0..80 {
        app.key(key(KeyCode::PageUp));
        if screen(&app, 120, 32).join("\n").contains("visible-basis") {
            found = true;
            break;
        }
    }
    assert!(found, "offscreen decisions must remain reachable");
    Ok(())
}

/// A full input cache is above the dialogue. It must not shift the event
/// paging threshold by hundreds of rows or hide an entire incoming page.
#[test]
fn t10tx_wrapped_pages_remain_reachable_past_a_full_input_band() -> R {
    use crate::tui::tests::key;
    for incremental in [false, true] {
        let (_dir, mut app) = app()?;
        let event = |i: i64| {
            message(
                i,
                &format!(
                    "marker-{i} {}",
                    "x".repeat(if i % 13 == 0 { 190 } else { 1 })
                ),
            )
        };
        let mut w = window(1600, (1501..=1600).map(event).collect());
        w.older = true;
        app.set_transcript_capacity(200);
        app.install_window(w);
        let items=(1..=1000).map(|n|serde_json::from_value(json!({
        "input_id":format!("old-{n}"),"accept_seq":n,"last_seq":n,"kind":"REPLY","state":"QUEUED","role":"qa",
        "role_epoch":3,"boundary":"turn","attempt_id":null,"rejection_reason":null,"rejection_source":null,
        "accept_source":{"event_seq":n,"event_id":format!("e{n}"),"kind":"input.accepted"},
        "state_source":{"event_seq":n,"event_id":format!("e{n}"),"kind":"input.queued"},"public_block_id":null
    }))).collect::<Result<Vec<_>,_>>()?;
        let mut pages =
            items
                .chunks(100)
                .enumerate()
                .map(|(i, items)| hoh_core::persistence::InputsPage {
                    items: items.to_vec(),
                    watermark: 1600,
                    next_cursor: (i < 9).then(|| format!("next-{i}")),
                });
        if incremental {
            assert!(app.apply_inputs_first_page(
                "R",
                1600,
                100,
                &pages.next().ok_or("first inputs page")?
            ));
        } else {
            app.seed_inputs(1600, &items);
        }
        for older in [true, false] {
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..120 {
                for row in screen(&app, 100, 30) {
                    if let Some((_, tail)) = row.split_once("marker-")
                        && let Some(seq) = tail.split_whitespace().next()
                    {
                        seen.insert(seq.parse::<i64>()?);
                    }
                }
                if seen.contains(&if older { 1001 } else { 1600 }) {
                    break;
                }
                app.key(key(if older {
                    KeyCode::PageUp
                } else {
                    KeyCode::PageDown
                }));
                if let Some(req) = app.pending_inputs_page.take() {
                    assert!(app.apply_inputs_next_page(
                        &req,
                        &pages.next().ok_or("unexpected inputs read")?
                    ));
                }
                if let Some(read) = app.history_query() {
                    let edge = read.boundary;
                    let rows: Vec<_> = if older {
                        (1001.max(edge - 100)..edge).rev().map(event).collect()
                    } else {
                        (edge + 1..=1600.min(edge + 100)).map(event).collect()
                    };
                    let next = (older && edge > 1101).then_some("next");
                    app.install_history(
                        json!({"items":rows,"watermark":1600,"next_cursor":next}),
                        &read,
                    );
                }
            }
            for seq in 1001..=1600 {
                assert!(
                    seen.contains(&seq),
                    "skipped marker-{seq} incremental={incremental} going older={older}, saw {} markers",
                    seen.len()
                );
            }
        }
        if incremental {
            assert!(pages.next().is_none());
        }
    }
    Ok(())
}

mod fix1;
mod focus_attempt;
mod paging;
mod row_budget;

/// FLKE-R-102 (AC-012-03): the window a reconnect asks for replaces the messages, and the reconnect's own notice is
/// there after it, as the newest row. Nothing else of what the window replaces stays, and the next window takes the
/// notice as it takes every other.
#[test]
fn flke_r102_the_reconnect_notice_is_there_after_the_reconnect_s_own_window() -> R {
    let said = |app: &App| -> Vec<String> {
        let ours = |row: &String| {
            ["已重新连接", "认证失效", "earlier"]
                .iter()
                .any(|w| row.contains(w))
        };
        app.notices().into_iter().filter(ours).collect()
    };
    // `seen` events of the run were there before the refusal: none where the first window never came.
    for seen in [40, 0] {
        let (_dir, mut app) = app()?;
        if seen > 0 {
            app.install_window(window(seen, vec![message(seen, "old-tail")]));
        }
        app.note("earlier".into());
        app.set_connection(Some("host answered 403"));
        app.set_connection(None);
        let events: Vec<Value> = (41..=90)
            .map(|seq| message(seq, &format!("m{seq}")))
            .collect();
        app.install_window(window(90, events.clone()));
        let rows = app.notices();
        assert!(
            rows.last().is_some_and(|row| row.contains("已重新连接")),
            "{seen}: {rows:?}"
        );
        let text = screen(&app, 130, 26).join("\n");
        assert_eq!(text.matches("已重新连接").count(), 1, "{seen}: {text}");
        if seen > 0 {
            assert_eq!(
                said(&app).len(),
                1,
                "{seen}: the window replaces the others: {rows:?}"
            );
        }
        app.install_window(window(90, events));
        assert_eq!(said(&app), Vec::<String>::new(), "{seen}: the next window");
    }
    // Refused again before the window came: the refusal is what the user has to read.
    let (_dir, mut app) = app()?;
    app.install_window(window(40, vec![message(40, "old-tail")]));
    app.set_connection(Some("host answered 403"));
    app.set_connection(None);
    app.set_connection(Some("host answered 403"));
    app.install_window(window(41, vec![message(41, "new-tail")]));
    assert_eq!(said(&app), Vec::<String>::new(), "refused again");
    Ok(())
}
