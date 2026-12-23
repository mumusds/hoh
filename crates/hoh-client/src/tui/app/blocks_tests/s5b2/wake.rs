//! AC-012-01 / TEST-012-01. The real wait and the queued reader, with a quiet terminal and a fake host.
use super::*;
use crate::tui::{self, block_queue::BlockQueue};

#[test]
fn s5b3_queued_next_match_needs_no_idle_ticks() {
    // A one-byte query needs no boundary reads. From x1 there are N-1 host searches
    // and one Range for x2's window. Give every permit before asking for anything.
    const N: usize = 8;
    let store = Arc::new(Store::gated());
    store.give(2 * N);
    assert!(!store.immediate());
    let queue = BlockQueue::waking().expect("queue wake");
    let mut blocks = Blocks::new(store.clone());
    blocks.set_queue(queue.clone());
    let body = format!("X{}X", "a".repeat(N * MIB - 2));
    let last = body.len() as u64 - 1;
    add(&mut blocks, &store, &segmented(&store, 1, "tool", &body));
    blocks.select("tool");
    blocks.open();
    let (terminal, _peer) = std::os::unix::net::UnixStream::pair().expect("quiet terminal");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut decoder = tui::input::Decoder::default();
    let mut step = |blocks: &mut Blocks| {
        // Let the worker finish (including the send) before probing poll with a
        // virtual timeout. No scheduler race or elapsed time serves as evidence.
        while queue.workers() != 0 {
            assert!(Instant::now() < deadline, "worker did not finish");
            std::thread::yield_now();
        }
        let woke = tui::paint_then_wait(
            &mut decoder,
            || Ok(()),
            |duration| {
                assert_eq!(duration, tui::TICK);
                tui::wait(&terminal, Duration::ZERO, Some(&queue))
            },
        )
        .expect("poll");
        bounded(blocks, "before answer");
        assert!(blocks.poll(), "a queued answer advances the walk");
        bounded(blocks, "after answer");
        usize::from(matches!(woke, tui::Wait::Idle))
    };
    step(&mut blocks);
    blocks.search_for("X");
    step(&mut blocks);
    assert_eq!(blocks.match_offset(), Some(0));
    blocks.next_match(true);
    let ticks: usize = (0..N).map(|_| step(&mut blocks)).sum();
    assert_eq!(blocks.match_offset(), Some(last));
    let (base, text) = window_of(&blocks, "tool", &body);
    assert_eq!(base + text.len() as u64, last + 1);
    assert!(text.ends_with('X'));
    assert_eq!(ticks, 0, "{N} parts, {ticks} idle ticks to x2");
    assert!(
        matches!(
            tui::wait(&terminal, Duration::ZERO, Some(&queue)),
            Ok(tui::Wait::Idle)
        ),
        "a consumed wake cannot cause a spin"
    );
}

#[test]
fn s5b3_open_tool_at_bottom_shows_the_first_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let store = Arc::new(Store::gated());
    app.set_block_fetch(store.clone());
    let before = kept(&app);
    let body = format!("tool head\nsecond row\n{}", "line\n".repeat(MIB));
    for seq in 1..=80 {
        if seq == 40 {
            app.event(&segmented(&store, seq, "tool", &body));
        } else {
            event(
                &mut app,
                seq,
                "public.message",
                json!({"block_id":format!("other-{seq}"),
                "speaker":"assistant", "text":"next", "complete":true}),
            );
        }
    }
    app.key(key(KeyCode::Tab));
    draw(&app, 240, 32);
    // The label has just one row below it, as in the AB capture at rows 114/115.
    let (doc, last) = {
        let frame = app.frame_body.borrow();
        (
            frame.doc_len,
            frame.reveal.owners.bounds("tool").expect("tool").1,
        )
    };
    app.body_scroll = doc - last - 2;
    app.scroll_doc = doc;
    let shown = draw(&app, 240, 32);
    let row = shown
        .iter()
        .position(|r| r.contains("#40 public.tool_completed"))
        .expect("label");
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: row.try_into().expect("row"),
        modifiers: KeyModifiers::NONE,
    };
    let now = Instant::now();
    for ms in [0, 500, 510] {
        app.dispatch(Input::Mouse(mouse, now + Duration::from_millis(ms)));
    }
    assert_eq!(selected(&app).as_deref(), Some("tool"));
    assert!(app.blocks.is_expanded("tool"));
    draw(&app, 240, 32);
    store.give(1);
    poll_until(&mut app, "tool window", |a| {
        a.blocks.window("tool").is_some()
    });
    let rows = draw(&app, 240, 32);
    let shown = rows.join("\n");
    assert!(shown.contains("展开 tool tool"));
    assert!(
        shown.contains("窗口 字节 0..262144")
            && rows
                .windows(2)
                .any(|pair| pair[0].trim() == "tool head" && pair[1].trim() == "second row"),
        "loaded Tool opened at the bottom has no visible first window"
    );
    // A repaint keeps the window and the requested fold recovers the exact parent page.
    assert_eq!(draw(&app, 240, 32), rows);
    app.key(key(KeyCode::Char(' ')));
    assert!(!app.blocks.is_expanded("tool"));
    let folded = draw(&app, 240, 32);
    assert!(folded[row].contains("#40 public.tool_completed"));
    app.key(key(KeyCode::Enter));
    let reopened = draw(&app, 240, 32).join("\n");
    assert!(reopened.contains("tool head") && reopened.contains("second row"));
    // A wheel outside the selection must move one page from what was painted,
    // even when the parent page is still pinned for a possible fold.
    let (from_end, page) = {
        let frame = app.frame_body.borrow();
        (frame.reveal.from_end, frame.page)
    };
    assert_ne!(
        app.hit(4, 5),
        super::super::super::click::Target::Block("tool".into())
    );
    app.mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        row: 5,
        ..mouse
    });
    draw(&app, 240, 32);
    assert_eq!(
        app.frame_body.borrow().reveal.from_end,
        from_end.saturating_sub(page),
        "wheel from the visible page"
    );
    // The return from the tail can land on that same heading with no
    // document growth. The already loaded first window must be visible then too.
    let (doc, first) = {
        let frame = app.frame_body.borrow();
        (
            frame.doc_len,
            frame.reveal.owners.bounds("tool").expect("tool").0,
        )
    };
    app.scroll_doc = doc;
    app.body_scroll = doc - first - 2 - page;
    let below = draw(&app, 240, 32);
    assert!(!below.join("\n").contains("展开 tool tool"));
    app.scroll_body(true);
    let returned = draw(&app, 240, 32).join("\n");
    assert!(returned.contains("展开 tool tool"));
    assert!(
        returned.contains("tool head") && returned.contains("second row"),
        "return clipped at the heading"
    );
    assert_eq!(kept(&app), before);
    assert!(app.take_requests().is_empty());
    bounded(&app.blocks, "open");
}

#[test]
fn s5b3_block_wakes_coalesce_without_consuming_keyboard_input() {
    use std::io::{Read as _, Write as _};
    let (mut terminal, mut peer) = std::os::unix::net::UnixStream::pair().expect("terminal");
    let queue = BlockQueue::waking().expect("queue wake");
    let (tx, rx) = std::sync::mpsc::channel();
    for id in 0..2 {
        let answer = tx.clone();
        queue.submit(0, Box::new(move || answer.send(id).expect("answer")));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while queue.workers() != 0 {
        assert!(Instant::now() < deadline, "workers did not finish");
        std::thread::yield_now();
    }
    peer.write_all(b"n").expect("key");
    let poll = |term: &_| tui::wait(term, Duration::ZERO, Some(&queue)).expect("poll");
    assert!(matches!(poll(&terminal), tui::Wait::Input));
    let mut key = [0];
    terminal.read_exact(&mut key).expect("key still pending");
    assert_eq!(&key, b"n");
    assert!(matches!(poll(&terminal), tui::Wait::Blocks));
    assert!(matches!(poll(&terminal), tui::Wait::Idle));
    let mut replies: Vec<_> = rx.try_iter().collect();
    replies.sort_unstable();
    assert_eq!(replies, [0, 1]);
}

/// The loop's wait when it left events queued: no idle time passes, and it is no idle timeout either, so a lone Esc keeps
/// its time. A key still comes first, and once the time is over the wait ends as any other.
#[test]
fn s5b3_a_loop_behind_with_its_events_does_not_sit_out_the_idle_wait() {
    use std::io::Write as _;
    let (terminal, mut peer) = std::os::unix::net::UnixStream::pair().expect("terminal");
    let queue = BlockQueue::waking().expect("queue wake");
    let long = Duration::from_secs(20);
    let look = |left, behind| {
        let begin = Instant::now();
        let woke = tui::wait_behind(&terminal, left, Some(&queue), behind).expect("poll");
        assert!(begin.elapsed() < long / 2, "the idle wait was sat out");
        woke
    };
    assert!(matches!(look(long, true), tui::Wait::Events));
    assert!(matches!(look(Duration::ZERO, true), tui::Wait::Idle));
    assert!(matches!(
        look(Duration::from_millis(1), false),
        tui::Wait::Idle
    ));
    peer.write_all(b"n").expect("key");
    assert!(matches!(look(long, true), tui::Wait::Input));
}
