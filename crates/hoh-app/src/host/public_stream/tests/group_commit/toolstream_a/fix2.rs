//! REQ-011 AC-011-05, DC-T05-TSA-COVER C2. Synthetic parts, real channel, drain and SQLite writer.
use super::super::super::super::store_group;
use super::fix1::{store_first, withheld};
use super::*;
use hoh_agents::public_stream::{Publisher, debug_try_publish};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Committed,
    PriorBefore,
    PriorAfter,
    Before,
    GroupBefore,
    After,
    NextBatch,
    Stashed,
    InChannel,
    Lost,
    Cancelled,
    Fallback,
    PriorFallback,
    Late,
}

#[derive(Debug)]
struct Jobs {
    seen: PublicJobs,
    fail_group: bool,
    failures: AtomicUsize,
}

impl FaultHooks for Jobs {
    fn before_job(&self, job: &'static str) {
        self.seen.before_job(job);
    }

    fn before_commit(&self) -> Result<(), PersistError> {
        if self.fail_group && *self.seen.job.lock().expect("job") == "PublicGroup" {
            self.failures.fetch_add(1, Ordering::SeqCst);
            return Err(PersistError::Full("roll back the group".into()));
        }
        Ok(())
    }
}

// The byte budget is full. try_publish loses the gap before enqueue, whereas
// send creates a ticket, waits for a permit and loses it on cancellation.
async fn lose_gap(publisher: &Publisher, gap: &PublicPart, order: Order) {
    publisher
        .send(message("filler", &"a".repeat((1 << 20) - 1)))
        .await
        .expect("end already reserves one byte");
    if order == Order::Lost {
        debug_try_publish(publisher, gap.clone());
    } else {
        let send = publisher.send(gap.clone());
        tokio::pin!(send);
        tokio::select! {
            biased;
            result = &mut send => panic!("gap must wait: {result:?}"),
            () = std::future::ready(()) => {}
        }
    }
    assert_eq!(
        publisher.loss().unsettled_native().len(),
        2,
        "only end and filler"
    );
    assert_eq!(
        publisher.loss().summary().unrecorded,
        3,
        "gap counted at send"
    );
}

async fn check_order(order: Order, limit: usize) -> bool {
    use Order::*;
    let dir = tempfile::tempdir().expect("dir");
    let hooks = Arc::new(Jobs {
        seen: PublicJobs::new(),
        fail_group: matches!(order, Fallback | PriorFallback),
        failures: AtomicUsize::new(0),
    });
    let (store, _) = open_store(&dir, hooks.clone()).await;
    let (publisher, mut receiver) = open_channel();
    let prior = matches!(order, Committed | PriorBefore | PriorAfter | PriorFallback);
    let before = matches!(order, Before | GroupBefore);
    let body = piece("x", 1, 0, "body");
    let mut last = end("x", if prior || before { 3 } else { 2 }, 4);
    let gap = withheld("x", if prior || before { 2 } else { 3 });
    let mut collision = piece("x", 2, 0, "err");
    collision.block_key = "tool/different".into();
    if prior {
        store.record_public("a", 1, &gap).await.expect("prior");
    }

    publisher.send(body.clone()).await.expect("body");
    // Both reviewer probes use drain_limited on the entire [body, end, gap/collision].
    if !matches!(order, After | PriorAfter) {
        store_first(&store, &mut receiver).await;
    }
    if before {
        publisher.send(gap.clone()).await.expect("before");
    } else if order == PriorBefore {
        publisher
            .send(collision.clone())
            .await
            .expect("prior before");
    } else if order == Stashed {
        // A lone nonempty part exceeds the test's zero byte cap. Even a
        // zero-byte gap becomes the stash when the drain tries to append it.
        last.text = "!".into();
    }
    publisher.send(last.clone()).await.expect("end");
    match order {
        Committed | PriorBefore | Before => {}
        PriorAfter | PriorFallback => publisher.send(collision).await.expect("prior after"),
        GroupBefore if limit > 1 => {
            // drain_limited normally stashes E behind G (Before). Also exercise
            // the writer group path directly with both parts in the same batch.
            let g = receiver.recv().await.expect("gap");
            let e = receiver.recv().await.expect("end");
            store_group(&store, &mut receiver, "a", 1, "p", "r", vec![g, e]).await;
        }
        GroupBefore => {}
        Lost | Cancelled => lose_gap(&publisher, &gap, order).await,
        After | NextBatch | Stashed | InChannel | Fallback | Late => {
            if order == NextBatch {
                for n in 1..limit {
                    publisher
                        .send(message(&format!("other-{n}"), "o"))
                        .await
                        .expect("fill batch");
                }
            } else if order == InChannel {
                // The other block becomes the stash. The gap remains in the channel.
                publisher.send(message("other", "o")).await.expect("stash");
            } else if order == Late {
                store_first(&store, &mut receiver).await;
                assert_eq!(
                    row(&store, &last)["complete"],
                    true,
                    "committed before send"
                );
            }
            publisher.send(gap.clone()).await.expect("gap");
        }
    }
    drop(publisher);
    let bytes = if matches!(order, Stashed | InChannel) {
        0
    } else {
        1 << 20
    };
    drain_limited(&store, &mut receiver, "a", 1, "p", "r", limit, bytes)
        .await
        .expect("drain");

    let summary = receiver.loss.summary();
    let lost = matches!(order, Lost | Cancelled);
    assert_eq!(
        (summary.unrecorded, summary.dropped, summary.bytes),
        (u64::from(lost), 0, 0)
    );
    assert!(receiver.loss.unsettled_native().is_empty());
    assert_eq!(row(&store, &body)["text"], "body");
    if lost {
        assert_eq!(receiver.loss.unsettled_facts(), [gap]);
    } else {
        let g = row(&store, &gap);
        assert_eq!(g["stream"], "stderr");
        assert_eq!(g["reason"], "native_tool_output_line_withheld");
    }
    let end = row(&store, &last);
    assert_eq!(end["text"], last.text);
    let observed = (end["complete"].as_bool().expect("bool"), summary.downgraded);
    let expected = (order == Late, u64::from(order != Late));
    let jobs = hooks.seen.names.lock().expect("jobs");
    let groups = jobs.iter().filter(|j| **j == "PublicGroup").count();
    let grouped = limit > 1 && !matches!(order, Committed | Before | Stashed | InChannel | Late);
    let failures = hooks.failures.load(Ordering::SeqCst);
    let fallback = grouped && hooks.fail_group;
    let name = match order {
        After => "probe_queued_gap_after_end_must_not_store_complete",
        PriorAfter => "probe_prior_gap_replay_after_end_must_not_store_complete",
        _ => "",
    };
    eprintln!(
        "{order:?} limit={limit} expected={expected:?} observed={observed:?} jobs={jobs:?} failures={failures} {name}"
    );
    assert_eq!(groups, usize::from(grouped), "{order:?} limit={limit}");
    assert_eq!(failures, usize::from(fallback), "{order:?} limit={limit}");
    if fallback {
        assert!(jobs.ends_with(&["PublicGroup", "Public", "Public"]));
    }
    // An alias preceding E used to force IntegrityViolation and two extra jobs.
    let rolled_back = order == PriorBefore && grouped && jobs.last() != Some(&"PublicGroup");
    observed == expected && !rolled_back
}

#[tokio::test]
async fn test_011_05_completion_against_every_known_gap() {
    use Order::*;
    let mut failures = Vec::new();
    for order in [
        Committed,
        PriorBefore,
        PriorAfter,
        Before,
        GroupBefore,
        After,
        NextBatch,
        Stashed,
        InChannel,
        Lost,
        Cancelled,
        Fallback,
        PriorFallback,
        Late,
    ] {
        for limit in [8, 1] {
            if !check_order(order, limit).await {
                failures.push((order, limit));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "wrong completion, count or rollback: {failures:?}"
    );
}

/// The drain already knows about the gap by the time it retries the rolled-back job.
#[derive(Debug, Default)]
struct BusyOnce(Mutex<Option<(Publisher, PublicPart)>>);

impl FaultHooks for BusyOnce {
    fn before_commit(&self) -> Result<(), PersistError> {
        if let Some((sender, gap)) = self.0.lock().expect("send").take() {
            debug_try_publish(&sender, gap);
            return Err(PersistError::Busy("retry with a queued gap".into()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn test_011_05_busy_retry_checks_for_new_gaps() {
    let mut observed = Vec::new();
    for limit in [8, 1] {
        let dir = tempfile::tempdir().expect("dir");
        let busy = Arc::new(BusyOnce::default());
        let (store, _) = open_store(&dir, busy.clone()).await;
        let (publisher, mut receiver) = open_channel();
        publisher
            .send(piece("x", 1, 0, "body"))
            .await
            .expect("body");
        store_first(&store, &mut receiver).await;
        let last = end("x", 2, 4);
        let gap = withheld("x", 3);
        publisher.send(last.clone()).await.expect("end");
        publisher.send(message("other", "o")).await.expect("other");
        *busy.0.lock().expect("arm") = Some((publisher, gap.clone()));
        drain_limited(&store, &mut receiver, "a", 1, "p", "r", limit, 1 << 20)
            .await
            .expect("retry");
        assert_eq!(row(&store, &gap)["stream"], "stderr");
        observed.push((
            row(&store, &last)["complete"].as_bool(),
            receiver.loss.summary().downgraded,
        ));
    }
    assert_eq!(observed, [(Some(false), 1); 2], "group and single retry");
}

#[tokio::test]
async fn test_011_05_reconcile_counts_a_writer_downgrade_once() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
    let gap = withheld("x", 2);
    store.record_public("a", 1, &gap).await.expect("prior");
    let last = end("x", 3, 4);
    let mut receiver = queue([piece("x", 1, 0, "body"), last.clone()]).await;
    store_first(&store, &mut receiver).await;
    let mut pending = receiver.recv().await.expect("end");
    let loss = &receiver.loss;
    pending.prepare(loss);
    assert!(pending.part.complete, "only the writer knows this gap");
    // The drain did not receive the writer reply. Settle from the real committed row.
    store
        .record_public("a", 1, &pending.part)
        .await
        .expect("commit");
    let rows = store
        .committed_public_parts("a", loss.unsettled_native())
        .await
        .expect("read back");
    loss.settle_native("a", &rows);
    loss.settle_native("a", &rows);
    assert!(loss.unsettled_native().is_empty());
    assert_eq!(
        (
            row(&store, &last)["complete"].as_bool(),
            loss.summary().downgraded
        ),
        (Some(false), 1)
    );
}
