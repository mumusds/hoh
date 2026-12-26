//! M4-T05 S5a fix round 3 (DC-T05S5A-COPY): one copy record per block, re-checked at every step (C1-C5), and the
//! named tests that kill the round-3 reviewer's mutants only its probes killed. `s5a_fix3_rNNN_*` names the finding
//! (S5AF2-R-1NN), `s5a_fix3_cN_*` the DC rule, `s5a_fix3_mNN_*` the mutant (Codex M01..M06).
use super::fix2::{Gate, Host, PART, ROOM, add, part, settle, sha};
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::{Blocks, CopySource};

/// The line a copy ends with when its block changed under it (C2).
const CANCELLED: &str = "复制已取消：块已更新，请重新复制";

/// A committed `task.moved` of task `id` in Run R.
fn task(seq: i64, id: &str) -> serde_json::Value {
    json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "task.moved", "payload": {"task_id": id}})
}

/// A resolution's answer: the task row `text`.
fn row(text: &str) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    Ok((
        vec![Piece::Text {
            offset: 0,
            text: text.to_owned(),
        }],
        Vec::new(),
    ))
}

/// A project directory whose `.hoh/exports` takes a copy's file.
fn project() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("s5a-fix3-")
        .tempdir()
        .expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    dir
}

/// A copy job's own work against `host` in `dir` (what `run_job` does with the host's connection).
fn export(dir: &std::path::Path, host: &dyn SegmentFetch, job: &Job) -> Vec<String> {
    let Job::Copy { source, .. } = job else {
        panic!("a copy job: {job:?}");
    };
    super::super::blocks::run_copy(dir, host, hoh_core::spawn::Direct::shared(), source)
}

/// The bytes of the file a receipt names, when the lines are a receipt.
fn exported(lines: &[String]) -> Option<Vec<u8>> {
    lines
        .iter()
        .find_map(|l| l.strip_prefix("copied to file "))
        .map(|path| std::fs::read(path).expect("the export file"))
}

/// The files under `.hoh/exports`.
fn exports_in(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir.join(".hoh/exports"))
        .expect("exports")
        .count()
}

fn inline(offset: u64, text: &str, seq: u64) -> Piece {
    Piece::Inline(InlineRef {
        offset,
        len: text.len() as u64,
        sha256: sha(text),
        source: Source::Part {
            run_id: Some("R".to_owned()),
            seq,
        },
    })
}

#[test]
fn s5a_fix3_r100_a_task_updated_while_its_copy_waits_ends_with_the_cancelled_line() {
    // S5AF2-R-100 (Codex probe rv2_p01) and C2: a copy of task T waits behind two copies; T's task is updated before a
    // slot frees. The copy is of the version it was asked on: the update ends it in T's rows with the cancelled line,
    // no copy of T leaves the wait list (it would export 0 bytes as a success), and a new `y` is a fresh copy of the
    // current version, its resolution first.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &task(1, "T"));
    blocks.select("entity:task:T");
    blocks.open();
    let resolving = blocks.take_jobs();
    assert_eq!(resolving.len(), 1, "{resolving:?}");
    blocks.done(resolving[0].resolved(row("old task row")));
    for (seq, id) in [(2, "hold-a"), (3, "hold-b")] {
        add(&mut blocks, &host, &part(seq, Some("R"), id, 0, "hold"));
        blocks.select(id);
        blocks.copy();
    }
    let holds = blocks.take_jobs();
    assert_eq!(holds.len(), 2, "two copies take both slots: {holds:?}");
    blocks.select("entity:task:T");
    blocks.copy();
    assert!(
        blocks.take_jobs().is_empty(),
        "T's copy waits behind two jobs"
    );
    add(&mut blocks, &host, &task(4, "T"));
    let rows = blocks.rows("entity:task:T", ROOM).join("\n");
    assert!(
        rows.contains(CANCELLED),
        "the update ends the waiting copy in T's rows: {rows}"
    );
    assert_eq!(blocks.copy_check(), Ok(()));
    blocks.done(holds[0].copied(vec!["hold completed".to_owned()]));
    let next = blocks.take_jobs();
    assert!(
        !next
            .iter()
            .any(|j| matches!(j, Job::Copy { .. }) && j.block_id() == "entity:task:T"),
        "no copy of T leaves the wait list: {next:?}"
    );
    blocks.select("entity:task:T");
    blocks.copy();
    let fresh = blocks.take_jobs();
    assert!(
        matches!(&fresh[..], [Job::Resolve { tag, .. }] if tag.block_id == "entity:task:T" && tag.seq == 4),
        "a new y is a fresh copy of seq 4, its resolution first: {fresh:?}"
    );
    assert_eq!(blocks.copy_check(), Ok(()));
}

#[test]
fn s5a_fix3_r101_a_stale_resolution_does_not_pin_the_copy() {
    // S5AF2-R-101 (Codex probe rv2_p02), C2 and C5: `y` on task T before its row is resolved; T is updated, then the
    // resolution of the older version answers. Nothing is left that nothing moves: the copy of seq 1 ended visibly in
    // T's rows, and a new `y` starts a fresh copy of seq 2 that resolves and completes.
    let host = Arc::new(Host::default());
    host.row("T", "row of T at seq 2");
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &task(1, "T"));
    blocks.select("entity:task:T");
    blocks.copy();
    let old = blocks.take_jobs();
    assert_eq!(old.len(), 1, "{old:?}");
    add(&mut blocks, &host, &task(2, "T"));
    blocks.done(old[0].resolved(row("row of T at seq 1")));
    assert_eq!(
        blocks.copy_check(),
        Ok(()),
        "the stale answer leaves no copy that nothing moves"
    );
    let rows = blocks.rows("entity:task:T", ROOM).join("\n");
    assert!(rows.contains(CANCELLED), "the copy of seq 1 ended: {rows}");
    for _ in 0..8 {
        blocks.poll();
        blocks.copy();
    }
    let next = blocks.take_jobs();
    let [resolve @ Job::Resolve { tag, .. }] = &next[..] else {
        panic!("a fresh copy resolves first: {next:?}");
    };
    assert_eq!(tag.seq, 2, "of the current version");
    blocks.done(resolve.resolved(row("row of T at seq 2")));
    let jobs = blocks.take_jobs();
    let [copy @ Job::Copy { tag, .. }] = &jobs[..] else {
        panic!("the fresh copy leaves the wait list: {jobs:?}");
    };
    assert_eq!(tag.seq, 2);
    let dir = project();
    let lines = export(dir.path(), host.as_ref(), copy);
    assert_eq!(
        exported(&lines).as_deref(),
        Some(&b"row of T at seq 2"[..]),
        "{lines:?}"
    );
    blocks.done(copy.copied(lines));
    let rows = blocks.rows("entity:task:T", ROOM).join("\n");
    assert!(rows.contains("copied to file"), "{rows}");
    assert_eq!(blocks.copy_records(), 0, "the copy ended");
}

#[test]
fn s5a_fix3_r103_a_task_copy_whose_row_leaves_the_cache_reads_it_once_and_completes() {
    // S5AF2-R-103 (Codex static finding) and C3: `y` on task T; before its resolution answers, an all-inline block A
    // whose loaded body takes the whole 4 MiB is selected and opened. T's answer is trimmed out of the cache at once
    // and T needs its row again, but the copy captured its source in the same step: it leaves after exactly one
    // resolution of T, and its file holds T's row.
    let host = Arc::new(Host::default());
    let text = "{\"task_id\": \"T\", \"state\": \"RUNNING\", \"note\": \"R-103 row\"}";
    host.row("T", text);
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &task(1, "T"));
    let body = "a".repeat(PART);
    for i in 0..256i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 2, Some("R"), "A", (i as u64) * PART as u64, &body),
        );
    }
    blocks.select("entity:task:T");
    blocks.copy();
    let mut jobs = blocks.take_jobs();
    assert!(matches!(&jobs[..], [Job::Resolve { .. }]), "{jobs:?}");
    blocks.select("A");
    blocks.open();
    blocks.poll();
    assert_eq!(
        blocks.loaded_body("A").map(str::len),
        Some(MAX_CACHED_BODY_BYTES),
        "A takes the whole budget"
    );
    let (mut resolutions, mut copies) = (0, Vec::new());
    for _ in 0..16 {
        for job in std::mem::take(&mut jobs) {
            match &job {
                Job::Resolve { tag, .. } => {
                    assert_eq!(tag.block_id, "entity:task:T");
                    resolutions += 1;
                    blocks.done(job.resolved(row(text)));
                }
                Job::Copy { .. } => copies.push(job),
            }
        }
        blocks.poll();
        jobs = blocks.take_jobs();
        if jobs.is_empty() {
            break;
        }
    }
    assert_eq!(resolutions, 1, "exactly one resolution request for T");
    let [copy] = &copies[..] else {
        panic!("one copy job: {copies:?}");
    };
    let dir = project();
    let lines = export(dir.path(), host.as_ref(), copy);
    assert_eq!(
        exported(&lines).as_deref(),
        Some(text.as_bytes()),
        "{lines:?}"
    );
    blocks.done(copy.copied(lines));
    assert_eq!(blocks.copy_records(), 0);
}

#[test]
fn s5a_fix3_c4_a_source_short_of_its_length_is_refused_before_any_read() {
    // C4 (never an empty success): a copy whose references cover fewer bytes than the body's length, or none at all,
    // is refused before anything is read or written: no file, a visible failure.
    let host = Host::default();
    host.post(&part(1, Some("R"), "b", 0, "first"));
    for (case, pieces, len) in [
        ("no references", Vec::new(), 5),
        ("short of the length", vec![inline(0, "first", 1)], 9),
    ] {
        let dir = project();
        let source = CopySource::new("b", pieces, len);
        let lines = super::super::blocks::run_copy(
            dir.path(),
            &host,
            hoh_core::spawn::Direct::shared(),
            &source,
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("copied to file ")),
            "{case}: no success: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("export failed")),
            "{case}: a visible failure: {lines:?}"
        );
        assert_eq!(exports_in(dir.path()), 0, "{case}: no file");
    }
    assert!(
        host.replays().is_empty(),
        "refused before any read: {:?}",
        host.replays()
    );
}

#[test]
fn s5a_fix3_c4_an_export_of_another_length_than_the_body_leaves_no_file() {
    // C4: run_copy counts what it exported. A task row read at run time whose length is not the length the block
    // resolved is refused, and no file is left.
    let host = Host::default();
    host.row("T", "a row longer than the one resolved");
    let source = CopySource::new(
        "entity:task:T",
        vec![Piece::Inline(InlineRef {
            offset: 0,
            len: 9,
            sha256: sha("short row"),
            source: Source::Task {
                run_id: "R".to_owned(),
                task_id: "T".to_owned(),
            },
        })],
        9,
    );
    let dir = project();
    let lines = super::super::blocks::run_copy(
        dir.path(),
        &host,
        hoh_core::spawn::Direct::shared(),
        &source,
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("copied to file ")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("export failed")),
        "{lines:?}"
    );
    assert_eq!(exports_in(dir.path()), 0, "no file");
}

/// SplitMix64: the interleavings' deterministic stream (a failure names its seed).
struct Mix(u64);

impl Mix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }
}

const COPIED: [&str; 4] = ["entity:task:T1", "entity:task:T2", "M1", "M2"];

/// A task's row at `seq`: its length changes with the version.
fn row_text(task: &str, seq: i64) -> String {
    format!(
        "{{\"task_id\": \"{task}\", \"rev\": {seq}}}{}",
        "r".repeat(usize::try_from(seq % 5).unwrap_or(0))
    )
}

/// One interleaving: the host, the blocks, the jobs the event loop took and has not answered, and the body length
/// each block version's export must have.
struct World {
    seed: u64,
    host: Arc<Host>,
    blocks: Blocks,
    dir: tempfile::TempDir,
    seq: i64,
    out: Vec<Job>,
    /// A message's next offset in the current block state (a reset or a dropped block starts it again).
    ends: BTreeMap<String, u64>,
    lengths: BTreeMap<(String, u64), u64>,
    filled: bool,
    dropped: bool,
    log: Vec<String>,
}

impl World {
    fn new(seed: u64) -> Self {
        let host = Arc::new(Host::default());
        let blocks = Blocks::new(host.clone());
        let mut world = Self {
            seed,
            host,
            blocks,
            dir: project(),
            seq: 0,
            out: Vec::new(),
            ends: BTreeMap::new(),
            lengths: BTreeMap::new(),
            filled: false,
            dropped: false,
            log: Vec::new(),
        };
        for t in ["T1", "T2"] {
            world.task_update(t);
        }
        for m in ["M1", "M2"] {
            world.message(m);
        }
        world
    }

    fn fail(&self, what: &str) -> ! {
        let tail = &self.log[self.log.len().saturating_sub(16)..];
        panic!("seed {}: {what}; last steps: {tail:?}", self.seed);
    }

    fn next_seq(&mut self) -> i64 {
        self.seq += 1;
        self.seq
    }

    fn task_update(&mut self, t: &str) {
        let seq = self.next_seq();
        let text = row_text(t, seq);
        self.host.row(t, &text);
        self.lengths
            .insert((format!("entity:task:{t}"), seq as u64), text.len() as u64);
        add(&mut self.blocks, &self.host, &task(seq, t));
    }

    fn message(&mut self, m: &str) {
        let seq = self.next_seq();
        if !self.blocks.knows(m) {
            self.ends.insert(m.to_owned(), 0);
        }
        let at = self.ends.get(m).copied().unwrap_or(0);
        let text = format!("{m}@{seq};");
        add(
            &mut self.blocks,
            &self.host,
            &part(seq, Some("R"), m, at, &text),
        );
        let end = at + text.len() as u64;
        self.ends.insert(m.to_owned(), end);
        self.lengths.insert((m.to_owned(), seq as u64), end);
    }

    /// The selected block at the bound: a body of inline text that takes the 4 MiB budget nearly whole.
    fn fill(&mut self) {
        let seq = self.next_seq();
        let text = "f".repeat(MAX_CACHED_BODY_BYTES - 4096);
        add(
            &mut self.blocks,
            &self.host,
            &part(seq, Some("R"), "big", 0, &text),
        );
        self.blocks.select("big");
        self.blocks.open();
        self.blocks.poll();
    }

    /// 1000 more blocks: the descriptor bound drops the farthest.
    fn drop_some(&mut self) {
        for i in 0..1000 {
            let seq = self.next_seq();
            let id = format!("f{seq}");
            add(
                &mut self.blocks,
                &self.host,
                &part(seq, Some("R"), &id, 0, "f"),
            );
            if i % 50 == 0 {
                self.blocks.select(&id);
            }
        }
    }

    fn answer(&mut self, at: usize, fail: bool) {
        let job = self.out.remove(at);
        match &job {
            Job::Resolve {
                need: Need::Task { task_id, .. },
                ..
            } => {
                let done = if fail {
                    job.resolved(Err(ReaderError {
                        kind: ReaderErrorKind::Transport,
                        detail: "an injected failure".to_owned(),
                    }))
                } else {
                    let now = self
                        .host
                        .rows
                        .lock()
                        .expect("host")
                        .get(task_id)
                        .cloned()
                        .unwrap_or_default();
                    job.resolved(row(&now))
                };
                self.blocks.done(done);
            }
            Job::Resolve { .. } => self.fail(&format!("only task blocks resolve here: {job:?}")),
            Job::Copy { tag, .. } => {
                let lines = export(self.dir.path(), self.host.as_ref(), &job);
                if let Some(bytes) = exported(&lines) {
                    let want = self.lengths.get(&(tag.block_id.clone(), tag.seq)).copied();
                    if Some(bytes.len() as u64) != want {
                        self.fail(&format!(
                            "an export written as a success holds {} bytes, not the {want:?} of {} at seq {}",
                            bytes.len(),
                            tag.block_id,
                            tag.seq
                        ));
                    }
                }
                self.blocks.done(job.copied(lines));
            }
        }
    }

    fn check(&mut self, step: &str) {
        self.out.extend(self.blocks.take_jobs());
        if let Err(why) = self.blocks.copy_check() {
            self.fail(&format!("after {step}: C5: {why}"));
        }
    }

    fn step(&mut self, mix: &mut Mix) {
        let op = mix.below(24);
        let name = match op {
            0..5 => {
                let id = COPIED[mix.below(COPIED.len())];
                if self.blocks.knows(id) {
                    self.blocks.select(id);
                    self.blocks.copy();
                }
                format!("y {id}")
            }
            5..8 => {
                let t = ["T1", "T2"][mix.below(2)];
                self.task_update(t);
                format!("update {t}")
            }
            8..11 => {
                let m = ["M1", "M2"][mix.below(2)];
                self.message(m);
                format!("part {m}")
            }
            11..17 if !self.out.is_empty() => {
                let at = mix.below(self.out.len());
                let fail = mix.below(8) == 0;
                let what = format!(
                    "answer {} {:?}{}",
                    self.out[at].block_id(),
                    self.out[at].tag().seq,
                    if fail { " as a failure" } else { "" }
                );
                self.answer(at, fail);
                what
            }
            17..19 => {
                let id = COPIED[mix.below(COPIED.len())];
                if self.blocks.knows(id) {
                    self.blocks.select(id);
                    self.blocks.open();
                }
                format!("open {id}")
            }
            21 if !self.filled => {
                self.filled = true;
                self.fill();
                "fill the budget".to_owned()
            }
            22 if !self.dropped && mix.below(2) == 0 => {
                self.dropped = true;
                self.drop_some();
                "drop blocks".to_owned()
            }
            23 => {
                self.blocks.reset();
                self.filled = false;
                self.ends.clear();
                "reconnect".to_owned()
            }
            _ => {
                self.blocks.poll();
                "poll".to_owned()
            }
        };
        self.log.push(name.clone());
        self.check(&name);
    }

    /// The host answers everything: every copy record ends within a bounded number of rounds.
    fn drain(&mut self) {
        for _ in 0..24 {
            self.out.extend(self.blocks.take_jobs());
            if self.out.is_empty() && self.blocks.copy_records() == 0 {
                return;
            }
            for _ in 0..64 {
                if self.out.is_empty() {
                    break;
                }
                self.answer(0, false);
                self.log.push("drain: answer".to_owned());
                self.check("drain");
            }
            self.blocks.poll();
            self.check("drain: poll");
        }
        if self.blocks.copy_records() != 0 {
            self.fail(&format!(
                "{} copy records did not end once the host answered",
                self.blocks.copy_records()
            ));
        }
    }
}

#[test]
fn s5a_fix3_c5_every_copy_record_is_moved_and_ends_under_seeded_interleavings() {
    // C5 (DC-T05S5A-COPY test 5): seeded, deterministic interleavings (no wall clock) of `y`, task updates, new
    // versions, answers in any order (current, of an older seq, of an older generation after a reconnect, failures),
    // a full budget's trims, dropped blocks and reconnects. After every step the invariant holds (a block has at most
    // one copy record; a resolving one has its resolution queued or out for its version, a waiting one is in the wait
    // list, a running one is not); no export is a success with another length than its version's; and once the host
    // answers everything, every record ends within a bounded number of rounds.
    for seed in 1..=40u64 {
        let run = std::panic::catch_unwind(|| {
            let mut mix = Mix(seed);
            let mut world = World::new(seed);
            for _ in 0..48 {
                world.step(&mut mix);
            }
            world.drain();
        });
        if let Err(panic) = run {
            eprintln!("s5a_fix3_c5: the interleaving of seed {seed} failed");
            std::panic::resume_unwind(panic);
        }
    }
}

#[test]
fn s5a_fix3_m01_a_discarded_old_page_keeps_the_new_versions_binding() {
    // Codex M01 (unbind ignores the binding's seq), killed until now only by probe rv2_p04: version 1's page is
    // discarded after version 2 was bound; version 2 still reads its own segment, whole, and no binding is left.
    #[derive(Debug, Default)]
    struct Delayed {
        old: Gate,
        new: Gate,
    }
    impl SegmentFetch for Delayed {
        fn range(&self, s: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
            let old = s.artifact_id == "old";
            let gate = if old { &self.old } else { &self.new };
            gate.take();
            Ok(vec![
                if old { b'o' } else { b'n' };
                usize::try_from(end - start + 1).unwrap_or(0)
            ])
        }
    }
    let host = Arc::new(Delayed::default());
    let mut blocks = Blocks::new(host.clone());
    let body = |id: &str| {
        json!({"block_id": "b", "first_offset": 0,
            "refs": [{"artifact_id": id, "sha256": "a".repeat(64), "bytes": 600 * 1024, "mime": "text/plain", "text_kind": "text"}]})
    };
    blocks.observe("p", Some("R"), 1, "public.message", &body("old"));
    blocks.select("b");
    blocks.open();
    blocks.observe("p", Some("R"), 2, "public.message", &body("new"));
    blocks.open();
    host.old.give(10);
    settle(&mut blocks, "the old page is discarded", |b| {
        b.in_flight() == 1
    });
    host.new.give(10);
    settle(&mut blocks, "version 2 ends", |b| {
        !matches!(b.body_load("b"), Some(BodyLoad::Loading { .. }))
    });
    assert_eq!(blocks.loaded_body("b").map(str::len), Some(600 * 1024));
    assert!(
        blocks
            .loaded_body("b")
            .is_some_and(|b| b.bytes().all(|c| c == b'n')),
        "version 2's own bytes"
    );
    let held = blocks.held();
    assert_eq!(held.versions, 0, "{held:?}");
    assert_eq!(held.bytes, held.ledger, "{held:?}");
}

#[test]
fn s5a_fix3_m03_a_background_follow_up_never_evicts_the_drawn_anchor() {
    // Codex M03 (make_room may evict the anchor), killed until now only by probe rv2_p08: a task's resolution makes
    // its follow-up load wait while the selected block's loaded body takes the budget; the drawn body stays, the
    // waiting load says so, and selecting it lets it load.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &task(1, "T"));
    blocks.select("entity:task:T");
    blocks.open();
    let resolving = blocks.take_jobs();
    let text = "x".repeat(PART);
    for i in 0..256i64 {
        add(
            &mut blocks,
            &host,
            &part(i + 2, Some("R"), "anchor", (i as u64) * PART as u64, &text),
        );
    }
    blocks.select("anchor");
    blocks.open();
    host.object("background", b"abc".to_vec());
    blocks.done(resolving[0].resolved(Ok((
        vec![Piece::Segment(BodySegment {
            artifact_id: "background".into(),
            sha256: "a".repeat(64),
            first_offset: 0,
            len: 3,
            text: true,
        })],
        Vec::new(),
    ))));
    blocks.poll();
    assert_eq!(
        blocks.loaded_body("anchor").map(str::len),
        Some(MAX_CACHED_BODY_BYTES),
        "the drawn body stays"
    );
    assert!(
        blocks
            .rows("entity:task:T", ROOM)
            .join("\n")
            .contains("没有空间读取正文"),
        "{:?}",
        blocks.rows("entity:task:T", ROOM)
    );
    blocks.select("entity:task:T");
    blocks.open();
    blocks.poll();
    assert_eq!(
        blocks.loaded_body("entity:task:T"),
        Some("abc"),
        "selecting the waiting load lets it load"
    );
}

#[test]
fn s5a_fix3_m04_a_copy_checks_identity_offset_length_and_hash_and_leaves_no_file() {
    // Codex M04 (no re-read offset check), killed until now only by probe rv2_p03: the event a copy reads again for
    // its last part names another block, another offset, another length or another text: refused, no file.
    for case in ["identity", "offset", "length", "hash"] {
        let host = Arc::new(Host::default());
        let mut blocks = Blocks::new(host.clone());
        add(&mut blocks, &host, &part(1, Some("R"), "b", 0, "first"));
        host.object("seg", b"middle".to_vec());
        add(
            &mut blocks,
            &host,
            &json!({"seq": 2, "project_id": "p", "run_id": "R", "kind": "public.message",
                "payload": {"block_id": "b", "first_offset": 5,
                    "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 6, "mime": "text/plain", "text_kind": "text"}]}}),
        );
        add(&mut blocks, &host, &part(3, Some("R"), "b", 11, "last"));
        blocks.select("b");
        blocks.copy();
        let jobs = blocks.take_jobs();
        {
            let mut events = host.events.lock().expect("host");
            let event = events.iter_mut().find(|e| e["seq"] == 3).expect("seq 3");
            match case {
                "identity" => event["payload"]["block_id"] = json!("other"),
                "offset" => event["payload"]["first_offset"] = json!(12),
                "length" => event["payload"]["text"] = json!("longer"),
                _ => event["payload"]["text"] = json!("LAST"),
            }
        }
        let [copy] = &jobs[..] else {
            panic!("{case}: one copy job: {jobs:?}");
        };
        let dir = project();
        let lines = export(dir.path(), host.as_ref(), copy);
        assert!(
            !lines.iter().any(|l| l.starts_with("copied to file ")),
            "{case}: no success on a reference that does not match: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("error")),
            "{case}: a visible failure: {lines:?}"
        );
        assert_eq!(exports_in(dir.path()), 0, "{case}: no file");
    }
}

#[test]
fn s5a_fix3_m05_a_copy_refuses_a_gap_in_its_references() {
    // Codex M05 (no copy offset continuity check), killed until now only by probe rv2_p07: the parts at 0..5 and
    // 7..11 leave a gap; the copy names it and writes no file.
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(&mut blocks, &host, &part(1, Some("R"), "b", 0, "first"));
    add(&mut blocks, &host, &part(2, Some("R"), "b", 7, "last"));
    blocks.select("b");
    blocks.copy();
    let jobs = blocks.take_jobs();
    let [copy] = &jobs[..] else {
        panic!("one copy job: {jobs:?}");
    };
    let dir = project();
    let lines = export(dir.path(), host.as_ref(), copy);
    assert!(
        lines.iter().any(|l| l.contains("not contiguous")),
        "the gap is named: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("copied to file ")),
        "{lines:?}"
    );
    assert_eq!(exports_in(dir.path()), 0, "no file");
}

// Half B of round 3 (S5AF2-R-200..202): where a notice is drawn and the tests the review's mutants survived.

/// The frame's rows inside `rect` (a wide character's second cell skipped).
fn cells_in(app: &App, width: u16, height: u16, rect: ratatui::layout::Rect) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
    let buffer = terminal.backend().buffer();
    (rect.y..rect.bottom().min(height))
        .map(|y| {
            let mut row = String::new();
            let mut x = rect.x;
            while x < rect.right().min(width) {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += crate::tui::tests::observed_span(&buffer[(x, y)]);
            }
            row
        })
        .collect()
}

/// The selected `blk-msg` paged past the end of its newer, shorter version, which the next open loads: the anchor
/// clamps with a notice that names `blk-msg` (the steps of `test_012_04`). `open` reads the newer version.
fn clamp_msg(app: &mut App, open: impl Fn(&mut App)) {
    select_by_keys(app, "blk-msg");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let _ = draw(app, 120, 30);
    app.key(key(KeyCode::PageDown));
    let far = app.blocks.anchor().cloned().expect("anchor");
    assert!(far.grapheme_offset > 3, "{far:?}");
    event(
        app,
        200,
        "public.message",
        json!({"block_id": "blk-msg", "speaker": "assistant", "role": "developer", "attempt_id": "A1",
            "stream": "text", "first_offset": 0, "text": "短e\u{301}"}),
    );
    open(app);
    app.poll_blocks();
    assert_eq!(
        app.blocks.anchor().map(|a| a.grapheme_offset),
        Some(1),
        "clamped to the last grapheme"
    );
    assert!(
        app.blocks.notice_for("blk-msg").is_some(),
        "the notice names blk-msg"
    );
}

#[test]
fn s5a_fix3_r200_a_notice_is_drawn_in_the_fullscreen_block() {
    // S5AF2-R-200 (fullscreen_rows): the notice is drawn where its block is drawn. The selected block is in
    // fullscreen when its offset clamps: the 120x50 frame, which shows only that block, shows the notice.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    clamp_msg(&mut app, |app| {
        app.apply_action(Action::BlockFullscreen);
    });
    assert_eq!(app.blocks.fullscreen(), Some("blk-msg"), "in fullscreen");
    let shown = draw(&app, 120, 50).join("\n");
    assert!(
        shown.contains("已钳到最后字素 1"),
        "the clamp is said in the fullscreen block:\n{shown}"
    );
}

#[test]
fn s5a_fix3_r200_a_notice_is_drawn_under_its_blocks_focus_row() {
    // S5AF2-R-200 (focus_body): the Focus's rows draw a notice under the row of the block it names, as the
    // Workspace's do: in the 120x50 frame the Focus's own pane says the clamp of its selected block.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    focus_on(
        &mut app,
        json!([
            descriptor(1, "public.message", "blk-msg", "FOCUS-SUM-1", json!([])),
            descriptor(
                2,
                "public.tool_completed",
                "blk-tool",
                "FOCUS-SUM-2",
                json!([])
            ),
        ]),
    );
    clamp_msg(&mut app, |app| {
        app.key(key(KeyCode::Enter));
    });
    let _ = draw(&app, 120, 50);
    let pane = focus_pane(&app);
    let rows = cells_in(&app, 120, 50, pane);
    let at = rows
        .iter()
        .position(|r| r.contains("FOCUS-SUM-1"))
        .unwrap_or_else(|| panic!("the Focus row of blk-msg:\n{}", rows.join("\n")));
    assert!(
        rows.get(at + 1)
            .is_some_and(|r| r.contains("提示：块 blk-msg")),
        "the notice is under the block's Focus row:\n{}",
        rows.join("\n")
    );
}

#[test]
fn s5a_fix3_r200_a_notice_under_a_block_on_the_bottom_row_is_revealed() {
    // S5AF2-R-200 (reveal): the selected evidence block X is reclaimed and the decision block Y above it is its
    // fallback. Y is folded, one row, on the pane's bottom row, the pane scrolled up (60 rows above, X and 20 rows
    // below). The notice row goes under Y's row: the view scrolls with that row counted, so the 120x50 frame shows it.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put(
        "art-e1",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        )),
    );
    for k in 1..=60 {
        event(
            &mut app,
            k,
            "attempt.moved",
            json!({"attempt_id": "A1", "to": "RUNNING"}),
        );
    }
    event(
        &mut app,
        61,
        "decision.applied",
        json!({"decision_id": "D1", "summary": "X 决定 X"}),
    );
    event(
        &mut app,
        62,
        "evidence.recorded",
        json!({"evidence_id": "E1", "check_id": "unit", "outcome": "PASS",
            "artifacts": [{"artifact_id": "art-e1", "sha256": "s-e1", "path": "report.txt",
                "bytes": EVIDENCE.len(), "mime": "text/plain", "kind": "report", "name": "report.txt"}]}),
    );
    for k in 63..=82 {
        event(
            &mut app,
            k,
            "attempt.moved",
            json!({"attempt_id": "A1", "to": "RUNNING"}),
        );
    }
    let _ = draw(&app, 120, 50);
    select_by_keys(&mut app, "event:p1:62:0");
    let _ = draw(&app, 120, 50);
    let (row, doc) = {
        let frame = app.frame_body.borrow();
        let rows: Vec<usize> = frame
            .reveal
            .owners
            .iter()
            .enumerate()
            .filter(|(_, o)| o.as_deref() == Some("event:p1:61:0"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(rows.len(), 1, "Y is one row: {rows:?}");
        (rows[0], frame.doc_len)
    };
    app.body_scroll = doc - (row + 1);
    app.scroll_doc = doc;
    let _ = draw(&app, 120, 50);
    {
        let frame = app.frame_body.borrow();
        let end = frame.doc_len - frame.reveal.from_end;
        assert_eq!(row + 1, end, "Y is on the pane's bottom row");
    }
    assert!(app.body_scroll > 0, "scrolled up");
    assert_eq!(selected(&app).as_deref(), Some("event:p1:62:0"));
    app.key(key(KeyCode::Enter));
    let mut copied = Vec::new();
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    assert_eq!(
        selected(&app).as_deref(),
        Some("event:p1:61:0"),
        "Y is the fallback"
    );
    assert!(
        app.blocks.notice_for("event:p1:61:0").is_some(),
        "the notice names Y"
    );
    let shown = draw(&app, 120, 50).join("\n");
    assert!(
        shown.contains("已不可恢复（对象已回收），已选 event:p1:61:0"),
        "the notice row is in view:\n{shown}"
    );
}

#[test]
fn s5a_fix3_r200_with_no_fallback_the_notice_is_on_the_status_line() {
    // S5AF2-R-200 (no fallback): the only block of the Run is selected far above the transcript's tail and its object
    // is reclaimed: no block is selected after it, so its notice names none. It is still in view: on the status line
    // by the editor (where the transcript's tail, out of view, also gets it).
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put(
        "art-e1",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (collected)",
        )),
    );
    event(
        &mut app,
        5,
        "evidence.recorded",
        json!({"evidence_id": "E1", "check_id": "unit", "outcome": "PASS",
            "artifacts": [{"artifact_id": "art-e1", "sha256": "s-e1", "path": "report.txt",
                "bytes": EVIDENCE.len(), "mime": "text/plain", "kind": "report", "name": "report.txt"}]}),
    );
    for k in 0..80 {
        event(
            &mut app,
            100 + k,
            "attempt.moved",
            json!({"attempt_id": "A1", "to": "RUNNING"}),
        );
    }
    let _ = draw(&app, 120, 50);
    select_by_keys(&mut app, "event:p1:5:0");
    let _ = draw(&app, 120, 50);
    assert!(app.body_scroll > 0, "the view scrolled up to the block");
    app.key(key(KeyCode::Enter));
    let mut copied = Vec::new();
    answer_jobs(&mut app, &mut copied);
    app.poll_blocks();
    assert!(
        !app.blocks.knows("event:p1:5:0"),
        "the reclaimed block is unrecoverable"
    );
    assert_eq!(selected(&app), None, "no fallback block");
    let shown = draw(&app, 120, 50).join("\n");
    assert!(
        shown.contains("已不可恢复") && shown.contains("已选 无"),
        "the notice is in view:\n{shown}"
    );
}

/// A clamp notice of message `m` (Blocks alone): `m` paged past the end of its newer, shorter version, loaded again.
fn clamped_blocks() -> (Arc<Host>, Blocks) {
    let host = Arc::new(Host::default());
    let mut blocks = Blocks::new(host.clone());
    add(
        &mut blocks,
        &host,
        &part(
            1,
            Some("R"),
            "m",
            0,
            "line one\nline two\nline three\nline four\n",
        ),
    );
    add(
        &mut blocks,
        &host,
        &part(2, Some("R"), "other", 0, "another block"),
    );
    blocks.select("m");
    blocks.open();
    blocks.poll();
    let narrow = super::super::blocks::Room { width: 12, rows: 1 };
    for _ in 0..3 {
        let _ = blocks.rows("m", narrow);
        blocks.page(true);
    }
    assert!(
        blocks.anchor().is_some_and(|a| a.grapheme_offset > 5),
        "{:?}",
        blocks.anchor()
    );
    add(&mut blocks, &host, &part(3, Some("R"), "m", 0, "ab"));
    blocks.open();
    blocks.poll();
    assert!(blocks.notice_for("m").is_some(), "the clamp's notice");
    (host, blocks)
}

#[test]
fn s5a_fix3_r201_agy_m03_selecting_another_block_clears_the_notice() {
    // S5AF2-R-201, mutant AGY-M03 (the notice is not cleared when another block is selected): the notice names the
    // clamped block until another block is selected; then no block has it.
    let (_host, mut blocks) = clamped_blocks();
    blocks.select("m");
    assert!(
        blocks.notice_for("m").is_some(),
        "kept while m stays selected"
    );
    blocks.select("other");
    assert_eq!(
        blocks.notice_for("m"),
        None,
        "cleared by selecting another block"
    );
    assert_eq!(blocks.notice_for("other"), None);
}

#[test]
fn s5a_fix3_r201_agy_m06_the_notice_is_under_its_own_block_only() {
    // S5AF2-R-201, mutant AGY-M06 (notice_for ignores the block): the notice is drawn under the block it names and
    // under no other.
    let (_host, blocks) = clamped_blocks();
    assert!(blocks.notice_for("m").is_some());
    assert_eq!(blocks.notice_for("other"), None, "not under another block");
}
