//! REQ-012/064: frozen diff producers, without client acceptance claims.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
struct Room(AtomicU64);
impl hoh_core::persistence::FaultHooks for Room {
    fn public_available_bytes(&self) -> Option<u64> {
        let value = self.0.load(Ordering::SeqCst);
        (value != u64::MAX).then_some(value)
    }
}

// Fixture authority rows and independent observations, never a product SQL path.
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn seed(root: &Path) -> R {
        let script = r#"
import sqlite3,sys
c=sqlite3.connect(sys.argv[1]); c.execute('PRAGMA foreign_keys=ON')
c.execute("INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec','P',?,1)",('0'*64,))
for run in ('R','other'):
 c.execute("INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES(?,'P','spec','RUNNING','AUTO','2026-01-01T00:00:00Z')",(run,))
c.commit()
"#;
        run(root, script, &[])
    }
    pub(super) fn start(root: &Path, run_id: &str, task: &str, head: Option<&str>) -> R {
        let script = r#"
import sqlite3,sys,json
c=sqlite3.connect(sys.argv[1]); c.execute('PRAGMA foreign_keys=ON')
run,task,head=sys.argv[2:]; head=json.loads(head); attempt=task+'/attempt'
c.execute("INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES(?,?,'spec','RUNNING','developer',1,1)",(task,run))
c.execute("INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES(?,?,'RUNNING',1,1,1)",(attempt,task))
c.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('P',?,?,'attempt.workspace_start',?,'2026-01-01T00:00:00Z')",(attempt+'/start',run,json.dumps({'attempt_id':attempt,'head':head})))
c.commit()
"#;
        run(
            root,
            script,
            &[run_id, task, &serde_json::to_string(&head)?],
        )
    }
    fn run(root: &Path, script: &str, args: &[&str]) -> R {
        let output = Command::new("python3")
            .args(["-c", script])
            .arg(root.join(".hoh/state.db"))
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}

async fn world(min_free_bytes: u64) -> R<(tempfile::TempDir, Store, Arc<Room>)> {
    let dir = repository_with_ignored_markdown(false)?;
    let room = Arc::new(Room(AtomicU64::new(u64::MAX)));
    let store = Store::open(
        &dir.path().join(".hoh/state.db"),
        Options {
            min_free_bytes,
            faults: room.clone(),
            wal_probe: Some(hoh_core::persistence::selftest::ProbeCommand {
                program: std::env::current_exe()?,
                args: [
                    "verify::freeze::tests::wal_probe_helper",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ]
                .map(Into::into)
                .to_vec(),
                env: vec![],
                answer_timeout: std::time::Duration::from_secs(10),
            }),
            ..Options::new(hoh_core::spawn::Direct::shared())
        },
    )?;
    store
        .ensure_project("P", dir.path().to_str().ok_or("root")?)
        .await?;
    tests::seed(dir.path())?;
    Ok((dir, store, room))
}

fn head(root: &Path) -> R<String> {
    Ok(
        String::from_utf8(crate::host::control::git(root, &["rev-parse", "HEAD"])?)?
            .trim()
            .into(),
    )
}

fn commit(root: &Path, path: &str, bytes: &[u8]) -> R {
    std::fs::write(root.join(path), bytes)?;
    git(root, &["add", path])?;
    git(root, &["commit", "-qm", "diff fixture"])
}

async fn frozen(store: &Store, root: &Path) -> R<Value> {
    let result = freeze(store, root, &root.join(".hoh"), "R", &inputs()).await?;
    let id = match result {
        Frozen::New { candidate_id, .. } | Frozen::Existing { candidate_id, .. } => candidate_id,
    };
    let events = rows(
        root,
        "SELECT payload_json FROM events WHERE kind='candidate.frozen' ORDER BY seq DESC LIMIT 1",
    )?;
    let event: Value = serde_json::from_str(events[0]["payload_json"].as_str().ok_or("payload")?)?;
    assert_eq!(event["candidate_id"], id);
    Ok(event)
}

fn patch<'a>(event: &'a Value, root: &Path) -> R<(&'a Value, Vec<u8>)> {
    let artifacts = event["artifacts"]
        .as_array()
        .ok_or("candidate diff artifacts missing")?;
    assert_eq!(artifacts.len(), 1);
    let artifact = &artifacts[0];
    assert_eq!(artifact["kind"], "candidate_diff");
    let sha = artifact["sha256"].as_str().ok_or("diff hash")?;
    let bytes = hoh_core::objects::get(root, sha)?;
    assert_eq!(artifact["bytes"], bytes.len());
    Ok((artifact, bytes))
}

fn staging_empty(root: &Path) -> R {
    let stage = root.join(".hoh/objects/staging");
    if stage.exists() {
        assert_eq!(
            std::fs::read_dir(stage)?.count(),
            0,
            "both staging phases cleaned"
        );
    }
    Ok(())
}

#[tokio::test]
async fn frozen_diff_is_cumulative_from_every_task_of_the_run() -> R {
    let (dir, store, _) = world(64 << 20).await?;
    let root = dir.path();
    let base = head(root)?;
    tests::start(root, "other", "unrelated", Some(&"f".repeat(40)))?;
    tests::start(root, "R", "first", Some(&base))?;
    commit(root, "first.rs", b"first task\n")?;
    let middle = head(root)?;
    tests::start(root, "R", "second", Some(&middle))?;
    commit(root, "second.rs", b"second task\nsecond line\n")?;
    let event = frozen(&store, root).await?;
    assert_eq!(
        event["diff_base"], base,
        "never commit^ or just the latest task's base"
    );
    assert_eq!(
        event["diff_stats"],
        json!({"files_changed":2,"insertions":3,"deletions":0})
    );
    let (artifact, bytes) = patch(&event, root)?;
    assert_eq!(artifact["text_kind"], "text");
    let expected = crate::host::control::git(
        root,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            &base,
            &head(root)?,
        ],
    )?;
    assert_eq!(bytes, expected);
    commit(root, "first.rs", b"first task revised\n")?;
    let next = frozen(&store, root).await?;
    assert_eq!(
        next["diff_base"], base,
        "later candidates share the run base"
    );
    assert_eq!(
        next["diff_stats"],
        json!({"files_changed":2,"insertions":3,"deletions":0})
    );
    staging_empty(root)
}

#[tokio::test]
async fn frozen_diff_has_explicit_no_base_without_a_writer_start() -> R {
    let (dir, store, _) = world(64 << 20).await?;
    let event = frozen(&store, dir.path()).await?;
    assert_eq!(event["diff_reason"], "no_base");
    assert_eq!(event["diff"], Value::Null);
    assert_eq!(event["diff_base"], Value::Null);
    assert_eq!(event["artifacts"], json!([]));
    staging_empty(dir.path())
}

#[tokio::test]
async fn frozen_diff_uses_empty_tree_for_a_writer_started_before_the_first_commit() -> R {
    let (dir, store, _) = world(64 << 20).await?;
    tests::start(dir.path(), "R", "initial", None)?;
    let event = frozen(&store, dir.path()).await?;
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    assert_eq!(event["diff_base"], empty);
    let (_, bytes) = patch(&event, dir.path())?;
    assert_eq!(
        bytes,
        crate::host::control::git(
            dir.path(),
            &[
                "diff",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                empty,
                &head(dir.path())?
            ]
        )?
    );
    staging_empty(dir.path())
}

#[tokio::test]
async fn frozen_binary_source_patch_is_a_text_object() -> R {
    let (dir, store, _) = world(64 << 20).await?;
    let base = head(dir.path())?;
    tests::start(dir.path(), "R", "binary", Some(&base))?;
    commit(dir.path(), "binary.bin", &[0, 255, 1, 2, 0, 128])?;
    let event = frozen(&store, dir.path()).await?;
    let (artifact, bytes) = patch(&event, dir.path())?;
    assert!(String::from_utf8(bytes)?.contains("GIT binary patch"));
    assert_eq!(artifact["text_kind"], "text");
    let id = artifact["artifact_id"].as_str().ok_or("id")?;
    assert_eq!(
        store
            .reader()?
            .artifact(id)?
            .ok_or("registered")?
            .text_kind
            .as_deref(),
        Some("text")
    );
    assert_eq!(
        event["diff_stats"],
        json!({"files_changed":1,"insertions":0,"deletions":0})
    );
    staging_empty(dir.path())
}

#[tokio::test]
async fn frozen_diff_git_failure_keeps_the_candidate_and_cleans_staging() -> R {
    let (dir, store, _) = world(64 << 20).await?;
    tests::start(dir.path(), "R", "invalid-base", Some(&"f".repeat(40)))?;
    let event = frozen(&store, dir.path()).await?;
    assert_eq!(event["diff_reason"], "git_failed");
    assert_eq!(event["diff"], Value::Null);
    assert_eq!(event["artifacts"], json!([]));
    staging_empty(dir.path())
}

#[tokio::test]
async fn frozen_diff_budget_uses_nondefault_floor_and_cleans_partial_output() -> R {
    let floor = 64 << 20;
    let (dir, store, room) = world(floor).await?;
    let base = head(dir.path())?;
    tests::start(dir.path(), "R", "budget", Some(&base))?;
    commit(dir.path(), "large.txt", &b"large diff line\n".repeat(1000))?;
    // Freeze prerequisites already have canonical objects; only the optional diff needs new space.
    drop(prepare_job(
        dir.path(),
        &dir.path().join(".hoh"),
        "R",
        &inputs(),
    )?);
    room.0.store(floor + 256, Ordering::SeqCst);
    let event = frozen(&store, dir.path()).await?;
    assert_eq!(event["diff_reason"], "storage_low_space");
    assert_eq!(event["diff"], Value::Null);
    assert_eq!(event["artifacts"], json!([]));
    staging_empty(dir.path())
}
