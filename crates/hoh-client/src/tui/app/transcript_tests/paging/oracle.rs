//! The fake E server has consecutive seqs. Build the expected resident set
//! by ranking *every* candidate independently of Transcript's endpoint code.
use super::*;
use crate::focus::Edges;
use hoh_core::persistence::TimelinePage;

// A block's expansion can include status lines with no item marker.
// Use the independent hit-map bounds for those rows and the neighbouring
// blocks, not the event iterator under test.
pub(super) fn paint_model(a: &App, height: usize) -> Vec<i64> {
    let mut ids = paint(a, height);
    let frame = a.frame_body.borrow();
    let end = frame.doc_len - frame.reveal.from_end;
    let start = end.saturating_sub(frame.reveal.room);
    let mut seen = BTreeSet::new();
    for (i, _) in frame.reveal.owners.events() {
        assert!(seen.insert(i), "H5 duplicate message index {i}");
    }
    for s in resident(a) {
        let id = format!("b{s}");
        if a.blocks.is_expanded(&id)
            && let Some((first, last)) = frame.reveal.owners.bounds(&id)
            && first < end
            && start <= last
        {
            ids.push(s);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(super) fn protected(a: &App, visible: &[i64]) -> Vec<i64> {
    if !visible.is_empty() {
        return visible.to_vec();
    }
    let frame = a.frame_body.borrow();
    let end = frame.doc_len - frame.reveal.from_end;
    let start = end.saturating_sub(frame.reveal.room);
    let mut before = None;
    let mut after = None;
    for s in resident(a) {
        let (first, last) = frame
            .reveal
            .owners
            .bounds(&format!("b{s}"))
            .expect("message bounds");
        if last < start {
            before = Some(s);
        } else if first >= end {
            after = Some(s);
            break;
        } else {
            panic!("missing visible marker for {s} at {start}..{end}");
        }
    }
    let neighbours: Vec<_> = before.into_iter().chain(after).collect();
    assert!(!neighbours.is_empty(), "missing notice neighbours");
    neighbours
}

/// How many events the window of `cap` has room for beside the selected block, when that is known without its event.
pub(super) fn room(a: &App, cap: usize, events: &BTreeSet<i64>) -> usize {
    let anchor = a.blocks.anchored().and_then(|id| a.blocks.version(&id));
    let alone = anchor.is_some_and(|seq| !events.contains(&(seq as i64)));
    cap - usize::from(alone)
}

pub(super) fn admission(
    a: &App,
    cap: usize,
    old: &[i64],
    window: &[i64],
    mut page: Vec<i64>,
    older: bool,
) {
    let after = resident(a);
    assert!(
        window.iter().all(|s| after.contains(s)),
        "I1 {window:?} + {page:?} -> {after:?}"
    );
    let lo = window[0];
    let hi = *window.last().unwrap();
    // In a gap within the window the requested edge breaks the tie.
    let from_left = page.first().is_some_and(|&s| s < lo || (s <= hi && older));
    page.sort_unstable();
    if from_left {
        page.reverse();
    }
    let mut expected: BTreeSet<_> = old.iter().copied().collect();
    let mut evictions = Vec::new();
    let mut dropped = false;
    for &s in &page {
        if expected.contains(&s) {
            continue;
        }
        // The selected block without its event takes the place of one ([`room`]).
        let mut left = expected.clone();
        let mut plan = Vec::new();
        while left.len() >= room(a, cap, &left) {
            let distance = |x: i64| {
                1 + left
                    .iter()
                    .filter(|&&y| !page.contains(&y) && ((x < y && y < lo) || (hi < y && y < x)))
                    .count()
            };
            let incoming = distance(s);
            let victim = left
                .iter()
                .copied()
                .filter(|v| !window.contains(v) && !page.contains(v))
                .filter(|&v| {
                    let between = (s < v && v < lo) || (hi < v && v < s);
                    distance(v) > incoming || (distance(v) == incoming && !between)
                })
                .max_by_key(|&v| (distance(v), (v > hi) == from_left));
            let Some(v) = victim else {
                dropped = true;
                break;
            };
            plan.push((s, incoming, v, distance(v)));
            left.remove(&v);
        }
        if dropped {
            break;
        }
        evictions.extend(plan);
        expected = left;
        expected.insert(s);
    }
    assert_eq!(
        after,
        expected.into_iter().collect::<Vec<_>>(),
        "I4 old={old:?} window={window:?} page={page:?} (a,d(a),v,d(v))={evictions:?}"
    );
    assert_eq!(
        a.transcript.evictions,
        evictions
            .iter()
            .map(|&(s, _, v, _)| (s, v))
            .collect::<Vec<_>>(),
        "I4 order old={old:?} window={window:?} page={page:?} (a,d(a),v,d(v))={evictions:?}"
    );
    if dropped {
        // A gap between resident islands is itself an edge. At the two
        // outer boundaries the older flag and committed tail are the edges.
        for s in page.iter().filter(|s| !after.contains(s)) {
            if s < &after[0] {
                assert!(a.transcript.older, "lost older edge at {s}");
            } else if s > after.last().unwrap() {
                assert!(a.run.as_ref().unwrap().last >= *s, "lost newer edge at {s}");
            } else {
                assert!(a.transcript.has_gap(), "lost interior edge at {s}");
            }
        }
    }
}

// Sparse Focus continuations share the PageUp/PageDown contract. Generate
// the cursor and H with the model case, then round-trip through an empty
// continuation. Reopening page one must give exactly the initial two edges.
pub(super) fn focus(h: i64, cursor: usize) {
    let page = TimelinePage {
        items: vec![],
        watermark: h,
        next_cursor: Some(format!("c{cursor}")),
    };
    let initial = Edges::from_page(&page, None);
    let up = initial.get(true).expect("continuation");
    let empty = TimelinePage {
        items: vec![],
        watermark: h,
        next_cursor: None,
    };
    let back = Edges::from_page(&empty, Some(&up))
        .get(false)
        .expect("back");
    assert_eq!(Edges::from_page(&page, Some(&back)), initial, "R-302");
}
