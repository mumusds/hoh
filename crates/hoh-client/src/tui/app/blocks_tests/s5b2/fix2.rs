//! M4-T05 S5b fix 2: what a late answer may still do (DC-S5B12-LIFETIME L1-L6; review findings S5B12-R-103..R-109,
//! R-111, R-112). Every read of a block carries one ticket; an answer whose ticket is no longer current frees its slot
//! and changes nothing else. The L4 invariant (a search that says it runs has a read that answers it) and the bounds
//! hold after every step ([`lives`]). The cases come from the review's probes. No TEST id in the names (NAMES ruling).
use super::*;
use crate::block_action::{Anchor, MAX_SEARCH_QUERY_BYTES};
use crate::tui::icons::IconSet;

/// The bounds and the L4 invariant, after the step `what`.
fn lives(blocks: &Blocks, what: &str) {
    bounded(blocks, what);
    assert_eq!(blocks.search_check(), Ok(()), "{what}: L4");
}

/// Polls until no slot is taken, 30 s at most, with [`lives`] at every step.
fn drain(blocks: &mut Blocks, what: &str) {
    let end = Instant::now() + Duration::from_secs(30);
    while blocks.slots() > 0 {
        assert!(Instant::now() < end, "{what}: slots not given back");
        lives(blocks, what);
        blocks.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    lives(blocks, what);
}

/// The position of the anchor: its block and its grapheme there.
fn place(blocks: &Blocks) -> Anchor {
    blocks.anchor().expect("an anchor").clone()
}

fn text_of(blocks: &Blocks, id: &str) -> String {
    blocks.rows(id, ROOM).join("\n")
}

/// `big`, a streamed tool block of 5 MiB in segments with the marker at 700,000, open on its first window; the anchor
/// two pages down, so a move of it shows.
fn opened() -> (Blocks, Arc<Store>) {
    let store = Arc::new(Store::default());
    let mut blocks = Blocks::new(store.clone());
    let mut event = segmented(&store, 1, "big", &marked_at(5 * MIB, &[700_000]));
    event["payload"]["complete"] = json!(false);
    add(&mut blocks, &store, &event);
    blocks.select("big");
    blocks.open();
    drain(&mut blocks, "open");
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    let _ = blocks.rows("big", ROOM);
    assert!(blocks.page(true));
    let _ = blocks.rows("big", ROOM);
    assert!(blocks.page(true));
    assert!(place(&blocks).grapheme_offset > 0);
    (blocks, store)
}

/// The next version of `big`: one more streamed part after its 5 MiB.
fn next_part(blocks: &mut Blocks, store: &Store) {
    let part = json!({"seq": 2, "project_id": "p", "run_id": "R", "kind": "public.tool_completed",
        "payload": {"block_id": "big", "name": "bash", "stream": "text", "first_offset": 5 * MIB, "text": "more",
            "complete": true}});
    add(blocks, store, &part);
    lives(blocks, "a newer version");
}

#[test]
fn s5b12_fix2_r103_the_window_of_a_replaced_search_never_moves_the_anchor() {
    let (mut blocks, _) = opened();
    let before = place(&blocks);
    blocks.search_for(MARK);
    lives(&blocks, "the first search");
    blocks.poll();
    assert_eq!(blocks.match_offset(), Some(700_000), "the match is known");
    assert_eq!(blocks.in_flight(), 1, "and its window is still out");
    blocks.search_for("NO_SUCH_MARKER");
    lives(&blocks, "the second search");
    drain(&mut blocks, "the second search's answers");
    assert_eq!(blocks.match_offset(), None);
    assert!(text_of(&blocks, "big").contains("无匹配"));
    assert_eq!(
        place(&blocks),
        before,
        "the retired match moved the view of the new search"
    );
    assert_eq!(blocks.window("big").expect("a window").0, 0);
}

#[test]
fn s5b12_fix2_r103_an_end_asked_on_the_old_version_never_moves_the_new_one() {
    let (mut blocks, store) = opened();
    blocks.jump(true);
    assert_eq!(blocks.in_flight(), 1);
    next_part(&mut blocks, &store);
    blocks.open();
    lives(&blocks, "opened again");
    drain(&mut blocks, "both answers");
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    assert_eq!(
        place(&blocks).grapheme_offset,
        0,
        "the old End moved the new version's first page"
    );
}

/// VIEW1-STOP-1: End is the block's while the page it asked for is read, and until its end is shown.
#[test]
fn view1_stop1_end_is_the_blocks_until_its_last_page_is_shown() {
    let (mut blocks, _) = opened();
    assert!(blocks.end(), "asked for");
    assert_eq!(blocks.in_flight(), 1);
    assert!(blocks.end(), "still read");
    drain(&mut blocks, "End");
    let _ = blocks.rows("big", ROOM);
    assert!(!blocks.end(), "it is shown");
    assert!(blocks.jump(false));
    drain(&mut blocks, "Home");
    assert!(blocks.end(), "away from it again");
}

/// The same while other blocks take every slot: the last page waits its turn, and the page shown until then has a body.
#[test]
fn view1_stop1_end_is_the_blocks_while_its_last_page_waits_for_a_slot() {
    let (mut blocks, store) = opened();
    for seq in 0..crate::block_action::MAX_IN_FLIGHT_PAGES {
        let id = format!("other-{seq}");
        let event = segmented(&store, 10 + seq as i64, &id, &marked_at(5 * MIB, &[]));
        add(&mut blocks, &store, &event);
        blocks.select(&id);
        blocks.open();
    }
    blocks.select("big");
    assert!(blocks.end(), "asked for");
    assert!(blocks.has_body("big"), "the page shown before");
    assert!(blocks.end(), "still waits");
    drain(&mut blocks, "all of them");
    let _ = blocks.rows("big", ROOM);
    assert!(!blocks.end(), "it is shown");
}

#[test]
fn s5b12_fix2_r104_a_failed_retired_window_never_fails_the_block() {
    let (mut blocks, store) = opened();
    store.objects.lock().expect("store").remove("big-seg04");
    blocks.jump(true);
    assert_eq!(blocks.in_flight(), 1);
    blocks.jump(false);
    lives(&blocks, "Home");
    drain(&mut blocks, "both answers");
    assert_eq!(
        blocks.window("big").map(|(start, _)| start),
        Some(0),
        "Home is read although the End before it failed: {:?}",
        blocks.body_load("big")
    );
    assert!(!text_of(&blocks, "big").contains("404"));
    // The same End, still wanted when its answer comes, fails the block in place.
    blocks.jump(true);
    drain(&mut blocks, "End alone");
    assert!(text_of(&blocks, "big").contains("404"));
}

#[test]
fn s5b12_fix2_r104_a_failed_resolution_of_a_view_that_was_left_is_asked_again() {
    let mut blocks = Blocks::new(Arc::new(Store::default()));
    let id = blocks
        .observe(
            "p",
            Some("R"),
            1,
            "evidence.recorded",
            &json!({"evidence_id": "E1", "candidate_id": "C1", "kind": "check", "artifacts": []}),
        )
        .expect("a block");
    let fails = |job: &Job| {
        job.resolved(Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
        )))
    };
    blocks.select(&id);
    blocks.open();
    let left = blocks.take_jobs();
    assert_eq!(left.len(), 1);
    blocks.fold();
    blocks.open();
    lives(&blocks, "opened again while the first resolution is out");
    assert!(blocks.take_jobs().is_empty(), "one resolution at a time");
    blocks.done(fails(&left[0]));
    lives(&blocks, "the first resolution failed");
    assert!(
        !text_of(&blocks, &id).contains("404"),
        "the failure of a view that was left is shown:\n{}",
        text_of(&blocks, &id)
    );
    let now = blocks.take_jobs();
    assert_eq!(now.len(), 1, "what is open now is asked for again");
    blocks.done(fails(&now[0]));
    assert!(text_of(&blocks, &id).contains("404"), "its own failure is");
    assert!(blocks.take_jobs().is_empty(), "and it is not asked again");
    // Folded for good, the block says nothing of a view it is no longer in.
    blocks.open();
    let last = blocks.take_jobs();
    blocks.fold();
    blocks.done(fails(&last[0]));
    assert!(blocks.take_jobs().is_empty());
    assert_eq!(text_of(&blocks, &id), "");
}

/// `big` in a Focus view, 5 MiB in segments with the marker at `at`, known from its timeline descriptor only and
/// selected, folded.
fn described(dir: &std::path::Path, at: usize) -> (App, Arc<Store>) {
    let (mut app, _) = workspace(dir);
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    let event = segmented(&store, 10, "big", &marked_at(5 * MIB, &[at]));
    store.post(&event);
    let refs: Vec<_> = event["payload"]["refs"]
        .as_array()
        .expect("refs")
        .iter()
        .map(|r| json!({"type": "artifact", "id": r["artifact_id"], "sha256": r["sha256"]}))
        .collect();
    focus_on(
        &mut app,
        json!([descriptor(
            10,
            "public.tool_completed",
            "big",
            "big result",
            json!(refs)
        )]),
    );
    select_by_keys(&mut app, "big");
    (app, store)
}

/// Answers the resolutions `jobs` from `store`.
fn resolve(app: &mut App, store: &Store, jobs: Vec<Job>) {
    for job in jobs {
        let Job::Resolve { tag, need } = job else {
            panic!("only a resolution: {job:?}");
        };
        let result = super::super::super::blocks::resolve_with(store, &tag, &need)
            .expect("a probe is resolved from the store");
        app.blocks.done(JobDone::Resolved { tag, result });
        lives(&app.blocks, "the resolution");
    }
}

#[test]
fn s5b12_fix2_r105_a_search_asked_before_the_resolution_runs_over_the_whole_body() {
    let dir = tempfile::tempdir().expect("tempdir");
    let at = 3 * MIB + 100;
    let (mut app, store) = described(dir.path(), at);
    app.key(key(KeyCode::Enter));
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1, "the length is asked first");
    app.blocks.search_for(MARK);
    lives(&app.blocks, "a search before the resolution");
    resolve(&mut app, &store, jobs);
    drain(&mut app.blocks, "the search's answers");
    assert_eq!(
        app.blocks.match_offset(),
        Some(at as u64),
        "the search asked first finds what the same search asked later finds:\n{}",
        text_of(&app.blocks, "big")
    );
}

#[test]
fn s5b12_fix2_r105_a_search_of_a_folded_block_asks_for_its_body_itself() {
    // Nothing read the body yet: the search does, the resolution first where there is one.
    let store = Arc::new(Store::default());
    let mut blocks = Blocks::new(store.clone());
    let event = segmented(&store, 1, "small", &marked_at(MIB, &[700_000]));
    add(&mut blocks, &store, &event);
    blocks.select("small");
    blocks.search_for(MARK);
    lives(&blocks, "a search of a folded block");
    assert_eq!(blocks.slots(), 1, "its body is asked for");
    drain(&mut blocks, "the body");
    assert_eq!(blocks.match_offset(), Some(700_000));

    let dir = tempfile::tempdir().expect("tempdir");
    let at = 3 * MIB + 100;
    let (mut app, store) = described(dir.path(), at);
    app.blocks.search_for(MARK);
    lives(&app.blocks, "a search of a folded block not resolved yet");
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1, "its resolution is asked for");
    resolve(&mut app, &store, jobs);
    drain(&mut app.blocks, "the search's answers");
    assert_eq!(app.blocks.match_offset(), Some(at as u64));
}

/// What ends the view of `big` while its End window is out, and the place the view must be at afterwards.
fn closed_during_end(what: &str, full: bool, close: impl Fn(&mut Blocks)) {
    let (mut blocks, _) = opened();
    if full {
        blocks.full();
        drain(&mut blocks, "fullscreen");
    }
    let before = place(&blocks);
    blocks.jump(true);
    assert_eq!(blocks.in_flight(), 1, "{what}: the End window is out");
    close(&mut blocks);
    lives(&blocks, what);
    drain(&mut blocks, what);
    assert_eq!(
        place(&blocks),
        before,
        "{what}: a late window moved the view that was left"
    );
    // Open again, the same place of the same window comes back.
    blocks.open();
    drain(&mut blocks, what);
    assert_eq!(blocks.window("big").expect("a window").0, 0, "{what}");
    assert_eq!(place(&blocks), before, "{what}: opened again");
}

#[test]
fn s5b12_fix2_r106_a_window_asked_before_fold_or_esc_never_moves_the_anchor() {
    closed_during_end("fold", false, |b| b.fold());
    closed_during_end("Esc", false, |b| assert!(b.back()));
    closed_during_end("Esc from fullscreen", true, |b| assert!(b.back()));
}

#[test]
fn s5b12_fix2_r106_a_search_left_by_fold_or_esc_never_moves_the_anchor() {
    for (what, full) in [("fold", false), ("Esc from fullscreen", true)] {
        for polls in [0, 1] {
            let (mut blocks, _) = opened();
            if full {
                blocks.full();
            }
            let before = place(&blocks);
            blocks.search_for(MARK);
            for _ in 0..polls {
                // Its first hit is known; the window around it is out.
                blocks.poll();
                assert_eq!(blocks.match_offset(), Some(700_000));
            }
            if full {
                // The scan itself is the top layer, even before its first answer (Q16).
                assert!(blocks.back());
                assert_eq!(
                    blocks.layers(),
                    [ActionLayer::Expand, ActionLayer::Fullscreen]
                );
                assert_eq!(blocks.fullscreen(), Some("big"));
                assert_eq!(blocks.match_offset(), None);
                assert_eq!(place(&blocks), before);
                assert!(blocks.back());
                assert!(blocks.fullscreen().is_none());
            } else {
                blocks.fold();
                assert!(!blocks.is_expanded("big"));
            }
            lives(&blocks, what);
            drain(&mut blocks, what);
            assert_eq!(
                place(&blocks),
                before,
                "{what} after {polls} answers: a late answer moved the view"
            );
        }
    }
}

#[test]
fn s5b12_fix2_r106_esc_from_fullscreen_returns_to_the_window_it_left() {
    // The return point's grapheme is one of the window shown when fullscreen was entered, not of the one it is left on.
    let (mut blocks, _) = opened();
    let before = place(&blocks);
    let shown = blocks.rows("big", ROOM);
    blocks.full();
    blocks.jump(true);
    drain(&mut blocks, "End in fullscreen");
    assert!(blocks.window("big").expect("a window").0 > 0);
    assert!(blocks.back());
    lives(&blocks, "Esc");
    drain(&mut blocks, "Esc");
    assert_eq!(place(&blocks), before);
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    assert_eq!(blocks.rows("big", ROOM), shown, "the same rows come back");
}

#[test]
fn s5b12_fix2_r107_a_new_version_ends_the_searches_of_the_old_one() {
    // A search whose segment fails, answered after the version it was asked on was replaced.
    let (mut blocks, store) = opened();
    store.objects.lock().expect("store").remove("big-seg00");
    blocks.search_for(MARK);
    assert_eq!(blocks.slots(), 1);
    next_part(&mut blocks, &store);
    drain(&mut blocks, "the old search's failure");
    let shown = text_of(&blocks, "big");
    assert!(
        !shown.contains("搜索 X标记") && !shown.contains("404"),
        "an old failure on a new version:\n{shown}"
    );
    // A finished search of the old version.
    let (mut blocks, store) = opened();
    blocks.search_for(MARK);
    drain(&mut blocks, "the search");
    assert_eq!(blocks.match_offset(), Some(700_000));
    next_part(&mut blocks, &store);
    blocks.open();
    drain(&mut blocks, "opened again");
    assert_eq!(
        blocks.match_offset(),
        None,
        "the previous version's match is still shown"
    );
    assert!(!text_of(&blocks, "big").contains("搜索 X标记"));
}

#[test]
fn s5b12_fix2_r107_the_failure_of_a_replaced_search_never_ends_the_new_one() {
    let (mut blocks, store) = opened();
    let late = failure(ReaderErrorKind::Timeout, "the replaced search timed out");
    blocks.set_fetch(Arc::new(Fails(late)));
    blocks.search_for("NO_SUCH_MARKER");
    assert_eq!(blocks.slots(), 1, "its request is out");
    blocks.set_fetch(store);
    blocks.search_for(MARK);
    lives(&blocks, "the new search");
    drain(&mut blocks, "both searches' answers");
    assert_eq!(blocks.match_offset(), Some(700_000));
    assert!(!text_of(&blocks, "big").contains("timed out"));
}

/// A host that fails every read of a body the same way.
#[derive(Debug)]
struct Fails(ReaderError);

impl SegmentFetch for Fails {
    fn range(&self, _: &BodySegment, _: u64, _: u64) -> Result<Vec<u8>, ReaderError> {
        Err(self.0.clone())
    }

    fn search(
        &self,
        _: &BodySegment,
        _: &str,
        _: u32,
        _: Option<&str>,
    ) -> Result<crate::artifact::ArtifactSearchPage, ReaderError> {
        Err(self.0.clone())
    }

    fn immediate(&self) -> bool {
        true
    }
}

#[test]
fn s5b12_fix2_r108_a_search_of_a_reclaimed_object_is_unrecoverable_as_its_window_is() {
    let reclaimed = failure(
        ReaderErrorKind::NotFound,
        "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
    );
    let after = |ask: &dyn Fn(&mut Blocks)| {
        let (mut blocks, _) = opened();
        blocks.observe(
            "p",
            Some("R"),
            2,
            "public.message",
            &json!({"block_id": "other", "text": "kept"}),
        );
        blocks.set_fetch(Arc::new(Fails(reclaimed.clone())));
        ask(&mut blocks);
        lives(&blocks, "asked");
        drain(&mut blocks, "answered");
        (
            blocks.anchored(),
            blocks.knows("big"),
            blocks.take_notes().len(),
        )
    };
    let window = after(&|b| {
        b.jump(true);
    });
    assert_eq!(window, (Some("other".to_owned()), false, 1), "Q9, a window");
    assert_eq!(after(&|b| b.search_for(MARK)), window, "Q9, a search");
    // Any other failure stays with the search: the block keeps its body and says why.
    for (kind, detail) in [
        (ReaderErrorKind::Forbidden, "HTTP 403 FORBIDDEN"),
        (
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
        ),
        (ReaderErrorKind::Timeout, "timeout"),
    ] {
        let (mut blocks, _) = opened();
        blocks.set_fetch(Arc::new(Fails(failure(kind, detail))));
        blocks.search_for(MARK);
        drain(&mut blocks, detail);
        assert_eq!(blocks.anchored().as_deref(), Some("big"), "{detail}");
        let shown = text_of(&blocks, "big");
        assert!(
            shown.contains(&format!("读取失败 {detail}")) && !shown.contains("查找中"),
            "{shown}"
        );
    }
}

#[test]
fn s5b12_fix2_r109_an_end_answered_after_a_resize_stands_at_the_new_screens_end() {
    let store = Arc::new(Store::default());
    let body = ("0123456789".repeat(8) + "\n").repeat(65_000) + "LASTEND";
    let small = Room {
        width: 80,
        rows: 12,
    };
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    blocks.open();
    drain(&mut blocks, "open");
    let _ = blocks.rows("big", ROOM);
    assert!(blocks.jump(true));
    assert_eq!(blocks.in_flight(), 1);
    // The terminal is narrower when the answer comes: every body line takes two rows now.
    let _ = blocks.rows("big", small);
    drain(&mut blocks, "End");
    let shown = blocks.rows("big", small).join("\n");
    assert!(
        shown.contains("LASTEND"),
        "End does not show the end:\n{shown}"
    );
    let first = place(&blocks);
    assert!(blocks.jump(true));
    drain(&mut blocks, "End again");
    assert_eq!(
        place(&blocks),
        first,
        "the second End is where the first is"
    );
    // The same in fullscreen, whose rows are the pane's less the block's other lines.
    blocks.jump(false);
    drain(&mut blocks, "Home");
    blocks.full();
    let wide = Room {
        width: 118,
        rows: 30,
    };
    let narrow = Room {
        width: 70,
        rows: 18,
    };
    let _ = blocks.fullscreen_rows(wide, IconSet::Auto);
    assert!(blocks.jump(true));
    assert_eq!(blocks.in_flight(), 1);
    let _ = blocks.fullscreen_rows(narrow, IconSet::Auto);
    drain(&mut blocks, "End in fullscreen");
    let (_, rows) = blocks
        .fullscreen_rows(narrow, IconSet::Auto)
        .expect("fullscreen");
    assert!(
        rows.iter().take(narrow.rows).any(|r| r.contains("LASTEND")),
        "End in fullscreen does not show the end:\n{}",
        rows.join("\n")
    );
}

/// `query` over a body above the bound that starts with it: its first match, and the block's rows.
fn searched(inline: bool, query: &str) -> (Option<u64>, String) {
    let store = Arc::new(Store::default());
    let mut blocks = Blocks::new(store.clone());
    let body = query.to_owned() + &"b".repeat(4 * MIB + 100);
    if inline {
        streamed(&mut blocks, &store, "big", &body, 16 * 1024);
    } else {
        add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    }
    blocks.select("big");
    blocks.open();
    drain(&mut blocks, "open");
    blocks.search_for(query);
    lives(&blocks, "the search");
    drain(&mut blocks, "the search's answers");
    (blocks.match_offset(), text_of(&blocks, "big"))
}

#[test]
fn s5b12_fix2_r111_a_query_is_1_to_256_bytes_on_every_path() {
    const BOUND: &str = "query must be 1 to 256 UTF-8 bytes";
    let long = "a".repeat(MAX_SEARCH_QUERY_BYTES + 1);
    for inline in [true, false] {
        let (found, shown) = searched(inline, &long);
        assert_eq!(found, None, "inline={inline}: a 257-byte query ran");
        assert!(shown.contains(BOUND), "inline={inline}:\n{shown}");
        let (found, shown) = searched(inline, &long[1..]);
        assert_eq!(found, Some(0), "inline={inline}: a 256-byte query runs");
        assert!(!shown.contains(BOUND), "inline={inline}:\n{shown}");
    }
    // A body that is loaded whole takes the same bound, and says nothing of the search before.
    let mut blocks = Blocks::new(Arc::new(Store::default()));
    blocks.observe(
        "p",
        Some("R"),
        1,
        "public.message",
        &json!({"block_id": "small", "speaker": "assistant", "first_offset": 0, "complete": true,
            "text": format!("{long} end")}),
    );
    blocks.select("small");
    blocks.open();
    blocks.search_for("end");
    assert_eq!(blocks.match_offset(), Some(long.len() as u64 + 1));
    blocks.search_for(&long);
    lives(&blocks, "a loaded body");
    assert_eq!(blocks.match_offset(), None);
    let shown = text_of(&blocks, "small");
    assert!(
        shown.contains(BOUND) && !shown.contains("搜索 end"),
        "{shown}"
    );
    blocks.search_for(&long[1..]);
    assert_eq!(blocks.match_offset(), Some(0));
    assert!(!text_of(&blocks, "small").contains(BOUND));
}

#[test]
fn s5b12_fix2_r112_a_body_that_cannot_be_searched_says_so_at_once() {
    let row = json!({"artifact_id": "A", "sha256": "s-A", "path": "objects/A", "bytes": 25,
        "mime": "application/octet-stream", "kind": "candidate_diff", "name": "candidate.diff"});
    let cases = [
        (
            "a diff that was not stored",
            "candidate.frozen",
            json!({"candidate_id": "C3", "diff": null, "diff_reason": "no_base"}),
            "no_base",
        ),
        (
            "an object shown by its metadata",
            "candidate.frozen",
            json!({"candidate_id": "C4", "artifacts": [row]}),
            "无法搜索",
        ),
    ];
    for (what, kind, payload, reason) in cases {
        let mut blocks = Blocks::new(Arc::new(Store::default()));
        let id = blocks
            .observe("p", Some("R"), 1, kind, &payload)
            .expect("a block");
        blocks.select(&id);
        blocks.open();
        blocks.search_for("newquery");
        assert_eq!(blocks.search_check(), Ok(()), "{what}");
        let shown = text_of(&blocks, &id);
        assert!(
            shown
                .lines()
                .any(|l| l.contains("搜索 newquery") && l.contains(reason)),
            "{what}: no word of the search:\n{shown}"
        );
        assert!(!shown.contains("查找中"), "{what}:\n{shown}");
        assert_eq!(blocks.slots(), 0, "{what}: nothing is asked");
    }
    // A resolution that fails ends the search that waited for it; a retry does not bring it back.
    let mut blocks = Blocks::new(Arc::new(Store::default()));
    let id = blocks
        .observe(
            "p",
            Some("R"),
            1,
            "evidence.recorded",
            &json!({"evidence_id": "E1", "candidate_id": "C1", "kind": "check", "artifacts": []}),
        )
        .expect("a block");
    blocks.select(&id);
    blocks.open();
    blocks.search_for("newquery");
    assert_eq!(blocks.search_check(), Ok(()), "the resolution is out");
    let job = blocks.take_jobs().remove(0);
    blocks.done(job.resolved(Err(failure(
        ReaderErrorKind::NotFound,
        "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
    ))));
    assert_eq!(blocks.search_check(), Ok(()), "the failed resolution");
    let shown = text_of(&blocks, &id);
    assert!(
        shown
            .lines()
            .any(|l| l.contains("搜索 newquery") && l.contains("无法搜索")),
        "the search still waits:\n{shown}"
    );
}
