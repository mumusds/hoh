//! M4-T05 S5b fix 4: the ledger counts a search again before the next room check (DC-S5B12-LIFETIME L8;
//! S5B12-R-250), and the three window and version guards keep their tests (S5B12-R-251). The cases are the review's
//! probes. No TEST id in the names (NAMES ruling).
use super::*;
use crate::block_action::{MAX_CACHED_BODY_BYTES, MAX_PAGE_BYTES};
use crate::tui::app::blocks::Room;

/// `big` open on its first window, with the marker at each of `at`.
fn opened(at: &[usize]) -> (Blocks, Arc<Store>) {
    let store = Arc::new(Store::default());
    let mut blocks = Blocks::new(store.clone());
    add(
        &mut blocks,
        &store,
        &segmented(&store, 1, "big", &marked_at(5 * MIB, at)),
    );
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "open", |b| b.window("big").is_some());
    (blocks, store)
}

fn text(blocks: &Blocks, id: &str) -> String {
    blocks.rows(id, ROOM).join("\n")
}

/// The host no longer has `store`'s objects: the next range or search of them fails as not found.
fn wipe(store: &Store) {
    store.objects.lock().expect("store").clear();
}

/// Search of `big` has kept a match and then failed on the next page. The window is still held.
fn failed_search() -> (Blocks, Arc<Store>) {
    let (mut blocks, store) = opened(&[MIB]);
    blocks.search_for(MARK);
    settle(&mut blocks, "the first match", |b| {
        b.match_offset() == Some(MIB as u64) && b.slots() == 0
    });
    assert!(blocks.matches_kept() > 0, "the match is held");
    wipe(&store);
    blocks.next_match(true);
    settle(&mut blocks, "the next page fails", |b| {
        b.slots() == 0 && text(b, "big").contains("读取失败")
    });
    assert!(
        blocks.matches_kept() > 0,
        "a failed search keeps the matches it already held"
    );
    assert!(blocks.window("big").is_some(), "the window is still held");
    (blocks, store)
}

/// Drop the window and leave the failed search's matches in the ledger. One page is then the whole allowance, so any
/// byte the ledger still counts for that search refuses the reload.
fn one_page_left(blocks: &mut Blocks) {
    blocks.set_external(MAX_CACHED_BODY_BYTES - 64 * 1024);
    blocks.yield_bodies();
    assert!(blocks.window("big").is_none(), "the window left");
    assert!(
        blocks.matches_kept() > 0,
        "yielding the window keeps the failed search's matches"
    );
    blocks.set_external(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES);
    assert_eq!(blocks.slots(), 0, "nothing is reading");
}

// ---- R-250: re-charge before the room check (L8) ----

#[test]
fn s5b12_fix4_r250_search_for_recharges_before_the_load() {
    // rvb2_probe_l8_stale_search_charge_blocks_immediate_load_on_search_for. A search that held matches is replaced.
    // The exactly-4 MiB body selected next must start loading in this call, not on the next poll.
    let store = Arc::new(Store::default());
    let mut blocks = Blocks::new(store.clone());
    let big = marked_at(5 * MIB, &[MIB, 3 * MIB]);
    add(&mut blocks, &store, &segmented(&store, 1, "big", &big));
    let whole_body = filler(MAX_CACHED_BODY_BYTES, 0);
    add(
        &mut blocks,
        &store,
        &segmented(&store, 2, "whole", &whole_body),
    );
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "big open", |b| b.window("big").is_some());
    blocks.search_for(MARK);
    settle(&mut blocks, "big found", |b| {
        b.match_offset() == Some(MIB as u64) && b.slots() == 0
    });
    assert!(blocks.matches_kept() > 0);
    blocks.select("whole");
    blocks.search_for("a");
    assert_eq!(
        blocks.slots(),
        1,
        "search_for replaced the old scan and the exactly-4 MiB body did not start loading (slots={})",
        blocks.slots()
    );
}

#[test]
fn s5b12_fix4_r250_open_recharges_before_the_retry() {
    // open() drops a failed search of a block whose body read also failed, then reads that body again. The read that
    // shows the error starts while the allowance still holds a page beside the matches, so they stay. The retry is the
    // next open, with one page as the whole allowance: it starts in this call only when the ledger has already let
    // those matches go. (A body that is only Idle is not this path: open leaves the search, and forget_search drops
    // it inside the refusal.)
    let (mut blocks, _store) = failed_search();
    blocks.set_external(MAX_CACHED_BODY_BYTES - 64 * 1024);
    blocks.yield_bodies();
    assert!(blocks.window("big").is_none(), "the window left");
    assert!(
        blocks.matches_kept() > 0,
        "yielding the window keeps the failed search's matches"
    );
    blocks.set_external(0);
    blocks.open();
    settle(&mut blocks, "the window read fails", |b| {
        b.slots() == 0 && text(b, "big").contains("ARTIFACT_NOT_FOUND")
    });
    assert!(
        blocks.matches_kept() > 0,
        "the failed read leaves the matches the search held"
    );
    blocks.set_external(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES);
    assert_eq!(blocks.slots(), 0, "nothing is reading");
    blocks.open();
    assert_eq!(
        blocks.slots(),
        1,
        "open cleared the failed scan and the retry did not start (slots={})",
        blocks.slots()
    );
}

#[test]
fn s5b12_fix4_r250_back_recharges_before_the_reload() {
    // Esc from full screen leaves the view, which drops a failed search, then reads the expanded body again. The
    // reload is in that call, so the ledger must already have let the matches go.
    let (mut blocks, _store) = failed_search();
    blocks.full();
    assert_eq!(
        blocks.slots(),
        0,
        "the window held is the one full screen shows"
    );
    one_page_left(&mut blocks);
    assert!(blocks.back(), "Esc leaves full screen");
    assert_eq!(
        blocks.slots(),
        1,
        "back dropped the failed scan and the reload did not start (slots={})",
        blocks.slots()
    );
}

// ---- R-251: guards already true on 53d33829 (L9, L10) ----

#[test]
fn s5b12_fix4_r251_a_match_across_the_window_end_loads_the_next() {
    // rvb2_probe_l9_match_straddling_window_end_loads_new_window. The match starts two bytes before the first
    // window ends and is longer than that, so the window that shows it is a later one.
    let store = Arc::new(Store::default());
    let x1 = MAX_PAGE_BYTES - 2;
    let body = marked_at(5 * MIB, &[x1]);
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "open w0", |b| b.window("big").is_some());
    assert_eq!(blocks.window("big").expect("w0").0, 0);
    blocks.search_for(MARK);
    settle(&mut blocks, "the match across the window end", |b| {
        b.match_offset() == Some(x1 as u64) && b.slots() == 0
    });
    let (start, text) = blocks.window("big").expect("window");
    assert!(
        start > 0,
        "the match does not fit in the first window, got start={start}"
    );
    assert!(text.contains(MARK), "the window holds the whole match");
}

#[test]
fn s5b12_fix4_r251_end_on_a_short_tail_reloads_a_full_screen() {
    // rvb2_probe_l9_end_on_short_tail_window_reloads_full_screen. A wide screen makes the short tail one row, so End
    // reads a full page instead of keeping it.
    let store = Arc::new(Store::default());
    let mut bytes = vec![b'x'; 5 * MIB];
    for i in 0..20 {
        bytes[5 * MIB - 150_000 + i * 50] = b'\n';
    }
    let hit = 5 * MIB - 500;
    bytes[hit..hit + MARK.len()].copy_from_slice(MARK.as_bytes());
    let body = String::from_utf8(bytes).expect("utf8");
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "open", |b| b.window("big").is_some());
    let wide = Room {
        width: 100_000,
        rows: 12,
    };
    let _ = blocks.rows("big", wide);
    blocks.search_for(MARK);
    settle(&mut blocks, "the hit near the end", |b| {
        b.match_offset() == Some(hit as u64) && b.slots() == 0
    });
    let (start_before, _) = blocks.window("big").expect("tail window");
    assert!(start_before > (5 * MIB - 100_000) as u64);
    let _ = blocks.rows("big", wide);
    assert!(blocks.jump(true));
    settle(&mut blocks, "End reloaded a full page", |b| b.slots() == 0);
    let (start_after, _) = blocks.window("big").expect("full tail");
    assert_eq!(
        start_after,
        (5 * MIB - MAX_PAGE_BYTES) as u64,
        "End reloads a full page when the short tail is less than a screen"
    );
}

#[test]
fn s5b12_fix4_r251_an_event_at_this_seq_ignores_a_later_descriptor() {
    // rvb2_probe_l10_event_clears_described_so_later_descriptor_ignored. The block's own event at this seq ends the
    // descriptor-only view, so a later Focus descriptor does not replace it.
    let store = Arc::new(Store::default());
    let parts = r109_parts(&store);
    let mut blocks = Blocks::new(store.clone());
    let art = |id: &str| {
        json!({"type": "artifact", "id": id,
            "sha256": sha_hex(&store.objects.lock().expect("store")[id])})
    };
    let d10: hoh_core::persistence::BlockDescriptor = serde_json::from_value(descriptor(
        10,
        "public.message",
        "blk-2p",
        "PART-1",
        json!([art("m-1")]),
    ))
    .expect("d10");
    let d12: hoh_core::persistence::BlockDescriptor = serde_json::from_value(descriptor(
        12,
        "public.message",
        "blk-2p",
        "PART-2",
        json!([art("m-2")]),
    ))
    .expect("d12");
    blocks.observe_descriptor(&d10);
    blocks.select("blk-2p");
    blocks.open();
    for job in blocks.take_jobs() {
        let crate::tui::app::blocks::Job::Resolve { tag, need } = job else {
            panic!("resolve");
        };
        let result = super::super::super::blocks::resolve_with(store.as_ref(), &tag, &need)
            .expect("resolved");
        blocks.done(crate::tui::app::blocks::JobDone::Resolved { tag, result });
    }
    settle(&mut blocks, "part 1", |b| b.loaded_body("blk-2p").is_some());
    let ev10 = parts
        .events
        .iter()
        .find(|e| e["seq"] == 10)
        .expect("the event at seq 10");
    blocks.observe("p1", Some("R"), 10, "public.message", &ev10["payload"]);
    blocks.observe_descriptor(&d12);
    assert_eq!(
        blocks.version("blk-2p"),
        Some(10),
        "the block's own event at seq 10 keeps a later descriptor from replacing it"
    );
}

// DC-S5B3-SCANEND (AC-012-01). Each exit starts with a real host search
// holding the bytes that displaced the open block's first window.
#[test]
fn s5b3_every_scan_exit_restores_the_evicted_window() {
    use ActionLayer::{Expand, Fullscreen, Search};
    use ScanExit::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ScanExit {
        Esc,
        Fold,
        Failure,
        NoMatch,
        Hit,
        Replace,
        InvalidQ29,
        OtherQ30,
        LeaveFullscreen,
    }

    let mut missing = Vec::new();
    for exit in [
        Esc,
        Fold,
        Failure,
        NoMatch,
        Hit,
        Replace,
        InvalidQ29,
        OtherQ30,
        LeaveFullscreen,
    ] {
        let name = format!("{exit:?}");
        let (mut blocks, store) = opened(&[700_000]);
        let other = "other text";
        if exit == OtherQ30 {
            add(&mut blocks, &store, &segmented(&store, 2, "other", other));
        }
        // Room for the window and even the small second body, but not
        // the reservation for a search answer beside the window.
        blocks.set_external(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES - other.len());
        assert!(blocks.window("big").is_some(), "{name}: initial window");
        let first = (exit == Failure).then(|| {
            store
                .objects
                .lock()
                .expect("store")
                .remove("big-seg00")
                .expect("segment")
        });
        blocks.search_for(if exit == NoMatch { "Z" } else { "X" });
        // The immediate Store has answered, but Blocks takes the reply only on poll.
        assert_eq!(blocks.layers(), [Expand, Search], "{name}");
        assert_eq!(blocks.slots(), 1, "{name}");
        assert!(blocks.window("big").is_none(), "{name}: expected eviction");
        bounded(&blocks, &name);

        match exit {
            Esc => assert!(blocks.back(), "{name}"),
            Fold => blocks.fold(),
            Failure => store.object("big-seg00", &first.expect("missing segment")),
            NoMatch | Hit => {}
            Replace => blocks.search_for("Y"),
            InvalidQ29 => blocks.search_for(""),
            OtherQ30 => {
                blocks.select("other");
                blocks.search_for("text");
            }
            LeaveFullscreen => {
                blocks.full();
                assert_eq!(blocks.layers(), [Expand, Search, Fullscreen], "{name}");
                assert!(blocks.back(), "{name}");
            }
        }
        settle(&mut blocks, &name, |b| b.slots() == 0);
        match exit {
            Esc | LeaveFullscreen => assert_eq!(blocks.layers(), [Expand], "{name}"),
            Fold => {
                assert!(!blocks.is_expanded("big"), "{name}");
                assert!(blocks.window("big").is_none(), "{name}: hidden reload");
                blocks.open();
            }
            Failure => assert!(text(&blocks, "big").contains("读取失败"), "{name}"),
            NoMatch | Replace => {
                let rows = text(&blocks, "big");
                let query = if exit == Replace {
                    "搜索 Y"
                } else {
                    "搜索 Z"
                };
                assert!(
                    rows.contains(query) && rows.contains("无匹配"),
                    "{name}: {rows}"
                );
            }
            Hit => assert_eq!(blocks.match_offset(), Some(700_000), "{name}"),
            InvalidQ29 => {
                assert!(text(&blocks, "big").contains("查询无效"), "{name}");
                assert_eq!(*store.searches.lock().expect("store"), 1, "{name}: L5");
            }
            OtherQ30 => {
                assert_eq!(blocks.anchored().as_deref(), Some("other"), "{name}");
                assert_eq!(blocks.match_offset(), Some(6), "{name}");
            }
        }
        assert!(blocks.is_expanded("big"), "{name}");
        if blocks.window("big").is_none()
            && !matches!(blocks.body_load("big"), Some(BodyLoad::Loading { .. }))
        {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "no window or load after {missing:?}");
}

#[test]
fn s5b3_esc_releases_kept_matches_before_reloading_the_window() {
    let (mut blocks, _store) = opened(&[700_000]);
    blocks.search_for(MARK);
    settle(&mut blocks, "match", |b| b.slots() == 0);
    assert_eq!(blocks.match_offset(), Some(700_000));
    one_page_left(&mut blocks);

    // With no answer outstanding, Esc can give the matches' bytes back
    // immediately. A poll would mask a stale charge by serving the queue.
    assert!(blocks.back());
    assert_eq!(blocks.layers(), [ActionLayer::Expand]);
    assert!(
        matches!(blocks.body_load("big"), Some(BodyLoad::Loading { .. })),
        "Esc left the window waiting despite a whole page of free space"
    );
    blocks.poll();
    assert!(blocks.window("big").is_some());
}
