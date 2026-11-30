//! DC-M4T02S3a / M4T02S3-200: behavioural one-H proof, product + synthetic SQL fixture.
use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{
    DebugUiProjectionReadPoint, debug_install_ui_projection_read_barrier_at,
};
use std::sync::{Arc, Mutex, mpsc};

// Dropping this on either success or error unblocks the reader before joining it.
struct ReleaseRead(Option<mpsc::Sender<()>>);
impl Drop for ReleaseRead {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_m4t02s3_200_every_named_read_keeps_the_fixture_answer_at_h() -> R {
    // Do not stop at the first seam: mutation output identifies every seam that detects it.
    let mut failures = Vec::new();
    for point in DebugUiProjectionReadPoint::ALL {
        match at_point(point).await {
            Ok(()) => eprintln!("one-H {point:?}: PASS"),
            Err(error) => {
                eprintln!("one-H {point:?}: FAIL {error}");
                failures.push(format!("{point:?}: {error}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

async fn at_point(point: DebugUiProjectionReadPoint) -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix2-one-h-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let outcome = async {
        let run = start_run_cmd(&host, "s3fix2-current", "one-H fixture").await?;
        let previous = start_run_cmd(&host, "s3fix2-previous", "future project baseline").await?;
        let h = *host.store().watermark().borrow();
        let ready = host.store().ui_backfill().await?;
        assert!(ready.index_ready);
        assert_eq!(ready.indexed_through, h);
        // Independent oracle: the fixture has no spec, baseline, task or activity and uses
        // the built-in team revision 0. Never obtain this expectation from getRun/read_in_tx.
        let expected = json!({
            "spec": null,
            "baseline": {"commit": null, "source": null},
            "run_baseline": null,
            "task": null,
            "last_activity": null,
            "input_states": [{"run_id": run, "watermark": h, "limit": 100, "cursor": null}],
            "team_revision": 0,
            "index_status": {"state": "ready", "generation": ready.generation, "indexed_through": h}
        });
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let barrier = debug_install_ui_projection_read_barrier_at(run.clone(), point, move || {
            if let Some(sender) = entered_tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                let _ = sender.send(());
                let released = release_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv_timeout(Duration::from_secs(20));
                assert!(released.is_ok(), "reader release: {released:?}");
            }
        });
        let path = format!("/v1/runs/{run}");
        let reader = get(&host, &path);
        let writer = async {
            let release = ReleaseRead(Some(release_tx));
            tokio::time::timeout(Duration::from_secs(20), entered_rx).await??;
            // A second connection changes mutable facts and commits events after H. The host's
            // writer then updates the normal derived index in its real commit path. No source
            // event is edited, and no UI answer is fabricated by a mock reader.
            seed_sql(&dir.path().join(".hoh/state.db"), &format!(
                "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s3fix2-spec','{project}','{sha}',1);
                 UPDATE runs SET spec_id='s3fix2-spec',state='RUNNING' WHERE run_id='{run}';
                 UPDATE runs SET state='COMPLETED' WHERE run_id='{previous}';
                 INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
                   VALUES('s3fix2-candidate','{previous}','{commit}','{commit}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-11-29T00:00:00Z');
                 INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
                   VALUES('s3fix2-task','{run}','s3fix2-spec','RUNNING','developer',1,1);
                 INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
                   SELECT project_id,revision+1,config_json,state,created_at,applied_at FROM team_revisions
                   WHERE project_id='{project}' AND revision=0;",
                project=host.project_id, sha="a".repeat(64), commit="b".repeat(40)
            ))?;
            let events = [
                (previous.clone(), "s3fix2-accepted".to_owned(), ProducedEventKind::CandidateAccepted,
                    json!({"candidate_id": "s3fix2-candidate", "git_commit": "b".repeat(40)})),
                (run.clone(), child_id(&run, "baseline"), ProducedEventKind::RunBaseline,
                    json!({"run_id": run, "head": "c".repeat(40), "dirty": [], "untracked": []})),
                (run.clone(), "s3fix2-plan".to_owned(), ProducedEventKind::PlanImported,
                    json!({"run_id": run, "tasks": [{"task_id": "s3fix2-task", "title": "one-H", "state": "RUNNING", "role": "developer", "writer": true}]})),
                (run.clone(), "s3fix2-activity".to_owned(), ProducedEventKind::PublicActivity,
                    json!({"run_id": run, "role": "developer", "role_epoch": 1, "activity": "working", "current": true})),
                (run.clone(), "s3fix2-team".to_owned(), ProducedEventKind::TeamConfigured,
                    json!({"team_revision": 1})),
            ].into_iter().map(|(run_id,event_id,kind,payload)| NewEvent {
                project_id: host.project_id.clone(), run_id: Some(run_id), event_id, kind, payload, intent: Intent::Progress,
            }).collect();
            host.store().commit(Commit { events, ..Commit::default() }).await?;
            drop(release);
            R::Ok(())
        };
        let (reply, wrote) = tokio::join!(reader, writer);
        drop(barrier);
        wrote?;
        let reply = reply?;
        if reply.status != 200 { return Err(format!("HTTP {}: {:?}", reply.status, reply.body).into()); }
        let body = reply.json()?;
        // Verify the writer actually changed EVERY key's answer in a subsequent snapshot.
        let after = get(&host, &path).await?;
        assert_eq!(after.status, 200);
        let after = after.json()?;
        assert!(after["watermark"].as_i64().ok_or("new snapshot watermark")? > h);
        for (key, value) in expected.as_object().ok_or("fixture UI object")? {
            assert_ne!(&after["projection"]["ui"][key], value, "fixture must change {key} at {point:?}: {after}");
        }
        if body["watermark"] != h || body["projection"]["ui"] != expected {
            return Err(format!("expected H={h} ui={expected}; observed H={} ui={}", body["watermark"], body["projection"]["ui"]).into());
        }
        Ok(())
    }.await;
    host.shutdown().await;
    outcome
}
