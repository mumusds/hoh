//! Integration owner evidence for CR-028 identities and persisted occurrence semantics.
use super::*;
use hoh_core::ids::child_id;
use hoh_core::lifecycle::Lifecycle;
use hoh_core::public_output::{PublicKind, PublicPart};
use sha2::{Digest, Sha256};
const WORLD: &str = "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);";
fn message(id: &str, offset: u64, part: u64) -> PublicPart {
    PublicPart {
        native_stream: "claude".into(),
        native_item_id: id.into(),
        part,
        received_offset: part,
        block_key: id.into(),
        stream: "text".into(),
        first_offset: offset,
        kind: PublicKind::Message,
        speaker: Some("assistant".into()),
        name: None,
        text: "same segment".repeat(2000),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: false,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}
#[tokio::test]
async fn test_011_05_native_occurrences_survive_upgrade_reopen_and_stale_epoch() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    seed(
        &path,
        include_str!("../../../../contracts/sql/001_initial.sql"),
    )?;
    seed(&path, WORLD)?;
    let (store, _) = open(&dir)?;
    assert_eq!(one(&path, "PRAGMA user_version")?, 8);
    let original = message("a", 0, 0);
    let first = store.record_public("a", 1, original.clone()).await?;
    assert!(first.is_some());
    store.record_public("a", 1, message("b", 0, 0)).await?;
    store
        .record_public("a", 1, message("a", original.text.len() as u64, 1))
        .await?;
    assert_eq!(one(&path, "SELECT count(*) FROM public_segments")?, 3);
    assert_eq!(
        one(
            &path,
            "SELECT count(DISTINCT artifact_id) FROM public_segments"
        )?,
        1
    );
    let before = store.reader()?.events("r")?;
    assert!(
        store
            .record_public("a", 2, message("wrong", 0, 0))
            .await
            .is_err()
    );
    assert_eq!(store.reader()?.events("r")?, before);
    drop(store);
    let (store, _) = open(&dir)?;
    let segment_offset = original.text.len() as u64;
    assert_eq!(store.record_public("a", 1, original).await?, first);
    store
        .record_public("a", 1, message("a", segment_offset, 1))
        .await?;
    assert_eq!(store.reader()?.events("r")?, before);
    assert!(rows(&path, "PRAGMA foreign_key_check")?.is_empty());
    for row in rows(&path, "SELECT path,sha256 FROM artifacts")? {
        let text = std::fs::read(dir.path().join(row[0].as_str().ok_or("path")?))?;
        assert_eq!(text, "same segment".repeat(2000).as_bytes());
        assert_eq!(
            Sha256::digest(&text)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            row[1].as_str().ok_or("sha")?
        );
    }
    Ok(())
}
#[tokio::test]
async fn test_013_05_upgrade_backfill_snapshot_boundaries_and_resume_keep_keys() -> R {
    // Logical dump of the schema-002 store after cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2
    // committed the round opening and ran Store::reconcile_verification on ROUND. The two
    // migrations are byte-identical. Preserve every data row, including seq and timestamps.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().ok_or("parent")?)?;
    seed(
        &path,
        include_str!("../../../../contracts/sql/001_initial.sql"),
    )?;
    seed(
        &path,
        include_str!("../../../../contracts/sql/002_spec_drafting.sql"),
    )?;
    seed(
        &path,
        r#"
INSERT INTO "projects" VALUES('p','/repo',0,'now');
INSERT INTO "specs" VALUES('s','p','0000000000000000000000000000000000000000000000000000000000000001',1);
INSERT INTO "runs" VALUES('r','p','s','RUNNING','AUTO',0,0,NULL,NULL,'[]','{}',NULL,'2026-11-07T00:00:00Z');
INSERT INTO "tasks" VALUES('q','r',NULL,'s','ACCEPTED',2,'qa',0,1,0,0,0,0,3,2,0,NULL,0,NULL,NULL,'work');
INSERT INTO "tasks" VALUES('v','r',NULL,'s','ACCEPTED',2,'reviewer',0,2,0,0,0,0,3,2,0,NULL,0,NULL,NULL,'work');
INSERT INTO "attempts" VALUES('qa1','q',NULL,'SETTLED',1,1,1,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,0,NULL,NULL);
INSERT INTO "candidates" VALUES('c','r','0000000000000000000000000000000000000001','0000000000000000000000000000000000000002','0000000000000000000000000000000000000000000000000000000000000001','0000000000000000000000000000000000000000000000000000000000000002','0000000000000000000000000000000000000000000000000000000000000003','c.json','INVALID','now');
INSERT INTO "artifacts" VALUES('art','0000000000000000000000000000000000000000000000000000000000000004','invalid.json',1,'application/json');
INSERT INTO "evidence" VALUES('invalid','c','qa1','art','unit','check','INVALID','product','now');
INSERT INTO "budgets" VALUES('run','r','iterations',1.0,1.0,0.0,1);
INSERT INTO "iterations" VALUES('r/iteration/1','r',1);
INSERT INTO "events" VALUES(1,'p','round/opened','r','verification.round_opened','{"candidate_id":"c","round_id":"round","tasks":{"qa":"q","reviewer":"v"}}','2026-12-29T02:02:26Z');
INSERT INTO "events" VALUES(2,'p','round/closed','r','verification.round_closed','{"candidate_id":"c","candidate_state":"INVALID","class":null,"inputs":null,"published":[],"result_status":{"qa":null,"reviewer":null},"round_id":"round","source_task_ids":[],"verdict":"invalidated"}','2026-12-29T02:02:26Z');
INSERT INTO "events" VALUES(3,'p','c/iteration','r','iteration.completed','{"candidate_id":"c","iteration":1,"verdict":"invalidated"}','2026-12-29T02:02:26Z');
INSERT INTO "events" VALUES(4,'p','round/progress','r','progress.observed','{"round":{"fingerprints":[],"open_critical_high":0,"open_issues":0,"release_stable":false,"seq":2,"spec_added_requirement_ids":[],"spec_revision":1,"vector":{"accepted":0,"closed_issues":0,"decision_risks":0,"new_critical_high":0,"reopened_issues":0}},"round_id":"round","snapshot":{"accepted":[],"issues":{},"requirements":[],"window":{"last_progress_seq":0,"previous_open":[0,0],"reported":false,"rounds":[{"fingerprints":[],"open_critical_high":0,"open_issues":0,"release_stable":false,"seq":2,"spec_added_requirement_ids":[],"spec_revision":1,"vector":{"accepted":0,"closed_issues":0,"decision_risks":0,"new_critical_high":0,"reopened_issues":0}}]}}}','2026-12-29T02:02:26Z');
"#,
    )?;
    assert_eq!(one(&path, "PRAGMA user_version")?, 2);
    let source = rows(&path, "SELECT * FROM events ORDER BY seq")?;
    let (store, _) = open(&dir)?;
    assert!(store.ui_backfill().await?.index_ready);
    assert_eq!(rows(&path, "SELECT * FROM events ORDER BY seq")?, source);
    one_close(&path)?;
    assert_eq!(source[2][2], "c/iteration");
    assert_eq!(source[2][4], "iteration.completed");
    at_h(&store, 4, false)?;
    assert_eq!(
        store
            .reader()?
            .ui_identities("r", 4)?
            .iter()
            .map(|i| i.iteration_key.as_deref())
            .collect::<Vec<_>>(),
        [
            Some("r/iteration/1"),
            Some("r/iteration/1"),
            Some("r/iteration/1"),
            Some("r/iteration/2")
        ]
    );

    for state in [
        "COMPLETED",
        "FAILED",
        "CANCELLED",
        "PAUSED",
        "BLOCKED",
        "INCOMPLETE",
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
        seed(
            &path,
            include_str!("../../../../contracts/sql/001_initial.sql"),
        )?;
        seed(&path, WORLD)?;
        seed(
            &path,
            &format!(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e1','r','task.started','{{\"attempt_id\":\"a\"}}','now'),('p','e2','r','iteration.completed','{{\"iteration\":1}}','now'),('p','e3','r','task.started','{{\"attempt_id\":\"a\"}}','now'),('p','e4','r','run.result','{{\"state\":\"{state}\"}}','now');"
            ),
        )?;
        let (store, _) = open(&dir)?;
        assert!(matches!(
            store.reader()?.ui_identities("r", 4),
            Err(PersistError::Busy(_))
        ));
        let first = store.ui_backfill().await?;
        // CR044-105/301: the two unknown legacy task.started events append diagnostics.
        // Ready must wait for those new facts, while every original H=4 assertion stays.
        assert!(!first.index_ready);
        assert_eq!(first.indexed_through, 4);
        assert_eq!(
            one(
                &path,
                "SELECT count(*) FROM events WHERE kind='runner.diagnostic'"
            )?,
            2
        );
        let indexed = store.ui_backfill().await?;
        assert!(indexed.index_ready);
        assert_eq!(indexed.generation, first.generation);
        assert_eq!(indexed.indexed_through, 6);
        let h1 = store.reader()?.ui_identities("r", 4)?;
        assert_eq!(h1[0].iteration_key, Some(child_id("r", "iteration/1")));
        assert_eq!(h1[1].iteration_key, h1[0].iteration_key);
        assert_eq!(
            h1[2].iteration_key,
            if matches!(state, "PAUSED" | "BLOCKED") {
                Some(child_id("r", "iteration/2"))
            } else {
                None
            }
        );
        if state == "INCOMPLETE" {
            store
                .commit(Commit {
                    events: vec![
                        NewEvent {
                            intent: Intent::Progress,
                            project_id: "p".into(),
                            run_id: Some("r".into()),
                            event_id: "resume/reconcile".into(),
                            kind: hoh_core::kinds::ProducedEventKind::ReconcileRun,
                            payload: json!({"from":"INCOMPLETE","command_id":"resume"}),
                        },
                        NewEvent {
                            intent: Intent::Progress,
                            project_id: "p".into(),
                            run_id: Some("r".into()),
                            event_id: "resume".into(),
                            kind: hoh_core::kinds::ProducedEventKind::RunResumed,
                            payload: json!({"command_id":"resume","reason":"continue"}),
                        },
                    ],
                    ..Default::default()
                })
                .await?;
            let resumed_h = store.reader()?.max_seq()?;
            assert_eq!(resumed_h, 8, "two resume facts follow the two diagnostics");
            assert_eq!(
                store.reader()?.ui_identities("r", resumed_h)?[2].iteration_key,
                Some(child_id("r", "iteration/2"))
            );
            assert_eq!(store.reader()?.ui_identities("r", 4)?, h1);
        }
        drop(store);
        let (store, _) = open(&dir)?;
        assert_eq!(store.ui_backfill().await?.generation, indexed.generation);
        assert_eq!(store.reader()?.ui_identities("r", 4)?, h1);
        assert_eq!(one(&path, "SELECT count(*) FROM iterations")?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn test_011_05_reconcile_keeps_native_history_and_marks_the_interruption() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path, WORLD)?;
    let part = message("partial", 0, 0);
    let seq = store.record_public("a", 1, part.clone()).await?;
    let now = SystemTime::now();
    let row = store.reconcile_scan("p", now).await?.remove(0);
    store
        .reconcile_apply(
            row,
            hoh_core::reconcile::Disposition::UnknownEffect {
                effects: Vec::new(),
                unknown: Vec::new(),
            },
            hoh_core::reconcile::Process::Gone {
                basis: "integration fixture process gone".into(),
            },
            "reconcile",
            now,
            0,
        )
        .await?;
    let before = store.reader()?.events("r")?;
    assert!(
        before
            .iter()
            .any(|(k, p)| k == "public.gap" && p["attempt_id"] == "a" && p["current"] == false)
    );
    drop(store);
    let (store, _) = open(&dir)?;
    assert_eq!(store.record_public("a", 1, part).await?, seq);
    assert_eq!(store.reader()?.events("r")?, before);
    assert!(
        store
            .record_public("a", 2, message("partial", 0, 0))
            .await
            .is_err()
    );
    store.record_public("a", 1, message("late", 0, 0)).await?;
    let late = store
        .reader()?
        .events("r")?
        .into_iter()
        .find(|(_, p)| p["native_item_id"] == "late")
        .ok_or("late history")?
        .1;
    assert_eq!(late["current"], false);
    assert_eq!(late["role_epoch"], 1);
    Ok(())
}

#[tokio::test]
async fn test_013_05_upgrade_backfill_resumes_a_durable_bounded_checkpoint() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().ok_or("parent")?)?;
    seed(
        &path,
        include_str!("../../../../contracts/sql/001_initial.sql"),
    )?;
    seed(&path, WORLD)?;
    seed(
        &path,
        "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1001) INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) SELECT 'p','old/'||x,'r','task.updated','{}','now' FROM n;",
    )?;
    let (store, _) = open(&dir)?;
    let first = store.ui_backfill().await?;
    // CR044-102 bounds derived writes, including diagnostics/checkpoint updates, rather
    // than promising 500 source events per call. Keep the original logical prefixes
    // below, and check the actual durable sub-checkpoint across the reopen.
    assert!((1..=500).contains(&first.indexed_through));
    assert!(!first.index_ready);
    let stopped = store.writer_ended();
    drop(store);
    assert!(stopped.await);
    let (store, _) = open(&dir)?;
    assert_eq!(store.reader()?.ui_index_status()?, first);
    let second = store.ui_backfill().await?;
    assert_eq!(second.generation, first.generation);
    assert!((1..=500).contains(&(second.indexed_through - first.indexed_through)));
    assert!(!second.index_ready);
    let mut last = store.ui_backfill().await?;
    assert!(!last.index_ready);
    assert!((1..=500).contains(&(last.indexed_through - second.indexed_through)));
    let mut prefixes = Vec::new();
    // The 500/1000/1500 prefixes must still be complete, but may now span several
    // committed sub-batches. Unknown kinds each add one diagnostic before Ready.
    for _ in 0..32 {
        for checkpoint in [500, 1000, 1500] {
            if last.indexed_through >= checkpoint && !prefixes.contains(&checkpoint) {
                assert_eq!(
                    one(
                        &path,
                        &format!(
                            "SELECT count(*) FROM ui_event_index WHERE generation={} AND seq<={checkpoint}",
                            first.generation
                        )
                    )?,
                    checkpoint
                );
                prefixes.push(checkpoint);
            }
        }
        if last.index_ready {
            break;
        }
        let next = store.ui_backfill().await?;
        assert_eq!(next.generation, first.generation);
        assert_ne!(next.progress_key(), last.progress_key());
        assert!((0..=500).contains(&(next.indexed_through - last.indexed_through)));
        last = next;
    }
    assert_eq!(prefixes, [500, 1000, 1500]);
    assert!(last.index_ready);
    assert_eq!(last.generation, first.generation);
    assert_eq!(last.indexed_through, 2002);
    assert_eq!(store.reader()?.ui_identities("r", 1001)?.len(), 1001);
    assert_eq!(store.ui_backfill().await?, last);
    assert_eq!(
        one(
            &path,
            "SELECT count(*) FROM events WHERE kind='task.updated'"
        )?,
        1001
    );
    assert_eq!(
        one(
            &path,
            "SELECT count(*) FROM events WHERE kind='runner.diagnostic'"
        )?,
        1001
    );
    assert_eq!(one(&path, "SELECT count(*) FROM events")?, 2002);
    Ok(())
}

/// A failed dispatch and a retry of the same task, both committed by the attempt writer.
async fn dispatch(store: &Store, id: &str) -> R<i64> {
    use hoh_core::{lifecycle::AttemptState, persistence::AttemptMove};
    store
        .create_attempt(NewAttempt {
            attempt_id: id.into(),
            task_id: "t".into(),
            session_id: None,
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 1,
            agent: None,
        })
        .await?;
    let reader = store.reader()?;
    let seq = reader.max_seq()?;
    let event = reader.events_after(seq - 1, 1)?.pop().ok_or("creation")?;
    assert_eq!(event.event_id, child_id(id, "PREPARED"));
    assert_eq!(event.kind, "attempt.created");
    assert_eq!(event.payload["attempt_id"], id);
    assert_eq!(event.payload["task_id"], "t");
    assert_eq!(reader.attempt(id)?.ok_or("attempt")?.task_id, "t");
    store
        .move_attempt(AttemptMove {
            attempt_id: id.into(),
            from: AttemptState::Prepared,
            to: AttemptState::Failed,
            facts: Default::default(),
        })
        .await?;
    Ok(seq)
}

// Both verifier tasks have settled. An INVALID check makes the production reconcile close
// the round, increment the iteration budget and append iteration.completed in one transaction.
const ROUND: &str = "
INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('q','r','s','IMPLEMENTED','qa',1),('v','r','s','IMPLEMENTED','reviewer',2);
INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('qa1','q','SETTLED',1,1,1);
INSERT INTO candidates VALUES('c','r',printf('%040d',1),printf('%040d',2),printf('%064d',1),printf('%064d',2),printf('%064d',3),'c.json','INVALID','now');
INSERT INTO artifacts VALUES('art',printf('%064d',4),'invalid.json',1,'application/json');
INSERT INTO evidence VALUES('invalid','c','qa1','art','unit','check','INVALID','product','now');
INSERT INTO budgets(scope_kind,scope_id,kind,limit_value,used_value) VALUES('run','r','iterations',1,0);";

async fn write_fact(
    store: &Store,
    id: &str,
    run: Option<&str>,
    kind: hoh_core::kinds::ProducedEventKind,
    payload: Value,
) -> R {
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                event_id: id.into(),
                run_id: run.map(str::to_owned),
                kind,
                payload,
            }],
            ..Default::default()
        })
        .await?;
    Ok(())
}

/// Resolve each source event independently of the read model, using only this fixture's kinds
/// and the committed close at H. In particular a hidden tail is P even for attempt.created.
fn at_h(store: &Store, h: i64, hidden: bool) -> R<Value> {
    use hoh_core::{kinds::Layer, persistence::TimelineFilter};
    let reader = store.reader()?;
    let mut events = reader.events_after(0, 100)?;
    assert!(events.len() < 100);
    events.retain(|e| e.seq <= h);
    assert_eq!(events.last().map(|e| e.seq), Some(h));
    let close = events
        .iter()
        .find(|e| e.kind == "iteration.completed")
        .map(|e| e.seq);
    let mut project = Vec::new();
    let mut iteration = Vec::new();
    let mut source = Vec::new();
    let mut keys = Vec::new();
    for e in &events {
        let tail = e.run_id.as_deref() == Some("r") && close.is_some_and(|end| e.seq > end);
        let key = match e.run_id.as_deref() {
            None => None,
            Some("r") if tail && hidden => None,
            Some("r") if tail => Some(child_id("r", "iteration/2")),
            Some(run) => Some(child_id(run, "iteration/1")),
        };
        let layers = match e.kind.as_str() {
            "attempt.created"
            | "attempt.moved"
            | "evidence.recorded"
            | "verification.round_opened"
            | "verification.round_closed"
            | "cancel.workspace"
            | "supervisor.superseded"
            | "progress.observed"
            | "reconcile.run" => "I",
            "iteration.completed" | "milestone_ready" | "release_request" | "budget.risk" => "PI",
            "run.started"
            | "run.blocker_claimed"
            | "run.blocked"
            | "run.cancel_requested"
            | "run.cancelled"
            | "run.pause_requested"
            | "run.paused"
            | "run.incomplete"
            | "run.result"
            | "run.resumed" => "P",
            other => panic!("unclassified fixture event {other} at {}", e.seq),
        };
        if key.is_none() || layers.contains('P') {
            project.push(e.seq);
        }
        if key.is_some() && layers.contains('I') {
            iteration.push(e.seq);
        }
        keys.push((e.seq, e.run_id.clone(), key));
        source.push(json!([
            e.seq,
            e.event_id,
            e.run_id,
            e.kind,
            e.payload,
            e.created_at
        ]));
    }
    let mut views = Vec::new();
    for run in ["r", "other"] {
        let ids = reader.ui_identities(run, h)?;
        assert_eq!(
            ids.iter()
                .map(|i| (i.seq, i.run_id.clone(), i.iteration_key.clone()))
                .collect::<Vec<_>>(),
            keys.iter()
                .filter(|k| k.1.as_deref() == Some(run))
                .cloned()
                .collect::<Vec<_>>(),
            "{run} H={h}"
        );
        views.push(json!(ids));
    }
    for (level, want) in [
        (None, events.iter().map(|e| e.seq).collect()),
        (Some(Layer::Project), project),
        (Some(Layer::Iteration), iteration),
        (Some(Layer::Agent), vec![]),
    ] {
        let page = reader
            .timeline_page(
                "project_timeline",
                &TimelineFilter {
                    level,
                    watermark: Some(h),
                    limit: 100,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(page.watermark, h);
        assert!(page.next_cursor.is_none());
        assert_eq!(
            page.items.iter().map(|b| b.seq).collect::<Vec<_>>(),
            want,
            "{level:?} H={h}"
        );
        for b in &page.items {
            let pos = events
                .iter()
                .position(|e| e.seq == b.seq)
                .ok_or("unexpected seq")?;
            let e = &events[pos];
            assert_eq!(
                (&b.kind, &b.run_id, &b.iteration_id),
                (&e.kind, &e.run_id, &keys[pos].2),
                "{} H={h}",
                e.event_id
            );
            assert_eq!(
                b.attempt_id.as_deref(),
                e.payload["attempt_id"].as_str(),
                "{}",
                e.event_id
            );
        }
        views.push(json!(page));
    }
    Ok(json!([source, views]))
}

fn record_h(store: &Store, history: &mut Vec<(i64, bool, Value)>, hidden: bool) -> R<i64> {
    let h = store.reader()?.max_seq()?;
    history.push((h, hidden, at_h(store, h, hidden)?));
    Ok(h)
}

fn old_pages(store: &Store, h: i64) -> R<Vec<hoh_core::persistence::TimelinePage>> {
    use hoh_core::persistence::TimelineFilter;
    let mut filter = TimelineFilter {
        run_id: Some("r".into()),
        watermark: Some(h),
        limit: 2,
        ..Default::default()
    };
    let mut pages = vec![];
    let reader = store.reader()?;
    for _ in 0..=h {
        let page = reader
            .timeline_page("run_timeline", &filter)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(page.watermark, h);
        filter.cursor = page.next_cursor.clone();
        pages.push(page);
        if filter.cursor.is_none() {
            assert!(pages.len() > 1);
            let blocks: Vec<_> = pages.iter().flat_map(|p| &p.items).collect();
            assert_eq!(
                blocks.iter().map(|b| b.seq).collect::<Vec<_>>(),
                reader
                    .events_after(0, 100)?
                    .iter()
                    .filter(|e| e.seq <= h && e.run_id.as_deref() == Some("r"))
                    .map(|e| e.seq)
                    .collect::<Vec<_>>()
            );
            assert!(blocks.iter().any(|b| {
                b.kind == "evidence.recorded"
                    && b.refs
                        .iter()
                        .any(|r| r.ref_type == "evidence" && r.id == "invalid")
            }));
            return Ok(pages);
        }
    }
    Err("cursor did not terminate".into())
}

fn one_close(path: &Path) -> R {
    assert_eq!(
        rows(
            path,
            "SELECT (SELECT count(*) FROM iterations WHERE run_id='r'), (SELECT count(*) FROM events WHERE run_id='r' AND kind='iteration.completed'), used_value FROM budgets WHERE scope_kind='run' AND scope_id='r' AND kind='iterations'"
        )?,
        vec![vec![json!(1), json!(1), json!(1.0)]]
    );
    Ok(())
}

async fn online(store: &Store, path: &Path, state: hoh_core::protocol::RunState) -> R {
    use hoh_core::{
        kinds::ProducedEventKind as Kind,
        persistence::{RunTarget, SubmitCommand},
        protocol::RunState,
    };
    let mut history = Vec::new();
    seed(path, ROUND)?;
    seed(path,"INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','IMPLEMENTED','developer',3);
               INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('other','p','RUNNING','AUTO','now');")?;
    if state == RunState::Completed {
        seed(path, "UPDATE runs SET state='VERIFYING' WHERE run_id='r'")?;
    }
    let first = dispatch(store, "first").await?;
    write_fact(store, "other", Some("other"), Kind::RunStarted, json!({})).await?;
    write_fact(
        store,
        "round/opened",
        Some("r"),
        Kind::VerificationRoundOpened,
        json!({"round_id":"round","candidate_id":"c","tasks":{"qa":"q","reviewer":"v"}}),
    )
    .await?;
    write_fact(store,"invalid/evidence",Some("r"),Kind::EvidenceRecorded,
        json!({"candidate_id":"c","evidence_id":"invalid","attempt_id":"qa1","artifact_id":"art","outcome":"INVALID","deferred_rows":true})).await?;
    let before = record_h(store, &mut history, false)?;
    let opened = store.reader()?.ui_identities("r", before)?;
    assert_eq!(opened[0].seq, first);
    assert_eq!(opened[0].attempt_id.as_deref(), Some("first"));
    assert_eq!(opened[0].iteration_key, Some(child_id("r", "iteration/1")));
    assert_eq!(one(path, "SELECT count(*) FROM iterations")?, 0);
    let result = store.reconcile_verification("r", BTreeSet::new()).await?;
    assert_eq!(result.closed, vec![("round".into(), "invalidated".into())]);
    let closed = record_h(store, &mut history, false)?;
    let facts = store.reader()?.events_after(before, 10)?;
    let end = facts
        .iter()
        .find(|e| e.kind == "iteration.completed")
        .ok_or("missing close")?;
    assert_eq!(
        end.payload,
        json!({"candidate_id":"c","iteration":1,"verdict":"invalidated"})
    );
    assert_eq!(
        store
            .reader()?
            .ui_identities("r", closed)?
            .iter()
            .find(|row| row.seq == end.seq)
            .ok_or("close identity")?
            .iteration_key,
        opened[0].iteration_key
    );
    seed(
        path,
        "UPDATE tasks SET iteration_id=(SELECT iteration_id FROM iterations WHERE run_id='r') WHERE task_id='t'",
    )?;
    let tail = dispatch(store, "retry").await?;
    write_fact(
        store,
        "project",
        None,
        Kind::MilestoneReady,
        json!({"run_id":"r"}),
    )
    .await?;
    write_fact(store, "release", Some("r"), Kind::ReleaseRequest, json!({})).await?;
    let active = record_h(store, &mut history, false)?;
    let retry = |h| -> R<_> {
        store
            .reader()?
            .ui_identities("r", h)?
            .into_iter()
            .find(|i| i.seq == tail)
            .ok_or_else(|| "missing retry".into())
    };
    let tail_events = store.reader()?.events_after(closed, 10)?;
    assert!(tail_events.iter().any(|e| e.event_id == "project"
        && e.run_id.is_none()
        && e.kind == "milestone_ready"
        && e.payload["run_id"] == "r"));
    assert!(tail_events.iter().any(|e| e.event_id == "release"
        && e.run_id.as_deref() == Some("r")
        && e.kind == "release_request"));
    let original = retry(active)?;
    assert_eq!(original.attempt_id.as_deref(), Some("retry"));
    assert_eq!(original.iteration_key, Some(child_id("r", "iteration/2")));
    assert!(one(path,"SELECT iteration_key FROM ui_event_index WHERE seq=(SELECT seq FROM events WHERE event_id='project')")?.is_null());
    if matches!(state, RunState::Paused | RunState::Cancelled) {
        let (kind, event, to) = if state == RunState::Paused {
            ("PauseRun", "run.pause_requested", RunState::PauseRequested)
        } else {
            (
                "CancelRun",
                "run.cancel_requested",
                RunState::CancelRequested,
            )
        };
        store
            .submit_command(SubmitCommand {
                command_id: "control".into(),
                idempotency_key: "control".into(),
                kind: kind.into(),
                run_id: "r".into(),
                expected_revision: 0,
                payload: json!({"reason":"test"}),
                payload_sha256: sha(7),
                target: RunTarget::To(to),
                event: NewEvent {
                    intent: Intent::Progress,
                    project_id: "p".into(),
                    run_id: Some("r".into()),
                    event_id: "control".into(),
                    kind: hoh_core::kinds::ProducedEventKind::parse(event)
                        .unwrap_or_else(|| panic!("unknown event kind {event}")),
                    payload: json!({"command_id":"control","reason":"test"}),
                },
                outbox: None,
            })
            .await?;
        let requested = record_h(store, &mut history, false)?;
        assert_eq!(retry(requested)?, original);
        if state == RunState::Paused {
            store.pause_step("r", SystemTime::now()).await?;
        } else {
            store
                .finish_cancel("r", json!({}), BTreeSet::new(), SystemTime::now())
                .await?;
        }
    } else if state == RunState::Blocked {
        seed(path, "UPDATE budgets SET limit_value=10 WHERE scope_id='r' AND kind='iterations';
                    UPDATE tasks SET state='BLOCKED',blocked_reason='BLOCKED_CAPABILITY' WHERE task_id='t'")?;
        let paced = store
            .pace_run("r", hoh_core::decision::Context::default())
            .await?;
        assert!(!paced.blocked.is_empty());
    } else if state == RunState::Incomplete {
        let paced = store
            .pace_run("r", hoh_core::decision::Context::default())
            .await?;
        assert_eq!(paced.incomplete, Some("max_iterations"));
    } else {
        move_run(store, path, "r", &[state]).await?;
    }

    let hidden = !matches!(state, RunState::Paused | RunState::Blocked);
    let h1 = record_h(store, &mut history, hidden)?;
    let snapshot = store.reader()?.ui_identities("r", h1)?;
    let facts = store.reader()?.events_after(active, 100)?;
    let lifecycle: Vec<_> = facts
        .iter()
        .filter(|e| e.run_id.as_deref() == Some("r") && e.kind.starts_with("run."))
        .collect();
    let want: &[&str] = match state {
        RunState::Cancelled => &["run.cancel_requested", "run.cancelled", "run.result"],
        RunState::Paused => &["run.pause_requested", "run.paused", "run.result"],
        RunState::Incomplete => &["run.incomplete", "run.result"],
        RunState::Blocked => &["run.blocker_claimed", "run.blocked", "run.result"],
        _ => &["run.result"],
    };
    assert_eq!(
        lifecycle
            .iter()
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>(),
        want,
        "{state:?}"
    );
    assert!(lifecycle.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert_eq!(
        lifecycle.last().ok_or("result")?.payload["state"],
        state.as_str()
    );
    assert_eq!(
        retry(h1)?.iteration_key,
        if hidden {
            None
        } else {
            original.iteration_key.clone()
        }
    );
    if state == RunState::Incomplete {
        assert_eq!(lifecycle[0].payload["stop"], "max_iterations");
        let pages = old_pages(store, h1)?;
        one_close(path)?;
        seed(
            path,
            "UPDATE budgets SET limit_value=2 WHERE scope_id='r' AND kind='iterations'",
        )?;
        let rev = one(path, "SELECT revision FROM runs WHERE run_id='r'")?
            .as_i64()
            .ok_or("rev")?;
        store
            .submit_command(SubmitCommand {
                command_id: "resume".into(),
                idempotency_key: "resume".into(),
                kind: "ResumeRun".into(),
                run_id: "r".into(),
                expected_revision: rev,
                payload: json!({"reason":"continue"}),
                payload_sha256: sha(8),
                target: RunTarget::Resume,
                event: NewEvent {
                    intent: Intent::Progress,
                    project_id: "p".into(),
                    run_id: Some("r".into()),
                    event_id: "resume".into(),
                    kind: hoh_core::kinds::ProducedEventKind::RunResumed,
                    payload: json!({"command_id":"resume","reason":"continue"}),
                },
                outbox: None,
            })
            .await?;

        let h2 = record_h(store, &mut history, false)?;
        assert!(h2 > h1);
        assert_eq!(retry(h2)?, original);
        assert_eq!(old_pages(store, h1)?, pages);
    }
    assert_eq!(store.reader()?.ui_identities("r", h1)?, snapshot);
    one_close(path)?;
    assert_eq!(one(path, "SELECT count(*) FROM iterations")?, 1);
    std::fs::write(
        "events.json",
        serde_json::to_vec(&store.reader()?.events("r")?)?,
    )?;
    std::fs::write("online.json", serde_json::to_vec(&history)?)?;
    Ok(())
}

/// The process about to die is this test's own child, with the writer still open. Keep
/// its receipts outside the database so reopening cannot supply its own expected results.
async fn crash_writer() -> R {
    use rustix::process::{Signal, getpid, kill_process};
    let pid = getpid();
    assert!(pid.as_raw_nonzero().get() > 1);
    let identity = || -> R<_> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", std::process::id()))?;
        let start = stat
            .rsplit_once(')')
            .ok_or("stat comm")?
            .1
            .split_whitespace()
            .nth(19)
            .ok_or("start time")?
            .parse::<u64>()?;
        Ok((std::process::id(), start))
    };
    let registered = identity()?;
    std::fs::write("writer.pid", serde_json::to_vec(&registered)?)?;
    let path = std::env::current_dir()?.join(".hoh/state.db");
    let mut options = Options::new(hoh_core::spawn::Direct::shared());
    options.wal_probe = Some(ProbeCommand {
        program: std::env::current_exe()?,
        args: [
            "wal_probe_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(OsString::from)
        .to_vec(),
        env: vec![],
        answer_timeout: Duration::from_secs(10),
    });
    let store = Store::open(&path, options)?;
    online(
        &store,
        &path,
        serde_json::from_slice(&std::fs::read("state.json")?)?,
    )
    .await?;
    assert_eq!(identity()?, registered);
    kill_process(pid, Signal::KILL)?;
    Err("writer survived SIGKILL".into())
}

#[tokio::test]
async fn test_013_05_writer_cas_and_control_snapshots_use_run_close_intervals() -> R {
    use hoh_core::protocol::RunState;
    use std::os::unix::process::ExitStatusExt as _;
    const CHILD: &str = "HOH_TEST_013_05_WRITER";
    if let Some(dir) = std::env::var_os(CHILD) {
        if std::env::current_dir()? != Path::new(&dir) {
            return Err("wrong writer working directory".into());
        }
        return crash_writer().await;
    }
    for state in [
        RunState::Completed,
        RunState::Failed,
        RunState::Cancelled,
        RunState::Paused,
        RunState::Blocked,
        RunState::Incomplete,
    ] {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("state.json"), serde_json::to_vec(&state)?)?;
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                std::thread::current().name().ok_or("test name")?,
                "--nocapture",
            ])
            .current_dir(dir.path())
            .env(CHILD, dir.path().canonicalize()?)
            // Its harness lines are not this binary's results; what it has to say goes to stderr.
            .stdout(std::process::Stdio::null())
            .status()?;
        assert_eq!(
            status.signal(),
            Some(9),
            "{state:?} writer did not reach crash point"
        );
        let history: Vec<(i64, bool, Value)> =
            serde_json::from_slice(&std::fs::read(dir.path().join("online.json"))?)?;
        let high = history.last().ok_or("no online snapshot")?.0;
        let original: Vec<(String, Value)> =
            serde_json::from_slice(&std::fs::read(dir.path().join("events.json"))?)?;
        let (store, path) = open(&dir)?;
        let restart = store.ui_backfill().await?;
        assert!(restart.index_ready);
        assert_eq!(store.reader()?.max_seq()?, high);
        assert_eq!(store.reader()?.events("r")?, original);
        for (h, hidden, view) in &history {
            assert_eq!(&at_h(&store, *h, *hidden)?, view, "restart {state:?} H={h}");
        }
        let end = store.writer_ended();
        drop(store);
        assert!(end.await);
        // A hole forces a new generation on the same source, even in a release build.
        seed(
            &path,
            "DELETE FROM ui_event_index WHERE seq=(SELECT min(seq) FROM ui_event_index)",
        )?;
        let (store, _) = open(&dir)?;
        let rebuilt = store.ui_backfill().await?;
        assert!(rebuilt.index_ready && rebuilt.generation > restart.generation);
        assert_eq!(store.reader()?.max_seq()?, high);
        assert_eq!(store.reader()?.events("r")?, original);
        for (h, hidden, view) in &history {
            assert_eq!(&at_h(&store, *h, *hidden)?, view, "rebuild {state:?} H={h}");
        }
        one_close(&path)?;
    }
    Ok(())
}

#[tokio::test]
async fn test_013_05_damaged_legacy_boundaries_keep_source_and_refuse_ready() -> R {
    for kind in ["run.started", "task.started", "run.incomplete"] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        std::fs::create_dir_all(path.parent().ok_or("parent")?)?;
        seed(
            &path,
            include_str!("../../../../contracts/sql/001_initial.sql"),
        )?;
        seed(&path, WORLD)?;
        if kind != "run.incomplete" {
            seed(&path, "INSERT INTO iterations VALUES('lost','r',1)")?;
        }
        seed(
            &path,
            &format!(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','bad','r','{kind}','{{}}','now')"
            ),
        )?;
        let (store, _) = open(&dir)?;
        let before = store.reader()?.events("r")?;
        let status = store.ui_backfill().await?;
        assert!(!status.index_ready);
        if kind == "run.started" {
            let events = store.reader()?.events_after(0, 10)?;
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].event_id, "bad");
            let diagnostic = &events[1];
            assert_eq!(diagnostic.kind, "runner.diagnostic");
            assert_eq!(diagnostic.project_id, "p");
            assert_eq!(diagnostic.run_id, None);
            assert_eq!(
                diagnostic.event_id,
                child_id(
                    "r",
                    &format!("ui-index/{}/missing-close/1", status.generation)
                )
            );
            assert_eq!(
                diagnostic.payload,
                json!({"reason":"ui_missing_close","run_id":"r","iteration":1,"generation":status.generation})
            );
        }
        assert!(matches!(
            store.reader()?.ui_identities("r", 1),
            Err(PersistError::Busy(_))
        ));
        assert_eq!(store.reader()?.events("r")?, before);
        assert_ne!(
            one(
                &path,
                "SELECT count(*) FROM events WHERE kind='runner.diagnostic'"
            )?,
            0
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_011_05_input_acceptance_replay_and_shared_body_after_001_002_003() -> R {
    use hoh_core::persistence::{CommandOutcome, Input, RunTarget, SubmitCommand};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    std::fs::create_dir_all(path.parent().ok_or("parent")?)?;
    seed(
        &path,
        include_str!("../../../../contracts/sql/001_initial.sql"),
    )?;
    seed(&path, WORLD)?;
    let (store, _) = open(&dir)?;
    assert_eq!(one(&path, "PRAGMA user_version")?, 8);
    let original = "accepted\r\noriginal\rtext\n".repeat(2000);
    let normalized = original.replace("\r\n", "\n").replace('\r', "\n");
    let command = |id: &str, revision: i64| SubmitCommand {
        command_id: id.into(),
        idempotency_key: id.into(),
        kind: "SendInput".into(),
        run_id: "r".into(),
        expected_revision: revision,
        payload: json!({"text":original,"input_kind":"STEER","target_role":"developer"}),
        payload_sha256: Sha256::digest(id.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        target: RunTarget::Input(Input::Send {
            text: original.clone(),
            target_role: Some("developer".into()),
            input_kind: "STEER".into(),
        }),
        event: NewEvent {
            intent: Intent::Progress,
            project_id: "p".into(),
            run_id: Some("r".into()),
            event_id: id.into(),
            kind: hoh_core::kinds::ProducedEventKind::InputAccepted,
            payload: json!({"command_id":id}),
        },
        outbox: None,
    };
    let first = command("accepted-1", 0);
    let accepted = store.submit_command(first.clone()).await?;
    assert!(matches!(accepted, CommandOutcome::Accepted { .. }));
    let revision = one(&path, "SELECT revision FROM runs WHERE run_id='r'")?
        .as_i64()
        .ok_or("revision")?;
    store
        .submit_command(command("accepted-2", revision))
        .await?;
    assert_eq!(one(&path, "SELECT count(*) FROM public_input_blocks")?, 2);
    assert_eq!(one(&path, "SELECT count(*) FROM public_segments")?, 2);
    assert_eq!(
        one(
            &path,
            "SELECT count(DISTINCT artifact_id) FROM public_segments"
        )?,
        1
    );
    let events = store.reader()?.events("r")?;
    let end = store.writer_ended();
    drop(store);
    assert!(end.await);
    let (store, _) = open(&dir)?;
    assert!(matches!(
        store.submit_command(first).await?,
        CommandOutcome::Replayed { .. }
    ));
    assert_eq!(store.reader()?.events("r")?, events);
    for row in rows(&path, "SELECT path,sha256 FROM artifacts")? {
        let body = std::fs::read(dir.path().join(row[0].as_str().ok_or("path")?))?;
        assert_eq!(body, normalized.as_bytes());
        assert_eq!(
            Sha256::digest(&body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            row[1].as_str().ok_or("sha")?
        );
    }
    assert!(rows(&path, "PRAGMA foreign_key_check")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn test_013_05_online_and_forced_rebuild_identities_match_field_by_field() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    seed(&path, WORLD)?;
    seed(
        &path,
        "INSERT INTO sessions VALUES('sess','claude','developer',NULL,NULL,'2.1.318','{}')",
    )?;
    let ev = |id: &str| NewEvent {
        intent: Intent::Progress,
        project_id: "p".into(),
        run_id: Some("r".into()),
        event_id: id.into(),
        kind: hoh_core::kinds::ProducedEventKind::TaskAccepted,
        payload: json!({"attempt_id":"a"}),
    };
    store
        .commit(Commit {
            events: vec![ev("x1")],
            ..Default::default()
        })
        .await?;
    // Simulate late session binding on attempts (as move_attempt's COALESCE does).
    seed(
        &path,
        "UPDATE attempts SET session_id='sess' WHERE attempt_id='a'",
    )?;
    store
        .commit(Commit {
            events: vec![ev("x2")],
            ..Default::default()
        })
        .await?;
    let h = store
        .record_public("a", 1, message("pub-with-sess", 0, 0))
        .await?
        .ok_or("public seq")?;
    let online = store.reader()?.ui_identities("r", h)?;
    assert_eq!(online.len(), 3);
    assert_eq!(
        online[2].session_id.as_deref(),
        Some("sess"),
        "public events carry immutable session_id in payload"
    );
    let end = store.writer_ended();
    drop(store);
    assert!(end.await);
    // Force a new generation rebuild by deleting one index row.
    seed(
        &path,
        "DELETE FROM ui_event_index WHERE seq=(SELECT min(seq) FROM ui_event_index)",
    )?;
    let (store, _) = open(&dir)?;
    let mut ready = false;
    let mut generation = 0;
    for _ in 0..10 {
        let s = store.ui_backfill().await?;
        generation = s.generation;
        if s.index_ready {
            ready = true;
            break;
        }
    }
    assert!(ready);
    assert!(
        generation > 1,
        "forced rebuild must advance generation, got {generation}"
    );
    let rebuilt = store.reader()?.ui_identities("r", h)?;
    assert_eq!(
        online, rebuilt,
        "online and forced-rebuild identity sets must match field by field"
    );
    Ok(())
}
