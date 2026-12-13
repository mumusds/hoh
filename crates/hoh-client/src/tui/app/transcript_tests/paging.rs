//! DC-T10-CLIENT-R2 H1-H3. Fake E has one Run, seq 1..=n. Observe the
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
    assert_eq!(resident(&a), (11..=19).chain([31]).collect::<Vec<_>>());
    assert_eq!(paint(&a, 2), [12, 13]);
    Ok(())
}

#[derive(Clone, Debug)]
enum Op {
    Up,
    Down,
    Live,
    Say,
    Note,
    Height(usize),
}

struct Model {
    a: App,
    n: i64,
    height: usize,
    cap: usize,
}

impl Model {
    fn start(dir: &std::path::Path, cap: usize, height: usize) -> Self {
        let mut a = App::new("test".into(), History::load(dir)).with_global_root(None);
        a.attach("R", "RUNNING");
        a.set_transcript_capacity(cap);
        let n = cap as i64 + 6;
        let mut w = window(n, (7..=n).map(row).collect());
        w.older = true;
        a.install_window(w);
        Self { a, n, height, cap }
    }

    fn step(&mut self, op: &Op) {
        let a = &mut self.a;
        let before = paint(a, self.height);
        let old = resident(a);
        match *op {
            Op::Height(h) => self.height = h,
            Op::Say => a.say("say".into()),
            Op::Note => a.note("note".into()),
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
                    if let (Some(&lo), Some(&hi)) = (before.first(), before.last())
                        && old.len() == self.cap
                        && before.len() < self.cap
                    {
                        let left = old[0];
                        let right = old[old.len() - 1];
                        // DC H1 counts transcript rows, even across a gap.
                        let above = old.iter().filter(|&&s| s < lo).count();
                        let below = old.iter().filter(|&&s| s > hi).count();
                        if above != below {
                            let far = if above > below { left } else { right };
                            assert!(
                                !after.contains(&far),
                                "near eviction {old:?} at {before:?} -> {after:?}"
                            );
                        }
                    }
                }
            }
            Op::Up | Op::Down => {
                let older = matches!(op, Op::Up);
                a.key(key(if older {
                    KeyCode::PageUp
                } else {
                    KeyCode::PageDown
                }));
                let moved = paint(a, self.height);
                if let Some(q) = a.history_query() {
                    assert_eq!(q.older, older);
                    assert!(
                        (1..=self.cap.saturating_sub(moved.len()).max(1)).contains(&q.limit),
                        "window {moved:?} request {q:?}"
                    );
                    let window = paint(a, self.height);
                    if moved.len() < self.cap {
                        assert_eq!(moved, window, "the request displaced a non-full window");
                    } else {
                        assert_eq!(
                            old.len() - resident(a).len(),
                            1,
                            "a full-screen gesture advances one row"
                        );
                    }
                    let incoming = reply_e(a, &q, self.n);
                    let after = resident(a);
                    assert!(
                        window.iter().chain(&incoming).all(|s| after.contains(s)),
                        "I1 {window:?} + {incoming:?} -> {after:?}"
                    );
                }
            }
        }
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
        let visible = paint(&self.a, self.height);
        let mut missing = BTreeSet::new();
        let initial = resident(&self.a);
        let start = visible.first().copied().unwrap_or_else(|| {
            // A notice after the final resident row is still before any
            // unloaded newer seqs. Assign those to the PageDown walk.
            let pane = self.a.pane_lines(true, 100, self.height);
            let end = pane.doc_len - pane.reveal.from_end;
            pane.reveal
                .owners
                .events()
                .filter(|(_, r)| r.start >= end)
                .find_map(|(i, _)| self.a.messages[i].text.split_once("item-")?.1.parse().ok())
                .unwrap_or_else(|| initial.last().expect("resident tail") + 1)
        });
        let end = visible.last().copied().unwrap_or(start - 1);
        if older {
            missing.extend(1..=end);
        } else {
            missing.extend(start..=self.n);
        }
        for _ in 0..=2 * (self.n as usize + steps + 1) {
            for s in paint(&self.a, self.height) {
                missing.remove(&s);
            }
            if missing.is_empty() {
                return;
            }
            self.step(if older { &Op::Up } else { &Op::Down });
        }
        panic!(
            "I3 older={older} initial={initial:?} visible={visible:?} missing={missing:?} final={:?}",
            resident(&self.a)
        );
    }
}

#[test]
fn t10tx_history_model_preserves_window_budget_and_reachability() -> R {
    let (_dir, _) = app()?;
    let op = prop_oneof![
        4 => Just(Op::Up), 3 => Just(Op::Down), 3 => Just(Op::Live),
        1 => Just(Op::Say), 1 => Just(Op::Note),
        2 => (1usize..=13).prop_map(Op::Height), 1 => Just(Op::Height(24))
    ];
    let cases = (
        5usize..=12,
        prop_oneof![1usize..=12, Just(24)],
        prop_oneof![
            5 => proptest::collection::vec(op, 2..=10),
            // Live during a walk, then resize a split window to one screen.
            1 => (1usize..=3, any::<bool>()).prop_map(|(n, up)| {
                let mut ops = vec![Op::Up; n];
                ops.extend([Op::Live,Op::Height(24),if up {Op::Up} else {Op::Down}]);
                ops
            })
        ],
    );
    let config = Config {
        cases: 256,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &[42; 32]));
    runner
        .run(&cases, |(cap, height, ops)| {
            for len in 0..=ops.len() {
                for older in [true, false] {
                    let mut model = Model::start(_dir.path(), cap, height);
                    for op in &ops[..len] {
                        model.step(op);
                    }
                    model.walk(older, len);
                }
            }
            Ok(())
        })
        .unwrap_or_else(|err| panic!("H3 ChaCha [42;32]: {err}"));
    Ok(())
}
