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
    /// Where the held answers' registrations it could not store are kept for the attempt's end ([`Drain::drop`]).
    shared: Option<Arc<Shared>>,
}
/// What the process-end gap says: why the public stream ended early, and what of it was lost (M4T09R-301). The store
/// builds its event with the attempt's identity in the attempt's end transaction (DC-M4T09c).
fn end_gap(
    reason: &str,
    loss: &hoh_agents::public_stream::LossSummary,
) -> hoh_core::public_output::PublicEndGap {
    hoh_core::public_output::PublicEndGap {
        reason: reason.to_owned(),
        first_dropped_offset: loss.first_offset,
        dropped_parts: loss.dropped,
        unrecorded_parts: loss.unrecorded,
        dropped_bytes: loss.bytes,
        frames_after_close: loss.frames_after_close,
    }
}
/// Pauses before the second and third attempt at a dropped body's gap: all three take well under one quiet period
/// (M4T09R-300).
const GAP_RETRY: [Duration; 2] = [Duration::from_millis(50), Duration::from_millis(100)];
impl Drain {
    pub(super) fn start(shared: Arc<Shared>, executor: Arc<dyn Executor>, work: Work) -> Self {
        let mut loss = hoh_agents::public_stream::Loss::default();
        let kept = shared.clone();
        let task = executor.take_public_stream(&work).map(|mut receiver| {
            loss = receiver.loss.clone();
            let attempt = work.attempt_id.clone();
            let epoch = work.assignment.role_epoch;
            let project = work.project_id.clone();
            let run = work.run_id.clone();
            super::begun::spawn(async move {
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
    /// The process-end gap, if the stream ended early or lost output that no gap of its own records.
    pub(super) async fn finish(mut self) -> Option<hoh_core::public_output::PublicEndGap> {
        let reason = if let Some(task) = self.task.as_mut() {
            // Local storage cannot hold up process end, cancellation or the runner's budget accounting indefinitely.
            match tokio::time::timeout(Duration::from_secs(1), &mut *task).await {
                Ok(Ok(Ok(()))) => None,
                Ok(Ok(Err(reason))) => Some(reason),
                Ok(Err(_)) => Some("public_drain_lost"),
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    Some("public_storage_interrupted_at_process_end")
                }
            }
        } else {
            None
        };
        let loss = self.loss.summary();
        match reason {
            Some(reason) => Some(end_gap(reason, &loss)),
            None if loss.needs_gap() => Some(end_gap("public_output_lost", &loss)),
            None => None,
        }
    }
}
impl Drop for Drain {
    /// Aborts the drain (a cancel aborts the runner, [`Drain::finish`] one that outlasts its wait) and keeps the held
    /// answers' registrations it had not stored for the attempt's end, which writes each with its gap in that end's
    /// transaction (CR-054 section 3.6; M4-T11 S2-b' fix 1, review A probe c: a cancel while public storage is busy).
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
        let registrations = self.loss.unsettled_registrations();
        if let Some(shared) = &self.shared
            && !registrations.is_empty()
        {
            shared.store.keep_unwritten_public(
                &self.work.attempt_id,
                self.work.assignment.role_epoch,
                registrations,
            );
        }
        self.executor.release_public_stream(&self.work);
    }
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

/// `max_parts` and `max_bytes` bound a group. This revision still stores one part per commit.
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
    let _limits = (max_parts, max_bytes);
    while let Some(pending) = receiver.recv().await {
        store_one(store, receiver, attempt, epoch, project, run, pending).await;
    }
    Ok(())
}

/// Today's path for one part: `Busy` retries, any other error records that part's gap.
async fn store_one(
    store: &hoh_core::persistence::Store,
    receiver: &mut hoh_agents::public_stream::Receiver,
    attempt: &str,
    epoch: i64,
    project: &str,
    run: &str,
    pending: hoh_agents::public_stream::Pending,
) {
    let part = &pending.part;
    let mut blocked = None;
    let mut since = None;
    let mut persisted = false;
    loop {
        match store.record_public(attempt, epoch, part.clone()).await {
            Ok(_) => {
                persisted = true;
                break;
            }
            Err(PersistError::Busy(_)) => {
                if blocked.is_none() {
                    blocked = Some(receiver.backpressure.blocked());
                    since = Some(std::time::Instant::now());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // Low space, a full state DB and any other refusal drop this body: storage must not stall
            // the agent. Its gap takes the body's place (DC-M4T09a, M4T09R-300).
            Err(err) => {
                drop(blocked.take());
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
    drop(blocked);
    if persisted && let Some(since) = since {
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
                "blocked_ms": u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX),
            }),
        };
        commit_best_effort(store, event, "public_storage_backpressure").await;
    }
    drop(pending);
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
            tokio::time::timeout(Duration::from_millis(20), drain.finish())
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
        use super::super::{drain_limited, drain_received};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex};

        use hoh_core::persistence::{FaultHooks, Options, PersistError, Store};
        use hoh_core::public_output::{PublicKind, PublicPart};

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

        fn open_store(dir: &tempfile::TempDir, faults: Arc<dyn FaultHooks>) -> (Store, PathBuf) {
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
            hoh_core::persistence::debug_seed_public_attempt(&path).expect("attempt seed");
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
            lock: Mutex<Option<hoh_core::persistence::DebugImmediateLock>>,
        }

        impl FaultHooks for BusyHold {
            fn before_job(&self, job: &'static str) {
                *self.job.lock().expect("job") = job;
                if !matches!(job, "Public" | "PublicGroup") {
                    return;
                }
                let n = self.started.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let held = hoh_core::persistence::DebugImmediateLock::hold(&self.path)
                        .expect("write lock");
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
            let (store, _) = open_store(&dir, hooks.clone());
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
            let got: Vec<_> = events
                .iter()
                .map(|(_, payload)| payload["native_item_id"].as_str().unwrap_or("").to_owned())
                .collect();
            let want: Vec<_> = (0..20).map(|i| format!("p{i:02}")).collect();
            assert_eq!(got, want, "seqs follow channel order");
        }

        #[tokio::test]
        async fn test_011_05_one_waiting_part_is_one_public_commit() {
            let dir = tempfile::tempdir().expect("dir");
            let hooks = Arc::new(PublicJobs::new());
            let (store, _) = open_store(&dir, hooks.clone());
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
            let (store, _) = open_store(&dir, hooks.clone());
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
            hoh_core::persistence::debug_seed_public_attempt(&path).expect("attempt seed");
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
            hoh_core::persistence::debug_seed_public_attempt(&path).expect("attempt seed");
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
            let (store, _) = open_store(&dir, hooks.clone());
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
    }
}
