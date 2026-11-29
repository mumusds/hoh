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
        *last = Some(key);
        self.trace(&state)?;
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
    *cut.reader
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host.store().reader()?);
    cut.available.notify_all();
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
async fn child(root: &Path, target: usize, mode: &str) -> R<std::process::ExitStatus> {
    let output = std::fs::File::create(root.join(format!("child-{mode}-{target}.log")))?;
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg("--exact")
        .arg("cr044_fanout::cr044_host_fanout_child")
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
            return Ok(status);
        }
        if std::time::Instant::now() > deadline {
            assert_eq!(process_start(pid)?, start);
            child.kill()?;
            let _ = child.wait();
            return Err(format!("owned Host child timed out pid={pid} start={start}").into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
fn snapshot(path: &Path) -> R<Value> {
    let output=std::process::Command::new("python3").arg("-c").arg(r#"
import json,sqlite3,sys
c=sqlite3.connect(sys.argv[1]);g=c.execute('select generation from ui_index_generations where active=1').fetchone()[0]
out={}
for table,cols,order in [('ui_task_facts','seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns','task_id,seq'),('ui_task_heads','task_id,run_id,state,known,started_sec,started_ns','task_id'),('ui_attempt_heads','attempt_id,task_id,state,started_at','attempt_id'),('ui_run_winner_facts','run_id,seq,task_id','run_id,seq'),('ui_evidence_publications','evidence_id,seq','evidence_id,seq'),('ui_pending_runs','source_seq,run_id','source_seq,run_id')]:
 out[table]=c.execute(f'SELECT {cols} FROM {table} WHERE generation=? ORDER BY {order}',(g,)).fetchall()
out['source']=c.execute('SELECT seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind,effective FROM ui_event_index WHERE generation=? AND run_id="R" ORDER BY seq',(g,)).fetchall()
print(json.dumps(out))
"#).arg(path).output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_01_cr044_host_sigkill_at_each_fanout_sub_batch_103_302() -> R {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-impl3-host-kill-")
        .tempdir()?;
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
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/fixture','now'); INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO requirements VALUES('REQ-X','s','fixture',1,'required'); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('R','p','s','RUNNING','AUTO','now');",
    )?;
    for (start, end) in [(0, 120), (120, 360), (360, 601)] {
        let tasks:Vec<_>=(start..end).map(|n|json!({"task_id":format!("task-{n:04}"),"title":"x".repeat(5000),"role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]})).collect();
        store.import_plan("R", json!({"tasks":tasks})).await?;
    }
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
    store
        .finish_cancel(
            "R",
            json!({"workspace":"fixture"}),
            Default::default(),
            std::time::SystemTime::now(),
        )
        .await?;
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
    assert!(child(&baseline, 0, "after").await?.success());
    let expected = snapshot(&baseline.join(".hoh/state.db"))?;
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
    for mode in ["before", "after"] {
        for target in 1..=traces.len() {
            let root = clone(&format!("{mode}-{target}"))?;
            let killed = child(&root, target, mode).await?;
            assert_eq!(killed.signal(), Some(9), "{mode}/{target}: {killed}");
            assert!(
                child(&root, 0, "after").await?.success(),
                "reopen {mode}/{target}"
            );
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
