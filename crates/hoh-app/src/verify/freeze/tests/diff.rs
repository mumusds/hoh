//! REQ-012/064: frozen diff producers, without client acceptance claims.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Debug)]
struct Room {
    available: AtomicU64,
    fail_commit: AtomicBool,
}
impl hoh_core::persistence::FaultHooks for Room {
    fn public_available_bytes(&self) -> Option<u64> {
        let value = self.available.load(Ordering::SeqCst);
        (value != u64::MAX).then_some(value)
    }
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.fail_commit.load(Ordering::SeqCst) {
            Err(PersistError::Storage(
                "injected candidate commit failure".into(),
            ))
        } else {
            Ok(())
        }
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
    pub(super) fn register(root: &Path, sha: &str, bytes: u64) -> R {
        run(
            root,
            r#"import sqlite3,sys
c=sqlite3.connect(sys.argv[1]); sha=sys.argv[2]; path='.hoh/objects/sha256/'+sha[:2]+'/'+sha
c.execute('INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES(?,?,?,?,?)',(sha+':'+path,sha,path,int(sys.argv[3]),'text/x-diff'));c.commit()
"#,
            &[sha, &bytes.to_string()],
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
    world_in(dir, min_free_bytes).await
}

async fn world_in(
    dir: tempfile::TempDir,
    min_free_bytes: u64,
) -> R<(tempfile::TempDir, Store, Arc<Room>)> {
    let room = Arc::new(Room {
        available: AtomicU64::new(u64::MAX),
        fail_commit: AtomicBool::new(false),
    });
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

// S5B0-R-203: this fixture records the start while HEAD truly is unborn, in each object format.
async fn unborn_writer(object_format: &str) -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    git(
        root,
        &["init", "-q", &format!("--object-format={object_format}")],
    )?;
    std::fs::create_dir_all(root.join("docs/spec"))?;
    std::fs::create_dir_all(root.join("tests"))?;
    for (path, body) in [
        (".gitignore", ".hoh/\n"),
        ("environment.json", "{}\n"),
        ("tests/check-plan.json", "{\"checks\":{}}\n"),
        (
            "docs/spec/a.md",
            "# 用户\n# 范围\n# 非目标\n# 决策\n# 开放问题\n# 需求\n",
        ),
        ("first.txt", "first writer's change\n"),
    ] {
        std::fs::write(root.join(path), body)?;
    }
    let index = hoh_core::specindex::generate_index(&crate::host::spec::sources(root)?)?;
    std::fs::write(root.join(hoh_core::specindex::PATH), index.bytes())?;
    let (dir, store, _) = world_in(dir, 64 << 20).await?;
    let root = dir.path();
    assert!(crate::host::control::git(root, &["rev-parse", "--verify", "HEAD"]).is_err());
    tests::start(root, "R", "unborn", None)?;
    git(root, &["add", "."])?;
    git(
        root,
        &["commit", "-qm", "first commit after the writer start"],
    )?;
    let empty = String::from_utf8(crate::host::control::git(
        root,
        &["hash-object", "-t", "tree", "/dev/null"],
    )?)?
    .trim()
    .to_owned();
    assert_eq!(empty.len(), if object_format == "sha256" { 64 } else { 40 });
    let event = frozen(&store, root).await?;
    assert_eq!(
        event["diff_reason"],
        Value::Null,
        "empty tree must resolve in the repository's format: {event}"
    );
    assert_eq!(event["diff_base"], empty);
    let (_, bytes) = patch(&event, root)?;
    let expected = crate::host::control::git(
        root,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            &empty,
            &head(root)?,
        ],
    )?;
    assert_eq!(bytes, expected);
    assert_eq!(event["diff_stats"]["files_changed"], 6);
    staging_empty(root)
}

#[tokio::test]
async fn frozen_diff_unborn_writer_uses_repository_sha256_empty_tree() -> R {
    unborn_writer("sha256").await
}

#[tokio::test]
async fn frozen_diff_unborn_writer_keeps_sha1_empty_tree() -> R {
    unborn_writer("sha1").await
}

// S5B0-R-202: independent neutral command, not the producer's argument builder.
fn neutral_diff(root: &Path, base: &str, commit: &str, numstat: bool) -> R<Vec<u8>> {
    let mut args = vec![
        "--no-pager",
        "-c",
        "log.showSignature=false",
        "-c",
        "log.decorate=false",
        "-c",
        "log.follow=false",
        "-c",
        "color.ui=false",
        "-c",
        "diff.renames=false",
        "-c",
        "diff.relative=false",
        "-c",
        "diff.ignoreSubmodules=none",
        "-c",
        "diff.submodule=short",
        "-c",
        "diff.orderFile=/dev/null",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    if numstat {
        args.extend(["--numstat", "-z"]);
    } else {
        args.push("--binary");
    }
    args.extend([base, commit]);
    Ok(crate::host::control::git(root, &args)?)
}

async fn configured_diff(setting: &str) -> R {
    let (dir, store, _) = world(64 << 20).await?;
    let root = dir.path();
    git(root, &["config", "diff.renames", "false"])?;
    commit(root, "before.txt", &b"rename contents\n".repeat(20))?;
    commit(root, "a.txt", b"before\n")?;
    commit(root, "z.txt", b"before\n")?;
    let base = head(root)?;
    tests::start(root, "R", "configured", Some(&base))?;
    git(root, &["mv", "before.txt", "after.txt"])?;
    commit(root, "a.txt", b"after\n")?;
    commit(root, "z.txt", b"after\n")?;
    let committed = head(root)?;
    let expected = neutral_diff(root, &base, &committed, false)?;
    let numstat = neutral_diff(root, &base, &committed, true)?;
    match setting {
        "color" => {
            git(root, &["config", "color.ui", "always"])?;
            git(root, &["config", "color.diff", "always"])?;
        }
        "renames" => git(root, &["config", "diff.renames", "true"])?,
        "order" => {
            std::fs::write(root.join(".hoh/diff-order"), "z.txt\na.txt\n")?;
            git(root, &["config", "diff.orderFile", ".hoh/diff-order"])?;
        }
        _ => return Err("unknown fixture setting".into()),
    }
    let event = frozen(&store, root).await?;
    let (_, bytes) = patch(&event, root)?;
    assert!(
        !bytes.contains(&0x1b),
        "stored patch contains ESC bytes from repository color config"
    );
    assert_eq!(
        bytes, expected,
        "stored patch must equal neutral git output: {setting}"
    );
    assert_eq!(
        neutral_diff(root, &base, &committed, true)?,
        numstat,
        "neutral numstat unchanged"
    );
    assert_eq!(
        event["diff_stats"],
        json!({"files_changed":4,"insertions":22,"deletions":22})
    );
    staging_empty(root)
}

#[tokio::test]
async fn frozen_diff_neutralizes_repository_color() -> R {
    configured_diff("color").await
}

#[tokio::test]
async fn frozen_diff_neutralizes_repository_rename_detection() -> R {
    configured_diff("renames").await
}

#[tokio::test]
async fn frozen_diff_neutralizes_repository_order_file() -> R {
    configured_diff("order").await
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
    room.available.store(floor + 256, Ordering::SeqCst);
    let event = frozen(&store, dir.path()).await?;
    assert_eq!(event["diff_reason"], "storage_low_space");
    assert_eq!(event["diff"], Value::Null);
    assert_eq!(event["artifacts"], json!([]));
    staging_empty(dir.path())
}

fn age_patch(root: &Path, sha: &str) -> R {
    std::fs::File::options()
        .write(true)
        .open(hoh_core::objects::object_path(root, sha)?)?
        .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))?;
    Ok(())
}

async fn prepared_aged_diff() -> R<(
    tempfile::TempDir,
    Store,
    hoh_core::persistence::Freeze,
    String,
    Arc<Room>,
)> {
    let (dir, store, room) = world(64 << 20).await?;
    let root = dir.path();
    let base = head(root)?;
    tests::start(root, "R", "first", Some(&base))?;
    commit(
        root,
        "changed.rs",
        b"candidate diff kept across the transaction\n",
    )?;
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
    let held = hoh_core::objects::put_checked(root, &expected, 64 << 20, None)?;
    let sha = held.to_string();
    tests::register(root, &sha, expected.len() as u64)?;
    age_patch(root, &sha)?;
    drop(held);
    assert_eq!(
        hoh_core::objects::pins::Pins::for_project(root)?.count(&sha),
        0
    );
    // Reuse an already registered, aged, otherwise unreferenced object, so only the returned reservation
    // can protect the gap before candidate.frozen commits. Fresh-object grace cannot make this test pass.
    let observed_base = store.reader()?.run_code_base("R")?;
    let job = prepare_job_with(
        root,
        &root.join(".hoh"),
        "R",
        &inputs(),
        store.min_free_bytes(),
        None,
        observed_base.as_deref(),
    )?;
    match &job.diff {
        hoh_core::persistence::CandidateDiff::Stored { artifact, .. } => {
            assert_eq!(artifact.sha256, sha)
        }
        other => return Err(format!("missing prepared diff: {other:?}").into()),
    }
    staging_empty(root)?;
    Ok((dir, store, job, sha, room))
}

#[tokio::test]
async fn frozen_diff_reservation_protects_the_gap_then_event_root_protects_after_commit() -> R {
    let (dir, store, job, sha, _) = prepared_aged_diff().await?;
    let root = dir.path();
    let pins = hoh_core::objects::pins::Pins::for_project(root)?;
    assert!(pins.count(&sha) > 0);
    let control = b"GC must collect this aged unreferenced control";
    let orphan = hoh_core::objects::put_checked(root, control, 64 << 20, None)?;
    let orphan_sha = orphan.to_string();
    tests::register(root, &orphan_sha, control.len() as u64)?;
    drop(orphan);
    age_patch(root, &orphan_sha)?;
    let report = store
        .collect_objects(root, std::time::Duration::from_secs(48 * 3600))
        .await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert!(!report.collected.contains(&sha), "{report:?}");
    assert!(report.collected.contains(&orphan_sha), "{report:?}");
    assert!(hoh_core::objects::present(root, &sha));
    let id = job.sealed.candidate_id.clone();
    assert!(matches!(
        store.freeze_candidate(job).await?,
        Frozen::New { .. }
    ));
    assert_eq!(
        pins.count(&sha),
        0,
        "transaction completed and released its last publication reservation"
    );
    let report = store
        .collect_objects(root, std::time::Duration::from_secs(48 * 3600))
        .await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert!(!report.collected.contains(&sha), "{report:?}");
    assert!(hoh_core::objects::present(root, &sha));
    let refs = rows(
        root,
        "SELECT owner_kind,owner_id,object_sha256 FROM ui_object_references WHERE owner_kind='candidate.frozen'",
    )?;
    assert!(
        refs.as_array()
            .ok_or("reference rows")?
            .iter()
            .any(|r| r["owner_id"] == hoh_core::ids::child_id(&id, "frozen")
                && r["object_sha256"] == sha)
    );
    Ok(())
}

#[tokio::test]
async fn failed_freeze_drops_diff_reservation_without_publishing_a_root() -> R {
    let (dir, store, mut job, sha, _) = prepared_aged_diff().await?;
    job.run_id = "absent-run".into();
    assert!(matches!(
        store.freeze_candidate(job).await,
        Err(hoh_core::persistence::PersistError::RunNotFound(_))
    ));
    assert_eq!(
        hoh_core::objects::pins::Pins::for_project(dir.path())?.count(&sha),
        0
    );
    assert!(
        rows(
            dir.path(),
            "SELECT event_id FROM events WHERE kind='candidate.frozen'"
        )?
        .as_array()
        .ok_or("candidate rows")?
        .is_empty()
    );
    let report = store
        .collect_objects(dir.path(), std::time::Duration::from_secs(48 * 3600))
        .await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert!(
        report.collected.contains(&sha),
        "failed transaction left no root or pin: {report:?}"
    );
    Ok(())
}

#[tokio::test]
async fn commit_failure_rolls_back_diff_root_and_releases_publication_reservation() -> R {
    let (dir, store, job, sha, room) = prepared_aged_diff().await?;
    room.fail_commit.store(true, Ordering::SeqCst);
    let result = store.freeze_candidate(job).await;
    assert!(
        matches!(result, Err(PersistError::Storage(ref detail)) if detail == "injected candidate commit failure")
    );
    room.fail_commit.store(false, Ordering::SeqCst);
    assert_eq!(
        hoh_core::objects::pins::Pins::for_project(dir.path())?.count(&sha),
        0
    );
    assert_eq!(
        rows(dir.path(), "SELECT candidate_id FROM candidates")?,
        json!([])
    );
    assert_eq!(
        rows(
            dir.path(),
            "SELECT event_id FROM events WHERE kind='candidate.frozen'"
        )?,
        json!([])
    );
    let report = store
        .collect_objects(dir.path(), std::time::Duration::from_secs(48 * 3600))
        .await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert!(
        report.collected.contains(&sha),
        "rollback left no root or reservation: {report:?}"
    );
    staging_empty(dir.path())
}
