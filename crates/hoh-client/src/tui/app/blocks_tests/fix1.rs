//! M4-T05 S5a fix round 1 (DC-T05S5A-FIX1): the block jobs' one bound, the block state's Run and connection lifetime,
//! the retained bodies' bound, and the tests that kill the review's surviving mutants (RV-M01, RV-M02, RV-M03, RV-M05,
//! RV-M06). `s5a_fix1_r1xx_*` names the finding (S5A1-R-1xx) a test is red for; `s5a_fix1_rv_m0x_*` the mutant.
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::Blocks;

fn text(body: &str) -> Result<(Vec<Piece>, Vec<String>), ReaderError> {
    Ok((
        vec![Piece::Text {
            offset: 0,
            text: body.to_owned(),
        }],
        Vec::new(),
    ))
}

fn ids(jobs: &[Job]) -> Vec<String> {
    jobs.iter().map(|j| j.block_id().to_owned()).collect()
}

#[test]
fn s5a_fix1_r100_a_streamed_block_keeps_only_its_latest_version() {
    // DC-T05S5A-FIX1 rule 3: 200 streamed parts of one block (1 KiB each, every one a newer seq) leave one version of
    // it, never one snapshot per seq: the 200 KiB body, not the sum of every earlier version.
    let mut blocks = Blocks::default();
    for seq in 1..=200i64 {
        blocks.observe(
            "p",
            Some("R"),
            seq,
            "public.message",
            &json!({"block_id": "stream", "first_offset": (seq - 1) * 1024, "text": "x".repeat(1024)}),
        );
    }
    let held = blocks.held();
    assert!(held.versions <= 1, "one version of the block: {held:?}");
    assert_eq!(held.facts, 1, "{held:?}");
    assert!(
        held.bytes <= 200 * 1024,
        "the latest body only, not every snapshot: {held:?}"
    );
}

#[test]
fn s5a_fix1_r100_facts_leave_with_their_block_and_count_in_the_byte_bound() {
    // DC-T05S5A-FIX1 rule 3: 1010 inline blocks of 16 KiB. A fact leaves with its block's descriptor, and the bytes
    // the blocks keep count against the list's 4 MiB: never more facts than descriptors, never more than 4 MiB held.
    // The selected block stays.
    let mut blocks = Blocks::default();
    let body = "x".repeat(16 * 1024);
    blocks.observe(
        "p",
        Some("R"),
        1,
        "public.message",
        &json!({"block_id": "b0001", "text": body}),
    );
    blocks.select("b0001");
    for seq in 2..=1010i64 {
        blocks.observe(
            "p",
            Some("R"),
            seq,
            "public.message",
            &json!({"block_id": format!("b{seq:04}"), "text": body}),
        );
    }
    let held = blocks.held();
    assert!(
        held.facts <= held.descriptors,
        "no fact without its descriptor: {held:?}"
    );
    assert!(
        held.versions <= held.descriptors,
        "no bound body without its descriptor: {held:?}"
    );
    assert!(
        held.bytes <= MAX_CACHED_BODY_BYTES,
        "the retained bytes count against the 4 MiB bound: {held:?}"
    );
    assert!(blocks.knows("b0001"), "the selected block is never dropped");
    // S2's eviction order: the blocks farthest from the selected one leave first, the nearest stay.
    assert!(blocks.knows("b0002"), "the nearest block is kept");
    assert!(!blocks.knows("b1010"), "the farthest block left first");
}

#[test]
fn s5a_fix1_r102_attaching_another_run_resets_the_blocks_and_drops_old_answers() {
    // DC-T05S5A-FIX1 rule 2: attaching another Run resets the block state (list, facts, selection, expansion,
    // fullscreen, search layer, queued jobs), and an answer of the older generation never touches the new one, not
    // even for the same block identity at the same seq. The draft stays.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    app.blocks.select("entity:task:T1");
    app.blocks.open();
    let old = app.take_block_jobs();
    assert_eq!(ids(&old), ["entity:task:T1"]);
    // A job asked for and not taken yet.
    app.blocks.select("event:p1:5:0");
    app.blocks.open();
    select_by_keys(&mut app, "blk-msg");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('f')));
    assert_eq!(app.blocks.fullscreen(), Some("blk-msg"));
    app.apply_action(Action::ListSearch);
    assert_eq!(app.stack.last(), Some(&Layer::BlockSearch));
    let before = kept(&app);
    app.attach("R2", "RUNNING");
    assert_eq!(kept(&app), before, "the draft stays");
    assert!(
        app.blocks.anchor().is_none(),
        "R's selection does not survive"
    );
    assert_eq!(app.blocks.fullscreen(), None, "R's fullscreen is gone");
    assert!(app.blocks.layers().is_empty(), "no block layer of R");
    assert!(app.blocks.search().is_none());
    assert!(
        !app.stack.contains(&Layer::BlockSearch),
        "R's block search layer is closed"
    );
    for id in IDS {
        assert!(!app.blocks.knows(id), "{id} of R is not a block of R2");
    }
    assert!(
        app.take_block_jobs().is_empty(),
        "R's queued jobs are dropped"
    );
    // R2 has a task T1 at the same seq: R's late answer is of an older generation and is dropped.
    app.event(
        &json!({"seq": 6, "project_id": "p1", "run_id": "R2", "kind": "task.moved",
        "payload": {"task_id": "T1", "from": "READY", "to": "RUNNING"}}),
    );
    app.block_job_done(old[0].resolved(text("OLD BODY OF R")));
    app.poll_blocks();
    app.blocks.select("entity:task:T1");
    app.blocks.open();
    let jobs = app.take_block_jobs();
    assert_eq!(ids(&jobs), ["entity:task:T1"], "R2's T1 is still unread");
    assert!(
        format!("{:?}", jobs[0]).contains("\"R2\""),
        "read from R2: {jobs:?}"
    );
    assert_ne!(
        app.blocks.loaded_body("entity:task:T1"),
        Some("OLD BODY OF R")
    );
    let shown = draw(&app, 120, 30).join("\n");
    assert!(!shown.contains("OLD BODY OF R"), "{shown}");
    assert!(
        !shown.contains("blk-msg"),
        "R's fullscreen does not cover R2:\n{shown}"
    );
    assert!(app.take_requests().is_empty());
}

#[test]
fn s5a_fix1_r103_resolves_copies_and_reads_share_two_in_flight_first_in_first_out() {
    // DC-T05S5A-FIX1 rule 1: resolutions and copies count against S2's two in flight with the page reads; the others
    // wait, first in first out, and start as answers come.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    for i in 1..=5 {
        event(
            &mut app,
            i,
            "task.moved",
            json!({"task_id": format!("T{i}"), "to": "RUNNING"}),
        );
        app.blocks.select(&format!("entity:task:T{i}"));
        app.blocks.open();
    }
    let first = app.take_block_jobs();
    assert_eq!(
        ids(&first),
        ["entity:task:T1", "entity:task:T2"],
        "two in flight, in the order asked"
    );
    event(
        &mut app,
        6,
        "public.message",
        json!({"block_id": "copy", "speaker": "assistant", "text": "public text"}),
    );
    app.blocks.select("copy");
    for _ in 0..8 {
        app.blocks.copy();
    }
    assert!(
        app.take_block_jobs().is_empty(),
        "the copy waits behind the two reads"
    );
    let mut order = Vec::new();
    let mut out = first;
    while !out.is_empty() {
        let job = out.remove(0);
        let done = match &job {
            Job::Resolve { .. } => job.resolved(text("X task X")),
            Job::Copy { .. } => job.copied(vec!["copied".to_owned()]),
        };
        app.block_job_done(done);
        app.poll_blocks();
        let next = app.take_block_jobs();
        assert!(
            out.len() + next.len() <= 2,
            "never more than two out: {out:?} {next:?}"
        );
        order.extend(ids(&next));
        out.extend(next);
    }
    assert_eq!(
        order,
        ["entity:task:T3", "entity:task:T4", "entity:task:T5", "copy"],
        "first in, first out; one copy for the presses that waited"
    );
}

#[test]
fn s5a_fix1_rv_m01_a_late_resolution_never_replaces_a_newer_version() {
    // RV-M01: a resolution of seq 1 that comes after seq 2 is dropped; seq 2 is still read.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    event(
        &mut app,
        1,
        "task.moved",
        json!({"task_id": "T1", "to": "READY"}),
    );
    app.blocks.select("entity:task:T1");
    app.blocks.open();
    let jobs = app.take_block_jobs();
    assert_eq!(jobs.len(), 1);
    event(
        &mut app,
        2,
        "task.moved",
        json!({"task_id": "T1", "to": "RUNNING"}),
    );
    app.block_job_done(jobs[0].resolved(text("OLD BODY")));
    app.poll_blocks();
    assert_ne!(app.blocks.loaded_body("entity:task:T1"), Some("OLD BODY"));
    app.blocks.open();
    let jobs = app.take_block_jobs();
    assert!(
        matches!(&jobs[..], [job] if job.seq() == Some(2)),
        "the newer version is read: {jobs:?}"
    );
}

#[test]
fn s5a_fix1_rv_m02_retry_reads_nothing_for_a_block_that_did_not_fail() {
    // RV-M02: `list.retry` on a block that neither failed nor was opened starts nothing.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    select_by_keys(&mut app, "entity:task:T1");
    app.apply_action(Action::BlockRetry);
    assert!(
        app.take_block_jobs().is_empty(),
        "no read for a block that did not fail"
    );
}

#[test]
fn s5a_fix1_rv_m03_slash_over_a_drawer_keeps_the_drawer_filter() {
    // RV-M03: with a drawer on top, `/` is the drawer's row filter, never the selected block's search.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    select_by_keys(&mut app, "blk-msg");
    app.push_layer(Layer::Drawer);
    app.apply_action(Action::ListSearch);
    assert_ne!(app.stack.last(), Some(&Layer::BlockSearch));
    assert!(app.blocks.search().is_none());
}

#[test]
fn s5a_fix1_rv_m05_a_late_copy_receipt_stays_with_its_block() {
    // RV-M05: a copy's receipt goes to the block copied, not to the block selected when it comes.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    app.blocks.select("blk-msg");
    app.blocks.copy();
    let jobs = app.take_block_jobs();
    assert_eq!(ids(&jobs), ["blk-msg"]);
    app.blocks.select("blk-tool");
    app.block_job_done(jobs[0].copied(vec!["RV COPY RECEIPT".to_owned()]));
    assert!(
        app.blocks
            .rows("blk-msg", 12)
            .iter()
            .any(|l| l.contains("RV COPY RECEIPT"))
    );
    assert!(
        !app.blocks
            .rows("blk-tool", 12)
            .iter()
            .any(|l| l.contains("RV COPY RECEIPT"))
    );
}

#[test]
fn s5a_fix1_rv_m06_a_deferred_search_runs_only_on_its_still_selected_block() {
    // RV-M06: a search asked before its block's body was read runs once it is, only while that block is selected;
    // never on the block selected meanwhile.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("seg", Ok(b"X seg X".to_vec()));
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "seg", "speaker": "assistant", "first_offset": 0,
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 7, "mime": "text/plain"}]}),
    );
    event(
        &mut app,
        2,
        "public.message",
        json!({"block_id": "other", "speaker": "assistant", "text": "X other X"}),
    );
    app.blocks.select("other");
    app.blocks.open();
    app.poll_blocks();
    assert_eq!(app.blocks.loaded_body("other"), Some("X other X"));
    app.blocks.select("seg");
    app.blocks.search_for("X");
    assert!(app.blocks.search().is_none(), "seg's body is not read yet");
    app.blocks.select("other");
    poll_until(&mut app, "seg's body loads", |app| {
        app.blocks.loaded_body("seg").is_some()
    });
    assert!(
        app.blocks.search().is_none(),
        "the search was seg's, and seg is no longer selected: {:?}",
        app.blocks.search().map(|s| s.block_id().to_owned())
    );
}
