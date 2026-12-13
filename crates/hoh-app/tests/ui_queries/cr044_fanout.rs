//! Actual Host loop, process death before/after bounded backfill commits, and restart.
use super::*;
use hoh_core::persistence::{Options, Reader, Store, WritePoint};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

fn process_start(pid: u32) -> R<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .ok_or("process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("start identity")?
        .to_owned())
}
type Progress = (i64, i64, Option<i64>, Option<String>);
struct Cut {
    root: PathBuf,
    reader: Mutex<Option<Reader>>,
    available: Condvar,
    active: AtomicBool,
    before: bool,
    target: usize,
    count: AtomicUsize,
    ready: AtomicBool,
    last: Mutex<Option<Progress>>,
}
impl std::fmt::Debug for Cut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cut")
            .field("root", &self.root)
            .field("target", &self.target)
            .finish()
    }
}
impl Cut {
    fn kill(&self) -> R {
        let pid = std::process::id();
        let owned: Value =
            serde_json::from_slice(&std::fs::read(self.root.join("owned-process.json"))?)?;
        assert_eq!(owned["pid"], json!(pid));
        assert_eq!(owned["start"], json!(process_start(pid)?));
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL)?;
        Err("SIGKILL returned".into())
    }
    fn trace(&self, state: &hoh_core::persistence::UiIndexStatus) -> R {
        let key: Option<Value> = state
            .pending_key
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        let line = json!({"generation":state.generation,"through":state.indexed_through,"pending_seq":state.pending_seq,"key":key,"ready":state.index_ready});
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("trace.jsonl"))?;
        writeln!(file, "{line}")?;
        file.sync_all()?;
        Ok(())
    }
}
impl FaultHooks for Cut {
    fn before_job(&self, job: &'static str) {
        self.active.store(job == "UiBackfill", Ordering::SeqCst);
        if job == "UiBackfill" {
            let mut reader = self
                .reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while reader.is_none() {
                reader = self
                    .available
                    .wait(reader)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.before
            && self.active.load(Ordering::SeqCst)
            && self.target > 0
            && self.count.fetch_add(1, Ordering::SeqCst) + 1 == self.target
        {
            self.kill()
                .map_err(|e| PersistError::Storage(e.to_string()))?;
        }
        Ok(())
    }
    fn at(&self, job: &'static str, point: WritePoint) {
        if let Err(error) = self.committed(job, point) {
            panic!("Host fault trace failed: {error}");
        }
    }
}

impl Cut {
    fn committed(&self, job: &'static str, point: WritePoint) -> R {
        if job != "UiBackfill" || point != WritePoint::Committed {
            return Ok(());
        }
        let lock = self.reader.lock().map_err(|e| e.to_string())?;
        let state = lock
            .as_ref()
            .ok_or("reader not installed")?
            .ui_index_status()?;
        let key = state.progress_key();
        let mut last = self.last.lock().map_err(|e| e.to_string())?;
        if last.as_ref() == Some(&key) {
            return Ok(());
        }
        let first = last.is_none();
        *last = Some(key);
        self.trace(&state)?;
        if first && self.root.file_name().is_some_and(|name| name == "control") {
            // Fault-test coordination only: allow HTTP to enqueue behind this first sub-batch.
            std::thread::sleep(Duration::from_millis(30));
        }
        if !self.before
            && self.target > 0
            && self.count.fetch_add(1, Ordering::SeqCst) + 1 == self.target
        {
            self.kill()?;
        }
        if state.index_ready {
            self.ready.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
async fn cr044_host_fanout_child() -> R {
    let Some(root) = std::env::var_os("HOH_CR044_FANOUT_CHILD") else {
        return Ok(());
    };
    let root = PathBuf::from(root);
    let pid = std::process::id();
    std::fs::write(
        root.join("owned-process.json"),
        serde_json::to_vec(
            &json!({"owner":"m4t03-s5-impl3-host-fanout","pid":pid,"start":process_start(pid)?}),
        )?,
    )?;
    let target = std::env::var("HOH_CR044_FANOUT_CUT")?.parse()?;
    let cut = Arc::new(Cut {
        root: root.clone(),
        reader: Mutex::new(None),
        available: Condvar::new(),
        active: AtomicBool::new(false),
        before: std::env::var("HOH_CR044_FANOUT_MODE")? == "before",
        target,
        count: AtomicUsize::new(0),
        ready: AtomicBool::new(false),
        last: Mutex::new(None),
    });
    let mut cfg = config(&root);
    cfg.store.faults = cut.clone();
    let host = Host::start(cfg).await?;
    let control_probe = root.file_name().is_some_and(|name| name == "control");
    if control_probe {
        seed_sql(
            &root.join(".hoh/state.db"),
            &format!(
                "INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('control-probe','{}','RUNNING','AUTO','2026-11-28T00:00:00Z');",
                host.project_id
            ),
        )?;
    }
    *cut.reader
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host.store().reader()?);
    cut.available.notify_all();
    if control_probe {
        while !root.join("trace.jsonl").exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let body = serde_json::to_vec(
            &json!({"schema_version":"1.0","command_id":"pause-probe","idempotency_key":"pause-probe","expected_revision":0,"run_id":"control-probe","kind":"PauseRun","payload":{"reason":"between backfill batches"}}),
        )?;
        let started = std::time::Instant::now();
        let reply = http_req(&host, "POST", "/v1/commands", &[], Some(&body)).await?;
        assert_eq!(reply.status, 202, "{:?}", reply.json());
        assert!(
            !host.store().reader()?.ui_index_status()?.index_ready,
            "urgent control must be answered before all backfill finishes"
        );
        std::fs::write(
            root.join("control-evidence.json"),
            serde_json::to_vec(
                &json!({"status":202,"ack_while_building":true,"http_ack_ms":started.elapsed().as_secs_f64()*1000.}),
            )?,
        )?;
    }
    let complete = tokio::time::timeout(Duration::from_secs(60), async {
        while !cut.ready.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(host.shutdown().await);
    complete?;
    Ok(())
}
fn read_child_log(root: &Path, target: usize, mode: &str) -> String {
    let path = root.join(format!("child-{mode}-{target}.log"));
    match std::fs::read_to_string(&path) {
        Ok(content) if !content.trim().is_empty() => content,
        Ok(_) => format!("<empty child log {}>", path.display()),
        Err(e) => format!("<could not read child log {}: {e}>", path.display()),
    }
}

async fn child(root: &Path, target: usize, mode: &str) -> R<std::process::ExitStatus> {
    let output = std::fs::File::create(root.join(format!("child-{mode}-{target}.log")))?;
    let selected_test = format!(
        "{}::cr044_host_fanout_child",
        module_path!()
            .split_once("::")
            .ok_or("nested integration test module")?
            .1
    );
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg("--exact")
        .arg(&selected_test)
        .arg("--nocapture")
        .env("HOH_CR044_FANOUT_CHILD", root)
        .env("HOH_CR044_FANOUT_CUT", target.to_string())
        .env("HOH_CR044_FANOUT_MODE", mode)
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let pid = child.id();
    let start = process_start(pid)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = child.try_wait()? {
            let registered = root.join("owned-process.json");
            let raw = std::fs::read(&registered).map_err(|e| {
                let log = read_child_log(root, target, mode);
                format!(
                    "Host child {selected_test}, pid={pid}, exited {status} without registration {}: {e}\nchild output:\n{log}",
                    registered.display()
                )
            })?;
            let owned: Value = serde_json::from_slice(&raw)?;
            assert_eq!(
                owned["pid"],
                json!(pid),
                "selected child test must actually run"
            );
            assert_eq!(owned["start"], json!(start));
            return Ok(status);
        }
        if std::time::Instant::now() > deadline {
            assert_eq!(process_start(pid)?, start);
            child.kill()?;
            let _ = child.wait();
            let log = read_child_log(root, target, mode);
            return Err(format!(
                "owned Host child timed out pid={pid} start={start}\nchild output:\n{log}"
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
/// The active generation's projection (M4T03S5-802): the R run's index rows by seq, and the other index rows
/// (project-scope UI index diagnostics) by event id, kind and effect, not by seq, leaving out the reconcile events
/// each Host start writes: a killed run starts one Host more, which shifts the later seqs.
fn snapshot(path: &Path) -> R<Value> {
    let output=std::process::Command::new("python3").arg("-c").arg(r#"
import json,sqlite3,sys
c=sqlite3.connect(sys.argv[1]);g=c.execute('select generation from ui_index_generations where active=1').fetchone()[0]
out={}
for table,cols,order in [('ui_task_facts','seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns','task_id,seq'),('ui_task_heads','task_id,run_id,state,known,started_sec,started_ns','task_id'),('ui_attempt_heads','attempt_id,task_id,state,started_at','attempt_id'),('ui_run_winner_facts','run_id,seq,task_id','run_id,seq'),('ui_evidence_publications','evidence_id,seq','evidence_id,seq'),('ui_pending_runs','source_seq,run_id','source_seq,run_id'),('ui_iteration_ranges','run_id,number,iteration_key,start_seq,close_seq','run_id,number')]:
 out[table]=c.execute(f'SELECT {cols} FROM {table} WHERE generation=? ORDER BY {order}',(g,)).fetchall()
out['source']=c.execute('SELECT seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind,effective FROM ui_event_index WHERE generation=? AND run_id="R" ORDER BY seq',(g,)).fetchall()
out['project']=c.execute("SELECT e.event_id,u.run_id,u.iteration_key,u.attempt_id,u.role,u.role_epoch,u.session_id,u.input_id,u.task_id,u.candidate_id,u.kind,u.effective FROM ui_event_index u JOIN events e ON e.seq=u.seq WHERE u.generation=? AND u.run_id IS NOT 'R' AND u.kind NOT IN ('reconcile.started','reconcile.completed') ORDER BY u.seq",(g,)).fetchall()
print(json.dumps(out))
"#).arg(path).output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}
/// Unix domain socket limit enforced by `Host::start` (`SOCKET_PATH_MAX = 107`, LEAD-LOW-7).
const HOST_SOCKET_PATH_MAX: usize = 107;

/// Longest child socket path relative to the fanout test's temporary root for `1..=max_target`
/// (`before-<max_target>/.hoh/host.sock`, LOW20-R-151).
fn worst_child_socket(max_target: usize) -> String {
    format!("before-{}/.hoh/host.sock", max_target.max(1))
}

fn check_fanout_socket_budget(root: &Path, max_target: usize) -> R {
    let worst = root.join(worst_child_socket(max_target));
    let len = worst.as_os_str().len();
    if len > HOST_SOCKET_PATH_MAX {
        return Err(format!(
            "fanout temp root {} exceeds the {HOST_SOCKET_PATH_MAX}-byte Host socket path budget ({len} bytes at {}); set a shorter TMPDIR",
            root.display(),
            worst.display()
        )
        .into());
    }
    Ok(())
}

/// Create the fanout test's temporary root with a short prefix and check its worst-case `host.sock`
/// path against `Host::start`'s 107-byte Unix socket limit upfront (LEAD-LOW-7; never relaxes Host).
fn fanout_tempdir_in(base: &Path) -> R<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix("cf-").tempdir_in(base)?;
    check_fanout_socket_budget(dir.path(), 99)?;
    Ok(dir)
}

async fn run_child_checked(root: &Path, target: usize, mode: &str, label: &str) -> R {
    let status = child(root, target, mode).await?;
    if !status.success() {
        let log = read_child_log(root, target, mode);
        return Err(format!("{label}: {status}\nchild output:\n{log}").into());
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_host_sigkill_at_each_fanout_sub_batch_103_302() -> R {
    use std::os::unix::process::ExitStatusExt;
    let dir = fanout_tempdir_in(&std::env::temp_dir())?;
    std::fs::write(
        dir.path().join("owned.json"),
        b"{\"owner\":\"m4t03-s5-impl3-host-kill\"}",
    )?;
    let seed = dir.path().join("seed");
    std::fs::create_dir_all(seed.join(".hoh"))?;
    let path = seed.join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(probe()),
            ..Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    seed_sql(
        &path,
        "INSERT INTO projects(project_id,repo_path,host_epoch,created_at) VALUES('p','/fixture',1,'2026-11-28T00:00:00Z');",
    )?;
    let world =
        super::cr044_world::World::pending_round(&store, &path, "p", "R", 601, true).await?;
    store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(
        super::cr044_world::read(&path, "SELECT count(*) FROM tasks WHERE state='ACCEPTED'")?[0][0],
        3
    );
    for (start, end) in [(0, 120), (120, 360), (360, 601)] {
        let tasks:Vec<_>=(start..end).map(|n|json!({"task_id":format!("task-{n:04}"),"title":"x".repeat(5000),"role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]})).collect();
        store.import_plan("R", json!({"tasks":tasks})).await?;
    }
    store
        .request_repair(hoh_core::persistence::RepairRequest {
            run_id: "R".into(),
            task_id: "task-0600".into(),
            repair: hoh_core::persistence::Repair::Local {
                fingerprint: "terminal fixture".into(),
            },
            limit: 0,
            detail: "cancel this task".into(),
            action_id: Some("cancel-one".into()),
            hold: false,
        })
        .await?;
    let question=super::cr044_world::read(&path,"SELECT event_id FROM events WHERE kind='need_decision' AND json_extract(payload_json,'$.task_id')='task-0600' ORDER BY seq DESC LIMIT 1")?[0][0].as_str().ok_or("question")?.to_owned();
    store
        .submit_command(hoh_core::persistence::SubmitCommand {
            command_id: "answer-one".into(),
            idempotency_key: "answer-one".into(),
            kind: "AnswerQuestion".into(),
            run_id: "R".into(),
            expected_revision: store.reader()?.snapshot("R")?.ok_or("run")?.0.revision,
            payload: json!({}),
            payload_sha256: "1".repeat(64),
            target: hoh_core::persistence::RunTarget::Input(hoh_core::persistence::Input::Answer {
                question_id: question,
                answer: "cancel".into(),
                choice_id: Some("cancel".into()),
            }),
            event: NewEvent {
                project_id: "p".into(),
                run_id: Some("R".into()),
                event_id: "answer-one".into(),
                kind: ProducedEventKind::QuestionAnswerAccepted,
                payload: json!({}),
                intent: Intent::Progress,
            },
            outbox: None,
        })
        .await?;
    assert_eq!(
        super::cr044_world::read(&path, "SELECT state FROM tasks WHERE task_id='task-0600'")?[0][0],
        "CANCELLED"
    );
    // Real dispatch and runner start leave a RUNNING Task in the cancellation birth set.
    let running = world.dispatch().await?;
    world.start(&running).await?;
    assert_eq!(
        super::cr044_world::read(
            &path,
            &format!(
                "SELECT state FROM tasks WHERE task_id='{}'",
                running.task_id
            )
        )?[0][0],
        "RUNNING"
    );
    let revision = store.reader()?.snapshot("R")?.ok_or("run")?.0.revision;
    store
        .submit_command(hoh_core::persistence::SubmitCommand {
            command_id: "cancel".into(),
            idempotency_key: "cancel".into(),
            kind: "CancelRun".into(),
            run_id: "R".into(),
            expected_revision: revision,
            payload: json!({}),
            payload_sha256: "1".repeat(64),
            target: hoh_core::persistence::RunTarget::To(
                hoh_core::protocol::RunState::CancelRequested,
            ),
            event: NewEvent {
                project_id: "p".into(),
                run_id: Some("R".into()),
                event_id: "cancel".into(),
                kind: ProducedEventKind::RunCancelRequested,
                payload: json!({"state":"CANCEL_REQUESTED"}),
                intent: Intent::Progress,
            },
            outbox: None,
        })
        .await?;
    let ending = hoh_core::persistence::Ending {
        success: false,
        detail: "cancelled fixture runner".into(),
        class: hoh_core::retry::FailureClass::Transient { retry_after: None },
        at: std::time::SystemTime::now(),
        draw: 0,
        observed: hoh_core::persistence::Observed {
            workspace: Some(json!({"fixture":"workspace"})),
            ..Default::default()
        },
        unknown_effect: false,
    };
    store.runner_finished(&running.attempt_id, ending).await?;
    store
        .finish_cancel(
            "R",
            json!({"workspace":"fixture"}),
            Default::default(),
            std::time::SystemTime::now(),
        )
        .await?;
    assert_eq!(
        super::cr044_world::read(&path, "SELECT count(*) FROM tasks WHERE state='ACCEPTED'")?[0][0],
        3
    );
    assert_eq!(
        super::cr044_world::read(
            &path,
            "SELECT count(*) FROM tasks WHERE state='IMPLEMENTED'"
        )?[0][0],
        1,
        "completed consultation is preserved"
    );
    store.debug_rebuild_ui_index(false).await?;
    let ended = store.writer_ended();
    drop(store);
    assert!(ended.await);
    seed_sql(&path, "PRAGMA wal_checkpoint(TRUNCATE);")?;
    let clone = |name: &str| -> R<PathBuf> {
        let root = dir.path().join(name);
        std::fs::create_dir_all(root.join(".hoh"))?;
        std::fs::copy(&path, root.join(".hoh/state.db"))?;
        Ok(root)
    };
    let baseline = clone("baseline")?;
    run_child_checked(&baseline, 0, "after", "baseline").await?;
    let expected = snapshot(&baseline.join(".hoh/state.db"))?;
    eprintln!("CR044_HOST_BASELINE_PROJECT_ROWS {}", expected["project"]);
    assert!(
        expected["project"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "the project-scope rows are compared too: {}",
        expected["project"]
    );
    let traces: Vec<Value> = std::fs::read_to_string(baseline.join("trace.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert!(traces.len() > 6);
    assert!(
        traces
            .windows(2)
            .any(|p| p[0]["through"] == p[1]["through"] && p[0]["key"] != p[1]["key"]),
        "Host must continue when only the key advances"
    );
    eprintln!(
        "CR044_HOST_BASELINE_TRACE {}",
        serde_json::to_string(&traces)?
    );
    let births = super::cr044_world::read(
        &baseline.join(".hoh/state.db"),
        "SELECT birth_seq,max(task_id) FROM (SELECT seq AS birth_seq,task_id FROM ui_task_facts WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1) AND birth=1) GROUP BY birth_seq",
    )?;
    assert!(
        traces.iter().any(|t| {
            let key = &t["key"]["birth"];
            key.is_array()
                && births
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r[0] == key[1] && r[1] == key[2]))
        }),
        "a committed cursor must land exactly at a birth-seq boundary"
    );
    assert!(
        traces.iter().any(|t| t["key"]["phase"] == "publications"),
        "publication member fanout has a durable sub-checkpoint"
    );
    check_fanout_socket_budget(dir.path(), traces.len())?;
    let control = clone("control")?;
    run_child_checked(&control, 0, "after", "control").await?;
    eprintln!(
        "CR044_BACKFILL_CONTROL {}",
        std::fs::read_to_string(control.join("control-evidence.json"))?
    );
    for mode in ["before", "after"] {
        for target in 1..=traces.len() {
            let root = clone(&format!("{mode}-{target}"))?;
            let killed = child(&root, target, mode).await?;
            assert_eq!(
                killed.signal(),
                Some(9),
                "{mode}/{target}: {killed}\nchild output:\n{}",
                read_child_log(&root, target, mode)
            );
            run_child_checked(&root, 0, "after", &format!("reopen {mode}/{target}")).await?;
            assert_eq!(
                snapshot(&root.join(".hoh/state.db"))?,
                expected,
                "{mode}/{target}"
            );
            eprintln!(
                "CR044_HOST_SIGKILL mode={mode} boundary={target} signal=9 full_projection_equal=true"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn lead_low_7_fanout_temp_root_budget_and_child_stderr_reporting() -> R {
    const SOCKET_PATH_MAX: usize = 107;
    // (1) A 55-byte temp root (matching the Codex CR-046 reproducer) must fit `before-99/.hoh/host.sock` within 107 bytes.
    let holder = tempfile::Builder::new().prefix("ll7-").tempdir()?;
    let pad_len = 55usize.saturating_sub(holder.path().as_os_str().len() + 1);
    let base55 = holder.path().join("x".repeat(pad_len));
    std::fs::create_dir_all(&base55)?;
    let fanout_dir = fanout_tempdir_in(&base55)?;
    let worst = fanout_dir.path().join("before-99/.hoh/host.sock");
    assert!(
        worst.as_os_str().len() <= SOCKET_PATH_MAX,
        "LEAD-LOW-7: worst socket path {} is {} bytes (> {SOCKET_PATH_MAX})",
        worst.display(),
        worst.as_os_str().len()
    );

    // (2) An over-budget temp root (e.g. 85+ bytes) must be refused upfront with the 107-byte socket budget.
    let base_long = holder
        .path()
        .join("y".repeat(85usize.saturating_sub(holder.path().as_os_str().len() + 1)));
    std::fs::create_dir_all(&base_long)?;
    let budget_err = fanout_tempdir_in(&base_long)
        .expect_err("LEAD-LOW-7: over-budget temp root must be rejected upfront");
    assert!(
        budget_err.to_string().contains("107"),
        "LEAD-LOW-7: budget error must name the 107-byte socket limit, got: {budget_err}"
    );

    // (3) When a child fails (here because its host.sock exceeds 107 bytes), the parent's failure includes the child stderr.
    let too_long_child = base_long.join("z".repeat(25));
    std::fs::create_dir_all(too_long_child.join(".hoh"))?;
    let err = run_child_checked(&too_long_child, 0, "after", "long-path-repro")
        .await
        .expect_err("Host::start must refuse >107-byte socket path");
    assert!(
        err.to_string().contains("longer than 107 bytes"),
        "LEAD-LOW-7: parent error must include child stderr ('longer than 107 bytes'), got: {err}"
    );
    Ok(())
}

#[test]
fn low20_r151_fanout_budget_uses_actual_longest_dir_name_99_vs_100() -> R {
    // Construct a directory whose `before-99/.hoh/host.sock` (24 bytes) is exactly 107 bytes,
    // so `before-100/.hoh/host.sock` (25 bytes) is 108 bytes (> 107).
    let holder = tempfile::Builder::new().prefix("r151-").tempdir()?;
    let target_root_len = HOST_SOCKET_PATH_MAX - 1 - "before-99/.hoh/host.sock".len();
    let pad_len = target_root_len.saturating_sub(holder.path().as_os_str().len() + 1);
    let root = holder.path().join("x".repeat(pad_len));
    std::fs::create_dir_all(&root)?;
    assert_eq!(
        root.join("before-99/.hoh/host.sock").as_os_str().len(),
        HOST_SOCKET_PATH_MAX
    );
    assert_eq!(
        root.join("before-100/.hoh/host.sock").as_os_str().len(),
        HOST_SOCKET_PATH_MAX + 1
    );

    check_fanout_socket_budget(&root, 99)?;
    let err = check_fanout_socket_budget(&root, 100)
        .expect_err("LOW20-R-151: 100 traces produces before-100/.hoh/host.sock (108 bytes > 107)");
    assert!(
        err.to_string().contains("107"),
        "over-budget error should mention 107: {err}"
    );
    Ok(())
}
