//! CR044-201: common publication sinks with real Store transactions and owned-process SIGKILL.
//! Spec Y is same-byte fixture metadata. This is not a Host/backfill crash test or a full adoption flow.
use super::*;
use crate::persistence::{
    FaultHooks, WritePoint, completion::tests as completion, issues::tests as issues,
    join::tests as join,
};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const CHILD: &str = "persistence::evidence::tests::cr044::cr044_201_publication_crash_child";
const ID: &str = "cr044-publication-proof";

fn start_time(pid: u32) -> R<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .ok_or("process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("process start")?
        .to_owned())
}

struct OwnedChild {
    child: Child,
    start: String,
}
impl OwnedChild {
    fn kill_and_wait(&mut self) -> R {
        assert_eq!(
            start_time(self.child.id())?,
            self.start,
            "only this registered process may be killed"
        );
        self.child.kill()?;
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(self.child.wait()?.signal(), Some(9));
        Ok(())
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none()
            && start_time(self.child.id()).ok().as_ref() == Some(&self.start)
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[derive(Debug)]
struct StopAt {
    job: String,
    point: String,
    marker: PathBuf,
    current: AtomicBool,
}
impl StopAt {
    fn stop(&self, point: &str) {
        let pid = std::process::id();
        std::fs::write(&self.marker, json!({"pid":pid,"start":start_time(pid).expect("own process"),"job":self.job,"point":point}).to_string()).expect("crash marker");
        // The parent checks ownership, kills this exact child and reaps it. A missing parent is bounded.
        std::thread::sleep(Duration::from_secs(30));
        panic!("registered crash parent did not kill its child");
    }
}
impl FaultHooks for StopAt {
    fn at(&self, job: &'static str, point: WritePoint) {
        self.current.store(job == self.job, Ordering::SeqCst);
        if job == self.job && format!("{point:?}") == self.point {
            self.stop(&self.point);
        }
    }
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.current.load(Ordering::SeqCst) && self.point == "BeforeCommit" {
            self.stop("BeforeCommit");
        }
        Ok(())
    }
}

fn publication(config: &Value) -> R<Recording> {
    let text = |key| config[key].as_str().ok_or("configuration string");
    let mut job = recording(ID, text("candidate")?, text("qa")?);
    let template = job.rows[0].clone();
    job.rows = config["acs"]
        .as_array()
        .ok_or("ACs")?
        .iter()
        .map(|ac| {
            let mut row = template.clone();
            row.ac_id = ac.as_str().expect("AC id").to_owned();
            row.spec_id = "cr044-Y".into();
            row
        })
        .collect();
    if text("case")? == "late" {
        job.source = crate::persistence::RecordingSource::Recovery;
    }
    Ok(job)
}

#[tokio::test]
#[ignore = "owned child of cr044_201_publication_kill_reopen_matrix"]
async fn cr044_201_publication_crash_child() -> R {
    let config: Value = serde_json::from_slice(&std::fs::read(
        std::env::var_os("HOH_S5_PUBLICATION_CRASH_CONFIG").ok_or("child configuration")?,
    )?)?;
    let hook = StopAt {
        job: config["job"].as_str().ok_or("job")?.into(),
        point: config["point"].as_str().ok_or("point")?.into(),
        marker: PathBuf::from(config["marker"].as_str().ok_or("marker")?),
        current: AtomicBool::new(false),
    };
    let store = Store::open(
        Path::new(config["path"].as_str().ok_or("database")?),
        Options {
            faults: Arc::new(hook),
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    if config["case"] == "close" {
        issues::reconcile(&store).await?;
    } else {
        store.record_evidence(publication(&config)?).await?;
    }
    Err("requested crash point was not reached".into())
}

#[tokio::test]
async fn cr044_201_publication_kill_reopen_matrix() -> R {
    let mut boundaries = 0;
    for case in ["direct", "deferred", "close", "late"] {
        // Evidence owns direct SQL and exposes Begun/BeforeCommit/Committed. Closing also uses writer::write.
        let points: &[&str] = if case == "close" {
            &[
                "Begun",
                "StateWritten",
                "EventsWritten",
                "OutboxWritten",
                "BeforeCommit",
                "Committed",
            ]
        } else {
            &["Begun", "BeforeCommit", "Committed"]
        };
        for point in points {
            let dir = tempfile::Builder::new()
                .prefix("m4t03-s5-publication-crash-")
                .tempdir()?;
            let (store, path, candidate, qa, reviewer, base_ac) = if case == "direct" {
                let (store, path, candidate) = world(dir.path()).await?;
                (
                    store,
                    path,
                    candidate,
                    "Q/attempt-1".to_owned(),
                    None,
                    "AC-001-01",
                )
            } else {
                let (store, path) = completion::open(dir.path())?;
                let candidate = issues::freeze_d(&store, &path, 0, 'b').await?;
                join::start_all(&store, &path).await?;
                let (qa, reviewer) =
                    join::attempts_of(&path, &crate::ids::child_id(&candidate, "round/1"))?;
                (store, path, candidate, qa, Some(reviewer), "AC-1-01")
            };
            let conn = Connection::open(&path)?;
            let mut acs = vec![base_ac.to_owned()];
            for i in 1..246 {
                let ac = format!("AC-{i:03}-99");
                conn.execute("INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) SELECT ?1,requirement_id,spec_id,body,check_id FROM acceptance_criteria WHERE ac_id=?2 AND spec_id='s1'",params![ac,base_ac])?;
                acs.push(ac);
            }
            conn.execute_batch("INSERT INTO specs SELECT 'cr044-Y',project_id,sha256,revision+1 FROM specs WHERE spec_id='s1';
                INSERT INTO requirements SELECT requirement_id,'cr044-Y',title,required_release,release_class FROM requirements WHERE spec_id='s1';
                INSERT INTO acceptance_criteria SELECT ac_id,requirement_id,'cr044-Y',body,check_id FROM acceptance_criteria WHERE spec_id='s1';
                UPDATE runs SET spec_id='cr044-Y' WHERE run_id='R';")?;
            let marker = dir.path().join("stopped.json");
            let config = json!({"path":path,"candidate":candidate,"qa":qa,"acs":acs,"case":case,"point":point,"job":if case=="close" {"VerificationReconcile"} else {"Evidence"},"marker":marker});
            let job = publication(&config)?;
            if case == "close" || case == "late" {
                let mut first = job.clone();
                if case == "late" {
                    first.record.record_id = "cr044-anchor".into();
                    first.source = crate::persistence::RecordingSource::Run;
                }
                store.record_evidence(first).await?;
                issues::settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
                issues::settle(
                    &store,
                    &path,
                    reviewer.as_deref().ok_or("reviewer")?,
                    ("reviewer", "PASS"),
                    &[],
                    &[],
                )
                .await?;
                if case == "late" {
                    issues::reconcile(&store).await?;
                }
            }
            drop(store);
            let config_path = dir.path().join("config.json");
            std::fs::write(&config_path, config.to_string())?;
            let out = std::fs::File::create(dir.path().join("child.log"))?;
            let child = Command::new(std::env::current_exe()?)
                .args(["--ignored", "--exact", CHILD, "--nocapture"])
                .env("HOH_S5_PUBLICATION_CRASH_CONFIG", &config_path)
                .stdout(Stdio::from(out.try_clone()?))
                .stderr(Stdio::from(out))
                .spawn()?;
            let mut owned = OwnedChild {
                start: start_time(child.id())?,
                child,
            };
            std::fs::write(dir.path().join("owned-process.json"),json!({"task":"M4-T03/CR044-201","pid":owned.child.id(),"start":owned.start,"configuration":config_path}).to_string())?;
            let until = Instant::now() + Duration::from_secs(15);
            while !marker.exists() {
                if let Some(exit) = owned.child.try_wait()? {
                    return Err(format!(
                        "{case}/{point} child exited {exit}: {}",
                        std::fs::read_to_string(dir.path().join("child.log"))?
                    )
                    .into());
                }
                if Instant::now() > until {
                    return Err(format!(
                        "{case}/{point} missing point: {}",
                        std::fs::read_to_string(dir.path().join("child.log"))?
                    )
                    .into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let stopped: Value = serde_json::from_slice(&std::fs::read(&marker)?)?;
            assert_eq!(stopped["pid"], owned.child.id());
            assert_eq!(stopped["start"], owned.start);
            assert_eq!(stopped["point"], *point);
            owned.kill_and_wait()?;
            let count = || {
                conn.query_row(
                    "SELECT count(*) FROM acceptance_results WHERE evidence_id=?1",
                    [ID],
                    |r| r.get::<_, i64>(0),
                )
            };
            assert_eq!(
                count()?,
                if *point == "Committed" && case != "deferred" {
                    246
                } else {
                    0
                },
                "{case}/{point}: whole publication or rollback"
            );
            let store = Store::open(
                &path,
                Options {
                    wal_probe: Some(selftest::test_probe(None)),
                    ..Options::new(crate::spawn::Direct::shared())
                },
            )?;
            if case == "close" {
                issues::reconcile(&store).await?;
            } else {
                for _ in 0..3 {
                    store.record_evidence(job.clone()).await?;
                }
            }
            if case == "deferred" {
                assert_eq!(count()?, 0);
                issues::settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
                issues::settle(
                    &store,
                    &path,
                    reviewer.as_deref().ok_or("reviewer")?,
                    ("reviewer", "PASS"),
                    &[],
                    &[],
                )
                .await?;
            }
            if case != "direct" {
                for _ in 0..3 {
                    issues::reconcile(&store).await?;
                }
            }
            for _ in 0..3 {
                store.record_evidence(job.clone()).await?;
            }
            assert_eq!(
                count()?,
                246,
                "{case}/{point}: recovery and repeat retain C=1"
            );
            assert_eq!(conn.query_row("SELECT count(*) FROM events WHERE kind='evidence.recorded' AND json_extract(payload_json,'$.evidence_id')=?1",[ID],|r|r.get::<_,i64>(0))?,1);
            if case != "direct" {
                assert_eq!(
                    conn.query_row(
                        "SELECT count(*) FROM events WHERE kind='verification.round_closed'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    1
                );
            }
            let page = store
                .reader()?
                .evidence_page("R", Some(&candidate), None, 500, None)
                .map_err(|e| format!("{e:?}"))?;
            let results = &page
                .items
                .iter()
                .find(|i| i.evidence_id == ID)
                .ok_or("evidence")?
                .results;
            assert_eq!(results.len(), 246);
            assert!(
                results
                    .iter()
                    .all(|r| r.spec_id == "cr044-Y" && r.spec_revision == 2 && !r.stale)
            );
            boundaries += 1;
            println!(
                "CR044_201_KILL {case}/{point}: 246 rows, C=1, pid={} start={}",
                owned.child.id(),
                owned.start
            );
        }
    }
    assert_eq!(boundaries, 15);
    Ok(())
}
