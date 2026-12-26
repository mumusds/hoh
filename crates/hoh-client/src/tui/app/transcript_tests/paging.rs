//! DC-T10-CLIENT-R2/R3 H1-H6. Fake E has one Run, seq 1..=n. Observe the
//! rendered lines independently of the client's reading and gap predicates.
use super::*;
use crate::tui::tests::key;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::collections::BTreeSet;

fn row(seq: i64) -> Value {
    message(seq, &format!("item-{seq}"))
}

fn resident(a: &App) -> Vec<i64> {
    a.run
        .as_ref()
        .unwrap()
        .folded
        .seqs
        .keys()
        .copied()
        .collect()
}

fn islands(a: &mut App, n: i64, keep: &[i64]) {
    a.install_window(window(n, (1..=n).map(row).collect()));
    for s in 1..=n {
        if !keep.contains(&s) {
            a.evict_transcript_seq(s);
        }
    }
    a.set_transcript_capacity(keep.len());
    assert_eq!(resident(a), keep);
}

fn paint(a: &App, height: usize) -> Vec<i64> {
    let pane = a.pane_lines(true, 100, height);
    let mut frame = a.frame_body.borrow_mut();
    frame.doc_len = pane.doc_len;
    frame.scroll_max = pane.scroll_max;
    frame.page = pane.page;
    frame.reveal = pane.reveal;
    pane.lines
        .iter()
        .filter_map(|line| line.to_string().split_once("item-")?.1.trim().parse().ok())
        .collect()
}

fn position(a: &mut App, height: usize, ids: &[i64]) {
    let pane = a.pane_lines(true, 100, height);
    a.scroll_doc = pane.doc_len;
    for scroll in 0..=pane.scroll_max {
        a.body_scroll = scroll;
        if paint(a, height) == ids {
            return;
        }
    }
    panic!("missing viewport {ids:?}");
}

fn reply_e(a: &mut App, q: &transcript::HistoryRead, n: i64) -> Vec<i64> {
    let end = n.min(q.h);
    let mut ids: Vec<_> = if q.older {
        (1..q.boundary).rev().filter(|&s| s <= end).collect()
    } else {
        (q.boundary + 1..=end).collect()
    };
    let more = (ids.len() > q.limit).then_some("more");
    ids.truncate(q.limit);
    let items: Vec<_> = ids.iter().copied().map(row).collect();
    a.install_history(
        json!({"items":items, "next_cursor":more, "watermark":q.h}),
        q,
    );
    ids
}

#[test]
fn t10tx_p3_notice_bottom_protects_page_and_live() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 30, &(11..=20).collect::<Vec<_>>());
    a.say("已重新连接".into());
    assert_eq!(paint(&a, 4), [18, 19, 20]);
    a.transcript.demand = Some(true);
    let q = a.history_query().expect("PageUp");
    assert_eq!(q.limit, 7, "notice lost bottom viewport");
    reply_e(&mut a, &q, 30);
    assert_eq!(paint(&a, 4), [18, 19, 20]);
    a.note("later".into());
    position(&mut a, 4, &[18, 19, 20]);
    a.event(&row(31));
    assert_eq!(paint(&a, 4), [18, 19, 20]);
    Ok(())
}

#[test]
fn t10tx_p3_notice_top_protects_page_and_live() -> R {
    let (_dir, mut a) = app()?;
    a.install_window(window(10, (1..=10).map(row).collect()));
    a.note("top".into());
    for s in 11..=20 {
        a.event(&row(s));
    }
    for s in 1..=10 {
        a.evict_transcript_seq(s);
    }
    a.set_transcript_capacity(10);
    position(&mut a, 4, &[11, 12, 13]);
    a.event(&row(21));
    assert_eq!(paint(&a, 4), [11, 12, 13], "live displaced the reading row");
    a.transcript.demand = Some(true);
    let q = a.history_query().expect("PageUp");
    assert_eq!((q.boundary, q.limit), (11, 7));
    reply_e(&mut a, &q, 21);
    assert_eq!(paint(&a, 4), [11, 12, 13]);
    Ok(())
}

#[test]
fn t10tx_notices_only_protect_both_neighbours() -> R {
    let (_dir, mut a) = app()?;
    a.install_window(window(6, (1..=6).map(row).collect()));
    a.say("one".into());
    a.note("two".into());
    for s in 7..=11 {
        a.event(&row(s));
    }
    a.evict_transcript_seq(1);
    a.set_transcript_capacity(10);
    position(&mut a, 2, &[]);
    a.transcript.demand = Some(true);
    let q = a.history_query().expect("PageUp");
    assert_eq!(q.limit, 8, "bracket the notice band with 6 and 7");
    reply_e(&mut a, &q, 11);
    assert!(resident(&a).contains(&6) && resident(&a).contains(&7));
    Ok(())
}

fn gap(height: usize, keep: &[i64], left: i64, right: i64, visible: usize) -> R {
    for older in [false, true] {
        let (_dir, mut a) = app()?;
        let n = *keep.last().unwrap();
        islands(&mut a, n, keep);
        let pane = a.pane_lines(true, 100, height);
        assert_eq!(pane.scroll_max == 0, visible == keep.len());
        assert!(pane.lines.iter().any(|l| l.to_string().contains("未载入")));
        let rows = paint(&a, height);
        assert_eq!(rows.len(), visible);
        assert!(rows.contains(&left) && rows.contains(&right));
        a.transcript.demand = Some(older);
        let q = a.history_query().expect("straddled gap must be pageable");
        assert_eq!(q.boundary, if older { right } else { left });
        assert_eq!(
            q.limit,
            (keep.len() - visible)
                .max(1)
                .min((right - left - 1) as usize)
        );
        let before = paint(&a, height);
        let incoming = reply_e(&mut a, &q, n);
        let after = resident(&a);
        assert!(
            before.iter().chain(&incoming).all(|s| after.contains(s)),
            "{before:?} + {incoming:?} -> {after:?}"
        );
        assert!(after.len() <= keep.len());
    }
    Ok(())
}

#[test]
fn t10tx_straddled_gap_24_rows() -> R {
    gap(24, &(1..=39).chain([80]).collect::<Vec<_>>(), 39, 80, 23)
}

#[test]
fn t10tx_straddled_gap_scroll_max_zero() -> R {
    gap(12, &[1, 2, 3, 4, 5, 26, 27, 28, 29, 30], 5, 26, 10)
}

#[test]
fn t10tx_adjacent_gap_cap_10_evicts_far_island() -> R {
    for older in [true, false] {
        let (_dir, mut a) = app()?;
        let ids = if older {
            [1, 2, 3, 4, 5, 6, 7, 8, 20, 21]
        } else {
            [1, 2, 14, 15, 16, 17, 18, 19, 20, 21]
        };
        islands(&mut a, 21, &ids);
        let view = if older { [20, 21] } else { [1, 2] };
        position(&mut a, 2, &view);
        a.transcript.demand = Some(older);
        let q = a.history_query().expect("adjacent gap must be pageable");
        assert_eq!((q.boundary, q.limit), (if older { 20 } else { 2 }, 8));
        reply_e(&mut a, &q, 21);
        let expected = if older { 12..=21 } else { 1..=10 };
        assert_eq!(resident(&a), expected.collect::<Vec<_>>());
        assert_eq!(paint(&a, 2), view);
    }
    Ok(())
}

#[test]
fn t10tx_live_evicts_far_end_across_gap() -> R {
    let (_dir, mut a) = app()?;
    islands(&mut a, 30, &[11, 12, 13, 14, 15, 16, 17, 18, 19, 30]);
    position(&mut a, 2, &[12, 13]);
    a.event(&row(31));
    assert_eq!(resident(&a), (11..=19).chain([30]).collect::<Vec<_>>());
    assert_eq!(paint(&a, 2), [12, 13]);
    // The newer edge is implicit: last resident < last committed seq.
    assert_eq!(a.run.as_ref().unwrap().last, 31);
    round3::visit(&mut a, 2, 31, false, 14..=31);
    Ok(())
}

mod oracle;
mod round3;

#[derive(Clone, Debug)]
enum Op {
    Up,
    Down,
    Live,
    Say,
    Note,
    Height(usize),
    Toggle(bool),
    Deliver,
}

#[derive(Clone, Debug)]
struct Case {
    cap: usize,
    height: usize,
    // Number of left residents and size of the hole. Start at the tail
    // or position the last line just above the right island.
    split: Option<(usize, usize)>,
    top: bool,
    ops: Vec<Op>,
}

struct Model {
    a: App,
    n: i64,
    height: usize,
    cap: usize,
    pending: Option<transcript::HistoryRead>,
}

impl Model {
    fn start(dir: &std::path::Path, case: &Case) -> Self {
        let mut a = App::new("test".into(), History::load(dir)).with_global_root(None);
        a.attach("R", "RUNNING");
        let (cap, height) = (case.cap, case.height);
        a.set_transcript_capacity(cap);
        let (left, gap) = case.split.unwrap_or((cap, 0));
        let n = (cap + 6 + gap) as i64;
        let first = 7 + left as i64;
        let mut w = window(n, (7..first).map(row).collect());
        w.older = true;
        a.install_window(w);
        // Supply true Run ordinals without ever exceeding the small cap.
        for seq in first..=n {
            a.event(&row(seq));
            if seq < first + gap as i64 {
                a.evict_transcript_seq(seq);
            }
        }
        if case.top {
            let pane = a.pane_lines(true, 100, height);
            a.scroll_doc = pane.doc_len;
            a.body_scroll = pane.scroll_max;
        }
        let model = Self {
            a,
            n,
            height,
            cap,
            pending: None,
        };
        model.budget();
        model
    }

    fn step(&mut self, op: &Op) {
        let a = &mut self.a;
        a.transcript.evictions.clear();
        let before = oracle::paint_model(a, self.height);
        let protected = oracle::protected(a, &before);
        let old = resident(a);
        match *op {
            Op::Height(h) => self.height = h,
            Op::Say => a.say("say".into()),
            Op::Note => a.note("note".into()),
            Op::Toggle(last) => {
                let seq = if last {
                    protected.last()
                } else {
                    protected.first()
                }
                .unwrap();
                let id = format!("b{seq}");
                let expanded = a.blocks.is_expanded(&id);
                a.blocks.select(&id);
                if expanded {
                    a.blocks.fold();
                } else {
                    a.blocks.open();
                }
                assert_ne!(a.blocks.is_expanded(&id), expanded);
            }
            Op::Live => {
                let browsing = a.body_scroll > 0;
                self.n += 1;
                a.event(&row(self.n));
                let after = resident(a);
                if browsing {
                    assert!(
                        before.iter().all(|s| after.contains(s)),
                        "I1 live {before:?} -> {after:?}"
                    );
                    oracle::admission(a, self.cap, &old, &protected, vec![self.n], false);
                } else {
                    // Following the tail explicitly advances past the oldest
                    // resident. There is no stationary browsing window.
                    let mut expected: BTreeSet<_> = old.into_iter().collect();
                    while expected.len() >= oracle::room(a, self.cap, &expected) {
                        expected.pop_first();
                    }
                    expected.insert(self.n);
                    assert_eq!(after, expected.into_iter().collect::<Vec<_>>());
                }
            }
            Op::Up | Op::Down => {
                let older = matches!(op, Op::Up);
                a.key(key(if older {
                    KeyCode::PageUp
                } else {
                    KeyCode::PageDown
                }));
                let moved = oracle::paint_model(a, self.height);
                let bracket = oracle::protected(a, &moved);
                // The selected block outside the window has a place of its own, with its event or without.
                let cap = oracle::room(a, self.cap, &bracket.iter().copied().collect());
                if self.pending.is_none()
                    && let Some(q) = a.history_query()
                {
                    assert_eq!(q.older, older);
                    assert!(
                        (1..=cap.saturating_sub(moved.len()).max(1)).contains(&q.limit),
                        "window {moved:?} request {q:?}"
                    );
                    let window = oracle::paint_model(a, self.height);
                    if moved.len() < cap {
                        assert_eq!(moved, window, "the request displaced a non-full window");
                    } else {
                        // The event of the selected block gives no place: it leaves with the next one.
                        let left: Vec<_> =
                            old.iter().filter(|s| !resident(a).contains(s)).collect();
                        let anchor = a.blocks.anchored().and_then(|id| a.blocks.version(&id));
                        let selected = left.iter().any(|&&s| Some(s as u64) == anchor);
                        assert_eq!(
                            left.len(),
                            1 + usize::from(selected),
                            "a full-screen gesture advances one row"
                        );
                    }
                    if moved.is_empty() {
                        let distance = old
                            .windows(2)
                            .find(|pair| pair[usize::from(older)] == q.boundary)
                            .map_or(100, |pair| (pair[1] - pair[0] - 1) as usize);
                        assert_eq!(
                            q.limit,
                            (cap - bracket.len()).min(distance),
                            "notice neighbours {bracket:?} at {old:?}"
                        );
                    }
                    self.pending = Some(q);
                }
            }
            Op::Deliver => {
                if let Some(q) = self.pending.take() {
                    let incoming = reply_e(a, &q, self.n);
                    oracle::admission(a, self.cap, &old, &protected, incoming, q.older);
                }
            }
        }
        self.budget();
    }

    fn budget(&self) {
        let a = &self.a;
        let ids = resident(a);
        let (count, bytes, _, _) = a.transcript_high_water();
        assert!(
            count <= self.cap && ids.len() <= self.cap && bytes <= 4 * 1024 * 1024,
            "I2 cap={} ids={ids:?} peak {count} {bytes}",
            self.cap
        );
        assert!(ids.iter().all(|s| (1..=self.n).contains(s)));
    }

    // Restart from precisely this operation prefix for each direction. The
    // oracle counts only rows that actually appeared, not page contents.
    fn walk(mut self, older: bool, steps: usize) {
        let visible = oracle::paint_model(&self.a, self.height);
        let mut missing = BTreeSet::new();
        let initial = resident(&self.a);
        let neighbours = oracle::protected(&self.a, &visible);
        assert_eq!(
            self.a.reading_bounds(),
            neighbours.first().copied().zip(neighbours.last().copied()),
            "H1 visible={visible:?} neighbours={neighbours:?} initial={initial:?}"
        );
        let pane = self.a.pane_lines(true, 100, self.height);
        let gap = |line: &Line<'_>| line.to_string().contains("未载入");
        let mut start = visible.first().copied().unwrap_or_else(|| {
            let end = pane.doc_len - pane.reveal.from_end;
            pane.reveal
                .owners
                .events()
                .filter(|(_, r)| r.start >= end)
                .find_map(|(i, _)| self.a.messages[i].text.split_once("item-")?.1.parse().ok())
                .unwrap_or_else(|| initial.last().expect("resident tail") + 1)
        });
        let mut end = visible.last().copied().unwrap_or(start - 1);
        // A gap-only screen owns the missing interval in BOTH directions.
        if pane.lines.first().is_some_and(gap) {
            start = initial
                .iter()
                .rev()
                .find(|&&s| s < start)
                .copied()
                .unwrap_or(0)
                + 1;
        }
        if pane.lines.last().is_some_and(gap) {
            end = initial
                .iter()
                .find(|&&s| s > end)
                .copied()
                .unwrap_or(self.n + 1)
                - 1;
        }
        if older {
            missing.extend(1..=end);
        } else {
            missing.extend(start..=self.n);
        }
        // An already visible expanded body can start below its header.
        // Every other committed seq must expose its actual rendered marker.
        for s in &visible {
            missing.remove(s);
        }
        for _ in 0..=2 * (self.n as usize + steps + 1) {
            for s in paint(&self.a, self.height) {
                missing.remove(&s);
            }
            if missing.is_empty() {
                return;
            }
            // A walk starts with its gesture, even when an earlier request
            // is still in flight. Only the page worker waits for delivery.
            self.step(if older { &Op::Up } else { &Op::Down });
            for s in paint(&self.a, self.height) {
                missing.remove(&s);
            }
            if self.pending.is_some() {
                self.step(&Op::Deliver);
            }
        }
        panic!(
            "I3 older={older} initial={initial:?} visible={visible:?} neighbours={neighbours:?} missing={missing:?} final={:?}",
            resident(&self.a)
        );
    }
}

fn cases() -> impl Strategy<Value = Case> {
    let op = prop_oneof![
        4 => Just(Op::Up), 3 => Just(Op::Down), 3 => Just(Op::Live),
        1 => Just(Op::Say), 1 => Just(Op::Note),
        3 => (1usize..=24).prop_map(Op::Height), 2 => any::<bool>().prop_map(Op::Toggle)
    ];
    let burst = prop_oneof![
        3 => op.clone().prop_map(|op| vec![op, Op::Deliver]),
        2 => (any::<bool>(), proptest::collection::vec(op, 0..=4)).prop_map(|(up, mid)| {
            let mut ops = vec![if up {Op::Up} else {Op::Down}];
            ops.extend(mid);
            ops.push(Op::Deliver);
            ops
        })
    ];
    let random = (
        5usize..=12,
        1usize..=24,
        any::<bool>(),
        proptest::option::of(1usize..=16),
        proptest::collection::vec(burst, 2..=6),
    )
        .prop_map(|(cap, height, top, gap, bursts)| Case {
            cap,
            height,
            split: gap.map(|n| (cap / 2, n)),
            top,
            ops: bursts.into_iter().flatten().collect(),
        });
    // Bias toward reachable seams a uniform operation stream rarely hits.
    prop_oneof![
        7 => random,
        1 => (5usize..=12, any::<bool>()).prop_map(|(cap, up)| Case {
            cap, height: 2, split: None, top: false,
            ops: vec![Op::Say, Op::Note, Op::Live, Op::Live, Op::Up, Op::Deliver,
                if up {Op::Up} else {Op::Down}, Op::Deliver],
        }),
        1 => (8usize..=12, 1usize..=2).prop_map(|(cap, height)| Case {
            cap, height, split: None, top: true,
            ops: vec![Op::Up, Op::Down, Op::Height(24), Op::Deliver],
        }),
        1 => (3usize..=6, 3usize..=16).prop_map(|(left, gap)| Case {
            cap: left*2, height: left+1, split: Some((left,gap)), top: true,
            ops: vec![Op::Height(1), Op::Toggle(true), Op::Toggle(true), Op::Down, Op::Deliver],
        }),
        1 => (5usize..=12, 3usize..=12).prop_map(|(cap, gap)| Case {
            cap, height: 1, split: Some((cap-2,gap)), top: false,
            ops: vec![Op::Up, Op::Toggle(false), Op::Down, Op::Deliver],
        }),
        1 => (5usize..=12, 1usize..=3, any::<bool>()).prop_map(|(cap, n, up)| {
            let mut ops = vec![Op::Up; n];
            ops.extend([Op::Live,Op::Height(24),Op::Deliver,if up {Op::Up} else {Op::Down},Op::Deliver]);
            Case {cap,height: 3,split: None,top:false,ops}
        })
    ]
}

#[test]
fn t10tx_history_model_preserves_window_budget_and_reachability() -> R {
    let (_dir, _) = app()?;
    let config = Config {
        cases: 256,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &[42; 32]));
    runner
        .run(&cases(), |case| {
            oracle::focus(case.cap as i64 + 6, case.height);
            for len in 0..=case.ops.len() {
                for older in [true, false] {
                    let mut model = Model::start(_dir.path(), &case);
                    for op in &case.ops[..len] {
                        model.step(op);
                    }
                    model.walk(older, len);
                }
            }
            Ok(())
        })
        .unwrap_or_else(|err| panic!("H6 ChaCha [42;32]: {err}"));
    Ok(())
}
