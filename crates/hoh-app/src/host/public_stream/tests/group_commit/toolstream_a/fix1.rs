//! REQ-011 AC-011-05. Synthetic parts, real writer, drain and end transaction.
use super::super::super::super::{end_gap, store_one};
use super::*;
use hoh_core::persistence::WritePoint;
use hoh_core::public_output::NativeHit;

pub(super) fn withheld(block: &str, n: u64) -> PublicPart {
    let mut gap = piece(block, n, 0, "");
    gap.kind = PublicKind::Gap;
    gap.stream = "stderr".into();
    gap.activity = Some("native_tool_output_line_withheld".into());
    gap.withheld_bytes = Some(307_201);
    gap
}

fn assert_downgraded(store: &Store, last: &PublicPart, loss: &Loss) {
    assert_eq!(
        (
            row(store, last)["complete"].as_bool(),
            loss.summary().downgraded
        ),
        (Some(false), 1),
        "stored completion and diagnostic count"
    );
}

pub(super) async fn store_first(store: &Store, receiver: &mut Receiver) {
    let first = receiver.recv().await.expect("first");
    store_one(store, receiver, "a", 1, "p", "r", first).await;
}

/// P2: no stream entry exists when the gap commits. Another block still has a valid prefix.
#[tokio::test]
async fn test_011_05_gap_before_first_body_breaks_even_future_streams() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let gap = withheld("x", 1);
    let last = end("x", 3, 4);
    let other = end("y", 2, 4);
    let loss = drain(
        &store,
        vec![
            gap.clone(),
            piece("x", 2, 0, "tail"),
            piece("y", 1, 0, "good"),
            other.clone(),
            last.clone(),
        ],
        1,
    )
    .await;
    assert_eq!(row(&store, &gap)["withheld_bytes"], 307_201);
    assert_eq!(row(&store, &other)["complete"], true);
    assert_downgraded(&store, &last, &loss);
}

/// P3: a queued gap and end both reach takeover, with or without a reconciliation answer.
async fn hand_over_gap(reconcile: bool) {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let shared = shared_store(store, dir.path().to_path_buf());
    let gap = withheld("x", 2);
    let last = end("x", 3, 4);
    let mut receiver = queue([piece("x", 1, 0, "body"), gap.clone(), last.clone()]).await;
    store_first(&shared.store, &mut receiver).await;
    let loss = receiver.loss.clone();
    let mut drain = drain_of(tokio::spawn(std::future::pending()), loss.clone());
    drain.shared = Some(shared.clone());
    let cut = if reconcile {
        drain
            .finish_within(Some(&shared.store), Duration::ZERO, Duration::from_secs(5))
            .await
            .expect("interrupted")
    } else {
        drop(drain);
        end_gap("cut", &loss.summary(), None)
    };
    assert_eq!(cut.unrecorded_upper_bound, None);
    assert_eq!((cut.unrecorded_parts, cut.dropped_bytes), (2, 0));
    assert_eq!(shared.store.debug_unwritten_public_count("a"), 2);
    takeover(&shared.store, cut).await;
    assert_eq!(
        row(&shared.store, &gap)["reason"],
        "native_tool_output_line_withheld"
    );
    assert_downgraded(&shared.store, &last, &loss);
    assert_eq!(loss.unsettled_facts().len(), 2);
    assert_eq!(loss.summary().downgraded, 1, "repeat handover");
}

#[tokio::test]
async fn test_011_05_uncommitted_gap_breaks_reconciled_handover() {
    hand_over_gap(true).await;
}

#[tokio::test]
async fn test_011_05_queued_gap_breaks_direct_handover() {
    hand_over_gap(false).await;
}

/// P4: a fault refuses the gap at store_one. Only the end transaction can write it.
#[tokio::test]
async fn test_011_05_refused_gap_breaks_block_before_takeover() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, FailBody::nth(2)).await;
    let gap = withheld("x", 2);
    let last = end("x", 3, 4);
    let loss = drain(
        &store,
        vec![piece("x", 1, 0, "body"), gap.clone(), last.clone()],
        1,
    )
    .await;
    let summary = loss.summary();
    assert_eq!((summary.unrecorded, summary.bytes), (1, 0));
    assert_eq!(loss.unsettled_facts(), std::slice::from_ref(&gap));
    store.keep_unwritten_public("a", 1, loss.unsettled_facts());
    takeover(&store, end_gap("cut", &summary, None)).await;
    assert_eq!(row(&store, &gap)["withheld_bytes"], 307_201);
    assert_downgraded(&store, &last, &loss);
}

#[tokio::test]
async fn test_011_05_cancelled_gap_ticket_breaks_block_before_the_next_send() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let (publisher, mut receiver) = open_channel();
    publisher
        .send(piece("x", 1, 0, "body"))
        .await
        .expect("body");
    store_first(&store, &mut receiver).await;
    publisher
        .send(message("full", &"a".repeat(1 << 20)))
        .await
        .expect("full");
    {
        let send = publisher.send(withheld("x", 2));
        tokio::pin!(send);
        tokio::select! {
            biased;
            result = &mut send => panic!("gap must wait for a permit: {result:?}"),
            () = std::future::ready(()) => {}
        }
    }
    store_first(&store, &mut receiver).await;
    let last = end("x", 3, 4);
    publisher.send(last.clone()).await.expect("end");
    store_first(&store, &mut receiver).await;
    let loss = publisher.loss();
    assert_eq!((loss.summary().unrecorded, loss.summary().bytes), (1, 0));
    assert_downgraded(&store, &last, &loss);
}

/// P5 and OWN_M6: only the disqualifying part and end are waiting in the second batch.
async fn cross_stream_batch(prior: bool) {
    let dir = tempfile::tempdir().expect("dir");
    let hooks = Arc::new(PublicJobs::new());
    let (store, _) = open_store(&dir, hooks.clone()).await;
    let gap = withheld("x", 2);
    let mut queued = gap.clone();
    if prior {
        store.record_public("a", 1, &gap).await.expect("prior gap");
        queued = piece("x", 2, 0, "err");
        queued.stream = "stderr".into();
    }
    let last = end("x", 3, 4);
    let mut receiver = queue([piece("x", 1, 0, "body"), queued, last.clone()]).await;
    store_first(&store, &mut receiver).await;
    hooks.names.lock().expect("jobs").clear();
    drain_limited(&store, &mut receiver, "a", 1, "p", "r", 8, 1 << 20)
        .await
        .expect("drain");
    assert_eq!(row(&store, &gap)["stream"], "stderr");
    assert_downgraded(&store, &last, &receiver.loss);
    assert_eq!(*hooks.names.lock().expect("jobs"), ["Public", "Public"]);
}

#[tokio::test]
async fn test_011_05_prior_gap_on_another_stream_settles_before_end() {
    cross_stream_batch(true).await;
}

#[tokio::test]
async fn test_011_05_stash_end_after_stderr_gap_in_one_batch() {
    cross_stream_batch(false).await;
}

#[tokio::test]
async fn test_011_05_prior_gap_breaks_its_stored_block_before_any_body() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let gap = withheld("x", 1);
    store.record_public("a", 1, &gap).await.expect("prior");
    let mut collision = piece("x", 1, 0, "err");
    collision.block_key = "tool/different".into();
    let last = end("x", 3, 4);
    let loss = drain(
        &store,
        vec![collision, piece("x", 2, 0, "tail"), last.clone()],
        1,
    )
    .await;
    assert_downgraded(&store, &last, &loss);
}

#[tokio::test]
async fn test_011_05_gap_budget_never_revives_the_first_or_overflowing_block() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let (publisher, mut receiver) = open_channel();
    for i in 0..257 {
        publisher
            .send(withheld(&i.to_string(), 1))
            .await
            .expect("gap");
        store_first(&store, &mut receiver).await;
    }
    for block in ["0", "256"] {
        publisher
            .send(piece(block, 2, 0, "tail"))
            .await
            .expect("body");
        store_first(&store, &mut receiver).await;
        publisher.send(end(block, 3, 4)).await.expect("end");
        store_first(&store, &mut receiver).await;
    }
    for block in ["0", "256"] {
        assert_eq!(row(&store, &end(block, 3, 4))["complete"], false, "{block}");
    }
    assert_eq!(receiver.loss.summary().downgraded, 2);
}

/// Stop the writer after SQLite COMMIT but before the reply is sent. A dropped sender
/// also frees the writer if the test fails while paused.
#[derive(Debug)]
struct AfterCommit {
    reached: tokio::sync::Notify,
    resume: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl AfterCommit {
    fn gate() -> (Arc<Self>, std::sync::mpsc::Sender<()>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (
            Arc::new(Self {
                reached: Default::default(),
                resume: Mutex::new(rx),
            }),
            tx,
        )
    }

    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.reached.notified())
            .await
            .expect("writer did not reach Committed");
    }
}

impl FaultHooks for AfterCommit {
    fn at(&self, job: &'static str, point: WritePoint) {
        if matches!(job, "Public" | "PublicGroup") && point == WritePoint::Committed {
            self.reached.notify_one();
            let _ = self
                .resume
                .lock()
                .expect("gate")
                .recv_timeout(Duration::from_secs(20));
        }
    }
}

/// P6: the drain dies before the writer can reply. Reconciliation is the only
/// path that can now prove the prefix and make the end eligible for takeover.
#[tokio::test]
async fn test_011_05_abort_after_commit_rebuilds_queued_body_from_sql() {
    let dir = tempfile::tempdir().expect("dir");
    let (gate, release) = AfterCommit::gate();
    let (store, _) = open_store(&dir, gate.clone()).await;
    let shared = shared_store(store, dir.path().to_path_buf());
    let first = piece("x", 1, 0, "body");
    let last = end("x", 2, 4);
    let mut receiver = queue([first.clone(), last.clone()]).await;
    let loss = receiver.loss.clone();
    let worker = shared.clone();
    let task = tokio::spawn(async move {
        drain_limited(&worker.store, &mut receiver, "a", 1, "p", "r", 1, 1 << 20).await
    });
    gate.entered().await;
    assert_eq!(row(&shared.store, &first)["text"], "body");
    task.abort();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("drain aborted");
    assert_eq!(loss.unsettled_native().len(), 2);
    assert_eq!(loss.summary().bytes, 4);
    release.send(()).expect("release");
    let mut drain = drain_of(task, loss.clone());
    drain.shared = Some(shared.clone());
    let cut = drain
        .finish_within(
            Some(&shared.store),
            Duration::from_secs(1),
            Duration::from_secs(5),
        )
        .await
        .expect("lost drain");
    assert_eq!(cut.unrecorded_upper_bound, None);
    assert_eq!((cut.unrecorded_parts, cut.dropped_bytes), (1, 0));
    assert_eq!(
        loss.unsettled_native(),
        [(
            last.native_stream.clone(),
            last.native_item_id.clone(),
            last.part
        )]
    );
    assert_eq!(shared.store.debug_unwritten_public_count("a"), 1);
    takeover(&shared.store, cut).await;
    assert_eq!(row(&shared.store, &last)["complete"], true);
    assert_eq!(loss.summary().downgraded, 0);
}

/// A7(b) in isolation: the durable body is absent from the queue as well as
/// the ledger. A successful answer about the end cannot prove that body.
#[tokio::test]
async fn test_011_05_missing_body_reply_downgrades_once_despite_answered_reconciliation() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let shared = shared_store(store, dir.path().to_path_buf());
    let first = piece("x", 1, 0, "body");
    shared
        .store
        .record_public("a", 1, &first)
        .await
        .expect("stored");
    assert_eq!(row(&shared.store, &first)["text"], "body");
    let last = end("x", 2, 4);
    let loss = queue([last.clone()]).await.loss;
    let mut drain = drain_of(tokio::spawn(std::future::pending()), loss.clone());
    drain.shared = Some(shared.clone());
    let cut = drain
        .finish_within(Some(&shared.store), Duration::ZERO, Duration::from_secs(5))
        .await
        .expect("cut");
    assert_eq!(cut.unrecorded_upper_bound, None);
    assert_eq!((cut.unrecorded_parts, cut.dropped_bytes), (1, 0));
    assert_eq!(loss.summary().downgraded, 1);
    assert!(!loss.unsettled_facts()[0].complete);
    takeover(&shared.store, cut).await;
    assert_downgraded(&shared.store, &last, &loss);
}

/// TSA-R-151: replay the actual matching row with only its byte count changed.
#[tokio::test]
async fn test_011_05_wrong_row_length_alone_breaks_prefix() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let first = piece("x", 1, 0, "body");
    let last = end("x", 2, 4);
    let hit = store.record_public("a", 1, &first).await.expect("stored");
    let mut wrong = hit.row().clone();
    assert_eq!(wrong.bytes, Some(4));
    wrong.bytes = Some(3);
    let mut receiver = queue([first, last.clone()]).await;
    let _first = receiver.recv().await.expect("body");
    receiver.loss.committed("a", &NativeHit::Prior(wrong));
    store_first(&store, &mut receiver).await;
    assert_downgraded(&store, &last, &receiver.loss);
}

/// TSA-R-152: byte coordinates for the segment, including the non-ASCII suffix.
#[tokio::test]
async fn test_011_05_segment_refs_supply_the_entire_committed_prefix() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let text = format!("{}中", "a".repeat(16 * 1024));
    let first = piece("x", 1, 0, &text);
    let last = end("x", 2, text.len() as u64);
    let loss = drain(&store, vec![first.clone(), last.clone()], 8).await;
    let payload = row(&store, &first);
    assert!(payload.get("text").is_none());
    let refs = payload["refs"].as_array().expect("segmented");
    let total: u64 = refs
        .iter()
        .map(|r| r["bytes"].as_u64().expect("bytes"))
        .sum();
    assert_eq!(total, last.first_offset);
    assert_eq!(row(&store, &last)["complete"], true);
    assert_eq!(loss.summary().downgraded, 0);
}

/// The borrowed API must still be pending at the writer's post-commit barrier.
/// Check both job shapes against a separate SQLite reader while paused.
#[tokio::test]
async fn test_011_05_public_reply_waits_for_commit_and_returns_the_committed_rows() {
    for group in [false, true] {
        let dir = tempfile::tempdir().expect("dir");
        let (gate, release) = AfterCommit::gate();
        let (store, path) = open_store(&dir, gate.clone()).await;
        let first = piece("x", 1, 0, "first");
        let second = piece("y", 1, 0, "second");
        let write = async {
            if group {
                store
                    .record_public_group("a", 1, vec![&first, &second])
                    .await
            } else {
                store
                    .record_public("a", 1, &first)
                    .await
                    .map(|hit| vec![hit])
            }
        };
        tokio::pin!(write);
        tokio::select! {
            biased;
            reply = &mut write => panic!("reply before commit barrier: {reply:?}"),
            () = gate.entered() => {}
        }
        let count = if group { 2 } else { 1 };
        assert_eq!(
            hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count"),
            count
        );
        release.send(()).expect("release");
        let hits = write.await.expect("writer reply");
        assert_eq!(hits.len() as i64, count);
        let keys = [&first, &second]
            .into_iter()
            .take(hits.len())
            .map(|p| (p.native_stream.clone(), p.native_item_id.clone(), p.part))
            .collect();
        let committed = store.committed_public_parts("a", keys).await.expect("rows");
        assert_eq!(committed.len(), hits.len());
        for (hit, stored) in hits.iter().zip(committed) {
            assert_eq!(hit, &NativeHit::Fresh(stored.row));
        }
    }
}

/// Matching only the declared keys cannot catch this dependency. The writer
/// checks the stored block even when the replay declares a different one.
#[tokio::test]
async fn test_011_05_prior_gap_hidden_by_a_different_block_in_the_batch() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let gap = withheld("x", 2);
    store.record_public("a", 1, &gap).await.expect("prior");
    let mut collision = piece("x", 2, 0, "err");
    collision.block_key = "tool/different".into();
    let last = end("x", 3, 4);
    let mut receiver = queue([piece("x", 1, 0, "body"), collision, last.clone()]).await;
    store_first(&store, &mut receiver).await;
    drain_limited(&store, &mut receiver, "a", 1, "p", "r", 8, 1 << 20)
        .await
        .expect("drain");
    assert_eq!(row(&store, &gap)["stream"], "stderr");
    assert_downgraded(&store, &last, &receiver.loss);
}

/// A replay of a different fact swallowed the requested gap. Losing it
/// must still break the declared block, even without a public.gap row.
#[tokio::test]
async fn test_011_05_gap_replaced_by_prior_body_breaks_its_declared_block() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let mut prior = piece("x", 2, 0, "prior");
    prior.block_key = "tool/other".into();
    store.record_public("a", 1, &prior).await.expect("prior");
    let last = end("x", 3, 4);
    let loss = drain(
        &store,
        vec![piece("x", 1, 0, "body"), withheld("x", 2), last.clone()],
        1,
    )
    .await;
    assert_eq!(row(&store, &prior)["text"], "prior");
    assert_downgraded(&store, &last, &loss);
}

/// A storage-error gap was committed in place of a body on a different stream.
#[tokio::test]
async fn test_011_05_storage_error_gap_breaks_future_streams() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, FailBody::nth(1)).await;
    let mut lost = piece("x", 1, 0, "err");
    lost.stream = "stderr".into();
    let last = end("x", 3, 4);
    let loss = drain(
        &store,
        vec![lost, piece("x", 2, 0, "body"), last.clone()],
        1,
    )
    .await;
    assert_eq!((loss.summary().dropped, loss.summary().bytes), (1, 3));
    assert_downgraded(&store, &last, &loss);
}
