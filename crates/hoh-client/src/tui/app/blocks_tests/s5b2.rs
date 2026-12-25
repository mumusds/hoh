//! M4-T05 S5b-2: bodies above the 4 MiB cache bound (REQ-012; plan section 5.2, slice S5b-2; lead rulings Q1, Q4).
//! A body above the bound keeps one window of at most 256 KiB (512 KiB while a new window replaces it) charged to the
//! one 4 MiB body ledger; every read of it goes through the one admission of two reads in flight; its search scans the
//! body page by page with a carry across page and segment edges; eviction drops window bytes only, never the anchor.
//! The scripted host answers as the product's routes do: artifact Range reads, exact Event reads by seq and Run Event
//! pages (CR-062 E, assembled by the product's own `earlier_with`). Also TOOLSTREAM-R-109's regressions (T31a/T31b of
//! DC-T05-TOOLSTREAM r2 Q10), named `test_012_01_*` (lead NAMES ruling).
use super::fix2::Gate;
use super::*;
use crate::block_action::{
    MAX_CACHED_BODY_BYTES, MAX_CACHED_DESCRIPTORS, MAX_IN_FLIGHT_PAGES, MAX_PAGE_BYTES,
};
use crate::tui::app::blocks::{Blocks, Room};
use sha2::Digest as _;

mod append;
mod fix2;
mod fix3;
mod fix4;

const MIB: usize = 1024 * 1024;
/// The search marker: seven bytes, two of its characters multi-byte, never in the filler.
const MARK: &str = "X标记";

fn sha_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Exactly `len` bytes of UTF-8 filler (multi-byte characters, no `X`), starting with line number `from`.
fn filler(len: usize, from: usize) -> String {
    let mut out = String::with_capacity(len);
    let mut i = from;
    while out.len() < len {
        let line = format!("{i:07} 行 abc 中文字符 é\n");
        if out.len() + line.len() > len {
            break;
        }
        out.push_str(&line);
        i += 1;
    }
    while out.len() < len {
        out.push(' ');
    }
    out
}

/// A `len`-byte body with the marker at 0, at `middle` and at `len - MARK.len()`.
fn marked(len: usize, middle: usize) -> String {
    let mut body = String::with_capacity(len);
    body.push_str(MARK);
    body.push_str(&filler(middle - MARK.len(), 0));
    body.push_str(MARK);
    body.push_str(&filler(len - middle - 2 * MARK.len(), 900_000));
    body.push_str(MARK);
    assert_eq!(body.len(), len);
    body
}

/// The host as the block reads see it: committed events (exact reads by seq, Run Event pages newest first) and
/// artifact objects (Range). Answers at once, or, gated, on a worker once a permit is given.
#[derive(Debug, Default)]
struct Store {
    events: Mutex<Vec<serde_json::Value>>,
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    gate: Option<Gate>,
    /// Every Run Event page asked: (before_seq, watermark).
    pages: Mutex<Vec<(u64, u64)>>,
    /// Host searches, counted separately from window reads (L5).
    searches: Mutex<usize>,
    /// Every Range read of an object: its id and its length.
    ranges: Mutex<Vec<(String, u64)>>,
}

impl Store {
    fn gated() -> Self {
        Self {
            gate: Some(Gate::default()),
            ..Self::default()
        }
    }

    fn post(&self, event: &serde_json::Value) {
        self.events.lock().expect("store").push(event.clone());
    }

    fn object(&self, id: &str, bytes: &[u8]) {
        self.objects
            .lock()
            .expect("store")
            .insert(id.to_owned(), bytes.to_vec());
    }

    fn permit(&self) {
        if let Some(gate) = &self.gate {
            gate.take();
        }
    }

    fn give(&self, n: usize) {
        self.gate.as_ref().expect("a gated store").give(n);
    }

    fn slice(&self, id: &str, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        match self.objects.lock().expect("store").get(id) {
            Some(bytes) => Ok(bytes[start as usize..=end as usize].to_vec()),
            None => Err(failure(
                ReaderErrorKind::NotFound,
                "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
            )),
        }
    }

    /// `GET /v1/runs/{run}/events?order=desc&before_seq=..&watermark=..&kinds=public.*&limit=100`.
    fn page(&self, run: Option<&str>, watermark: u64, before: u64) -> serde_json::Value {
        self.pages.lock().expect("store").push((before, watermark));
        let mut items: Vec<serde_json::Value> = self
            .events
            .lock()
            .expect("store")
            .iter()
            .filter(|e| {
                let seq = e["seq"].as_u64().unwrap_or(0);
                seq < before
                    && seq <= watermark
                    && e["run_id"].as_str() == run
                    && matches!(
                        e["kind"].as_str(),
                        Some("public.message" | "public.tool_started" | "public.tool_completed")
                    )
            })
            .cloned()
            .collect();
        items.sort_by_key(|e| std::cmp::Reverse(e["seq"].as_u64()));
        items.truncate(100);
        json!({"items": items, "watermark": watermark, "next_cursor": null})
    }
}

impl SegmentFetch for Store {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        self.permit();
        self.ranges
            .lock()
            .expect("store")
            .push((segment.artifact_id.clone(), end - start + 1));
        self.slice(&segment.artifact_id, start, end)
    }

    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<crate::artifact::ArtifactSearchPage, ReaderError> {
        self.permit();
        *self.searches.lock().expect("store") += 1;
        match self
            .objects
            .lock()
            .expect("store")
            .get(&segment.artifact_id)
        {
            Some(bytes) => Ok(search_object(bytes, query, limit, cursor)),
            None => Err(failure(
                ReaderErrorKind::NotFound,
                "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
            )),
        }
    }

    fn immediate(&self) -> bool {
        self.gate.is_none()
    }

    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&serde_json::Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        self.permit();
        let events = self.events.lock().expect("store").clone();
        for seq in seqs {
            let event = events
                .iter()
                .find(|e| e["seq"].as_u64() == Some(*seq) && e["run_id"].as_str() == run_id)
                .ok_or_else(|| failure(ReaderErrorKind::NotFound, "no such event"))?;
            take(event)?;
        }
        Ok(())
    }

    fn earlier(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, ReaderError> {
        self.permit();
        super::super::blocks::earlier_with(
            &mut |before, _limit| Ok(self.page(run, version, before)),
            &mut |object, _sha, a, b| self.slice(object, a, b),
            run,
            version,
            id,
            start..end,
            None,
        )
    }

    fn probe(&self, artifact_id: &str, _sha256: &str) -> Result<u64, ReaderError> {
        self.objects
            .lock()
            .expect("store")
            .get(artifact_id)
            .map(|b| b.len() as u64)
            .ok_or_else(|| failure(ReaderErrorKind::NotFound, "no such object"))
    }
}

/// Posts `event` to the store and gives it to the blocks, as the stream would.
fn add(blocks: &mut Blocks, store: &Store, event: &serde_json::Value) -> Option<String> {
    store.post(event);
    blocks.observe(
        event["project_id"].as_str().unwrap_or_default(),
        event["run_id"].as_str(),
        event["seq"].as_i64().unwrap_or_default(),
        event["kind"].as_str().unwrap_or_default(),
        &event["payload"],
    )
}

/// A tool block whose output `body` is sealed into 1 MiB segments (`public_segments` rows, one event).
fn segmented(store: &Store, seq: i64, block: &str, body: &str) -> serde_json::Value {
    let refs: Vec<serde_json::Value> = body
        .as_bytes()
        .chunks(MIB)
        .enumerate()
        .map(|(i, chunk)| {
            let id = format!("{block}-seg{i:02}");
            store.object(&id, chunk);
            json!({"artifact_id": id, "sha256": sha_hex(chunk), "path": format!("objects/{id}"),
                "bytes": chunk.len(), "mime": "text/plain; charset=utf-8", "text_kind": "text", "kind": "public_segment",
                "name": "public text"})
        })
        .collect();
    json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.tool_completed",
        "payload": {"block_id": block, "name": "bash", "stream": "text", "first_offset": 0, "refs": refs,
            "complete": true}})
}

/// The bounds of AC-012-01 / AC-064-02 the blocks hold after every call: descriptors <= 1000, body bytes <= 4 MiB
/// (the one ledger, everything held counted), reads in flight <= 2.
fn bounded(blocks: &Blocks, what: &str) {
    let held = blocks.held();
    assert!(
        held.descriptors <= MAX_CACHED_DESCRIPTORS,
        "{what}: descriptors {held:?}"
    );
    assert!(
        held.ledger <= MAX_CACHED_BODY_BYTES && held.bytes <= MAX_CACHED_BODY_BYTES,
        "{what}: body bytes {held:?}"
    );
    assert!(
        blocks.slots() <= MAX_IN_FLIGHT_PAGES,
        "{what}: {} reads in flight",
        blocks.slots()
    );
    assert!(
        blocks.part_count() <= MAX_CACHED_DESCRIPTORS,
        "{what}: {} part references",
        blocks.part_count()
    );
}

/// Polls until `done`, 30 s at most, checking the bounds at every step.
fn settle(blocks: &mut Blocks, what: &str, done: impl Fn(&Blocks) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        bounded(blocks, what);
        if done(blocks) {
            return;
        }
        assert!(Instant::now() < end, "{what}");
        blocks.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The resident window of `id` is exactly its body's bytes there, starts on a character boundary and fits a page
/// (two while one replaces the other: never more than 512 KiB).
fn window_of(blocks: &Blocks, id: &str, body: &str) -> (u64, String) {
    let (start, text) = blocks
        .window(id)
        .unwrap_or_else(|| panic!("{id}: a resident window"));
    let at = usize::try_from(start).expect("start");
    assert!(body.is_char_boundary(at), "{id}: window at {at}");
    assert!(
        !text.is_empty() && text.len() <= MAX_PAGE_BYTES,
        "{id}: window of {} bytes",
        text.len()
    );
    assert_eq!(
        text.as_bytes(),
        &body.as_bytes()[at..at + text.len()],
        "{id}: window at {at} is the body's bytes"
    );
    (start, text)
}

const ROOM: Room = Room {
    width: 120,
    rows: 12,
};

#[test]
fn s5b2_large_segment_body_pages_and_seeks_within_4mib_and_two_slots() {
    let store = Arc::new(Store::gated());
    let body = marked(20 * MIB, 3 * MIB - 3);
    let other = marked(20 * MIB, 7 * MIB - 1);
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    add(&mut blocks, &store, &segmented(&store, 2, "big2", &other));
    bounded(&blocks, "observed");
    // Two windows and a search want reads at once: two run, the third waits for a slot.
    blocks.select("big");
    blocks.open();
    blocks.select("big2");
    blocks.open();
    blocks.select("big");
    blocks.search_for(MARK);
    bounded(&blocks, "three reads asked");
    assert_eq!(blocks.slots(), MAX_IN_FLIGHT_PAGES, "two reads in flight");
    assert!(
        blocks.rows("big", ROOM).join("\n").contains("等待读取槽位")
            || blocks.window("big").is_none(),
        "the third read waits"
    );
    store.give(1_000_000);
    settle(&mut blocks, "both windows and the search", |b| {
        b.window("big").is_some() && b.window("big2").is_some() && b.match_offset().is_some()
    });
    let (start, _) = window_of(&blocks, "big", &body);
    assert_eq!(start, 0, "the first window starts at the body's start");
    window_of(&blocks, "big2", &other);
    // A page step inside the window, then a page as tall as the window: the next window is read from where it ends.
    blocks.full();
    let tall = Room {
        width: 120,
        rows: 9_000,
    };
    let _ = blocks.rows("big", tall);
    assert!(blocks.page(true), "PageDown in the fullscreen block");
    settle(&mut blocks, "the next window", |b| {
        b.window("big").is_some_and(|(s, _)| s > 0)
    });
    let (next, text) = window_of(&blocks, "big", &body);
    assert!(next > 0 && next <= MAX_PAGE_BYTES as u64, "{next}");
    let shown = blocks.rows("big", ROOM).join("\n");
    let first_line = text.lines().next().expect("a line");
    assert!(shown.contains(first_line.trim_end()), "{shown}");
    // PageUp at the window's start reads the window before it.
    assert!(blocks.page(false));
    settle(&mut blocks, "the window before", |b| {
        b.window("big").is_some_and(|(s, _)| s < next)
    });
    window_of(&blocks, "big", &body);
    // An offset seek anywhere: the last page, cut inside a character, still valid UTF-8 and the body's own bytes.
    blocks.jump(true);
    settle(&mut blocks, "the last window", |b| {
        b.window("big")
            .is_some_and(|(s, t)| s as usize + t.len() == body.len())
    });
    window_of(&blocks, "big", &body);
    let shown = blocks.rows("big", ROOM).join("\n");
    assert!(
        shown.contains(MARK),
        "the last page shows the body's end:\n{shown}"
    );
    blocks.jump(false);
    settle(&mut blocks, "the first window again", |b| {
        b.window("big").is_some_and(|(s, _)| s == 0)
    });
    bounded(&blocks, "end");
    assert!(blocks.take_jobs().is_empty(), "no copy, no command");
}

#[test]
#[allow(non_snake_case)] // The plan names its n and N keys.
fn s5b2_large_body_search_finds_x1_lt_x2_across_segments_and_navigates_n_N() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    let before = kept(&app);
    // x2 straddles the edge of the third and fourth 1 MiB segments (and of a 256 KiB page).
    let x2 = 3 * MIB - 3;
    let body = marked(20 * MIB, x2);
    let x3 = body.len() - MARK.len();
    let event = segmented(&store, 1, "big", &body);
    app.event(&event);
    select_by_keys(&mut app, "big");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('/')));
    app.key(shift('X'));
    app.paste("标记");
    app.key(key(KeyCode::Enter));
    let settle_app = |app: &mut App, what: &str, want: u64| {
        let end = Instant::now() + Duration::from_secs(30);
        while app.blocks.match_offset() != Some(want)
            || !app
                .blocks
                .window("big")
                .is_some_and(|(s, t)| s <= want && want + MARK.len() as u64 <= s + t.len() as u64)
        {
            assert!(
                Instant::now() < end,
                "{what}: at {:?}",
                app.blocks.match_offset()
            );
            app.poll_blocks();
            std::thread::sleep(Duration::from_millis(2));
        }
        bounded(&app.blocks, what);
    };
    settle_app(&mut app, "the search finds x1", 0);
    app.key(key(KeyCode::Char('n')));
    settle_app(&mut app, "n goes to x2 across the segment edge", x2 as u64);
    assert!(0 < x2, "x1 < x2");
    let shown = app.blocks.rows("big", ROOM).join("\n");
    assert!(shown.contains(&format!("字节 {x2}")), "{shown}");
    app.key(shift('N'));
    settle_app(&mut app, "N comes back to x1", 0);
    app.key(key(KeyCode::Char('n')));
    settle_app(&mut app, "n to x2 again", x2 as u64);
    app.key(key(KeyCode::Char('n')));
    settle_app(&mut app, "n to the last match", x3 as u64);
    app.key(shift('N'));
    settle_app(&mut app, "N back to x2", x2 as u64);
    assert_eq!(
        selected(&app).as_deref(),
        Some("big"),
        "the selection stays"
    );
    assert!(app.take_requests().is_empty(), "zero commands");
    assert!(app.take_bound_requests().is_empty(), "zero commands");
    assert_eq!(kept(&app), before, "the draft and its cursor stay");
}

fn eviction_keeps_the_anchor_and_both_ends_stay_reachable() {
    let store = Arc::new(Store::default());
    let body = marked(20 * MIB, 3 * MIB - 3);
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "the first window", |b| {
        b.window("big").is_some()
    });
    // Move inside the window: the anchor's grapheme offset leaves 0.
    let _ = blocks.rows("big", ROOM);
    assert!(blocks.page(true));
    assert!(blocks.page(true));
    let anchor = blocks.anchor().cloned().expect("anchor");
    assert!(anchor.grapheme_offset > 0, "{anchor:?}");
    let (start, _) = window_of(&blocks, "big", &body);
    let shown = blocks.rows("big", ROOM);
    // The transcript takes the whole budget: the window's bytes leave, the anchor stays exactly as it was.
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    assert!(blocks.window("big").is_none(), "the window was evicted");
    assert_eq!(blocks.held().ledger, 0, "{:?}", blocks.held());
    assert_eq!(
        blocks.anchor(),
        Some(&anchor),
        "eviction never clamps the anchor"
    );
    blocks.set_external(0);
    // Drawn again, the same window is read again and the same rows come back.
    let _ = blocks.rows("big", ROOM);
    blocks.open();
    settle(&mut blocks, "the window read again", |b| {
        b.window("big").is_some()
    });
    assert_eq!(window_of(&blocks, "big", &body).0, start);
    assert_eq!(blocks.anchor(), Some(&anchor));
    assert_eq!(blocks.rows("big", ROOM), shown, "the same view");
    // Evicted again, the last and the first pages are still reachable.
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    assert!(blocks.window("big").is_none());
    blocks.set_external(0);
    blocks.jump(true);
    settle(&mut blocks, "the last window", |b| {
        b.window("big")
            .is_some_and(|(s, t)| s as usize + t.len() == body.len())
    });
    assert!(blocks.rows("big", ROOM).join("\n").contains(MARK));
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    blocks.set_external(0);
    blocks.jump(false);
    settle(&mut blocks, "the first window", |b| {
        b.window("big").is_some_and(|(s, _)| s == 0)
    });
    // A search, its window evicted, then n and N: each match is read again.
    blocks.search_for(MARK);
    settle(&mut blocks, "x1", |b| b.match_offset() == Some(0));
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    blocks.set_external(0);
    blocks.next_match(true);
    let x2 = (3 * MIB - 3) as u64;
    settle(&mut blocks, "x2 after eviction", |b| {
        b.match_offset() == Some(x2) && b.window("big").is_some_and(|(s, _)| s <= x2)
    });
    blocks.set_external(MAX_CACHED_BODY_BYTES);
    blocks.set_external(0);
    blocks.next_match(false);
    settle(&mut blocks, "x1 after eviction", |b| {
        b.match_offset() == Some(0) && b.window("big").is_some_and(|(s, _)| s == 0)
    });
    assert_eq!(
        blocks.anchor().map(|a| a.block_id.as_str()),
        Some("big"),
        "the selected block's identity stays"
    );
    bounded(&blocks, "end");
}

#[test]
fn s5b2_large_body_first_and_last_reachable_after_eviction_and_anchor_survives() {
    eviction_keeps_the_anchor_and_both_ends_stay_reachable();
}

#[test]
fn test_012_04_large_body_eviction_preserves_anchor() {
    // TEST-012-04 for a body above the 4 MiB bound (plan section 1.1): eviction keeps (block_id, grapheme_offset)
    // unclamped and the block's first and last pages reachable.
    eviction_keeps_the_anchor_and_both_ends_stay_reachable();
}

#[test]
fn s5b2_large_inline_part_body_seeks_and_searches_via_e_within_bounds() {
    // A streamed message above the bound made of inline parts (<= 16 KiB each): 1,280 parts, more than the 1,000
    // part references the blocks keep, so the oldest are read again through Run Event pages (CR-062 E) at the block's
    // version. Lead ruling Q4: the E-based inline seek is built and unit-tested.
    let store = Arc::new(Store::default());
    const PART: usize = 4 * 1024;
    let x2 = 2 * MIB + PART / 2 + 1;
    let body = marked(5 * MIB, x2);
    let x3 = (body.len() - MARK.len()) as u64;
    let mut blocks = Blocks::new(store.clone());
    let (mut offset, mut seq) = (0usize, 1i64);
    while offset < body.len() {
        let mut end = (offset + PART).min(body.len());
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        // The middle marker straddles two parts: one ends with its `X`, the next starts with the rest.
        if offset <= x2 && x2 + 1 < end {
            end = x2 + 1;
        }
        let text = &body[offset..end];
        add(
            &mut blocks,
            &store,
            &json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": "msg", "speaker": "assistant", "stream": "text",
                    "first_offset": offset, "text": text, "complete": end == body.len()}}),
        );
        bounded(&blocks, "streaming");
        offset = end;
        seq += 1;
    }
    let version = (seq - 1) as u64;
    assert!(version > 1_000, "{version} parts");
    assert!(
        blocks.part_count() <= MAX_CACHED_DESCRIPTORS,
        "part references kept: {}",
        blocks.part_count()
    );
    blocks.select("msg");
    blocks.open();
    settle(&mut blocks, "the first window", |b| {
        b.window("msg").is_some()
    });
    assert_eq!(window_of(&blocks, "msg", &body).0, 0);
    blocks.search_for(MARK);
    settle(&mut blocks, "x1", |b| b.match_offset() == Some(0));
    blocks.next_match(true);
    settle(&mut blocks, "x2 across a part edge", |b| {
        b.match_offset() == Some(x2 as u64) && b.window("msg").is_some_and(|(s, _)| s <= x2 as u64)
    });
    window_of(&blocks, "msg", &body);
    blocks.next_match(false);
    settle(&mut blocks, "x1 again", |b| b.match_offset() == Some(0));
    blocks.next_match(false);
    settle(&mut blocks, "N wraps to the last match", |b| {
        b.match_offset() == Some(x3)
    });
    blocks.jump(true);
    settle(&mut blocks, "the last window", |b| {
        b.window("msg")
            .is_some_and(|(s, t)| s as usize + t.len() == body.len())
    });
    window_of(&blocks, "msg", &body);
    // Every Run Event page was pinned at the block's version and bounded.
    let pages = store.pages.lock().expect("store").clone();
    assert!(
        !pages.is_empty(),
        "the evicted part references were read through E"
    );
    assert!(
        pages
            .iter()
            .all(|(before, watermark)| *watermark <= version && *before <= *watermark + 1),
        "{pages:?}"
    );
    bounded(&blocks, "end");
}

/// The two-part blocks of TOOLSTREAM-R-109: a message whose two parts are sealed segments, and a tool block whose
/// input is at offset 0 and whose output parts start at 0 again (same offset: the higher seq wins).
struct Parts {
    events: Vec<serde_json::Value>,
    message: String,
    tool: String,
}

fn r109_parts(store: &Store) -> Parts {
    let p1 = filler(20_000, 0);
    let p2 = filler(18_000, 5_000);
    let input = "INPUT ".repeat(4_000);
    let o1 = filler(17_000, 9_000);
    let o2 = filler(30_000, 12_000);
    let seg = |id: &str, text: &str| {
        store.object(id, text.as_bytes());
        json!([{"artifact_id": id, "sha256": sha_hex(text.as_bytes()), "path": format!("objects/{id}"),
            "bytes": text.len(), "mime": "text/plain; charset=utf-8", "text_kind": "text", "kind": "public_segment",
            "name": "public text"}])
    };
    let event = |seq: i64, kind: &str, payload: serde_json::Value| json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": kind, "payload": payload});
    let events = vec![
        event(
            10,
            "public.message",
            json!({"block_id": "blk-2p", "attempt_id": "A1", "speaker": "assistant", "stream": "text",
                "first_offset": 0, "refs": seg("m-1", &p1), "complete": false}),
        ),
        event(
            11,
            "public.tool_started",
            json!({"block_id": "blk-tool", "attempt_id": "A1", "name": "bash", "stream": "input",
                "first_offset": 0, "text": input, "complete": false}),
        ),
        event(
            12,
            "public.message",
            json!({"block_id": "blk-2p", "attempt_id": "A1", "speaker": "assistant", "stream": "text",
                "first_offset": p1.len(), "refs": seg("m-2", &p2), "complete": true}),
        ),
        event(
            13,
            "public.tool_completed",
            json!({"block_id": "blk-tool", "attempt_id": "A1", "name": "bash", "stream": "output",
                "first_offset": 0, "refs": seg("o-1", &o1), "complete": false}),
        ),
        event(
            14,
            "public.tool_completed",
            json!({"block_id": "blk-tool", "attempt_id": "A1", "name": "bash", "stream": "output",
                "first_offset": o1.len(), "refs": seg("o-2", &o2), "complete": true}),
        ),
    ];
    for e in &events {
        store.post(e);
    }
    Parts {
        events,
        message: p1 + &p2,
        tool: o1 + &o2,
    }
}

/// Opens `id` in `app` (selected by keys), answering a Focus block's resolution through the product's own resolver
/// against the store; the loaded body.
fn open_body(app: &mut App, store: &Store, id: &str) -> String {
    select_by_keys(app, id);
    app.key(key(KeyCode::Enter));
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        for job in app.blocks.take_jobs() {
            let Job::Resolve { tag, need } = job else {
                panic!("{id}: only a resolution is asked: {job:?}");
            };
            let result = super::super::blocks::resolve_with(store, &tag, &need)
                .unwrap_or_else(|| panic!("{id}: {need:?} is resolved from the store's routes"));
            app.blocks.done(JobDone::Resolved { tag, result });
        }
        app.poll_blocks();
        if let Some(body) = app.blocks.loaded_body(id) {
            return body.to_owned();
        }
        assert!(
            Instant::now() < end,
            "{id}: the body loads:\n{}",
            app.blocks.rows(id, ROOM).join("\n")
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The export of `id`'s copy, through the product's copy against the store.
fn export_of(app: &mut App, store: &Store, dir: &std::path::Path, id: &str) -> Vec<u8> {
    app.key(key(KeyCode::Char('y')));
    let jobs = app.blocks.take_jobs();
    let Some(Job::Copy { source, .. }) = jobs.into_iter().next() else {
        panic!("{id}: a copy job");
    };
    std::fs::create_dir_all(dir.join(".hoh/exports")).expect("exports");
    let lines =
        super::super::blocks::run_copy(dir, store, hoh_core::spawn::Direct::shared(), &source);
    let path = lines
        .iter()
        .find_map(|l| l.strip_prefix("copied to file "))
        .unwrap_or_else(|| panic!("{id}: exported: {lines:?}"));
    std::fs::read(path).expect("the export file")
}

#[test]
fn test_012_01_focus_descriptor_only_multi_part_block_reads_its_whole_body() {
    // TOOLSTREAM-R-109 (a), T31a: a Focus opened with no SSE fact of the block knows a two-part message only from
    // its timeline descriptors, one per part, each with that part's refs only. Its body is the whole persisted body
    // (both parts, at their offsets, read at the descriptors' pinned version), never the first descriptor's refs.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    let parts = r109_parts(&store);
    let artifact = |id: &str| {
        json!({"type": "artifact", "id": id,
            "sha256": sha_hex(&store.objects.lock().expect("store")[id])})
    };
    focus_on(
        &mut app,
        json!([
            descriptor(
                10,
                "public.message",
                "blk-2p",
                "PART-1",
                json!([artifact("m-1")])
            ),
            descriptor(
                12,
                "public.message",
                "blk-2p",
                "PART-2",
                json!([artifact("m-2")])
            ),
        ]),
    );
    assert!(app.blocks.knows("blk-2p"), "the Focus block is a block");
    let body = open_body(&mut app, &store, "blk-2p");
    assert_eq!(body.len(), parts.message.len(), "the whole body's length");
    assert_eq!(
        sha_hex(body.as_bytes()),
        sha_hex(parts.message.as_bytes()),
        "the client body is the persisted body"
    );
    let exported = export_of(&mut app, &store, dir.path(), "blk-2p");
    assert_eq!(
        sha_hex(&exported),
        sha_hex(parts.message.as_bytes()),
        "the export is the persisted body"
    );
    assert!(app.take_requests().is_empty(), "no command");
}

#[test]
fn test_012_01_newest_first_pages_assemble_every_part_of_a_block() {
    // TOOLSTREAM-R-109 (b), T31b: the blocks loaded newest-first (history pages in descending seq) assemble every part
    // at its offset exactly as the ascending stream does: the two-part message, and the tool block whose output parts
    // replace its input at offset 0 (the higher seq wins).
    let ascending = {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut app, _) = workspace(dir.path());
        let store = Arc::new(Store::default());
        app.blocks.set_fetch(store.clone());
        let parts = r109_parts(&store);
        for e in &parts.events {
            app.event(e);
        }
        let message = open_body(&mut app, &store, "blk-2p");
        let tool = open_body(&mut app, &store, "blk-tool");
        assert_eq!(message, parts.message, "the ascending stream");
        assert_eq!(tool, parts.tool, "the ascending stream");
        (message, tool)
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    let parts = r109_parts(&store);
    let mut newest_first = parts.events.clone();
    newest_first.reverse();
    app.history_page(&newest_first);
    let message = open_body(&mut app, &store, "blk-2p");
    assert_eq!(
        sha_hex(message.as_bytes()),
        sha_hex(ascending.0.as_bytes()),
        "the message assembled newest-first is the whole body"
    );
    let exported = export_of(&mut app, &store, dir.path(), "blk-2p");
    assert_eq!(sha_hex(&exported), sha_hex(parts.message.as_bytes()));
    let tool = open_body(&mut app, &store, "blk-tool");
    assert_eq!(
        sha_hex(tool.as_bytes()),
        sha_hex(ascending.1.as_bytes()),
        "the tool block assembled newest-first: output over input, every part"
    );
    let exported = export_of(&mut app, &store, dir.path(), "blk-tool");
    assert_eq!(sha_hex(&exported), sha_hex(parts.tool.as_bytes()));
}

// ---- S5b-2 fix 1 (lead rulings S5B12-Q1, Q2): a segment is searched by the host, an inline stretch by pages ----

/// A `len`-byte body with the marker at each of `at` (increasing, not overlapping) and nowhere else.
fn marked_at(len: usize, at: &[usize]) -> String {
    let mut body = String::with_capacity(len);
    for (i, offset) in at.iter().enumerate() {
        body.push_str(&filler(offset - body.len(), i * 200_000));
        body.push_str(MARK);
    }
    body.push_str(&filler(len - body.len(), at.len() * 200_000));
    assert_eq!(body.len(), len);
    body
}

/// Every byte `query` starts at in `body`, overlapping ones too (the test's own oracle).
fn offsets(body: &str, query: &str) -> Vec<u64> {
    let (hay, q) = (body.as_bytes(), query.as_bytes());
    (0..hay.len().saturating_sub(q.len() - 1))
        .filter(|i| hay[*i] == q[0] && hay[*i..].starts_with(q))
        .map(|i| i as u64)
        .collect()
}

/// Polls until the search stands at `want`, and checks that no more than 100 matches are kept.
fn stands_at(blocks: &mut Blocks, what: &str, want: u64) {
    settle(blocks, what, |b| b.match_offset() == Some(want));
    assert!(
        blocks.matches_kept() <= crate::block_action::MAX_SEARCH_MATCHES,
        "{what}: {} matches kept",
        blocks.matches_kept()
    );
}

/// Streams `body` as the inline parts of message `block`, `part` bytes each at most, cut at character boundaries.
fn streamed(blocks: &mut Blocks, store: &Store, block: &str, body: &str, part: usize) {
    let (mut offset, mut seq) = (0usize, 1i64);
    while offset < body.len() {
        let mut end = (offset + part).min(body.len());
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        add(
            blocks,
            store,
            &json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": block, "speaker": "assistant", "stream": "text",
                    "first_offset": offset, "text": &body[offset..end], "complete": end == body.len()}}),
        );
        offset = end;
        seq += 1;
    }
}

/// One request the counting proxy saw: the path with its query, and its `Range` (first, last).
#[cfg(debug_assertions)]
type Asked = (String, Option<(u64, u64)>);

/// A real in-process host behind a counting proxy on a Unix socket of the test's own: every request's path and Range
/// is written down, then the request goes to the host as it is and the host's answer back.
#[cfg(debug_assertions)]
struct Counted {
    dir: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    host: Option<hoh_app::host::Host>,
    socket: std::path::PathBuf,
    seen: Arc<Mutex<Vec<Asked>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(debug_assertions)]
impl Counted {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::Builder::new()
            .prefix("m4t05-s5b2-")
            .tempdir()
            .expect("tempdir");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let host = runtime
            .block_on(crate::client::tests::start_when_free(
                crate::client::tests::config(dir.path()).expect("config"),
            ))
            .expect("host");
        let socket = dir.path().join("count.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let seen: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (log, ended, upstream) = (seen.clone(), stop.clone(), host.socket.clone());
        let thread = std::thread::spawn(move || {
            let mut peers = Vec::new();
            while !ended.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (log, upstream) = (log.clone(), upstream.clone());
                        peers.push(std::thread::spawn(move || {
                            let _ = forward(stream, &upstream, &log);
                        }));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
            for peer in peers {
                let _ = peer.join();
            }
        });
        Self {
            dir,
            runtime,
            host: Some(host),
            socket,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    /// The product's own sources, over the proxy's socket.
    fn fetch(&self) -> Arc<dyn SegmentFetch> {
        let host = self.host.as_ref().expect("host");
        Arc::new(super::super::blocks::HostFetch::new(
            crate::connection::Connection::open(
                self.dir.path(),
                crate::client::HostInfo {
                    pid: std::process::id(),
                    socket: self.socket.clone(),
                    token: host.token.clone(),
                },
            ),
        ))
    }

    /// The tool block whose output `body` is sealed into the segments cut at `cuts`, each registered with the host as
    /// the product registers it; the segments' artifact ids in body order.
    fn sealed(
        &self,
        seq: i64,
        block: &str,
        body: &str,
        cuts: &[usize],
    ) -> (serde_json::Value, Vec<String>) {
        let (mut refs, mut ids, mut from) = (Vec::new(), Vec::new(), 0);
        for end in cuts.iter().copied().chain([body.len()]) {
            let bytes = &body.as_bytes()[from..end];
            assert!(
                std::str::from_utf8(bytes).is_ok(),
                "cut at a character boundary"
            );
            let sha = hoh_core::objects::put(self.dir.path(), bytes).expect("object");
            let path = hoh_core::objects::relative_path(&sha);
            let id = format!("{sha}:{path}");
            let host = self.host.as_ref().expect("host");
            self.runtime
                .block_on(host.store().debug_register_artifacts(vec![
                    hoh_core::persistence::ArtifactRow {
                        text_kind: sha.clone().text_classification().map(Into::into),
                        sha256: sha.clone(),
                        path: path.clone(),
                        bytes: bytes.len() as u64,
                        mime: "text/plain; charset=utf-8".into(),
                        kind: "public_segment".into(),
                        name: "public text".into(),
                    },
                ]))
                .expect("registered");
            refs.push(json!({"artifact_id": id, "sha256": sha.to_string(), "path": path, "bytes": bytes.len(),
                "mime": "text/plain; charset=utf-8", "text_kind": "text", "kind": "public_segment", "name": "public text"}));
            ids.push(id);
            from = end;
        }
        let event = json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.tool_completed",
            "payload": {"block_id": block, "name": "bash", "stream": "text", "first_offset": 0, "refs": refs,
                "complete": true}});
        (event, ids)
    }

    fn seen(&self) -> Vec<Asked> {
        self.seen.lock().expect("seen").clone()
    }

    /// The search requests seen, in order: the index of the segment each asks, and its query string.
    fn searches(&self, ids: &[String]) -> Vec<(usize, String)> {
        self.seen()
            .into_iter()
            .filter_map(|(path, _)| {
                let (route, query) = path.split_once('?')?;
                let id = route
                    .strip_prefix("/v1/artifacts/")?
                    .strip_suffix("/search")?;
                let at = ids.iter().position(|i| crate::client::encode(i) == id)?;
                Some((at, query.to_owned()))
            })
            .collect()
    }

    /// The Range reads seen, in order: the index of the segment each reads, its first and its last byte.
    fn ranges(&self, ids: &[String]) -> Vec<(usize, u64, u64)> {
        self.seen()
            .into_iter()
            .filter_map(|(path, range)| {
                let (first, last) = range?;
                let id = path.strip_prefix("/v1/artifacts/")?;
                let at = ids.iter().position(|i| crate::client::encode(i) == id)?;
                Some((at, first, last))
            })
            .collect()
    }
}

#[cfg(debug_assertions)]
impl Drop for Counted {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(host) = self.host.take() {
            let _ = self.runtime.block_on(host.shutdown());
        }
    }
}

/// One proxied request: its head read and written down (the path and the Range only, never the token), sent on to the
/// host, the host's answer copied back until the host closes (`Connection: close`).
#[cfg(debug_assertions)]
fn forward(
    mut client: std::os::unix::net::UnixStream,
    upstream: &std::path::Path,
    log: &Mutex<Vec<Asked>>,
) -> std::io::Result<()> {
    use std::io::{Read as _, Write as _};
    client.set_nonblocking(false)?;
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    let path = text.split(' ').nth(1).unwrap_or_default().to_owned();
    let range = text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        let value = value.trim().strip_prefix("bytes=")?;
        let (first, last) = value.split_once('-')?;
        name.eq_ignore_ascii_case("range")
            .then_some((first.parse().ok()?, last.parse().ok()?))
    });
    log.lock().expect("log").push((path, range));
    let mut host = std::os::unix::net::UnixStream::connect(upstream)?;
    host.write_all(&head)?;
    std::io::copy(&mut host, &mut client)?;
    Ok(())
}

#[cfg(debug_assertions)]
#[test]
fn s5b2_fix1_segment_search_uses_the_host_route_per_segment_and_bounded_boundary_reads() {
    // Plan section 2.3, lead ruling S5B12-Q2: a full search of a segment-backed body asks the host's searchArtifact
    // route of each segment in offset order, and reads only the query's length less one byte of the tail and the head
    // at each segment edge: never the body's pages. Real host, real routes, a counting proxy between.
    let counted = Counted::start();
    let len = 4 * MIB + 600 * 1024;
    // Edges: a marker across the first (cut between two characters), one ending at the second, one starting at the
    // third, one across the fourth and the fifth (the segment between them is three bytes).
    let want = [
        0,
        MIB - 4,
        2 * MIB - MARK.len(),
        3 * MIB,
        4 * MIB - 1,
        len - MARK.len(),
    ];
    let body = marked_at(len, &want);
    let want = want.map(|at| at as u64);
    assert_eq!(offsets(&body, MARK), want, "the fixture");
    let cuts = [MIB, 2 * MIB, 3 * MIB, 4 * MIB, 4 * MIB + 3];
    let (event, ids) = counted.sealed(1, "big", &body, &cuts);
    let mut blocks = Blocks::new(counted.fetch());
    let nothing = Store::default();
    add(&mut blocks, &nothing, &event);
    blocks.select("big");
    blocks.open();
    settle(&mut blocks, "the first window", |b| {
        b.window("big").is_some()
    });
    blocks.search_for(MARK);
    stands_at(&mut blocks, "x1", 0);
    // N from the first match wraps to the last one: the whole body is searched.
    blocks.next_match(false);
    stands_at(&mut blocks, "the last match", want[5]);
    settle(&mut blocks, "its window", |b| {
        b.window("big")
            .is_some_and(|(s, t)| s <= want[5] && s as usize + t.len() == len)
    });
    let searches = counted.searches(&ids);
    let asked: Vec<usize> = searches.iter().map(|(at, _)| *at).collect();
    assert_eq!(
        asked,
        [0, 1, 2, 3, 5],
        "one search request per segment that can hold the query, in offset order: {searches:?}"
    );
    let query = format!("query={}&limit=", crate::client::encode(MARK));
    assert!(
        searches
            .iter()
            .all(|(_, q)| q.starts_with(&query) && !q.contains("cursor=")),
        "{searches:?}"
    );
    let overlap = MARK.len() as u64 - 1;
    let ranges = counted.ranges(&ids);
    let (edges, windows): (Vec<_>, Vec<_>) = ranges
        .iter()
        .copied()
        .partition(|(_, first, last)| last - first < overlap);
    assert!(
        windows.len() <= 2,
        "only the two windows shown are read by page, never the body: {windows:?}"
    );
    let lens: Vec<u64> = cuts
        .iter()
        .chain([&len])
        .scan(0, |from, end| {
            Some((end - std::mem::replace(from, *end)) as u64)
        })
        .collect();
    for (i, tail) in lens.iter().enumerate().take(cuts.len()) {
        assert!(
            edges
                .iter()
                .any(|(at, _, last)| *at == i && last + 1 == *tail)
                && edges
                    .iter()
                    .any(|(at, first, _)| *at == i + 1 && *first == 0),
            "the edge of segments {i} and {}: {edges:?}",
            i + 1
        );
    }
    assert!(
        edges.len() <= 3 * cuts.len(),
        "each edge is read once: {edges:?}"
    );
    // Every match once, none missed, in both directions.
    for (i, at) in want.iter().enumerate() {
        blocks.next_match(true);
        stands_at(&mut blocks, &format!("n to match {i}"), *at);
    }
    for (i, at) in want.iter().enumerate().rev().skip(1) {
        blocks.next_match(false);
        stands_at(&mut blocks, &format!("N to match {i}"), *at);
    }
    assert!(blocks.take_jobs().is_empty(), "no copy, no command");
}

#[cfg(debug_assertions)]
#[test]
fn s5b2_fix1_segment_search_continues_the_hosts_cursor_over_dense_matches() {
    // More matches in one segment than are kept: the search stands at the first one without reading on, n continues the
    // host's cursor, N comes back over matches already let go, and at most 100 are kept all the way.
    let counted = Counted::start();
    let len = 4 * MIB + 10_000;
    let mut want: Vec<usize> = (0..130).map(|i| MIB + 5_000 + i * 50).collect();
    want.push(len - MARK.len());
    let body = marked_at(len, &want);
    let want = offsets(&body, MARK);
    assert_eq!(want.len(), 131, "the fixture");
    let mut cuts = vec![MIB, 2 * MIB, 3 * MIB, 4 * MIB];
    for cut in &mut cuts {
        while !body.is_char_boundary(*cut) {
            *cut -= 1;
        }
    }
    let (event, ids) = counted.sealed(1, "big", &body, &cuts);
    let mut blocks = Blocks::new(counted.fetch());
    let nothing = Store::default();
    add(&mut blocks, &nothing, &event);
    blocks.select("big");
    blocks.open();
    blocks.search_for(MARK);
    stands_at(&mut blocks, "x1", want[0]);
    let asked: Vec<usize> = counted.searches(&ids).iter().map(|(at, _)| *at).collect();
    assert_eq!(
        asked,
        [0, 1],
        "nothing is searched past the first match's page"
    );
    for (i, at) in want.iter().enumerate().skip(1) {
        blocks.next_match(true);
        stands_at(&mut blocks, &format!("n to match {i}"), *at);
    }
    let continued = counted
        .searches(&ids)
        .iter()
        .filter(|(at, query)| *at == 1 && query.contains("&cursor="))
        .count();
    assert!(
        continued >= 1,
        "n continues the cursor: {:?}",
        counted.searches(&ids)
    );
    for (i, at) in want.iter().enumerate().rev().skip(1) {
        blocks.next_match(false);
        stands_at(&mut blocks, &format!("N to match {i}"), *at);
    }
    blocks.next_match(false);
    stands_at(&mut blocks, "N wraps to the last", want[130]);
    blocks.next_match(true);
    stands_at(&mut blocks, "n wraps to the first", want[0]);
}

#[cfg(debug_assertions)]
#[test]
fn s5b2_fix1_segment_search_follows_an_empty_page_with_a_cursor() {
    // The host searches at most 8 MiB per request: a page with no match and a cursor is not the end (a check's
    // stdout.log or a candidate's patch is one object of any size). One match goes over the host's own 8 MiB edge.
    let counted = Counted::start();
    let len = 9 * MIB;
    let want = [8 * MIB - 3, len - MARK.len()];
    let body = marked_at(len, &want);
    let (event, ids) = counted.sealed(1, "big", &body, &[]);
    let mut blocks = Blocks::new(counted.fetch());
    let nothing = Store::default();
    add(&mut blocks, &nothing, &event);
    blocks.select("big");
    blocks.open();
    blocks.search_for(MARK);
    stands_at(&mut blocks, "x1", want[0] as u64);
    let searches = counted.searches(&ids);
    assert_eq!(searches.len(), 2, "{searches:?}");
    assert!(
        !searches[0].1.contains("&cursor=") && searches[1].1.contains("&cursor="),
        "the cursor of the empty page is followed: {searches:?}"
    );
    blocks.next_match(true);
    stands_at(&mut blocks, "x2", want[1] as u64);
    blocks.next_match(true);
    stands_at(&mut blocks, "n wraps to the first", want[0] as u64);
}

#[test]
fn s5b2_fix1_a_dense_search_over_an_inline_body_reaches_every_match_within_the_bounds() {
    // MEM-6's purpose for an inline body: a query with thousands of matches in one page stands at the first one, never
    // reads the body again and again without an answer.
    let store = Arc::new(Store::default());
    const QUERY: &str = "行 abc";
    let body = filler(4 * MIB + 70_000, 0);
    let want = offsets(&body, QUERY);
    assert!(want.len() > 100_000, "the fixture: {}", want.len());
    let mut blocks = Blocks::new(store.clone());
    streamed(&mut blocks, &store, "msg", &body, 8 * 1024);
    blocks.select("msg");
    blocks.open();
    blocks.search_for(QUERY);
    stands_at(&mut blocks, "x1", want[0]);
    for (i, at) in want.iter().enumerate().take(161).skip(1) {
        blocks.next_match(true);
        stands_at(&mut blocks, &format!("n to match {i}"), *at);
    }
    for i in (0..160).rev() {
        blocks.next_match(false);
        stands_at(&mut blocks, &format!("N to match {i}"), want[i]);
    }
    blocks.next_match(false);
    stands_at(&mut blocks, "N wraps to the last", want[want.len() - 1]);
    for back in 2..=120 {
        blocks.next_match(false);
        stands_at(
            &mut blocks,
            &format!("N, {back} from the end"),
            want[want.len() - back],
        );
    }
    blocks.next_match(true);
    stands_at(&mut blocks, "n again", want[want.len() - 119]);
}

#[test]
fn s5b2_fix1_an_inline_search_carries_the_query_across_a_page_edge() {
    // The page scan stays for inline parts (E): a match across two of its 256 KiB pages is found once.
    let store = Arc::new(Store::default());
    let len = 4 * MIB + 70_000;
    let want = [MAX_PAGE_BYTES - 3, 2 * MAX_PAGE_BYTES - 1, len - MARK.len()];
    let body = marked_at(len, &want);
    let mut blocks = Blocks::new(store.clone());
    streamed(&mut blocks, &store, "msg", &body, 8 * 1024);
    blocks.select("msg");
    blocks.open();
    blocks.search_for(MARK);
    for (i, at) in want.iter().enumerate() {
        stands_at(&mut blocks, &format!("match {i}"), *at as u64);
        blocks.next_match(true);
    }
    stands_at(&mut blocks, "n wraps to the first", want[0] as u64);
}

#[test]
fn s5b2_fix1_a_mixed_body_never_reads_its_segments_page_by_page() {
    // A streamed message holds small parts inline and large ones in segments: the inline stretches are read by pages,
    // the segments are searched by the host, and a match across either edge between the two is found once.
    let store = Arc::new(Store::default());
    let (first, last) = (16 * 1024, 10_000);
    let sealed = 4 * MIB + 300_000;
    let len = first + sealed + last;
    let want = [
        5,
        first - 4,
        first + MIB - 4,
        first + sealed - 1,
        len - MARK.len(),
    ];
    let body = marked_at(len, &want);
    let mut blocks = Blocks::new(store.clone());
    let refs: Vec<serde_json::Value> = body.as_bytes()[first..first + sealed]
        .chunks(MIB)
        .enumerate()
        .map(|(i, chunk)| {
            let id = format!("mixed-seg{i}");
            store.object(&id, chunk);
            json!({"artifact_id": id, "sha256": sha_hex(chunk), "bytes": chunk.len(),
                "mime": "text/plain; charset=utf-8", "text_kind": "text"})
        })
        .collect();
    for (seq, offset, part) in [
        (1, 0, json!({"text": &body[..first]})),
        (2, first, json!({"refs": refs})),
        (3, first + sealed, json!({"text": &body[first + sealed..]})),
    ] {
        let mut payload = json!({"block_id": "msg", "speaker": "assistant", "stream": "text",
            "first_offset": offset, "complete": seq == 3});
        for (name, value) in part.as_object().expect("a part") {
            payload[name] = value.clone();
        }
        add(
            &mut blocks,
            &store,
            &json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message", "payload": payload}),
        );
    }
    blocks.select("msg");
    blocks.open();
    blocks.search_for(MARK);
    stands_at(&mut blocks, "x1", want[0] as u64);
    blocks.next_match(false);
    stands_at(&mut blocks, "the last match", want[4] as u64);
    settle(&mut blocks, "its window", |b| {
        b.window("msg")
            .is_some_and(|(s, t)| s as usize + t.len() == len)
    });
    let paged: u64 = store
        .ranges
        .lock()
        .expect("store")
        .iter()
        .map(|(_, bytes)| *bytes)
        .filter(|bytes| *bytes >= MARK.len() as u64)
        .sum();
    assert!(
        paged <= 2 * MAX_PAGE_BYTES as u64,
        "only the two windows shown are read of the segments, never their pages: {paged} bytes"
    );
    for (i, at) in want.iter().enumerate() {
        blocks.next_match(true);
        stands_at(&mut blocks, &format!("n to match {i}"), *at as u64);
    }
}

#[test]
fn s5b2_fix1_a_new_search_drops_the_answer_of_the_one_it_replaced() {
    // `/` again while a search request is out: it keeps its slot until it answers, its answer is dropped, and the new
    // query is the one that is searched.
    let store = Arc::new(Store::gated());
    let x1 = 2 * MIB + 10;
    let body = marked_at(5 * MIB, &[x1]);
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    blocks.open();
    blocks.search_for("行 abc");
    assert_eq!(
        blocks.slots(),
        MAX_IN_FLIGHT_PAGES,
        "the window and the search"
    );
    blocks.search_for(MARK);
    bounded(&blocks, "replaced");
    store.give(1_000_000);
    settle(&mut blocks, "the new query's match", |b| {
        b.match_offset().is_some()
    });
    assert_eq!(blocks.match_offset(), Some(x1 as u64));
}

#[test]
fn test_012_01_scan_esc_leaves_one_layer_in_expansion_and_fullscreen() {
    use ActionLayer::{Expand, Fullscreen, Search};

    let store = Arc::new(Store::default());
    let edge = 3 * MIB - 3;
    let body = marked(5 * MIB, edge);
    let mut blocks = Blocks::new(store.clone());
    add(&mut blocks, &store, &segmented(&store, 1, "big", &body));
    blocks.select("big");
    for full in [false, true] {
        blocks.open();
        let mut expected = vec![Expand];
        if full {
            blocks.full();
            expected.push(Fullscreen);
        }
        blocks.search_for(MARK);
        settle(&mut blocks, "first hit", |b| {
            b.match_offset() == Some(0) && b.slots() == 0
        });
        expected.push(Search);
        assert_eq!(blocks.layers(), expected, "first hit, fullscreen={full}");
        blocks.next_match(true);
        settle(&mut blocks, "hit across a segment edge", |b| {
            b.match_offset() == Some(edge as u64) && b.slots() == 0
        });
        assert_eq!(blocks.layers(), expected, "continued search");
        let anchor = blocks.anchor().cloned();
        let window = window_of(&blocks, "big", &body).0;
        assert!(blocks.back());
        expected.pop();
        assert_eq!(blocks.layers(), expected);
        assert_eq!(blocks.match_offset(), None);
        assert_eq!(blocks.anchor(), anchor.as_ref());
        assert_eq!(window_of(&blocks, "big", &body).0, window);
        assert!(blocks.is_expanded("big"));
        if full {
            assert_eq!(blocks.fullscreen(), Some("big"));
            assert!(blocks.back());
            assert_eq!(blocks.layers(), [Expand]);
        }
        assert!(blocks.back());
        assert!(blocks.layers().is_empty());
        assert!(!blocks.is_expanded("big"));
    }
}

#[test]
fn test_012_01_esc_restores_the_window_evicted_by_a_running_scan() {
    use ActionLayer::{Expand, Search};

    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    let body = "text\n".repeat(MIB);
    app.event(&segmented(&store, 1, "big", &body));
    select_by_keys(&mut app, "big");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();

    // L8 leaves exactly one page. The host search needs room even before
    // its first answer, which the immediate Store delivers only on poll.
    app.blocks
        .set_external(MAX_CACHED_BODY_BYTES - MAX_PAGE_BYTES);
    let before = window_of(&app.blocks, "big", &body).0;
    let anchor = app.blocks.anchor().cloned();
    app.key(key(KeyCode::Char('/')));
    app.key(shift('X'));
    app.key(key(KeyCode::Enter));
    assert_eq!(app.blocks.layers(), [Expand, Search]);
    assert_eq!(app.blocks.slots(), 1);
    assert!(
        app.blocks.window("big").is_none(),
        "scan evicted the window"
    );

    app.key(key(KeyCode::Esc));
    assert_eq!(app.blocks.layers(), [Expand]);
    assert!(app.blocks.is_expanded("big"));
    assert_eq!(app.blocks.anchor(), anchor.as_ref());
    app.poll_blocks(); // The retired answer releases its reservation.
    app.poll_blocks(); // The window read can now finish.
    assert_eq!(app.blocks.slots(), 0);
    assert_eq!(app.blocks.layers(), [Expand]);
    assert!(
        app.blocks.window("big").is_some(),
        "Esc left the expanded block without its window: {:?}",
        app.blocks.rows("big", ROOM)
    );
    assert_eq!(window_of(&app.blocks, "big", &body).0, before);
    bounded(&app.blocks, "after Esc");
}

mod wake;
