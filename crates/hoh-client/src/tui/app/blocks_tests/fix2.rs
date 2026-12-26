//! M4-T05 S5a fix round 2 (DC-T05S5A-MEM revision 2): one byte ledger for the Workspace blocks (MEM-1..MEM-7), the
//! one ordering rule of the block jobs, their receipts on a panic, a load refused for room, one copy per block, and
//! the tests that kill the reviews' surviving mutants. `s5a_fix2_memN_*` names the rule, `s5a_fix2_rNNN_*` the ruling
//! (S5AMEM-R-1NN), `s5a_fix2_mNN_*` the mutant.
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::{Blocks, Room};
use sha2::Digest as _;
use std::sync::Condvar;

/// A pane of 120 columns and an expansion of twelve rows.
pub(super) const ROOM: Room = Room {
    width: 120,
    rows: 12,
};

/// The largest inline part of a public event (hoh-core public.rs INLINE).
pub(super) const PART: usize = 16 * 1024;

pub(super) fn sha(text: &str) -> String {
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A committed public message part, as the host's event stream carries it: of Run R unless `run` is None.
pub(super) fn part(
    seq: i64,
    run: Option<&str>,
    block: &str,
    offset: u64,
    text: &str,
) -> serde_json::Value {
    let mut event = json!({"seq": seq, "project_id": "p", "kind": "public.message",
        "payload": {"block_id": block, "speaker": "assistant", "stream": "text", "first_offset": offset,
            "text": text, "sha256": sha(text), "complete": false}});
    if let Some(run) = run {
        event["run_id"] = json!(run);
    }
    event
}

/// A permit counter: a gated read waits for one.
#[derive(Debug, Default)]
pub(super) struct Gate {
    permits: Mutex<usize>,
    given: Condvar,
}

impl Gate {
    pub(super) fn take(&self) {
        let mut permits = self.permits.lock().expect("gate");
        while *permits == 0 {
            permits = self.given.wait(permits).expect("gate");
        }
        *permits -= 1;
    }

    pub(super) fn give(&self, n: usize) {
        *self.permits.lock().expect("gate") += n;
        self.given.notify_all();
    }
}

/// The host as the block reads see it: committed events (replayed by seq, filtered by Run as the host's stream is)
/// and artifact objects (by Range). Answers at once, or, gated, on a worker once a permit is given.
#[derive(Debug, Default)]
pub(super) struct Host {
    pub(super) events: Mutex<Vec<serde_json::Value>>,
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Every replay asked: its Run filter and the seqs it needed.
    replays: Mutex<Vec<(Option<String>, Vec<u64>)>>,
    /// Every Range read: the object.
    reads: Mutex<Vec<String>>,
    gate: Option<Gate>,
    /// The tasks route: each task's current row (M4-T05 S5a fix round 3).
    pub(super) rows: Mutex<BTreeMap<String, String>>,
}

impl Host {
    fn gated() -> Self {
        Self {
            gate: Some(Gate::default()),
            ..Self::default()
        }
    }

    pub(super) fn post(&self, event: &serde_json::Value) {
        self.events.lock().expect("host").push(event.clone());
    }

    pub(super) fn object(&self, id: &str, bytes: Vec<u8>) {
        self.objects
            .lock()
            .expect("host")
            .insert(id.to_owned(), bytes);
    }

    pub(super) fn replays(&self) -> Vec<(Option<String>, Vec<u64>)> {
        self.replays.lock().expect("host").clone()
    }

    pub(super) fn reads(&self) -> Vec<String> {
        self.reads.lock().expect("host").clone()
    }

    fn give(&self, n: usize) {
        self.gate.as_ref().expect("a gated host").give(n);
    }

    /// The tasks route's current row of `task_id`.
    pub(super) fn row(&self, task_id: &str, text: &str) {
        self.rows
            .lock()
            .expect("host")
            .insert(task_id.to_owned(), text.to_owned());
    }
}

impl SegmentFetch for Host {
    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        if let Some(gate) = &self.gate {
            gate.take();
        }
        self.reads
            .lock()
            .expect("host")
            .push(segment.artifact_id.clone());
        match self.objects.lock().expect("host").get(&segment.artifact_id) {
            Some(bytes) => Ok(bytes[start as usize..=end as usize].to_vec()),
            None => Err(failure(
                ReaderErrorKind::NotFound,
                "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
            )),
        }
    }

    fn search(
        &self,
        segment: &BodySegment,
        query: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<crate::artifact::ArtifactSearchPage, ReaderError> {
        if let Some(gate) = &self.gate {
            gate.take();
        }
        match self.objects.lock().expect("host").get(&segment.artifact_id) {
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
        if let Some(gate) = &self.gate {
            gate.take();
        }
        self.replays
            .lock()
            .expect("host")
            .push((run_id.map(str::to_owned), seqs.to_vec()));
        let events = self.events.lock().expect("host").clone();
        for seq in seqs {
            let found = events.iter().find(|e| {
                e["seq"].as_u64() == Some(*seq)
                    && run_id.is_none_or(|run| e["run_id"].as_str() == Some(run))
            });
            match found {
                Some(event) => take(event)?,
                None => {
                    return Err(failure(
                        ReaderErrorKind::NotFound,
                        &format!("event {seq} is not in the replay"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn task_row(&self, _run_id: &str, task_id: &str) -> Result<String, ReaderError> {
        self.rows
            .lock()
            .expect("host")
            .get(task_id)
            .cloned()
            .ok_or_else(|| failure(ReaderErrorKind::NotFound, "the task has no row"))
    }
}

/// Posts `event` to the host and gives it to the blocks, as the stream would.
pub(super) fn add(blocks: &mut Blocks, host: &Host, event: &serde_json::Value) -> Option<String> {
    host.post(event);
    blocks.observe(
        event["project_id"].as_str().unwrap_or_default(),
        event["run_id"].as_str(),
        event["seq"].as_i64().unwrap_or_default(),
        event["kind"].as_str().unwrap_or_default(),
        &event["payload"],
    )
}

/// Polls the blocks until `done`, 20 s at most.
pub(super) fn settle(blocks: &mut Blocks, what: &str, done: impl Fn(&Blocks) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(blocks) {
        assert!(Instant::now() < end, "{what}");
        blocks.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The text of block b`seq` of [`three_hundred`]: 16 KiB.
fn text_of(seq: i64) -> String {
    format!("{seq:03}").repeat(PART / 3) + &"x".repeat(PART % 3)
}

/// 300 inline blocks b001..b300 of 16 KiB each (seq 1..300, Run R), b001 selected: 4.7 MiB of public text.
fn three_hundred(host: &Arc<Host>) -> Blocks {
    let mut blocks = Blocks::new(host.clone());
    for seq in 1..=300i64 {
        add(
            &mut blocks,
            host,
            &part(seq, Some("R"), &format!("b{seq:03}"), 0, &text_of(seq)),
        );
        if seq == 1 {
            blocks.select("b001");
        }
    }
    blocks
}

#[test]
fn s5a_fix2_mem1_loaded_inline_bodies_and_facts_fit_one_budget() {
    // MEM-1 (Codex S5AF-R-101, rv_f01): 256 inline blocks of 16 KiB, each opened and loaded: the loaded bodies and
    // what the blocks keep of the same text are one ledger, at most 4 MiB in all.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    let text = "x".repeat(PART);
    for i in 0..256i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 1, Some("R"), &format!("b{i}"), 0, &text),
        );
    }
    for i in 0..256 {
        let id = format!("b{i}");
        blocks.select(&id);
        blocks.open();
        blocks.poll();
        assert!(blocks.loaded_body(&id).is_some(), "{id} is loaded");
    }
    let held = blocks.held();
    assert!(
        held.bytes <= MAX_CACHED_BODY_BYTES,
        "the facts and the loaded bodies fit one 4 MiB budget: {held:?}"
    );
}

#[test]
fn s5a_fix2_mem1_the_ledger_equals_every_held_byte() {
    // MEM-1: whatever the state, the bytes the blocks hold (cached text wherever it is, loaded bodies, a load's
    // reservation, a queued copy's body) are the list's ledger: idle, loading a mixed body with a page job out,
    // loaded, and with a copy queued.
    let host = Arc::new(Host::gated());
    let mut blocks = Blocks::new(host.clone());
    let head = "h".repeat(PART);
    host.object("seg", vec![b's'; 300 * 1024]);
    add(&mut blocks, &host, &part(1, Some("R"), "mixed", 0, &head));
    let refs = json!({"seq": 2, "project_id": "p", "run_id": "R", "kind": "public.message",
        "payload": {"block_id": "mixed", "speaker": "assistant", "stream": "text", "first_offset": PART,
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 300 * 1024, "mime": "text/plain", "text_kind": "text"}]}});
    add(&mut blocks, &host, &refs);
    let check = |blocks: &Blocks, state: &str| {
        let held = blocks.held();
        assert_eq!(
            held.bytes, held.ledger,
            "{state}: every byte held is in the ledger: {held:?}"
        );
    };
    check(&blocks, "idle");
    blocks.select("mixed");
    blocks.open();
    blocks.poll();
    assert!(
        matches!(blocks.body_load("mixed"), Some(BodyLoad::Loading { .. })),
        "loading"
    );
    check(&blocks, "loading, a page job out");
    host.give(64);
    settle(&mut blocks, "the mixed body loads", |b| {
        b.loaded_body("mixed").is_some()
    });
    check(&blocks, "loaded");
    blocks.copy();
    check(&blocks, "a copy queued");
}

/// Exercise the product E reader for a compacted prefix and verify each
/// original part. This helper enumerates the test oracle, never the client.
fn logical_stream_offsets(blocks: &Blocks, host: &Host) -> Vec<u64> {
    use crate::block_action::MAX_PAGE_BYTES;
    use crate::tui::t10tx_tests::{Peer, reply};
    let (run, version, end) = blocks
        .prefix_for_test("stream")
        .expect("a compacted prefix");
    assert_eq!(run.as_deref(), Some("R"));
    let remaining = blocks.piece_offsets("stream");
    assert!(remaining.len() <= 1000);
    assert_eq!(remaining.first(), Some(&0));
    assert_eq!(remaining.get(1), Some(&end));
    let peer = Peer::new().expect("E");
    let fetch = crate::tui::block_fetch(&peer.conn);
    let read = std::thread::spawn(move || {
        let mut offsets = Vec::new();
        for start in (0..end).step_by(MAX_PAGE_BYTES) {
            let stop = end.min(start + MAX_PAGE_BYTES as u64);
            let bytes = fetch
                .earlier(run.as_deref(), version, "stream", start, stop)
                .expect("E prefix");
            assert_eq!(bytes.len() as u64, stop - start);
            for (i, part) in bytes.chunks(PART).enumerate() {
                let offset = start + i as u64 * PART as u64;
                assert_eq!(part.len(), PART);
                assert_eq!(
                    &part[..4],
                    format!("{:04}", offset / PART as u64).as_bytes()
                );
                assert!(part[4..].iter().all(|&b| b == b'x'));
                offsets.push(offset);
            }
        }
        offsets
    });
    let events = host.events.lock().expect("committed events");
    for start in (0..end).step_by(MAX_PAGE_BYTES) {
        let stop = end.min(start + MAX_PAGE_BYTES as u64);
        // The first window is cold, so it still starts at version + 1. A later window of this monotone
        // prefix starts at the oldest mark whose low is at least `stop` (DC-T10E D3): seq = stop / PART + 1.
        let mut before = if start == 0 {
            version + 1
        } else {
            stop / PART as u64 + 1
        };
        loop {
            let (mut socket, path) = peer.accept().expect("older part query");
            assert!(
                path.starts_with("/v1/runs/R/events?")
                    && path.contains("order=desc")
                    && path.contains(&format!("before_seq={before}&watermark={version}&")),
                "{path}"
            );
            let page = events
                .iter()
                .rev()
                .filter(|v| v["seq"].as_u64().is_some_and(|s| s < before))
                .take(12)
                .collect::<Vec<_>>();
            let last = page.last().expect("page progresses");
            before = last["seq"].as_u64().expect("seq");
            let done = last["payload"]["first_offset"].as_u64().expect("offset") <= start;
            reply(&mut socket,200,json!({"items":page,"watermark":version,"next_cursor":if done{None}else{Some("more")}})).expect("E page");
            if done {
                break;
            }
        }
    }
    let mut offsets = read.join().expect("prefix reader");
    offsets.extend(remaining.into_iter().skip(1));
    offsets
}

#[test]
fn s5a_fix2_mem2_selected_stream_cannot_grow_past_the_budget() {
    // MEM-2 (Codex S5AF-R-100, rv_f02) with S5AMEM-R-107: the selected block streams 1024 parts of 16 KiB (16 MiB).
    // The bytes held stay within 4 MiB; the block keeps its identity, its selection and its latest seq; a body longer
    // than the bound names every part through references or E (none cached).
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    let text = "x".repeat(PART);
    for i in 0..1024i64 {
        add(
            &mut blocks,
            &host,
            &part(
                i + 1,
                Some("R"),
                "stream",
                (i as u64) * PART as u64,
                &format!("{i:04}{}", &text[4..]),
            ),
        );
        if i == 0 {
            blocks.select("stream");
        }
    }
    let held = blocks.held();
    assert!(
        held.bytes <= MAX_CACHED_BODY_BYTES,
        "the selected stream is inside the budget: {held:?}"
    );
    assert!(blocks.knows("stream"), "its identity stays");
    assert_eq!(selected_of(&blocks).as_deref(), Some("stream"));
    let offsets = logical_stream_offsets(&blocks, &host);
    assert_eq!(offsets.len(), 1024, "every part named");
    assert_eq!(
        offsets,
        (0..1024).map(|i| i * PART as u64).collect::<Vec<_>>()
    );
    assert!(
        blocks.cached_offsets("stream").is_empty(),
        "a body above the bound keeps references only: {:?}",
        blocks.cached_offsets("stream").len()
    );
}

#[test]
fn s5a_fix2_mem2_the_selected_block_gives_back_its_highest_parts_while_a_load_pins_the_rest() {
    // MEM-2 (the selected block's own bytes, mutant "anchor pieces not trimmed"): another block's load in progress
    // pins 3 MiB, then the selected block streams 2 MiB of inline parts (within the bound on its own). The list has
    // no other block to take bytes from, so the selected block's cached parts leave from the highest offset: the
    // bytes held stay within 4 MiB, its lowest parts stay cached and every part stays named.
    let host = Arc::new(Host::gated());
    let mut blocks = Blocks::new(host.clone());
    let big = 3 * 1024 * 1024;
    host.object("seg", vec![b's'; big]);
    let refs = json!({"seq": 1, "project_id": "p", "run_id": "R", "kind": "public.message",
        "payload": {"block_id": "big", "speaker": "assistant", "stream": "text", "first_offset": 0,
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": big, "mime": "text/plain", "text_kind": "text"}]}});
    add(&mut blocks, &host, &refs);
    blocks.select("big");
    blocks.open();
    blocks.poll();
    assert!(
        matches!(blocks.body_load("big"), Some(BodyLoad::Loading { .. })),
        "big is loading"
    );
    let text = "x".repeat(PART);
    for i in 0..128i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 2, Some("R"), "sel", (i as u64) * PART as u64, &text),
        );
        if i == 0 {
            blocks.select("sel");
        }
    }
    let loading = matches!(blocks.body_load("big"), Some(BodyLoad::Loading { .. }));
    let held = blocks.held();
    let cached = blocks.cached_offsets("sel");
    let named = blocks.piece_offsets("sel").len();
    host.give(64);
    assert!(loading, "big's load still pins its bytes");
    assert!(held.bytes <= MAX_CACHED_BODY_BYTES, "{held:?}");
    let lowest: Vec<u64> = (0..cached.len() as u64).map(|i| i * PART as u64).collect();
    assert!(
        !cached.is_empty() && cached.len() < 128,
        "some parts left: {}",
        cached.len()
    );
    assert_eq!(cached, lowest, "the highest offsets left first");
    assert_eq!(named, 128, "every part named");
}

fn selected_of(blocks: &Blocks) -> Option<String> {
    blocks.anchor().map(|a| a.block_id.clone())
}

#[test]
fn s5a_fix2_mem2_bytes_leave_before_identity() {
    // MEM-2 (Q2): 300 inline blocks of 16 KiB with b001 selected. Over 4 MiB, the bytes of the blocks farthest from
    // the selected one leave; every block keeps its identity and its actions.
    let host = Arc::new(Host::default());
    let blocks = three_hundred(&host);
    let held = blocks.held();
    assert!(held.bytes <= MAX_CACHED_BODY_BYTES, "{held:?}");
    for seq in 1..=300 {
        assert!(
            blocks.knows(&format!("b{seq:03}")),
            "b{seq:03} is still a block"
        );
    }
    assert!(
        blocks.cached_offsets("b300").is_empty(),
        "the farthest block's bytes left"
    );
    assert_eq!(blocks.piece_offsets("b300"), [0], "its part is a reference");
    assert_eq!(
        blocks.cached_offsets("b002"),
        [0],
        "the nearest keeps its bytes"
    );
}

#[test]
fn s5a_fix2_mem3_a_dropped_inline_part_is_read_again_through_the_queue() {
    // MEM-3: opening the farthest block, whose bytes left, reads its part again from the host's events (its own Run,
    // after seq - 1), shows the read meanwhile, and gives exactly the public text.
    let host = Arc::new(Host::default());
    let mut blocks = three_hundred(&host);
    assert!(blocks.knows("b300"), "b300 is a block to open");
    blocks.select("b300");
    blocks.open();
    let rows = blocks.rows("b300", ROOM).join("\n");
    assert!(rows.contains("读取中"), "the read is shown: {rows}");
    blocks.poll();
    assert_eq!(blocks.loaded_body("b300"), Some(text_of(300).as_str()));
    assert_eq!(host.replays(), [(Some("R".to_owned()), vec![300])]);
    let held = blocks.held();
    assert!(held.bytes <= MAX_CACHED_BODY_BYTES, "{held:?}");
}

#[test]
fn s5a_fix2_mem3_a_reread_that_does_not_match_fails_in_the_block() {
    // MEM-3: a part read again is checked against what the block recorded at arrival: another text (another sha256)
    // fails the load as BindingMismatch; an event the replay does not have fails it as NotFound. Both are shown in
    // the block with retry, never as a partial or silent body.
    for (case, replace) in [("other text", true), ("missing", false)] {
        let host = Arc::new(Host::default());
        let mut blocks = three_hundred(&host);
        assert!(blocks.knows("b300"), "{case}: b300 is a block to open");
        // The fixture's host has b300's part before the case alters it.
        assert_eq!(
            host.replay(Some("R"), &[300], &mut |e| {
                assert_eq!(e["payload"]["text"].as_str(), Some(text_of(300).as_str()));
                Ok(())
            }),
            Ok(())
        );
        {
            let mut events = host.events.lock().expect("host");
            events.retain(|e| e["seq"] != 300);
            if replace {
                let other = "y".repeat(text_of(300).len());
                events.push(part(300, Some("R"), "b300", 0, &other));
            }
        }
        blocks.select("b300");
        blocks.open();
        blocks.poll();
        let want = if replace {
            ReaderErrorKind::BindingMismatch
        } else {
            ReaderErrorKind::NotFound
        };
        assert!(
            matches!(blocks.body_load("b300"), Some(BodyLoad::Failed(crate::block_cache::LoadError::Reader(ref e))) if e.kind == want),
            "{case}: {:?}",
            blocks.body_load("b300")
        );
        assert_eq!(blocks.loaded_body("b300"), None, "{case}: no partial body");
        let rows = blocks.rows("b300", ROOM).join("\n");
        assert!(rows.contains("error "), "{case}: the error view: {rows}");
    }
}

#[test]
fn s5a_fix2_mem5_repeated_copy_keeps_one_job_per_block() {
    // MEM-5 (Codex S5AF-R-103, rv_f04) and S5AMEM-R-103 (Codex S5AF-R-102, rv_f03): `y` 64 times while a copy is out
    // gives one job and says the copy is in progress. A receipt of the block's older version frees its copy slot and
    // is not shown on the newer version.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &part(1, Some("R"), "copy", 0, "OLD"));
    blocks.select("copy");
    for _ in 0..64 {
        blocks.copy();
    }
    let jobs = blocks.take_jobs();
    assert_eq!(jobs.len(), 1, "one copy job per block: {}", jobs.len());
    let rows = blocks.rows("copy", ROOM).join("\n");
    assert!(rows.contains("复制进行中"), "{rows}");
    add(&mut blocks, &host, &part(2, Some("R"), "copy", 0, "NEW"));
    blocks.done(jobs[0].copied(vec!["OLD_SEQ_RECEIPT".to_owned()]));
    let rows = blocks.rows("copy", ROOM).join("\n");
    assert!(
        !rows.contains("OLD_SEQ_RECEIPT"),
        "the old version's receipt is not shown on the new one: {rows}"
    );
    blocks.copy();
    let jobs = blocks.take_jobs();
    assert!(
        matches!(&jobs[..], [Job::Copy { tag, .. }] if tag.seq == 2),
        "the stale receipt freed the slot; the new copy is of seq 2: {jobs:?}"
    );
}

#[test]
fn s5a_fix2_mem4_a_copy_job_carries_no_body_bytes() {
    // MEM-4: a copy job names the body's pieces; it carries none of its bytes, whatever the body's size (here 1 MiB
    // of inline parts and a segment).
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    let text = "x".repeat(PART);
    for i in 0..64i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 1, Some("R"), "mixed", (i as u64) * PART as u64, &text),
        );
    }
    let refs = json!({"seq": 65, "project_id": "p", "run_id": "R", "kind": "public.message",
        "payload": {"block_id": "mixed", "speaker": "assistant", "stream": "text", "first_offset": 64 * PART,
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 1024, "mime": "text/plain", "text_kind": "text"}]}});
    add(&mut blocks, &host, &refs);
    blocks.select("mixed");
    blocks.copy();
    let jobs = blocks.take_jobs();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(
        jobs[0].body_bytes(),
        0,
        "the copy job carries no body bytes"
    );
}

#[test]
fn s5a_fix2_mem4_copy_exports_every_part_at_run_time() {
    // MEM-4 (Q3) and the export oracle (RVF-M03): a copy reads every inline part from the host's events at run time
    // (a cached one too) and the segment by Range, in offset order, into one file whose bytes and sha256 are the
    // public text's.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    let (first, seg, last) = (
        "甲 first 部分\n",
        "SEGMENT 中段 e\u{301}\n",
        "乙 last part\n",
    );
    host.object("seg", seg.as_bytes().to_vec());
    add(&mut blocks, &host, &part(1, Some("R"), "mixed", 0, first));
    let refs = json!({"seq": 2, "project_id": "p", "run_id": "R", "kind": "public.message",
        "payload": {"block_id": "mixed", "speaker": "assistant", "stream": "text", "first_offset": first.len(),
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": seg.len(), "mime": "text/plain", "text_kind": "text"}]}});
    add(&mut blocks, &host, &refs);
    add(
        &mut blocks,
        &host,
        &part(
            3,
            Some("R"),
            "mixed",
            (first.len() + seg.len()) as u64,
            last,
        ),
    );
    blocks.select("mixed");
    blocks.copy();
    let jobs = blocks.take_jobs();
    let Some(Job::Copy { source, .. }) = jobs.first() else {
        panic!("a copy job: {jobs:?}");
    };
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    let lines = super::super::blocks::run_copy(
        dir.path(),
        host.as_ref(),
        hoh_core::spawn::Direct::shared(),
        source,
    );
    let replayed: Vec<u64> = host.replays().into_iter().flat_map(|(_, s)| s).collect();
    assert!(
        replayed.contains(&1) && replayed.contains(&3),
        "every inline part is read at run time, a cached one too: {replayed:?} {lines:?}"
    );
    let path = lines
        .iter()
        .find_map(|l| l.strip_prefix("copied to file "))
        .unwrap_or_else(|| panic!("a receipt: {lines:?}"));
    let want = format!("{first}{seg}{last}");
    let bytes = std::fs::read(path).expect("the export file");
    assert_eq!(String::from_utf8_lossy(&bytes), want, "offset order");
    assert!(
        lines.iter().any(|l| *l == format!("sha256 {}", sha(&want))),
        "{lines:?}"
    );
    assert_eq!(host.reads(), ["seg"], "the segment by Range");
}

#[test]
fn s5a_fix2_mem6_search_over_a_body_above_the_bound_answers_in_place() {
    // MEM-6 (Q7; S5b's behaviour since lead ruling S5B12-Q1): `/` over a body above 4 MiB runs to a result in the
    // block (the first hit, no match, or the read's failure) within the bounds, and never leaves a pending search
    // that never runs. S5a's placeholder said it was not searchable until S5b.
    let len = 5 * 1024 * 1024;
    let mut text = vec![b'a'; len];
    text[3 * 1024 * 1024] = b'x';
    for (artifact, query, result) in [
        ("a1", "x", "字节 3145728"),
        ("a1", "y", "无匹配"),
        ("gone", "x", "读取失败"),
    ] {
        let host = Arc::new(Host::gated());
        host.object("a1", text.clone());
        let mut blocks = Blocks::new(host.clone());
        let big = json!({"seq": 1, "project_id": "p", "run_id": "R", "kind": "public.message",
            "payload": {"block_id": "big", "speaker": "assistant", "stream": "text", "first_offset": 0,
                "refs": [{"artifact_id": artifact, "sha256": "a".repeat(64), "bytes": len, "mime": "text/plain", "text_kind": "text"}]}});
        add(&mut blocks, &host, &big);
        blocks.select("big");
        blocks.open();
        blocks.search_for(query);
        let bounded = |blocks: &Blocks| {
            let held = blocks.held();
            assert!(
                held.ledger <= MAX_CACHED_BODY_BYTES && held.bytes <= MAX_CACHED_BODY_BYTES,
                "{held:?}"
            );
            assert!(blocks.slots() <= 2, "{} in flight", blocks.slots());
        };
        bounded(&blocks);
        let rows = blocks.rows("big", ROOM).join("\n");
        assert!(rows.contains("查找中"), "the search runs: {rows}");
        assert!(!rows.contains("搜索不可用"), "{rows}");
        host.give(1_000);
        settle(&mut blocks, &format!("{query} in {artifact}"), |b| {
            bounded(b);
            b.slots() == 0 && !b.rows("big", ROOM).join("\n").contains("查找中")
        });
        let rows = blocks.rows("big", ROOM);
        assert!(
            rows.iter()
                .any(|r| r.contains(&format!("搜索 {query} ")) && r.contains(result)),
            "{query} in {artifact}: {result}: {rows:?}"
        );
        assert!(blocks.search().is_none());
    }
}

#[test]
fn s5a_fix2_mem7_page_back_keeps_a_window_of_row_starts() {
    // MEM-7: PageUp in a long body keeps only the row starts of one window while it scans, not one per body row.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let text: String = (0..3000).map(|i| format!("L{i:04}\n")).collect();
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "long", "speaker": "assistant", "text": text}),
    );
    select_by_keys(&mut app, "long");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('f')));
    for _ in 0..5 {
        let _ = draw(&app, 120, 30);
        app.key(key(KeyCode::PageDown));
    }
    let _ = draw(&app, 120, 30);
    super::super::blocks::reset_row_starts_kept();
    app.key(key(KeyCode::PageUp));
    let kept_rows = super::super::blocks::row_starts_kept();
    assert!(
        kept_rows <= 30 + 1,
        "a window of row starts, not one per body row: {kept_rows}"
    );
}

#[test]
fn s5a_fix2_mem1_a_newer_part_of_a_loaded_stream_reopens_without_a_host_read() {
    // GUARD (MEM-1 give-back): a loaded stream that gets a newer part opens again from what is held, with no host
    // read.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &part(1, Some("R"), "s", 0, "aaa"));
    add(&mut blocks, &host, &part(2, Some("R"), "s", 3, "bbb"));
    blocks.select("s");
    blocks.open();
    blocks.poll();
    assert_eq!(blocks.loaded_body("s"), Some("aaabbb"));
    add(&mut blocks, &host, &part(3, Some("R"), "s", 6, "ccc"));
    blocks.open();
    blocks.poll();
    assert_eq!(blocks.loaded_body("s"), Some("aaabbbccc"));
    assert!(host.replays().is_empty(), "{:?}", host.replays());
    assert!(host.reads().is_empty());
}

#[test]
fn s5a_fix2_r101_a_run_less_row_is_read_again_in_project_scope() {
    // S5AMEM-R-101: a block of a run-less event, shown while Run R is attached, is read again in the project's scope
    // (the event's own Run, none), never filtered by R.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let host = Arc::new(Host::default());
    app.blocks.set_fetch(host.clone());
    let filler = "f".repeat(PART);
    for seq in 1..=260i64 {
        let e = part(seq, Some("R"), &format!("f{seq:03}"), 0, &filler);
        host.post(&e);
        app.event(&e);
        if seq == 1 {
            app.blocks.select("f001");
        }
    }
    let text = "run-less public text ".repeat(64);
    let runless = part(261, None, "loose", 0, &text);
    host.post(&runless);
    app.event(&runless);
    assert!(app.blocks.knows("loose"), "the run-less row is a block");
    app.blocks.select("loose");
    app.blocks.open();
    app.poll_blocks();
    assert_eq!(app.blocks.loaded_body("loose"), Some(text.as_str()));
    assert_eq!(
        host.replays(),
        [(None, vec![261])],
        "read again in the project's scope"
    );
}

#[test]
fn s5a_fix2_r102_m08_a_finished_load_keeps_no_binding_and_no_byte_outside_the_ledger() {
    // S5AMEM-R-102 / Codex M08: once a mixed body is loaded the reader keeps no binding of it, and no byte is held
    // outside the ledger.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    host.object("seg", b"xyz".to_vec());
    add(&mut blocks, &host, &part(1, Some("R"), "m", 0, "head"));
    let refs = json!({"seq": 2, "project_id": "p", "run_id": "R", "kind": "public.message",
        "payload": {"block_id": "m", "speaker": "assistant", "stream": "text", "first_offset": 4,
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 3, "mime": "text/plain", "text_kind": "text"}]}});
    add(&mut blocks, &host, &refs);
    blocks.select("m");
    blocks.open();
    settle(&mut blocks, "m loads", |b| b.loaded_body("m").is_some());
    assert_eq!(blocks.loaded_body("m"), Some("headxyz"));
    let held = blocks.held();
    assert_eq!(held.versions, 0, "no binding after the load: {held:?}");
    assert_eq!(held.bytes, held.ledger, "{held:?}");
}

#[test]
fn s5a_fix2_r104_a_panicking_job_answers_and_frees_its_slot() {
    // S5AMEM-R-104 (Codex S5AF-R-104, rv_f05): two resolutions whose jobs panic answer as failures and free both
    // slots: a third block's read starts.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let queue = crate::tui::block_queue::BlockQueue::new();
    app.set_block_queue(queue.clone());
    let close = crate::tui::block_queue::CloseOnDrop(queue.clone());
    for i in 1..=2 {
        event(
            &mut app,
            i,
            "task.moved",
            json!({"task_id": format!("T{i}")}),
        );
        app.blocks.select(&format!("entity:task:T{i}"));
        app.blocks.open();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let run: crate::tui::BlockRun =
        Arc::new(|_| panic!("s5a_fix2_r104: an injected block job panic"));
    crate::tui::pump_blocks(&mut app, &queue, &run, &tx, &rx);
    let end = Instant::now() + Duration::from_secs(10);
    while queue.workers() != 0 {
        assert!(Instant::now() < end, "the panicked jobs end");
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::tui::pump_blocks(&mut app, &queue, &run, &tx, &rx);
    event(&mut app, 3, "task.moved", json!({"task_id": "T3"}));
    app.blocks.select("entity:task:T3");
    app.blocks.open();
    let jobs = app.take_block_jobs();
    drop(close);
    assert!(
        matches!(&jobs[..], [job] if job.block_id() == "entity:task:T3"),
        "the panics answered and freed both slots: {jobs:?}"
    );
    assert!(
        app.blocks
            .rows("entity:task:T1", ROOM)
            .join("\n")
            .contains("error "),
        "the failure is shown in its block: {:?}",
        app.blocks.rows("entity:task:T1", ROOM)
    );
}

#[test]
fn s5a_fix2_r105_older_waiting_jobs_go_before_a_follow_up_page() {
    // S5AMEM-R-105 (Codex S5AF-R-105, rv_f09): one ordering rule. (1) T1 and T2 resolve, T3 waits; T1's answer makes
    // its body readable, and T3 (older) starts before T1's first page. (2) A body read again (its parts dropped) takes
    // a slot page by page: its next page goes behind a resolution that waited before it.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("resolved-body", Ok(b"abc".to_vec()));
    for i in 1..=3 {
        event(
            &mut app,
            i,
            "task.moved",
            json!({"task_id": format!("T{i}")}),
        );
        app.blocks.select(&format!("entity:task:T{i}"));
        app.blocks.open();
    }
    let jobs = app.take_block_jobs();
    assert_eq!(jobs.len(), 2);
    app.block_job_done(jobs[0].resolved(Ok((
        vec![Piece::Segment(BodySegment {
            artifact_id: "resolved-body".into(),
            sha256: "a".repeat(64),
            first_offset: 0,
            len: 3,
            text: true,
        })],
        Vec::new(),
    ))));
    let later = app.take_block_jobs();
    assert!(
        matches!(&later[..], [j] if j.block_id() == "entity:task:T3"),
        "(1) the older T3 starts first: {later:?}"
    );
    assert!(
        fake.reads.lock().expect("fake").is_empty(),
        "(1) T1's page waits behind T3"
    );

    // (2) A body of dropped parts, two pages long, read through a gated host.
    let host = Arc::new(Host::gated());
    let mut blocks = Blocks::new(host.clone());
    let filler = "f".repeat(PART);
    for seq in 1..=260i64 {
        add(
            &mut blocks,
            &host,
            &part(seq, Some("R"), &format!("f{seq:03}"), 0, &filler),
        );
        if seq == 1 {
            blocks.select("f001");
        }
    }
    let text = "a".repeat(PART);
    for i in 0..20i64 {
        add(
            &mut blocks,
            &host,
            &part(261 + i, Some("R"), "A", (i as u64) * PART as u64, &text),
        );
    }
    add(
        &mut blocks,
        &host,
        &json!({"seq": 300, "project_id": "p", "run_id": "R", "kind": "task.moved", "payload": {"task_id": "T1"}}),
    );
    blocks.select("entity:task:T1");
    blocks.open();
    let t1 = blocks.take_jobs();
    assert_eq!(t1.len(), 1, "(2) T1 resolves: {t1:?}");
    blocks.select("A");
    blocks.open();
    add(
        &mut blocks,
        &host,
        &json!({"seq": 301, "project_id": "p", "run_id": "R", "kind": "task.moved", "payload": {"task_id": "T2"}}),
    );
    blocks.select("entity:task:T2");
    blocks.open();
    assert!(blocks.take_jobs().is_empty(), "(2) T2 waits: two slots out");
    host.give(1);
    settle(
        &mut blocks,
        "(2) A's first page answers",
        |b| matches!(b.body_load("A"), Some(BodyLoad::Loading { received, .. }) if received > 0),
    );
    let next = blocks.take_jobs();
    assert!(
        matches!(&next[..], [j] if j.block_id() == "entity:task:T2"),
        "(2) T2 waited before A's next page and starts first: {next:?}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        host.replays().len(),
        1,
        "(2) A's next page waits behind T2: {:?}",
        host.replays().len()
    );
    host.give(64);
}

#[test]
fn s5a_fix2_r106_a_load_refused_for_room_waits_and_is_retried() {
    // S5AMEM-R-106: a body that does not fit beside a load in progress waits, says so, and is read once the bytes
    // are free.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    host.object("big1", vec![b'1'; 3 * 1024 * 1024]);
    host.object("big2", vec![b'2'; 2 * 1024 * 1024]);
    for (seq, id, bytes) in [(1, "big1", 3 * 1024 * 1024), (2, "big2", 2 * 1024 * 1024)] {
        add(
            &mut blocks,
            &host,
            &json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": id, "speaker": "assistant", "stream": "text", "first_offset": 0,
                    "refs": [{"artifact_id": id, "sha256": "a".repeat(64), "bytes": bytes, "mime": "text/plain", "text_kind": "text"}]}}),
        );
    }
    blocks.select("big1");
    blocks.open();
    blocks.select("big2");
    blocks.open();
    let rows = blocks.rows("big2", ROOM).join("\n");
    assert!(
        rows.contains("没有空间读取正文"),
        "a load refused for room waits and says so: {rows}"
    );
    settle(&mut blocks, "big2 is read once the bytes are free", |b| {
        b.loaded_body("big2").is_some()
    });
    let held = blocks.held();
    assert!(held.bytes <= MAX_CACHED_BODY_BYTES, "{held:?}");
}
