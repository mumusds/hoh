//! AC-013-04 / TEST-013-04 (M4-T06 S1): the pure Timeline fold over F13's blocks (CR-028 §1, §2).

use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{BlockRef, TimelinePage};
use serde_json::{Value, json};

#[cfg(debug_assertions)]
mod persisted;

const H: i64 = 12;

/// F13 (CR-028 §2) as the Timeline route resolves its twelve events: a fixture in the OpenAPI `BlockDescriptor` shape
/// for this pure fold, with the table's identity, the typed refs and the one unknown kind. The route's own F13 read
/// through real producers is TEST-013-02's integration evidence; nothing here is a product read.
fn f13() -> Vec<BlockDescriptor> {
    let i1 = child_id("R1", "iteration/1");
    let i2 = child_id("R2", "iteration/1");
    let commit_b = "b".repeat(40);
    let row = |seq: i64, kind: &str, extra: Value| -> BlockDescriptor {
        let mut value = json!({
            "block_id": format!("event:p:{seq}:0"),
            "seq": seq,
            "kind": kind,
            "run_id": null,
            "iteration_id": null,
            "role": null,
            "attempt_id": null,
            "session_id": null,
            "spec_id": null,
            "candidate_id": null,
            "role_epoch": null,
            "summary": kind,
            "refs": [],
        });
        if let Some(object) = value.as_object_mut() {
            object.extend(extra.as_object().cloned().unwrap_or_default());
        }
        serde_json::from_value(value).unwrap_or_else(|e| panic!("F13 block {seq}: {e}"))
    };
    let developer =
        json!({"role": "developer", "role_epoch": 1, "attempt_id": "A1", "session_id": "S1"});
    let r2 = json!({"run_id": "R2", "iteration_id": i2});
    vec![
        row(
            1,
            "spec.changed",
            json!({"spec_id": "s1", "refs": [{"type": "requirement", "id": "REQ-1", "spec_id": "s1"}]}),
        ),
        row(2, "attempt.created", json!({"spec_id": "s1", "summary": "attempt.created: A1"})),
        row(
            3,
            "public.message",
            json!({"block_id": "A1/public/1", "summary": "reading the specification"}),
        ),
        row(
            4,
            "public.tool_completed",
            json!({"block_id": "A1/public/2", "summary": "read: docs/spec/index.json"}),
        ),
        row(
            5,
            "candidate.frozen",
            json!({"spec_id": "s1", "candidate_id": "C1", "refs": [{"type": "commit", "id": commit_b, "spec_id": "s1", "candidate_id": "C1"}]}),
        ),
        row(
            6,
            "evidence.recorded",
            json!({"candidate_id": "C1", "refs": [{"type": "evidence", "id": "E1", "candidate_id": "C1"}]}),
        ),
        row(7, "issue.opened", json!({"refs": [{"type": "issue", "id": "I-1"}]})),
        row(
            8,
            "decision.applied",
            json!({"refs": [{"type": "decision", "id": "D-1"}]}),
        ),
        row(9, "iteration.completed", json!({})),
        row(10, "run.created", json!({})),
        row(
            11,
            "public.message",
            json!({
                "block_id": "A2/public/1",
                "role": "qa", "role_epoch": 1, "attempt_id": "A2", "session_id": "S2",
                "summary": "候选 C1 已验收：PASS",
            }),
        ),
        row(
            12,
            "fixture.unknown",
            json!({"summary": "UI_UNKNOWN_EVENT: fixture.unknown"}),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, mut block)| {
        match index + 1 {
            n @ 2..=9 => {
                block.run_id = Some("R1".to_owned());
                block.iteration_id = Some(i1.clone());
                if (2..=4).contains(&n) {
                    block.role = developer["role"].as_str().map(str::to_owned);
                    block.role_epoch = developer["role_epoch"].as_i64();
                    block.attempt_id = developer["attempt_id"].as_str().map(str::to_owned);
                    block.session_id = developer["session_id"].as_str().map(str::to_owned);
                }
            }
            10..=12 => {
                block.run_id = r2["run_id"].as_str().map(str::to_owned);
                block.iteration_id = r2["iteration_id"].as_str().map(str::to_owned);
            }
            _ => {}
        }
        block
    })
    .collect()
}

fn block(f13: &[BlockDescriptor], seq: i64) -> BlockDescriptor {
    f13[usize::try_from(seq).unwrap_or_else(|e| panic!("seq {seq}: {e}")) - 1].clone()
}

/// The blocks `seqs` of F13 as one page at `watermark`.
fn page(
    f13: &[BlockDescriptor],
    seqs: &[i64],
    watermark: i64,
    next_cursor: Option<&str>,
) -> TimelinePage {
    TimelinePage {
        items: seqs.iter().map(|&seq| block(f13, seq)).collect(),
        next_cursor: next_cursor.map(str::to_owned),
        watermark,
    }
}

/// F13's block `seq` as delivered, with the event time and the agent name its transport carried.
fn delivered(f13: &[BlockDescriptor], seq: i64, at: &str, agent: &str) -> Delivered {
    Delivered {
        block: block(f13, seq),
        at: Some(at.to_owned()),
        agent: Some(agent.to_owned()),
    }
}

/// A page's blocks as delivered with one event time and agent name each (`meta`: seq -> (`at`, agent)).
fn deliveries(
    f13: &[BlockDescriptor],
    seqs: &[i64],
    meta: &dyn Fn(i64) -> (String, String),
) -> Vec<Delivered> {
    seqs.iter()
        .map(|&seq| {
            let (at, agent) = meta(seq);
            Delivered {
                block: block(f13, seq),
                at: Some(at),
                agent: Some(agent),
            }
        })
        .collect()
}

fn seqs(blocks: Vec<&BlockDescriptor>) -> Vec<i64> {
    blocks.iter().map(|b| b.seq).collect()
}

/// A block's identity as the host resolved it: never a name looked up by the client.
type Identity = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn identity(b: &BlockDescriptor) -> Identity {
    (
        b.run_id.clone(),
        b.iteration_id.clone(),
        b.role.clone(),
        b.role_epoch,
        b.attempt_id.clone(),
        b.session_id.clone(),
        b.spec_id.clone(),
        b.candidate_id.clone(),
    )
}

/// The identity tuple of F13's table row, for assertions.
#[allow(clippy::too_many_arguments)]
fn id(
    run: Option<&str>,
    iteration: Option<String>,
    role: Option<&str>,
    epoch: Option<i64>,
    attempt: Option<&str>,
    session: Option<&str>,
    spec: Option<&str>,
    candidate: Option<&str>,
) -> Identity {
    (
        run.map(str::to_owned),
        iteration,
        role.map(str::to_owned),
        epoch,
        attempt.map(str::to_owned),
        session.map(str::to_owned),
        spec.map(str::to_owned),
        candidate.map(str::to_owned),
    )
}

/// Everything the fold derives, compared across delivery paths: the block sequence with each block's refs, kind and
/// identity, the diagnostics, the last applied seq and the watermark.
#[derive(Debug, PartialEq, Eq)]
struct Projection {
    blocks: Vec<BlockDescriptor>,
    identities: Vec<Identity>,
    refs: Vec<Vec<BlockRef>>,
    diagnostics: Vec<i64>,
    last_applied_seq: Option<i64>,
    watermark: i64,
}

fn projection(fold: &TimelineFold) -> Projection {
    let blocks: Vec<BlockDescriptor> = fold.blocks().cloned().collect();
    Projection {
        identities: blocks.iter().map(identity).collect(),
        refs: blocks.iter().map(|b| b.refs.clone()).collect(),
        diagnostics: seqs(fold.diagnostics()),
        last_applied_seq: fold.last_applied_seq(),
        watermark: fold.watermark(),
        blocks,
    }
}

/// (a) The full fold: one read at H, every page in seq order.
fn full(f13: &[BlockDescriptor]) -> TimelineFold {
    let pages = vec![
        page(f13, &[1, 2, 3, 4, 5], H, Some("c1")),
        page(f13, &[6, 7, 8, 9, 10], H, Some("c2")),
        page(f13, &[11, 12], H, None),
    ];
    let snapshot = TimelineFold::from_snapshot(&pages).unwrap_or_else(|e| panic!("full: {e:?}"));
    let mut absorbed = TimelineFold::new();
    for page in &pages {
        absorbed
            .absorb_page(page)
            .unwrap_or_else(|e| panic!("full: {e:?}"));
    }
    assert_eq!(
        snapshot, absorbed,
        "a full read folds the same from_snapshot and page by page"
    );
    snapshot
}

/// (b) A snapshot at H0 = 8, then the increments to H, with seq 4 and seq 9 delivered twice.
fn snapshot_and_increments(f13: &[BlockDescriptor]) -> TimelineFold {
    let snapshot = [
        page(f13, &[1, 2, 3, 4], 8, Some("s1")),
        page(f13, &[5, 6, 7, 8], 8, None),
    ];
    let mut fold =
        TimelineFold::from_snapshot(&snapshot).unwrap_or_else(|e| panic!("snapshot: {e:?}"));
    assert_eq!(seqs(fold.blocks().collect()), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(fold.last_applied_seq(), Some(8));
    assert_eq!(fold.watermark(), 8);
    // Increments after_seq=8 at H: 9 and 10, then 11 and 12; a replayed 4; 9 and 12 once more.
    for (seqs_in_page, watermark) in [
        (vec![9, 10], H),
        (vec![11, 12], H),
        (vec![4], H),
        (vec![9, 12], H),
    ] {
        fold.absorb_deliveries(
            watermark,
            &deliveries(f13, &seqs_in_page, &|seq| {
                (format!("t{}", 20 - seq), "claude".to_owned())
            }),
        )
        .unwrap_or_else(|e| panic!("increment {seqs_in_page:?}: {e:?}"));
    }
    fold
}

/// (c) A snapshot at H0 = 8, a disconnect, and the reconnect backfill of (8, H], with live events arriving before
/// their backfill and seq 4 and seq 9 delivered twice.
fn reconnect_backfill(f13: &[BlockDescriptor]) -> TimelineFold {
    let mut fold = TimelineFold::from_snapshot(&[
        page(f13, &[1, 2, 3, 4], 8, Some("s1")),
        page(f13, &[5, 6, 7, 8], 8, None),
    ])
    .unwrap_or_else(|e| panic!("snapshot: {e:?}"));
    // Disconnected at 8. Reconnected: a live 12 is pushed first, then the backfill (8, H] pages, then an overlapping
    // refetch of (4, 9] and the live push again.
    for (seqs_in_page, watermark) in [
        (vec![12], H),
        (vec![9, 10], H),
        (vec![11], H),
        (vec![4, 5, 6, 7, 8, 9], H),
        (vec![9, 12], H),
    ] {
        fold.absorb_deliveries(
            watermark,
            &deliveries(f13, &seqs_in_page, &|seq| {
                (
                    "2026-11-30T00:00:00Z".to_owned(),
                    if seq == 11 { "codex" } else { "claude" }.to_owned(),
                )
            }),
        )
        .unwrap_or_else(|e| panic!("backfill {seqs_in_page:?}: {e:?}"));
    }
    fold
}

#[test]
fn test_013_04_timeline_fold_full_snapshot_increment_and_backfill_agree() {
    #[cfg(debug_assertions)]
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("{e}"))
        .block_on(persisted::real_pages())
        .unwrap_or_else(|e| panic!("{e}"));
    let f13 = f13();
    assert_eq!(f13.len(), 12);
    let full = full(&f13);
    let expected = Projection {
        blocks: f13.clone(),
        identities: f13.iter().map(identity).collect(),
        refs: f13.iter().map(|b| b.refs.clone()).collect(),
        diagnostics: vec![12],
        last_applied_seq: Some(H),
        watermark: H,
    };
    // Block sequence, refs, identities and diagnostics: the three normalised projections are one.
    assert_eq!(projection(&full), expected);
    assert_eq!(
        projection(&snapshot_and_increments(&f13)),
        expected,
        "snapshot plus increments"
    );
    assert_eq!(
        projection(&reconnect_backfill(&f13)),
        expected,
        "reconnect backfill"
    );
    // Duplicates 4 and 9 (and 12) are folded once: twelve blocks, in project seq order.
    for fold in [
        &full,
        &snapshot_and_increments(&f13),
        &reconnect_backfill(&f13),
    ] {
        assert_eq!(fold.len(), 12);
        assert_eq!(seqs(fold.blocks().collect()), (1..=12).collect::<Vec<_>>());
        assert_eq!(fold.get(4), Some(&block(&f13, 4)));
        assert_eq!(fold.get(9), Some(&block(&f13, 9)));
    }
    // The unknown 12 is exactly one diagnostic, in every path.
    for fold in [
        &full,
        &snapshot_and_increments(&f13),
        &reconnect_backfill(&f13),
    ] {
        let diagnostics = fold.diagnostics();
        assert_eq!(seqs(diagnostics.clone()), vec![12]);
        assert_eq!(diagnostics[0].kind, "fixture.unknown");
        assert!(diagnostics[0].summary.starts_with(UNKNOWN_EVENT_MARKER));
        assert_eq!(diagnostics[0].run_id.as_deref(), Some("R2"));
    }
    // F13's identities as resolved by the host, kept per block.
    assert_eq!(
        identity(&f13[2]),
        id(
            Some("R1"),
            Some(child_id("R1", "iteration/1")),
            Some("developer"),
            Some(1),
            Some("A1"),
            Some("S1"),
            None,
            None
        )
    );
    assert_eq!(
        identity(&f13[10]),
        id(
            Some("R2"),
            Some(child_id("R2", "iteration/1")),
            Some("qa"),
            Some(1),
            Some("A2"),
            Some("S2"),
            None,
            None
        )
    );
}

#[test]
fn test_013_04_timeline_fold_a_conflicting_or_beyond_watermark_page_is_refused_whole() {
    let f13 = f13();
    // A page is validated whole before any of it is folded.
    // (1) A block beyond its page's watermark.
    let mut fresh = TimelineFold::new();
    let refused = fresh.absorb_deliveries(11, &[delivered(&f13, 12, "t", "claude")]);
    assert_eq!(
        refused,
        Err(FoldError::BeyondWatermark {
            seq: 12,
            watermark: 11,
        })
    );
    assert!(fresh.is_empty());
    // (2) A conflicting redelivery (the same seq, another block) after a new block of the same page.
    let mut fold = TimelineFold::new();
    for seq in 1..=4 {
        fold.absorb_deliveries(H, &[delivered(&f13, seq, "t", "claude")])
            .unwrap_or_else(|e| panic!("{e:?}"));
    }
    let mut other = block(&f13, 4);
    other.summary = "something else".to_owned();
    let refused = fold.absorb_deliveries(
        H,
        &[
            delivered(&f13, 5, "t", "claude"),
            Delivered {
                block: other.clone(),
                at: None,
                agent: None,
            },
        ],
    );
    assert_eq!(
        refused,
        Err(FoldError::Conflict {
            seq: 4,
            folded: Box::new(block(&f13, 4)),
            redelivered: Box::new(other),
        })
    );
    assert_eq!(
        seqs(fold.blocks().collect()),
        vec![1, 2, 3, 4],
        "the page's new block 5 was not folded"
    );
    // The same seq with the same block is not a conflict: folded once, and nothing is added.
    assert_eq!(
        fold.absorb_deliveries(H, &[delivered(&f13, 4, "later", "codex")]),
        Ok(0)
    );
    assert_eq!(seqs(fold.blocks().collect()), vec![1, 2, 3, 4]);
    assert_eq!(
        fold.absorb_deliveries(H, &[delivered(&f13, 5, "later", "codex")]),
        Ok(1)
    );
    assert_eq!(
        fold.absorb_deliveries(
            H,
            &[
                delivered(&f13, 5, "later", "codex"),
                delivered(&f13, 6, "t", "c")
            ]
        ),
        Ok(1)
    );
    assert_eq!(seqs(fold.blocks().collect()), vec![1, 2, 3, 4, 5, 6]);
    // (3) A snapshot is validated whole too: an item beyond H, or pages of two watermarks (never an H1 state
    // merged into an H2 one), refuses it. A snapshot is a new fold that replaces the old one; it never merges.
    let mut beyond = page(&f13, &[1, 2], 1, None);
    beyond.items[1] = block(&f13, 12);
    assert_eq!(
        TimelineFold::from_snapshot(&[beyond]),
        Err(FoldError::BeyondWatermark {
            seq: 12,
            watermark: 1,
        })
    );
    let mixed = [
        page(&f13, &[1, 2], 8, Some("c")),
        page(&f13, &[3], 12, None),
    ];
    assert_eq!(
        TimelineFold::from_snapshot(&mixed),
        Err(FoldError::MixedWatermarks {
            first: 8,
            other: 12
        })
    );
    let old = TimelineFold::from_snapshot(&[page(&f13, &[1, 2, 3, 4], 8, None)])
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(old.last_applied_seq(), Some(4));
    let replaced = TimelineFold::from_snapshot(&[
        page(&f13, &[1, 2, 3, 4, 5, 6], H, Some("c")),
        page(&f13, &[7, 8, 9, 10, 11, 12], H, None),
    ])
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(projection(&replaced), projection(&full(&f13)));
    drop(old);
}

/// F13's block `seq` with other display text: the same seq, another block.
fn other_block(f13: &[BlockDescriptor], seq: i64) -> BlockDescriptor {
    let mut other = block(f13, seq);
    other.summary = format!("another block at seq {seq}");
    other
}

/// AC-013-04 (D-S1-2, M4T06S1-102): both fold entries validate their whole input through one validation before any
/// change. Two blocks of one input with one seq and different content conflict, whether they share a page or come on
/// two pages of one snapshot; the same block repeated is folded once. On any error nothing changes.
#[test]
fn test_013_04_timeline_fold_one_validation_refuses_same_page_and_cross_page_conflicts() {
    let f13 = f13();
    // (1) One page delivering seq 5 twice with different content, to a fold that has 1..=4.
    let mut fold = TimelineFold::new();
    fold.absorb_page(&page(&f13, &[1, 2, 3, 4], H, None))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let before = fold.clone();
    let refused = fold.absorb_deliveries(
        H,
        &[
            delivered(&f13, 5, "t", "claude"),
            Delivered::bare(other_block(&f13, 5)),
        ],
    );
    assert_eq!(
        refused,
        Err(FoldError::Conflict {
            seq: 5,
            folded: Box::new(block(&f13, 5)),
            redelivered: Box::new(other_block(&f13, 5)),
        }),
        "a same-page conflict"
    );
    assert_eq!(fold, before, "a refused page changes nothing");
    let mut same_page = page(&f13, &[5, 6], H, None);
    same_page.items.push(other_block(&f13, 6));
    assert!(matches!(
        fold.absorb_page(&same_page),
        Err(FoldError::Conflict { seq: 6, .. })
    ));
    assert_eq!(fold, before);
    // (2) A snapshot whose one page carries seq 2 twice, and one whose two pages carry seq 3 with different content.
    let mut one_page = page(&f13, &[1, 2], H, None);
    one_page.items.push(other_block(&f13, 2));
    assert_eq!(
        TimelineFold::from_snapshot(&[one_page]),
        Err(FoldError::Conflict {
            seq: 2,
            folded: Box::new(block(&f13, 2)),
            redelivered: Box::new(other_block(&f13, 2)),
        }),
        "a same-page conflict in a snapshot"
    );
    let mut second = page(&f13, &[4], H, None);
    second.items.insert(0, other_block(&f13, 3));
    assert_eq!(
        TimelineFold::from_snapshot(&[page(&f13, &[1, 2, 3], H, Some("c")), second]),
        Err(FoldError::Conflict {
            seq: 3,
            folded: Box::new(block(&f13, 3)),
            redelivered: Box::new(other_block(&f13, 3)),
        }),
        "a cross-page conflict in a snapshot"
    );
    // (3) An identical repeat is no conflict: on one page, across a snapshot's pages, and against the fold.
    let repeated = TimelineFold::from_snapshot(&[
        page(&f13, &[1, 2, 3, 3], H, Some("c")),
        page(&f13, &[3, 4, 4, 5], H, None),
    ])
    .unwrap_or_else(|e| panic!("identical repeats: {e:?}"));
    assert_eq!(seqs(repeated.blocks().collect()), vec![1, 2, 3, 4, 5]);
    assert_eq!(
        repeated,
        TimelineFold::from_snapshot(&[page(&f13, &[1, 2, 3, 4, 5], H, None)])
            .unwrap_or_else(|e| panic!("{e:?}"))
    );
    let mut fold = before;
    assert_eq!(
        fold.absorb_deliveries(
            H,
            &[
                delivered(&f13, 4, "t", "claude"),
                delivered(&f13, 5, "t", "claude"),
                delivered(&f13, 5, "later", "codex"),
            ]
        ),
        Ok(1)
    );
    assert_eq!(seqs(fold.blocks().collect()), vec![1, 2, 3, 4, 5]);
}

/// AC-013-04 (D-S1-5, M4T06S1-105): the fold's watermark only ever rises (an older page arriving after a newer one
/// leaves it high), and a negative watermark or seq is refused whole (OpenAPI `minimum: 0`) by both entries.
#[test]
fn test_013_04_timeline_fold_watermark_never_falls_and_negative_values_are_refused() {
    let f13 = f13();
    let mut fold = TimelineFold::new();
    fold.absorb_page(&page(&f13, &[9, 10, 11, 12], H, None))
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(fold.watermark(), H);
    // The older page of (0, 8] arrives after the page at H.
    assert_eq!(
        fold.absorb_page(&page(&f13, &[4, 5, 6, 7, 8], 8, None)),
        Ok(5)
    );
    assert_eq!(fold.watermark(), H, "an older page lowered the watermark");
    assert_eq!(fold.absorb_page(&page(&f13, &[], 3, None)), Ok(0));
    assert_eq!(fold.watermark(), H);
    assert_eq!(fold.last_applied_seq(), Some(12));
    // A negative watermark or seq: refused, nothing changes.
    let before = fold.clone();
    assert_eq!(
        fold.absorb_deliveries(-1, &[]),
        Err(FoldError::NegativeWatermark { watermark: -1 })
    );
    let mut negative = block(&f13, 1);
    negative.seq = -1;
    assert_eq!(
        fold.absorb_deliveries(
            H,
            &[
                delivered(&f13, 1, "t", "c"),
                Delivered::bare(negative.clone())
            ]
        ),
        Err(FoldError::NegativeSeq { seq: -1 })
    );
    assert_eq!(fold, before);
    assert_eq!(
        TimelineFold::from_snapshot(&[page(&f13, &[], -1, None)]),
        Err(FoldError::NegativeWatermark { watermark: -1 })
    );
    let mut with_negative = page(&f13, &[1], H, None);
    with_negative.items.push(negative);
    assert_eq!(
        TimelineFold::from_snapshot(&[with_negative]),
        Err(FoldError::NegativeSeq { seq: -1 })
    );
    // Zero is the minimum, not refused.
    assert_eq!(TimelineFold::new().absorb_deliveries(0, &[]), Ok(0));
}

#[test]
fn test_013_04_timeline_fold_switching_a_filter_and_back_keeps_event_truth() {
    let f13 = f13();
    let mut fold = full(&f13);
    let truth = projection(&fold);

    // A server-side filter: its pages (the F13 table's sets, e.g. attempt A1: Project [] / Iteration [2] / Agent
    // [3, 4]; run R2: [10, 11, 12]; a legal empty set) are the same blocks of the same seqs, folded into the same
    // truth: nothing of it changes.
    for filtered in [
        page(&f13, &[2, 3, 4], H, None),
        page(&f13, &[10, 12], H, None),
        page(&f13, &[], H, None),
    ] {
        fold.absorb_page(&filtered)
            .unwrap_or_else(|e| panic!("{e:?}"));
    }
    assert_eq!(
        projection(&fold),
        truth,
        "filtered pages change nothing of the truth"
    );

    // A client-side view: a subset in seq order, by the identity the host resolved on each block.
    let filter = |set: BlockFilter| set;
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            attempt_id: Some("A1".to_owned()),
            ..BlockFilter::default()
        }))),
        vec![2, 3, 4]
    );
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            role: Some("developer".to_owned()),
            role_epoch: Some(1),
            ..BlockFilter::default()
        }))),
        vec![2, 3, 4]
    );
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            run_id: Some("R2".to_owned()),
            ..BlockFilter::default()
        }))),
        vec![10, 11, 12]
    );
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            role: Some("qa".to_owned()),
            ..BlockFilter::default()
        }))),
        vec![11]
    );
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            iteration_id: Some(child_id("R2", "iteration/1")),
            ..BlockFilter::default()
        }))),
        vec![10, 11, 12]
    );
    assert_eq!(
        seqs(fold.view(&filter(BlockFilter {
            session_id: Some("S3".to_owned()),
            ..BlockFilter::default()
        }))),
        Vec::<i64>::new()
    );
    // Back to no filter: the same blocks, refs, identities and diagnostics as before the switch.
    assert_eq!(projection(&fold), truth);
    assert_eq!(
        seqs(fold.view(&BlockFilter::default())),
        (1..=12).collect::<Vec<_>>()
    );
}

/// F13's blocks folded from `batches` (each at watermark `H`), every block delivered with the event time and agent
/// name `meta` gives it.
fn fold_with(
    f13: &[BlockDescriptor],
    batches: &[Vec<i64>],
    meta: &dyn Fn(i64) -> (Option<String>, Option<String>),
) -> TimelineFold {
    let mut fold = TimelineFold::new();
    for batch in batches {
        let items: Vec<Delivered> = batch
            .iter()
            .map(|&seq| {
                let (at, agent) = meta(seq);
                Delivered {
                    block: block(f13, seq),
                    at,
                    agent,
                }
            })
            .collect();
        fold.absorb_deliveries(H, &items)
            .unwrap_or_else(|e| panic!("{batch:?}: {e:?}"));
    }
    fold
}

#[test]
fn test_013_04_timeline_fold_orders_by_seq_never_by_arrival_or_timestamp() {
    let f13 = f13();
    let in_order = projection(&full(&f13));
    let shuffled: [Vec<i64>; 5] = [
        vec![11, 12],
        vec![1, 4, 7],
        vec![9, 10],
        vec![2, 3],
        vec![5, 6, 8],
    ];
    // Event times running against seq (the earliest seq the latest), all equal, and absent: one projection.
    let against = fold_with(&f13, &shuffled, &|seq| {
        (Some(format!("2026-11-30T00:00:{:02}Z", 13 - seq)), None)
    });
    let equal = fold_with(&f13, &shuffled, &|_| {
        (Some("2026-11-30T00:00:00Z".to_owned()), None)
    });
    let none = fold_with(&f13, &shuffled, &|_| (None, None));
    assert_eq!(projection(&against), in_order, "ordered by event time");
    assert_eq!(projection(&equal), in_order);
    assert_eq!(projection(&none), in_order);
    assert_eq!(
        seqs(against.view(&BlockFilter::default())),
        (1..=12).collect::<Vec<_>>()
    );
    // A timestamp never moves a block into or out of a diagnostic or a view.
    assert_eq!(seqs(against.diagnostics()), vec![12]);
    assert_eq!(
        seqs(against.view(&BlockFilter {
            kind: Some("public.message".to_owned()),
            ..BlockFilter::default()
        })),
        vec![3, 11]
    );
}

#[test]
fn test_013_04_timeline_fold_never_merges_roles_by_agent_name() {
    let f13 = f13();
    let batches: [Vec<i64>; 2] = [(1..=6).collect(), (7..=12).collect()];
    // Both roles on one agent, on two agents, or no agent name at all: the same blocks and identities.
    let one_agent = fold_with(&f13, &batches, &|_| (None, Some("claude".to_owned())));
    let two_agents = fold_with(&f13, &batches, &|seq| {
        (
            None,
            Some(if seq >= 10 { "codex" } else { "claude" }.to_owned()),
        )
    });
    let no_names = fold_with(&f13, &batches, &|_| (None, None));
    let expected = projection(&full(&f13));
    assert_eq!(
        projection(&one_agent),
        expected,
        "roles merged by agent name"
    );
    assert_eq!(projection(&two_agents), expected);
    assert_eq!(projection(&no_names), expected);
    // developer/A1/S1 (seq 2..4) and qa/A2/S2 (seq 11) stay two identities whichever names were carried.
    let blocks: Vec<BlockDescriptor> = one_agent.blocks().cloned().collect();
    assert_eq!(
        identity(&blocks[1]),
        id(
            Some("R1"),
            Some(child_id("R1", "iteration/1")),
            Some("developer"),
            Some(1),
            Some("A1"),
            Some("S1"),
            Some("s1"),
            None
        )
    );
    assert_eq!(
        identity(&blocks[2]),
        id(
            Some("R1"),
            Some(child_id("R1", "iteration/1")),
            Some("developer"),
            Some(1),
            Some("A1"),
            Some("S1"),
            None,
            None
        )
    );
    assert_eq!(
        identity(&blocks[10]),
        id(
            Some("R2"),
            Some(child_id("R2", "iteration/1")),
            Some("qa"),
            Some(1),
            Some("A2"),
            Some("S2"),
            None,
            None
        )
    );
    for fold in [&one_agent, &two_agents] {
        assert_eq!(
            seqs(fold.view(&BlockFilter {
                role: Some("developer".to_owned()),
                ..BlockFilter::default()
            })),
            vec![2, 3, 4]
        );
        assert_eq!(
            seqs(fold.view(&BlockFilter {
                role: Some("qa".to_owned()),
                ..BlockFilter::default()
            })),
            vec![11]
        );
        assert_eq!(
            seqs(fold.view(&BlockFilter {
                attempt_id: Some("A2".to_owned()),
                ..BlockFilter::default()
            })),
            vec![11]
        );
    }
}

/// F13 with other display text on the blocks whose summaries could be read as a state.
fn f13_with_summaries(texts: &[(i64, &str)]) -> Vec<BlockDescriptor> {
    let mut f13 = f13();
    for (seq, text) in texts {
        f13[*seq as usize - 1].summary = (*text).to_owned();
    }
    f13
}

#[test]
fn test_013_04_timeline_fold_derives_no_state_from_model_summaries() {
    let pass = f13();
    let fail = f13_with_summaries(&[
        (5, "candidate.frozen: FAIL, the build broke"),
        (9, "iteration.completed: 失败，候选未验收"),
        (11, "候选 C1 FAIL：任务未完成"),
        (3, "UNKNOWN error: giving up"),
        (4, "tool failed"),
    ]);
    // Whatever the summaries claim, everything the fold derives is the same: block sequence, identities, refs,
    // diagnostics (the unknown kind's marker only), views, last seq and watermark.
    let derived = |blocks: &[BlockDescriptor]| {
        let batches: [Vec<i64>; 2] = [(1..=6).collect(), (7..=12).collect()];
        let fold = fold_with(blocks, &batches, &|_| (None, None));
        (
            seqs(fold.blocks().collect()),
            fold.blocks()
                .map(|b| (b.kind.clone(), identity(b), b.refs.clone()))
                .collect::<Vec<_>>(),
            seqs(fold.diagnostics()),
            seqs(fold.view(&BlockFilter {
                run_id: Some("R1".to_owned()),
                ..BlockFilter::default()
            })),
            (fold.last_applied_seq(), fold.watermark()),
        )
    };
    assert_eq!(derived(&pass), derived(&fail));
    assert_eq!(
        seqs(fold_with(&fail, &[(1..=12).collect()], &|_| (None, None)).diagnostics()),
        vec![12]
    );
    // The diagnostic is the block's kind, unknown to the registry, never a word of the summary: a known kind whose
    // summary starts with the host's unknown-kind text is no diagnostic (D-S1-3, M4T06S1-103).
    assert!(is_diagnostic(&pass[11]));
    assert!(!is_diagnostic(&fail[10]));
    assert!(!is_diagnostic(&fail[3]));
    assert!(!is_diagnostic(
        &f13_with_summaries(&[(7, "UI_UNKNOWN_EVENT: issue.opened")])[6]
    ));
}

/// AC-013-04 (D-S1-3, M4T06S1-103): whether a block is a diagnostic is decided by its authoritative kind through
/// hoh-core's kind registry (the predicate the host writes `UI_UNKNOWN_EVENT` by), never by its summary text. Model
/// output relayed as the summary of a known `public.message` or `issue.opened` cannot make a diagnostic, and the
/// unknown kind 12 is still exactly one, whatever its summary says.
#[test]
fn test_013_04_timeline_fold_a_diagnostic_is_the_kind_never_the_summary() {
    let pass = f13();
    let forged = f13_with_summaries(&[
        (3, "UI_UNKNOWN_EVENT: public.message from the model"),
        (7, "UI_UNKNOWN_EVENT: issue.opened"),
        (11, "UI_UNKNOWN_EVENT"),
        (12, "the host's display text, whatever it is"),
    ]);
    assert_eq!(forged[2].kind, "public.message");
    assert_eq!(forged[6].kind, "issue.opened");
    assert!(!is_diagnostic(&forged[2]), "a known public.message");
    assert!(!is_diagnostic(&forged[6]), "a known issue.opened");
    assert!(!is_diagnostic(&forged[10]), "a known public.message");
    assert!(is_diagnostic(&forged[11]), "the unknown kind 12");
    for blocks in [&pass, &forged] {
        let fold = fold_with(blocks, &[(1..=12).collect()], &|_| (None, None));
        assert_eq!(seqs(fold.diagnostics()), vec![12], "12 is exactly one");
    }
}

/// Facts (`stale`, `orphan`, `broken`) as the trace derives them: only `trace::evidence_facts` (and
/// `trace::result_facts`) build a ChainFacts outside the trace module (DC-T06S2c item 3), so each combination comes from
/// an evidence row whose chain has exactly those facts, checked through the accessors.
fn facts(stale: bool, orphan: bool, broken: bool) -> hoh_core::trace::ChainFacts {
    use hoh_core::trace::{Binding, EvidenceChain, evidence_facts};
    // Stale: its result is of revision 1 (the run's is 2); orphan: a PASS on a candidate that is not the current one;
    // broken: its outcome is FAIL.
    let results: &[(i64, &str)] = match (stale, orphan) {
        (true, true) => &[(1, "PASS")],
        (true, false) => &[(1, "FAIL")],
        (false, true) => &[(2, "PASS")],
        (false, false) => &[],
    };
    let facts = evidence_facts(&EvidenceChain {
        binding: Binding {
            revision: Some(2),
            candidate_state: Some("FROZEN"),
            current: !orphan,
        },
        outcome: if broken { "FAIL" } else { "PASS" },
        artifact: true,
        results,
    });
    assert_eq!(
        (facts.stale(), facts.orphan(), facts.broken()),
        (stale, orphan, broken),
        "the chain has the wanted facts"
    );
    facts
}

#[test]
fn s2_trace_label_agrees_with_core() {
    let facts = facts(false, true, true);
    assert_eq!(
        super::trace_label(facts),
        hoh_core::trace::TraceLabel::Orphan,
        "orphan wins over broken"
    );
    assert_eq!(super::trace_label(facts), hoh_core::trace::label(facts));
    assert!(!super::trace_label(facts).counts_as_accepted());
}

/// M4T06S2-104: every (stale, orphan, broken) combination has the one label of AC-013-03's priority
/// (stale > orphan > broken > current), written out here so a change to the shared classifier cannot pass by
/// changing both sides; the client's answer is core's answer.
#[test]
fn s2_fix1_trace_label_all_eight_combinations() {
    use hoh_core::trace::TraceLabel;
    let table = [
        (false, false, false, TraceLabel::Current),
        (false, false, true, TraceLabel::Broken),
        (false, true, false, TraceLabel::Orphan),
        (false, true, true, TraceLabel::Orphan),
        (true, false, false, TraceLabel::Stale),
        (true, false, true, TraceLabel::Stale),
        (true, true, false, TraceLabel::Stale),
        (true, true, true, TraceLabel::Stale),
    ];
    for (stale, orphan, broken, want) in table {
        let facts = facts(stale, orphan, broken);
        let got = super::trace_label(facts);
        assert_eq!(got, want, "stale={stale} orphan={orphan} broken={broken}");
        assert_eq!(got, hoh_core::trace::label(facts));
        assert_eq!(got.counts_as_accepted(), want == TraceLabel::Current);
    }
}
