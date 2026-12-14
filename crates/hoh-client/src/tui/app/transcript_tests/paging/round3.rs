//! DC-T10-CLIENT-R3 probes on the real scroll, query and install paths.
use super::*;

fn seek(a: &mut App, older: bool) -> transcript::HistoryRead {
    a.transcript.demand = Some(older);
    a.history_query().expect("history request")
}

pub(super) fn visit(
    a: &mut App,
    height: usize,
    n: i64,
    older: bool,
    expected: std::ops::RangeInclusive<i64>,
) {
    let mut missing: BTreeSet<_> = expected.collect();
    for _ in 0..=2 * n {
        for seq in paint(a, height) {
            missing.remove(&seq);
        }
        if missing.is_empty() {
            return;
        }
        a.key(key(if older {
            KeyCode::PageUp
        } else {
            KeyCode::PageDown
        }));
        paint(a, height);
        if let Some(q) = a.history_query() {
            reply_e(a, &q, n);
        }
    }
    panic!("I3 older={older} missed {missing:?}");
}

#[test]
fn t10tx_p6a_prefetch_cannot_split_contiguous_history() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 19, &(6..=15).collect::<Vec<_>>());
    position(&mut a, 2, &[10, 11]);
    let q = seek(&mut a, false);
    assert_eq!(q.boundary, 15);
    assert_eq!(reply_e(&mut a, &q, 19), [16, 17, 18, 19]);
    assert_eq!(resident(&a), (6..=15).collect::<Vec<_>>());
    assert!(!a.transcript.has_gap());
    assert_eq!(paint(&a, 2), [10, 11]);
    visit(&mut a, 2, 19, false, 12..=19);
    Ok(())
}

#[test]
fn t10tx_p6b_gap_page_keeps_boundary_and_drops_suffix() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 22, &[6, 7, 8, 9, 10, 11, 12, 20, 21, 22]);
    position(&mut a, 2, &[10, 11]);
    let q = seek(&mut a, false);
    assert_eq!((q.boundary, q.limit), (12, 7));
    reply_e(&mut a, &q, 22);
    assert_eq!(resident(&a), (9..=18).collect::<Vec<_>>());
    assert!(!a.transcript.has_gap());
    assert_eq!(paint(&a, 2), [10, 11]);
    visit(&mut a, 2, 22, false, 12..=22);
    Ok(())
}

#[test]
fn t10tx_p6c_body_pressure_also_obeys_distance() -> R {
    let (_dir, mut a) = app()?;
    let waiting = |s: i64| {
        json!({"seq":s,"run_id":"R","project_id":"P","kind":"run.waiting",
        "payload":{"summary":format!("item-{s} {}", "x".repeat(100 * 1024))}})
    };
    let mut w = window(140, (101..=140).map(waiting).collect());
    w.older = true;
    a.install_window(w);
    let pane = a.pane_lines(true, 100, 24);
    a.scroll_doc = pane.doc_len;
    a.body_scroll = pane.scroll_max - 8;
    let q = seek(&mut a, true);
    assert_eq!(q.boundary, 101);
    let items: Vec<_> = (85..=100).rev().map(waiting).collect();
    a.install_history(
        json!({"items":items,"watermark":140,"next_cursor":"more"}),
        &q,
    );
    assert_eq!(resident(&a), (101..=140).collect::<Vec<_>>());
    assert!(a.transcript.older);
    assert!(a.transcript_high_water().1 <= 4 * 1024 * 1024);
    Ok(())
}

// T10C-R-550: mirror the live geometry for a final older page. All eight
// residents outside the window are legal victims, but even together they
// cannot fit the 1.2 MB arrival beside the protected 3.6 MB row.
fn failed_plan(older_page: bool) -> R {
    let (_dir, mut a) = app()?;
    let waiting = |seq: i64, bytes| {
        json!({"seq":seq,"run_id":"R","project_id":"P","kind":"run.waiting",
            "payload":{"summary":format!("s{seq}-{}", "x".repeat(bytes))}})
    };
    let (ids, protected, incoming) = if older_page {
        (2_i64..=10, 2, 1)
    } else {
        (1..=9, 9, 10)
    };
    let events = ids
        .clone()
        .map(|seq| {
            let bytes = match seq.abs_diff(protected) {
                0 => 3_600_000,
                8 => 400_000,
                _ => 32,
            };
            waiting(seq, bytes)
        })
        .collect();
    let mut w = window(*ids.end(), events);
    w.older = true;
    a.install_window(w);
    a.note("tail-notice".into());
    let pane = a.pane_lines(true, 80, 1);
    a.scroll_doc = pane.doc_len;
    a.body_scroll = if older_page { pane.scroll_max } else { 1 };
    assert_eq!(a.reading_bounds(), Some((protected, protected)));
    let before = resident(&a);
    assert_eq!(before, ids.collect::<Vec<_>>());
    let high = a.transcript_high_water();
    assert!(high.1 >= 4_000_000);
    let reserved = a.transcript.reserved_text;
    a.transcript.evictions.clear();

    let event = waiting(incoming, 1_200_000);
    if older_page {
        let q = seek(&mut a, true);
        assert_eq!(q.boundary, protected);
        a.install_history(
            json!({"items":[event],"watermark":q.h,"next_cursor":null}),
            &q,
        );
    } else {
        a.event(&event);
    }

    assert!(!resident(&a).contains(&incoming));
    assert!(
        a.transcript.evictions.is_empty(),
        "refused {incoming} applied evictions: {:?}",
        a.transcript.evictions
    );
    assert_eq!(resident(&a), before);
    assert_eq!(a.transcript.reserved_text, reserved);
    assert_eq!(a.transcript_high_water(), high);
    assert!(a.transcript.older);
    // The newer edge is implicit in the committed tail beyond the last resident.
    assert_eq!(seek(&mut a, older_page).boundary, protected);
    Ok(())
}

#[test]
fn t10tx_failed_live_plan_preserves_residents_and_edges() -> R {
    failed_plan(false)
}

#[test]
fn t10tx_failed_page_plan_preserves_residents_and_edges() -> R {
    failed_plan(true)
}

#[test]
fn t10tx_i4_equal_distance_evicts_opposite_before_beyond() -> R {
    // T10C-R-500: the gap contains just the arrival. Both potential
    // victims have d=1, as does the arrival, in either direction.
    for (older, keep, anchor, arrival, opposite, after) in [
        (true, [1, 3, 4], 3, 2, 4, [1, 2, 3]),
        (false, [1, 2, 4], 2, 3, 1, [2, 3, 4]),
    ] {
        let (_dir, mut a) = app()?;
        islands(&mut a, 4, &keep);
        position(&mut a, 1, &[anchor]);
        let q = seek(&mut a, older);
        assert_eq!((q.boundary, q.limit), (anchor, 1));
        a.transcript.evictions.clear();
        assert_eq!(reply_e(&mut a, &q, 4), [arrival]);
        assert_eq!(a.transcript.evictions, [(arrival, opposite)]);
        assert_eq!(resident(&a), after);
        assert_eq!(paint(&a, 1), [anchor]);
    }
    Ok(())
}

#[test]
fn t10tx_p7a_moved_window_admits_only_the_near_prefix() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 30, &(11..=20).collect::<Vec<_>>());
    position(&mut a, 2, &[11, 12]);
    let q = seek(&mut a, true);
    assert_eq!((q.boundary, q.limit), (11, 8));
    position(&mut a, 2, &[14, 15]);
    reply_e(&mut a, &q, 30);
    // 10 and 9 at d4 displace 20 and 19 at d5 and d4. Stop before 18.
    assert_eq!(resident(&a), (9..=18).collect::<Vec<_>>());
    assert_eq!(paint(&a, 2), [14, 15]);
    assert!(a.transcript.older);
    position(&mut a, 2, &[9, 10]);
    let retry = seek(&mut a, true);
    assert_eq!(retry.boundary, 9);
    // Grow the window while the retry is in flight. Even the entry at
    // the far window boundary is now protected.
    let full = paint(&a, 24);
    assert_eq!(full, (9..=18).collect::<Vec<_>>());
    reply_e(&mut a, &retry, 30);
    assert_eq!(resident(&a), full);
    assert!(a.transcript.older);
    Ok(())
}

#[test]
fn t10tx_p7b_late_gap_page_uses_the_current_side() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 30, &[1, 2, 3, 4, 5, 20, 21, 22, 23, 24]);
    position(&mut a, 2, &[20, 21]);
    let q = seek(&mut a, true);
    assert_eq!((q.boundary, q.limit), (20, 8));
    position(&mut a, 2, &[1, 2]);
    reply_e(&mut a, &q, 30);
    // The page crossed the window. 12 is now nearer than 19 in document
    // order. All eight have d4, only 20..=24 are beyond them.
    assert_eq!(resident(&a), [1, 2, 3, 4, 5, 12, 13, 14, 15, 16]);
    assert_eq!(paint(&a, 2), [1, 2]);
    assert_eq!(seek(&mut a, false).boundary, 5);
    visit(&mut a, 2, 30, false, 3..=30);
    Ok(())
}

#[test]
fn t10tx_p8_resize_onto_gap_fetches_both_directions() -> R {
    for older in [true, false] {
        let (_dir, mut a) = app()?;
        islands(&mut a, 60, &[1, 2, 3, 4, 5, 6, 55, 56, 57, 58, 59, 60]);
        let pane = a.pane_lines(true, 100, 7);
        a.scroll_doc = pane.doc_len;
        a.body_scroll = pane.scroll_max;
        assert_eq!(paint(&a, 7), [1, 2, 3, 4, 5, 6]);
        assert!(paint(&a, 1).is_empty());
        assert!(
            a.pane_lines(true, 100, 1).lines[0]
                .to_string()
                .contains("未载入")
        );
        a.key(key(if older {
            KeyCode::PageUp
        } else {
            KeyCode::PageDown
        }));
        assert!(paint(&a, 1).is_empty(), "scrolled past the gap");
        let q = a.history_query().expect("at gap");
        assert_eq!(q.boundary, if older { 55 } else { 6 });
        reply_e(&mut a, &q, 60);
        visit(&mut a, 1, 60, older, if older { 1..=54 } else { 7..=60 });
    }
    Ok(())
}

#[test]
fn t10tx_p9_page_down_leaves_expanded_header_after_gap() -> R {
    let (_dir, mut a) = app()?;
    let body = (1..=30)
        .map(|i| format!("line-{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let events = (1..=55)
        .map(|i| if i == 50 { message(i, &body) } else { row(i) })
        .collect();
    a.install_window(window(55, events));
    for s in 11..=49 {
        a.evict_transcript_seq(s);
    }
    a.set_transcript_capacity(16);
    a.blocks.select("b50");
    a.blocks.open();
    assert!(a.blocks.is_expanded("b50"));
    let pane = a.pane_lines(true, 100, 6);
    a.scroll_doc = pane.doc_len;
    a.body_scroll = (0..=pane.scroll_max)
        .find(|&s| {
            a.body_scroll = s;
            a.pane_lines(true, 100, 6).lines[0]
                .to_string()
                .contains("#50 ")
        })
        .expect("expanded header");
    let start = a.body_scroll;
    paint(&a, 6);
    a.key(key(KeyCode::PageDown));
    assert!(a.body_scroll < start, "PageDown stuck at {start}");
    visit(&mut a, 6, 55, false, 51..=55);
    Ok(())
}
