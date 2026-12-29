//! Public storage runs beside process control. A queue reservation lasts through commit, including DB_BUSY.
use super::{
    http::Shared,
    runner::{Executor, Work},
};
use hoh_core::persistence::PersistError;
use std::{sync::Arc, time::Duration};
pub(super) struct Drain {
    task: Option<tokio::task::JoinHandle<Result<(), &'static str>>>,
    loss: hoh_agents::public_stream::Loss,
    executor: Arc<dyn Executor>,
    work: Work,
    /// Where facts it could not store are kept for the attempt's end ([`Drain::drop`]).
    shared: Option<Arc<Shared>>,
}
/// What the process-end gap says: why the public stream ended early, and what of it was lost (M4T09R-301). The store
/// builds its event with the attempt's identity in the attempt's end transaction (DC-M4T09c).
/// `upper_bound`: why `unrecorded_parts` is only an upper bound (the reconciliation did not answer).
fn end_gap(
    reason: &str,
    loss: &hoh_agents::public_stream::LossSummary,
    upper_bound: Option<String>,
) -> hoh_core::public_output::PublicEndGap {
    hoh_core::public_output::PublicEndGap {
        reason: reason.to_owned(),
        first_dropped_offset: loss.first_offset,
        dropped_parts: loss.dropped,
        unrecorded_parts: loss.unrecorded,
        dropped_bytes: loss.bytes,
        facts_evicted: loss.facts_evicted,
        frames_after_close: loss.frames_after_close,
        unrecorded_upper_bound: upper_bound,
    }
}
/// `Drain::finish`'s whole budget, unchanged (DC-C5SSE), and the drain's share of it. The rest is the end-of-stream
/// reconciliation's: it has the same deadline (C5SSE-R-203, R-351).
const FINISH_BUDGET: Duration = Duration::from_secs(1);
const DRAIN_SHARE: Duration = Duration::from_millis(800);
const INTERRUPTED: &str = "public_storage_interrupted_at_process_end";
const DRAIN_LOST: &str = "public_drain_lost";
/// Pauses before the second and third attempt at a dropped body's gap: all three take well under one quiet period
/// (M4T09R-300).
const GAP_RETRY: [Duration; 2] = [Duration::from_millis(50), Duration::from_millis(100)];
impl Drain {
    /// The drain of `work`'s public stream, `receiver` the one its start's gate carried (none: the turn has no public
    /// stream).
    pub(super) fn start(
        shared: Arc<Shared>,
        executor: Arc<dyn Executor>,
        work: Work,
        receiver: Option<hoh_agents::public_stream::Receiver>,
    ) -> Self {
        let mut loss = hoh_agents::public_stream::Loss::default();
        let kept = shared.clone();
        let task = receiver.map(|mut receiver| {
            loss = receiver.loss.clone();
            let attempt = work.attempt_id.clone();
            #[cfg(debug_assertions)]
            shared
                .hooks
                .public_queue(&attempt, &loss, &receiver.backpressure);
            let epoch = work.assignment.role_epoch;
            let project = work.project_id.clone();
            let run = work.run_id.clone();
            super::begun::spawn(async move {
                if let Some(gate) = shared.hooks.public_drain_gate(&attempt) {
                    gate.notified().await;
                }
                drain_received(
                    &shared.store,
                    &mut receiver,
                    &attempt,
                    epoch,
                    &project,
                    &run,
                )
                .await
            })
        });
        Self {
            task,
            loss,
            executor,
            work,
            shared: Some(kept),
        }
    }
    /// The process-end gap, if the stream ended early or lost output that no gap of its own records. Takes at most
    /// [`FINISH_BUDGET`].
    pub(super) async fn finish(
        self,
        store: Option<&hoh_core::persistence::Store>,
    ) -> Option<hoh_core::public_output::PublicEndGap> {
        self.finish_within(store, DRAIN_SHARE, FINISH_BUDGET).await
    }

    /// [`Drain::finish`] with its budgets: the drain's share and the whole. After a budget abort the writer is asked,
    /// behind every job already handed to it, which still-queued parts committed (DC-C5SSE). Answered by the
    /// deadline: the count is exact. Failed or past the deadline: no part is taken as committed, and the end gap
    /// states that its unrecorded count is an upper bound, and why.
    async fn finish_within(
        mut self,
        store: Option<&hoh_core::persistence::Store>,
        drain_budget: Duration,
        budget: Duration,
    ) -> Option<hoh_core::public_output::PublicEndGap> {
        let deadline = tokio::time::Instant::now() + budget;
        let reason = if let Some(task) = self.task.as_mut() {
            // Local storage cannot hold up process end, cancellation or the runner's budget accounting indefinitely.
            match tokio::time::timeout(drain_budget, &mut *task).await {
                Ok(Ok(Ok(()))) => None,
                Ok(Ok(Err(reason))) => Some(reason),
                Ok(Err(_)) => Some(DRAIN_LOST),
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    Some(INTERRUPTED)
                }
            }
        } else {
            None
        };
        let mut upper_bound = None;
        if matches!(reason, Some(INTERRUPTED | DRAIN_LOST)) {
            let keys = self.loss.unsettled_native();
            if !keys.is_empty() {
                upper_bound = match store {
                    None => Some("reconciliation_unavailable".to_owned()),
                    Some(store) => match tokio::time::timeout_at(
                        deadline,
                        store.committed_public_parts(&self.work.attempt_id, keys),
                    )
                    .await
                    {
                        Ok(Ok(committed)) => {
                            self.loss.settle_native(&self.work.attempt_id, &committed);
                            None
                        }
                        Ok(Err(err)) => Some(format!("reconciliation_failed: {err}")),
                        Err(_) => Some("reconciliation_deadline_passed".to_owned()),
                    },
                };
            }
        }
        let loss = self.loss.summary();
        if let Some(why) = &upper_bound {
            self.loss.interrupted();
            upper_bound_line(&self.work.attempt_id, loss.unrecorded, why);
        }
        match reason {
            Some(reason) => Some(end_gap(reason, &loss, upper_bound)),
            None if loss.needs_gap() => Some(end_gap("public_output_lost", &loss, None)),
            None => None,
        }
    }
}
impl Drop for Drain {
    /// Aborts the drain and hands eligible unwritten end facts to the attempt's end transaction, with the same
    /// native identity the drain uses. A queued writer job that commits first makes that end write a no-op
    /// (FLAKE-25, extending CR-054 section 3.6). Bodies remain counted in the end gap.
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
        let facts = self.loss.unsettled_facts();
        if let Some(shared) = &self.shared
            && !facts.is_empty()
        {
            shared.store.keep_unwritten_public(
                &self.work.attempt_id,
                self.work.assignment.role_epoch,
                facts,
            );
        }
        self.executor.release_public_stream(&self.work);
    }
}

#[cfg(all(test, debug_assertions))]
std::thread_local! {
    /// The upper-bound lines this thread wrote on the host's stderr, for the tests (C5SSE-R-450).
    static UPPER_BOUND_LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One line on the host's stderr, which `hoh __host` moves to `.hoh/host.log` once ready (the convention of the
/// origin lookup's miss line): the process-end gap's unrecorded count is only an upper bound, and why
/// (DC-C5SSE-END, C5SSE-R-450). The committed gap event carries the same reason. A write error changes nothing.
fn upper_bound_line(attempt: &str, unrecorded: u64, why: &str) {
    use std::io::Write as _;
    let line = format!(
        "hoh host: the public stream of {attempt} ended with unrecorded_parts={unrecorded} as an upper bound: \
         unrecorded_upper_bound={why}"
    );
    #[cfg(all(test, debug_assertions))]
    UPPER_BOUND_LINES.with(|lines| lines.borrow_mut().push(line.clone()));
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// The upper-bound lines this thread wrote since the last call (the drain tests, which are debug-only).
#[cfg(all(test, debug_assertions))]
fn take_upper_bound_lines() -> Vec<String> {
    UPPER_BOUND_LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

/// Store each part the public channel delivers, in groups of at most `max_parts` and `max_bytes`.
async fn drain_received(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
) -> Result<(), &'static str> {
    drain_limited(
        store,
        receiver,
        attempt,
        epoch,
        project,
        run,
        GROUP_PARTS,
        GROUP_BYTES,
    )
    .await
}

/// One public commit holds at most this many parts, and at most this many body bytes (DC-C5SSE).
const GROUP_PARTS: usize = 8;
const GROUP_BYTES: usize = 1 << 20;

/// `max_parts` and `max_bytes` bound a group of parts already waiting. A lone part commits at once.
#[allow(clippy::too_many_arguments)]
async fn drain_limited(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
    max_parts: usize,
    max_bytes: usize,
) -> Result<(), &'static str> {
    // try_recv cannot put a part back. Wait here for the next group if the byte cap would
    // be exceeded. Any earlier part of the same block can hit a prior gap on
    // another stream and must settle before we decide completion.
    let mut stashed: Option<hoh_agents::public_stream::Pending> = None;
    loop {
        let first = if let Some(pending) = stashed.take() {
            pending
        } else {
            let Some(pending) = receiver.recv().await else {
                break;
            };
            pending
        };
        let mut bytes = first.part.text.len();
        let mut batch = vec![first];
        while batch.len() < max_parts {
            let Some(next) = receiver.try_recv() else {
                break;
            };
            let add = next.part.text.len();
            let depends_on_batch = next.part.needs_coverage()
                && (batch.iter().any(|item| {
                    let before = &item.part;
                    before.native_stream == next.part.native_stream
                        && before.block_key == next.part.block_key
                }) || receiver.loss.prefix_at_risk(
                    &next.part,
                    batch.iter().filter(|p| p.part.is_body()).count(),
                ));
            if bytes + add > max_bytes || depends_on_batch {
                stashed = Some(next);
                break;
            }
            bytes += add;
            batch.push(next);
        }
        if batch.len() == 1 {
            store_one(
                store,
                receiver,
                attempt,
                epoch,
                project,
                run,
                batch.remove(0),
            )
            .await;
        } else {
            store_group(store, receiver, attempt, epoch, project, run, batch).await;
        }
    }
    Ok(())
}

/// One writer job, one `BEGIN IMMEDIATE` … `COMMIT`, for parts already waiting (DC-C5SSE).
/// `Busy` retries the whole group. Any other error rolls it back and stores each part on today's path.
async fn store_group(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
    mut pending: Vec<hoh_agents::public_stream::Pending>,
) {
    let mut blocked = None;
    let mut since: Option<std::time::Instant> = None;
    #[cfg(debug_assertions)]
    let mut started = None;
    loop {
        for item in &mut pending {
            item.prepare(&receiver.loss);
        }
        let parts: Vec<_> = pending.iter().map(|item| item.part.clone()).collect();
        match store
            .record_public_group(attempt, epoch, parts.iter().collect())
            .await
        {
            Ok(hits) => {
                for hit in &hits {
                    receiver.loss.committed(attempt, hit);
                }
                drop(blocked);
                drop(pending);
                if let Some(since) = since {
                    for part in &parts {
                        #[cfg(debug_assertions)]
                        let before = std::time::Instant::now();
                        let delay = since.elapsed();
                        #[cfg(debug_assertions)]
                        receiver.backpressure.diagnosed(started, before);
                        record_backpressure(store, attempt, epoch, project, run, part, delay).await;
                    }
                }
                return;
            }
            Err(PersistError::Busy(_)) => {
                if blocked.is_none() {
                    blocked = Some(receiver.backpressure.blocked());
                    #[cfg(debug_assertions)]
                    let before = std::time::Instant::now();
                    since = Some(std::time::Instant::now());
                    #[cfg(debug_assertions)]
                    {
                        started = Some((before, std::time::Instant::now()));
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => {
                drop(blocked.take());
                // The drain can be aborted at any await. Finish every fallback write before
                // reporting Busy, even when only a single part encountered it.
                let group_delay = since.map(|start| start.elapsed());
                let mut diagnostics = Vec::new();
                for (part, mut item) in parts.iter().zip(pending) {
                    let extra = store_pending(store, receiver, attempt, epoch, &mut item).await;
                    let delay = match (group_delay, extra) {
                        (Some(group), Some(single)) => group + single,
                        (Some(delay), None) | (None, Some(delay)) => delay,
                        (None, None) => continue,
                    };
                    diagnostics.push((part, delay));
                }
                for (part, delay) in diagnostics {
                    record_backpressure(store, attempt, epoch, project, run, part, delay).await;
                }
                return;
            }
        }
    }
}

async fn record_backpressure(
    store: &hoh_core::persistence::Store,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
    part: &hoh_core::public_output::PublicPart,
    delay: Duration,
) {
    let event = hoh_core::persistence::NewEvent {
        intent: hoh_core::persistence::Intent::Record,
        project_id: project.to_owned(),
        run_id: Some(run.to_owned()),
        event_id: hoh_core::ids::child_id(
            attempt,
            &format!(
                "public/backpressure/{}/{}/{}/{}",
                part.native_stream, part.received_offset, part.native_item_id, part.part
            ),
        ),
        kind: hoh_core::kinds::ProducedEventKind::RunnerDiagnostic,
        payload: serde_json::json!({
            "attempt_id": attempt,
            "role_epoch": epoch,
            "reason": "public_storage_backpressure",
            "blocked_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        }),
    };
    commit_best_effort(store, event, "public_storage_backpressure").await;
}

/// Today's path for one part: `Busy` retries, any other error records that part's gap.
async fn store_one(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
    mut pending: hoh_agents::public_stream::Pending,
) {
    if let Some(delay) = store_pending(store, receiver, attempt, epoch, &mut pending).await {
        record_backpressure(store, attempt, epoch, project, run, &pending.part, delay).await;
    }
}

/// Store one part or its gap and return any delay to report for a successful write.
async fn store_pending(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    pending: &mut hoh_agents::public_stream::Pending,
) -> Option<Duration> {
    let mut blocked = None;
    let mut since: Option<std::time::Instant> = None;
    #[cfg(debug_assertions)]
    let mut started = None;
    loop {
        pending.prepare(&receiver.loss);
        let part = &pending.part;
        match store.record_public(attempt, epoch, part).await {
            Ok(hit) => {
                receiver.loss.committed(attempt, &hit);
                #[cfg(debug_assertions)]
                let before = std::time::Instant::now();
                let delay = since.map(|start| start.elapsed());
                #[cfg(debug_assertions)]
                receiver.backpressure.diagnosed(started, before);
                return delay;
            }
            Err(PersistError::Busy(_)) => {
                if blocked.is_none() {
                    blocked = Some(receiver.backpressure.blocked());
                    #[cfg(debug_assertions)]
                    let before = std::time::Instant::now();
                    since = Some(std::time::Instant::now());
                    #[cfg(debug_assertions)]
                    {
                        started = Some((before, std::time::Instant::now()));
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // Low space, a full state DB and any other refusal drop this body: storage must not stall
            // the agent. Its gap takes the body's place (DC-M4T09a, M4T09R-300).
            Err(err) => {
                drop(blocked.take());
                if part.is_end_fact() {
                    // A fact has no native body to replace with a storage-error gap. Keep its meaning for the
                    // end transaction; a replacement at its native identity would prevent that write.
                    eprintln!(
                        "unwritten public fact for {attempt} retained for attempt end: {err}"
                    );
                    receiver.loss.dropped(part, false);
                    break;
                }
                let (reason, details) = match &err {
                    PersistError::StorageLowSpace {
                        available_bytes,
                        required_bytes,
                        min_free_bytes,
                    } => (
                        "storage_low_space",
                        serde_json::json!({
                            "available_bytes": available_bytes,
                            "required_bytes": required_bytes,
                            "min_free_bytes": min_free_bytes,
                        }),
                    ),
                    other => (
                        "public_storage_error",
                        serde_json::json!({"error": other.to_string()}),
                    ),
                };
                let recorded = record_gap(store, attempt, epoch, part, reason, details).await;
                receiver.loss.dropped(part, recorded);
                break;
            }
        }
    }
    receiver.loss.settled();
    None
}

/// A dropped body's gap, in its place and with its attempt's identity (M4T09R-201), tried a bounded number of times
/// (M4T09R-300). Whether it was written.
async fn record_gap(
    store: &hoh_core::persistence::Store,
    attempt: &str,
    epoch: i64,
    part: &hoh_core::public_output::PublicPart,
    reason: &str,
    details: serde_json::Value,
) -> bool {
    let mut place = part.clone();
    place.text = String::new();
    let drop = hoh_core::public_output::PublicDrop {
        part: place,
        dropped_bytes: part.text.len() as u64,
        reason: reason.to_owned(),
        details: match details {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        },
    };
    let mut last = None;
    for pause in std::iter::once(None).chain(GAP_RETRY.map(Some)) {
        if let Some(pause) = pause {
            tokio::time::sleep(pause).await;
        }
        match store.record_public_gap(attempt, epoch, drop.clone()).await {
            Ok(_) => return true,
            Err(err) => last = Some(err),
        }
    }
    if let Some(err) = last {
        eprintln!(
            "public stream {reason} gap not recorded after {} attempts: {err}",
            GAP_RETRY.len() + 1
        );
    }
    false
}

/// Best-effort diagnostics never end the drain task (DC-M4T09a).
async fn commit_best_effort(
    store: &hoh_core::persistence::Store,
    event: hoh_core::persistence::NewEvent,
    label: &str,
) {
    if let Err(err) = store
        .commit(hoh_core::persistence::Commit {
            events: vec![event],
            ..Default::default()
        })
        .await
    {
        eprintln!("public stream {label} skipped: {err}");
    }
}

#[derive(Debug, Default)]
pub(super) struct BackfillBackoff {
    errors: u32,
    last_error: Option<String>,
}

impl BackfillBackoff {
    const BASE: Duration = Duration::from_millis(10);
    const CAP: Duration = Duration::from_secs(5);

    pub(super) fn on_ok(&mut self) -> Duration {
        self.errors = 0;
        self.last_error = None;
        Self::BASE
    }

    pub(super) fn on_err(&mut self, err: &str) -> (Duration, bool) {
        let log = self.last_error.as_deref() != Some(err);
        if log {
            self.last_error = Some(err.to_owned());
        }
        let factor = 1u32 << self.errors.min(10);
        self.errors = self.errors.saturating_add(1);
        (Self::BASE.saturating_mul(factor).min(Self::CAP), log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoh_core::persistence::Assignment;
    use tokio::sync::oneshot;
    #[derive(Debug)]
    struct Idle;
    impl Executor for Idle {
        fn deliver(&self, _: &Work) -> oneshot::Receiver<Result<(), String>> {
            oneshot::channel().1
        }
        fn start(
            &self,
            _: &Work,
        ) -> Result<super::super::runner::Started, super::super::runner::Refusal> {
            panic!("no process in drain cancellation test")
        }
    }
    fn work(prompt: Option<&str>) -> Work {
        Work {
            project_id: "p1".to_owned(),
            run_id: "R1".to_owned(),
            task_id: "T1".to_owned(),
            attempt_id: "R1/T1/a1".to_owned(),
            role: "developer".to_owned(),
            effect_key: "k".to_owned(),
            assignment: Assignment {
                spec_draft: false,
                inputs: Vec::new(),
                context_seq: 0,
                resource_bundle: None,
                agent: Some("claude".to_owned()),
                model: None,
                role_epoch: 1,
                config_revision: 0,
                session_id: Some("R1/session/developer/1".to_owned()),
                native_session: None,
                agent_version: Some("2.1.318".to_owned()),
                session_capabilities: None,
                session_identity: None,
                prompt: prompt.map(str::to_owned),
                goal: Some("Ship it".to_owned()),
                title: Some("Write the parser".to_owned()),
                first_input: false,
                supervision: None,
                context: Some(hoh_core::context::Facts {
                    goal: Some("Ship it".to_owned()),
                    scope: vec!["任务：T1 Write the parser（职位 developer）".to_owned()],
                    ..hoh_core::context::Facts::default()
                }),
                writer: true,
                handoff: None,
            },
            run_dir: None,
            helpers: None,
        }
    }

    #[tokio::test]
    async fn test_011_05_cancel_during_finish_aborts_the_public_writer() {
        let (ready, started) = oneshot::channel();
        let (dropped, gone) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _owned = dropped;
            let _ = ready.send(());
            std::future::pending::<()>().await;
            Ok(())
        });
        let cleanup = task.abort_handle();
        started.await.expect("task started");
        let drain = Drain {
            task: Some(task),
            loss: hoh_agents::public_stream::Loss::default(),
            executor: Arc::new(Idle),
            work: work(None),
            shared: None,
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(20), drain.finish(None))
                .await
                .is_err()
        );
        let stopped = tokio::time::timeout(Duration::from_millis(200), gone).await;
        cleanup.abort();
        assert!(
            stopped.is_ok(),
            "cancelled finish must not detach a writer task"
        );
    }

    #[test]
    fn test_013_05_backfill_backoff_is_exponential_capped_and_logs_distinct_errors_once() {
        let mut b = BackfillBackoff::default();
        let (d1, log1) = b.on_err("disk full");
        let (d2, log2) = b.on_err("disk full");
        let (d3, log3) = b.on_err("disk full");
        assert!(log1, "first occurrence of an error is logged");
        assert!(!log2, "repeated identical error must not spam host.log");
        assert!(!log3, "repeated identical error must not spam host.log");
        assert!(
            d2 > d1,
            "backoff must grow exponentially: d1={d1:?} d2={d2:?}"
        );
        assert!(
            d3 > d2,
            "backoff must continue growing: d2={d2:?} d3={d3:?}"
        );
        let (d_new, log_new) = b.on_err("busy");
        assert!(log_new, "distinct error message must be logged once");
        assert!(d_new >= d3);
        let mut last = d_new;
        for _ in 0..30 {
            let (d, _) = b.on_err("busy");
            last = d;
        }
        assert!(
            last <= Duration::from_secs(5),
            "backoff must be capped at <=5s, got {last:?}"
        );
        assert!(
            last >= Duration::from_secs(1),
            "capped backoff must reach at least 1s, got {last:?}"
        );
        let ok_delay = b.on_ok();
        assert_eq!(ok_delay, Duration::from_millis(10));
        let (d_reset, log_after_ok) = b.on_err("busy");
        assert!(log_after_ok, "error after recovery logs again once");
        assert_eq!(d_reset, d1, "delay resets after Ok");
    }

    #[cfg(debug_assertions)]
    mod group_commit {
        mod toolstream_a;
        use super::super::super::runner::Executor;
        use super::super::{drain_limited, drain_received};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex};

        use hoh_core::persistence::{FaultHooks, Options, PersistError, Store};
        use hoh_core::public_output::{PublicKind, PublicPart};

        /// Holds `BEGIN IMMEDIATE` until dropped. Test code: python's sqlite3, so the product
        /// tree has no thread spawn for this lock (the host scan blanks this test module).
        #[derive(Debug)]
        struct DebugImmediateLock(std::process::Child);

        impl DebugImmediateLock {
            fn hold(db: &std::path::Path) -> Result<Self, String> {
                use std::io::BufRead as _;
                let mut child = std::process::Command::new("python3")
                    .args([
                        "-c",
                        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], isolation_level=None);                          c.execute('BEGIN IMMEDIATE'); print('locked', flush=True);                          sys.stdin.readline(); c.execute('COMMIT')",
                    ])
                    .arg(db)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|err| err.to_string())?;
                let stdout = child.stdout.take();
                let lock = DebugImmediateLock(child);
                let mut line = String::new();
                std::io::BufReader::new(stdout.ok_or("no stdout")?)
                    .read_line(&mut line)
                    .map_err(|err| err.to_string())?;
                if line.trim() != "locked" {
                    return Err("write lock was not taken".into());
                }
                Ok(lock)
            }
        }

        impl Drop for DebugImmediateLock {
            fn drop(&mut self) {
                use std::io::Write as _;
                if let Some(mut stdin) = self.0.stdin.take() {
                    let _ = stdin.write_all(b"\n");
                }
                let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while matches!(self.0.try_wait(), Ok(None)) && std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        fn probe() -> hoh_core::persistence::selftest::ProbeCommand {
            hoh_core::persistence::selftest::ProbeCommand {
                program: std::env::current_exe().expect("test executable"),
                args: [
                    "host::public_stream::tests::group_commit::wal_probe_helper",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ]
                .map(std::ffi::OsString::from)
                .to_vec(),
                env: Vec::new(),
                answer_timeout: std::time::Duration::from_secs(10),
            }
        }

        #[test]
        #[ignore]
        fn wal_probe_helper() {
            std::process::exit(hoh_core::persistence::selftest::probe_main());
        }

        fn message(id: &str, text: &str) -> PublicPart {
            PublicPart {
                native_stream: "claude".into(),
                native_item_id: id.into(),
                part: 0,
                received_offset: 0,
                block_key: id.into(),
                stream: "text".into(),
                first_offset: 0,
                kind: PublicKind::Message,
                speaker: Some("assistant".into()),
                name: None,
                text: text.into(),
                activity: None,
                model: None,
                usage: None,
                redacted: false,
                complete: false,
                frame_kind: None,
                count: None,
                withheld_bytes: None,
                input_id: None,
            }
        }

        fn open_channel() -> (
            hoh_agents::public_stream::Publisher,
            hoh_agents::public_stream::Receiver,
        ) {
            use hoh_agents::compat::admission::Admission;
            use hoh_agents::compat::{Agent, AgentEntry, Suite, SuiteStatus, Transport};
            use hoh_agents::public_stream::{Mode, channel};
            let hash = "0123456789abcdef".repeat(4);
            let entry = AgentEntry {
                cli_version: "test".into(),
                launcher_path: "launcher".into(),
                launcher_sha256: hash.clone(),
                implementation_path: "implementation".into(),
                implementation_sha256: hash.clone(),
                transport: Transport::StreamJson,
                help_sha256: hash.clone(),
                schema_sha256: None,
                capabilities: std::collections::BTreeMap::new(),
                suite: Suite {
                    status: SuiteStatus::NotRun,
                    fixture_set_sha256: hash,
                    run_at: None,
                    cases: None,
                },
            };
            let admission = Admission::of(None, Agent::Claude, &entry, "suite", None);
            channel(Mode::Claude, &admission)
        }

        async fn seed(store: &Store, path: &std::path::Path) {
            store
                .debug_seed_public_attempt(path)
                .await
                .expect("attempt seed");
        }

        async fn open_store(
            dir: &tempfile::TempDir,
            faults: Arc<dyn FaultHooks>,
        ) -> (Store, PathBuf) {
            let path = dir.path().join(".hoh/state.db");
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    faults,
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            (store, path)
        }

        #[derive(Debug)]
        struct PublicJobs {
            job: Mutex<&'static str>,
            commits: AtomicUsize,
            names: Mutex<Vec<&'static str>>,
        }

        impl PublicJobs {
            fn new() -> Self {
                Self {
                    job: Mutex::new(""),
                    commits: AtomicUsize::new(0),
                    names: Mutex::new(Vec::new()),
                }
            }
        }

        impl FaultHooks for PublicJobs {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
                if matches!(job, "Public" | "PublicGroup" | "PublicGap") {
                    self.names.lock().expect("names").push(job);
                }
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if matches!(*self.job.lock().expect("job"), "Public" | "PublicGroup") {
                    self.commits.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
        }

        #[derive(Debug)]
        struct SeenAtCommit {
            path: PathBuf,
            job: Mutex<&'static str>,
            commits: AtomicUsize,
            seen: Mutex<Vec<i64>>,
            hold: Mutex<Hold>,
            cv: Condvar,
        }

        #[derive(Debug)]
        struct Hold {
            ready: bool,
            release: bool,
        }

        impl FaultHooks for SeenAtCommit {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if !matches!(*self.job.lock().expect("job"), "Public" | "PublicGroup") {
                    return Ok(());
                }
                let visible = hoh_core::persistence::debug_count_native_parts(&self.path, "a")
                    .expect("count");
                self.seen.lock().expect("seen").push(visible);
                let n = self.commits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let mut hold = self.hold.lock().expect("hold");
                    hold.ready = true;
                    self.cv.notify_all();
                    while !hold.release {
                        hold = self.cv.wait(hold).expect("wait");
                    }
                }
                Ok(())
            }
        }

        #[derive(Debug)]
        struct BusyHold {
            path: PathBuf,
            job: Mutex<&'static str>,
            started: AtomicUsize,
            commits: AtomicUsize,
            lock: Mutex<Option<DebugImmediateLock>>,
        }

        impl FaultHooks for BusyHold {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
                if !matches!(job, "Public" | "PublicGroup") {
                    return;
                }
                let n = self.started.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let held = DebugImmediateLock::hold(&self.path).expect("write lock");
                    *self.lock.lock().expect("lock") = Some(held);
                } else if n == 1 {
                    self.lock.lock().expect("lock").take();
                }
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if matches!(*self.job.lock().expect("job"), "Public" | "PublicGroup") {
                    self.commits.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
        }

        #[derive(Debug)]
        struct SealFails {
            jobs: Mutex<Vec<&'static str>>,
        }

        impl FaultHooks for SealFails {
            fn before_job(&self, job: &'static str) {
                if matches!(job, "Public" | "PublicGroup" | "PublicGap") {
                    self.jobs.lock().expect("jobs").push(job);
                }
            }
            fn public_put_step(&self, _step: hoh_core::objects::PutStep) -> std::io::Result<()> {
                Err(std::io::Error::other("seal failed"))
            }
        }

        async fn send_all(ids: &[(&str, &str)]) -> hoh_agents::public_stream::Receiver {
            let (publisher, receiver) = open_channel();
            for (id, text) in ids {
                publisher.send(message(id, text)).await.expect("queued");
            }
            drop(publisher);
            receiver
        }

        #[tokio::test]
        async fn test_011_05_waiting_parts_commit_in_groups_of_eight() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let ids: Vec<(String, String)> = (0..20)
                .map(|i| (format!("p{i:02}"), "body".into()))
                .collect();
            let borrowed: Vec<(&str, &str)> = ids
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str()))
                .collect();
            let mut receiver = send_all(&borrowed).await;
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            let commits = hooks.commits.load(Ordering::SeqCst);
            assert_eq!(
                commits, 3,
                "20 parts already waiting are stored in ceil(20/8)=3 commits, commits={commits}"
            );
            let events = store.reader().expect("reader").events("r").expect("events");
            // The seed's attempt events (C5SSE-LEAD-01) come first; the order asserted is the public parts'.
            let got: Vec<_> = events
                .iter()
                .filter(|(kind, _)| kind.starts_with("public."))
                .map(|(_, payload)| payload["native_item_id"].as_str().unwrap_or("").to_owned())
                .collect();
            let want: Vec<_> = (0..20).map(|i| format!("p{i:02}")).collect();
            assert_eq!(got, want, "seqs follow channel order");
        }

        #[tokio::test]
        async fn test_011_05_one_waiting_part_is_one_public_commit() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let mut receiver = send_all(&[("only", "body")]).await;
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            assert_eq!(
                hooks.commits.load(Ordering::SeqCst),
                1,
                "a lone part commits at once"
            );
            assert_eq!(
                hooks.names.lock().expect("names").as_slice(),
                ["Public"],
                "a lone part does not wait to form PublicGroup"
            );
        }

        #[tokio::test]
        async fn test_011_05_waiting_bodies_stay_within_the_byte_cap() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let mut receiver = send_all(&[
                ("a", "0123456789"),
                ("b", "0123456789"),
                ("c", "0123456789"),
                ("d", "0123456789"),
            ])
            .await;
            drain_limited(&store, &mut receiver, "a", 1, "p", "r", 8, 25)
                .await
                .expect("drain");
            let commits = hooks.commits.load(Ordering::SeqCst);
            assert_eq!(
                commits, 2,
                "4 waiting 10-byte bodies with a 25-byte cap are 2 commits, commits={commits}"
            );
        }

        #[tokio::test]
        async fn test_011_05_group_stays_invisible_until_its_commit() {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let hooks = Arc::new(SeenAtCommit {
                path: path.clone(),
                job: Mutex::new(""),
                commits: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                hold: Mutex::new(Hold {
                    ready: false,
                    release: false,
                }),
                cv: Condvar::new(),
            });
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let ids: Vec<(String, String)> =
                (0..8).map(|i| (format!("g{i}"), "body".into())).collect();
            let borrowed: Vec<(&str, &str)> = ids
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str()))
                .collect();
            let mut receiver = send_all(&borrowed).await;
            let store_task = tokio::spawn(async move {
                drain_received(&store, &mut receiver, "a", 1, "p", "r")
                    .await
                    .expect("drain");
                store
            });
            let hooks_wait = hooks.clone();
            let during = tokio::task::spawn_blocking(move || {
                let mut hold = hooks_wait.hold.lock().expect("hold");
                let started = std::time::Instant::now();
                while !hold.ready {
                    let (next, timeout) = hooks_wait
                        .cv
                        .wait_timeout(hold, std::time::Duration::from_secs(15))
                        .expect("wait");
                    hold = next;
                    if timeout.timed_out() && !hold.ready {
                        panic!("no public commit started");
                    }
                    if started.elapsed() > std::time::Duration::from_secs(20) {
                        panic!("public commit did not pause");
                    }
                }
                drop(hold);
                let during =
                    hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
                let mut hold = hooks_wait.hold.lock().expect("hold");
                hold.release = true;
                hooks_wait.cv.notify_all();
                during
            })
            .await
            .expect("observer");
            let store = store_task.await.expect("drain task");
            assert_eq!(
                during, 0,
                "a second connection sees none of the group before COMMIT"
            );
            assert_eq!(
                hooks.seen.lock().expect("seen").clone(),
                vec![0],
                "the group's only commit observes no already-stored member"
            );
            assert_eq!(
                hooks.commits.load(Ordering::SeqCst),
                1,
                "eight waiting parts are one commit"
            );
            assert_eq!(
                hoh_core::persistence::debug_count_native_parts(
                    dir.path().join(".hoh/state.db").as_path(),
                    "a"
                )
                .expect("after"),
                8
            );
            let _ = store;
        }

        #[tokio::test]
        async fn test_011_05_busy_retries_the_waiting_group() {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let hooks = Arc::new(BusyHold {
                path: path.clone(),
                job: Mutex::new(""),
                started: AtomicUsize::new(0),
                commits: AtomicUsize::new(0),
                lock: Mutex::new(None),
            });
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    busy_timeout: std::time::Duration::from_millis(400),
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let ids: Vec<(String, String)> =
                (0..8).map(|i| (format!("b{i}"), "body".into())).collect();
            let borrowed: Vec<(&str, &str)> = ids
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str()))
                .collect();
            let mut receiver = send_all(&borrowed).await;
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            assert_eq!(
                hooks.commits.load(Ordering::SeqCst),
                1,
                "Busy retries the whole waiting group as one commit"
            );
            assert!(
                hooks.started.load(Ordering::SeqCst) >= 2,
                "the group was attempted again after Busy"
            );
            assert_eq!(
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("stored"),
                8
            );
        }

        #[tokio::test]
        async fn test_011_05_failing_middle_part_keeps_today_gap() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(SealFails {
                jobs: Mutex::new(Vec::new()),
            });
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let big = "b".repeat(20 * 1024);
            let mut receiver =
                send_all(&[("left", "L"), ("big", big.as_str()), ("right", "R")]).await;
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            let jobs = hooks.jobs.lock().expect("jobs").clone();
            assert!(
                jobs.iter().filter(|name| **name == "PublicGroup").count() == 1,
                "the waiting group is attempted once before the per-part fallback, jobs={jobs:?}"
            );
            let events = store.reader().expect("reader").events("r").expect("events");
            let messages: Vec<_> = events
                .iter()
                .filter(|(kind, _)| kind == "public.message")
                .map(|(_, payload)| payload["native_item_id"].as_str().unwrap_or("").to_owned())
                .collect();
            let gaps: Vec<_> = events
                .iter()
                .filter(|(kind, _)| kind == "public.gap")
                .map(|(_, payload)| payload["native_item_id"].as_str().unwrap_or("").to_owned())
                .collect();
            assert_eq!(messages, vec!["left".to_owned(), "right".to_owned()]);
            assert_eq!(gaps, vec!["big".to_owned()]);
        }

        #[derive(Debug, Default)]
        struct EndFactFailure {
            job: Mutex<&'static str>,
            replacement_gaps: AtomicUsize,
        }

        impl FaultHooks for EndFactFailure {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
                if job == "PublicGap" {
                    self.replacement_gaps.fetch_add(1, Ordering::SeqCst);
                }
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if matches!(*self.job.lock().expect("job"), "Public" | "PublicGroup") {
                    return Err(PersistError::Full("injected end-fact write failure".into()));
                }
                Ok(())
            }
        }

        /// FLAKE-25: a failed fact write must not occupy its identity with a generic storage gap. That would
        /// make the end transaction's original fact a no-op and erase native_stream_unfinished again.
        #[tokio::test]
        async fn test_011_05_flake25_storage_failure_keeps_the_original_gap_fact() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(EndFactFailure::default());
            let (store, path) = open_store(&dir, hooks.clone()).await;
            let (publisher, mut receiver) = open_channel();
            let mut fact = message("native-cut", "");
            fact.kind = PublicKind::Gap;
            fact.activity = Some("native_stream_unfinished".into());
            publisher.send(fact.clone()).await.expect("queued");
            drop(publisher);
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain continues after the storage error");
            assert_eq!(receiver.loss.unsettled_facts(), vec![fact]);
            assert_eq!(receiver.loss.summary().unrecorded, 1);
            assert_eq!(hooks.replacement_gaps.load(Ordering::SeqCst), 0);
            assert_eq!(
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count"),
                0,
                "the original native identity remains available to the end transaction"
            );
        }

        /// Available bytes drop only after the first object is sealed (Codex low-space probe).
        #[derive(Debug)]
        struct SpaceAfterFirst {
            first_path: PathBuf,
        }

        impl FaultHooks for SpaceAfterFirst {
            fn public_available_bytes(&self) -> Option<u64> {
                let reserve = hoh_core::space::DEFAULT_MIN_FREE_BYTES + (1 << 20);
                Some(if self.first_path.exists() {
                    reserve - 20 * 1024
                } else {
                    reserve
                })
            }
        }

        async fn space_shape(group_size: usize) -> Vec<(String, String)> {
            let dir = tempfile::tempdir().expect("dir");
            let left = "A".repeat(20 * 1024);
            let right = "B".repeat(20 * 1024);
            let sha = "89912c6e26df2a8fe39ee263746cc548b12e652dcb9aaa778a796d019e88bf5e";
            let first_path = hoh_core::objects::object_path(dir.path(), sha).expect("object path");
            let hooks = Arc::new(SpaceAfterFirst {
                first_path: first_path.clone(),
            });
            let (store, db) = open_store(&dir, hooks.clone()).await;
            let mut receiver = send_all(&[("left", &left), ("right", &right), ("tail", "T")]).await;
            drain_limited(&store, &mut receiver, "a", 1, "p", "r", group_size, 1 << 20)
                .await
                .expect("drain");
            assert!(
                first_path.exists(),
                "the sealed object stays on disk, group_size={group_size}"
            );
            assert_eq!(
                hoh_core::persistence::debug_count_native_parts(&db, "a").expect("count"),
                3,
                "group_size={group_size}"
            );
            store
                .reader()
                .expect("reader")
                .events("r")
                .expect("events")
                .into_iter()
                .filter(|(kind, _)| kind.starts_with("public."))
                .map(|(kind, payload)| {
                    (
                        kind,
                        payload["native_item_id"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect()
        }

        #[tokio::test]
        async fn test_011_05_grouped_low_space_matches_the_single_path() {
            let single = space_shape(1).await;
            let grouped = space_shape(8).await;
            let want = vec![
                ("public.message".to_owned(), "left".to_owned()),
                ("public.gap".to_owned(), "right".to_owned()),
                ("public.message".to_owned(), "tail".to_owned()),
            ];
            assert_eq!(single, want, "single={single:?}");
            assert_eq!(
                grouped, single,
                "grouped fallback must match one commit per part, grouped={grouped:?} single={single:?}"
            );
        }

        #[tokio::test]
        async fn test_011_05_groups_settle_each_part_once() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let (publisher, mut receiver) = open_channel();
            for i in 0..20 {
                publisher
                    .send(message(&format!("s{i:02}"), "body"))
                    .await
                    .expect("queued");
            }
            drop(publisher);
            let loss = receiver.loss.clone();
            assert_eq!(loss.summary().unrecorded, 20, "20 queued before the drain");
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            assert_eq!(
                loss.summary(),
                hoh_agents::public_stream::LossSummary::default(),
                "each of the 20 parts is settled once, summary={:?}",
                loss.summary()
            );
        }

        #[derive(Debug)]
        struct HoldSecondGroup {
            job: Mutex<&'static str>,
            groups: AtomicUsize,
            hold: Mutex<(bool, bool)>,
            cv: Condvar,
        }

        impl FaultHooks for HoldSecondGroup {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if *self.job.lock().expect("job") != "PublicGroup" {
                    return Ok(());
                }
                if self.groups.fetch_add(1, Ordering::SeqCst) == 1 {
                    let mut hold = self.hold.lock().expect("hold");
                    hold.0 = true;
                    self.cv.notify_all();
                    while !hold.1 {
                        hold = self.cv.wait(hold).expect("wait");
                    }
                }
                Ok(())
            }
        }

        /// Drain::finish's budget aborts the drain while a group is at COMMIT. Parts that group
        /// still commits must not be reported unrecorded (RB-P2: 16 stored, 4 never handed over).
        #[tokio::test]
        async fn test_011_05_aborted_group_does_not_report_committed_parts_unrecorded() {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let hooks = Arc::new(HoldSecondGroup {
                job: Mutex::new(""),
                groups: AtomicUsize::new(0),
                hold: Mutex::new((false, false)),
                cv: Condvar::new(),
            });
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let (publisher, mut receiver) = open_channel();
            for i in 0..20 {
                publisher
                    .send(message(&format!("h{i:02}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let store = Arc::new(store);
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            let wait = hooks.clone();
            tokio::task::spawn_blocking(move || {
                let mut hold = wait.hold.lock().expect("hold");
                while !hold.0 {
                    let (next, timeout) = wait
                        .cv
                        .wait_timeout(hold, std::time::Duration::from_secs(20))
                        .expect("wait");
                    hold = next;
                    assert!(
                        !timeout.timed_out() || hold.0,
                        "second group never reached COMMIT"
                    );
                }
            })
            .await
            .expect("held");
            let at_hold = loss.summary();
            let visible_at_hold =
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
            assert_eq!(
                visible_at_hold, 8,
                "only the first group is visible while the second waits at COMMIT"
            );
            assert_eq!(
                at_hold.unrecorded, 12,
                "8 held + 4 waiting are unsettled at the hold, at_hold={at_hold:?}"
            );
            let mut work = super::work(None);
            work.attempt_id = "a".into();
            let executor: Arc<dyn Executor> = Arc::new(super::Idle);
            let drain = super::super::Drain {
                task: Some(task),
                loss: loss.clone(),
                executor,
                work,
                shared: None,
            };
            let store_for_finish = store.clone();
            // The drain's share ends at 300 ms; the reconciliation may wait for the held COMMIT (released at
            // 2 s) until 5 s. finish's own 1 s budget is test_011_05_finish_keeps_its_budget_and_states_an_upper_bound.
            let finish = tokio::spawn(async move {
                drain
                    .finish_within(
                        Some(&store_for_finish),
                        std::time::Duration::from_millis(300),
                        std::time::Duration::from_secs(5),
                    )
                    .await
            });
            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
            {
                let mut hold = hooks.hold.lock().expect("hold");
                hold.1 = true;
                hooks.cv.notify_all();
            }
            let started = std::time::Instant::now();
            let mut stored_final = 0;
            while started.elapsed() < std::time::Duration::from_secs(10) {
                stored_final =
                    hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
                if stored_final >= 16 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let gap = finish.await.expect("finish task");
            let gap_unrecorded = gap.as_ref().map(|item| item.unrecorded_parts);
            let summary_unrecorded = loss.summary().unrecorded;
            drop(publisher);
            assert_eq!(
                stored_final, 16,
                "the aborted drain's submitted group still commits, stored_final={stored_final}"
            );
            assert_eq!(
                gap.as_ref().map(|item| item.reason.as_str()),
                Some("public_storage_interrupted_at_process_end"),
                "finish's budget aborted the drain, gap={gap:?}"
            );
            assert_eq!(
                gap_unrecorded,
                Some(4),
                "committed parts of a group already handed to the writer are not unrecorded, gap_unrecorded={gap_unrecorded:?} summary_unrecorded={summary_unrecorded} stored_final={stored_final}"
            );
            assert_eq!(
                summary_unrecorded, 4,
                "the loss ledger matches the process-end gap, summary_unrecorded={summary_unrecorded}"
            );
        }

        #[derive(Debug)]
        struct DiagAfterRelease {
            path: PathBuf,
            started: AtomicUsize,
            lock: Mutex<Option<DebugImmediateLock>>,
            pressure: hoh_agents::public_stream::Backpressure,
            diag_held: Mutex<Vec<bool>>,
        }

        impl FaultHooks for DiagAfterRelease {
            fn before_job(&self, job: &'static str) {
                if job == "Commit" {
                    self.diag_held
                        .lock()
                        .expect("held")
                        .push(self.pressure.snapshot().1);
                }
                if !matches!(job, "Public" | "PublicGroup") {
                    return;
                }
                let n = self.started.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let held = DebugImmediateLock::hold(&self.path).expect("write lock");
                    *self.lock.lock().expect("lock") = Some(held);
                } else if n == 1 {
                    // The guard starts when the first Busy returns, so that wait is not in the
                    // blocked total. Keep the lock through this retry long enough for the guard
                    // to account at least 100ms, then let the retry commit.
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    self.lock.lock().expect("lock").take();
                }
            }
        }

        #[tokio::test]
        async fn test_011_05_backpressure_guard_is_released_before_group_diagnostics() {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let (publisher, mut receiver) = open_channel();
            let hooks = Arc::new(DiagAfterRelease {
                path: path.clone(),
                started: AtomicUsize::new(0),
                lock: Mutex::new(None),
                pressure: receiver.backpressure.clone(),
                diag_held: Mutex::new(Vec::new()),
            });
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    busy_timeout: std::time::Duration::from_millis(300),
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            for i in 0..8 {
                publisher
                    .send(message(&format!("q{i}"), "body"))
                    .await
                    .expect("queued");
            }
            drop(publisher);
            let loss = receiver.loss.clone();
            let pressure = receiver.backpressure.clone();
            let store = Arc::new(store);
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            let started = std::time::Instant::now();
            let mut blocked_seen = false;
            while !task.is_finished() && started.elapsed() < std::time::Duration::from_secs(15) {
                if pressure.snapshot().1 {
                    blocked_seen = true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            task.await.expect("join").expect("drain");
            let (total, holding) = pressure.snapshot();
            let diag_held = hooks.diag_held.lock().expect("held").clone();
            let diagnostics = store
                .reader()
                .expect("reader")
                .events("r")
                .expect("events")
                .into_iter()
                .filter(|(kind, payload)| {
                    kind == "runner.diagnostic"
                        && payload["reason"] == "public_storage_backpressure"
                })
                .count();
            assert!(
                blocked_seen,
                "the Busy group holds the backpressure guard while it retries"
            );
            assert!(!holding, "the guard is released after the group");
            assert!(
                total >= std::time::Duration::from_millis(100),
                "blocked time is accounted, total={total:?}"
            );
            assert_eq!(
                diagnostics, 8,
                "one backpressure diagnostic per blocked member, diagnostics={diagnostics}"
            );
            assert_eq!(
                diag_held.len(),
                8,
                "one diagnostic commit per blocked member, diag_held={diag_held:?}"
            );
            assert!(
                diag_held.iter().all(|held| !held),
                "diagnostics run after the guard is released, diag_held={diag_held:?}"
            );
            assert_eq!(
                loss.summary(),
                hoh_agents::public_stream::LossSummary::default(),
                "each member settled once, summary={:?}",
                loss.summary()
            );
            assert_eq!(
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count"),
                8
            );
        }

        #[tokio::test]
        async fn test_011_05_stashed_over_cap_part_keeps_channel_order() {
            for n in [3usize, 4] {
                let dir = tempfile::tempdir().expect("dir");
                let hooks = Arc::new(PublicJobs::new());
                let (store, _) = open_store(&dir, hooks).await;
                let (publisher, mut receiver) = open_channel();
                let ids: Vec<String> = (0..n).map(|i| format!("k{i}")).collect();
                for id in &ids {
                    publisher
                        .send(message(id, "0123456789"))
                        .await
                        .expect("queued");
                }
                drop(publisher);
                let loss = receiver.loss.clone();
                drain_limited(&store, &mut receiver, "a", 1, "p", "r", 8, 25)
                    .await
                    .expect("drain");
                let got: Vec<String> = store
                    .reader()
                    .expect("reader")
                    .events("r")
                    .expect("events")
                    .iter()
                    .filter(|(kind, _)| kind == "public.message")
                    .map(|(_, payload)| {
                        format!(
                            "public.message:{}",
                            payload["native_item_id"].as_str().unwrap_or("-")
                        )
                    })
                    .collect();
                let want: Vec<String> = ids
                    .iter()
                    .map(|id| format!("public.message:{id}"))
                    .collect();
                assert_eq!(
                    got, want,
                    "n={n}: a stashed over-cap part is stored next, in channel order"
                );
                assert_eq!(
                    loss.summary(),
                    hoh_agents::public_stream::LossSummary::default(),
                    "n={n}: summary={:?}",
                    loss.summary()
                );
            }
        }

        #[derive(Debug)]
        struct IdleClock {
            start: Mutex<Option<std::time::Instant>>,
            elapsed: Mutex<Option<std::time::Duration>>,
            commits: AtomicUsize,
        }

        impl FaultHooks for IdleClock {
            fn before_job(&self, job: &'static str) {
                if !matches!(job, "Public" | "PublicGroup") {
                    return;
                }
                let start = *self.start.lock().expect("start");
                let mut elapsed = self.elapsed.lock().expect("elapsed");
                if elapsed.is_none()
                    && let Some(start) = start
                {
                    *elapsed = Some(start.elapsed());
                }
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                self.commits.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        #[tokio::test]
        async fn test_011_05_idle_drain_reaches_the_writer_within_a_small_bound() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(IdleClock {
                start: Mutex::new(None),
                elapsed: Mutex::new(None),
                commits: AtomicUsize::new(0),
            });
            let (store, _) = open_store(&dir, hooks.clone()).await;
            // Only the public commits below count: the seed's attempt commits came first.
            hooks.commits.store(0, Ordering::SeqCst);
            let (publisher, mut receiver) = open_channel();
            let drain = tokio::spawn(async move {
                drain_received(&store, &mut receiver, "a", 1, "p", "r")
                    .await
                    .expect("drain");
            });
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let mut best = std::time::Duration::from_secs(60);
            for i in 0..3 {
                *hooks.elapsed.lock().expect("elapsed") = None;
                *hooks.start.lock().expect("start") = Some(std::time::Instant::now());
                publisher
                    .send(message(&format!("idle{i}"), "body"))
                    .await
                    .expect("queued");
                let started = std::time::Instant::now();
                let mut saw = None;
                while started.elapsed() < std::time::Duration::from_secs(5) {
                    if let Some(elapsed) = *hooks.elapsed.lock().expect("elapsed") {
                        saw = Some(elapsed);
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                let elapsed = saw.expect("the idle part reached the writer");
                best = best.min(elapsed);
                while hooks.commits.load(Ordering::SeqCst) <= i {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            drop(publisher);
            drain.await.expect("drain task");
            assert!(
                best < std::time::Duration::from_millis(15),
                "idle_reached_writer={best:?}"
            );
        }

        #[tokio::test]
        async fn test_011_05_over_bound_group_falls_back_to_single_commits() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, path) = open_store(&dir, hooks.clone()).await;
            let (publisher, mut receiver) = open_channel();
            for i in 0..8 {
                let mut item = message(&format!("wide{i}"), "x");
                item.model = Some("M".repeat(160 * 1024));
                publisher.send(item).await.expect("queued");
            }
            drop(publisher);
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            let names = hooks.names.lock().expect("names").clone();
            let stored =
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
            assert_eq!(
                stored, 8,
                "each over-bound part is still stored, stored={stored}"
            );
            assert!(
                names.contains(&"Public"),
                "an over-bound group rolls back and the drain stores each part alone, names={names:?}"
            );
        }

        /// What a disk reports (DC-C5SSE-SPACE): `base` less the bytes of every object sealed so far, less
        /// `drop` from the start (`after` None) or once the object `after` names is sealed.
        #[derive(Debug)]
        struct Disk {
            objects: Vec<(PathBuf, u64)>,
            base: u64,
            after: Option<usize>,
            drop: u64,
        }

        impl FaultHooks for Disk {
            fn public_available_bytes(&self) -> Option<u64> {
                let sealed: u64 = self
                    .objects
                    .iter()
                    .filter(|(path, _)| path.exists())
                    .map(|(_, bytes)| *bytes)
                    .sum();
                let dropped = match self.after {
                    None => self.drop,
                    Some(k) if self.objects.get(k).is_some_and(|(path, _)| path.exists()) => {
                        self.drop
                    }
                    Some(_) => 0,
                };
                Some(self.base.saturating_sub(sealed).saturating_sub(dropped))
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum Shape {
            Inline,
            Large,
            Shared,
            Gap,
        }

        fn shaped(n: usize, shape: Shape) -> PublicPart {
            let id = format!("p{n}");
            match shape {
                Shape::Inline => message(&id, &format!("inline {n}")),
                Shape::Large => message(&id, &format!("{n:06}{}", "L".repeat(20 * 1024))),
                Shape::Shared => message(&id, &"S".repeat(20 * 1024)),
                Shape::Gap => {
                    let mut gap = message(&id, "");
                    gap.kind = PublicKind::Gap;
                    gap.activity = Some("probe_gap".into());
                    gap
                }
            }
        }

        fn sha256_hex(text: &str) -> String {
            use sha2::Digest as _;
            sha2::Sha256::digest(text.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        }

        /// The distinct objects of `parts` (bodies over 16 KiB), in the order they are first sealed.
        fn objects_of(parts: &[PublicPart]) -> Vec<(String, u64)> {
            let mut out: Vec<(String, u64)> = Vec::new();
            for part in parts {
                if part.text.len() > 16 * 1024 {
                    let sha = sha256_hex(&part.text);
                    if !out.iter().any(|(known, _)| *known == sha) {
                        out.push((sha, part.text.len() as u64));
                    }
                }
            }
            out
        }

        fn object_files(root: &std::path::Path) -> Vec<String> {
            let mut out = Vec::new();
            let mut stack = vec![root.join(".hoh/objects")];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if let Ok(rel) = path.strip_prefix(root) {
                        out.push(rel.display().to_string());
                    }
                }
            }
            out.sort();
            out
        }

        /// Committed public events (bodies by their object refs, gaps with their capacity facts) and the
        /// object files, after the drain stores `parts` in groups of at most `group` under `disk`.
        async fn capacity_outcome(
            parts: &[PublicPart],
            schedule: (u64, Option<usize>, u64),
            group: usize,
        ) -> (Vec<String>, Vec<String>) {
            let dir = tempfile::tempdir().expect("dir");
            let objects = objects_of(parts)
                .into_iter()
                .map(|(sha, bytes)| {
                    (
                        hoh_core::objects::object_path(dir.path(), &sha).expect("object path"),
                        bytes,
                    )
                })
                .collect();
            let (base, after, drop) = schedule;
            let hooks = Arc::new(Disk {
                objects,
                base,
                after,
                drop,
            });
            let (store, _) = open_store(&dir, hooks).await;
            let (publisher, mut receiver) = open_channel();
            for part in parts {
                publisher.send(part.clone()).await.expect("queued");
            }
            std::mem::drop(publisher);
            drain_limited(&store, &mut receiver, "a", 1, "p", "r", group, 1 << 20)
                .await
                .expect("drain");
            let events = store
                .reader()
                .expect("reader")
                .events("r")
                .expect("events")
                .into_iter()
                .filter(|(kind, _)| kind.starts_with("public."))
                .map(|(kind, payload)| {
                    let refs: Vec<String> = payload["refs"]
                        .as_array()
                        .map(|refs| {
                            refs.iter()
                                .map(|r| r["sha256"].as_str().unwrap_or("").to_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    format!(
                        "{kind} {} reason={} required={} available={} refs={refs:?}",
                        payload["native_item_id"],
                        payload["reason"],
                        payload["required_bytes"],
                        payload["available_bytes"]
                    )
                })
                .collect();
            (events, object_files(dir.path()))
        }

        /// DC-C5SSE-SPACE (C5SSE-R-100): for every capacity schedule, a group that rolls back and stores its
        /// parts one by one leaves the same bodies, gaps and object files as one commit per part. Generated
        /// part sequences (inline, unique and shared objects over 16 KiB, native gaps); capacity dropping
        /// before, inside and after the group. Reviewer A's case: 20 KiB objects, min_free - 1 after the first.
        #[tokio::test]
        async fn test_011_05_group_fallback_equals_single_path_over_capacity_schedules() {
            let reserve = hoh_core::space::DEFAULT_MIN_FREE_BYTES;
            let segment: u64 = 1 << 20;
            let plenty = reserve + 64 * segment;
            let mut sequences = vec![vec![Shape::Large, Shape::Large, Shape::Inline]];
            let mut seed: u64 = 0x5eed_c55e;
            for _ in 0..8 {
                let mut next = || {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    (seed >> 33) as usize
                };
                let len = 3 + next() % 4;
                let mut shapes: Vec<Shape> = (0..len)
                    .map(|_| match next() % 8 {
                        0 | 1 => Shape::Inline,
                        2..=4 => Shape::Large,
                        5 | 6 => Shape::Shared,
                        _ => Shape::Gap,
                    })
                    .collect();
                if !shapes
                    .iter()
                    .any(|s| matches!(s, Shape::Large | Shape::Shared))
                {
                    shapes[0] = Shape::Large;
                }
                sequences.push(shapes);
            }
            // A native gap first: it writes no body, so the first object's preflight still comes first (C5SSE-R-401).
            sequences.push(vec![Shape::Gap, Shape::Large, Shape::Inline]);
            let mut compared = 0;
            for (case, shapes) in sequences.iter().enumerate() {
                let parts: Vec<_> = shapes
                    .iter()
                    .enumerate()
                    .map(|(n, shape)| shaped(n, *shape))
                    .collect();
                let objects = objects_of(&parts);
                let first = objects[0].1;
                let all: u64 = objects.iter().map(|(_, bytes)| *bytes).sum();
                let last = objects.len() - 1;
                let mid = objects.len() / 2;
                // (base, after, drop): what the disk reports is base - sealed - drop.
                let schedules = [
                    ("plenty", (plenty, None, 0)),
                    ("tight_from_start", (reserve + segment + 10 * 1024, None, 0)),
                    (
                        "below_reserve_after_first",
                        (plenty, Some(0), plenty - first - (reserve - 1)),
                    ),
                    (
                        "one_reservation_after_first",
                        (plenty, Some(0), plenty - first - (reserve + segment)),
                    ),
                    (
                        "below_any_new_object_inside",
                        (plenty, Some(mid), 63 * segment),
                    ),
                    (
                        "below_reserve_after_last",
                        (plenty, Some(last), plenty - all - (reserve - 1)),
                    ),
                ];
                for (name, schedule) in schedules {
                    let single = capacity_outcome(&parts, schedule, 1).await;
                    let grouped = capacity_outcome(&parts, schedule, 8).await;
                    assert_eq!(
                        grouped, single,
                        "case={case} shapes={shapes:?} schedule={name}: group then fallback must equal one commit per part"
                    );
                    if case == 0 && name == "below_reserve_after_first" {
                        let kinds: Vec<&str> = single
                            .0
                            .iter()
                            .map(|line| line.split(' ').next().unwrap_or(""))
                            .collect();
                        assert_eq!(
                            kinds,
                            ["public.message", "public.gap", "public.message"],
                            "reviewer A's case on the single path: {single:?}"
                        );
                    }
                    compared += 1;
                }
            }
            assert_eq!(compared, 60, "every sequence under every schedule");
        }

        /// DC-C5SSE-SPACE keeps the streamed rule (CR-028 l.247): a body not sealed yet reserves at least one 1 MiB
        /// segment. With free space between reserve + 20 KiB and reserve + 1 MiB, a 20 KiB body is refused and its
        /// gap takes its place, on the single path and in a group alike; the inline part after it is stored
        /// (C5SSE-R-401: mutant no-floor charges only the 20 KiB).
        #[tokio::test]
        async fn test_011_05_an_unsealed_body_reserves_one_segment() {
            let reserve = hoh_core::space::DEFAULT_MIN_FREE_BYTES;
            let parts = vec![shaped(0, Shape::Large), shaped(1, Shape::Inline)];
            let schedule = (reserve + 20 * 1024 + 512 * 1024, None, 0);
            for group in [1, 8] {
                let (events, objects) = capacity_outcome(&parts, schedule, group).await;
                let kinds: Vec<&str> = events
                    .iter()
                    .map(|line| line.split(' ').next().unwrap_or(""))
                    .collect();
                assert_eq!(
                    kinds,
                    ["public.gap", "public.message"],
                    "group={group}: the unsealed body becomes a gap: {events:?}"
                );
                assert!(
                    events[0].contains("reason=\"storage_low_space\"")
                        && events[0].contains(&format!("required={}", reserve + (1 << 20))),
                    "group={group}: refused for one 1 MiB segment over the reserve: {events:?}"
                );
                assert!(
                    objects.is_empty(),
                    "group={group}: no object written: {objects:?}"
                );
            }
        }

        #[derive(Debug, Default)]
        struct WriterGate {
            hold_group: bool,
            visits: AtomicUsize,
            gate: Mutex<(bool, bool)>,
            cv: Condvar,
        }

        impl FaultHooks for WriterGate {
            fn before_job(&self, job: &'static str) {
                let target = if self.hold_group {
                    "PublicGroup"
                } else {
                    "PublicHanded"
                };
                if job == target && self.visits.fetch_add(1, Ordering::SeqCst) == 0 {
                    let mut gate = self.gate.lock().expect("gate");
                    gate.0 = true;
                    self.cv.notify_all();
                    while !gate.1 {
                        gate = self.cv.wait(gate).expect("wait");
                    }
                }
            }
        }

        impl WriterGate {
            async fn entered(self: &Arc<Self>) {
                let wait = self.clone();
                tokio::task::spawn_blocking(move || {
                    let mut gate = wait.gate.lock().expect("gate");
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while !gate.0 {
                        assert!(
                            std::time::Instant::now() < end,
                            "the blocker never reached the writer"
                        );
                        gate = wait
                            .cv
                            .wait_timeout(gate, std::time::Duration::from_millis(100))
                            .expect("wait")
                            .0;
                    }
                })
                .await
                .expect("blocker in");
            }

            fn open(&self) {
                let mut gate = self.gate.lock().expect("gate");
                gate.1 = true;
                self.cv.notify_all();
            }
        }

        fn drain_of(
            task: tokio::task::JoinHandle<Result<(), &'static str>>,
            loss: hoh_agents::public_stream::Loss,
        ) -> super::super::Drain {
            let mut work = super::work(None);
            work.attempt_id = "a".into();
            let executor: Arc<dyn Executor> = Arc::new(super::Idle);
            super::super::Drain {
                task: Some(task),
                loss,
                executor,
                work,
                shared: None,
            }
        }

        /// A real host store for the handover path: `shared: None` would hide premature retention (R-151).
        fn shared_store(store: Store, root: PathBuf) -> Arc<super::super::Shared> {
            use super::super::super::{NoHostFaults, artifact_search, artifacts, http, processes};
            Arc::new(super::super::Shared {
                store,
                artifact_cache: artifacts::Cache::default(),
                readers: Mutex::new(Vec::new()),
                project_id: "p".into(),
                token: String::new(),
                port: 0,
                hooks: Arc::new(NoHostFaults),
                stop: tokio::sync::watch::channel(false).1,
                subscribers: AtomicUsize::new(0),
                opened: AtomicUsize::new(0),
                commands_posted: AtomicUsize::new(0),
                cgroups: None,
                root,
                me: None,
                held: Arc::new(processes::HeldBook::default()),
                search_cache: artifact_search::SearchValidationCache::new(),
                sse_stats: http::SseHostStats::default(),
                collect_in_artifact_search: Mutex::new(None),
                before_artifact_search_file_open: Mutex::new(None),
                input_file_before_verify: Mutex::new(None),
            })
        }

        /// R-151 / F3-05: finish has begun while both parts are queued. Its drain then commits one fact, with
        /// either its reply settled normally or lost until settle_native. A held body still exhausts the budget.
        /// The already-settled fact must never enter Unwritten and be subtracted again by the end transaction.
        #[tokio::test]
        async fn test_011_05_flake25_fix1_settled_fact_is_not_handed_over_or_subtracted_twice() {
            for settle_reply in [true, false] {
                let dir = tempfile::tempdir().expect("dir");
                let (store, _) = open_store(&dir, Arc::new(PublicJobs::new())).await;
                let shared = shared_store(store, dir.path().to_path_buf());
                let (publisher, mut receiver) = open_channel();
                let mut fact = message("fact", "");
                fact.kind = PublicKind::Activity;
                fact.activity = Some("auto_retry_end".into());
                publisher.send(fact.clone()).await.expect("fact queued");
                publisher
                    .send(message("body", "body"))
                    .await
                    .expect("body queued");
                drop(publisher);
                let loss = receiver.loss.clone();
                let gate = Arc::new(tokio::sync::Notify::new());
                let in_gate = gate.clone();
                let in_shared = shared.clone();
                let task = tokio::spawn(async move {
                    in_gate.notified().await;
                    let pending = receiver.recv().await.expect("fact received");
                    in_shared
                        .store
                        .record_public("a", 1, pending.part.clone())
                        .await
                        .expect("fact commits");
                    if settle_reply {
                        receiver.loss.settled();
                    }
                    // Hold the remaining body, so only finish's actual drain budget can stop this task.
                    let _held = receiver;
                    std::future::pending::<()>().await;
                    Ok(())
                });
                let mut drain = drain_of(task, loss.clone());
                drain.shared = Some(shared.clone());
                let finish = drain.finish(Some(&shared.store));
                tokio::pin!(finish);
                tokio::select! {
                    biased;
                    _ = &mut finish => panic!("the gated drain cannot finish"),
                    () = std::future::ready(()) => {}
                }
                gate.notify_one();
                let gap = finish.await.expect("body remains unwritten");
                assert_eq!(
                    gap.unrecorded_parts, 1,
                    "only the body, settle_reply={settle_reply}"
                );
                assert_eq!(gap.unrecorded_upper_bound, None);
                assert!(loss.unsettled_facts().is_empty(), "the fact was settled");
                assert_eq!(
                    shared.store.debug_unwritten_public_count("a"),
                    0,
                    "FLAKE25-R-151: an already-settled fact must not remain in Unwritten, settle_reply={settle_reply}"
                );
                shared
                    .store
                    .runner_finished(
                        "a",
                        hoh_core::persistence::Ending {
                            success: false,
                            detail: "PROTOCOL_INCOMPLETE".into(),
                            class: hoh_core::retry::FailureClass::Decision,
                            at: hoh_core::time::parse_rfc3339("2026-12-07T00:00:01Z")
                                .expect("time"),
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
                let events = shared
                    .store
                    .reader()
                    .expect("reader")
                    .events("r")
                    .expect("events");
                let end = events
                    .iter()
                    .find(|(kind, p)| {
                        kind == "public.gap" && p["reason"] == super::super::INTERRUPTED
                    })
                    .expect("end gap");
                assert_eq!(
                    end.1["unrecorded_parts"], 1,
                    "FLAKE25-R-151: a settled fact retained in Unwritten is subtracted twice, settle_reply={settle_reply}"
                );
                assert_eq!(end.1["dropped_bytes"], 4);
                assert_eq!(
                    events
                        .iter()
                        .filter(|(_, p)| p["native_item_id"] == "fact")
                        .count(),
                    1
                );
                assert!(!events.iter().any(|(_, p)| p["native_item_id"] == "body"));
            }
        }

        /// The host wrote exactly one upper-bound line on its stderr since the test began, naming the attempt,
        /// count and why (C5SSE-R-450, C5SSE-R-500).
        fn assert_one_upper_bound_line(count: &str, why: &str) {
            let lines = super::super::take_upper_bound_lines();
            assert_eq!(lines.len(), 1, "one upper-bound line: {lines:?}");
            assert!(
                lines[0].starts_with("hoh host: ")
                    && lines[0].contains("of a ended with ")
                    && lines[0].contains(count)
                    && lines[0].contains(&format!("unrecorded_upper_bound={why}")),
                "the line names the attempt, count ({count}) and why ({why}): {lines:?}"
            );
        }

        /// C5SSE-R-500: pin that `upper_bound_line` writes the attempt id and reason to stderr (kills rv-m4, rv-m8).
        #[test]
        fn test_011_05_upper_bound_line_writes_to_stderr() {
            if std::env::var_os("HOH_TEST_UPPER_BOUND_STDERR_CHILD").is_some() {
                super::super::upper_bound_line(
                    "attempt-stderr-pin",
                    4,
                    "reconciliation_unavailable",
                );
                return;
            }
            let out = std::process::Command::new(std::env::current_exe().expect("exe"))
                .args([
                    "--exact",
                    "host::public_stream::tests::group_commit::test_011_05_upper_bound_line_writes_to_stderr",
                    "--nocapture",
                ])
                .env("HOH_TEST_UPPER_BOUND_STDERR_CHILD", "1")
                .output()
                .expect("spawn child");
            assert!(out.status.success(), "child failed: {:?}", out.status);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains(
                    "hoh host: the public stream of attempt-stderr-pin ended with unrecorded_parts=4 as an upper bound: unrecorded_upper_bound=reconciliation_unavailable"
                ),
                "expected upper-bound line on stderr, got: {stderr:?}"
            );
        }

        /// C5SSE-R-452: with no store to ask, the parts an aborted drain left queued stay unrecorded, and the end
        /// gap says the count is only an upper bound because no reconciliation was possible (mutant n4 drops it).
        #[tokio::test]
        async fn test_011_05_finish_without_a_store_states_reconciliation_unavailable() {
            super::super::take_upper_bound_lines();
            let (publisher, receiver) = open_channel();
            for i in 0..3 {
                publisher
                    .send(message(&format!("u{i}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let task = tokio::spawn(async move {
                let _held = receiver;
                std::future::pending::<()>().await;
                Ok(())
            });
            let gap = drain_of(task, loss).finish(None).await;
            std::mem::drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(gap.reason, "public_storage_interrupted_at_process_end");
            assert_eq!(
                (gap.unrecorded_parts, gap.unrecorded_upper_bound.as_deref()),
                (3, Some("reconciliation_unavailable")),
                "gap={gap:?}"
            );
            assert_one_upper_bound_line("unrecorded_parts=3", "reconciliation_unavailable");
        }

        /// C5SSE-R-451: `finish()` with its own shares (the drain's 800 ms, then the reconciliation until the same
        /// 1 s ends). The writer is held past the drain's share and freed before the budget ends, by 850 ms: the
        /// group held at the writer when the drain was aborted commits, and the reconciliation answers in time, so
        /// the count is exact. Mutant n1 (a drain share that eats the budget) leaves the drain running instead.
        #[tokio::test]
        async fn test_011_05_finish_reconciles_within_its_own_budget() {
            super::super::take_upper_bound_lines();
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(WriterGate {
                hold_group: true,
                ..WriterGate::default()
            });
            let (store, path) = open_store(&dir, hooks.clone()).await;
            let store = Arc::new(store);
            let (publisher, mut receiver) = open_channel();
            for i in 0..16 {
                publisher
                    .send(message(&format!("f{i}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let (running, stopped) = tokio::sync::oneshot::channel::<()>();
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                let _running = running;
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            // FLAKE-109: start finish's clock only once the writer has the first eight.
            hooks.entered().await;
            let drain = drain_of(task, loss);
            let started = std::time::Instant::now();
            let (gap, ()) = tokio::join!(
                biased;
                drain.finish(Some(&store)),
                async {
                    // Release on abort. Still open at 850 ms if a broken drain eats the whole budget (n1).
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(850), stopped).await;
                    hooks.open();
                }
            );
            let elapsed = started.elapsed();
            let stored =
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
            std::mem::drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(gap.reason, "public_storage_interrupted_at_process_end");
            assert_eq!(
                stored, 8,
                "the group held at the writer when the drain's share ended commits once the writer is free"
            );
            assert_eq!(
                (gap.unrecorded_parts, gap.unrecorded_upper_bound.clone()),
                (8, None),
                "exact within finish's own budget: only the 8 parts the aborted drain never took are unrecorded, gap={gap:?}"
            );
            assert!(
                elapsed < std::time::Duration::from_millis(1300),
                "finish keeps its 1 s budget, finish_elapsed_ms={}",
                elapsed.as_millis()
            );
            let lines = super::super::take_upper_bound_lines();
            assert!(
                lines.is_empty(),
                "an exact count writes no upper-bound line: {lines:?}"
            );
        }

        /// RB2-P1 (C5SSE-R-352): the drain is aborted while its group is still queued at the writer. The
        /// reconciliation query runs behind that group in the writer's FIFO, so the group's committed parts
        /// are not reported unrecorded (the urgent lane would answer before the group commits).
        #[tokio::test]
        async fn test_011_05_reconciliation_runs_behind_a_still_queued_group() {
            super::super::take_upper_bound_lines();
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(WriterGate::default());
            let (store, path) = open_store(&dir, hooks.clone()).await;
            let store = Arc::new(store);
            let (publisher, mut receiver) = open_channel();
            for i in 0..8 {
                publisher
                    .send(message(&format!("g{i}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let blocker_store = store.clone();
            let blocker = tokio::spawn(async move {
                blocker_store
                    .committed_public_parts("a", Vec::new())
                    .await
                    .map(|_| ())
            });
            hooks.entered().await;
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert_eq!(
                loss.summary().unrecorded,
                8,
                "nothing settles while the writer is blocked"
            );
            let drain = drain_of(task, loss.clone());
            let for_finish = store.clone();
            // The drain's share ends at 300 ms (aborted with its group queued); the reconciliation may
            // take until 5 s. The writer opens at 1 s, after the query is queued behind the group.
            let finish = tokio::spawn(async move {
                drain
                    .finish_within(
                        Some(&for_finish),
                        std::time::Duration::from_millis(300),
                        std::time::Duration::from_secs(5),
                    )
                    .await
            });
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
            hooks.open();
            let gap = finish.await.expect("finish");
            let _ = blocker.await;
            let stored =
                hoh_core::persistence::debug_count_native_parts(&path, "a").expect("count");
            std::mem::drop(publisher);
            assert_eq!(stored, 8, "the queued group commits after the abort");
            assert_eq!(
                gap.as_ref()
                    .map(|g| (g.unrecorded_parts, g.unrecorded_upper_bound.clone())),
                Some((0, None)),
                "the answered reconciliation is exact: committed parts of a queued group are not unrecorded, gap={gap:?}"
            );
            let lines = super::super::take_upper_bound_lines();
            assert!(
                lines.is_empty(),
                "an exact count writes no upper-bound line: {lines:?}"
            );
        }

        /// RB2-P2 (C5SSE-R-351, R-203): another process holds the write lock and busy_timeout is 3 s. The
        /// reconciliation has a deadline inside finish's 1 s budget; past it the unrecorded count is an
        /// upper bound and the end gap names why.
        #[tokio::test]
        async fn test_011_05_finish_keeps_its_budget_and_states_an_upper_bound() {
            super::super::take_upper_bound_lines();
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    busy_timeout: std::time::Duration::from_millis(3000),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let store = Arc::new(store);
            let lock = DebugImmediateLock::hold(&path).expect("write lock");
            let (publisher, mut receiver) = open_channel();
            for i in 0..8 {
                publisher
                    .send(message(&format!("b{i}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let drain = drain_of(task, loss.clone());
            let started = std::time::Instant::now();
            let gap = drain.finish(Some(&store)).await;
            let elapsed = started.elapsed();
            std::mem::drop(lock);
            std::mem::drop(publisher);
            let gap = gap.expect("end gap");
            assert!(
                elapsed < std::time::Duration::from_millis(1300),
                "finish keeps its 1 s budget, finish_elapsed_ms={}",
                elapsed.as_millis()
            );
            assert_eq!(gap.reason, "public_storage_interrupted_at_process_end");
            assert_eq!(gap.unrecorded_parts, 8, "gap={gap:?}");
            assert!(
                gap.unrecorded_upper_bound
                    .as_deref()
                    .is_some_and(|why| why.contains("deadline")),
                "an unanswered reconciliation states an upper bound and why, gap={gap:?}"
            );
            assert_one_upper_bound_line("unrecorded_parts=8", "reconciliation_deadline_passed");
        }

        /// C5SSE-R-203: the reconciliation query fails (the writer's queue stays full: Busy). The failure is
        /// not ignored: the count is an upper bound and the end gap names the failure.
        #[tokio::test]
        async fn test_011_05_failed_reconciliation_is_never_silent() {
            super::super::take_upper_bound_lines();
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let hooks = Arc::new(WriterGate::default());
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    busy_timeout: std::time::Duration::from_millis(100),
                    queue: 1,
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let store = Arc::new(store);
            let (publisher, mut receiver) = open_channel();
            for i in 0..8 {
                publisher
                    .send(message(&format!("q{i}"), "body"))
                    .await
                    .expect("queued");
            }
            let loss = receiver.loss.clone();
            let blocker_store = store.clone();
            let blocker = tokio::spawn(async move {
                blocker_store
                    .committed_public_parts("a", Vec::new())
                    .await
                    .map(|_| ())
            });
            hooks.entered().await;
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let drain = drain_of(task, loss.clone());
            let started = std::time::Instant::now();
            let gap = drain.finish(Some(&store)).await;
            let elapsed = started.elapsed();
            hooks.open();
            let _ = blocker.await;
            std::mem::drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(
                gap.unrecorded_parts, 8,
                "no committed part is reported recorded without an answer, gap={gap:?}"
            );
            assert!(
                gap.unrecorded_upper_bound
                    .as_deref()
                    .is_some_and(|why| why.starts_with("reconciliation_failed: ")),
                "a failed reconciliation is stated as failed, never ignored, gap={gap:?}"
            );
            assert_one_upper_bound_line("unrecorded_parts=8", "reconciliation_failed: ");
            assert!(
                elapsed < std::time::Duration::from_millis(1300),
                "finish keeps its budget, finish_elapsed_ms={}",
                elapsed.as_millis()
            );
        }

        #[derive(Debug, Default)]
        struct FullThenHeldGap {
            job: Mutex<&'static str>,
            gate: Mutex<(bool, bool)>,
            cv: Condvar,
        }

        impl FaultHooks for FullThenHeldGap {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                let job = *self.job.lock().expect("job");
                if matches!(job, "Public" | "PublicGroup") {
                    return Err(PersistError::Full("injected public DB_FULL".into()));
                }
                if job == "PublicGap" {
                    let mut gate = self.gate.lock().expect("gate");
                    gate.0 = true;
                    self.cv.notify_all();
                    while !gate.1 {
                        gate = self.cv.wait(gate).expect("wait");
                    }
                }
                Ok(())
            }
        }

        /// RB2-P8 (C5SSE-R-353): the drain is aborted while a dropped body's own gap is at COMMIT. The gap
        /// commits, so the part is dropped with its gap recorded (LossSummary), not stored and not unrecorded.
        #[tokio::test]
        async fn test_011_05_a_committed_drop_gap_counts_as_dropped() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(FullThenHeldGap::default());
            let (store, _path) = open_store(&dir, hooks.clone()).await;
            let store = Arc::new(store);
            let (publisher, mut receiver) = open_channel();
            publisher
                .send(message("full0", "body"))
                .await
                .expect("queued");
            let loss = receiver.loss.clone();
            let in_task = store.clone();
            let task = tokio::spawn(async move {
                drain_received(&in_task, &mut receiver, "a", 1, "p", "r").await
            });
            let wait = hooks.clone();
            tokio::task::spawn_blocking(move || {
                let mut gate = wait.gate.lock().expect("gate");
                let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while !gate.0 {
                    assert!(
                        std::time::Instant::now() < end,
                        "the gap never reached COMMIT"
                    );
                    gate = wait
                        .cv
                        .wait_timeout(gate, std::time::Duration::from_millis(100))
                        .expect("wait")
                        .0;
                }
            })
            .await
            .expect("gap held");
            let drain = drain_of(task, loss.clone());
            let for_finish = store.clone();
            let finish = tokio::spawn(async move {
                drain
                    .finish_within(
                        Some(&for_finish),
                        std::time::Duration::from_millis(300),
                        std::time::Duration::from_secs(5),
                    )
                    .await
            });
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
            {
                let mut gate = hooks.gate.lock().expect("gate");
                gate.1 = true;
                hooks.cv.notify_all();
            }
            let gap = finish.await.expect("finish");
            let inline = store
                .reader()
                .expect("reader")
                .events("r")
                .expect("events")
                .into_iter()
                .filter(|(kind, _)| kind == "public.gap")
                .count();
            std::mem::drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(inline, 1, "the dropped body's own gap committed");
            assert_eq!(
                (gap.dropped_parts, gap.unrecorded_parts, gap.dropped_bytes),
                (1, 0, 4),
                "the end gap counts the part dropped with its gap recorded, gap={gap:?}"
            );
            assert_eq!(gap.first_dropped_offset, Some(0), "gap={gap:?}");
        }

        struct Pace {
            delay: std::time::Duration,
            job: Mutex<&'static str>,
            commits: AtomicUsize,
        }

        impl std::fmt::Debug for Pace {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("Pace")
            }
        }

        impl FaultHooks for Pace {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
            }
            fn before_commit(&self) -> Result<(), PersistError> {
                if !matches!(*self.job.lock().expect("job"), "Public" | "PublicGroup") {
                    return Ok(());
                }
                if !self.delay.is_zero() {
                    std::thread::sleep(self.delay);
                }
                self.commits.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        struct PaceStats {
            commits: usize,
            elapsed_ms: u128,
            enqueue_p50_us: u128,
            enqueue_p95_us: u128,
            enqueue_mean_us: u128,
            full_p95_us: u128,
        }

        fn percentile(samples: &[u128], p: f64) -> u128 {
            let rank = (p * samples.len() as f64).ceil() as usize;
            samples[rank.saturating_sub(1)]
        }

        /// Paced 100/s through the product drain. `delay` is added inside the writer's commit hook.
        async fn run_paced(delay: std::time::Duration, n: usize) -> PaceStats {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join(".hoh/state.db");
            let hooks = Arc::new(Pace {
                delay,
                job: Mutex::new(""),
                commits: AtomicUsize::new(0),
            });
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(probe()),
                    faults: hooks.clone(),
                    ..Options::new(hoh_core::spawn::Direct::shared())
                },
            )
            .expect("store opens");
            seed(&store, &path).await;
            let (publisher, mut receiver) = open_channel();
            let store_for_drain = store;
            let drain = tokio::spawn(async move {
                drain_received(&store_for_drain, &mut receiver, "a", 1, "p", "r")
                    .await
                    .expect("drain");
            });
            let watch_path = path.clone();
            let sampler = tokio::task::spawn_blocking(move || {
                let counter = hoh_core::persistence::DebugPartCount::open(&watch_path)
                    .expect("count connection");
                let mut seen: i64 = 0;
                let mut at = vec![None; n];
                let started = std::time::Instant::now();
                loop {
                    let now_count = counter.visible_native_parts("a").expect("count");
                    let now = std::time::Instant::now();
                    while seen < now_count {
                        at[seen as usize] = Some(now);
                        seen += 1;
                    }
                    if seen as usize == n {
                        return at;
                    }
                    if started.elapsed() > std::time::Duration::from_secs(180) {
                        panic!("paced drain stored {seen} of {n}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            });
            let origin = std::time::Instant::now();
            let mut started_at = Vec::with_capacity(n);
            let mut enqueued_at = Vec::with_capacity(n);
            for i in 0..n {
                let slot = origin + std::time::Duration::from_millis(10 * i as u64);
                let now = std::time::Instant::now();
                if let Some(wait) = slot.checked_duration_since(now) {
                    tokio::time::sleep(wait).await;
                }
                let started = std::time::Instant::now();
                publisher
                    .send(message(&format!("m{i:05}"), "body"))
                    .await
                    .expect("queued");
                started_at.push(started);
                enqueued_at.push(std::time::Instant::now());
            }
            drop(publisher);
            drain.await.expect("drain task");
            let visible = sampler.await.expect("sampler");
            let mut enqueue_us = Vec::with_capacity(n);
            let mut full_us = Vec::with_capacity(n);
            for ((started, enqueued), seen_at) in started_at.iter().zip(&enqueued_at).zip(visible) {
                let seen_at = seen_at.expect("part became visible");
                enqueue_us.push(
                    seen_at
                        .checked_duration_since(*enqueued)
                        .expect("visible before enqueue")
                        .as_micros(),
                );
                full_us.push(
                    seen_at
                        .checked_duration_since(*started)
                        .expect("visible before send")
                        .as_micros(),
                );
            }
            enqueue_us.sort_unstable();
            full_us.sort_unstable();
            let sum: u128 = enqueue_us.iter().sum();
            let stats = PaceStats {
                commits: hooks.commits.load(Ordering::SeqCst),
                elapsed_ms: origin.elapsed().as_millis(),
                enqueue_p50_us: percentile(&enqueue_us, 0.50),
                enqueue_p95_us: percentile(&enqueue_us, 0.95),
                enqueue_mean_us: sum / n as u128,
                full_p95_us: percentile(&full_us, 0.95),
            };
            println!(
                "PACE {{\"n\":{n},\"delay_ms\":{},\"commits\":{},\"elapsed_ms\":{},\"enqueue_p50_us\":{},\"enqueue_p95_us\":{},\"enqueue_mean_us\":{},\"full_p95_us\":{}}}",
                delay.as_millis(),
                stats.commits,
                stats.elapsed_ms,
                stats.enqueue_p50_us,
                stats.enqueue_p95_us,
                stats.enqueue_mean_us,
                stats.full_p95_us
            );
            stats
        }

        #[tokio::test]
        #[ignore]
        async fn group_commit_paced_100_per_s() {
            let stats = run_paced(std::time::Duration::ZERO, 4000).await;
            assert!(
                stats.full_p95_us < 500_000,
                "paced full_p95_us={} enqueue_p95_us={} commits={}",
                stats.full_p95_us,
                stats.enqueue_p95_us,
                stats.commits
            );
        }

        #[tokio::test]
        #[ignore]
        async fn group_commit_slow_commit_stays_under_bound() {
            let stats = run_paced(std::time::Duration::from_millis(15), 4000).await;
            assert!(
                stats.commits < 4000,
                "a 15 ms commit at 100/s must group waiting parts, commits={}",
                stats.commits
            );
            assert!(
                stats.full_p95_us < 250_000,
                "with a ~15-20 ms commit, per-part p95 stays under 250 ms, full_p95_us={} enqueue_p95_us={} commits={}",
                stats.full_p95_us,
                stats.enqueue_p95_us,
                stats.commits
            );
        }

        /// LOW17-R-101: the drain may be aborted at any diagnostic await. In particular,
        /// even a second Busy on the single path must leave both commits ahead of that cut.
        #[tokio::test]
        async fn test_011_05_pk4c_fallback_stores_every_part_before_diagnostics() {
            let delays = fallback_delays(true).await;
            // PK4C-R-131: both share the group's 50 ms retry. Only the first retries
            // another 50 ms, even if the group wait alone already exceeded 100 ms.
            let [first, second] = delays.as_slice() else {
                panic!("expected both diagnostics: {delays:?}");
            };
            assert!(*second >= 50, "group wait: {delays:?}");
            assert!(*first >= *second + 50, "group plus first part: {delays:?}");
        }

        /// PK4C-R-130: a direct group refusal can still meet Busy on the first part.
        #[tokio::test]
        async fn test_011_05_pk4c_fallback_without_group_busy_stores_every_part_before_diagnostics()
        {
            let delays = fallback_delays(false).await;
            assert!(
                matches!(delays.as_slice(), [first] if *first >= 50),
                "{delays:?}"
            );
        }

        async fn fallback_delays(group_busy: bool) -> Vec<u64> {
            #[derive(Debug, Default)]
            struct BusyFallback {
                job: Mutex<&'static str>,
                group_busy: bool,
                group: AtomicUsize,
                single: AtomicUsize,
                diagnostics: AtomicUsize,
            }
            impl FaultHooks for BusyFallback {
                fn before_job(&self, job: &'static str) {
                    *self.job.lock().expect("job") = job;
                    if job == "Commit" {
                        self.diagnostics.fetch_add(1, Ordering::SeqCst);
                    }
                }
                fn before_commit(&self) -> Result<(), PersistError> {
                    match *self.job.lock().expect("job") {
                        "PublicGroup"
                            if self.group.fetch_add(1, Ordering::SeqCst) == 0
                                && self.group_busy =>
                        {
                            Err(PersistError::Busy("group".into()))
                        }
                        "PublicGroup" => Err(PersistError::Storage("fallback".into())),
                        "Public" if self.single.fetch_add(1, Ordering::SeqCst) == 0 => {
                            Err(PersistError::Busy("first part".into()))
                        }
                        _ => Ok(()),
                    }
                }
            }
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(BusyFallback {
                group_busy,
                ..BusyFallback::default()
            });
            let (store, _) = open_store(&dir, hooks.clone()).await;
            let before = hooks.diagnostics.load(Ordering::SeqCst);
            let mut receiver = send_all(&[("first", "one"), ("second", "two")]).await;
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            assert_eq!(
                hooks.group.load(Ordering::SeqCst),
                if group_busy { 2 } else { 1 }
            );
            assert_eq!(hooks.single.load(Ordering::SeqCst), 3);
            let events = store.reader().expect("reader").events("r").expect("events");
            let mut delays = Vec::new();
            let order: Vec<_> = events
                .iter()
                .filter_map(|(kind, p)| match kind.as_str() {
                    "public.message" => p["native_item_id"].as_str(),
                    "runner.diagnostic" if p["reason"] == "public_storage_backpressure" => {
                        delays.push(p["blocked_ms"].as_u64().expect("blocked_ms"));
                        Some("diagnostic")
                    }
                    _ => None,
                })
                .collect();
            if group_busy {
                assert_eq!(order, ["first", "second", "diagnostic", "diagnostic"]);
            } else {
                assert_eq!(order, ["first", "second", "diagnostic"]);
            }
            assert_eq!(
                hooks.diagnostics.load(Ordering::SeqCst) - before,
                if group_busy { 2 } else { 1 },
                "one write per diagnostic identity"
            );
            assert_eq!(receiver.loss.summary().unrecorded, 0);
            delays
        }

        /// C5SSE-R-355: a group that hits `Busy` and then a non-`Busy` error falls back one by one and still
        /// records a `public_storage_backpressure` diagnostic for the blocked duration.
        #[tokio::test]
        async fn test_064_05_c5sse_r355_busy_then_non_busy_group_records_backpressure() {
            #[derive(Debug)]
            struct BusyThenStorage(std::sync::atomic::AtomicUsize);
            impl hoh_core::persistence::FaultHooks for BusyThenStorage {
                fn before_commit(&self) -> Result<(), PersistError> {
                    match self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                        0 => Err(PersistError::Busy("busy once".into())),
                        1 => Err(PersistError::Storage("non-busy group failure".into())),
                        _ => Ok(()),
                    }
                }
            }
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(BusyThenStorage(std::sync::atomic::AtomicUsize::new(0)));
            let (store, _path) = open_store(&dir, hooks).await;
            let (publisher, mut receiver) = open_channel();
            publisher
                .send(message("r355-0", "body 0"))
                .await
                .expect("queued");
            publisher
                .send(message("r355-1", "body 1"))
                .await
                .expect("queued");
            drop(publisher);
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            let events = store.reader().expect("reader").events("r").expect("events");
            let diagnostics: Vec<_> = events
                .iter()
                .filter(|(kind, payload)| {
                    kind == "runner.diagnostic"
                        && payload["reason"] == "public_storage_backpressure"
                })
                .collect();
            assert_eq!(
                diagnostics.len(),
                2,
                "C5SSE-R-355: Busy followed by non-Busy fallback must record one backpressure diagnostic per group member (2), got {}",
                diagnostics.len()
            );
            for (_, payload) in &diagnostics {
                assert_eq!(
                    payload["attempt_id"], "a",
                    "C5SSE-R-355: backpressure diagnostic must carry attempt_id"
                );
                assert_eq!(
                    payload["role_epoch"], 1,
                    "C5SSE-R-355: backpressure diagnostic must carry role_epoch"
                );
                let blocked_ms = payload["blocked_ms"]
                    .as_u64()
                    .expect("C5SSE-R-355: backpressure diagnostic must carry numeric blocked_ms");
                assert!(
                    (50..60_000).contains(&blocked_ms),
                    "C5SSE-R-355: blocked_ms must reflect the 50ms Busy backoff and be plausible, got {blocked_ms}"
                );
            }
            let stored_items: Vec<&str> = events
                .iter()
                .filter(|(kind, _)| kind == "public.message")
                .filter_map(|(_, payload)| payload["native_item_id"].as_str())
                .collect();
            assert_eq!(
                stored_items,
                vec!["r355-0", "r355-1"],
                "C5SSE-R-355: every part of the group must be stored after fallback"
            );
        }

        /// LOW17-R-100: a group that falls back on a non-`Busy` error without hitting `Busy` first
        /// must record 0 `public_storage_backpressure` diagnostics and still store every part.
        #[tokio::test]
        async fn test_064_05_c5sse_r355_non_busy_fallback_without_busy_records_zero_backpressure() {
            #[derive(Debug)]
            struct StorageOnce(std::sync::atomic::AtomicUsize);
            impl hoh_core::persistence::FaultHooks for StorageOnce {
                fn before_commit(&self) -> Result<(), PersistError> {
                    if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        Err(PersistError::Storage("non-busy group failure".into()))
                    } else {
                        Ok(())
                    }
                }
            }
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(StorageOnce(std::sync::atomic::AtomicUsize::new(0)));
            let (store, _path) = open_store(&dir, hooks).await;
            let (publisher, mut receiver) = open_channel();
            publisher
                .send(message("r355-neg-0", "body 0"))
                .await
                .expect("queued");
            publisher
                .send(message("r355-neg-1", "body 1"))
                .await
                .expect("queued");
            drop(publisher);
            drain_received(&store, &mut receiver, "a", 1, "p", "r")
                .await
                .expect("drain");
            let events = store.reader().expect("reader").events("r").expect("events");
            let diagnostics = events
                .iter()
                .filter(|(kind, payload)| {
                    kind == "runner.diagnostic"
                        && payload["reason"] == "public_storage_backpressure"
                })
                .count();
            assert_eq!(
                diagnostics, 0,
                "LOW17-R-100: non-Busy fallback without Busy must record 0 backpressure diagnostics, got {diagnostics}"
            );
            let stored_items: Vec<&str> = events
                .iter()
                .filter(|(kind, _)| kind == "public.message")
                .filter_map(|(_, payload)| payload["native_item_id"].as_str())
                .collect();
            assert_eq!(
                stored_items,
                vec!["r355-neg-0", "r355-neg-1"],
                "LOW17-R-100: every part of the group must be stored after non-Busy fallback"
            );
        }

        /// C5SSE-R-454: `public_drain_lost` (drain panic) reconciles against the store just like `INTERRUPTED`.
        #[tokio::test]
        async fn test_064_05_c5sse_r454_drain_panic_reconciles_committed_parts() {
            super::super::take_upper_bound_lines();
            let dir = tempfile::tempdir().expect("dir");
            let (store, _path) = open_store(&dir, Arc::new(hoh_core::persistence::NoFaults)).await;
            let part = message("r454-committed", "body");
            store
                .record_public("a", 1, part.clone())
                .await
                .expect("committed");

            let (publisher, receiver) = open_channel();
            publisher.send(part).await.expect("queued");
            let loss = receiver.loss.clone();
            let task = tokio::spawn(async move {
                let _held = receiver;
                panic!("simulated drain panic");
                #[allow(unreachable_code)]
                Ok(())
            });
            let gap = drain_of(task, loss).finish(Some(&store)).await;
            drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(gap.reason, "public_drain_lost");
            assert_eq!(
                gap.unrecorded_parts, 0,
                "C5SSE-R-454: drain panic must reconcile already-committed parts: {gap:?}"
            );
            assert_eq!(gap.unrecorded_upper_bound, None);

            // Without a store, drain panic states reconciliation_unavailable.
            super::super::take_upper_bound_lines();
            let (publisher, receiver) = open_channel();
            publisher
                .send(message("r454-unavail", "body"))
                .await
                .expect("queued");
            let loss = receiver.loss.clone();
            let task = tokio::spawn(async move {
                let _held = receiver;
                panic!("simulated drain panic");
                #[allow(unreachable_code)]
                Ok(())
            });
            let gap = drain_of(task, loss).finish(None).await;
            drop(publisher);
            let gap = gap.expect("end gap");
            assert_eq!(gap.reason, "public_drain_lost");
            assert_eq!(
                gap.unrecorded_upper_bound.as_deref(),
                Some("reconciliation_unavailable"),
                "C5SSE-R-454: drain panic without store must state reconciliation_unavailable: {gap:?}"
            );
            assert_one_upper_bound_line("unrecorded_parts=1", "reconciliation_unavailable");
        }
    }
}
