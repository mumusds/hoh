//! AC-064-04 / TEST-064-04 recovery tests (CR-028 §5, M4-T03 slice 3): object space preflight,
//! STORAGE_LOW_SPACE refusals, CLI exit 69 / no auto-retry, Pause/Cancel under low space,
//! DB_FULL distinction, QUEUED delivery diagnostic, and post-recovery idempotent replay.
//!
//! Uses documented CR-006 in-process `FaultHooks` and object fault seams (fault injection; never
//! claims live or loop-mount ENOSPC until test-infra.json provides the loop ext4 facility, Q14).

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
        *self.put_step_fault.lock().unwrap() = fault;
    }
}

impl FaultHooks for SpaceFault {
    fn public_available_bytes(&self) -> Option<u64> {
        let v = self.available.load(Ordering::SeqCst);
        (v != u64::MAX).then_some(v)
    }

    fn public_put_step(&self, step: PutStep) -> std::io::Result<()> {
        if let Some((target, errno)) = *self.put_step_fault.lock().unwrap()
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
    // CR-028 §5 / AC-064-04 (fault injection; real loop ext4 ENOSPC waits on sibling stream test-infra.json, Q14):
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
    // CR-028 §5 / M4A-2003: hoh -p --resume in text, json, and stream-json under low space:
    // exit 69, 0 stdout bytes, explicit text + STORAGE_LOW_SPACE + details on stderr,
    // zero auto-retry, no run.result, no Run state change.
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p");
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
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home)?;

    for mode in ["text", "json", "stream-json"] {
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
    // CR-028 §5: Under low space where state tx still commits, PauseRun and CancelRun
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
    let rev2 = p_reply["revision"].as_i64().ok_or("rev2")?;

    let cancel_body = json!({
        "schema_version": "1.0",
        "command_id": "cmd-cancel-low",
        "idempotency_key": "key-cancel-low",
        "run_id": run_id,
        "expected_revision": rev2,
        "kind": "CancelRun",
        "payload": {"reason": "operator cancel under low space"}
    });
    let (c_status, c_reply) =
        world::exchange(&host, "POST", "/v1/commands", Some(&cancel_body)).await?;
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
    // CR-028 §5: State transaction failure (ENOSPC/EDQUOT) produces 503 DB_FULL with retryable=true,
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
    fault.set_db_full(false);
    host.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_064_04_replay_once() -> R {
    // CR-028 §5:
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
    fault.set_available(Some(2 << 20));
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
    let err_full = store.consume_input(row.clone(), now).await;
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

    // Second: state tx can commit while object space is low -> input stays QUEUED, diagnostic persisted once.
    let consumed = store.consume_input(row.clone(), now).await?;
    assert!(
        consumed.is_none(),
        "low-space delivery must defer and keep input QUEUED, got {consumed:?}"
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
                 AND json_extract(payload_json, '$.reason') = 'STORAGE_LOW_SPACE'"
            )
        )?,
        "1",
        "must persist low-space delivery diagnostic with input_id"
    );

    // Recover space -> consume succeeds, transitions QUEUED -> DELIVERED, still 1 public.message!
    fault.set_available(Some(256 << 20));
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
