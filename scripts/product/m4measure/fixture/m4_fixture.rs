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
//!         --batches FILE
//!
//! makes `DIR/.hoh/state.db` and its objects, closes the store and prints one JSON line: the counts, the store's
//! watermark, the time of each part and of each run (CLOCK_MONOTONIC differences, seconds).
//!
//! The batch report FILE (a new file; ADR-042 decision 3, Q-batch-ranges) has one JSON line per Store call that goes
//! to the old writer, in call order: `{"call", "before", "after", "fixture_rows", "fixture_bytes"}`, where `before`
//! and `after` are the store's watermark (the largest committed event seq, published by the writer after its COMMIT
//! and before its answer) just before the call and just after it returns, so the call wrote the events of seq range
//! `(before, after]`; `fixture_rows` and `fixture_bytes` are the driver's own `adapter.item` events the call carried
//! and their bytes as the old writer stores them (the UTF-8 bytes of the event id, the kind and `payload_json`). The
//! calls run one after another and nothing else writes, so the ranges follow each other from 0 to the final
//! watermark. The last line is `{"pragmas": ...}`, the writer's `writer_pragmas` read back.
//!
//! The runs are made one after another, each ended (FAILED) before the next starts. The fixture's events are the
//! codex adapter's `adapter.item` lines of each attempt, carried by the attempt's end (`Ending.observed.events`, the
//! old runner's path for an adapter's recorded events), so they land inside the attempt's iteration.

use hoh_core::decision::{Context, Proposal};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{
    ArtifactRow, AttemptFacts, CommandOutcome, Decided, DispatchNotice, Ending, FileTeam, Input,
    Intent, KeptObject, NewEvent, Observed, Options, RunTarget, SessionGrant, SpecAction,
    SpecFiles, SpecRequest, SpecReviewIntake, Store, SubmitCommand, TeamChange,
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
/// The kind of the fixture's events: what the old codex adapter records for each `item.started`/`item.completed`
/// line of `codex exec --json` (crates/hoh-agents/src/codex/exec.rs:230-243 at cc2c2df6), collected by the runner
/// and written by the attempt's end (crates/hoh-app/src/host/product.rs:414-438, persistence/runner.rs:1729-1738).
/// The old tree has no per-line event of the claude or pi adapters; see CALLS.md.
const FILLER_KIND: &str = "adapter.item";

#[derive(Debug, Clone)]
struct Args {
    project: PathBuf,
    hoh: PathBuf,
    runs: usize,
    iterations: usize,
    events: usize,
    objects: usize,
    object_bytes: usize,
    batches: PathBuf,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let usage = "usage: m4_fixture build --project DIR --hoh OLD_HOH --runs R --iterations K --events E \
                 --objects O --object-bytes B --batches FILE";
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
        batches: PathBuf::from(take("--batches")?),
    };
    if seen.len() != 8 {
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
}

impl Quota {
    /// The fixture events of the next attempt's end: an even share of what the watermark still lacks, each the codex
    /// exec adapter's `adapter.item` of one item line (key `exec-item-N`, payload as exec.rs:234-238 builds it for an
    /// `agent_message` item of thread `thread`).
    fn filler(&mut self, attempt: &str, thread: &str, watermark: i64) -> R<Filler> {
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
        let events: Vec<(String, String, Value)> = (1..=n)
            .map(|i| {
                let method = if i % 2 == 1 { "item.started" } else { "item.completed" };
                (format!("exec-item-{i}"), FILLER_KIND.to_owned(),
                 json!({"attempt_id": attempt, "method": method, "threadId": thread, "turnId": null,
                        "itemId": format!("item_{}", (i - 1) / 2), "itemType": "agent_message"}))
            })
            .collect();
        // As the old writer stores each: event id `child_id(attempt, key)` (persistence/runner.rs:1731), kind, and
        // `payload.to_string()` (persistence/writer.rs:1613).
        let bytes: usize = events
            .iter()
            .map(|(k, kind, p)| {
                hoh_core::ids::child_id(attempt, k).len() + kind.len() + p.to_string().len()
            })
            .sum();
        if bytes > BATCH_BYTES / 2 {
            return Err(format!("{attempt}: {bytes} bytes of fixture events in one end").into());
        }
        self.filler_made += n;
        self.max_filler = self.max_filler.max(n);
        self.max_filler_bytes = self.max_filler_bytes.max(bytes);
        Ok(Filler {
            rows: n,
            bytes,
            events,
        })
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

/// The fixture events of one attempt's end, with their row count and bytes as the old writer stores them.
struct Filler {
    rows: usize,
    bytes: usize,
    events: Vec<(String, String, Value)>,
}

/// Each Store call's count and seconds, for the report (where the time of an iteration goes).
static CALLS: std::sync::Mutex<std::collections::BTreeMap<&'static str, (u64, f64)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The batch report (see the module documentation): its file, the largest range and the lines written.
static BATCHES: std::sync::Mutex<Option<Batches>> = std::sync::Mutex::new(None);

struct Batches {
    out: std::io::BufWriter<std::fs::File>,
    lines: u64,
    max_rows: i64,
    max_fixture_rows: usize,
    max_fixture_bytes: usize,
}

/// No fixture event: what every call but an attempt's end carries.
const NONE: (usize, usize) = (0, 0);

/// One Store call that goes to the old writer: timed, and its line of the batch report written with the watermark
/// before and after it and the fixture events it carried (`fixture`: rows, bytes).
async fn write<T>(
    store: &Store,
    name: &'static str,
    fixture: (usize, usize),
    call: impl std::future::Future<Output = T>,
) -> R<T> {
    let before = *store.watermark().borrow();
    let t = Instant::now();
    let out = call.await;
    let after = *store.watermark().borrow();
    record(name, t);
    let mut guard = BATCHES
        .lock()
        .map_err(|_| "the batch report's lock is poisoned")?;
    let batches = guard.as_mut().ok_or("the batch report is not open")?;
    use std::io::Write as _;
    writeln!(
        batches.out,
        "{}",
        json!({"call": name, "before": before, "after": after, "fixture_rows": fixture.0,
               "fixture_bytes": fixture.1})
    )?;
    batches.lines += 1;
    batches.max_rows = batches.max_rows.max(after - before);
    batches.max_fixture_rows = batches.max_fixture_rows.max(fixture.0);
    batches.max_fixture_bytes = batches.max_fixture_bytes.max(fixture.1);
    Ok(out)
}

/// Opens the batch report: a new file, never an existing one.
fn open_batches(path: &Path) -> R {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("batch report {}: {e}", path.display()))?;
    let mut guard = BATCHES
        .lock()
        .map_err(|_| "the batch report's lock is poisoned")?;
    *guard = Some(Batches {
        out: std::io::BufWriter::new(file),
        lines: 0,
        max_rows: 0,
        max_fixture_rows: 0,
        max_fixture_bytes: 0,
    });
    Ok(())
}

/// Writes the report's last line (`{"pragmas": ...}`), flushes and syncs it; its summary for the JSON report.
fn close_batches(pragmas: &Value) -> R<Value> {
    use std::io::Write as _;
    let mut guard = BATCHES
        .lock()
        .map_err(|_| "the batch report's lock is poisoned")?;
    let mut batches = guard.take().ok_or("the batch report is not open")?;
    writeln!(batches.out, "{}", json!({"pragmas": pragmas}))?;
    let file = batches.out.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(json!({"lines": batches.lines, "max_rows": batches.max_rows,
              "max_fixture_rows": batches.max_fixture_rows, "max_fixture_bytes": batches.max_fixture_bytes}))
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

/// The label naming the large objects of run `r`'s iteration `k`.
fn parts_label(r: usize, k: usize) -> String {
    format!("m4-fixture/run/{r}/iteration/{k}")
}

/// The time of each part of the build, in seconds.
#[derive(Debug, Default)]
struct Timings {
    parts: std::collections::BTreeMap<&'static str, f64>,
}

/// Seconds spent keeping the fixture's large objects (on the prefetch threads, and waited for on the build's own
/// path) and registering them.
#[derive(Debug, Default)]
struct Times {
    objects_wait: f64,
    objects_work: f64,
    register: f64,
}

/// The threads that keep one developer attempt's large objects.
const PUT_THREADS: usize = 4;

/// One developer attempt's large objects, kept on PUT_THREADS threads off the writer's path: the rows and the seconds
/// the threads took (wall). Each object's bytes are named by its run, iteration and number, so they can be kept
/// before the attempt is dispatched.
fn keep_parts(
    project: PathBuf,
    label: String,
    n: usize,
    bytes: usize,
) -> R<(Vec<ArtifactRow>, f64)> {
    let t = Instant::now();
    let names: Vec<String> = (0..n).map(|i| format!("part-{i}.log")).collect();
    let chunks: Vec<&[String]> = names.chunks(n.div_ceil(PUT_THREADS).max(1)).collect();
    let kept: Vec<R<Vec<ArtifactRow>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let (project, label) = (&project, &label);
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|name| {
                            keep(
                                project,
                                &object_bytes(&format!("{label}/{name}"), bytes),
                                "raw_log",
                                name,
                            )
                        })
                        .collect::<R<Vec<_>>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("an object thread panicked".into()))
            })
            .collect()
    });
    let mut rows = Vec::with_capacity(n);
    for chunk in kept {
        rows.extend(chunk?);
    }
    Ok((rows, t.elapsed().as_secs_f64()))
}

type Parts = tokio::task::JoinHandle<R<(Vec<ArtifactRow>, f64)>>;

/// The large objects of the developer attempts in build order: the next attempt's are kept while the writer serves
/// the current one.
struct Prefetch {
    project: PathBuf,
    bytes: usize,
    next: Option<Parts>,
}

impl Prefetch {
    fn start(&mut self, label: String, n: usize) {
        let (project, bytes) = (self.project.clone(), self.bytes);
        self.next = Some(tokio::task::spawn_blocking(move || {
            keep_parts(project, label, n, bytes)
        }));
    }

    async fn take(&mut self, times: &mut Times) -> R<Vec<ArtifactRow>> {
        let t = Instant::now();
        let (rows, work) = match self.next.take() {
            Some(handle) => handle.await??,
            None => (Vec::new(), 0.0),
        };
        times.objects_wait += t.elapsed().as_secs_f64();
        times.objects_work += work;
        Ok(rows)
    }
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
    open_batches(&args.batches)?;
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
    };
    let mut times = Times::default();
    let mut prefetch = Prefetch {
        project: project.clone(),
        bytes: args.object_bytes,
        next: None,
    };
    prefetch.start(parts_label(0, 0), quota.objects());
    // Each run's seconds (start to end) and the store's watermark after it: how the cost of a run grows with what the
    // earlier runs left in the store.
    let mut per_run = Vec::with_capacity(args.runs);
    for r in 0..args.runs {
        let run_started = Instant::now();
        let t = Instant::now();
        let mut run = world.start_run(&store, r).await?;
        world.review_spec(&store, &project, &mut run).await?;
        let task = world.plan(&store, &run).await?;
        timings.add("setup", t);
        for k in 0..args.iterations {
            let t = Instant::now();
            let parts = prefetch.take(&mut times).await?;
            let next = if k + 1 < args.iterations {
                Some((r, k + 1))
            } else {
                (r + 1 < args.runs).then_some((r + 1, 0))
            };
            if let Some((r, k)) = next {
                prefetch.start(parts_label(r, k), quota.objects());
            }
            let done = world
                .develop(
                    &store, &project, &run, &task, k, parts, &mut quota, &mut times,
                )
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
            let reconciled = write(
                &store,
                "reconcile_verification",
                NONE,
                store.reconcile_verification(&run.run_id, Default::default()),
            )
            .await??;
            if !reconciled
                .closed
                .iter()
                .any(|(_, verdict)| verdict == "repair")
            {
                return Err(format!("{}: iteration {k}: {reconciled:?}", run.run_id).into());
            }
            timings.add("iterations", t);
        }
        let t = Instant::now();
        world.end(&store, &mut run).await?;
        timings.add("ends", t);
        per_run.push(json!([
            run_started.elapsed().as_secs_f64(),
            *store.watermark().borrow()
        ]));
    }
    if quota.objects_left != 0 || *store.watermark().borrow() < i64::try_from(args.events)? {
        return Err(format!("fixture short: {quota:?}").into());
    }
    // The objects' wait on the build's own path, apart from the iterations (extrapolated by objects).
    if let Some(it) = timings.parts.get_mut("iterations") {
        *it -= times.objects_wait;
    }
    timings.parts.insert("objects", times.objects_wait);
    let watermark = *store.watermark().borrow();
    let pragmas = write(&store, "writer_pragmas", NONE, store.writer_pragmas()).await??;
    let pragmas = json!({"journal_mode": pragmas.journal_mode, "synchronous": pragmas.synchronous,
        "foreign_keys": pragmas.foreign_keys, "busy_timeout_ms": pragmas.busy_timeout_ms});
    let batch_summary = close_batches(&pragmas)?;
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
        "pragmas": pragmas,
        "counts": {"runs": args.runs, "iterations": args.runs * args.iterations, "objects": quota.objects_made,
            "object_bytes": quota.object_bytes, "fixture_events": quota.filler_made},
        "batches": {"max_fixture_events_per_end": quota.max_filler, "max_fixture_event_bytes_per_end":
            quota.max_filler_bytes, "rows_max": BATCH_ROWS, "bytes_max": BATCH_BYTES, "report": batch_summary},
        "register_s": times.register,
        "objects_work_s": times.objects_work,
        "per_run": per_run,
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
/// Every role is staffed with codex, the one old adapter that records an event per stream line (`adapter.item`), so
/// every attempt's end can carry its share of the fixture's events within the 500-row batch.
const STAFFED: [(&str, &str); 3] = [
    ("developer", "codex"),
    ("qa", "codex"),
    ("reviewer", "codex"),
];
const CAPABILITIES: [&str; 3] = ["structured_events", "command_execution", "resume"];

/// The project's configuration file (`.hoh/config.toml`, config/hoh.example.toml's keys): every working role staffed
/// with codex (see STAFFED), the reviewer's session independent as always.
const CONFIG_TOML: &str = "config_version = \"1.0\"\n[team.developer]\nagent = \"codex\"\n[team.qa]\nagent = \"codex\"\n\
    [team.reviewer]\nagent = \"codex\"\nindependent_session = true\n";

/// The project, its host epoch, its configuration and the specification.
struct World {
    project_id: String,
    config: hoh_core::config::Config,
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

/// The codex thread (its native session) of attempt `attempt`: a fixture value, one per attempt.
fn thread(attempt: &str) -> String {
    uuid(&format!("{attempt}/thread"))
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

/// The project's configuration file written and loaded by the old loader, and its team applied as the old host applies
/// it when it starts (ConfigureTeam with the file's team, crates/hoh-app/src/host/http.rs:478-536 at cc2c2df6).
async fn configure_team(
    store: &Store,
    project: &Path,
    project_id: &str,
) -> R<hoh_core::config::Config> {
    std::fs::write(project.join(hoh_core::config::FILE), CONFIG_TOML)?;
    let (config, text) =
        hoh_core::config::load_file(project).map_err(|e| format!("config: {e:?}"))?;
    let text = text.ok_or("config: the file was not read")?;
    let source =
        json!({"kind": "file", "path": hoh_core::config::FILE, "sha256": sha256(text.as_bytes())});
    let base = store.reader()?.team_revision(project_id)?;
    let command_id = format!("config-file/{}/{base}", sha256(text.as_bytes()));
    let payload = json!({"source": source});
    let submit = SubmitCommand {
        command_id: command_id.clone(),
        idempotency_key: command_id.clone(),
        kind: "ConfigureTeam".to_owned(),
        run_id: String::new(),
        expected_revision: base,
        payload: payload.clone(),
        payload_sha256: sha256(payload.to_string().as_bytes()),
        target: RunTarget::Team(TeamChange {
            bindings: None,
            scheduler: None,
            root: None,
            file: Some(FileTeam {
                team: config.team.clone(),
                scheduler: config.scheduler,
                source: source.clone(),
            }),
        }),
        event: NewEvent {
            intent: Intent::Progress,
            project_id: project_id.to_owned(),
            event_id: command_id.clone(),
            run_id: None,
            kind: "team.configured".to_owned(),
            payload: json!({"command_id": command_id, "revision": base + 1, "source": source}),
        },
        outbox: None,
    };
    match write(store, "submit_command", NONE, store.submit_command(submit)).await?? {
        CommandOutcome::Accepted { .. } => Ok(config),
        other => Err(format!("ConfigureTeam: {other:?}").into()),
    }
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
        let start = write(
            store,
            "begin_host",
            NONE,
            store.begin_host(&uuid("m4-fixture/project"), &repo),
        )
        .await??;
        let sources = vec![hoh_core::specindex::Source {
            path: SPEC_PATH.to_owned(),
            bytes: SPEC.as_bytes().to_vec(),
        }];
        let spec = hoh_core::specindex::generate_index(&sources)?;
        let config = configure_team(store, project, &start.project_id).await?;
        Ok(World {
            project_id: start.project_id,
            config,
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
        match write(store, "submit_command", NONE, store.submit_command(command)).await?? {
            CommandOutcome::Accepted { revision, .. } => Ok(revision),
            other => Err(format!("{kind}: {other:?}").into()),
        }
    }

    /// StartRun (BLOCKED on runtime:no_spec in a new project), ApproveSpec, the no_spec question answered `adopt`,
    /// a session for each staffed role, then CREATED -> DISCOVERING -> (baseline) -> SPECIFYING.
    async fn start_run(&self, store: &Store, r: usize) -> R<Run> {
        let label = format!("run/{r}");
        let run_id = uuid(&label);
        let config = &self.config;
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
            let bound = write(
                store,
                "bind_session",
                NONE,
                store.bind_session(SessionGrant {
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
                }),
            )
            .await??;
            if !bound {
                return Err(format!("{run_id}: {role}'s session not bound").into());
            }
        }
        let mut run = Run { run_id, revision };
        self.transition(store, &mut run, RunState::Discovering, "discover")
            .await?;
        if !write(
            store,
            "record_baseline",
            NONE,
            store.record_baseline(&run.run_id, json!({})),
        )
        .await??
        {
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
            write(
                store,
                "settle_readiness",
                NONE,
                store.settle_readiness(&run.run_id),
            )
            .await??;
            run.revision = self.revision(store, &run.run_id)?;
            return self.transition(store, run, RunState::Running, "run").await;
        };
        let commit = git_id(&format!("{}/spec-commit", run.run_id));
        if !write(
            store,
            "open_spec_review",
            NONE,
            store.open_spec_review(&run.run_id, &due.spec_id, &commit),
        )
        .await??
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
        if !write(
            store,
            "finish_spec_review",
            NONE,
            store.finish_spec_review(&id, ending(observed), Some(intake)),
        )
        .await??
        {
            return Err(format!("{id}: specification review end not applied").into());
        }
        write(
            store,
            "settle_readiness",
            NONE,
            store.settle_readiness(&run.run_id),
        )
        .await??;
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
        let imported = write(
            store,
            "import_plan",
            NONE,
            store.import_plan(&run.run_id, plan),
        )
        .await??;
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
        parts: Vec<ArtifactRow>,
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
        let mut logs = vec![raw.clone()];
        logs.extend(parts);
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
        let filler = quota.filler(&id, &thread(&id), *store.watermark().borrow())?;
        let carried = (filler.rows, filler.bytes);
        let completion = hoh_core::persistence::WriterCompletion {
            attempt_id: id.clone(),
            ending: ending(Observed {
                artifacts: vec![raw],
                events: filler.events,
                native_session: Some(thread(&id)),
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
        Ok(write(
            store,
            "complete_writer_attempt",
            carried,
            store.complete_writer_attempt(completion),
        )
        .await??)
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
        let filler = quota.filler(&id, &thread(&id), *store.watermark().borrow())?;
        let carried = (filler.rows, filler.bytes);
        let completion = hoh_core::persistence::VerifierCompletion {
            attempt_id: id.clone(),
            ending: ending(Observed {
                artifacts: vec![raw],
                events: filler.events,
                native_session: Some(thread(&id)),
                ..Observed::default()
            }),
            outcome: hoh_core::persistence::VerifierOutcome::Settle {
                report: Box::new(verdict),
            },
        };
        match write(
            store,
            "complete_verifier_attempt",
            carried,
            store.complete_verifier_attempt(completion),
        )
        .await??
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
        let round = write(
            store,
            "schedule_round",
            NONE,
            store.schedule_round(&run.run_id, self.context()),
        )
        .await??;
        let dispatched = round
            .dispatched
            .clone()
            .ok_or_else(|| format!("{}: no {role} task dispatched: {round:?}", run.run_id))?;
        let waiting = write(
            store,
            "runner_waiting",
            NONE,
            store.runner_waiting(&self.project_id),
        )
        .await??;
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
        if !write(
            store,
            "runner_received",
            NONE,
            store.runner_received(notice.clone(), std::time::SystemTime::now()),
        )
        .await??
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
        if !write(
            store,
            "runner_running",
            NONE,
            store.runner_running(&id, facts, json!({})),
        )
        .await??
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
        if !write(
            store,
            "runner_effect",
            NONE,
            store.runner_effect(
                attempt,
                &key,
                EffectState::Started,
                EffectState::Observed,
                detail,
            ),
        )
        .await??
        {
            return Err(format!("{attempt}: work not OBSERVED").into());
        }
        if !write(
            store,
            "runner_effect",
            NONE,
            store.runner_effect(
                attempt,
                &key,
                EffectState::Observed,
                EffectState::Committed,
                json!({}),
            ),
        )
        .await??
        {
            return Err(format!("{attempt}: work not COMMITTED").into());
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
        match write(
            store,
            "decide",
            NONE,
            store.decide(proposal, self.context()),
        )
        .await??
        {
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
