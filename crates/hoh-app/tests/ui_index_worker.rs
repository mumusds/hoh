//! M4T03I2-200 (= M4T03INT2-R3): Host-level test of the merged index worker's error path, written from Pi's probe
//! (`.hoh-dev/evidence/m4t03-int2-r1-pi-evidence/m4t03i2_r3_probe.rs`). The worker is slice 5's supervised loop with
//! main's `BackfillBackoff`: `UiBackfill` commits are failed through the product's own `before_commit` fault hook,
//! and a child process (its stderr captured) shows the retries' spacing, one stderr line per distinct error, the
//! recovery after transient failures, a prompt shutdown while erroring, and the writer ending after a drop.
#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig, STOP_BOUND};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::persistence::selftest::ProbeCommand;
use hoh_core::persistence::{
    Commit, FaultHooks, Intent, NewEvent, Options, PersistError, UiIndexStatus,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CHILD: &str = "m4t03i2_200_child";

fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

fn config(project: &Path) -> HostConfig {
    let mut cfg = HostConfig::new(project);
    cfg.port = 0;
    cfg.store.wal_probe = Some(probe());
    cfg
}

/// Fails UiBackfill commits while `remaining > 0` (or always), recording when every UiBackfill job was taken.
#[derive(Debug)]
struct BackfillFaults {
    active: AtomicBool,
    remaining: AtomicUsize,
    forever: bool,
    jobs: Mutex<Vec<Instant>>,
    failed: Mutex<Vec<Instant>>,
}

impl BackfillFaults {
    fn new(failures: usize, forever: bool) -> Arc<Self> {
        Arc::new(Self {
            active: AtomicBool::new(false),
            remaining: AtomicUsize::new(failures),
            forever,
            jobs: Mutex::new(Vec::new()),
            failed: Mutex::new(Vec::new()),
        })
    }
    fn snapshot(&self) -> (Vec<f64>, Vec<f64>) {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let failed = self
            .failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let base = failed.first().copied().unwrap_or_else(Instant::now);
        let ms = |v: &Vec<Instant>| {
            v.iter()
                .map(|t| (*t - base).as_secs_f64() * 1000.0)
                .collect::<Vec<_>>()
        };
        (ms(&jobs), ms(&failed))
    }
}

impl FaultHooks for BackfillFaults {
    fn before_job(&self, job: &'static str) {
        let is = job == "UiBackfill";
        self.active.store(is, Ordering::SeqCst);
        if is {
            self.jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Instant::now());
        }
    }
    fn before_commit(&self) -> Result<(), PersistError> {
        if !self.active.load(Ordering::SeqCst) {
            return Ok(());
        }
        if self.forever || self.remaining.load(Ordering::SeqCst) > 0 {
            if !self.forever {
                self.remaining.fetch_sub(1, Ordering::SeqCst);
            }
            self.failed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Instant::now());
            return Err(PersistError::Storage(
                "injected transient backfill failure (m4t03i2 200)".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Seed the project with a store that has events and a building (not ready) generation, so the Host's worker meets
/// `first = true` with work to do and its first UiBackfill commits are real write transactions.
async fn seed_building_generation(root: &Path) -> R<i64> {
    std::fs::create_dir_all(root.join(".hoh"))?;
    let path = root.join(".hoh/state.db");
    let store = hoh_core::persistence::Store::open(
        &path,
        Options {
            wal_probe: Some(probe()),
            ..Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    store.ensure_project("p", &root.to_string_lossy()).await?;
    for n in 0..8 {
        store
            .commit(Commit {
                events: vec![NewEvent {
                    project_id: "p".to_owned(),
                    run_id: None,
                    event_id: format!("m4t03i2-200-{n}"),
                    kind: ProducedEventKind::RunnerDiagnostic,
                    payload: json!({"reason":"m4t03i2 200","n":n}),
                    intent: Intent::Record,
                }],
                ..Default::default()
            })
            .await?;
    }
    let max: i64 = store.reader()?.max_seq()?;
    let building = store.debug_rebuild_ui_index(false).await?;
    assert!(!building.index_ready, "{building:?}");
    let ended = store.writer_ended();
    drop(store);
    assert!(ended.await);
    Ok(max)
}

async fn wait_ready(host: &Host, timeout: Duration) -> R<UiIndexStatus> {
    let state = tokio::time::timeout(timeout, async {
        loop {
            let s = host.store().reader()?.ui_index_status()?;
            if s.index_ready && s.pending_seq.is_none() {
                return Ok::<_, PersistError>(s);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    let max: i64 = host.store().reader()?.max_seq()?;
    assert_eq!(
        state.indexed_through, max,
        "ready means indexed through the last event: {state:?} max={max}"
    );
    Ok(state)
}

async fn wait_failures(faults: &BackfillFaults, count: usize) -> R<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while faults
            .failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
            < count
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}

/// The child, started by [`child`] with `HOH_M4T03I2_200_CHILD=<dir>` and `HOH_M4T03I2_200_MODE`:
/// `startup` (4 failures at the first backfill, then recovery), `forever` (every backfill after a rebuild of a
/// ready index fails; the child shuts the Host down mid-backoff), `forever-drop` (the Host is dropped instead).
#[tokio::test]
async fn m4t03i2_200_child() -> R {
    let Some(root) = std::env::var_os("HOH_M4T03I2_200_CHILD") else {
        return Ok(());
    };
    let root = PathBuf::from(root);
    let mode = std::env::var("HOH_M4T03I2_200_MODE")?;
    let result = match mode.as_str() {
        "startup" => {
            let faults = BackfillFaults::new(4, false);
            let mut cfg = config(&root);
            cfg.store.faults = faults.clone();
            let began = Instant::now();
            let host = Host::start(cfg).await?;
            let ready = wait_ready(&host, Duration::from_secs(20)).await?;
            let (jobs, failed) = faults.snapshot();
            let shutdown = host.shutdown().await;
            json!({"jobs_ms":jobs,"failed_ms":failed,"ready_after_ms":(began.elapsed().as_secs_f64()*1000.0),"shutdown":shutdown,"indexed_through":ready.indexed_through,"generation":ready.generation})
        }
        "forever" => {
            let faults = BackfillFaults::new(0, true);
            let mut cfg = config(&root);
            cfg.store.faults = faults.clone();
            let host = Host::start(cfg).await?;
            wait_ready(&host, Duration::from_secs(20)).await?;
            let building = host.store().debug_rebuild_ui_index(false).await?;
            assert!(!building.index_ready);
            wait_failures(&faults, 6).await?;
            let (jobs, failed) = faults.snapshot();
            let began = Instant::now();
            let shutdown = host.shutdown().await;
            json!({"jobs_ms":jobs,"failed_ms":failed,"shutdown":shutdown,"shutdown_ms":(began.elapsed().as_secs_f64()*1000.0)})
        }
        "forever-drop" => {
            // The Host is dropped without shutdown while the backfill keeps failing: its writer must still end.
            let faults = BackfillFaults::new(0, true);
            let mut cfg = config(&root);
            cfg.store.faults = faults.clone();
            let host = Host::start(cfg).await?;
            wait_ready(&host, Duration::from_secs(20)).await?;
            let building = host.store().debug_rebuild_ui_index(false).await?;
            assert!(!building.index_ready);
            wait_failures(&faults, 6).await?;
            let (jobs, failed) = faults.snapshot();
            let ended = host.writer_ended();
            let began = Instant::now();
            drop(host);
            let finished = tokio::time::timeout(Duration::from_secs(15), ended).await;
            json!({"jobs_ms":jobs,"failed_ms":failed,"writer_ended":finished.ok().unwrap_or(false),"drop_to_writer_end_ms":(began.elapsed().as_secs_f64()*1000.0)})
        }
        other => return Err(format!("unknown mode {other}").into()),
    };
    std::fs::write(root.join("result.json"), serde_json::to_vec(&result)?)?;
    Ok(())
}

/// Run the child test binary once in `mode` and return its exit status, its stderr and its `result.json`.
async fn child(
    root: &Path,
    mode: &str,
) -> R<(std::process::ExitStatus, String, serde_json::Value)> {
    let stderr_path = root.join(format!("child-{mode}.stderr"));
    let stderr = std::fs::File::create(&stderr_path)?;
    let stdout = std::fs::File::create(root.join(format!("child-{mode}.stdout")))?;
    let mut c = std::process::Command::new(std::env::current_exe()?)
        .arg("--exact")
        .arg(CHILD)
        .arg("--nocapture")
        .env("HOH_M4T03I2_200_CHILD", root)
        .env("HOH_M4T03I2_200_MODE", mode)
        .stdout(stdout)
        .stderr(stderr)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(s) = c.try_wait()? {
            break s;
        }
        if Instant::now() > deadline {
            c.kill()?;
            let _ = c.wait();
            return Err("child timed out".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let text = std::fs::read_to_string(&stderr_path)?;
    let result: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("result.json"))?)?;
    Ok((status, text, result))
}

fn backfill_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.contains("public identity backfill"))
        .collect()
}

#[tokio::test]
async fn m4t03i2_200_startup_transient_errors_back_off_log_once_and_recover() -> R {
    let root = tempfile::Builder::new()
        .prefix("m4t03i2-200-startup-")
        .tempdir()?;
    // The Host adds its reconcile events after the seed; the child's wait_ready asserts indexed_through == live max.
    seed_building_generation(root.path()).await?;
    let (status, stderr, result) = child(root.path(), "startup").await.map_err(|e| {
        format!(
            "{e}; stderr={}",
            std::fs::read_to_string(root.path().join("child-startup.stderr")).unwrap_or_default()
        )
    })?;
    let out = std::fs::read_to_string(root.path().join("child-startup.stdout"))?;
    assert!(
        status.success(),
        "status={status}\nstderr:\n{stderr}\nstdout:\n{out}"
    );
    assert_eq!(result["shutdown"], json!(true), "{result}");
    assert!(
        result["indexed_through"].as_i64().unwrap_or(0) >= 8,
        "the seeded events are indexed: {result}"
    );
    let failed: Vec<f64> = serde_json::from_value(result["failed_ms"].clone())?;
    let jobs: Vec<f64> = serde_json::from_value(result["jobs_ms"].clone())?;
    assert_eq!(failed.len(), 4, "exactly the injected failures: {result}");
    assert!(
        jobs.len() >= 5,
        "the worker retried after each failure: {result}"
    );
    // Backoff: the i-th failure is followed by a wait of 10 ms * 2^i (10, 20, 40 ms) before the next retry.
    let gaps: Vec<f64> = failed.windows(2).map(|w| w[1] - w[0]).collect();
    eprintln!(
        "M4T03I2-200 startup failed_ms={failed:?} jobs_ms={jobs:?} gaps={gaps:?} ready_after_ms={}",
        result["ready_after_ms"]
    );
    let floors = [10.0, 20.0, 40.0];
    for (i, (gap, floor)) in gaps.iter().zip(floors).enumerate() {
        assert!(
            *gap >= floor - 1.0,
            "retry {i} came too early: {gap} ms < {floor} ms (no backoff): {result}"
        );
    }
    // Growth (M4LOW4-006): a scheduling delay only lengthens a gap, so each comparison leaves 15 ms of its expected
    // difference as slack: the last backoff exceeds the first by more than 15 of its 30 ms, and the second by more
    // than 5 of its 20 ms. A constant backoff fails both (one of 40 ms or more passes the floors above); none at
    // all fails the floors and both comparisons.
    assert!(
        gaps[2] > gaps[0] + 15.0 && gaps[2] > gaps[1] + 5.0,
        "backoff must grow: {gaps:?}"
    );
    // One line per distinct error: four identical failures, one line on stderr.
    let lines = backfill_lines(&stderr);
    assert_eq!(
        lines.len(),
        1,
        "the worker must log a repeated error once:\n{lines:?}\n--- stderr:\n{stderr}"
    );
    assert!(
        lines[0].contains("injected transient backfill failure"),
        "{lines:?}"
    );
    assert!(
        !stderr.contains("no committed checkpoint progress"),
        "a progressing generation is not stalled:\n{stderr}"
    );
    Ok(())
}

#[tokio::test]
async fn m4t03i2_200_dropped_host_mid_backoff_errors_releases_its_writer() -> R {
    let root = tempfile::Builder::new()
        .prefix("m4t03i2-200-drop-")
        .tempdir()?;
    let (status, stderr, result) = child(root.path(), "forever-drop").await.map_err(|e| {
        format!(
            "{e}; stderr={}",
            std::fs::read_to_string(root.path().join("child-forever-drop.stderr"))
                .unwrap_or_default()
        )
    })?;
    let out = std::fs::read_to_string(root.path().join("child-forever-drop.stdout"))?;
    assert!(
        status.success(),
        "status={status}\nstderr:\n{stderr}\nstdout:\n{out}"
    );
    assert_eq!(result["writer_ended"], json!(true), "{result}");
    let ms: f64 = serde_json::from_value(result["drop_to_writer_end_ms"].clone())?;
    eprintln!("M4T03I2-200 drop result={result}");
    assert!(
        ms < 5000.0,
        "the writer ended {ms} ms after the drop (bound 15 s)"
    );
    let lines = backfill_lines(&stderr);
    assert_eq!(
        lines.len(),
        1,
        "six identical failures, one line:\n{lines:?}\n--- stderr:\n{stderr}"
    );
    assert!(
        !root.path().join(".hoh/host.json").exists(),
        "the dropped host's files went with it"
    );
    Ok(())
}

#[tokio::test]
async fn m4t03i2_200_persistent_errors_back_off_and_shutdown_is_prompt() -> R {
    let root = tempfile::Builder::new()
        .prefix("m4t03i2-200-forever-")
        .tempdir()?;
    let (status, stderr, result) = child(root.path(), "forever").await.map_err(|e| {
        format!(
            "{e}; stderr={}",
            std::fs::read_to_string(root.path().join("child-forever.stderr")).unwrap_or_default()
        )
    })?;
    let out = std::fs::read_to_string(root.path().join("child-forever.stdout"))?;
    assert!(
        status.success(),
        "status={status}\nstderr:\n{stderr}\nstdout:\n{out}"
    );
    assert_eq!(result["shutdown"], json!(true), "{result}");
    let shutdown_ms: f64 = serde_json::from_value(result["shutdown_ms"].clone())?;
    assert!(
        shutdown_ms < 5000.0,
        "shutdown while the backfill keeps failing took {shutdown_ms} ms (bound {STOP_BOUND:?})"
    );
    let failed: Vec<f64> = serde_json::from_value(result["failed_ms"].clone())?;
    assert!(failed.len() >= 6, "{result}");
    let gaps: Vec<f64> = failed.windows(2).map(|w| w[1] - w[0]).collect();
    eprintln!("M4T03I2-200 forever failed_ms={failed:?} gaps={gaps:?} shutdown_ms={shutdown_ms}");
    // Exponential, capped at 5 s: the i-th gap is 10 ms * 2^i.
    for (i, gap) in gaps.iter().enumerate() {
        let floor = 10f64 * (1u32 << i) as f64;
        assert!(
            *gap >= floor - 1.0,
            "retry {i} came too early: {gap} ms < {floor} ms: {gaps:?}"
        );
    }
    let lines = backfill_lines(&stderr);
    assert_eq!(
        lines.len(),
        1,
        "six identical failures, one line:\n{lines:?}\n--- stderr:\n{stderr}"
    );
    assert!(!stderr.contains("the stop is incomplete"), "{stderr}");
    Ok(())
}
