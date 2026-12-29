//! M4-T05 S5a fix round 1 (DC-T05S5A-FIX1): the block jobs' one bound, the block state's Run and connection lifetime,
//! the retained bodies' bound, and the tests that kill the review's surviving mutants (RV-M01, RV-M02, RV-M03, RV-M05,
//! RV-M06). `s5a_fix1_r1xx_*` names the finding (S5A1-R-1xx) a test is red for; `s5a_fix1_rv_m0x_*` the mutant.
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::Blocks;

/// A pane of 120 columns and an expansion of twelve rows.
const ROOM: super::super::blocks::Room = super::super::blocks::Room {
    width: 120,
    rows: 12,
};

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
fn s5a_fix1_r100_facts_leave_with_their_descriptor_at_the_descriptor_bound() {
    // DC-T05S5A-FIX1 rule 3 as DC-T05S5A-MEM narrowed it (S5AMEM-R-110 e): 1010 inline blocks of 16 KiB. At the
    // descriptor bound (1000) the descriptors farthest from the selected block leave, and a fact leaves with its
    // descriptor: never more facts than descriptors. Bytes alone never drop a descriptor (MEM-2); the bytes the blocks
    // keep stay within the list's 4 MiB. The selected block stays.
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
    // wait, first in first out, and start as answers come. A resolution waits behind the copy, so a copy out counts.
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
    event(
        &mut app,
        7,
        "task.moved",
        json!({"task_id": "T6", "to": "RUNNING"}),
    );
    app.blocks.select("entity:task:T6");
    app.blocks.open();
    assert!(
        app.take_block_jobs().is_empty(),
        "the copy and the next resolution wait behind the two reads"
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
        [
            "entity:task:T3",
            "entity:task:T4",
            "entity:task:T5",
            "copy",
            "entity:task:T6"
        ],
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
            .rows("blk-msg", ROOM)
            .iter()
            .any(|l| l.contains("RV COPY RECEIPT"))
    );
    assert!(
        !app.blocks
            .rows("blk-tool", ROOM)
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
            "refs": [{"artifact_id": "seg", "sha256": "a".repeat(64), "bytes": 7, "mime": "text/plain", "text_kind": "text"}]}),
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

/// The numbers `n` of the `{prefix}NNN` markers on screen.
fn markers(shown: &[String], prefix: &str, digits: usize) -> Vec<usize> {
    let mut found = std::collections::BTreeSet::new();
    for row in shown {
        let mut rest = row.as_str();
        while let Some(at) = rest.find(prefix) {
            let tail = &rest[at + prefix.len()..];
            let number: String = tail.chars().take_while(char::is_ascii_digit).collect();
            if number.len() == digits {
                found.insert(number.parse::<usize>().expect("digits"));
            }
            rest = &rest[at + prefix.len()..];
        }
    }
    found.into_iter().collect()
}

#[test]
fn s5a_fix1_r104_fullscreen_pages_by_its_drawn_window_without_a_gap() {
    // DC-T05S5A-FIX1 rule 4 (S5A1-R-104): a fullscreen block shows its body from the anchor and PageDown moves by the
    // window drawn: the next window starts on the line after the last one shown, and PageUp shows the previous one.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let text: String = (0..300).map(|i| format!("RVLINE-{i:03}\n")).collect();
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "paging", "speaker": "assistant", "text": text}),
    );
    select_by_keys(&mut app, "paging");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('f')));
    let before = kept(&app);
    let mut windows = Vec::new();
    for _ in 0..3 {
        windows.push(markers(&draw(&app, 120, 30), "RVLINE-", 3));
        app.key(key(KeyCode::PageDown));
    }
    windows.push(markers(&draw(&app, 120, 30), "RVLINE-", 3));
    assert_eq!(
        windows[0].first(),
        Some(&0),
        "the first line first: {windows:?}"
    );
    for pair in windows.windows(2) {
        let (shown, next) = (&pair[0], &pair[1]);
        assert!(shown.len() > 10, "a full window: {windows:?}");
        assert_eq!(
            next.first().copied(),
            shown.last().map(|l| l + 1),
            "the next window starts after the last line shown: {windows:?}"
        );
        assert!(
            shown.windows(2).all(|w| w[1] == w[0] + 1),
            "no line skipped inside a window: {windows:?}"
        );
    }
    app.key(key(KeyCode::PageUp));
    assert_eq!(
        markers(&draw(&app, 120, 30), "RVLINE-", 3),
        windows[2],
        "PageUp shows the window before"
    );
    assert_eq!(
        (kept(&app).draft, kept(&app).cursor),
        (before.draft, before.cursor)
    );
}

#[test]
fn s5a_page_up_from_a_short_last_window_shows_the_whole_window_before_it() {
    // DC-T05S5A-FIX1 rule 4 (T04GA-F1-001): the last window may hold a few rows only. PageUp from there shows the window
    // before it, not a window that begins those few rows higher; expanded and fullscreen, by the key and by the wheel.
    let dir = tempfile::tempdir().expect("tempdir");
    for full in [false, true] {
        for wheel in [false, true] {
            let (mut app, _) = workspace(dir.path());
            let text: String = (0..53).map(|i| format!("RVLINE-{i:03}\n")).collect();
            event(
                &mut app,
                1,
                "public.message",
                json!({"block_id": "paging", "speaker": "assistant", "text": text}),
            );
            select_by_keys(&mut app, "paging");
            app.key(key(KeyCode::Enter));
            app.poll_blocks();
            if full {
                app.key(key(KeyCode::Char('f')));
            }
            // The body's rows alone: the list's own row above the expansion repeats the text in one line.
            let shown = |app: &App| {
                let rows = draw(app, 120, 30);
                let head = rows.iter().position(|row| row.contains("展开 "));
                markers(&rows[head.map_or(0, |at| at + 1)..], "RVLINE-", 3)
            };
            let mut windows = vec![shown(&app)];
            while windows.last().and_then(|w| w.last()) != Some(&52) {
                assert!(windows.len() < 20, "{windows:?}");
                app.key(key(KeyCode::PageDown));
                windows.push(shown(&app));
            }
            let [.., before, last] = &windows[..] else {
                panic!("one window only: {windows:?}");
            };
            assert!(
                last.len() * 2 < before.len(),
                "the last window is a short one: {windows:?}"
            );
            if wheel {
                let row = row_with(&draw(&app, 120, 30), "RVLINE-052");
                app.mouse(MouseEvent {
                    kind: MouseEventKind::ScrollUp,
                    column: 4,
                    row,
                    modifiers: KeyModifiers::NONE,
                });
            } else {
                app.key(key(KeyCode::PageUp));
            }
            assert_eq!(&shown(&app), before, "full {full} wheel {wheel}");
        }
    }
}

#[test]
fn s5a_fix1_r104_an_expanded_wrapped_block_pages_by_its_rendered_rows() {
    // DC-T05S5A-FIX1 rule 4 (S5A1-R-104): lines longer than the pane wrap; the expansion shows its rendered rows from
    // the anchor, and PageDown moves past exactly the words shown (at most one word cut at the window's edge).
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let text: String = (0..40)
        .map(|line| {
            let words: Vec<String> = (0..20).map(|w| format!("w{:04}", line * 20 + w)).collect();
            format!("{}\n", words.join(" "))
        })
        .collect();
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "wrapped", "speaker": "assistant", "text": text}),
    );
    select_by_keys(&mut app, "wrapped");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    // Only the expansion's rows: the block's own row above it shows words of its own.
    let window = |app: &App| {
        let shown = draw(app, 80, 20);
        let header = shown
            .iter()
            .position(|row| row.contains("展开 "))
            .unwrap_or_else(|| {
                panic!("the expansion's header is on screen (its window fits the pane): {shown:#?}")
            });
        markers(&shown[header + 1..], "w", 4)
    };
    let first = window(&app);
    app.key(key(KeyCode::PageDown));
    let second = window(&app);
    app.key(key(KeyCode::PageUp));
    let back = window(&app);
    assert_eq!(
        first.first(),
        Some(&0),
        "the window starts at the anchor: {first:?}"
    );
    assert!(
        first.windows(2).all(|w| w[1] == w[0] + 1),
        "the rendered window has no gap: {first:?}"
    );
    let (last, next) = (
        *first.last().expect("words"),
        *second.first().expect("words"),
    );
    assert!(
        next > last && next <= last + 2,
        "PageDown moves past the words shown, no further: {first:?} then {second:?}"
    );
    assert_eq!(back, first, "PageUp comes back");
}

#[test]
fn s5a_fix1_r105_the_wheel_over_the_selected_expanded_or_fullscreen_block_pages_it() {
    // DC-T05S5A-FIX1 rule 4 (S5A1-R-105): the wheel over the selected expanded (or fullscreen) block takes the same
    // action as PageUp/PageDown.
    let dir = tempfile::tempdir().expect("tempdir");
    for full in [false, true] {
        let make = || {
            let (mut app, _) = workspace(dir.path());
            let text: String = (0..80).map(|i| format!("line-{i:03}\n")).collect();
            event(
                &mut app,
                1,
                "public.message",
                json!({"block_id": "paging", "speaker": "assistant", "text": text}),
            );
            select_by_keys(&mut app, "paging");
            app.key(key(KeyCode::Enter));
            app.poll_blocks();
            if full {
                app.key(key(KeyCode::Char('f')));
            }
            app
        };
        let (mut keys, mut wheels) = (make(), make());
        let shown = draw(&wheels, 120, 30);
        let row = row_with(&shown, "line-003");
        assert_eq!(
            wheels.hit(4, row),
            super::super::click::Target::Block("paging".to_owned())
        );
        let before = kept(&wheels);
        // Both Apps drawn at the same size: a key, like the wheel, acts on what was drawn.
        let _ = draw(&keys, 120, 30);
        keys.key(key(KeyCode::PageDown));
        wheels.mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 4,
            row,
            modifiers: KeyModifiers::NONE,
        });
        let moved = wheels.blocks.anchor().map(|a| a.grapheme_offset);
        assert!(moved > Some(0), "full {full}: the wheel paged the block");
        assert_eq!(
            wheels.blocks.anchor(),
            keys.blocks.anchor(),
            "full {full}: the wheel is PageDown"
        );
        assert_eq!(kept(&wheels), before, "full {full}: the draft stays");
        let _ = draw(&wheels, 120, 30);
        let _ = draw(&keys, 120, 30);
        keys.key(key(KeyCode::PageUp));
        let row = row_with(&draw(&wheels, 120, 30), "line-0");
        wheels.mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 4,
            row,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            wheels.blocks.anchor(),
            keys.blocks.anchor(),
            "full {full}: the wheel up is PageUp"
        );
    }
}

#[test]
fn s5a_fix1_r106_a_selection_change_scrolls_the_selected_block_into_view() {
    // DC-T05S5A-FIX1 rule 4 (S5A1-R-106): Up/Down select a block and scroll it into the body's view; the draft stays.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    for i in 1..=80 {
        event(
            &mut app,
            i,
            "public.message",
            json!({"block_id": format!("row-{i}"), "speaker": "assistant", "text": format!("ROW-{i:03}")}),
        );
    }
    let before = kept(&app);
    let _ = draw(&app, 120, 30);
    app.key(key(KeyCode::Tab));
    // A selection scrolls from the layout drawn last (DC-M4T02c), as the loop draws after every key.
    let _ = draw(&app, 120, 30);
    let visible = |app: &App, id: &str| app.frame_body.borrow().hits.iter().any(|(_, b)| b == id);
    for step in 0..6 {
        app.key(key(KeyCode::Down));
        let shown = draw(&app, 120, 30).join("\n");
        let id = selected(&app).expect("selected");
        assert!(
            visible(&app, &id),
            "step {step}: {id} is on screen:\n{shown}"
        );
    }
    for _ in 0..80 {
        app.key(key(KeyCode::Down));
    }
    let _ = draw(&app, 120, 30);
    assert_eq!(selected(&app).as_deref(), Some("row-80"));
    assert!(visible(&app, "row-80"));
    for step in 0..40 {
        app.key(key(KeyCode::Up));
        let _ = draw(&app, 120, 30);
        let id = selected(&app).expect("selected");
        assert!(visible(&app, &id), "up {step}: {id} is on screen");
    }
    assert_eq!(kept(&app), before, "the draft stays");
}

#[test]
fn s5a_fix1_r107_the_status_page_shows_the_cached_exports_usage_and_its_age() {
    // DC-T05S5A-FIX1 rule 5 (S5A1-R-107, S5A1-006): the exports' usage is counted by a job, not by the draw; the
    // Status page shows the value cached and its age.
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    std::fs::write(dir.path().join(".hoh/exports/a.txt"), b"abc").expect("export");
    let mut app = App::open(dir.path()).with_global_root(None);
    app.attach("R", "RUNNING");
    app.apply_action(Action::Status);
    app.settle_exports_usage(EPOCH - 7);
    // Written after the count: the draw does not count again.
    std::fs::write(dir.path().join(".hoh/exports/b.txt"), b"defg").expect("export");
    let shown = draw(&app, 120, 40).join("\n");
    assert!(
        shown.contains("导出 .hoh/exports 1 个文件 3 字节"),
        "the cached count:\n{shown}"
    );
    assert!(shown.contains("7 秒前"), "its age:\n{shown}");
}

#[test]
fn s5a_fix1_r108_a_plan_gives_one_task_row_per_task_continuous_with_its_task_events() {
    // DC-T05S5A-FIX1 rule 6 (S5A1-R-108): plan.imported gives one entity:task:<id> row per task of its payload, the
    // body read through the tasks route, the same block as the later task.* events of that id.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    event(
        &mut app,
        1,
        "plan.imported",
        json!({"run_id": "R", "tasks": [
            {"task_id": "T1", "title": "甲任务", "state": "READY", "layer": 0, "created_seq": 1, "paths": []},
            {"task_id": "T2", "title": "乙任务", "state": "READY", "layer": 1, "created_seq": 1, "paths": []}]}),
    );
    assert_eq!(app.block_view_ids(), ["entity:task:T1", "entity:task:T2"]);
    event(
        &mut app,
        2,
        "task.moved",
        json!({"task_id": "T1", "from": "READY", "to": "RUNNING"}),
    );
    assert_eq!(
        app.block_view_ids(),
        ["entity:task:T1", "entity:task:T2"],
        "the task event is the same block"
    );
    app.blocks.select("entity:task:T2");
    app.blocks.open();
    let jobs = app.take_block_jobs();
    assert_eq!(ids(&jobs), ["entity:task:T2"]);
    assert!(
        matches!(&jobs[0], Job::Resolve { need: Need::Task { run_id, task_id }, .. }
            if run_id == "R" && task_id == "T2"),
        "the body through the tasks route: {jobs:?}"
    );
}

#[test]
fn s5a_fix1_r101_a_mixed_body_above_4_mib_is_copied_piece_by_piece() {
    // DC-T05S5A-FIX1 rule 7 (S5A1-R-101): a body of inline text and a segment, above 4 MiB together, is copied without
    // the display cache: one export of its pieces in offset order.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "mixed", "speaker": "assistant", "first_offset": 0, "text": "prefix\n"}),
    );
    event(
        &mut app,
        2,
        "public.message",
        json!({"block_id": "mixed", "speaker": "assistant", "first_offset": 7,
            "refs": [{"artifact_id": "big", "sha256": "a".repeat(64), "bytes": 5 * 1024 * 1024, "mime": "text/plain", "text_kind": "text"}]}),
    );
    select_by_keys(&mut app, "mixed");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('y')));
    app.poll_blocks();
    let jobs = app.take_block_jobs();
    assert_eq!(ids(&jobs), ["mixed"], "one copy: {jobs:?}");
    // DC-T05S5A-MEM MEM-4: the inline piece by reference (seq 1, its 7 bytes at 0) before the segment at 7, and no
    // body byte in the job; the export oracle of the content is s5a_fix2_mem4_copy_exports_every_part_at_run_time.
    let Job::Copy { source, .. } = &jobs[0] else {
        panic!("a copy: {jobs:?}");
    };
    assert!(
        matches!(&source.pieces[..], [Piece::Inline(inline), Piece::Segment(segment)]
            if inline.offset == 0 && inline.len == 7
                && matches!(inline.source, super::super::blocks::Source::Part { seq: 1, .. })
                && segment.first_offset == 7 && segment.artifact_id == "big"),
        "in offset order: {jobs:?}"
    );
    assert_eq!(jobs[0].body_bytes(), 0, "no body byte in the job");
}

#[test]
fn s5a_fix1_r101_a_copy_the_block_state_refuses_is_shown_never_silent() {
    // DC-T05S5A-FIX1 rule 7 (S5A1-R-101, S5A1-008): a copy the block state does not ask for (here the selected block is
    // hidden by a block filter) is refused where the block is drawn, never a silent no-op.
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "hidden", "speaker": "assistant", "text": "body\n"}),
    );
    select_by_keys(&mut app, "hidden");
    app.blocks.set_filter(crate::block_action::BlockFilter {
        kinds: Some(Vec::new()),
        run_id: None,
        text_contains: None,
    });
    let before = kept(&app);
    app.key(key(KeyCode::Char('y')));
    app.poll_blocks();
    assert!(app.take_block_jobs().is_empty(), "nothing to copy");
    let shown = draw(&app, 120, 30);
    assert!(
        shown.iter().any(|row| row.contains("复制被拒绝")),
        "the refusal is shown: {shown:#?}"
    );
    assert_eq!(kept(&app), before, "the draft stays");
}
