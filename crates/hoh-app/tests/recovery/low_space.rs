//! AC-064-04 / TEST-064-04 recovery tests (CR-028 §5, M4-T03 slice 3): object space preflight,
//! STORAGE_LOW_SPACE refusals, CLI exit 69 / no auto-retry, Pause/Cancel under low space,
//! DB_FULL distinction, QUEUED delivery diagnostic, post-recovery idempotent replay, and
//! real loop ext4 ENOSPC.
//!
//! Fault-injection subcases (CR-006 in-process `FaultHooks` / `available_override` / `PutStep`
//! errno injection) are explicitly labelled `[fault injection]` and kept separate from
//! `test_064_04_real_enospc_loop_ext4`, which exercises real `statvfs` and real kernel `ENOSPC`
//! on the loop ext4 mount named by `HOH_ENOSPC_MOUNT` (failing with `FACILITY_MISSING` when absent).

use super::world;
use super::{Host, HostConfig, R, Value, config, db, json, query};
use hoh_core::decision::{Context, Proposal};
use hoh_core::lifecycle::InputState;
use hoh_core::objects::{self, PutError, PutStep};
use hoh_core::persistence::{FaultHooks, NewInput, PersistError};
use hoh_core::protocol::{DecisionPayload, RejectionReason};
use hoh_core::space::LowSpace;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const HOH: &str = env!("CARGO_BIN_EXE_hoh");
const MIN_FREE: u64 = 32 << 20;

/// The project of [`test_064_04_cli_no_retry_exit_69`]. Drop stops a `hoh __host <project>` the client may have
/// started before the directory is removed (DC-ATTACH-HOST). The in-process host is not that command line.
struct CliProject {
    _dir: tempfile::TempDir,
    project: std::path::PathBuf,
}

impl CliProject {
    fn new() -> R<CliProject> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("p");
        Ok(CliProject { _dir: dir, project })
    }
}

impl Drop for CliProject {
    fn drop(&mut self) {
        let wanted = format!("{HOH}\0__host\0{}\0", self.project.display());
        let listed =
            || hoh_agents::identity::running_with(|c| c == wanted.as_bytes()).unwrap_or_default();
        let signal = |pid: u32, signal: rustix::process::Signal| {
            if let Some(pid) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(pid, signal);
            }
        };
        for pid in listed() {
            signal(pid, rustix::process::Signal::TERM);
        }
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !listed().is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        for pid in listed() {
            signal(pid, rustix::process::Signal::KILL);
        }
    }
}

#[derive(Debug)]
struct SpaceFault {
    /// `u64::MAX` means no override (real statvfs); any other value injects available_bytes.
    available: AtomicU64,
    /// When true, `before_commit` returns `PersistError::Full` (simulating state-tx ENOSPC/EDQUOT).
    fail_db_full: AtomicBool,
    /// Optional post-preflight object write fault `(PutStep, raw_os_error)`.
    put_step_fault: std::sync::Mutex<Option<(PutStep, i32)>>,
}

impl SpaceFault {
    fn new(available: Option<u64>) -> Arc<Self> {
        Arc::new(Self {
            available: AtomicU64::new(available.unwrap_or(u64::MAX)),
            fail_db_full: AtomicBool::new(false),
            put_step_fault: std::sync::Mutex::new(None),
        })
    }

    fn set_available(&self, bytes: Option<u64>) {
        self.available
            .store(bytes.unwrap_or(u64::MAX), Ordering::SeqCst);
    }

    fn set_db_full(&self, on: bool) {
        self.fail_db_full.store(on, Ordering::SeqCst);
    }

    fn set_put_step_fault(&self, fault: Option<(PutStep, i32)>) {
        *self
            .put_step_fault
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = fault;
    }
}

impl FaultHooks for SpaceFault {
    fn public_available_bytes(&self) -> Option<u64> {
        let v = self.available.load(Ordering::SeqCst);
        (v != u64::MAX).then_some(v)
    }

    fn public_put_step(&self, step: PutStep) -> std::io::Result<()> {
        if let Some((target, errno)) = *self
            .put_step_fault
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            && step == target
        {
            return Err(std::io::Error::from_raw_os_error(errno));
        }
        Ok(())
    }

    fn before_commit(&self) -> Result<(), PersistError> {
        if self.fail_db_full.load(Ordering::SeqCst) {
            return Err(PersistError::Full(
                "injected state tx EDQUOT (errno 122: Disk quota exceeded)".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Told when a scheduled object collection of the host finished.
#[cfg(debug_assertions)]
#[derive(Debug, Default)]
struct Collected(tokio::sync::Notify);

#[cfg(debug_assertions)]
impl hoh_app::host::HostHooks for Collected {
    fn object_gc_finished(&self) {
        self.0.notify_one();
    }
}

fn init_git(project: &Path) -> R {
    std::fs::create_dir_all(project)?;
    let status = Command::new("git")
        .args(["init", "-q"])
        .arg(project)
        .status()?;
    assert!(status.success(), "git init failed");
    Ok(())
}

async fn start_host_with(project: &Path, fault: Arc<SpaceFault>) -> R<Host> {
    let mut cfg: HostConfig = config(project);
    cfg.store.faults = fault;
    Ok(Host::start(cfg).await?)
}

async fn start_run_http(host: &Host) -> R<(String, i64)> {
    let body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-start-1",
        "idempotency_key": "key-start-1",
        "run_id": null,
        "expected_revision": 0,
        "kind": "StartRun",
        "payload": {"goal": "low space recovery test", "mode": "AUTO", "interactive": false}
    });
    let (status, reply) = world::exchange(host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(status, 202, "StartRun failed: {reply}");
    let run_id = reply["run_id"].as_str().ok_or("missing run_id")?.to_owned();
    let rev = reply["revision"].as_i64().ok_or("missing revision")?;
    Ok((run_id, rev))
}

fn large_input_text(bytes: usize) -> String {
    "L".repeat(bytes)
}

#[test]
fn test_064_04_object_write_faults() -> R {
    // [fault injection] CR-028 §5 / AC-064-04 (PutStep errno + available_override injection;
    // real loop ext4 ENOSPC is covered separately by test_064_04_real_enospc_loop_ext4):
    // - Existing object E stays readable with unchanged hash across every fault.
    // - New object N fails cleanly on WriteTemp / FsyncTemp / Publish / SyncDir with injected EDQUOT (errno 122)
    //   and ENOSPC (errno 28), leaving no temp files or dangling unreadable object.
    // - Preflight rejects new object N with exact LowSpace arithmetic while allowing reuse of existing verified E.
    // - put_file_checked rejects under low space and succeeds once space recovers.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;

    let e_bytes = b"existing-verified-object-E-payload-bytes";
    let e_sha = objects::put_checked(&project, e_bytes, MIN_FREE, Some(256 << 20))?;
    assert_eq!(objects::get(&project, &e_sha)?, e_bytes);

    let n_bytes = vec![b'N'; 32 << 10];
    let expected_n_sha = hoh_core::specindex::digest(&n_bytes);
    let n_path = objects::object_path(&project, &expected_n_sha)?;

    // Step-by-step faults (EDQUOT errno 122 and ENOSPC errno 28).
    for (step, errno) in [
        (PutStep::WriteTemp, 122),
        (PutStep::FsyncTemp, 28),
        (PutStep::Publish, 122),
        (PutStep::SyncDir, 28),
    ] {
        // Use distinct bytes per step so SyncDir (which runs after publish) doesn't pollute earlier steps.
        let mut candidate = n_bytes.clone();
        candidate.push(errno as u8);
        candidate.push(step as u8);
        let cand_sha = hoh_core::specindex::digest(&candidate);
        let cand_path = objects::object_path(&project, &cand_sha)?;
        let res = objects::put_with_fault(&project, &candidate, MIN_FREE, Some(256 << 20), &|s| {
            if s == step {
                Err(std::io::Error::from_raw_os_error(errno))
            } else {
                Ok(())
            }
        });
        assert!(
            matches!(res, Err(PutError::Io(ref err)) if hoh_core::space::is_space_error(err)
                && err.to_string().contains(&format!("os error {errno}"))),
            "step={step:?} errno={errno}: got {res:?}"
        );
        // Existing E is untouched and readable.
        assert_eq!(objects::get(&project, &e_sha)?, e_bytes);
        // No staged temp files left behind in shard dir.
        if let Some(shard) = cand_path.parent()
            && shard.exists()
        {
            for entry in std::fs::read_dir(shard)? {
                let name = entry?.file_name().to_string_lossy().into_owned();
                assert!(
                    !name.starts_with('.'),
                    "dangling staged file {name} after {step:?}"
                );
            }
        }
        if step != PutStep::SyncDir {
            assert!(
                !cand_path.exists(),
                "unpublished object must not exist after {step:?} failure"
            );
            assert!(objects::get(&project, &cand_sha).is_err());
        }
    }

    // Low-space preflight rejects new object N with exact arithmetic; E is reused cleanly under the same low space.
    let low_avail = 4 << 20;
    let err = objects::put_checked(&project, &n_bytes, MIN_FREE, Some(low_avail))
        .expect_err("new object must be rejected under low space");
    assert!(
        matches!(
            err,
            PutError::LowSpace(LowSpace {
                available_bytes,
                required_bytes,
                min_free_bytes,
            }) if available_bytes == low_avail
                && min_free_bytes == MIN_FREE
                && required_bytes == MIN_FREE + n_bytes.len() as u64
        ),
        "unexpected low-space error: {err:?}"
    );
    assert!(!n_path.exists(), "preflight refusal must not create object");
    assert_eq!(
        objects::put_checked(&project, e_bytes, MIN_FREE, Some(low_avail))?,
        e_sha,
        "existing verified object E must be reused under low space"
    );
    assert_eq!(objects::get(&project, &e_sha)?, e_bytes);

    // put_file_checked preflights before staging, then succeeds once space recovers.
    let raw = dir.path().join("raw.log");
    std::fs::write(&raw, &n_bytes)?;
    let file_err = objects::put_file_checked(&project, &raw, MIN_FREE, Some(low_avail))
        .expect_err("put_file_checked must reject under low space");
    assert!(matches!(file_err, PutError::LowSpace(_)), "{file_err:?}");
    let (sha, size) = objects::put_file_checked(&project, &raw, MIN_FREE, Some(256 << 20))?;
    assert_eq!(sha, expected_n_sha);
    assert_eq!(size, n_bytes.len() as u64);
    assert_eq!(objects::get(&project, &sha)?, n_bytes);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_low_space_http_body() -> R {
    // [fault injection] SpaceFault available_override:
    // 1. 32 KiB SendInput under low space -> ONLY 503 STORAGE_LOW_SPACE, retryable=false,
    //    exact arithmetic details, zero command/input/input.accepted/public.message rows.
    // 2. New-writing Attempt admission rejected with RejectionReason::StorageLowSpace in
    //    decisions.reason_code AND schedule.round rejected entries with byte details,
    //    preserving CR-025 ROLE_BINDING_PENDING priority and leaving no new Run BlockedReason.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let fault = SpaceFault::new(None);
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    let (run_id, rev) = start_run_http(&host).await?;

    // Drop available space below min_free_bytes (32 MiB).
    let avail = 4 << 20; // 4 MiB
    fault.set_available(Some(avail));
    let payload_len = 32 << 10; // 32 KiB (> 16 KiB inline threshold)
    let text = large_input_text(payload_len);
    let send_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-send-low-1",
        "idempotency_key": "key-send-low-1",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": text, "target_role": null, "input_kind": "REPLY"}
    });
    let (status, reply) = world::exchange(&host, "POST", "/v1/commands", Some(&send_body)).await?;
    assert_eq!(status, 503, "{reply}");
    assert_eq!(reply["code"], "STORAGE_LOW_SPACE", "{reply}");
    assert_eq!(reply["retryable"], false, "{reply}");
    assert_eq!(reply["details"]["reason"], "STORAGE_LOW_SPACE", "{reply}");
    assert_eq!(reply["details"]["available_bytes"], avail, "{reply}");
    assert_eq!(reply["details"]["min_free_bytes"], MIN_FREE, "{reply}");
    assert_eq!(
        reply["details"]["required_bytes"],
        MIN_FREE + payload_len as u64,
        "{reply}"
    );
    // Zero accepted rows/events for the refused SendInput.
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM commands WHERE command_id = 'cmd-send-low-1'"
        )?,
        "0"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')"
        )?,
        "0"
    );
    assert_eq!(
        query(&db(&project), "SELECT count(*) FROM input_queue")?,
        "0"
    );

    // Part 2: Admission rejection (Commander dispatch + schedule.round) for writer tasks under low space,
    // while preserving CR-025 ROLE_BINDING_PENDING priority and read-only task progress.
    host.shutdown().await;
    let store = hoh_core::persistence::Store::open(
        &db(&project),
        hoh_core::persistence::Options {
            wal_probe: Some(super::probe()),
            faults: fault.clone(),
            ..hoh_core::persistence::Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    let spec_sha = super::sha(1);
    super::seed(
        &project,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('sp1', (SELECT project_id FROM projects LIMIT 1), '{spec_sha}', 1);
             UPDATE runs SET state = 'RUNNING', blocked_reason = NULL, spec_id = 'sp1', revision = 10 WHERE run_id = '{run_id}';
             INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json)
               VALUES ('s-cmd', 'codex', 'commander', '1.0', '{{}}'),
                      ('s-dev', 'claude', 'developer', '1.0', '{{\"workspace_write\":true}}'),
                      ('s-qa', 'pi', 'qa', '1.0', '{{}}');
             INSERT OR REPLACE INTO role_bindings(run_id, role, agent, session_id, role_epoch, state, config_revision, bound_at)
               VALUES ('{run_id}', 'commander', 'codex', 's-cmd', 1, 'ACTIVE', 1, '2026-11-26T00:00:00Z'),
                      ('{run_id}', 'developer', 'claude', 's-dev', 1, 'ACTIVE', 1, '2026-11-26T00:00:00Z'),
                      ('{run_id}', 'qa', 'pi', 's-qa', 1, 'ACTIVE', 1, '2026-11-26T00:00:00Z');
             INSERT INTO tasks(task_id, run_id, spec_id, role, writer, state, revision, created_seq)
               VALUES ('T-write', '{run_id}', 'sp1', 'developer', 1, 'READY', 1, 1),
                      ('T-read', '{run_id}', 'sp1', 'qa', 0, 'READY', 1, 2);"
        ),
    )?;
    let mut ctx = Context {
        now: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10_000)),
        ..Context::default()
    };
    ctx.required_capabilities.insert(
        "developer".to_owned(),
        ["workspace_write".to_owned()].into(),
    );
    ctx.required_capabilities
        .insert("qa".to_owned(), Default::default());

    // Commander dispatch of writer task under low space -> Rejected(StorageLowSpace).
    let proposal = Proposal {
        decision_id: "dec-low-space-1".to_owned(),
        run_id: run_id.clone(),
        role_epoch: 1,
        expected_revision: 10,
        spec_sha256: spec_sha.clone(),
        candidate_id: None,
        causation_id: None,
        payload: DecisionPayload::Dispatch {
            task_id: "T-write".to_owned(),
            role: "developer".to_owned(),
            note: None,
        },
    };
    let decided = store.decide(proposal, ctx.clone()).await?;
    assert!(
        matches!(
            decided,
            hoh_core::persistence::Decided::Rejected {
                reason: RejectionReason::StorageLowSpace,
                ..
            }
        ),
        "expected StorageLowSpace rejection, got {decided:?}"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT reason_code FROM decisions WHERE decision_id = 'dec-low-space-1'"
        )?,
        "STORAGE_LOW_SPACE"
    );
    // Task stays READY; Run stays RUNNING with no BlockedReason.
    assert_eq!(
        query(
            &db(&project),
            "SELECT state FROM tasks WHERE task_id = 'T-write'"
        )?,
        "READY"
    );
    assert_eq!(
        query(
            &db(&project),
            &format!(
                "SELECT state || ':' || coalesce(blocked_reason, 'NONE') FROM runs WHERE run_id = '{run_id}'"
            )
        )?,
        "RUNNING:NONE"
    );

    // Automatic schedule.round under low space: writer rejected with STORAGE_LOW_SPACE, read-only still dispatched!
    let round = store.schedule_round(&run_id, ctx.clone()).await?;
    assert_eq!(
        round.dispatched.as_ref().map(|d| d.task_id.as_str()),
        Some("T-read"),
        "read-only task must still dispatch under low space"
    );
    let rejected_json = query(
        &db(&project),
        "SELECT json_extract(payload_json, '$.rejected') FROM events WHERE kind = 'schedule.round' ORDER BY seq DESC LIMIT 1",
    )?;
    let rejected: Value = serde_json::from_str(&rejected_json)?;
    assert_eq!(rejected[0]["task_id"], "T-write", "{rejected}");
    assert_eq!(
        rejected[0]["reason_code"], "STORAGE_LOW_SPACE",
        "{rejected}"
    );
    assert_eq!(rejected[0]["available_bytes"], avail, "{rejected}");
    assert_eq!(rejected[0]["min_free_bytes"], MIN_FREE, "{rejected}");

    // Recover space -> original READY T-write dispatches without creating any new task!
    // First confirm a writer-only round under low space writes one idempotent schedule.round with rejected[]
    // and keeps T-write READY with no new Run BlockedReason.
    let round_only_writer = store.schedule_round(&run_id, ctx.clone()).await?;
    assert!(round_only_writer.dispatched.is_none());
    let round_count_1 = query(
        &db(&project),
        "SELECT count(*) FROM events WHERE kind = 'schedule.round'",
    )?;
    // Second poll under identical low space is idempotent (no event spam).
    let round_only_writer_2 = store.schedule_round(&run_id, ctx.clone()).await?;
    assert!(round_only_writer_2.dispatched.is_none());
    let round_count_2 = query(
        &db(&project),
        "SELECT count(*) FROM events WHERE kind = 'schedule.round'",
    )?;
    assert_eq!(round_count_1, round_count_2);

    fault.set_available(Some(128 << 20));
    let round_after = store.schedule_round(&run_id, ctx).await?;
    assert_eq!(
        round_after.dispatched.as_ref().map(|d| d.task_id.as_str()),
        Some("T-write")
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM tasks WHERE run_id = (SELECT run_id FROM runs LIMIT 1)"
        )?,
        "2",
        "must not fabricate a new task"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_cli_no_retry_exit_69() -> R {
    // [fault injection] CR-028 §5 / M4A-2003 (SpaceFault available_override): hoh -p --resume in text, json, and stream-json under low space:
    // exit 69, 0 stdout bytes, explicit text + STORAGE_LOW_SPACE + details on stderr,
    // zero auto-retry, no run.result, no Run state change.
    let owned = CliProject::new()?;
    let project = owned.project.clone();
    init_git(&project)?;
    let fault = SpaceFault::new(None);
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    let (run_id, rev) = start_run_http(&host).await?;

    let avail = 2 << 20;
    fault.set_available(Some(avail));
    let before_rev = query(
        &db(&project),
        &format!("SELECT revision FROM runs WHERE run_id = '{run_id}'"),
    )?;
    let before_state = query(
        &db(&project),
        &format!("SELECT state FROM runs WHERE run_id = '{run_id}'"),
    )?;
    let before_run_results = query(
        &db(&project),
        "SELECT count(*) FROM events WHERE kind = 'run.result'",
    )?;
    let text = large_input_text(32 << 10);
    let home = project.parent().ok_or("project parent")?.join("home");
    std::fs::create_dir_all(&home)?;

    for mode in ["text", "json", "stream-json"] {
        let posts_before = host.commands_posted();
        let started = std::time::Instant::now();
        let out = tokio::task::spawn_blocking({
            let project = project.clone();
            let home = home.clone();
            let run_id = run_id.clone();
            let text = text.clone();
            move || {
                Command::new(HOH)
                    .args(["-p", &text, "--resume", &run_id, "--output", mode])
                    .current_dir(&project)
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &home)
                    .output()
            }
        })
        .await??;
        let elapsed = started.elapsed();
        let posts_delta = host.commands_posted() - posts_before;
        assert_eq!(
            posts_delta, 1,
            "mode={mode}: CLI must issue exactly one POST /v1/commands without auto-retry, got {posts_delta}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "mode={mode}: CLI took {elapsed:?}; expected immediate exit without retry backoff"
        );
        assert_eq!(
            out.status.code(),
            Some(69),
            "mode={mode}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "mode={mode}: expected 0 stdout bytes, got {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("输入未接受：存储空间不足（STORAGE_LOW_SPACE）"),
            "mode={mode}: missing explicit low-space message in stderr: {stderr}"
        );
        assert!(
            stderr.contains("available_bytes")
                && stderr.contains("required_bytes")
                && stderr.contains("min_free_bytes"),
            "mode={mode}: missing details in stderr: {stderr}"
        );
    }

    assert_eq!(
        query(
            &db(&project),
            &format!("SELECT revision FROM runs WHERE run_id = '{run_id}'")
        )?,
        before_rev,
        "run revision must not change"
    );
    assert_eq!(
        query(
            &db(&project),
            &format!("SELECT state FROM runs WHERE run_id = '{run_id}'")
        )?,
        before_state,
        "run state must not change"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'run.result'"
        )?,
        before_run_results,
        "must not append any new run.result"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')"
        )?,
        "0"
    );
    let _ = rev;
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_controls_accepted_under_low_space() -> R {
    // [fault injection] CR-028 §5 (SpaceFault available_override): Under low space where state tx still commits, PauseRun and CancelRun
    // still return 202 with durable events (while 32 KiB SendInput returns 503 STORAGE_LOW_SPACE).
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let fault = SpaceFault::new(None);
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    let (run_id, rev) = start_run_http(&host).await?;
    super::seed(
        &project,
        &format!("UPDATE runs SET state = 'RUNNING' WHERE run_id = '{run_id}';"),
    )?;

    fault.set_available(Some(1 << 20));
    let pause_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-pause-low",
        "idempotency_key": "key-pause-low",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "PauseRun",
        "payload": {"reason": "operator pause under low space"}
    });
    let (p_status, p_reply) =
        world::exchange(&host, "POST", "/v1/commands", Some(&pause_body)).await?;
    assert_eq!(
        p_status, 202,
        "PauseRun must succeed under low space: {p_reply}"
    );
    assert!(p_reply["revision"].as_i64().is_some(), "{p_reply}");

    // M4T03B-L1: the host's control loop may move PAUSE_REQUESTED to PAUSED (a new revision) between the two
    // commands, so CancelRun takes the run's current revision and, on 409 STALE_REVISION only, reads it again
    // (bounded). Any other answer, 503 STORAGE_LOW_SPACE included, fails at once.
    let mut c_reply = Value::Null;
    let mut c_status = 0;
    for attempt in 0..10 {
        let (_, run) = world::exchange(&host, "GET", &format!("/v1/runs/{run_id}"), None).await?;
        let current = run["revision"].as_i64().ok_or("run revision")?;
        let cancel_body = json!({
            "schema_version": "1.0",
            "command_id": format!("cmd-cancel-low-{attempt}"),
            "idempotency_key": format!("key-cancel-low-{attempt}"),
            "run_id": run_id,
            "expected_revision": current,
            "kind": "CancelRun",
            "payload": {"reason": "operator cancel under low space"}
        });
        (c_status, c_reply) =
            world::exchange(&host, "POST", "/v1/commands", Some(&cancel_body)).await?;
        if !(c_status == 409 && c_reply["code"] == "STALE_REVISION") {
            break;
        }
    }
    assert_eq!(
        c_status, 202,
        "CancelRun must succeed under low space: {c_reply}"
    );

    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'run.pause_requested'"
        )?,
        "1"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'run.cancel_requested'"
        )?,
        "1"
    );
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_db_full_is_not_low_space() -> R {
    // [fault injection] CR-028 §5 (SpaceFault before_commit EDQUOT): State transaction failure (ENOSPC/EDQUOT) produces 503 DB_FULL with retryable=true,
    // strictly distinct from 503 STORAGE_LOW_SPACE (retryable=false), and writes nothing.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let fault = SpaceFault::new(Some(256 << 20)); // Plenty of object preflight space.
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    let (run_id, rev) = start_run_http(&host).await?;

    fault.set_db_full(true);
    let body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-dbfull-1",
        "idempotency_key": "key-dbfull-1",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": "small inline text", "target_role": null, "input_kind": "REPLY"}
    });
    let (status, reply) = world::exchange(&host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(status, 503, "{reply}");
    assert_eq!(reply["code"], "DB_FULL", "{reply}");
    assert_eq!(reply["retryable"], true, "{reply}");
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM commands WHERE command_id = 'cmd-dbfull-1'"
        )?,
        "0"
    );

    // 登记故障: a 32 KiB text's object is published first, then the state transaction that would name it is refused.
    // The object is whole on disk and nothing in the database names it: no registration, segment, event or input.
    let text = large_input_text(32 << 10);
    let sha = hoh_core::specindex::digest(text.as_bytes());
    let mut large = body.clone();
    large["command_id"] = json!("cmd-dbfull-2");
    large["idempotency_key"] = json!("key-dbfull-2");
    large["payload"]["text"] = json!(text);
    let (status, reply) = world::exchange(&host, "POST", "/v1/commands", Some(&large)).await?;
    assert_eq!(
        (status, &reply["code"]),
        (503, &json!("DB_FULL")),
        "{reply}"
    );
    assert_eq!(objects::get(&project, &sha)?, text.as_bytes(), "published");
    for (what, sql) in [
        (
            "artifacts",
            format!("SELECT count(*) FROM artifacts WHERE sha256 = '{sha}'"),
        ),
        (
            "public_segments",
            format!("SELECT count(*) FROM public_segments WHERE sha256 = '{sha}'"),
        ),
        (
            "events",
            format!("SELECT count(*) FROM events WHERE instr(payload_json, '{sha}') > 0"),
        ),
        ("input_queue", "SELECT count(*) FROM input_queue".to_owned()),
        (
            "commands",
            "SELECT count(*) FROM commands WHERE command_id = 'cmd-dbfull-2'".to_owned(),
        ),
    ] {
        assert_eq!(query(&db(&project), &sql)?, "0", "{what} after the refusal");
    }
    fault.set_db_full(false);

    // 孤立48h策略不变: two registered objects nothing refers to, one written 47 h ago and one 49 h ago. The host's own
    // collection, with the grace of its configuration, runs under low space: it takes the older one alone, and the
    // object of the refused text, minutes old, stays too. (Registering one by hand is a debug build's.)
    #[cfg(debug_assertions)]
    let host = {
        let mut orphans = Vec::new();
        for (bytes, hours) in [(b"orphan of 47 hours", 47u64), (b"orphan of 49 hours", 49)] {
            let sha = objects::put_checked(&project, bytes, 0, None)?;
            let path = objects::object_path(&project, &sha.to_string())?;
            std::fs::File::options()
                .write(true)
                .open(&path)?
                .set_times(
                    std::fs::FileTimes::new()
                        .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600)),
                )?;
            host.store()
                .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
                    text_kind: sha.text_classification().map(Into::into),
                    path: objects::relative_path(&sha),
                    sha256: sha,
                    bytes: bytes.len() as u64,
                    mime: "application/octet-stream".into(),
                    kind: "fixture".into(),
                    name: "orphan".into(),
                }])
                .await?;
            orphans.push(path);
        }
        host.shutdown().await;
        fault.set_available(Some(4 << 20));
        let collected = Arc::new(Collected::default());
        let mut cfg: HostConfig = config(&project);
        cfg.store.faults = Arc::clone(&fault) as Arc<dyn FaultHooks>;
        cfg.hooks = Arc::clone(&collected) as Arc<dyn hoh_app::host::HostHooks>;
        assert_eq!(cfg.config.observability.orphan_grace_seconds, 48 * 3600);
        let host = Host::start(cfg).await?;
        tokio::time::timeout(Duration::from_secs(30), collected.0.notified()).await?;
        assert_eq!(
            orphans.iter().map(|path| path.exists()).collect::<Vec<_>>(),
            [true, false],
            "under low space the 47 h orphan stays and the 49 h one goes"
        );
        assert_eq!(objects::get(&project, &sha)?, text.as_bytes());
        host
    };
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_replay_once() -> R {
    // [fault injection] CR-028 §5 (SpaceFault available_override + before_commit):
    // 1. After low space recovers, submitting/replaying the same HTTP idempotency key is accepted at most once,
    //    creating at most one user block (public.message).
    // 2. If HTTP already 202-accepted a >16 KiB input and space drops low before delivery, the input stays QUEUED,
    //    persists a diagnostic with input_id + STORAGE_LOW_SPACE + byte counts, and recovers cleanly once space returns.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let fault = SpaceFault::new(Some(2 << 20));
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    // Temporarily allow StartRun (pins resource bundle on first run).
    fault.set_available(Some(256 << 20));
    let (run_id, rev) = start_run_http(&host).await?;
    super::seed(
        &project,
        &format!(
            "INSERT OR IGNORE INTO sessions(session_id, agent, role, agent_version, capabilities_json)
               VALUES ('s-cmd', 'codex', 'commander', '1.0', '{{}}');
             INSERT OR REPLACE INTO role_bindings(run_id, role, agent, session_id, role_epoch, state, config_revision, bound_at)
               VALUES ('{run_id}', 'commander', 'codex', 's-cmd', 1, 'ACTIVE', 1, '2026-11-26T00:00:00Z');"
        ),
    )?;

    fault.set_available(Some(2 << 20));
    let text = large_input_text(32 << 10);
    let req = json!({
        "schema_version": "1.0",
        "command_id": "cmd-replay-1",
        "idempotency_key": "key-replay-1",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": text, "target_role": null, "input_kind": "REPLY"}
    });
    let (s0, r0) = world::exchange(&host, "POST", "/v1/commands", Some(&req)).await?;
    assert_eq!(s0, 503, "{r0}");
    assert_eq!(r0["code"], "STORAGE_LOW_SPACE", "{r0}");

    // Recover space -> first submit accepts (202), identical replay returns same 202 without duplicate block.
    fault.set_available(Some(256 << 20));
    let (s1, r1) = world::exchange(&host, "POST", "/v1/commands", Some(&req)).await?;
    assert_eq!(s1, 202, "{r1}");
    let (s2, r2) = world::exchange(&host, "POST", "/v1/commands", Some(&req)).await?;
    assert_eq!(s2, 202, "{r2}");
    assert_eq!(r1, r2, "idempotent replay must match byte-for-byte");
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'public.message'"
        )?,
        "1"
    );
    assert_eq!(
        query(&db(&project), "SELECT count(*) FROM input_queue")?,
        "1"
    );

    // Part 2: Drop space BEFORE delivery of an already-QUEUED >16 KiB input.
    // Enqueue deterministically after host shutdown so the background loop cannot race our delivery step.
    host.shutdown().await;
    let store = hoh_core::persistence::Store::open(
        &db(&project),
        hoh_core::persistence::Options {
            wal_probe: Some(super::probe()),
            faults: fault.clone(),
            ..hoh_core::persistence::Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    // M4T03B-102 stall band: an input accepted at MIN_FREE + text.len() leaves ~MIN_FREE free
    // (< MIN_FREE + 1 MiB). Neither consume_input nor route_input writes an object afterwards, so
    // neither may stall the input in QUEUED inside [MIN_FREE, MIN_FREE + 1 MiB).
    let stall_cmd_id = "inp-stall-band-cmd";
    store
        .enqueue_input(NewInput {
            input_id: stall_cmd_id.to_owned(),
            run_id: run_id.clone(),
            kind: "STEER".to_owned(),
            target_role: Some("commander".to_owned()),
            payload: json!({"text": text}),
        })
        .await?;
    let stall_dev_id = "inp-stall-band-dev";
    super::seed(
        &project,
        &format!(
            "INSERT OR IGNORE INTO sessions(session_id, agent, role, agent_version, capabilities_json)
               VALUES ('s-dev', 'claude', 'developer', '1.0', '{{}}');
             INSERT OR REPLACE INTO role_bindings(run_id, role, agent, session_id, role_epoch, state, config_revision, bound_at)
               VALUES ('{run_id}', 'developer', 'claude', 's-dev', 1, 'ACTIVE', 1, '2026-11-26T00:00:00Z');"
        ),
    )?;
    store
        .enqueue_input(NewInput {
            input_id: stall_dev_id.to_owned(),
            run_id: run_id.clone(),
            kind: "STEER".to_owned(),
            target_role: Some("developer".to_owned()),
            payload: json!({"text": text}),
        })
        .await?;
    // Remaining space right after HTTP 202 accepted a 32 KiB input: MIN_FREE (strictly < MIN_FREE + 1 MiB).
    fault.set_available(Some(MIN_FREE));
    let stall_now = SystemTime::UNIX_EPOCH + Duration::from_secs(19_000);
    let cmd_claimed = store
        .claim_inputs(stall_now, vec!["commander".to_owned()], 16)
        .await?;
    let cmd_row = cmd_claimed
        .into_iter()
        .find_map(|c| c.start().filter(|row| row.message_id == stall_cmd_id))
        .ok_or("expected commander stall-band input")?;
    let dev_claimed = store
        .claim_inputs(stall_now, vec!["developer".to_owned()], 16)
        .await?;
    let dev_row = dev_claimed
        .into_iter()
        .find_map(|c| c.start().filter(|row| row.message_id == stall_dev_id))
        .ok_or("expected developer stall-band input")?;
    let cmd_consumed = store.consume_input(cmd_row.clone(), stall_now).await?;
    assert!(
        cmd_consumed.is_some(),
        "consume_input writes no object and must not stall at MIN_FREE remaining"
    );
    store
        .settle_outbox(
            &cmd_row.message_id,
            cmd_row.attempt_count,
            hoh_core::persistence::Settlement::Delivered,
            16,
        )
        .await?;
    assert_eq!(
        store.reader()?.input(stall_cmd_id)?.map(|r| r.state),
        Some(InputState::Delivered)
    );
    let dev_routed = store
        .route_input(hoh_core::persistence::InputRouting::Stage {
            row: dev_row.clone(),
            attempt: None,
            now: stall_now,
        })
        .await?;
    assert!(
        dev_routed.reply.is_some(),
        "route_input(Stage) writes no object and must not stall at MIN_FREE remaining"
    );
    store
        .settle_outbox(
            &dev_row.message_id,
            dev_row.attempt_count,
            hoh_core::persistence::Settlement::Delivered,
            16,
        )
        .await?;

    let queued_id = "inp-queued-low-1";
    store
        .enqueue_input(NewInput {
            input_id: queued_id.to_owned(),
            run_id: run_id.clone(),
            kind: "STEER".to_owned(),
            target_role: Some("commander".to_owned()),
            payload: json!({"text": text}),
        })
        .await?;
    let stream_id = "inp-queued-stream-1";
    store
        .enqueue_input(NewInput {
            input_id: stream_id.to_owned(),
            run_id: run_id.clone(),
            kind: "STEER".to_owned(),
            target_role: Some("commander".to_owned()),
            payload: json!({"text": text}),
        })
        .await?;

    // Known-length delivery write uses text.len() (NOT max(text.len(), 1 MiB)): at MIN_FREE + text.len()
    // (inside the old [MIN_FREE, MIN_FREE + 1 MiB) stall band), known-length does NOT defer, whereas
    // an unknown-length stream (None) reserves 1 MiB and DOES defer with required_bytes = MIN_FREE + 1 MiB.
    fault.set_available(Some(MIN_FREE + text.len() as u64));
    assert!(
        !store
            .defer_input_if_low_space(queued_id, Some(text.len() as u64))
            .await?,
        "known-length delivery write must use text.len(), not 1 MiB"
    );
    assert!(
        store.defer_input_if_low_space(stream_id, None).await?,
        "unknown-length stream delivery write must reserve 1 MiB"
    );
    assert_eq!(
        query(
            &db(&project),
            &format!(
                "SELECT json_extract(payload_json, '$.required_bytes') FROM events \
                 WHERE kind = 'runner.diagnostic' \
                 AND json_extract(payload_json, '$.input_id') = '{stream_id}'"
            )
        )?,
        (MIN_FREE + hoh_core::space::UNKNOWN_LENGTH_RESERVE_BYTES).to_string()
    );
    // A step that writes no object (Some(0)) never delays even under low space.
    fault.set_available(Some(2 << 20));
    assert!(
        !store.defer_input_if_low_space(queued_id, Some(0)).await?,
        "zero-byte (no object write) step must never defer"
    );

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(20_000);
    let claimed = store
        .claim_inputs(now, vec!["commander".to_owned()], 8)
        .await?;
    let row = claimed
        .into_iter()
        .find_map(|r| r.row().filter(|row| row.message_id == queued_id).cloned())
        .ok_or("expected queued input in outbox")?;
    // First: if the state tx itself fails with DB_FULL during low-space delivery, input stays QUEUED
    // and we report DB_FULL without claiming any diagnostic was persisted.
    fault.set_db_full(true);
    let err_full = store
        .defer_input_if_low_space(queued_id, Some(text.len() as u64))
        .await;
    assert!(
        matches!(err_full, Err(PersistError::Full(_))),
        "state tx failure during diagnostic must report DB_FULL, got {err_full:?}"
    );
    fault.set_db_full(false);
    assert_eq!(
        store.reader()?.input(queued_id)?.map(|r| r.state),
        Some(InputState::Queued)
    );
    assert_eq!(
        query(
            &db(&project),
            &format!(
                "SELECT count(*) FROM events WHERE kind = 'runner.diagnostic' \
                 AND json_extract(payload_json, '$.input_id') = '{queued_id}'"
            )
        )?,
        "0",
        "must not claim diagnostic persisted when state tx failed with DB_FULL"
    );

    // Second: state tx can commit while object space is low -> input stays QUEUED, diagnostic persisted once
    // with exact known-length required_bytes = MIN_FREE + text.len().
    let deferred = store
        .defer_input_if_low_space(queued_id, Some(text.len() as u64))
        .await?;
    assert!(
        deferred,
        "low-space delivery object write must defer and keep input QUEUED"
    );
    assert_eq!(
        store.reader()?.input(queued_id)?.map(|r| r.state),
        Some(InputState::Queued),
        "input must stay QUEUED under low space"
    );
    assert_eq!(
        query(
            &db(&project),
            &format!(
                "SELECT count(*) FROM events WHERE kind = 'runner.diagnostic' \
                 AND json_extract(payload_json, '$.input_id') = '{queued_id}' \
                 AND json_extract(payload_json, '$.reason') = 'STORAGE_LOW_SPACE' \
                 AND json_extract(payload_json, '$.required_bytes') = {}",
                MIN_FREE + text.len() as u64
            )
        )?,
        "1",
        "must persist low-space delivery diagnostic with input_id and exact known-length required_bytes"
    );

    // Recover space to exact boundary MIN_FREE + text.len() -> delivery proceeds, transitions QUEUED -> DELIVERED,
    // still 1 public.message!
    fault.set_available(Some(MIN_FREE + text.len() as u64));
    assert!(
        !store
            .defer_input_if_low_space(queued_id, Some(text.len() as u64))
            .await?,
        "delivery object write must proceed at MIN_FREE + text.len()"
    );
    let delivered = store
        .consume_input(row, now + Duration::from_secs(2))
        .await?;
    assert!(delivered.is_some(), "delivery must succeed after recovery");
    assert_eq!(
        store.reader()?.input(queued_id)?.map(|r| r.state),
        Some(InputState::Delivered)
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'public.message'"
        )?,
        "1",
        "recovery must not create a second user block"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_resource_pin_low_space_is_not_db_full() -> R {
    // M4T03B-101 (fault injection): A resource bundle pin refused by object space preflight must
    // return HTTP 503 STORAGE_LOW_SPACE (retryable=false) with byte fields, NEVER DB_FULL (retryable=true).
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let avail = 4 << 20;
    let fault = SpaceFault::new(Some(avail));
    let host = start_host_with(&project, Arc::clone(&fault)).await?;

    let bundle_bytes =
        serde_json::to_vec(&hoh_core::resource_bundle::Bundle::current())?.len() as u64;
    let body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-start-low-pin",
        "idempotency_key": "key-start-low-pin",
        "run_id": null,
        "expected_revision": 0,
        "kind": "StartRun",
        "payload": {"goal": "resource pin low space", "mode": "AUTO", "interactive": false}
    });
    let (status, reply) = world::exchange(&host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(status, 503, "{reply}");
    assert_eq!(
        reply["code"], "STORAGE_LOW_SPACE",
        "resource pin low space must not become DB_FULL: {reply}"
    );
    assert_eq!(reply["retryable"], false, "{reply}");
    assert_eq!(reply["details"]["reason"], "STORAGE_LOW_SPACE", "{reply}");
    assert_eq!(reply["details"]["available_bytes"], avail, "{reply}");
    assert_eq!(reply["details"]["min_free_bytes"], MIN_FREE, "{reply}");
    assert_eq!(
        reply["details"]["required_bytes"],
        MIN_FREE + bundle_bytes,
        "{reply}"
    );
    assert_eq!(query(&db(&project), "SELECT count(*) FROM runs")?, "0");
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM commands WHERE command_id = 'cmd-start-low-pin'"
        )?,
        "0"
    );

    // Recover space -> StartRun succeeds and pins the resource bundle.
    fault.set_available(Some(256 << 20));
    let (ok_status, ok_reply) = world::exchange(&host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(ok_status, 202, "{ok_reply}");
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_post_preflight_space_error_maps_to_low_space() -> R {
    // M4T03B-105 (fault injection): A write/fsync ENOSPC or EDQUOT after preflight passes must map
    // via is_space_error to HTTP 503 STORAGE_LOW_SPACE (retryable=false) with fresh byte fields,
    // NEVER 503 UNPROCESSABLE or DB_FULL, leaving no staged files or accepted rows.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
    init_git(&project)?;
    let fake_preflight_avail = 999_999_999_999u64;
    let fault = SpaceFault::new(Some(fake_preflight_avail));
    let host = start_host_with(&project, Arc::clone(&fault)).await?;
    let (run_id, rev) = start_run_http(&host).await?;

    let payload_len = 32 << 10;
    for (idx, (step, errno)) in [(PutStep::WriteTemp, 28), (PutStep::FsyncTemp, 122)]
        .into_iter()
        .enumerate()
    {
        fault.set_put_step_fault(Some((step, errno)));
        let text = format!("{idx}-{}", large_input_text(payload_len - 2));
        assert_eq!(text.len(), payload_len);
        let expected_sha = hoh_core::specindex::digest(text.as_bytes());
        let expected_path = objects::object_path(&project, &expected_sha)?;
        let send_body = json!({
            "schema_version": "1.0",
            "command_id": format!("cmd-post-preflight-{idx}"),
            "idempotency_key": format!("key-post-preflight-{idx}"),
            "run_id": run_id,
            "expected_revision": rev,
            "kind": "SendInput",
            "payload": {"text": text, "target_role": null, "input_kind": "REPLY"}
        });
        let (status, reply) =
            world::exchange(&host, "POST", "/v1/commands", Some(&send_body)).await?;
        assert_eq!(status, 503, "step={step:?} errno={errno}: {reply}");
        assert_eq!(
            reply["code"], "STORAGE_LOW_SPACE",
            "step={step:?} errno={errno}: must not be UNPROCESSABLE or DB_FULL: {reply}"
        );
        assert_eq!(reply["retryable"], false, "{reply}");
        assert_eq!(reply["details"]["reason"], "STORAGE_LOW_SPACE", "{reply}");
        assert_eq!(reply["details"]["min_free_bytes"], MIN_FREE, "{reply}");
        assert_eq!(
            reply["details"]["required_bytes"],
            MIN_FREE + payload_len as u64,
            "{reply}"
        );
        // Fresh statvfs value, not the stale fake preflight override.
        let reported_avail = reply["details"]["available_bytes"]
            .as_u64()
            .ok_or("missing available_bytes")?;
        assert_ne!(
            reported_avail, fake_preflight_avail,
            "must report fresh filesystem available_bytes, not stale preflight override"
        );
        assert!(
            !expected_path.exists(),
            "failed seal must not publish object"
        );
        if let Some(shard) = expected_path.parent()
            && shard.exists()
        {
            for entry in std::fs::read_dir(shard)? {
                let name = entry?.file_name().to_string_lossy().into_owned();
                assert!(
                    !name.starts_with('.'),
                    "dangling staged file {name} after {step:?}"
                );
            }
        }
    }

    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')"
        )?,
        "0"
    );
    assert_eq!(
        query(&db(&project), "SELECT count(*) FROM input_queue")?,
        "0"
    );

    // Clear fault -> SendInput succeeds.
    fault.set_put_step_fault(None);
    let ok_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-post-preflight-ok",
        "idempotency_key": "key-post-preflight-ok",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": large_input_text(payload_len), "target_role": null, "input_kind": "REPLY"}
    });
    let (ok_status, ok_reply) =
        world::exchange(&host, "POST", "/v1/commands", Some(&ok_body)).await?;
    assert_eq!(ok_status, 202, "{ok_reply}");
    host.shutdown().await;
    Ok(())
}

fn commit_minimal_freezable_repo(project: &Path) -> R<hoh_app::verify::freeze::Inputs> {
    init_git(project)?;
    let spec_md = "# 用户\n无\n# 范围\n无\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n## REQ-A Work\n### AC-A-01\ngiven: a\nwhen: b\nthen: c\ncheck: unit\n";
    let files = [
        (".gitignore", ".hoh/\n"),
        ("docs/spec/a.md", spec_md),
        ("environment.json", "{}\n"),
        (
            "tests/check-plan.json",
            "{\"checks\":{\"unit\":{\"argv\":[\"true\"],\"mode\":\"product\",\"cwd\":\".\",\"artifacts\":[]}}}\n",
        ),
    ];
    for (rel, body) in files {
        let p = project.join(rel);
        std::fs::create_dir_all(p.parent().ok_or("no parent")?)?;
        std::fs::write(&p, body)?;
    }
    let sources = vec![hoh_core::specindex::Source {
        path: "docs/spec/a.md".to_owned(),
        bytes: spec_md.as_bytes().to_vec(),
    }];
    let index = hoh_core::specindex::generate_index(&sources)?;
    std::fs::write(project.join(hoh_core::specindex::PATH), index.bytes())?;
    for args in [&["add", "."][..], &["commit", "-qm", "freezable repo"]] {
        let out = Command::new("git")
            .current_dir(project)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()?;
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(hoh_app::verify::freeze::Inputs {
        spec: hoh_core::specindex::PATH.into(),
        environment: "environment.json".into(),
        test_plan: "tests/check-plan.json".into(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_non_default_min_free_bytes_applies_to_writes() -> R {
    // M4T03B-100 (fault injection): Non-default observability.min_free_bytes (both 64 MiB > 32 MiB
    // default and 16 MiB < 32 MiB default) must govern resource pin, SendInput, freeze, and check
    // object writes, as well as HostConfig::product wiring.
    const HIGH_RESERVE: u64 = 64 << 20;
    const MID_AVAIL: u64 = 48 << 20; // > 32 MiB default, < 64 MiB configured
    const LOW_RESERVE: u64 = 16 << 20;
    const LOW_AVAIL: u64 = 24 << 20; // < 32 MiB default, > 16 MiB configured

    // Part 1: 64 MiB reserve with 48 MiB available -> must reject (old 32 MiB hardcode allowed it).
    let dir_hi = tempfile::tempdir()?;
    let proj_hi = dir_hi.path().join("p");
    let inputs_hi = commit_minimal_freezable_repo(&proj_hi)?;
    std::fs::create_dir_all(proj_hi.join(".hoh"))?;
    std::fs::write(
        proj_hi.join(".hoh/config.toml"),
        format!("config_version = \"1.0\"\n[observability]\nmin_free_bytes = {HIGH_RESERVE}\n"),
    )?;
    let loaded_hi = hoh_core::config::load(&proj_hi)?;
    assert_eq!(loaded_hi.observability.min_free_bytes, HIGH_RESERVE);
    let prod_cfg = hoh_app::host::HostConfig::product(
        &proj_hi,
        loaded_hi,
        std::path::PathBuf::from(HOH),
        std::ffi::OsString::from("/usr/bin:/bin"),
    );
    assert_eq!(prod_cfg.store.min_free_bytes, HIGH_RESERVE);

    let fault_hi = SpaceFault::new(Some(MID_AVAIL));
    let mut cfg_hi = config(&proj_hi);
    cfg_hi.store.min_free_bytes = HIGH_RESERVE;
    cfg_hi.store.faults = fault_hi.clone();
    let host_hi = Host::start(cfg_hi).await?;

    // Resource pin refused under 64 MiB reserve at 48 MiB available.
    let start_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-hi-start",
        "idempotency_key": "key-hi-start",
        "run_id": null,
        "expected_revision": 0,
        "kind": "StartRun",
        "payload": {"goal": "high reserve test", "mode": "AUTO", "interactive": false}
    });
    let (s, r) = world::exchange(&host_hi, "POST", "/v1/commands", Some(&start_body)).await?;
    assert_eq!(s, 503, "{r}");
    assert_eq!(r["code"], "STORAGE_LOW_SPACE", "{r}");
    assert_eq!(r["details"]["min_free_bytes"], HIGH_RESERVE, "{r}");

    // Allow StartRun, then drop back to 48 MiB for SendInput, freeze, and check.
    fault_hi.set_available(Some(256 << 20));
    let (s, r) = world::exchange(&host_hi, "POST", "/v1/commands", Some(&start_body)).await?;
    assert_eq!(s, 202, "{r}");
    let run_id = r["run_id"].as_str().ok_or("run_id")?.to_owned();
    let rev = r["revision"].as_i64().ok_or("rev")?;

    fault_hi.set_available(Some(MID_AVAIL));
    let send_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-hi-send",
        "idempotency_key": "key-hi-send",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": large_input_text(32 << 10), "target_role": null, "input_kind": "REPLY"}
    });
    let (s, r) = world::exchange(&host_hi, "POST", "/v1/commands", Some(&send_body)).await?;
    assert_eq!(s, 503, "{r}");
    assert_eq!(r["code"], "STORAGE_LOW_SPACE", "{r}");
    assert_eq!(r["details"]["min_free_bytes"], HIGH_RESERVE, "{r}");
    host_hi.shutdown().await;

    // Freeze and check must also enforce the store's 64 MiB reserve!
    let store_hi = hoh_core::persistence::Store::open(
        &db(&proj_hi),
        hoh_core::persistence::Options {
            wal_probe: Some(super::probe()),
            faults: fault_hi.clone(),
            min_free_bytes: HIGH_RESERVE,
            ..hoh_core::persistence::Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    let freeze_err = hoh_app::verify::freeze::freeze(
        &store_hi,
        &proj_hi,
        &proj_hi.join(".hoh"),
        &run_id,
        &inputs_hi,
    )
    .await
    .expect_err("freeze must fail under 64 MiB reserve when only 48 MiB available");
    let freeze_msg = freeze_err.to_string();
    assert!(
        freeze_msg.contains("STORAGE_LOW_SPACE")
            && freeze_msg.contains(&format!("min_free_bytes {HIGH_RESERVE}")),
        "expected STORAGE_LOW_SPACE with 64 MiB reserve, got: {freeze_msg}"
    );

    // Recover space -> freeze succeeds.
    fault_hi.set_available(Some(256 << 20));
    let frozen = hoh_app::verify::freeze::freeze(
        &store_hi,
        &proj_hi,
        &proj_hi.join(".hoh"),
        &run_id,
        &inputs_hi,
    )
    .await?;
    let frozen_id = match frozen {
        hoh_core::persistence::Frozen::New { candidate_id, .. }
        | hoh_core::persistence::Frozen::Existing { candidate_id, .. } => candidate_id,
    };

    // Seed a QA attempt and run check::record_attempt_change under 64 MiB reserve / 48 MiB available.
    let sp_hi = super::sha(11);
    super::seed(
        &proj_hi,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision)
               VALUES ('sp-hi', (SELECT project_id FROM projects LIMIT 1), '{sp_hi}', 1);
             INSERT INTO tasks(task_id, run_id, spec_id, role, writer, state, revision, created_seq)
               VALUES ('T-qa-hi', '{run_id}', 'sp-hi', 'qa', 0, 'LEASED', 1, 1);
             INSERT INTO attempts(attempt_id, task_id, role_epoch, host_epoch, config_revision, state, started_at)
               VALUES ('A-qa-hi', 'T-qa-hi', 1, 1, 1, 'RUNNING', '2026-11-26T00:00:00Z');"
        ),
    )?;
    let change = hoh_app::verify::check::AttemptChange {
        candidate_id: frozen_id,
        check_id: "unit".to_owned(),
        attempt_id: "A-qa-hi".to_owned(),
        tree_before: json!({"tree": "0".repeat(40)}),
        tree_after: json!({"tree": "1".repeat(40)}),
        reasons: vec!["synthetic tree change".to_owned()],
    };
    fault_hi.set_available(Some(MID_AVAIL));
    let check_err = hoh_app::verify::check::record_attempt_change(
        &store_hi,
        &proj_hi.join(".hoh"),
        &change,
    )
    .await
    .expect_err(
        "check::record_attempt_change must fail under 64 MiB reserve when only 48 MiB available",
    );
    let check_msg = format!("{check_err:?}");
    assert!(
        check_msg.contains("STORAGE_LOW_SPACE")
            && check_msg.contains(&format!("min_free_bytes {HIGH_RESERVE}")),
        "expected STORAGE_LOW_SPACE with 64 MiB reserve, got: {check_msg}"
    );

    fault_hi.set_available(Some(256 << 20));
    hoh_app::verify::check::record_attempt_change(&store_hi, &proj_hi.join(".hoh"), &change)
        .await
        .map_err(|e| format!("{e:?}"))?;
    drop(store_hi);

    // Part 2: 16 MiB reserve with 24 MiB available -> must succeed (old 32 MiB hardcode rejected it).
    let dir_lo = tempfile::tempdir()?;
    let proj_lo = dir_lo.path().join("p");
    let inputs_lo = commit_minimal_freezable_repo(&proj_lo)?;
    let fault_lo = SpaceFault::new(Some(LOW_AVAIL));
    let mut cfg_lo = config(&proj_lo);
    cfg_lo.store.min_free_bytes = LOW_RESERVE;
    cfg_lo.store.faults = fault_lo.clone();
    let host_lo = Host::start(cfg_lo).await?;
    let (run_lo, rev_lo) = start_run_http(&host_lo).await?;
    let send_lo = json!({
        "schema_version": "1.0",
        "command_id": "cmd-lo-send",
        "idempotency_key": "key-lo-send",
        "run_id": run_lo,
        "expected_revision": rev_lo,
        "kind": "SendInput",
        "payload": {"text": large_input_text(32 << 10), "target_role": null, "input_kind": "REPLY"}
    });
    let (s, r) = world::exchange(&host_lo, "POST", "/v1/commands", Some(&send_lo)).await?;
    assert_eq!(
        s, 202,
        "16 MiB reserve with 24 MiB available must pass: {r}"
    );
    host_lo.shutdown().await;

    let store_lo = hoh_core::persistence::Store::open(
        &db(&proj_lo),
        hoh_core::persistence::Options {
            wal_probe: Some(super::probe()),
            faults: fault_lo,
            min_free_bytes: LOW_RESERVE,
            ..hoh_core::persistence::Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    let frozen_lo = hoh_app::verify::freeze::freeze(
        &store_lo,
        &proj_lo,
        &proj_lo.join(".hoh"),
        &run_lo,
        &inputs_lo,
    )
    .await?;
    let frozen_lo_id = match frozen_lo {
        hoh_core::persistence::Frozen::New { candidate_id, .. }
        | hoh_core::persistence::Frozen::Existing { candidate_id, .. } => candidate_id,
    };
    let sp_lo = super::sha(12);
    super::seed(
        &proj_lo,
        &format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision)
               VALUES ('sp-lo', (SELECT project_id FROM projects LIMIT 1), '{sp_lo}', 1);
             INSERT INTO tasks(task_id, run_id, spec_id, role, writer, state, revision, created_seq)
               VALUES ('T-qa-lo', '{run_lo}', 'sp-lo', 'qa', 0, 'LEASED', 1, 1);
             INSERT INTO attempts(attempt_id, task_id, role_epoch, host_epoch, config_revision, state, started_at)
               VALUES ('A-qa-lo', 'T-qa-lo', 1, 1, 1, 'RUNNING', '2026-11-26T00:00:00Z');"
        ),
    )?;
    hoh_app::verify::check::record_attempt_change(
        &store_lo,
        &proj_lo.join(".hoh"),
        &hoh_app::verify::check::AttemptChange {
            candidate_id: frozen_lo_id,
            check_id: "unit".to_owned(),
            attempt_id: "A-qa-lo".to_owned(),
            tree_before: json!({"tree": "0".repeat(40)}),
            tree_after: json!({"tree": "1".repeat(40)}),
            reasons: vec!["synthetic tree change".to_owned()],
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let v =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Validate that `env_val` (`HOH_ENOSPC_MOUNT`) names an existing, user-writable `ext4` mountpoint
/// in `mountinfo`. Returns an explicit `FACILITY_MISSING` error otherwise (AC-064-04 / Q14).
fn validate_enospc_mount(
    env_val: Option<&std::ffi::OsStr>,
    mountinfo: &str,
) -> Result<std::path::PathBuf, String> {
    let Some(raw) = env_val.filter(|v| !v.is_empty()) else {
        return Err("FACILITY_MISSING: HOH_ENOSPC_MOUNT is unset or empty \
             (provision a user-writable loop ext4 mount via scripts/dev/test-infra.sh --m4-only)"
            .to_owned());
    };
    let path = std::path::PathBuf::from(raw);
    let meta = std::fs::metadata(&path).map_err(|e| {
        format!(
            "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} is inaccessible: {e}",
            path.display()
        )
    })?;
    if !meta.is_dir() {
        return Err(format!(
            "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} is not a directory",
            path.display()
        ));
    }
    let canonical = std::fs::canonicalize(&path).map_err(|e| {
        format!(
            "FACILITY_MISSING: cannot canonicalize HOH_ENOSPC_MOUNT={}: {e}",
            path.display()
        )
    })?;
    let mount_str = canonical.to_string_lossy();
    let mut matched_fstype: Option<String> = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let left_fields: Vec<&str> = left.split_whitespace().collect();
        let right_fields: Vec<&str> = right.split_whitespace().collect();
        if left_fields.len() < 5 || right_fields.is_empty() {
            continue;
        }
        if unescape_mountinfo(left_fields[4]) == mount_str {
            matched_fstype = Some(right_fields[0].to_owned());
        }
    }
    match matched_fstype.as_deref() {
        Some("ext4") => {}
        Some(other) => {
            return Err(format!(
                "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} has fstype {other}, expected ext4 mountpoint",
                canonical.display()
            ));
        }
        None => {
            return Err(format!(
                "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} is not a mountpoint in /proc/self/mountinfo",
                canonical.display()
            ));
        }
    }
    let probe = tempfile::Builder::new()
        .prefix("hoh-enospc-probe-")
        .tempdir_in(&canonical)
        .map_err(|e| {
            format!(
                "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} is not writable by current user: {e}",
                canonical.display()
            )
        })?;
    std::fs::write(probe.path().join("write-check"), b"ok").map_err(|e| {
        format!(
            "FACILITY_MISSING: HOH_ENOSPC_MOUNT={} write probe failed: {e}",
            canonical.display()
        )
    })?;
    drop(probe);
    Ok(canonical)
}

fn fill_leaving_bytes(dir: &Path, name: &str, leave_bytes: u64) -> R<std::path::PathBuf> {
    use std::io::Write as _;
    let filler = dir.join(name);
    let mut file = std::fs::File::create(&filler)?;
    let block = vec![0xA5u8; 256 << 10];
    loop {
        let avail = hoh_core::space::available_bytes(dir)?;
        if avail <= leave_bytes {
            break;
        }
        let want = (avail - leave_bytes).min(block.len() as u64) as usize;
        match file.write_all(&block[..want]) {
            Ok(()) => {}
            Err(e) if hoh_core::space::is_space_error(&e) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let _ = file.sync_all();
    Ok(filler)
}

fn fill_to_real_enospc(dir: &Path, name: &str) -> R<std::path::PathBuf> {
    use std::io::Write as _;
    let filler = dir.join(name);
    let mut file = std::fs::File::create(&filler)?;
    let mut hit_enospc = false;
    for chunk_size in [1 << 20, 64 << 10, 4 << 10] {
        let chunk = vec![0x5Au8; chunk_size];
        loop {
            match file.write_all(&chunk) {
                Ok(()) => {}
                Err(e) if hoh_core::space::is_space_error(&e) => {
                    hit_enospc = true;
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    let _ = file.sync_all();
    assert!(
        hit_enospc,
        "expected real kernel ENOSPC while filling loop ext4 mount"
    );
    Ok(filler)
}

#[test]
fn test_064_04_facility_missing_validation() -> R {
    // M4T03B-103: validate_enospc_mount must fail explicitly with FACILITY_MISSING when
    // HOH_ENOSPC_MOUNT is unset, empty, missing, not a mountpoint, or not ext4.
    let dir = tempfile::tempdir()?;
    let canon = std::fs::canonicalize(dir.path())?;
    let empty_mountinfo = "";
    for bad in [
        None,
        Some(std::ffi::OsStr::new("")),
        Some(std::ffi::OsStr::new("/nonexistent/hoh-enospc-missing")),
        Some(canon.as_os_str()),
    ] {
        let err = validate_enospc_mount(bad, empty_mountinfo)
            .expect_err("invalid or unmounted path must fail");
        assert!(
            err.contains("FACILITY_MISSING"),
            "expected FACILITY_MISSING, got: {err}"
        );
    }
    let tmpfs_mountinfo = format!(
        "99 44 0:99 / {} rw,relatime - tmpfs tmpfs rw\n",
        canon.display()
    );
    let err = validate_enospc_mount(Some(canon.as_os_str()), &tmpfs_mountinfo)
        .expect_err("non-ext4 mountpoint must fail");
    assert!(
        err.contains("FACILITY_MISSING") && err.contains("tmpfs"),
        "expected FACILITY_MISSING for tmpfs, got: {err}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_real_enospc_loop_ext4() -> R {
    // [real loop ext4 ENOSPC] M4T03B-103 / AC-064-04 / Q14:
    // Writes into the real loop ext4 mount named by HOH_ENOSPC_MOUNT; FAILS with FACILITY_MISSING
    // when unset or not a user-writable ext4 mountpoint. Exercises:
    // 1. Real statvfs low-space preflight (NoFaults) for 32 KiB SendInput, resource pin, object reuse, and PauseRun.
    // 2. Real kernel ENOSPC (errno 28) on ext4 mapped through space::is_space_error to STORAGE_LOW_SPACE (never DB_FULL / UNPROCESSABLE).
    // 3. Recovery after freeing space and full cleanup of our temporary directory inside the mount.
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")?;
    let env_val = std::env::var_os("HOH_ENOSPC_MOUNT");
    let mount =
        validate_enospc_mount(env_val.as_deref(), &mountinfo).unwrap_or_else(|msg| panic!("{msg}"));

    let td = tempfile::Builder::new()
        .prefix("hoh-064-04-real-")
        .tempdir_in(&mount)?;
    let td_path = td.path().to_path_buf();

    // Step 1: Real NoFaults host on the ext4 mount with enough initial room (> 32 MiB).
    let project = td.path().join("p");
    init_git(&project)?;
    let host = Host::start(config(&project)).await?;
    let (run_id, rev) = start_run_http(&host).await?;
    let e_bytes = b"real-ext4-existing-verified-object-E";
    let e_sha = objects::put_checked(&project, e_bytes, MIN_FREE, None)?;
    assert_eq!(objects::get(&project, &e_sha)?, e_bytes);

    // Step 2: Fill the ext4 mount so real statvfs available_bytes drops to ~8 MiB (< 32 MiB min_free,
    // while keeping plenty of room for SQLite state transactions).
    let filler_low = fill_leaving_bytes(td.path(), "filler-low.bin", 8 << 20)?;
    let avail_low = hoh_core::space::available_bytes(&project.join(".hoh"))?;
    assert!(
        avail_low < MIN_FREE,
        "expected real statvfs available_bytes ({avail_low}) < MIN_FREE ({MIN_FREE})"
    );

    // Real NoFaults host refuses 32 KiB SendInput with 503 STORAGE_LOW_SPACE, retryable=false.
    let payload_len = 32 << 10;
    let send_low = json!({
        "schema_version": "1.0",
        "command_id": "cmd-real-ext4-low",
        "idempotency_key": "key-real-ext4-low",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "SendInput",
        "payload": {"text": large_input_text(payload_len), "target_role": null, "input_kind": "REPLY"}
    });
    let (s, r) = world::exchange(&host, "POST", "/v1/commands", Some(&send_low)).await?;
    assert_eq!(s, 503, "real ext4 low space must refuse SendInput: {r}");
    assert_eq!(r["code"], "STORAGE_LOW_SPACE", "{r}");
    assert_eq!(r["retryable"], false, "{r}");
    assert_eq!(r["details"]["reason"], "STORAGE_LOW_SPACE", "{r}");
    assert_eq!(r["details"]["min_free_bytes"], MIN_FREE, "{r}");
    assert_eq!(
        r["details"]["required_bytes"],
        MIN_FREE + payload_len as u64,
        "{r}"
    );
    assert!(
        r["details"]["available_bytes"]
            .as_u64()
            .is_some_and(|a| a < MIN_FREE),
        "real statvfs available_bytes must be < MIN_FREE: {r}"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind IN ('input.accepted', 'public.message')"
        )?,
        "0"
    );

    // Existing object E stays readable and reusable under real low space.
    assert_eq!(
        objects::put_checked(&project, e_bytes, MIN_FREE, None)?,
        e_sha
    );
    assert_eq!(objects::get(&project, &e_sha)?, e_bytes);

    // PauseRun state tx still succeeds (202) under real low space on ext4.
    super::seed(
        &project,
        &format!("UPDATE runs SET state = 'RUNNING' WHERE run_id = '{run_id}';"),
    )?;
    let pause = json!({
        "schema_version": "1.0",
        "command_id": "cmd-real-ext4-pause",
        "idempotency_key": "key-real-ext4-pause",
        "run_id": run_id,
        "expected_revision": rev,
        "kind": "PauseRun",
        "payload": {"reason": "real ext4 low space pause"}
    });
    let (ps, pr) = world::exchange(&host, "POST", "/v1/commands", Some(&pause)).await?;
    assert_eq!(
        ps, 202,
        "PauseRun must succeed on real low-space ext4: {pr}"
    );
    assert!(
        pr["revision"].as_i64().is_some(),
        "missing pause revision: {pr}"
    );

    // Fresh project on the same real low-space ext4 mount: resource bundle pin returns 503 STORAGE_LOW_SPACE
    // (retryable=false), NEVER DB_FULL (M4T03B-101 on real ext4).
    let project_pin = td.path().join("p-pin");
    init_git(&project_pin)?;
    let host_pin = Host::start(config(&project_pin)).await?;
    let start_pin = json!({
        "schema_version": "1.0",
        "command_id": "cmd-real-pin-low",
        "idempotency_key": "key-real-pin-low",
        "run_id": null,
        "expected_revision": 0,
        "kind": "StartRun",
        "payload": {"goal": "real ext4 resource pin low space", "mode": "AUTO", "interactive": false}
    });
    let (pin_s, pin_r) =
        world::exchange(&host_pin, "POST", "/v1/commands", Some(&start_pin)).await?;
    assert_eq!(pin_s, 503, "{pin_r}");
    assert_eq!(pin_r["code"], "STORAGE_LOW_SPACE", "{pin_r}");
    assert_eq!(pin_r["retryable"], false, "{pin_r}");
    host_pin.shutdown().await;
    host.shutdown().await;

    // Step 3: Real kernel ENOSPC (errno 28) on ext4 during object write/fsync!
    // Start host_race while 8 MiB remain (so WAL selftest passes); its preflight override lets
    // SendInput reach put_public_with_fault with NO PutStep fault injection, simulating a TOCTOU
    // race into real kernel ENOSPC once filler-enospc.bin consumes the remaining ext4 blocks.
    let race_fault = SpaceFault::new(Some(256 << 20));
    let host_race = start_host_with(&project, Arc::clone(&race_fault)).await?;
    let filler_enospc = fill_to_real_enospc(td.path(), "filler-enospc.bin")?;

    // Direct object write hits REAL kernel ENOSPC (errno 28), cleaned up with E intact.
    let new_64k = vec![b'R'; 64 << 10];
    let new_sha = hoh_core::specindex::digest(&new_64k);
    let new_path = objects::object_path(&project, &new_sha)?;
    let raw_err = objects::put_checked(&project, &new_64k, 0, Some(256 << 20))
        .expect_err("real kernel ENOSPC must fail object write");
    assert!(
        matches!(raw_err, PutError::Io(ref io) if hoh_core::space::is_space_error(io)),
        "expected real kernel space error (ENOSPC), got {raw_err:?}"
    );
    assert!(
        !new_path.exists(),
        "failed ENOSPC write must not publish object"
    );
    if let Some(shard) = new_path.parent()
        && shard.exists()
    {
        for entry in std::fs::read_dir(shard)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with('.'),
                "dangling staged file {name} after real ENOSPC"
            );
        }
    }
    assert_eq!(objects::get(&project, &e_sha)?, e_bytes);

    // Product SendInput sealing hits REAL kernel ENOSPC on ext4 -> mapped via is_space_error
    // to HTTP 503 STORAGE_LOW_SPACE (retryable=false) with fresh statvfs available_bytes,
    // NEVER UNPROCESSABLE or DB_FULL.
    let rev_race: i64 = query(
        &db(&project),
        &format!("SELECT revision FROM runs WHERE run_id = '{run_id}'"),
    )?
    .parse()?;
    let send_enospc = json!({
        "schema_version": "1.0",
        "command_id": "cmd-real-ext4-enospc",
        "idempotency_key": "key-real-ext4-enospc",
        "run_id": run_id,
        "expected_revision": rev_race,
        "kind": "SendInput",
        "payload": {"text": large_input_text(64 << 10), "target_role": null, "input_kind": "REPLY"}
    });
    let (es, er) = world::exchange(&host_race, "POST", "/v1/commands", Some(&send_enospc)).await?;
    assert_eq!(es, 503, "{er}");
    assert_eq!(
        er["code"], "STORAGE_LOW_SPACE",
        "real kernel ENOSPC during public object seal must map via is_space_error to STORAGE_LOW_SPACE: {er}"
    );
    assert_eq!(er["retryable"], false, "{er}");
    assert_eq!(er["details"]["reason"], "STORAGE_LOW_SPACE", "{er}");
    assert!(
        er["details"]["available_bytes"]
            .as_u64()
            .is_some_and(|a| a < (1 << 20)),
        "expected fresh near-zero statvfs available_bytes on full ext4, got: {er}"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'public.message'"
        )?,
        "0"
    );
    host_race.shutdown().await;

    // Step 4: Free space on ext4 -> real NoFaults host accepts 32 KiB SendInput (202) and writes object.
    std::fs::remove_file(&filler_enospc)?;
    std::fs::remove_file(&filler_low)?;
    assert!(
        hoh_core::space::available_bytes(&project.join(".hoh"))? > MIN_FREE + payload_len as u64
    );

    let host_after = Host::start(config(&project)).await?;
    let rev_after: i64 = query(
        &db(&project),
        &format!("SELECT revision FROM runs WHERE run_id = '{run_id}'"),
    )?
    .parse()?;
    let send_ok = json!({
        "schema_version": "1.0",
        "command_id": "cmd-real-ext4-recovered",
        "idempotency_key": "key-real-ext4-recovered",
        "run_id": run_id,
        "expected_revision": rev_after,
        "kind": "SendInput",
        "payload": {"text": large_input_text(payload_len), "target_role": null, "input_kind": "REPLY"}
    });
    let (ok_s, ok_r) = world::exchange(&host_after, "POST", "/v1/commands", Some(&send_ok)).await?;
    assert_eq!(
        ok_s, 202,
        "SendInput must succeed once ext4 space recovers: {ok_r}"
    );
    assert_eq!(
        query(
            &db(&project),
            "SELECT count(*) FROM events WHERE kind = 'public.message'"
        )?,
        "1"
    );
    host_after.shutdown().await;

    // Step 5: Remove all test files created inside HOH_ENOSPC_MOUNT and verify clean mount.
    drop(td);
    assert!(
        !td_path.exists(),
        "tempdir inside HOH_ENOSPC_MOUNT must be removed"
    );
    Ok(())
}
