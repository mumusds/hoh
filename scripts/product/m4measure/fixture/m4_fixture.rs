//! m4_fixture: the old-schema fixture driver of the M4 release measurement (docs/adr/ADR-042.md decision 3,
//! `fixture_build`; CR-028 §5.1 CR28D-301).
//!
//! Not part of the candidate's workspace: scripts/product/m4measure copies it into the unpacked old-schema producer
//! (cc2c2df6) as `crates/hoh-app/examples/m4_fixture.rs` and builds it there with that tree's own Cargo.lock, so it is
//! compiled against the old Persistence and its single writer. It writes only through the public `Store` calls of that
//! tree (no SQL, no candidate writer, no debug hook); each call is one writer request with its own ACK and fsync, every
//! batch of events at most 500 rows and 1 MiB, the durability PRAGMAs as `Store::open` sets them. The calls and their
//! places in the old tree are listed in scripts/product/m4measure/fixture/CALLS.md.
//!
//!     m4_fixture build --project DIR --hoh OLD_HOH --runs R --iterations K --events E --objects O --object-bytes B \
//!         [--events-at tail|ends]
//!
//! makes `DIR/.hoh/state.db` and its objects, closes the store and prints one JSON line: the counts, the store's
//! watermark and the time of each part (CLOCK_MONOTONIC differences, seconds).

use hoh_core::decision::{Context, Proposal};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{
    ArtifactRow, AttemptFacts, CommandOutcome, Decided, DispatchNotice, Ending, Input, Intent,
    KeptObject, NewEvent, Observed, Options, RunTarget, SessionGrant, SpecAction, SpecFiles,
    SpecRequest, SpecReviewIntake, Store, SubmitCommand,
};
use hoh_core::protocol::{ApproveSpec, DecisionPayload, RunState, SpecDecision};
use hoh_core::reconcile::EffectState;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The largest batch of one write (CR28D-301): an attempt's end carries at most FILLER_MAX of the fixture's events,
/// leaving room under BATCH_ROWS for the rows its own end writes; their bytes are checked against BATCH_BYTES.
const BATCH_ROWS: usize = 500;
const BATCH_BYTES: usize = 1 << 20;
const FILLER_MAX: usize = 400;
/// The event kind of the attempt lines the fixture adds through `Ending.observed.events` (the old tree has no
/// per-line producer before M4-T09; see CALLS.md).
const FILLER_KIND: &str = "attempt.fixture_line";

#[derive(Debug, Clone)]
struct Args {
    project: PathBuf,
    hoh: PathBuf,
    runs: usize,
    iterations: usize,
    events: usize,
    objects: usize,
    object_bytes: usize,
    /// Where the fixture's events go: `ends` (each attempt's end, `Ending.observed.events`) or `tail` (after every
    /// run's iterations, `Store::commit` batches of the attempts' events).
    events_at: EventsAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventsAt {
    Ends,
    Tail,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let usage = "usage: m4_fixture build --project DIR --hoh OLD_HOH --runs R --iterations K --events E \
                 --objects O --object-bytes B [--events-at tail|ends]";
    let Some((first, rest)) = args.split_first() else {
        return Err(usage.into());
    };
    if first != "build" || rest.len() % 2 != 0 {
        return Err(usage.into());
    }
    let mut seen = std::collections::BTreeMap::new();
    for pair in rest.chunks(2) {
        if seen.insert(pair[0].as_str(), pair[1].as_str()).is_some() {
            return Err(format!("{} given twice", pair[0]));
        }
    }
    let take = |name: &str| {
        seen.get(name)
            .copied()
            .ok_or_else(|| format!("{name} missing; {usage}"))
    };
    let count = |name: &str| -> Result<usize, String> {
        let n: usize = take(name)?
            .parse()
            .map_err(|_| format!("{name}: not a count"))?;
        if n == 0 {
            Err(format!("{name}: must be at least 1"))
        } else {
            Ok(n)
        }
    };
    let parsed = Args {
        project: PathBuf::from(take("--project")?),
        hoh: PathBuf::from(take("--hoh")?),
        runs: count("--runs")?,
        iterations: count("--iterations")?,
        events: count("--events")?,
        objects: count("--objects")?,
        object_bytes: count("--object-bytes")?,
        events_at: match seen.get("--events-at").copied().unwrap_or("tail") {
            "ends" => EventsAt::Ends,
            "tail" => EventsAt::Tail,
            other => return Err(format!("--events-at {other}: ends or tail")),
        },
    };
    if seen.len() != 7 + usize::from(seen.contains_key("--events-at")) {
        return Err(usage.into());
    }
    Ok(parsed)
}

/// What is still to be made: events up to `events` in all (counted by the store's watermark), and objects.
#[derive(Debug)]
struct Quota {
    events: usize,
    objects_left: usize,
    object_bytes: usize,
    /// Developer, QA and reviewer attempts still to end, and developer attempts still to run.
    attempts_left: usize,
    developers_left: usize,
    objects_made: usize,
    filler_made: usize,
    max_filler: usize,
    max_filler_bytes: usize,
    events_at: EventsAt,
    /// Each ended attempt's run and id, in order (where `tail` puts the events).
    ended: Vec<(String, String)>,
}

impl Quota {
    /// The fixture events of the next attempt's end: an even share of what the watermark still lacks.
    fn filler(
        &mut self,
        run: &str,
        attempt: &str,
        watermark: i64,
    ) -> R<Vec<(String, String, Value)>> {
        self.ended.push((run.to_owned(), attempt.to_owned()));
        if self.events_at == EventsAt::Tail {
            self.attempts_left = self.attempts_left.saturating_sub(1);
            return Ok(Vec::new());
        }
        let have = usize::try_from(watermark.max(0))?;
        let lacking = self.events.saturating_sub(have);
        let n = lacking.div_ceil(self.attempts_left.max(1));
        self.attempts_left = self.attempts_left.saturating_sub(1);
        if n > FILLER_MAX {
            return Err(format!(
                "{lacking} events still lacking over {} attempts: more than {FILLER_MAX} per end; \
                more iterations are needed",
                self.attempts_left + 1
            )
            .into());
        }
        let events: Vec<(String, String, Value)> = (0..n)
            .map(|i| {
                let n = self.filler_made + i;
                (format!("fixture/line/{i}"), FILLER_KIND.to_owned(),
                 json!({"attempt_id": attempt, "n": n, "text": format!("M4 fixture line {n} of attempt {attempt}")}))
            })
            .collect();
        let bytes: usize = events
            .iter()
            .map(|(k, kind, p)| k.len() + kind.len() + p.to_string().len())
            .sum();
        if bytes > BATCH_BYTES / 2 {
            return Err(format!("{attempt}: {bytes} bytes of fixture events in one end").into());
        }
        self.filler_made += n;
        self.max_filler = self.max_filler.max(n);
        self.max_filler_bytes = self.max_filler_bytes.max(bytes);
        Ok(events)
    }

    /// How many objects the next developer attempt keeps: an even share of those left.
    fn objects(&mut self) -> usize {
        let n = self.objects_left.div_ceil(self.developers_left.max(1));
        self.developers_left = self.developers_left.saturating_sub(1);
        self.objects_left -= n;
        self.objects_made += n;
        n
    }
}

/// Each Store call's count and seconds, for the report (where the time of an iteration goes).
static CALLS: std::sync::Mutex<std::collections::BTreeMap<&'static str, (u64, f64)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

async fn timed<T>(name: &'static str, call: impl std::future::Future<Output = T>) -> T {
    let t = Instant::now();
    let out = call.await;
    if let Ok(mut calls) = CALLS.lock() {
        let entry = calls.entry(name).or_default();
        entry.0 += 1;
        entry.1 += t.elapsed().as_secs_f64();
    }
    out
}

fn record(name: &'static str, t: Instant) {
    if let Ok(mut calls) = CALLS.lock() {
        let entry = calls.entry(name).or_default();
        entry.0 += 1;
        entry.1 += t.elapsed().as_secs_f64();
    }
}

fn calls_json() -> Value {
    let calls = CALLS.lock().map(|c| c.clone()).unwrap_or_default();
    json!(
        calls
            .into_iter()
            .map(|(name, (n, s))| (name.to_owned(), json!({"calls": n, "seconds": s})))
            .collect::<serde_json::Map<_, _>>()
    )
}

/// The fixture's events after every run's iterations: what the watermark still lacks, spread evenly over the ended
/// attempts in their order, each event as the old `attempt_event` writes one (crates/hoh-core/src/persistence/
/// attempts.rs:331-352 at cc2c2df6: Progress, the attempt's run, id `child_id(attempt, name)`), in `Store::commit`
/// batches of at most BATCH_ROWS rows and BATCH_BYTES bytes, each its own transaction, ACK and fsync.
async fn tail(store: &Store, project_id: &str, quota: &mut Quota) -> R {
    let have = usize::try_from((*store.watermark().borrow()).max(0))?;
    let lacking = quota.events.saturating_sub(have);
    let ended = std::mem::take(&mut quota.ended);
    let attempts = ended.len().max(1);
    let mut batch: Vec<NewEvent> = Vec::new();
    let mut bytes = 0usize;
    let mut made = 0usize;
    for (i, (run, attempt)) in ended.iter().enumerate() {
        let share = lacking * (i + 1) / attempts - lacking * i / attempts;
        for line in 0..share {
            let n = made;
            made += 1;
            let event = NewEvent {
                intent: Intent::Progress,
                project_id: project_id.to_owned(),
                event_id: hoh_core::ids::child_id(attempt, &format!("fixture/line/{line}")),
                run_id: Some(run.clone()),
                kind: FILLER_KIND.to_owned(),
                payload: json!({"attempt_id": attempt, "n": n, "text": format!("M4 fixture line {n} of attempt {attempt}")}),
            };
            let size =
                event.event_id.len() + event.kind.len() + event.payload.to_string().len() + 64;
            if batch.len() == BATCH_ROWS || bytes + size > BATCH_BYTES {
                flush(store, &mut batch, &mut bytes, quota).await?;
            }
            bytes += size;
            batch.push(event);
        }
    }
    flush(store, &mut batch, &mut bytes, quota).await?;
    quota.filler_made += made;
    Ok(())
}

async fn flush(
    store: &Store,
    batch: &mut Vec<NewEvent>,
    bytes: &mut usize,
    quota: &mut Quota,
) -> R {
    if batch.is_empty() {
        return Ok(());
    }
    quota.max_filler = quota.max_filler.max(batch.len());
    quota.max_filler_bytes = quota.max_filler_bytes.max(*bytes);
    let events = std::mem::take(batch);
    *bytes = 0;
    let committed = timed(
        "commit",
        store.commit(hoh_core::persistence::Commit {
            events,
            ..Default::default()
        }),
    )
    .await?;
    if committed.event_seqs.is_empty() {
        return Err("a fixture batch wrote no event".into());
    }
    Ok(())
}

/// `n` bytes no other object of the fixture has: a SHA-256 chain from its label.
fn object_bytes(label: &str, n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n + 32);
    let mut block = Sha256::digest(label.as_bytes());
    while out.len() < n {
        out.extend_from_slice(&block);
        block = Sha256::digest(block);
    }
    out.truncate(n);
    out
}

/// The time of each part of the build, in seconds.
#[derive(Debug, Default)]
struct Timings {
    parts: std::collections::BTreeMap<&'static str, f64>,
}

/// Seconds spent keeping the fixture's objects and registering them.
#[derive(Debug, Default)]
struct Times {
    objects: f64,
    register: f64,
}

impl Timings {
    fn add(&mut self, part: &'static str, since: Instant) {
        *self.parts.entry(part).or_default() += since.elapsed().as_secs_f64();
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse(&args) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("m4_fixture: {e}");
            return std::process::ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("m4_fixture: tokio: {e}");
            return std::process::ExitCode::from(1);
        }
    };
    match runtime.block_on(build(args)) {
        Ok(report) => {
            println!("{report}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("m4_fixture: {e}");
            std::process::ExitCode::from(1)
        }
    }
}

async fn build(args: Args) -> R<Value> {
    let started = Instant::now();
    let mut timings = Timings::default();
    let project = std::fs::canonicalize(&args.project)?;
    let hoh = std::fs::canonicalize(&args.hoh)?;
    std::fs::create_dir_all(project.join(".hoh"))?;
    let db = project.join(".hoh/state.db");
    if db.exists() {
        return Err(format!(
            "{} exists: the fixture is made once, into a new store",
            db.display()
        )
        .into());
    }
    let t = Instant::now();
    let store = open(&db, &hoh)?;
    timings.add("fixed", t);
    let world = World::begin(&store, &project).await?;
    let mut quota = Quota {
        events: args.events,
        objects_left: args.objects,
        object_bytes: args.object_bytes,
        attempts_left: args.runs * args.iterations * 3,
        developers_left: args.runs * args.iterations,
        objects_made: 0,
        filler_made: 0,
        max_filler: 0,
        max_filler_bytes: 0,
        events_at: args.events_at,
        ended: Vec::new(),
    };
    let mut times = Times::default();
    let mut runs = Vec::new();
    for r in 0..args.runs {
        let t = Instant::now();
        let mut run = world.start_run(&store, r).await?;
        world.review_spec(&store, &project, &mut run).await?;
        let task = world.plan(&store, &run).await?;
        timings.add("setup", t);
        for k in 0..args.iterations {
            let t = Instant::now();
            let done = world
                .develop(&store, &project, &run, &task, k, &mut quota, &mut times)
                .await?;
            let hoh_core::persistence::WriterCompleted::Verifying { candidate_id, .. } = done
            else {
                return Err(format!("{}: iteration {k}: {done:?}", run.run_id).into());
            };
            for role in ["qa", "reviewer"] {
                world
                    .verify(&store, &project, &run, &candidate_id, role, k, &mut quota)
                    .await?;
            }
            let reconciled = timed(
                "reconcile_verification",
                store.reconcile_verification(&run.run_id, Default::default()),
            )
            .await?;
            if !reconciled
                .closed
                .iter()
                .any(|(_, verdict)| verdict == "repair")
            {
                return Err(format!("{}: iteration {k}: {reconciled:?}", run.run_id).into());
            }
            timings.add("iterations", t);
        }
        if args.events_at == EventsAt::Ends {
            let t = Instant::now();
            world.end(&store, &mut run).await?;
            timings.add("ends", t);
        } else {
            let t = Instant::now();
            world.pause(&store, &mut run).await?;
            timings.add("ends", t);
            runs.push(run);
        }
    }
    if args.events_at == EventsAt::Tail {
        let t = Instant::now();
        for run in &mut runs {
            world.resume(&store, run).await?;
        }
        timings.add("ends", t);
        let t = Instant::now();
        tail(&store, &world.project_id, &mut quota).await?;
        timings.add("events", t);
        let t = Instant::now();
        for run in &mut runs {
            world.end(&store, run).await?;
        }
        timings.add("ends", t);
    }
    if quota.objects_left != 0 || *store.watermark().borrow() < i64::try_from(args.events)? {
        return Err(format!("fixture short: {quota:?}").into());
    }
    // The objects' share of the iterations, apart (extrapolated by objects, not by iterations).
    let objects_s = times.objects;
    if let Some(it) = timings.parts.get_mut("iterations") {
        *it -= objects_s;
    }
    timings.parts.insert("objects", objects_s);
    let watermark = *store.watermark().borrow();
    let pragmas = store.writer_pragmas().await?;
    let t = Instant::now();
    let ended = store.writer_ended();
    drop(store);
    if !ended.await {
        return Err("the old writer ended early (a panic)".into());
    }
    timings.add("fixed", t);
    Ok(json!({
        "db": db,
        "watermark": watermark,
        "pragmas": {"journal_mode": pragmas.journal_mode, "synchronous": pragmas.synchronous,
            "foreign_keys": pragmas.foreign_keys, "busy_timeout_ms": pragmas.busy_timeout_ms},
        "counts": {"runs": args.runs, "iterations": args.runs * args.iterations, "objects": quota.objects_made,
            "object_bytes": quota.object_bytes, "fixture_events": quota.filler_made},
        "batches": {"max_fixture_events_per_end": quota.max_filler, "max_fixture_event_bytes_per_end":
            quota.max_filler_bytes, "rows_max": BATCH_ROWS, "bytes_max": BATCH_BYTES},
        "register_s": times.register,
        "calls": calls_json(),
        "timings_s": timings.parts,
        "total_s": started.elapsed().as_secs_f64(),
    }))
}

/// The old store, its WAL self-test run by the old `hoh` (not by this example, whose `current_exe` has no probe).
fn open(db: &Path, hoh: &Path) -> R<Store> {
    let probe = ProbeCommand {
        program: hoh.to_owned(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    };
    Ok(Store::open(
        db,
        Options {
            wal_probe: Some(probe),
            ..Options::new(hoh_core::spawn::Direct::shared())
        },
    )?)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// A UUIDv4-shaped id derived from `label`, so a fixture of the same size has the same ids (the host's `new_id` is
/// random and crate-private).
fn uuid(label: &str) -> String {
    let d = Sha256::digest(label.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The specification every run adopts: one requirement with one criterion, in the Markdown template the old tree's
/// tests write (crates/hoh-app/tests/common/spec.rs at cc2c2df6).
const SPEC_PATH: &str = "docs/spec/m4-fixture.md";
const SPEC: &str = "# 用户\nM4 fixture\n# 范围\nM4 fixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n\
    ## REQ-900 M4 fixture requirement\n### AC-900-01\ngiven: fixture\nwhen: checked\nthen: fixture result\n\
    check: integration\n";

/// The roles with a session of their own (the commander has none: `decide` compares epochs only).
const STAFFED: [(&str, &str); 3] = [("developer", "claude"), ("qa", "pi"), ("reviewer", "codex")];
const CAPABILITIES: [&str; 3] = ["structured_events", "command_execution", "resume"];

/// The project, its host epoch and the specification.
struct World {
    project_id: String,
    spec: hoh_core::specindex::Index,
    sources: Vec<hoh_core::specindex::Source>,
}

/// One run as the fixture follows it.
#[derive(Debug)]
struct Run {
    run_id: String,
    revision: i64,
}

/// A dispatched attempt, received and RUNNING.
#[derive(Debug)]
struct Running {
    notice: DispatchNotice,
}

/// 40 hex digits named by `label`: a commit or tree id of the fixture (no git repository is read by these calls).
fn git_id(label: &str) -> String {
    sha256(label.as_bytes())[..40].to_owned()
}

/// `bytes` kept as an object of the project, as the host keeps a raw log (crates/hoh-app/src/host/product.rs:1600-1640
/// at cc2c2df6).
fn keep(project: &Path, bytes: &[u8], kind: &str, name: &str) -> R<ArtifactRow> {
    let t = Instant::now();
    let sha256 = hoh_core::objects::put(project, bytes)?;
    record(
        if bytes.len() >= 16384 {
            "objects::put (large)"
        } else {
            "objects::put (small)"
        },
        t,
    );
    let mime = if name.ends_with(".jsonl") || name.ends_with(".json") {
        "application/x-ndjson"
    } else {
        "text/plain"
    };
    Ok(ArtifactRow {
        path: hoh_core::objects::relative_path(&sha256),
        sha256,
        bytes: u64::try_from(bytes.len())?,
        mime: if name.ends_with(".json") {
            "application/json".to_owned()
        } else {
            mime.to_owned()
        },
        kind: kind.to_owned(),
        name: name.to_owned(),
    })
}

fn ending(observed: Observed) -> Ending {
    Ending {
        success: true,
        detail: "SETTLED".to_owned(),
        class: hoh_core::retry::FailureClass::Transient { retry_after: None },
        at: std::time::SystemTime::now(),
        draw: 0,
        observed,
        unknown_effect: false,
    }
}

impl World {
    async fn begin(store: &Store, project: &Path) -> R<World> {
        let repo = project.to_string_lossy().into_owned();
        let start = store.begin_host(&uuid("m4-fixture/project"), &repo).await?;
        let sources = vec![hoh_core::specindex::Source {
            path: SPEC_PATH.to_owned(),
            bytes: SPEC.as_bytes().to_vec(),
        }];
        let spec = hoh_core::specindex::generate_index(&sources)?;
        Ok(World {
            project_id: start.project_id,
            spec,
            sources,
        })
    }

    /// A command as the host's `POST /v1/commands` makes it (crates/hoh-app/src/host/http.rs:1080-1129 at cc2c2df6).
    #[allow(clippy::too_many_arguments)]
    fn command(
        &self,
        label: &str,
        kind: &str,
        run_id: &str,
        revision: i64,
        payload: Value,
        target: RunTarget,
        event_kind: &str,
    ) -> SubmitCommand {
        let command_id = uuid(&format!("{label}/command"));
        let key = uuid(&format!("{label}/key"));
        let body = json!({"command_id": command_id, "idempotency_key": key, "kind": kind,
            "run_id": if kind == "StartRun" { Value::Null } else { json!(run_id) },
            "expected_revision": revision, "payload": payload});
        let mut event_payload = json!({"command_id": command_id});
        if kind == "StartRun"
            && let (Some(all), Some(more)) = (event_payload.as_object_mut(), payload.as_object())
        {
            all.extend(more.clone());
        }
        SubmitCommand {
            command_id,
            idempotency_key: key,
            kind: kind.to_owned(),
            run_id: run_id.to_owned(),
            expected_revision: revision,
            payload,
            payload_sha256: sha256(&serde_json::to_vec(&body).unwrap_or_default()),
            target,
            event: NewEvent {
                intent: Intent::Progress,
                project_id: self.project_id.clone(),
                event_id: uuid(&format!("{label}/event")),
                run_id: Some(run_id.to_owned()),
                kind: event_kind.to_owned(),
                payload: event_payload,
            },
            outbox: None,
        }
    }

    async fn submit(&self, store: &Store, command: SubmitCommand) -> R<i64> {
        let kind = command.kind.clone();
        match store.submit_command(command).await? {
            CommandOutcome::Accepted { revision, .. } => Ok(revision),
            other => Err(format!("{kind}: {other:?}").into()),
        }
    }

    /// StartRun (BLOCKED on runtime:no_spec in a new project), ApproveSpec, the no_spec question answered `adopt`,
    /// a session for each staffed role, then CREATED -> DISCOVERING -> (baseline) -> SPECIFYING.
    async fn start_run(&self, store: &Store, r: usize) -> R<Run> {
        let label = format!("run/{r}");
        let run_id = uuid(&label);
        let config = hoh_core::config::Config::default();
        let goal =
            json!({"goal": format!("M4 fixture run {r}"), "mode": "AUTO", "interactive": false});
        let start = RunTarget::Start {
            project: config.project.clone(),
            mode: "AUTO".to_owned(),
            budget: config.budget.clone(),
            policy: config.supervision.policy.clone(),
            max_discussion_rounds: config.supervision.max_discussion_rounds,
            assumptions: Default::default(),
            unattended: true,
            mode_cycle: config.ui.mode_cycle.clone(),
        };
        let mut revision = self
            .submit(
                store,
                self.command(
                    &format!("{label}/start"),
                    "StartRun",
                    &run_id,
                    0,
                    goal,
                    start,
                    "run.created",
                ),
            )
            .await?;
        if self.state(store, &run_id)? == "BLOCKED" {
            let approve = ApproveSpec {
                spec_sha256: self.spec.sha256(),
                decision: SpecDecision::ApproveOnly,
                note: None,
            };
            let target = RunTarget::Specification(Box::new(SpecRequest {
                origin: hoh_core::origin::Origin::User,
                action: SpecAction::Approve(approve.clone()),
                files: Ok(SpecFiles {
                    sources: self.sources.clone(),
                    existing_index: Some(self.spec.bytes().to_vec()),
                    tracked_index: Some(self.spec.bytes().to_vec()),
                }),
            }));
            revision = self
                .submit(
                    store,
                    self.command(
                        &format!("{label}/approve"),
                        "ApproveSpec",
                        &run_id,
                        revision,
                        serde_json::to_value(&approve)?,
                        target,
                        "spec.changed",
                    ),
                )
                .await?;
            let question = hoh_core::ids::child_id(&run_id, "no_spec/question");
            let answer = RunTarget::Input(Input::Answer {
                question_id: question.clone(),
                answer: "adopt".to_owned(),
                choice_id: None,
            });
            revision = self
                .submit(
                    store,
                    self.command(
                        &format!("{label}/adopt"),
                        "AnswerQuestion",
                        &run_id,
                        revision,
                        json!({"question_id": question, "answer": "adopt"}),
                        answer,
                        "question.answer_accepted",
                    ),
                )
                .await?;
        }
        for (role, agent) in STAFFED {
            let bound = store
                .bind_session(SessionGrant {
                    run_id: run_id.clone(),
                    role: role.to_owned(),
                    role_epoch: 1,
                    agent: agent.to_owned(),
                    agent_version: "m4-fixture".to_owned(),
                    capabilities: json!(
                        CAPABILITIES
                            .iter()
                            .map(|c| (c.to_string(), json!(true)))
                            .collect::<serde_json::Map<_, _>>()
                    ),
                    identity: hoh_core::staffing::AgentIdentity {
                        launcher_path: format!("/m4-fixture/{agent}"),
                        launcher_sha256: sha256(agent.as_bytes()),
                        implementation_path: format!("/m4-fixture/{agent}"),
                        implementation_sha256: sha256(agent.as_bytes()),
                    },
                })
                .await?;
            if !bound {
                return Err(format!("{run_id}: {role}'s session not bound").into());
            }
        }
        let mut run = Run { run_id, revision };
        self.transition(store, &mut run, RunState::Discovering, "discover")
            .await?;
        if !store.record_baseline(&run.run_id, json!({})).await? {
            return Err(format!("{}: baseline not recorded", run.run_id).into());
        }
        run.revision = self.revision(store, &run.run_id)?;
        self.transition(store, &mut run, RunState::Specifying, "specify")
            .await?;
        Ok(run)
    }

    /// The run's specification review (REQ-031): opened, its reviewer task dispatched and run, its PASS report taken
    /// in with its end; then readiness settled (SPECIFYING -> READY) and the run started (READY -> RUNNING).
    async fn review_spec(&self, store: &Store, project: &Path, run: &mut Run) -> R {
        let Some(due) = store.reader()?.spec_review_due(&run.run_id)? else {
            // The revision's review passed in an earlier run of the project.
            store.settle_readiness(&run.run_id).await?;
            run.revision = self.revision(store, &run.run_id)?;
            return self.transition(store, run, RunState::Running, "run").await;
        };
        let commit = git_id(&format!("{}/spec-commit", run.run_id));
        if !store
            .open_spec_review(&run.run_id, &due.spec_id, &commit)
            .await?
        {
            return Err(format!("{}: specification review not opened", run.run_id).into());
        }
        let attempt = self.dispatch(store, run, "reviewer").await?;
        let id = attempt.notice.attempt_id.clone();
        let raw = keep(
            project,
            format!("{{\"type\":\"result\",\"attempt\":\"{id}\"}}\n").as_bytes(),
            "raw_log",
            "stdout.jsonl",
        )?;
        self.observe(store, &id, vec![raw.clone()]).await?;
        let work = store
            .reader()?
            .spec_review_work(&attempt.notice.task_id)?
            .ok_or("no review work")?;
        let session = attempt
            .notice
            .assignment
            .session_id
            .clone()
            .ok_or("reviewer without a session")?;
        let binding = hoh_core::verification::spec_report::Binding {
            review_id: work.review_id.clone(),
            attempt_id: id.clone(),
            spec_revision: work.spec_revision,
            spec_sha256: work.spec_sha256.clone(),
            git_commit: work.git_commit.clone(),
        };
        let kept = |value: &Value, kind: &str, name: &str| -> R<KeptObject> {
            let bytes = serde_json::to_vec(value)?;
            Ok(KeptObject {
                artifact: keep(project, &bytes, kind, name)?,
                bytes,
            })
        };
        let native = hoh_core::verification::spec_report::native(
            &binding,
            std::slice::from_ref(&session),
            &raw.sha256,
        )?;
        let native = kept(
            &native,
            "spec_review_native_attempt",
            "spec-review-attempt.json",
        )?;
        let reference = |a: &ArtifactRow| hoh_core::verification::report::ObjectRef {
            path: a.path.clone(),
            sha256: a.sha256.clone(),
        };
        let body = json!({"status": "PASS", "scope": ["docs/spec"], "findings": []});
        let report = hoh_core::verification::spec_report::build(
            &body,
            &session,
            &binding,
            &reference(&raw),
            &reference(&native.artifact),
        )?;
        let report = kept(&report, "spec_review_report", "spec-review-report.json")?;
        let intake = SpecReviewIntake {
            review_id: work.review_id,
            attempt_id: id.clone(),
            report: Some(report),
            native: Some(native),
            raw_sha256: raw.sha256.clone(),
            raw: raw.clone(),
        };
        let observed = Observed {
            artifacts: vec![raw],
            ..Observed::default()
        };
        if !store
            .finish_spec_review(&id, ending(observed), Some(intake))
            .await?
        {
            return Err(format!("{id}: specification review end not applied").into());
        }
        store.settle_readiness(&run.run_id).await?;
        run.revision = self.revision(store, &run.run_id)?;
        if self.state(store, &run.run_id)? != "READY" {
            return Err(format!(
                "{}: {} after its review, not READY",
                run.run_id,
                self.state(store, &run.run_id)?
            )
            .into());
        }
        self.transition(store, run, RunState::Running, "run").await
    }

    /// The run's one developer task (the old `import_plan`).
    async fn plan(&self, store: &Store, run: &Run) -> R<String> {
        let task_id = uuid(&format!("{}/task", run.run_id));
        let plan = json!({"tasks": [{"task_id": task_id, "title": "M4 fixture task", "role": "developer",
            "writer": true, "depends_on": [], "requirement_ids": ["REQ-900"]}]});
        let imported = store.import_plan(&run.run_id, plan).await?;
        if imported.task_ids != [task_id.clone()] {
            return Err(format!("{}: imported {imported:?}", run.run_id).into());
        }
        Ok(task_id)
    }

    /// Iteration `k`'s developer attempt: dispatched, its work observed, and completed with a new candidate frozen
    /// and accepted for verification (the old `complete_writer_attempt` with `WriterOutcome::Freeze`).
    #[allow(clippy::too_many_arguments)]
    async fn develop(
        &self,
        store: &Store,
        project: &Path,
        run: &Run,
        task: &str,
        k: usize,
        quota: &mut Quota,
        times: &mut Times,
    ) -> R<hoh_core::persistence::WriterCompleted> {
        let attempt = self.dispatch(store, run, "developer").await?;
        let id = attempt.notice.attempt_id.clone();
        let raw = keep(
            project,
            format!("{{\"type\":\"result\",\"attempt\":\"{id}\"}}\n").as_bytes(),
            "raw_log",
            "stdout.jsonl",
        )?;
        let t = Instant::now();
        let mut logs = vec![raw.clone()];
        for n in 0..quota.objects() {
            let name = format!("part-{n}.log");
            logs.push(keep(
                project,
                &object_bytes(&format!("{id}/{name}"), quota.object_bytes),
                "raw_log",
                &name,
            )?);
        }
        times.objects += t.elapsed().as_secs_f64();
        let t = Instant::now();
        self.observe(store, &id, logs).await?;
        times.register += t.elapsed().as_secs_f64();
        let label = format!("{}/candidate/{k}", run.run_id);
        let keep_input = |bytes: &[u8], kind: &str, name: &str| -> R<ArtifactRow> {
            let mut row = keep(project, bytes, kind, name)?;
            if name.ends_with(".json") {
                row.mime = "application/json".to_owned();
            } else {
                row.mime = "application/octet-stream".to_owned();
            }
            Ok(row)
        };
        let spec = keep_input(self.spec.bytes(), "spec", hoh_core::specindex::PATH)?;
        let environment = keep_input(
            json!({"fixture": "m4", "candidate": label})
                .to_string()
                .as_bytes(),
            "environment",
            ".hoh/environment.json",
        )?;
        let test_plan = keep_input(
            json!({"checks": [{"check_id": "integration"}]})
                .to_string()
                .as_bytes(),
            "test_plan",
            "tests/check-plan.json",
        )?;
        let file = |row: &ArtifactRow| hoh_core::verification::FileRef {
            path: row.name.clone(),
            sha256: row.sha256.clone(),
        };
        let sealed = hoh_core::verification::Manifest {
            git_commit: git_id(&format!("{label}/commit")),
            git_tree: git_id(&format!("{label}/tree")),
            spec: file(&spec),
            environment: file(&environment),
            test_plan: file(&test_plan),
            source_files: vec![file(&spec), file(&test_plan)],
        }
        .seal();
        let bytes = serde_json::to_vec_pretty(&sealed.to_value())?;
        let mut export = keep(project, &bytes, "candidate", "candidate.json")?;
        export.mime = "application/json".to_owned();
        let result = hoh_core::protocol::TaskResult {
            schema_version: "1.0".to_owned(),
            run_id: run.run_id.clone(),
            task_id: task.to_owned(),
            attempt_id: id.clone(),
            role: "developer".to_owned(),
            role_epoch: 1,
            status: hoh_core::protocol::TaskStatus::Completed,
            summary: format!("M4 fixture iteration {k}"),
            candidate_id: Some(sealed.candidate_id.clone()),
            evidence: Vec::new(),
            issues: Vec::new(),
            next_action: "verify".to_owned(),
        };
        let completion = hoh_core::persistence::WriterCompletion {
            attempt_id: id.clone(),
            ending: ending(Observed {
                artifacts: vec![raw],
                events: quota.filler(&run.run_id, &id, *store.watermark().borrow())?,
                ..Observed::default()
            }),
            outcome: hoh_core::persistence::WriterOutcome::Freeze {
                job: Box::new(hoh_core::persistence::Freeze {
                    run_id: run.run_id.clone(),
                    sealed,
                    export,
                    inputs: vec![spec, environment, test_plan],
                }),
                result: Box::new(result),
                self_tests: hoh_core::persistence::SelfTests {
                    items: Vec::new(),
                    failed: Vec::new(),
                },
            },
        };
        Ok(timed(
            "complete_writer_attempt",
            store.complete_writer_attempt(completion),
        )
        .await?)
    }

    /// Iteration `k`'s verifier of `role`: dispatched with its handoff delivered, its work observed, and completed with
    /// its report (the old `complete_verifier_attempt`, `VerifierOutcome::Settle`): QA FAIL with one medium finding
    /// naming the iteration, the reviewer PASS, so the round closes `repair` (crates/hoh-core/src/persistence/closing.rs).
    #[allow(clippy::too_many_arguments)]
    async fn verify(
        &self,
        store: &Store,
        project: &Path,
        run: &Run,
        candidate: &str,
        role: &str,
        k: usize,
        quota: &mut Quota,
    ) -> R {
        use hoh_core::verification::report;
        let attempt = self.dispatch_verifier(store, project, run, role).await?;
        let id = attempt.notice.attempt_id.clone();
        let session = attempt
            .notice
            .assignment
            .session_id
            .clone()
            .ok_or("verifier without a session")?;
        let raw = keep(
            project,
            format!("{{\"type\":\"result\",\"attempt\":\"{id}\"}}\n").as_bytes(),
            "raw_log",
            "stdout.jsonl",
        )?;
        self.observe(store, &id, vec![raw.clone()]).await?;
        let keep_json = |value: &Value, kind: &str, name: &str| -> R<(ArtifactRow, Vec<u8>)> {
            let bytes = serde_json::to_vec(value)?;
            let mut row = keep(project, &bytes, kind, name)?;
            row.mime = "application/json".to_owned();
            Ok((row, bytes))
        };
        let sessions = vec![session.clone()];
        let (native, native_bytes) = keep_json(
            &report::native_attempt(role, "COMPLETED", &sessions, candidate, &raw.sha256)?,
            "native_attempt",
            "native-attempt.json",
        )?;
        let reference = |a: &ArtifactRow| report::ObjectRef {
            path: a.path.clone(),
            sha256: a.sha256.clone(),
        };
        let body = if role == "qa" {
            json!({"status": "FAIL", "scope": ["integration"], "findings": [{"id": format!("F-{k}"),
                "severity": "medium", "summary": format!("M4 fixture iteration {k}: AC-900-01 not met yet")}]})
        } else {
            json!({"status": "PASS", "scope": ["integration"], "findings": []})
        };
        let spec_sha256 = self.spec.sha256();
        let built = report::build(
            &body,
            role,
            &session,
            (candidate, &spec_sha256),
            &reference(&raw),
            &reference(&native),
        )?;
        let (kept, report_bytes) =
            keep_json(&built, "independent_report", "independent-report.json")?;
        let checked = report::verify(&report_bytes, &raw.sha256, &native_bytes)?;
        let verdict = hoh_core::persistence::VerifierReport {
            role: role.to_owned(),
            status: built["status"].as_str().unwrap_or_default().to_owned(),
            findings: built["findings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["summary"].as_str().map(str::to_owned))
                .collect(),
            report: kept,
            native_attempt: native,
            report_json: checked.report,
            raw_session: raw.clone(),
            native_session_ids: checked.session_ids,
            native_status: checked.status,
            confirmations: Vec::new(),
        };
        let completion = hoh_core::persistence::VerifierCompletion {
            attempt_id: id.clone(),
            ending: ending(Observed {
                artifacts: vec![raw],
                events: quota.filler(&run.run_id, &id, *store.watermark().borrow())?,
                ..Observed::default()
            }),
            outcome: hoh_core::persistence::VerifierOutcome::Settle {
                report: Box::new(verdict),
            },
        };
        match timed(
            "complete_verifier_attempt",
            store.complete_verifier_attempt(completion),
        )
        .await?
        {
            hoh_core::persistence::VerifierCompleted::Settled => Ok(()),
            other => Err(format!("{id}: {other:?}").into()),
        }
    }

    /// A verifier's dispatch: its handoff package kept as an object and delivered by its RUNNING commit, as the host's
    /// runner does (crates/hoh-app/src/host/runner.rs:1368-1390, 2297-2314 at cc2c2df6).
    async fn dispatch_verifier(
        &self,
        store: &Store,
        project: &Path,
        run: &Run,
        role: &str,
    ) -> R<Running> {
        self.dispatch_with(store, run, role, |notice| {
            let handoff = notice
                .assignment
                .handoff
                .as_ref()
                .ok_or("a verifier without a handoff")?;
            let bytes = serde_json::to_vec(&handoff.package)?;
            let mut row = keep(project, &bytes, "handoff", &handoff.message_id)?;
            row.mime = "application/json".to_owned();
            Ok(Some(Box::new((handoff.message_id.clone(), row))))
        })
        .await
    }

    /// One scheduling round that must dispatch a task of `role`: its attempt received (STARTING) and RUNNING, as the
    /// host's runner moves it (crates/hoh-app/src/host/runner.rs at cc2c2df6).
    async fn dispatch(&self, store: &Store, run: &Run, role: &str) -> R<Running> {
        self.dispatch_with(store, run, role, |_| Ok(None)).await
    }

    async fn dispatch_with(
        &self,
        store: &Store,
        run: &Run,
        role: &str,
        handoff: impl FnOnce(&DispatchNotice) -> R<Option<Box<(String, ArtifactRow)>>>,
    ) -> R<Running> {
        let round = timed(
            "schedule_round",
            store.schedule_round(&run.run_id, self.context()),
        )
        .await?;
        let dispatched = round
            .dispatched
            .clone()
            .ok_or_else(|| format!("{}: no {role} task dispatched: {round:?}", run.run_id))?;
        let waiting = timed("runner_waiting", store.runner_waiting(&self.project_id)).await?;
        let notice = waiting
            .dispatches
            .into_iter()
            .find(|d| d.attempt_id == dispatched.attempt_id)
            .ok_or_else(|| format!("{}: no dispatch notice", dispatched.attempt_id))?;
        if notice.role != role {
            return Err(format!(
                "{}: dispatched {}, not {role}",
                notice.attempt_id, notice.role
            )
            .into());
        }
        let id = notice.attempt_id.clone();
        if !timed(
            "runner_received",
            store.runner_received(notice.clone(), std::time::SystemTime::now()),
        )
        .await?
        {
            return Err(format!("{id}: not received").into());
        }
        let facts = AttemptFacts {
            session_id: notice.assignment.session_id.clone(),
            started_at: Some(hoh_core::time::rfc3339_utc(std::time::SystemTime::now())),
            workspace_start: Some(
                json!({"head": git_id(&format!("{id}/head")), "context_seq": *store.watermark().borrow()}),
            ),
            handoff_package: handoff(&notice)?,
            ..AttemptFacts::default()
        };
        if !timed(
            "runner_running",
            store.runner_running(&id, facts, json!({})),
        )
        .await?
        {
            return Err(format!("{id}: not RUNNING").into());
        }
        Ok(Running { notice })
    }

    /// The attempt's work OBSERVED with its raw logs (registered by the old `runner::register`), then COMMITTED.
    async fn observe(&self, store: &Store, attempt: &str, artifacts: Vec<ArtifactRow>) -> R {
        let key = hoh_core::reconcile::work_key(attempt);
        let detail = json!({"success": true, "detail": "SETTLED",
            "ended_at": hoh_core::time::rfc3339_utc(std::time::SystemTime::now()),
            "artifacts": artifacts.iter().map(ArtifactRow::json).collect::<Vec<_>>()});
        if !timed(
            "runner_effect",
            store.runner_effect(
                attempt,
                &key,
                EffectState::Started,
                EffectState::Observed,
                detail,
            ),
        )
        .await?
        {
            return Err(format!("{attempt}: work not OBSERVED").into());
        }
        if !timed(
            "runner_effect",
            store.runner_effect(
                attempt,
                &key,
                EffectState::Observed,
                EffectState::Committed,
                json!({}),
            ),
        )
        .await?
        {
            return Err(format!("{attempt}: work not COMMITTED").into());
        }
        Ok(())
    }

    /// The run paused after its iterations while the others are built (the user's PauseRun, then the runner's pause
    /// step: nothing of it runs), so the runner's polls of the later runs do not read it (`tail` only).
    async fn pause(&self, store: &Store, run: &mut Run) -> R {
        run.revision = self.revision(store, &run.run_id)?;
        let label = format!("{}/pause", run.run_id);
        let mut command = self.command(
            &label,
            "PauseRun",
            &run.run_id,
            run.revision,
            json!({"reason": "m4 fixture"}),
            RunTarget::To(RunState::PauseRequested),
            "run.pause_requested",
        );
        command.event.payload = json!({"command_id": command.command_id, "state": "PAUSE_REQUESTED",
            "reason": "m4 fixture"});
        command.outbox = Some(hoh_core::persistence::NewOutbox {
            message_id: uuid(&format!("{label}/notice")),
            event: 0,
            run_id: Some(run.run_id.clone()),
            recipient_role: "commander".to_owned(),
            role_epoch: 1,
            payload: json!({"notice": "runtime", "kind": "run.control", "control": "PAUSE_REQUESTED",
                "run_id": run.run_id, "command_id": command.command_id, "event_id": command.event.event_id,
                "reason": "m4 fixture"}),
        });
        run.revision = self.submit(store, command).await?;
        match timed(
            "pause_step",
            store.pause_step(&run.run_id, std::time::SystemTime::now()),
        )
        .await?
        {
            hoh_core::persistence::PauseStep::Paused => {
                run.revision = self.revision(store, &run.run_id)?;
                Ok(())
            }
            other => Err(format!("{}: pause step {other:?}", run.run_id).into()),
        }
    }

    /// The user's ResumeRun of a paused run (back to RUNNING, its reconcile recorded in the command).
    async fn resume(&self, store: &Store, run: &mut Run) -> R {
        let label = format!("{}/resume", run.run_id);
        let mut command = self.command(
            &label,
            "ResumeRun",
            &run.run_id,
            run.revision,
            json!({"reason": "m4 fixture"}),
            RunTarget::Resume,
            "run.resumed",
        );
        command.event.payload = json!({"command_id": command.command_id, "reason": "m4 fixture"});
        run.revision = timed("resume", self.submit(store, command)).await?;
        if self.state(store, &run.run_id)? != "RUNNING" {
            return Err(format!(
                "{}: {} after its resume",
                run.run_id,
                self.state(store, &run.run_id)?
            )
            .into());
        }
        Ok(())
    }

    /// The run ended after its iterations: FAILED by a Commander decision (RUNNING -> FAILED is in the old transition
    /// table), so it no longer counts among the runs the runner polls.
    async fn end(&self, store: &Store, run: &mut Run) -> R {
        run.revision = self.revision(store, &run.run_id)?;
        self.transition(store, run, RunState::Failed, "end").await
    }

    /// A Commander decision moving `run` (the old `decide` path, epoch 1).
    async fn transition(&self, store: &Store, run: &mut Run, to: RunState, name: &str) -> R {
        let proposal = Proposal {
            decision_id: uuid(&format!("{}/decision/{name}", run.run_id)),
            run_id: run.run_id.clone(),
            role_epoch: 1,
            expected_revision: u64::try_from(run.revision)?,
            spec_sha256: self.spec.sha256(),
            candidate_id: None,
            causation_id: None,
            payload: DecisionPayload::TransitionRun {
                to_state: to,
                accepted_requirements: None,
                reason: Some(format!("m4 fixture: {name}")),
            },
        };
        match store.decide(proposal, self.context()).await? {
            Decided::Applied { run_revision, .. } => {
                run.revision = run_revision;
                Ok(())
            }
            other => Err(format!("{}: {name}: {other:?}", run.run_id).into()),
        }
    }

    fn context(&self) -> Context {
        let caps: std::collections::BTreeSet<String> =
            CAPABILITIES.iter().map(|c| c.to_string()).collect();
        Context {
            required_capabilities: STAFFED
                .iter()
                .map(|(role, _)| (role.to_string(), caps.clone()))
                .collect(),
            now: Some(std::time::SystemTime::now()),
            ..Context::default()
        }
    }

    fn state(&self, store: &Store, run_id: &str) -> R<String> {
        let (row, _) = store.reader()?.snapshot(run_id)?.ok_or("no such run")?;
        Ok(row.state)
    }

    fn revision(&self, store: &Store, run_id: &str) -> R<i64> {
        let (row, _) = store.reader()?.snapshot(run_id)?.ok_or("no such run")?;
        Ok(row.revision)
    }
}
