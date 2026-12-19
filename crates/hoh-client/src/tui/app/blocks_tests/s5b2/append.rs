//! AC-012-01 / TEST-012-01. The Tool copy window across the Dialogue cut, without a host or clock.
use super::*;

const WIDTH: u16 = 240;
const HEIGHT: u16 = 48;

fn opened(dir: &std::path::Path, past_label: usize) -> (App, Vec<String>) {
    let (mut app, _) = workspace(dir);
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    for i in 0..50 {
        app.note_row(format!("earlier {i}"));
    }
    let body = format!("X first\nsecond\n{}", "text\n".repeat(MIB));
    app.event(&segmented(&store, 1, "tool", &body));
    app.bump_anchor();
    app.key(key(KeyCode::Tab));
    app.blocks.select("tool");
    app.blocks.open();
    app.poll_blocks();
    app.blocks.search_for("X");
    app.poll_blocks();
    assert_eq!(app.blocks.match_offset(), Some(0));
    app.blocks.copy();
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1);
    app.block_job_done(jobs[0].copied(vec![
        "copied to file tool.txt".into(),
        "sha256 digest".into(),
        format!("bytes {}", body.len()),
    ]));
    let expansion = app.blocks.rows("tool", ROOM);
    assert!(expansion[0].contains("展开 tool tool"));
    assert!(expansion[1].contains("窗口 字节"));
    assert!(expansion[2].contains("X first"));
    assert!(expansion[expansion.len() - 4].contains("搜索 X"));
    assert!(expansion.last().unwrap().contains("bytes "));
    // One Prefix (the parent anchor), one event label, then the expansion. Each
    // following notice takes one row. No frame has been installed yet.
    assert!(app.anchor_line().is_some());
    let room = app.plan_frame(Rect::new(0, 0, WIDTH, HEIGHT)).reveal.room;
    for i in 0..room - 2 - expansion.len() + past_label {
        app.note_row(format!("later {i}"));
    }
    (app, expansion)
}

#[test]
fn s5b3_scrolled_append_keeps_the_tool_window_on_the_same_rows() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, expansion) = opened(dir.path(), 0);
    app.body_scroll = 5;
    app.scroll_doc = app.plan_frame(Rect::new(0, 0, WIDTH, HEIGHT)).doc_len;
    let initial = draw(&app, WIDTH, HEIGHT);
    let title = initial
        .iter()
        .position(|r| r.contains("展开 tool tool"))
        .unwrap();
    let rows = title..title + expansion.len();
    assert!(initial[title - 2].contains(&app.anchor_line().unwrap()));
    assert!(initial[title - 1].contains("#1 public.tool_completed"));
    for (line, expected) in initial[rows.clone()].iter().zip(&expansion) {
        assert_eq!(line.trim_end(), expected.trim_end());
    }
    let mut moved = Vec::new();
    for n in 1..=expansion.len() + 2 {
        app.note_row(format!("append {n}"));
        let screen = draw(&app, WIDTH, HEIGHT);
        let anchor = app.anchor_line().unwrap();
        assert!(
            !screen[rows.clone()]
                .iter()
                .any(|line| line.contains(&anchor)),
            "append {n}: Prefix inside the expanded Tool window"
        );
        assert_eq!(screen[rows.clone()], initial[rows.clone()], "append {n}");
        if screen[title - 2] != initial[title - 2] {
            moved.push(n);
        }
        bounded(&app.blocks, "append");
    }
    assert!(moved.is_empty(), "parent moved on appends {moved:?}");
}

#[test]
fn s5b3_follow_bands_never_split_an_open_tool() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, expansion) = opened(dir.path(), 2);
    // Keep the Tool expanded but leave list focus. The document follows new rows.
    app.leave_body_focus();
    assert!(!app.stack.contains(&Layer::Body));
    let screen = draw(&app, WIDTH, HEIGHT);
    let frame = app.frame_body.borrow();
    assert_eq!(frame.reveal.from_end, 0);
    assert!(
        screen
            .iter()
            .any(|line| line.contains(&app.anchor_line().unwrap()))
    );
    // Inspect the whole document through the hit map. Its top edge can
    // legitimately clip an expansion, but no band may cut through one.
    let positions: Vec<_> = frame
        .reveal
        .owners
        .iter()
        .enumerate()
        .filter_map(|(i, id)| (id.as_deref() == Some("tool")).then_some(i))
        .collect();
    assert_eq!(positions.len(), 1 + expansion.len());
    assert!(
        positions.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "follow split the Tool at the Prefix: {positions:?}"
    );
    drop(frame);
    app.note_row("new tail".into());
    let next = draw(&app, WIDTH, HEIGHT);
    assert_eq!(app.frame_body.borrow().reveal.from_end, 0);
    assert!(next.iter().any(|r| r.contains("new tail")));
}

#[test]
fn s5b3_list_selection_at_the_tail_pins_the_page_until_scrolled() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = opened(dir.path(), 0);
    app.blocks.fold();
    let initial = draw(&app, WIDTH, HEIGHT);
    assert_eq!(app.body_scroll, 0);
    assert_eq!(selected(&app).as_deref(), Some("tool"));
    assert!(
        initial
            .iter()
            .any(|r| r.contains("#1 public.tool_completed"))
    );
    for n in 1..=3 {
        app.note_row(format!("append {n}"));
        let screen = draw(&app, WIDTH, HEIGHT);
        assert_eq!(app.frame_body.borrow().reveal.from_end, n, "append {n}");
        assert_eq!(screen, initial, "selection at append {n}");
    }
    app.scroll_body(false);
    let tail = draw(&app, WIDTH, HEIGHT);
    assert!(tail.iter().any(|row| row.contains("append 3")));
    assert!(
        tail.iter()
            .any(|row| row.contains(&app.anchor_line().unwrap()))
    );
    app.leave_body_focus();
    app.note_row("following".into());
    assert!(
        draw(&app, WIDTH, HEIGHT)
            .iter()
            .any(|row| row.contains("following"))
    );
}

#[test]
fn s5b3_append_does_not_reveal_an_already_clipped_tool() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = opened(dir.path(), 0);
    let page = app.plan_frame(Rect::new(0, 0, WIDTH, HEIGHT));
    let first = page.reveal.owners.bounds("tool").expect("Tool label").0;
    app.scroll_doc = page.doc_len;
    app.body_scroll = page.doc_len - first - 2;
    let clipped = draw(&app, WIDTH, HEIGHT);
    assert!(clipped.iter().any(|r| r.contains("展开 tool tool")));
    assert!(!clipped.iter().any(|r| r.contains("窗口 字节")));
    app.note_row("newer".into());
    let after = draw(&app, WIDTH, HEIGHT);
    assert!(
        !after.iter().any(|r| r.contains("窗口 字节")),
        "append revealed an unchanged expansion"
    );
    assert_eq!(after, clipped);
}

#[test]
fn s5b3_append_stays_after_a_pageable_summarized_exchange() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = workspace(dir.path());
    app.note_row("first notice".into());
    app.open_exchange(&"long exchange ".repeat(1_000));
    let page = app.plan_frame(Rect::new(0, 0, WIDTH, HEIGHT));
    assert!(page.scroll_max > 0);
    app.body_scroll = page.scroll_max;
    app.scroll_doc = page.doc_len;
    let first = draw(&app, WIDTH, HEIGHT);
    assert!(first.iter().any(|s| s.contains("first notice")));
    app.note_row("newer".into());
    let after = draw(&app, WIDTH, HEIGHT);
    assert!(
        !after.iter().any(|s| s.contains("newer")),
        "append preceded the exchange"
    );
    assert_eq!(after, first);
}

#[test]
fn s5b3_selected_tail_growth_keeps_the_copy_receipt_visible() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    for i in 0..30 {
        app.note_row(format!("earlier {i}"));
    }
    let body = "text\n".repeat(40);
    app.event(&segmented(&store, 1, "tool", &body));
    app.key(key(KeyCode::Tab));
    app.blocks.select("tool");
    let paint = |app: &App| draw(app, WIDTH, 12);
    let folded = paint(&app);
    assert!(
        folded
            .iter()
            .any(|s| s.contains("#1 public.tool_completed"))
    );
    assert_eq!(app.frame_body.borrow().reveal.from_end, 0);

    // Install each intermediate frame. The block grows past the bottom of
    // the old page, but no new transcript row has arrived.
    app.blocks.open();
    paint(&app);
    app.poll_blocks();
    paint(&app);
    app.blocks.copy();
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1);
    let receipt = [
        "copied to file tool.txt".to_owned(),
        "sha256 digest".to_owned(),
        format!("bytes {}", body.len()),
    ];
    app.block_job_done(jobs[0].copied(receipt.to_vec()));
    let screen = paint(&app);
    assert_eq!(selected(&app).as_deref(), Some("tool"));
    assert!(
        screen.windows(receipt.len()).any(|rows| rows
            .iter()
            .zip(&receipt)
            .all(|(row, expected)| row.trim() == expected)),
        "selected tail lost its copy receipt at offset {}",
        app.frame_body.borrow().reveal.from_end
    );
    assert_eq!(app.frame_body.borrow().reveal.from_end, 0);
    assert_eq!(paint(&app), screen);
}

#[test]
fn s5b3_selected_tail_reveals_a_copy_receipt_after_an_append() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    for i in 0..30 {
        app.note_row(format!("earlier {i}"));
    }
    app.event(&segmented(&store, 1, "tool", &"text\n".repeat(40)));
    select_by_keys(&mut app, "tool");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let paint = |app: &App| draw(app, WIDTH, 12);
    let opened = paint(&app);
    assert_eq!(app.frame_body.borrow().reveal.from_end, 0);
    app.note_row("new tail".into());
    assert_eq!(paint(&app), opened);
    assert_eq!(app.frame_body.borrow().reveal.from_end, 1);

    app.blocks.copy();
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1);
    let receipt = ["copied to file tool.txt", "sha256 digest", "bytes 200"];
    app.block_job_done(jobs[0].copied(receipt.map(String::from).to_vec()));
    let screen = paint(&app);
    let offset = {
        let frame = app.frame_body.borrow();
        let (first, last) = frame.reveal.owners.bounds("tool").expect("open Tool");
        assert!(
            last - first >= frame.reveal.room,
            "Tool exceeds the viewport"
        );
        frame.reveal.from_end
    };
    assert!(
        screen.windows(receipt.len()).any(|rows| rows
            .iter()
            .zip(receipt)
            .all(|(row, expected)| row.trim() == expected)),
        "copy receipt hidden after one append (from_end={offset})"
    );
    assert_eq!(offset, 1, "only the new tail row should be offscreen");
    assert_eq!(paint(&app), screen);
}

#[test]
fn s5b3_copy_and_wrap_in_same_frame_keep_the_receipt_visible() {
    let dir = tempfile::tempdir().expect("workspace");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::default());
    app.blocks.set_fetch(store.clone());
    for i in 0..30 {
        app.note_row(format!("earlier {i}"));
    }
    app.event(&segmented(&store, 1, "tool", &"text\n".repeat(40)));
    select_by_keys(&mut app, "tool");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    let paint = |app: &App| draw(app, WIDTH, 12);
    let opened = paint(&app);
    assert_eq!(app.frame_body.borrow().reveal.from_end, 0);
    app.note_row("new tail".into());
    assert_eq!(paint(&app), opened);
    assert_eq!(app.frame_body.borrow().reveal.from_end, 1);

    app.blocks.copy();
    let jobs = app.blocks.take_jobs();
    assert_eq!(jobs.len(), 1);
    let receipt = ["copied to file tool.txt", "sha256 digest", "bytes 200"];
    app.block_job_done(jobs[0].copied(receipt.map(String::from).to_vec()));
    app.note_row("x".repeat(300));
    let screen = paint(&app);
    let offset = {
        let frame = app.frame_body.borrow();
        let (first, last) = frame.reveal.owners.bounds("tool").expect("open Tool");
        assert!(
            last - first >= frame.reveal.room,
            "Tool exceeds the viewport"
        );
        frame.reveal.from_end
    };
    assert!(
        screen.windows(receipt.len()).any(|rows| rows
            .iter()
            .zip(receipt)
            .all(|(row, expected)| row.trim() == expected)),
        "copy receipt hidden after one append (from_end={offset})"
    );
    assert_eq!(offset, 3, "only the new tail rows should be offscreen");
    assert_eq!(paint(&app), screen);
}
