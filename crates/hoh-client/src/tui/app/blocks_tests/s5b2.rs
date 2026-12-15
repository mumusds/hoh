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
        self.slice(&segment.artifact_id, start, end)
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
            &mut |before| Ok(self.page(run, version, before)),
            &mut |object, _sha, a, b| self.slice(object, a, b),
            run,
            version,
            id,
            start,
            end,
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
                "bytes": chunk.len(), "mime": "text/plain; charset=utf-8", "kind": "public_segment",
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
            "bytes": text.len(), "mime": "text/plain; charset=utf-8", "kind": "public_segment",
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
