//! M4-T05 BR-9/10 (TEST-011-05). Synthetic native parts, real drain and store.
use super::*;
use hoh_agents::public_stream::{Loss, Receiver};
use hoh_core::public_output::PublicEndGap;
use serde_json::Value;
use std::time::Duration;

fn piece(block: &str, n: u64, start: u64, text: &str) -> PublicPart {
    let mut p = message(&format!("item/completed/{block}"), text);
    p.kind = PublicKind::ToolEnd;
    p.block_key = format!("tool/{block}");
    p.part = n;
    p.first_offset = start;
    p
}

fn end(block: &str, n: u64, start: u64) -> PublicPart {
    let mut part = piece(block, n, start, "");
    part.complete = true;
    part
}

async fn queue(parts: impl IntoIterator<Item = PublicPart>) -> Receiver {
    let (publisher, receiver) = open_channel();
    for part in parts {
        publisher.send(part).await.expect("queued");
    }
    receiver
}

async fn drain(store: &Store, parts: Vec<PublicPart>, limit: usize) -> Loss {
    let mut receiver = queue(parts).await;
    drain_limited(store, &mut receiver, "a", 1, "p", "r", limit, 1 << 20)
        .await
        .expect("drain");
    receiver.loss
}

// Read persisted event payloads, never the pending part or the writer's reply.
fn row(store: &Store, part: &PublicPart) -> Value {
    let mut rows = store
        .reader()
        .expect("reader")
        .events("r")
        .expect("events")
        .into_iter()
        .filter(|(_, p)| {
            p["native_stream"] == part.native_stream
                && p["native_item_id"] == part.native_item_id
                && p["part"] == part.part
        });
    let (kind, payload) = rows.next().expect("stored part");
    assert!(
        rows.next().is_none(),
        "a native occurrence was stored twice"
    );
    assert_eq!(kind, part.kind.event_kind());
    payload
}

// Roll a batch back and refuse exactly the nth single-part commit. Gap commits still work.
#[derive(Debug)]
struct FailBody {
    job: Mutex<&'static str>,
    remaining: AtomicUsize,
}

impl FailBody {
    fn nth(n: usize) -> Arc<Self> {
        Arc::new(Self {
            job: Mutex::new(""),
            remaining: AtomicUsize::new(n),
        })
    }
}

impl FaultHooks for FailBody {
    fn before_job(&self, job: &'static str) {
        *self.job.lock().expect("job") = job;
    }

    fn before_commit(&self) -> Result<(), PersistError> {
        let job = *self.job.lock().expect("job");
        if job == "PublicGroup"
            || (job == "Public"
                && self
                    .remaining
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    == Ok(1))
        {
            return Err(PersistError::Full("injected body failure".into()));
        }
        Ok(())
    }
}

/// A1 Red: a non-Busy refusal leaves a gap, yet the next end says complete.
#[tokio::test]
async fn test_011_05_a_complete_part_after_a_lost_body_of_its_block_is_stored_incomplete() {
    let mut got = Vec::new();
    for kind in [PublicKind::ToolEnd, PublicKind::Message] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, FailBody::nth(1)).await;
        let mut body = piece("x", 1, 0, "body");
        let mut last = end("x", 2, 4);
        body.kind = kind;
        last.kind = kind;
        let loss = drain(&store, vec![body, last.clone()], 1).await;
        assert_eq!((loss.summary().dropped, loss.summary().bytes), (1, 4));
        got.push(row(&store, &last)["complete"].clone());
    }
    assert_eq!(
        got,
        [false, false],
        "ToolEnd and Message after a dropped body"
    );
}

/// A2 Red: a prior native key is not proof that this body's bytes were stored.
#[tokio::test]
async fn test_011_05_a_prior_native_key_hit_in_another_block_breaks_coverage() {
    let mut got = Vec::new();
    for mismatch in ["block", "sha", "kind", "stream", "offset"] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
        let mut body = piece("c", 1, 0, "abc");
        body.native_stream = "S".into();
        let mut prior = body.clone();
        match mismatch {
            "block" => prior.block_key = "tool/other".into(),
            "sha" => prior.text = "xyz".into(),
            "kind" => prior.kind = PublicKind::Message,
            "stream" => prior.stream = "stderr".into(),
            "offset" => prior.first_offset = 1,
            _ => unreachable!(),
        }
        store.record_public("a", 1, prior).await.expect("prior");
        let mut last = end("c", 2, 3);
        last.native_stream = "S".into();
        // Both the prior hit and the end take the grouped path.
        drain(
            &store,
            vec![
                body,
                message("left", "a"),
                last.clone(),
                message("right", "b"),
            ],
            8,
        )
        .await;
        got.push(row(&store, &last)["complete"].clone());
    }
    assert_eq!(got, [false; 5], "block, sha, kind, stream, offset");
}

/// A3 Guard (R-400): prior hits at the frontier and fully inside the prefix are idempotent.
#[tokio::test]
async fn test_011_05_a_replayed_identical_part_keeps_its_block_complete() {
    for limit in [1, 8] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
        let mut parts = Vec::new();
        let mut ends = Vec::new();
        for block in ["repeat", "prior", "inside"] {
            let first = piece(block, 1, 0, "中");
            if block == "prior" {
                store
                    .record_public("a", 1, first.clone())
                    .await
                    .expect("prior");
            } else {
                parts.push(first.clone());
            }
            if block == "inside" {
                parts.push(piece(block, 2, 3, "d"));
            }
            parts.push(first);
            let mut last = if block == "inside" {
                end(block, 3, 4)
            } else {
                end(block, 2, 3)
            };
            last.text = "tail".into();
            parts.push(last.clone());
            ends.push(last);
        }
        let loss = drain(&store, parts, limit).await;
        assert_eq!(loss.summary().unrecorded, 0);
        for last in ends {
            assert_eq!(row(&store, &last)["complete"], true, "{}", last.block_key);
        }
    }
}

/// A4 Red: the first published body alone cannot prove the missing prefix.
#[tokio::test]
async fn test_011_05_a_missing_first_body_downgrades_the_end() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let last = end("x", 3, 200);
    let loss = drain(
        &store,
        vec![piece("x", 2, 100, &"x".repeat(100)), last.clone()],
        8,
    )
    .await;
    assert_eq!(loss.summary().bytes, 0);
    assert_eq!(row(&store, &last)["complete"], false);
}

/// A5 Red: [200,300) does not repair the lost [100,200). Also exercise a hole without a drop notification.
#[tokio::test]
async fn test_011_05_a_hole_downgrades_the_end() {
    let mut got = Vec::new();
    for dropped in [true, false] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, FailBody::nth(if dropped { 2 } else { 99 })).await;
        let mut bodies: Vec<_> = (0..3)
            .filter(|i| *i != 1 || dropped)
            .map(|i| piece("x", i, i * 100, &"a".repeat(100)))
            .collect();
        let last = end("x", 3, 300);
        bodies.push(last.clone());
        let loss = drain(&store, bodies, 8).await;
        assert_eq!(loss.summary().dropped, u64::from(dropped));
        assert_eq!(row(&store, &piece("x", 2, 200, ""))["first_offset"], 200);
        got.push(row(&store, &last)["complete"].clone());
    }
    assert_eq!(got, [false, false], "dropped or missing");
}

async fn takeover(store: &Store, gap: PublicEndGap) -> Value {
    let reason = gap.reason.clone();
    store
        .runner_finished(
            "a",
            hoh_core::persistence::Ending {
                success: false,
                detail: "PROTOCOL_INCOMPLETE".into(),
                class: hoh_core::retry::FailureClass::Decision,
                at: hoh_core::time::parse_rfc3339("2026-12-07T00:00:01Z").expect("time"),
                draw: 0,
                observed: hoh_core::persistence::Observed {
                    public_end_gap: Some(gap),
                    ..Default::default()
                },
                unknown_effect: false,
            },
        )
        .await
        .expect("attempt ends");
    store
        .reader()
        .expect("reader")
        .events("r")
        .expect("events")
        .into_iter()
        .find(|(kind, p)| kind == "public.gap" && p["reason"] == reason)
        .expect("end gap")
        .1
}

/// A6 Red: cancel the polled send while its byte permit is unavailable. The ticket leaves no queued body.
#[tokio::test]
async fn test_011_05_a_cancelled_ticket_downgrades_the_end() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let shared = shared_store(store, dir.path().to_path_buf());
    let (publisher, mut receiver) = open_channel();
    publisher
        .send(message("full", &"a".repeat(1 << 20)))
        .await
        .expect("fills byte budget");
    {
        let send = publisher.send(piece("x", 1, 0, "abcd"));
        tokio::pin!(send);
        tokio::select! {
            biased;
            res = &mut send => panic!("expected backpressure, got {res:?}"),
            () = std::future::ready(()) => {}
        }
    }
    let first = receiver.recv().await.expect("filler");
    super::super::super::store_one(&shared.store, &mut receiver, "a", 1, "p", "r", first).await;
    let last = end("x", 2, 4);
    publisher.send(last.clone()).await.expect("queued");
    let loss = publisher.loss();
    assert_eq!(loss.unsettled_native().len(), 1);
    let mut drain = drain_of(tokio::spawn(std::future::pending()), loss.clone());
    drain.shared = Some(shared.clone());
    drop(drain);
    assert_eq!(shared.store.debug_unwritten_public_count("a"), 1);
    let handed = loss.unsettled_facts();
    assert_eq!(handed.len(), 1);
    let gap = takeover(
        &shared.store,
        super::super::super::end_gap("cut", &loss.summary(), None),
    )
    .await;
    assert_eq!(
        (
            gap["unrecorded_parts"].as_u64(),
            gap["dropped_bytes"].as_u64()
        ),
        (Some(1), Some(4))
    );
    assert_eq!(
        (
            handed[0].complete,
            row(&shared.store, &last)["complete"].as_bool()
        ),
        (false, Some(false))
    );
}

/// A7 Red: even an apparently sufficient prefix cannot authorize handover after reconciliation times out.
#[tokio::test]
async fn test_011_05_an_interrupted_reconciliation_downgrades_handed_over_ends() {
    let mut got = Vec::new();
    for reply_lost in [false, true] {
        let dir = tempfile::tempdir().expect("dir");
        let gate = Arc::new(WriterGate::default());
        let (store, _) = open_store(&dir, gate.clone()).await;
        let shared = shared_store(store, dir.path().to_path_buf());
        let (publisher, mut receiver) = open_channel();
        let first = piece("x", 1, 0, "body");
        if reply_lost {
            // The write is durable but its result never reaches Loss. Only the completion awaits handover.
            shared
                .store
                .record_public("a", 1, first.clone())
                .await
                .expect("stored");
        } else {
            publisher.send(first.clone()).await.expect("body");
            let pending = receiver.recv().await.expect("body");
            super::super::super::store_one(&shared.store, &mut receiver, "a", 1, "p", "r", pending)
                .await;
        }
        assert_eq!(row(&shared.store, &first)["text"], "body");
        let last = end("x", 2, 4);
        publisher.send(last.clone()).await.expect("end");
        let blocker = shared.clone();
        let hold =
            tokio::spawn(async move { blocker.store.committed_public_parts("a", vec![]).await });
        gate.entered().await;
        let mut drain = drain_of(tokio::spawn(std::future::pending()), publisher.loss());
        drain.shared = Some(shared.clone());
        let gap = drain
            .finish_within(
                Some(&shared.store),
                Duration::ZERO,
                Duration::from_millis(30),
            )
            .await;
        gate.open();
        hold.await.expect("hold").expect("release");
        let gap = gap.expect("interrupted");
        assert_eq!(
            gap.unrecorded_upper_bound.as_deref(),
            Some("reconciliation_deadline_passed")
        );
        assert_eq!(gap.unrecorded_parts, 1);
        assert_eq!(shared.store.debug_unwritten_public_count("a"), 1);
        takeover(&shared.store, gap).await;
        got.push(row(&shared.store, &last)["complete"].clone());
    }
    assert_eq!(got, [false, false], "no answer, lost reply");
}

/// A8 Red for X, Guard for Y: split exactly when a preceding body is needed.
#[tokio::test]
async fn test_011_05_a_completion_is_never_grouped_behind_an_earlier_body_of_its_block() {
    let mut jobs = Vec::new();
    for block in ["y", "x"] {
        let dir = tempfile::tempdir().expect("dir");
        let hooks = Arc::new(PublicJobs::new());
        let (store, _) = open_store(&dir, hooks.clone()).await;
        drain(&store, vec![piece(block, 1, 0, "a"), end("x", 2, 1)], 8).await;
        jobs.push(hooks.names.lock().expect("jobs").clone());
    }
    assert_eq!(jobs, [vec!["PublicGroup"], vec!["Public", "Public"]]);
}

/// A9 Red: a failed body followed by an abandoned completion. Read the event after withheld(), once.
#[tokio::test]
async fn test_011_05_end_takeover_rows_read_back_incomplete() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, FailBody::nth(1)).await;
    let shared = shared_store(store, dir.path().to_path_buf());
    let last = end("x", 2, 4);
    let mut receiver = queue([piece("x", 1, 0, "lost"), last.clone()]).await;
    let pending = receiver.recv().await.expect("body");
    super::super::super::store_one(&shared.store, &mut receiver, "a", 1, "p", "r", pending).await;
    let loss = receiver.loss.clone();
    assert_eq!(loss.summary().dropped, 1);
    let mut drain = drain_of(tokio::spawn(std::future::pending()), loss.clone());
    drain.shared = Some(shared.clone());
    drop(drain);
    assert_eq!(shared.store.debug_unwritten_public_count("a"), 1);
    let gap = takeover(
        &shared.store,
        super::super::super::end_gap("cut", &loss.summary(), None),
    )
    .await;
    assert_eq!(gap["unrecorded_parts"], 0);
    assert!(gap.get("facts_evicted").is_none());
    assert_eq!(row(&shared.store, &last)["complete"], false);
}

/// A10 Red for eviction and oversize keys. Guard for exempt parts (R-202).
#[tokio::test]
async fn test_011_05_coverage_budget_and_scope() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let mut notice = end("replace", 1, 100);
    notice.kind = PublicKind::Message;
    notice.activity = Some("final_answer_replaced".into());
    notice.text = "replacement".into();
    let mut blocked = notice.clone();
    blocked.native_item_id = "blocked".into();
    blocked.activity = Some("final_answer_blocked".into());
    let mut diagnostic = end("diagnostic", 1, 100);
    diagnostic.kind = PublicKind::Diagnostic;
    let mut gap = end("gap", 1, 100);
    gap.kind = PublicKind::Gap;
    gap.complete = false;
    let mut activity = end("activity", 1, 100);
    activity.kind = PublicKind::Activity;
    let mut usage = end("usage", 1, 100);
    usage.kind = PublicKind::Activity;
    usage.usage = Some(hoh_core::public_output::PublicUsage {
        total_tokens: Some(42),
        ..Default::default()
    });
    let controls = vec![
        notice,
        blocked,
        diagnostic,
        gap,
        usage,
        activity,
        end("whole", 1, 0),
    ];
    drain(&store, controls.clone(), 8).await;
    for part in controls {
        assert_eq!(
            row(&store, &part)["complete"],
            part.complete,
            "{}",
            part.block_key
        );
    }

    let (publisher, mut receiver) = open_channel();
    let sending = async move {
        for i in 0..256 {
            publisher
                .send(piece(&i.to_string(), 1, 0, "a"))
                .await
                .expect("body");
        }
        // Touch the oldest key: #1, not #0, must go.
        publisher.send(piece("0", 2, 1, "b")).await.expect("touch");
        publisher
            .send(piece("256", 1, 0, "a"))
            .await
            .expect("overflow");
        for part in [end("1", 2, 1), end("0", 3, 2), end("256", 2, 1)] {
            publisher.send(part).await.expect("end");
        }
    };
    let (_, result) = tokio::join!(
        sending,
        drain_received(&store, &mut receiver, "a", 1, "p", "r")
    );
    result.expect("drain");
    let mut got = Vec::new();
    for part in [end("1", 2, 1), end("0", 3, 2), end("256", 2, 1)] {
        got.push(row(&store, &part)["complete"].clone());
    }
    for bytes in [512, 513] {
        let mut first = piece(&format!("size-{bytes}"), 1, 0, "a");
        first.block_key = "k".repeat(bytes - first.native_stream.len() - first.stream.len());
        let mut last = end(&format!("size-{bytes}"), 2, 1);
        last.block_key.clone_from(&first.block_key);
        drain(&store, vec![first, last.clone()], 8).await;
        got.push(row(&store, &last)["complete"].clone());
    }
    assert_eq!(
        got,
        [false, true, true, true, false],
        "LRU, touched, newest, 512, 513"
    );
}

/// A12 New-interface (behavioural partner E3 in slice E). Withheld output is not lost public text.
#[tokio::test]
async fn test_011_05_withheld_bytes_is_persisted_on_a_native_gap_and_never_counted_as_loss() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let mut gap = piece("x", 1, 0, "");
    gap.kind = PublicKind::Gap;
    gap.activity = Some("native_tool_output_line_withheld".into());
    let old = serde_json::to_value(&gap).expect("old gap");
    assert!(old.get("withheld_bytes").is_none());
    assert_eq!(
        serde_json::from_value::<PublicPart>(old).expect("old gap"),
        gap
    );
    gap.withheld_bytes = Some(307_201);
    drain(&store, vec![gap.clone()], 1).await;
    let payload = row(&store, &gap);
    assert_eq!(payload["withheld_bytes"], 307_201);
    assert!(payload.get("dropped_bytes").is_none());
    let (publisher, receiver) = open_channel();
    drop(receiver);
    assert!(publisher.send(gap.clone()).await.is_err());
    let loss = publisher.loss().summary();
    assert_eq!((loss.unrecorded, loss.bytes), (1, 0));
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(EndFactFailure::default())).await;
    let loss = drain(&store, vec![gap], 1).await.summary();
    assert_eq!((loss.unrecorded, loss.bytes), (1, 0));
}

/// A13 Red: reconciliation must inspect the row under the queued native key before releasing the end.
#[tokio::test]
async fn test_011_05_reconciliation_compares_the_committed_row() {
    let mut got = Vec::new();
    for offset in [0, 1] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
        let shared = shared_store(store, dir.path().to_path_buf());
        shared
            .store
            .record_public("a", 1, piece("x", 1, offset, "body"))
            .await
            .expect("committed body");
        let last = end("x", 2, 4);
        let receiver = queue([piece("x", 1, 0, "body"), last.clone()]).await;
        let mut drain = drain_of(tokio::spawn(std::future::pending()), receiver.loss.clone());
        drain.shared = Some(shared.clone());
        let gap = drain
            .finish_within(Some(&shared.store), Duration::ZERO, Duration::from_secs(5))
            .await
            .expect("cut");
        assert_eq!(gap.unrecorded_upper_bound, None);
        assert_eq!(gap.unrecorded_parts, 1);
        assert_eq!(shared.store.debug_unwritten_public_count("a"), 1);
        takeover(&shared.store, gap).await;
        got.push(row(&shared.store, &last)["complete"].clone());
    }
    assert_eq!(got, [true, false], "matching and wrong first_offset");
}

/// A2 New-interface (partner A2): overlapping a covered range is not an idempotent replay. A gap on another stream
/// also breaks the prefix, even when the end offset equals the previous next byte.
#[tokio::test]
async fn test_011_05_partial_replay_and_committed_gap_break_the_prefix() {
    let mut got = Vec::new();
    for gap in [false, true] {
        let dir = tempfile::tempdir().expect("dir");
        let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
        let mut other = piece("x", 2, 2, "cdef");
        if gap {
            other.kind = PublicKind::Gap;
            other.text.clear();
            other.stream = "stderr".into();
        } else {
            use hoh_core::public_output::NativeHit;
            let inserted = store
                .record_public("a", 1, &other)
                .await
                .expect("prior overlap");
            assert!(matches!(inserted, NativeHit::Fresh(_)));
            let replay = store
                .record_public("a", 1, &other)
                .await
                .expect("replayed overlap");
            assert!(matches!(replay, NativeHit::Prior(_)));
            assert_eq!(inserted.row(), replay.row());
        }
        let last = end("x", 3, 4);
        let loss = drain(
            &store,
            vec![piece("x", 1, 0, "abcd"), other, last.clone()],
            8,
        )
        .await;
        assert_eq!(loss.summary().downgraded, 1);
        assert_eq!((loss.summary().unrecorded, loss.summary().bytes), (0, 0));
        got.push(row(&store, &last)["complete"].clone());
    }
    assert_eq!(got, [false, false], "partial prior, committed gap");
}

/// A11 New-interface (partner A11 retained length): overflow stays in the process-end accounting.
#[tokio::test]
async fn test_011_05_evictions_survive_in_the_end_gap() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let (publisher, receiver) = open_channel();
    drop(receiver);
    for n in 1..=5000 {
        assert!(publisher.send(end("evicted", n, 0)).await.is_err());
    }
    let loss = publisher.loss();
    let facts = loss.unsettled_facts();
    assert_eq!(facts.len(), 4096);
    assert!(facts.iter().map(|p| p.part).eq(905..=5000));
    store.keep_unwritten_public("a", 1, facts);
    let gap = super::super::super::end_gap("cut", &loss.summary(), None);
    let payload = takeover(&store, gap).await;
    assert_eq!(payload["facts_evicted"], 904);
    assert_eq!(payload["unrecorded_parts"], 904);
    assert_eq!(payload["dropped_bytes"], 0);
}

/// A6 New-interface (partner A6): a prepared end still cannot overtake a queued body of
/// its block on a different stream if the group is abandoned before commit (FLAKE-25).
#[tokio::test]
async fn test_011_05_preparing_a_batch_preserves_handover_exclusion() {
    let mut other_stream = piece("x", 1, 0, "queued");
    other_stream.stream = "stderr".into();
    let mut receiver = queue([other_stream, end("x", 2, 4)]).await;
    let _body = receiver.recv().await.expect("body");
    let mut completion = receiver.recv().await.expect("completion");
    completion.prepare(&receiver.loss);
    assert!(!completion.part.complete);
    assert!(receiver.loss.unsettled_facts().is_empty());
    assert_eq!(receiver.loss.summary().unrecorded, 2);
    assert_eq!(receiver.loss.summary().downgraded, 1);
}

mod fix1;
mod fix2;
