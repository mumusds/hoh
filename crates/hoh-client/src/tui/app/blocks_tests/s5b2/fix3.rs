//! M4-T05 S5b fix 3: what a body above the bound holds and where its view stands (DC-S5B12-LIFETIME addendum 1, L7-L10;
//! review findings S5B12-R-150..R-158). One admission count, one ledger that counts the search too, a resident window
//! that satisfies its seek, a refusal that changes nothing, and a Focus descriptor that always brings the newer
//! version. The bounds and the L4 and C5 invariants hold after every step ([`lives`]). The cases come from the
//! review's probes. No TEST id in the names (NAMES ruling).
use super::*;
use crate::block_action::{Anchor, BlockAction, BlockDescriptor, grapheme_count};
use crate::block_cache::{
    BlockList, BodyRequest, LoadError, LoadEvent, PageReader, PageRequest, Refusal, RequestId,
};

/// The bounds, L4 and C5 after the step `what`.
fn lives(blocks: &Blocks, what: &str) {
    bounded(blocks, what);
    assert_eq!(blocks.search_check(), Ok(()), "{what}: L4");
    assert_eq!(blocks.copy_check(), Ok(()), "{what}: C5");
}

/// [`lives`], and L8: what is really held is in the ledger, and fits beside `external`.
fn counted(blocks: &Blocks, external: usize, what: &str) {
    lives(blocks, what);
    let (ledger, real) = (blocks.held().ledger, blocks.real_bytes());
    assert!(
        real <= ledger,
        "{what}: {real} bytes are held, the ledger counts {ledger}"
    );
    assert!(
        ledger + external <= MAX_CACHED_BODY_BYTES,
        "{what}: {ledger} bytes are counted beside {external}"
    );
}

/// Polls until `done`, 30 s at most, with `check` at every step.
fn steps(
    blocks: &mut Blocks,
    what: &str,
    check: impl Fn(&Blocks, &str),
    done: impl Fn(&Blocks) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        check(blocks, what);
        if done(blocks) {
            return;
        }
        assert!(
            Instant::now() < end,
            "{what}:\n{}",
            blocks
                .anchored()
                .map(|id| text_of(blocks, &id))
                .unwrap_or_default()
        );
        blocks.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// [`steps`] with [`lives`] at every step.
fn until(blocks: &mut Blocks, what: &str, done: impl Fn(&Blocks) -> bool) {
    steps(blocks, what, lives, done);
}

/// [`steps`] with [`counted`] at every step.
fn within(blocks: &mut Blocks, external: usize, what: &str, done: impl Fn(&Blocks) -> bool) {
    steps(blocks, what, |b, what| counted(b, external, what), done);
}

fn drain(blocks: &mut Blocks, what: &str) {
    until(blocks, what, |b| b.slots() == 0);
}

fn place(blocks: &Blocks) -> Anchor {
    blocks.anchor().expect("an anchor").clone()
}

fn text_of(blocks: &Blocks, id: &str) -> String {
    blocks.rows(id, ROOM).join("\n")
}

/// The grapheme of `id`'s window held now that the body byte `at` is.
fn grapheme_at(blocks: &Blocks, id: &str, at: usize) -> usize {
    let (start, text) = blocks.window(id).expect("a window");
    grapheme_count(&text[..at - start as usize])
}

/// The routes of a [`Store`], each kind of read behind its own gate.
#[derive(Debug, Default)]
struct Gates {
    store: Store,
    /// Range reads and the host's search.
    objects: Gate,
    /// Events read again by seq: an inline part's text.
    events: Gate,
}

impl SegmentFetch for Gates {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        self.objects.take();
        self.store.range(segment, start, end)
    }

    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<crate::artifact::ArtifactSearchPage, ReaderError> {
        self.objects.take();
        self.store.search(segment, query, limit, cursor)
    }

    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&serde_json::Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        self.events.take();
        self.store.replay(run_id, seqs, take)
    }

    fn earlier(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, ReaderError> {
        self.events.take();
        self.store.earlier(run, version, id, start, end)
    }
}

// ---- L9: a resident window that satisfies a seek is used (R-150, R-155) ----

/// `big`, 5 MiB in segments with the marker at each of `at`, open on its first window; a frame of it was drawn.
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
    drain(&mut blocks, "open");
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    let _ = blocks.rows("big", ROOM);
    (blocks, store)
}

/// Every byte of the window leaves and comes back: the place and the rows are the same.
fn survives_eviction(blocks: &mut Blocks, what: &str) {
    let (before, shown) = (place(blocks), text_of(blocks, "big"));
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    assert!(
        blocks.window("big").is_none(),
        "{what}: the window was dropped"
    );
    assert_eq!(place(blocks), before, "{what}: evicted");
    blocks.set_external(0);
    blocks.open();
    drain(blocks, what);
    assert_eq!(place(blocks), before, "{what}: read again");
    assert_eq!(text_of(blocks, "big"), shown, "{what}: the same rows");
}

#[test]
fn s5b12_fix3_r150_a_hit_in_the_fresh_window_stands_at_the_hit() {
    let x1 = 100_000;
    let (mut blocks, _) = opened(&[x1, 3 * MIB]);
    blocks.search_for(MARK);
    until(&mut blocks, "x1", |b| b.match_offset() == Some(x1 as u64));
    assert_eq!(
        place(&blocks).grapheme_offset,
        grapheme_at(&blocks, "big", x1),
        "the view stands at the hit in the window that was held"
    );
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    assert!(text_of(&blocks, "big").contains(MARK));
    survives_eviction(&mut blocks, "the hit");
}

#[test]
fn s5b12_fix3_r150_home_on_a_fresh_window_leaves_no_seek_behind() {
    let (mut blocks, _) = opened(&[3 * MIB]);
    assert!(blocks.jump(false));
    for _ in 0..2 {
        let _ = blocks.rows("big", ROOM);
        assert!(blocks.page(true));
    }
    assert!(place(&blocks).grapheme_offset > 0);
    survives_eviction(&mut blocks, "two pages below Home");
}

#[test]
fn s5b12_fix3_r150_a_hit_in_the_window_held_is_used_while_end_waits() {
    // The search knows both matches of the first window. End waits for a slot behind two other bodies, so that window
    // is still held: n stands at its second match at once, End is superseded and nothing is read for either.
    let (x1, x2) = (50_000, 100_000);
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    for (seq, id) in [(1, "big"), (2, "b2"), (3, "b3")] {
        let event = segmented(&fetch.store, seq, id, &marked_at(5 * MIB, &[x1, x2]));
        add(&mut blocks, &fetch.store, &event);
    }
    fetch.objects.give(2);
    blocks.select("big");
    blocks.open();
    drain(&mut blocks, "the first window");
    let _ = blocks.rows("big", ROOM);
    blocks.search_for(MARK);
    until(&mut blocks, "x1", |b| b.match_offset() == Some(x1 as u64));
    for id in ["b2", "b3"] {
        blocks.select(id);
        blocks.open();
    }
    assert_eq!(blocks.slots(), MAX_IN_FLIGHT_PAGES);
    blocks.select("big");
    let _ = blocks.rows("big", ROOM);
    assert!(blocks.jump(true));
    lives(&blocks, "End waits");
    assert!(blocks.window("big").is_some(), "the first window is held");
    blocks.next_match(true);
    lives(&blocks, "n");
    assert_eq!(blocks.match_offset(), Some(x2 as u64));
    assert_eq!(
        (
            blocks.window("big").map(|(start, _)| start),
            place(&blocks).grapheme_offset,
        ),
        (Some(0), grapheme_at(&blocks, "big", x2)),
        "x2 is in the window held:\n{}",
        text_of(&blocks, "big")
    );
    assert!(
        !text_of(&blocks, "big").contains("等待读取槽位"),
        "nothing is waited for:\n{}",
        text_of(&blocks, "big")
    );
    let before = place(&blocks);
    fetch.objects.give(1_000);
    drain(&mut blocks, "the other bodies");
    assert_eq!(place(&blocks), before, "no seek is left behind");
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    survives_eviction(&mut blocks, "x2");
}

#[test]
fn s5b12_fix3_r150_end_in_the_window_held_reads_nothing() {
    // The window around a match near the body's end reaches that end: End needs no other one.
    let at = 5 * MIB - 50_000;
    let (mut blocks, store) = opened(&[at]);
    blocks.search_for(MARK);
    until(&mut blocks, "the hit and its window", |b| {
        b.slots() == 0 && b.window("big").is_some_and(|(start, _)| start > 0)
    });
    let (start, text) = blocks.window("big").expect("a window");
    assert_eq!(start as usize + text.len(), 5 * MIB);
    assert_eq!(
        place(&blocks).grapheme_offset,
        grapheme_at(&blocks, "big", at)
    );
    let _ = blocks.rows("big", ROOM);
    let reads = store.ranges.lock().expect("store").len();
    assert!(blocks.jump(true));
    lives(&blocks, "End");
    assert_eq!(blocks.slots(), 0, "End read the window it already had");
    let shown = text_of(&blocks, "big");
    let last = text.trim_end().lines().last().expect("a line");
    assert!(
        shown.contains(last.trim_end()),
        "the end is shown:\n{shown}"
    );
    assert_eq!(store.ranges.lock().expect("store").len(), reads);
    assert_eq!(blocks.window("big").expect("a window").0, start);
    survives_eviction(&mut blocks, "End");
}

/// Pages of one body answered from memory, at once.
#[derive(Debug)]
struct Pages {
    body: Vec<u8>,
    answers: BTreeMap<RequestId, Result<Vec<u8>, ReaderError>>,
    fail: bool,
}

impl PageReader for Pages {
    fn start(&mut self, request: &PageRequest) {
        let answer = if self.fail {
            Err(failure(ReaderErrorKind::Timeout, "timeout"))
        } else {
            Ok(self.body[request.offset..request.offset + request.len].to_vec())
        };
        self.answers.insert(request.id, answer);
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        self.answers.remove(&id)
    }
}

/// A list of one selected block `big` whose body is `body`.
fn listed(body: Vec<u8>) -> BlockList<Pages> {
    let len = body.len();
    let mut list = BlockList::new(Pages {
        body,
        answers: BTreeMap::new(),
        fail: false,
    });
    list.upsert(
        BlockDescriptor {
            block_id: "big".into(),
            kind: BlockKind::Tool,
            run_id: Some("R".into()),
            seq: 1,
        },
        len,
    );
    list.apply(BlockAction::Select("big".into()))
        .expect("selected");
    list
}

#[test]
fn s5b12_fix3_r155_a_window_refused_for_room_leaves_what_is_held() {
    let len = 5 * MIB;
    let tail = (len - 100_000, 100_000);
    let mut list = listed(vec![b'a'; len]);
    assert!(matches!(
        list.request_window("big", tail.0, MAX_PAGE_BYTES),
        BodyRequest::Started { .. }
    ));
    list.poll();
    assert_eq!(list.window("big"), Some(tail));
    list.set_external(MAX_CACHED_BODY_BYTES - 150_000);
    let refused = list.request_window("big", 0, MAX_PAGE_BYTES);
    assert!(
        matches!(refused, BodyRequest::Refused(Refusal::NoRoom { .. })),
        "{refused:?}"
    );
    assert_eq!(list.window("big"), Some(tail), "the window held before");
    assert_eq!(
        list.state().loaded_body("big").map(str::len),
        Some(tail.1),
        "and its text"
    );
    // The window it replaces makes its own room: the same request fits once its length is free beside it.
    list.set_external(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES);
    assert!(matches!(
        list.request_window("big", 0, MAX_PAGE_BYTES),
        BodyRequest::Started { .. }
    ));
    // A failed window stays the failure it is.
    list.reader_mut().fail = true;
    list.poll();
    list.request_window("big", tail.0, MAX_PAGE_BYTES);
    list.poll();
    let failed = list.body_load("big");
    assert!(matches!(failed, Some(BodyLoad::Failed(_))), "{failed:?}");
    list.set_external(MAX_CACHED_BODY_BYTES - 150_000);
    assert!(matches!(
        list.request_window("big", 0, MAX_PAGE_BYTES),
        BodyRequest::Refused(Refusal::NoRoom { .. })
    ));
    assert_eq!(list.body_load("big"), failed, "the error view");
}

#[test]
fn s5b12_fix3_r155_home_refused_for_room_keeps_the_view() {
    let at = 5 * MIB - 20_000;
    let (mut blocks, _) = opened(&[at]);
    blocks.search_for(MARK);
    until(&mut blocks, "the hit and its window", |b| {
        b.slots() == 0 && b.window("big").is_some_and(|(start, _)| start > 0)
    });
    let external = MAX_CACHED_BODY_BYTES - 150_000;
    blocks.set_external(external);
    let (window, before) = (blocks.window("big"), place(&blocks));
    assert!(window.is_some(), "a window of 85 KiB fits");
    assert!(blocks.jump(false));
    lives(&blocks, "Home has no room");
    assert_eq!(blocks.window("big"), window, "the window held is kept");
    assert_eq!(place(&blocks), before, "the view did not move");
    let shown = text_of(&blocks, "big");
    assert!(
        shown.contains("没有空间读取正文") && shown.contains(MARK),
        "the old window is shown while Home waits:\n{shown}"
    );
    // Room again: Home is read.
    blocks.set_external(0);
    blocks.poll();
    drain(&mut blocks, "Home");
    assert_eq!(blocks.window("big").expect("a window").0, 0);
    assert_eq!(place(&blocks).grapheme_offset, 0);
}

// ---- L10: a newer Focus descriptor is the block's newer version (R-151) ----

/// The Focus descriptor of message `id` at `seq` naming the stored objects `objects`.
fn focus(
    store: &Store,
    seq: i64,
    id: &str,
    objects: &[&str],
) -> hoh_core::persistence::BlockDescriptor {
    let refs: Vec<serde_json::Value> = objects
        .iter()
        .map(|object| {
            json!({"type": "artifact", "id": object,
                "sha256": sha_hex(&store.objects.lock().expect("store")[*object])})
        })
        .collect();
    serde_json::from_value(descriptor(seq, "public.message", id, "part", json!(refs)))
        .expect("a descriptor")
}

/// Message `blk-mix` in the store: a sealed part (seq 10), then an inline tail (seq 12). The whole body.
fn mixed(store: &Store) -> String {
    let (first, tail) = (filler(20_000, 0), "INLINE-TAIL");
    store.object("seg-1", first.as_bytes());
    let event = |seq: i64, payload: serde_json::Value| json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": "public.message", "payload": payload});
    store.post(&event(
        10,
        json!({"block_id": "blk-mix", "speaker": "assistant", "stream": "text", "first_offset": 0,
            "refs": [{"artifact_id": "seg-1", "sha256": sha_hex(first.as_bytes()), "bytes": first.len(),
                "mime": "text/plain; charset=utf-8", "text_kind": "text"}], "complete": false}),
    ));
    store.post(&event(
        12,
        json!({"block_id": "blk-mix", "speaker": "assistant", "stream": "text", "first_offset": first.len(),
            "text": tail, "complete": true}),
    ));
    first + tail
}

/// Answers the resolutions out of `store`, until none is asked.
fn resolve(blocks: &mut Blocks, store: &Store) {
    loop {
        let jobs = blocks.take_jobs();
        if jobs.is_empty() {
            return;
        }
        for job in jobs {
            let Job::Resolve { tag, need } = job else {
                panic!("only a resolution: {job:?}");
            };
            let result = super::super::super::blocks::resolve_with(store, &tag, &need)
                .expect("resolved from the store");
            blocks.done(JobDone::Resolved { tag, result });
            lives(blocks, "a resolution");
        }
    }
}

/// Opens `id` and reads it whole.
fn read(blocks: &mut Blocks, store: &Store, id: &str) -> String {
    blocks.select(id);
    blocks.open();
    resolve(blocks, store);
    until(blocks, id, |b| b.slots() == 0);
    blocks
        .loaded_body(id)
        .unwrap_or_else(|| panic!("{id}:\n{}", text_of(blocks, id)))
        .to_owned()
}

#[test]
fn s5b12_fix3_r151_a_newer_descriptor_while_copying_ends_the_copy_in_the_block() {
    let store = Arc::new(Store::default());
    let whole = r109_parts(&store).message;
    // While its resolution is out, while it waits for one, and while its job runs.
    for stage in ["resolving", "waiting", "running"] {
        let mut blocks = Blocks::new(store.clone());
        blocks.observe_descriptor(&focus(&store, 10, "blk-2p", &["m-1"]));
        let mut out = Vec::new();
        if stage == "waiting" {
            // Two other resolutions take the slots.
            for seq in 1..=2 {
                let id = format!("entity:task:T{seq}");
                blocks.observe(
                    "p",
                    Some("R"),
                    seq,
                    "task.moved",
                    &json!({"task_id": format!("T{seq}")}),
                );
                blocks.select(&id);
                blocks.open();
            }
            out = blocks.take_jobs();
            assert_eq!(out.len(), 2);
        }
        blocks.select("blk-2p");
        blocks.copy();
        lives(&blocks, stage);
        if stage == "running" {
            resolve_first(&mut blocks, &store);
            out = blocks.take_jobs();
            assert!(matches!(&out[..], [Job::Copy { .. }]), "{out:?}");
        }
        blocks.observe_descriptor(&focus(&store, 12, "blk-2p", &["m-2"]));
        lives(&blocks, stage);
        assert_eq!(blocks.version("blk-2p"), Some(12), "{stage}");
        assert_eq!(blocks.copy_records(), 0, "{stage}: the old copy ended");
        assert!(
            text_of(&blocks, "blk-2p").contains("复制已取消"),
            "{stage}: the block says so:\n{}",
            text_of(&blocks, "blk-2p")
        );
        for job in out {
            let answer = match &job {
                Job::Copy { .. } => job.copied(vec!["status success".to_owned()]),
                Job::Resolve { .. } => {
                    job.resolved(Err(failure(ReaderErrorKind::NotFound, "no such task")))
                }
            };
            blocks.done(answer);
            lives(&blocks, stage);
        }
        // The old resolution's answer ends nothing new; y copies the version shown now, whole.
        blocks.copy();
        lives(&blocks, stage);
        let mut length = None;
        for _ in 0..6 {
            for job in blocks.take_jobs() {
                match job {
                    Job::Copy { tag, source } => {
                        assert_eq!(tag.seq, 12, "{stage}");
                        length = Some(source.len);
                    }
                    Job::Resolve { tag, need } => {
                        let result =
                            super::super::super::blocks::resolve_with(store.as_ref(), &tag, &need)
                                .expect("resolved from the store");
                        blocks.done(JobDone::Resolved { tag, result });
                        lives(&blocks, stage);
                    }
                }
            }
        }
        assert_eq!(length, Some(whole.len() as u64), "{stage}: both parts");
    }
}

/// Answers the one resolution that is out.
fn resolve_first(blocks: &mut Blocks, store: &Store) {
    let job = blocks.take_jobs().remove(0);
    let Job::Resolve { tag, need } = job else {
        panic!("a resolution: {job:?}");
    };
    let result = super::super::super::blocks::resolve_with(store, &tag, &need)
        .expect("resolved from the store");
    blocks.done(JobDone::Resolved { tag, result });
}

#[test]
fn s5b12_fix3_r151_a_later_part_after_the_first_resolve_is_the_newer_version() {
    let store = Arc::new(Store::default());
    let whole = r109_parts(&store).message;
    let mut blocks = Blocks::new(store.clone());
    blocks.observe_descriptor(&focus(&store, 10, "blk-2p", &["m-1"]));
    assert_eq!(read(&mut blocks, &store, "blk-2p"), whole[..20_000]);
    blocks.observe_descriptor(&focus(&store, 12, "blk-2p", &["m-2"]));
    lives(&blocks, "part 2");
    assert_eq!(blocks.version("blk-2p"), Some(12), "part 2 was dropped");
    assert_eq!(read(&mut blocks, &store, "blk-2p"), whole, "both parts");
    // An older or repeated descriptor changes nothing.
    for seq in [10, 12] {
        blocks.observe_descriptor(&focus(&store, seq, "blk-2p", &["m-1"]));
        assert_eq!(blocks.version("blk-2p"), Some(12));
        assert!(blocks.loaded_body("blk-2p").is_some(), "seq {seq}");
    }
}

#[test]
fn s5b12_fix3_r151_an_inline_tail_is_the_newer_version() {
    for resolved in [false, true] {
        let store = Arc::new(Store::default());
        let whole = mixed(&store);
        let mut blocks = Blocks::new(store.clone());
        blocks.observe_descriptor(&focus(&store, 10, "blk-mix", &["seg-1"]));
        if resolved {
            assert_eq!(read(&mut blocks, &store, "blk-mix"), whole[..20_000]);
        }
        // The tail is stored inline: its descriptor names no object.
        blocks.observe_descriptor(&focus(&store, 12, "blk-mix", &[]));
        lives(&blocks, "the inline tail");
        assert_eq!(
            blocks.version("blk-mix"),
            Some(12),
            "resolved={resolved}: the inline tail was dropped"
        );
        assert_eq!(
            read(&mut blocks, &store, "blk-mix"),
            whole,
            "resolved={resolved}"
        );
    }
}

#[test]
fn s5b12_fix3_r151_a_newer_version_drops_the_failure_of_the_old_one() {
    let store = Arc::new(Store::default());
    let whole = r109_parts(&store).message;
    let mut blocks = Blocks::new(store.clone());
    blocks.observe_descriptor(&focus(&store, 10, "blk-2p", &["m-1"]));
    blocks.select("blk-2p");
    blocks.open();
    let job = blocks.take_jobs().remove(0);
    blocks.done(job.resolved(Err(failure(
        ReaderErrorKind::Timeout,
        "the old version timed out",
    ))));
    assert!(text_of(&blocks, "blk-2p").contains("timed out"));
    blocks.observe_descriptor(&focus(&store, 12, "blk-2p", &["m-2"]));
    lives(&blocks, "part 2");
    assert!(
        !text_of(&blocks, "blk-2p").contains("timed out"),
        "an old version's failure on the new one:\n{}",
        text_of(&blocks, "blk-2p")
    );
    assert_eq!(read(&mut blocks, &store, "blk-2p"), whole);
}

#[test]
fn s5b12_fix3_r151_the_blocks_own_events_and_its_descriptors_agree() {
    let store = Arc::new(Store::default());
    let parts = r109_parts(&store);
    let mut blocks = Blocks::new(store.clone());
    blocks.observe_descriptor(&focus(&store, 12, "blk-2p", &["m-2"]));
    let give = |blocks: &mut Blocks, seq: i64| {
        let event = parts
            .events
            .iter()
            .find(|e| e["seq"] == seq)
            .expect("the event");
        blocks.observe("p1", Some("R"), seq, "public.message", &event["payload"]);
    };
    // The stream reaches an older part of a block whose newer version a descriptor gave.
    give(&mut blocks, 10);
    lives(&blocks, "the older part");
    assert_eq!(
        blocks.version("blk-2p"),
        Some(12),
        "an older event took the block back"
    );
    assert_eq!(read(&mut blocks, &store, "blk-2p"), parts.message);
    // Its own event of that version comes: the body is the same.
    give(&mut blocks, 12);
    lives(&blocks, "its own event");
    assert_eq!(read(&mut blocks, &store, "blk-2p"), parts.message);
}

#[test]
fn s5b12_fix3_r151_a_descriptor_names_the_object_and_its_digest() {
    let store = Arc::new(Store::default());
    r109_parts(&store);
    let mut named = focus(&store, 10, "blk-2p", &["m-1"]);
    for other in [false, true] {
        if other {
            named.refs[0].sha256 = Some("0".repeat(64));
        }
        let mut blocks = Blocks::new(store.clone());
        blocks.observe_descriptor(&named);
        blocks.select("blk-2p");
        blocks.open();
        let job = blocks.take_jobs().remove(0);
        let Job::Resolve { tag, need } = job else {
            panic!("a resolution: {job:?}");
        };
        let result = super::super::super::blocks::resolve_with(store.as_ref(), &tag, &need)
            .expect("resolved from the store");
        assert_eq!(
            result.map(|(pieces, _)| pieces.len()).map_err(|e| e.kind),
            if other {
                Err(ReaderErrorKind::BindingMismatch)
            } else {
                Ok(1)
            },
            "another digest under the same id"
        );
    }
}

// ---- L8: the ledger counts everything held (R-153) ----

/// `small` (3.75 MiB) loaded beside the window of the open `big`: the ledger is full to the byte.
fn full_ledger(big: impl Fn(&mut Blocks, &Store)) -> (Blocks, Arc<Gates>) {
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    big(&mut blocks, &fetch.store);
    let small = filler(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES, 0);
    let small = segmented(&fetch.store, 1_000, "small", &small);
    add(&mut blocks, &fetch.store, &small);
    for id in ["small", "big"] {
        // `small` is read in 15 pages, `big`'s window in one.
        fetch.objects.give(if id == "small" { 15 } else { 0 });
        blocks.select(id);
        blocks.open();
        if id == "big" && blocks.slots() > 0 {
            fetch.events.give(1);
        }
        within(&mut blocks, 0, id, |b| b.slots() == 0 || id == "big");
        within(&mut blocks, 0, id, |b| b.loaded_body(id).is_some());
    }
    assert_eq!(blocks.held().ledger, MAX_CACHED_BODY_BYTES);
    assert_eq!(blocks.slots(), 0);
    (blocks, fetch)
}

#[test]
fn s5b12_fix3_r153_a_search_page_of_an_inline_body_is_inside_the_ledger() {
    let at = 4 * MIB;
    let (mut blocks, fetch) = full_ledger(|blocks, store| {
        streamed(blocks, store, "big", &marked_at(5 * MIB, &[at]), 16 * 1024);
    });
    blocks.search_for(MARK);
    assert_eq!(blocks.in_flight(), 1, "its first page is out");
    counted(&blocks, 0, "a search page is out");
    fetch.events.give(1_000);
    within(&mut blocks, 0, "the search", |b| {
        b.match_offset() == Some(at as u64) && b.slots() == 0
    });
}

#[test]
fn s5b12_fix3_r153_a_hosts_search_and_its_matches_are_inside_the_ledger() {
    // A hundred matches kept and the query carried over a segment's edge: what the search holds is in the ledger too.
    let want: Vec<usize> = (0..150).map(|i| 4 * MIB + 5_000 + i * 50).collect();
    let body = marked_at(5 * MIB, &want);
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    add(
        &mut blocks,
        &fetch.store,
        &segmented(&fetch.store, 1, "big", &body),
    );
    let small = filler(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES, 0);
    add(
        &mut blocks,
        &fetch.store,
        &segmented(&fetch.store, 1_000, "small", &small),
    );
    fetch.objects.give(1_000_000);
    for id in ["small", "big"] {
        blocks.select(id);
        blocks.open();
        within(&mut blocks, 0, id, |b| b.loaded_body(id).is_some());
    }
    assert_eq!(blocks.held().ledger, MAX_CACHED_BODY_BYTES);
    blocks.search_for(MARK);
    within(&mut blocks, 0, "x1", |b| {
        b.match_offset() == Some(want[0] as u64) && b.slots() == 0
    });
    for at in &want[1..] {
        blocks.next_match(true);
        within(&mut blocks, 0, "n", |b| {
            b.match_offset() == Some(*at as u64)
        });
    }
    assert_eq!(
        blocks.matches_kept(),
        crate::block_action::MAX_SEARCH_MATCHES
    );
    within(&mut blocks, 0, "the last match", |b| b.slots() == 0);
}

#[test]
fn s5b12_fix3_r153_a_search_waits_for_room_and_changes_nothing() {
    // Nothing can be evicted for it: a folded body, and the transcript holds all but 4 KiB.
    for inline in [true, false] {
        let store = Arc::new(Store::default());
        let mut blocks = Blocks::new(store.clone());
        let at = 3 * MIB;
        let body = marked_at(5 * MIB, &[at]);
        if inline {
            streamed(&mut blocks, &store, "big", &body, 16 * 1024);
        } else {
            add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
        }
        blocks.select("big");
        let external = MAX_CACHED_BODY_BYTES - 4096;
        blocks.set_external(external);
        blocks.search_for(MARK);
        for _ in 0..3 {
            counted(&blocks, external, "no room");
            assert_eq!(blocks.slots(), 0, "inline={inline}: it was asked");
            assert_eq!(blocks.match_offset(), None);
            blocks.poll();
        }
        blocks.set_external(0);
        blocks.poll();
        within(&mut blocks, 0, "room again", |b| {
            b.match_offset() == Some(at as u64) && b.slots() == 0
        });
    }
}

#[test]
fn s5b12_fix3_r153_the_last_room_is_the_searched_blocks_own_window() {
    // The transcript leaves the block its window and 4 KiB: the search reads in the window's place, and the window
    // comes back when there is no match to show.
    for (query, found) in [(MARK, Some(3 * MIB as u64)), ("NO_SUCH_MARKER", None)] {
        for inline in [true, false] {
            let store = Arc::new(Store::default());
            let mut blocks = Blocks::new(store.clone());
            let body = marked_at(5 * MIB, &[3 * MIB]);
            if inline {
                streamed(&mut blocks, &store, "big", &body, 16 * 1024);
            } else {
                add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
            }
            blocks.select("big");
            blocks.open();
            within(&mut blocks, 0, "open", |b| b.slots() == 0);
            let _ = blocks.rows("big", ROOM);
            assert!(blocks.page(true));
            let before = place(&blocks);
            let external = MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES - 8 * 1024;
            blocks.set_external(external);
            assert!(blocks.window("big").is_some());
            blocks.search_for(query);
            within(&mut blocks, external, query, |b| {
                b.slots() == 0
                    && b.window("big").is_some()
                    && !b.rows("big", ROOM).join("\n").contains("查找中")
            });
            assert_eq!(blocks.match_offset(), found, "inline={inline}");
            if found.is_none() {
                assert_eq!(place(&blocks), before, "inline={inline}: the same place");
            }
        }
    }
}

#[test]
fn s5b12_fix3_r153_a_committed_event_takes_the_room_of_a_search() {
    // The transcript's last resort: every byte the blocks hold or reserve leaves, the search's too.
    let at = 4 * MIB;
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    streamed(
        &mut blocks,
        &fetch.store,
        "big",
        &marked_at(5 * MIB, &[at]),
        16 * 1024,
    );
    blocks.select("big");
    blocks.open();
    fetch.events.give(2);
    within(&mut blocks, 0, "the window", |b| b.window("big").is_some());
    blocks.search_for(MARK);
    fetch.events.give(1);
    within(&mut blocks, 0, "a page later", |b| b.slots() == 1);
    for external in [MAX_CACHED_BODY_BYTES - 6 * 1024, MAX_CACHED_BODY_BYTES] {
        blocks.set_external(external);
        blocks.yield_bodies();
        assert!(
            blocks.resident_bytes() + external <= MAX_CACHED_BODY_BYTES,
            "{} bytes stay beside {external}",
            blocks.resident_bytes()
        );
        assert_eq!(blocks.search_check(), Ok(()), "{external}: L4");
    }
    // Nothing is held of it; it waits, and goes on by itself once there is room.
    assert!(
        text_of(&blocks, "big").contains("查找中"),
        "{}",
        text_of(&blocks, "big")
    );
    fetch.events.give(1_000);
    within(&mut blocks, MAX_CACHED_BODY_BYTES, "no room yet", |b| {
        b.slots() == 0
    });
    assert_eq!(blocks.match_offset(), None);
    blocks.set_external(0);
    within(&mut blocks, 0, "it goes on", |b| {
        b.match_offset() == Some(at as u64) && b.slots() == 0
    });
}

#[test]
fn s5b12_fix3_r153_a_body_of_the_whole_bound_loads_beside_an_ended_search() {
    // What an ended search keeps never holds back a body that fits the bound alone: it goes on from the body's start.
    let (x1, x2) = (MIB, 3 * MIB);
    let (mut blocks, store) = opened(&[x1, x2]);
    blocks.search_for(MARK);
    within(&mut blocks, 0, "x1", |b| {
        b.match_offset() == Some(x1 as u64) && b.slots() == 0
    });
    assert!(blocks.matches_kept() > 0);
    let whole = segmented(&store, 2, "whole", &filler(MAX_CACHED_BODY_BYTES, 0));
    add(&mut blocks, &store, &whole);
    blocks.select("whole");
    blocks.open();
    within(&mut blocks, 0, "the whole bound", |b| {
        b.loaded_body("whole").is_some()
    });
    blocks.select("big");
    blocks.next_match(true);
    within(&mut blocks, 0, "x2", |b| {
        b.match_offset() == Some(x2 as u64) && b.slots() == 0
    });
}

// ---- R-154: what a dropped block leaves ----

#[cfg(debug_assertions)]
#[test]
fn s5b12_fix3_r154_a_dropped_block_leaves_no_base_seek_or_search() {
    // The owner counts' place for what is kept of a block's reads: its window's base, its pending seek, its read's
    // ticket and its search.
    let held = |blocks: &Blocks| blocks.owner_counts()[16];
    let event = |seq: i64, id: &str| {
        json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
            "payload": {"block_id": id, "speaker": "assistant", "stream": "text", "first_offset": 0, "text": "ok",
                "complete": true}})
    };
    for collected in [false, true] {
        let store = Arc::new(Store::gated());
        let mut blocks = Blocks::new(store.clone());
        add(
            &mut blocks,
            &store,
            &segmented(&store, 1, "big", &marked(5 * MIB, 2 * MIB)),
        );
        add(&mut blocks, &store, &event(2, "other"));
        blocks.select("big");
        blocks.open();
        store.give(2);
        drain(&mut blocks, "open");
        blocks.search_for("NO_SUCH");
        blocks.jump(true);
        lives(&blocks, "a search and End are out");
        assert_eq!(held(&blocks), 4, "one base, one seek, one search, one read");
        if collected {
            store.objects.lock().expect("store").clear();
            blocks.set_fetch(Arc::new(Reclaimed));
            blocks.search_for("NO_SUCH_EITHER");
            store.give(100);
            until(&mut blocks, "reclaimed", |b| !b.knows("big"));
        } else {
            // The descriptor farthest from the selected block leaves at the bound: the selection follows the new ones.
            blocks.select("other");
            for seq in 3..=1_003 {
                let id = format!("m{seq}");
                add(&mut blocks, &store, &event(seq, &id));
                if seq % 50 == 0 {
                    blocks.select(&id);
                }
            }
            assert!(!blocks.knows("big"), "dropped at the descriptor bound");
            store.give(100);
        }
        assert_eq!(held(&blocks), 0, "collected={collected}");
    }
}

/// A host whose objects were all reclaimed.
#[cfg(debug_assertions)]
#[derive(Debug)]
struct Reclaimed;

#[cfg(debug_assertions)]
impl SegmentFetch for Reclaimed {
    fn range(&self, _: &BodySegment, _: u64, _: u64) -> Result<Vec<u8>, ReaderError> {
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        ))
    }

    fn search(
        &self,
        _: &BodySegment,
        _: &str,
        _: u32,
        _: Option<&str>,
    ) -> Result<crate::artifact::ArtifactSearchPage, ReaderError> {
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        ))
    }
}

// ---- L7: one admission count (R-156) ----

#[test]
fn s5b12_fix3_r156_a_copy_and_a_search_page_take_two_slots_together() {
    // Two windows are out; a search and, behind it, a copy wait. The first slot that comes back is the search page's,
    // the copy's is the next one; the window that is given up meanwhile takes nothing from the search.
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    let other = marked_at(5 * MIB, &[10]);
    streamed(
        &mut blocks,
        &fetch.store,
        "msg",
        &marked_at(5 * MIB, &[0, 3 * MIB]),
        16 * 1024,
    );
    for (seq, id) in [(2_000, "big2"), (2_001, "c1")] {
        let event = segmented(&fetch.store, seq, id, &other);
        add(&mut blocks, &fetch.store, &event);
    }
    for id in ["msg", "big2"] {
        blocks.select(id);
        blocks.open();
    }
    blocks.select("msg");
    blocks.search_for(MARK);
    blocks.select("c1");
    blocks.copy();
    lives(&blocks, "a search and a copy wait");
    fetch.objects.give(1);
    until(&mut blocks, "big2's window", |b| b.window("big2").is_some());
    lives(&blocks, "the slot it gave back");
    assert!(
        blocks.take_jobs().is_empty(),
        "the copy waits behind the search page"
    );
    blocks.yield_bodies();
    lives(&blocks, "the windows are given up");
    fetch.events.give(1);
    until(&mut blocks, "the copy's turn", |b| {
        b.window("msg").is_some() || b.match_offset().is_some() || b.in_flight() < 2
    });
    fetch.events.give(1_000);
    fetch.objects.give(1_000);
    let mut copied = false;
    let end = Instant::now() + Duration::from_secs(30);
    while !(copied && blocks.match_offset() == Some(0) && blocks.slots() == 0) {
        for job in blocks.take_jobs() {
            assert!(!copied && job.block_id() == "c1", "{job:?}");
            blocks.done(job.copied(vec!["status success".to_owned()]));
            copied = true;
        }
        lives(&blocks, "the search and the copy");
        assert!(
            Instant::now() < end,
            "copied={copied}:\n{}",
            text_of(&blocks, "msg")
        );
        blocks.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn s5b12_fix3_r156_a_body_and_a_copy_take_two_slots_together() {
    // The same for the first page of a body behind which a copy waits, beside a resolution that is out.
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    for (seq, id) in [(1, "first"), (2, "body"), (3, "c1")] {
        let event = segmented(&fetch.store, seq, id, &filler(300_000, 0));
        add(&mut blocks, &fetch.store, &event);
    }
    blocks.observe("p", Some("R"), 4, "task.moved", &json!({"task_id": "T1"}));
    for id in ["entity:task:T1", "first", "body"] {
        blocks.select(id);
        blocks.open();
    }
    blocks.select("c1");
    blocks.copy();
    let resolving = blocks.take_jobs();
    assert_eq!(resolving.len(), 1, "T1's resolution: {resolving:?}");
    lives(&blocks, "a body and a copy wait");
    // Both pages of `first`: its slot comes back twice.
    for _ in 0..2 {
        fetch.objects.give(1);
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            blocks.poll();
            lives(&blocks, "a slot comes back");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fetch.objects.give(100);
    let end = Instant::now() + Duration::from_secs(30);
    let mut copied = false;
    while !(copied && blocks.loaded_body("body").is_some() && blocks.in_flight() == 0) {
        for job in blocks.take_jobs() {
            assert_eq!(job.block_id(), "c1", "{job:?}");
            blocks.done(job.copied(vec!["status success".to_owned()]));
            copied = true;
        }
        blocks.poll();
        lives(&blocks, "the rest");
        assert!(Instant::now() < end, "copied={copied}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn s5b12_fix3_r156_the_part_budget_never_takes_the_references_of_a_read() {
    // A body of three segments is being read; its next page waits its turn when the part budget collapses its
    // references: the page is read through the frontier they became.
    let fetch = Arc::new(Gates::default());
    let mut blocks = Blocks::new(fetch.clone());
    let body = filler(3 * MIB, 0);
    let event = segmented(&fetch.store, 1, "body", &body);
    add(&mut blocks, &fetch.store, &event);
    for seq in 2..=3 {
        let task = json!({"task_id": format!("T{seq}")});
        blocks.observe("p", Some("R"), seq, "task.moved", &task);
    }
    blocks.select("entity:task:T2");
    blocks.open();
    blocks.select("body");
    blocks.open();
    blocks.select("entity:task:T3");
    blocks.open();
    assert_eq!(blocks.take_jobs().len(), 1, "T2 resolves, T3 waits");
    blocks.select("body");
    fetch.objects.give(1);
    let read = |b: &Blocks, what: &str| assert_eq!(b.search_check(), Ok(()), "{what}: L4");
    steps(
        &mut blocks,
        "its first page",
        read,
        |b| matches!(b.body_load("body"), Some(BodyLoad::Loading { received, .. }) if received > 0),
    );
    let t3 = blocks.take_jobs();
    assert_eq!(t3.len(), 1, "T3 is older than the next page: {t3:?}");
    let mut seq = 10;
    while blocks.prefix_for_test("body").is_none() {
        assert!(seq < 1_100, "the part budget is full");
        add(
            &mut blocks,
            &fetch.store,
            &json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": format!("m{seq}"), "speaker": "assistant", "stream": "text",
                    "first_offset": 0, "text": "x", "complete": true}}),
        );
        seq += 1;
    }
    blocks.done(t3[0].resolved(Err(failure(ReaderErrorKind::NotFound, "no such task"))));
    fetch.objects.give(1_000);
    fetch.events.give(1_000);
    steps(&mut blocks, "the rest of the body", read, |b| {
        !matches!(b.body_load("body"), Some(BodyLoad::Loading { .. }))
    });
    assert_eq!(
        blocks.loaded_body("body").map(|b| b == body),
        Some(true),
        "{:?}",
        blocks.body_load("body")
    );
}

// ---- R-157: the end of a window ----

#[test]
fn s5b12_fix3_r157_a_window_that_ends_in_bytes_of_no_character_fails() {
    let end = MAX_PAGE_BYTES;
    let window = |tail: &[u8]| {
        let mut body = vec![b'a'; 5 * MIB];
        body[end - tail.len()..end].copy_from_slice(tail);
        let mut list = listed(body);
        assert!(matches!(
            list.request_window("big", 0, MAX_PAGE_BYTES),
            BodyRequest::Started { .. }
        ));
        (list.poll().pop().expect("an event"), list.window("big"))
    };
    // No character begins with these, or goes on so.
    let bad: [&[u8]; 8] = [
        &[0xFF],
        &[0xC0],
        &[0xC1],
        &[0xF5],
        &[0xFE, 0x80],
        &[0xE0, 0x80],
        &[0xED, 0xA0],
        &[0xF4, 0x90, 0x80],
    ];
    for tail in bad {
        let (event, _) = window(tail);
        assert!(
            matches!(
                event,
                LoadEvent::Failed {
                    error: LoadError::InvalidUtf8 { offset },
                    ..
                } if offset == end - tail.len()
            ),
            "{tail:x?}: {event:?}"
        );
    }
    // A character that goes on in the next window is left to it.
    let cut: [&[u8]; 4] = [&[0xC3], &[0xE4, 0xB8], &[0xF0, 0x9F], &[0xF0, 0x9F, 0x98]];
    for tail in cut {
        let (event, held) = window(tail);
        assert!(
            matches!(event, LoadEvent::Loaded { .. }),
            "{tail:x?}: {event:?}"
        );
        assert_eq!(held, Some((0, end - tail.len())), "{tail:x?}");
    }
}

// ---- R-152, R-158: the review's probes, closed by fix 2 (R-105, R-107) ----

#[test]
fn s5b12_fix3_r152_r158_a_search_before_the_resolution_is_whole_and_ends_with_its_version() {
    let store = Arc::new(Store::default());
    let x1 = 3 * MIB;
    let event = segmented(&store, 10, "blk-big", &marked_at(5 * MIB, &[x1]));
    store.post(&event);
    let objects: Vec<String> = (0..5).map(|i| format!("blk-big-seg{i:02}")).collect();
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let mut blocks = Blocks::new(store.clone());
    let mut described = focus(&store, 10, "blk-big", &objects);
    described.kind = "public.tool_completed".to_owned();
    blocks.observe_descriptor(&described);
    blocks.select("blk-big");
    blocks.search_for(MARK);
    resolve(&mut blocks, &store);
    until(&mut blocks, "x1", |b| {
        b.match_offset() == Some(x1 as u64) && b.slots() == 0
    });
    assert!(blocks.search().is_none(), "no search of the first window");
    // A newer version of the block: the old one's search line is gone.
    blocks.open();
    drain(&mut blocks, "open");
    assert!(text_of(&blocks, "blk-big").contains("搜索 X标记"));
    blocks.observe(
        "p",
        Some("R"),
        12,
        "public.tool_completed",
        &json!({"block_id": "blk-big", "name": "bash", "stream": "text", "first_offset": 5 * MIB, "text": "more",
            "complete": true}),
    );
    blocks.open();
    drain(&mut blocks, "opened again");
    assert!(!text_of(&blocks, "blk-big").contains("搜索 X标记"));
    assert_eq!(blocks.match_offset(), None);
}

// ---- S5B12-F2-NOTE-1: what is text (CR-060 decision 2) ----

/// A reference to `body`, kept in the store as `id`, registered as `kind` (None: no classification) with `mime`.
fn registered(
    store: &Store,
    id: &str,
    body: &str,
    kind: Option<&str>,
    mime: &str,
) -> serde_json::Value {
    store.object(id, body.as_bytes());
    let mut row = json!({"artifact_id": id, "sha256": sha_hex(body.as_bytes()), "path": format!("objects/{id}"),
        "bytes": body.len(), "mime": mime, "kind": "public_segment", "name": "public text"});
    if let Some(kind) = kind {
        row["text_kind"] = json!(kind);
    }
    row
}

/// Each classification a reference can carry, its MIME type saying the opposite; whether the body is text.
const REGISTERED: [(Option<&str>, &str, bool); 5] = [
    (Some("text"), "application/octet-stream", true),
    (Some("binary"), "text/plain; charset=utf-8", false),
    (Some("TEXT"), "text/plain", false),
    (None, "text/plain; charset=utf-8", false),
    (None, "application/json", false),
];

#[test]
fn s5b12_fix3_note1_a_message_is_text_by_its_text_kind_only() {
    for described in [false, true] {
        for (i, (kind, mime, text)) in REGISTERED.into_iter().enumerate() {
            let what = format!("described={described} {kind:?} {mime}");
            let (store, id) = (Arc::new(Store::default()), format!("obj-{i}"));
            let body = "PUBLIC-BYTES of the object";
            let row = registered(&store, &id, body, kind, mime);
            let event = json!({"seq": 7, "project_id": "p1", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": "blk-m", "speaker": "assistant", "stream": "text", "first_offset": 0,
                    "refs": [row], "complete": true}});
            let mut blocks = Blocks::new(store.clone());
            if described {
                store.post(&event);
                blocks.observe_descriptor(&focus(&store, 7, "blk-m", &[&id]));
            } else {
                add(&mut blocks, &store, &event);
            }
            blocks.select("blk-m");
            blocks.open();
            resolve(&mut blocks, &store);
            until(&mut blocks, &what, |b| b.slots() == 0);
            let shown = text_of(&blocks, "blk-m");
            assert_eq!(
                (
                    shown.contains("PUBLIC-BYTES"),
                    shown.contains("action download")
                ),
                (text, !text),
                "{what}:\n{shown}"
            );
            assert_eq!(
                store.ranges.lock().expect("store").is_empty(),
                !text,
                "{what}: what is not text is not read"
            );
        }
    }
}

#[test]
fn s5b12_fix3_note1_an_earlier_part_is_text_by_its_text_kind_only() {
    let store = Store::default();
    for (i, (kind, mime, text)) in REGISTERED.into_iter().enumerate() {
        let body = "the part before";
        let row = registered(&store, &format!("obj-{i}"), body, kind, mime);
        let part = json!({"seq": 4, "run_id": "R", "kind": "public.tool_started",
            "payload": {"block_id": "t1", "first_offset": 0, "refs": [row]}});
        let read = super::super::super::blocks::earlier_with(
            &mut |_, _| Ok(json!({"watermark": 9, "items": [part.clone()]})),
            &mut |object, _, a, b| store.slice(object, a, b),
            Some("R"),
            9,
            "t1",
            0..body.len() as u64,
            None,
        );
        let want = if text {
            Ok(body.as_bytes().to_vec())
        } else {
            Err(ReaderErrorKind::NotText)
        };
        assert_eq!(read.map_err(|e| e.kind), want, "{kind:?} {mime}");
    }
}
