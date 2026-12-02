//! M4-T02 S3 tests: server-side assembly of `getRun.projection.ui` at one watermark H
//! (CR-028 §2/C3, CR-044 §3.1 CR044-104, REQ-010).

use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{Change, Entity, StateCas};

#[tokio::test]
async fn s3_get_run_assembles_projection_ui_at_one_watermark() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3-projection-ui-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;

    let outcome = async {
        // 1. Fresh run before spec, project baseline, run.baseline, task, or activity.
        let r_cur = start_run_cmd(&host, "s3-cur", "verify projection.ui at one H").await?;
        let reply = get(&host, &format!("/v1/runs/{r_cur}")).await?;
        assert_eq!(reply.status, 200);
        let body = reply.json()?;
        let h0 = body["watermark"].as_i64().ok_or("watermark")?;
        let ui = &body["projection"]["ui"];
        assert!(
            ui.is_object(),
            "getRun must include projection.ui object: {body}"
        );
        let obj = ui.as_object().ok_or("ui object")?;
        for key in [
            "spec",
            "baseline",
            "run_baseline",
            "task",
            "last_activity",
            "input_states",
            "team_revision",
            "index_status",
        ] {
            assert!(obj.contains_key(key), "projection.ui missing {key}: {ui}");
        }
        assert_eq!(obj.len(), 8, "unexpected extra keys in projection.ui: {ui}");
        assert!(ui["spec"].is_null(), "{ui}");
        assert_eq!(ui["baseline"], json!({"commit": null, "source": null}));
        assert!(ui["run_baseline"].is_null(), "{ui}");
        assert!(ui["task"].is_null(), "{ui}");
        assert!(ui["last_activity"].is_null(), "{ui}");
        assert_eq!(
            ui["input_states"],
            json!([{"run_id": r_cur, "watermark": h0, "limit": 100, "cursor": null}])
        );
        assert_eq!(ui["team_revision"], body["projection"]["team_revision"]);
        assert_eq!(ui["index_status"]["state"], "ready", "{ui}");
        assert!(ui["index_status"]["generation"].as_i64().unwrap_or(0) >= 1);
        assert!(ui["index_status"]["indexed_through"].as_i64().unwrap_or(-1) >= h0);

        // 2. Populate:
        //    - COMPLETED prior run r_prev with ACCEPTED candidate B (40-hex commit)
        //    - spec bound to r_cur
        //    - r_cur run.baseline with distinct head B0 != B and baseline_complete = true
        //    - RUNNING task + unique RUNNING attempt with started_at on r_cur
        //    - public.activity (current=true, epoch=2) followed by stale public.activity (current=false, epoch=1)
        //    - committed input on r_cur
        let r_prev = start_run_cmd(&host, "s3-prev", "completed baseline run").await?;
        let db = dir.path().join(".hoh/state.db");
        let b_commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let b0_commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let spec_sha = "1111111111111111111111111111111111111111111111111111111111111111";
        let tree_sha = "2222222222222222222222222222222222222222";
        let env_sha = "3333333333333333333333333333333333333333333333333333333333333333";
        let plan_sha = "4444444444444444444444444444444444444444444444444444444444444444";
        seed_sql(
            &db,
            &format!(
                "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES('spec-s3', '{proj}', '{spec_sha}', 2);
                 UPDATE runs SET state='COMPLETED' WHERE run_id='{r_prev}';
                 UPDATE runs SET spec_id='spec-s3', state='RUNNING' WHERE run_id='{r_cur}';
                 INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at)
                   VALUES('cand-b', '{r_prev}', '{b_commit}', '{tree_sha}', '{spec_sha}', '{env_sha}', '{plan_sha}', '/repo', 'ACCEPTED', '2026-11-29T00:00:00Z');
                 INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq)
                   VALUES('task-s3', '{r_cur}', 'spec-s3', 'RUNNING', 'developer', 1, 1);
                 INSERT INTO sessions(session_id, agent, role, native_id, native_path, agent_version, capabilities_json)
                   VALUES('sess-s3', 'claude', 'developer', 'nat-1', NULL, '1.0', '{{}}');
                 INSERT INTO attempts(attempt_id, task_id, session_id, state, role_epoch, host_epoch, config_revision, started_at)
                   VALUES('att-s3', 'task-s3', 'sess-s3', 'RUNNING', 2, 1, 1, '2026-11-29T01:00:00Z');",
                proj = host.project_id
            ),
        )?;

        s3_seed_candidate_tasks(&db,&r_prev,"cand-b","spec-s3")?;
        let prev_revision=get(&host,&format!("/v1/runs/{r_prev}")).await?.json()?["revision"].as_i64().ok_or("previous revision")?;
        host.store()
            .commit(Commit {
                cas:vec![StateCas{id:r_prev.clone(),expected_revision:prev_revision,change:Change::Touch(Entity::Run)}],
                events: s3_candidate_events(&host,&r_prev,"cand-b").into_iter().chain([
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_prev.clone()),
                        event_id: child_id("cand-b", "accepted"),
                        kind: ProducedEventKind::CandidateAccepted,
                        payload: json!({"candidate_id": "cand-b", "git_commit": b_commit}),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: child_id(&r_cur, "baseline"),
                        kind: ProducedEventKind::RunBaseline,
                        payload: json!({
                            "run_id": r_cur,
                            "head": b0_commit,
                            "dirty": [],
                            "untracked": [],
                            "build_commands": ["cargo build"],
                            "test_commands": ["unknown"]
                        }),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: "task-s3/created".into(),
                        kind: ProducedEventKind::PlanImported,
                        payload: json!({
                            "run_id": r_cur,
                            "tasks": [{
                                "task_id": "task-s3",
                                "title": "implement",
                                "state": "RUNNING",
                                "role": "developer",
                                "writer": true
                            }]
                        }),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: "att-s3/running".into(),
                        kind: ProducedEventKind::AttemptMoved,
                        payload: json!({
                            "attempt_id": "att-s3",
                            "task_id": "task-s3",
                            "from": "STARTING",
                            "to": "RUNNING",
                            "role": "developer",
                            "role_epoch": 2
                        }),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: "att-s3/activity/1".into(),
                        kind: ProducedEventKind::PublicActivity,
                        payload: json!({
                            "block_id": "att-s3/public/act/1",
                            "attempt_id": "att-s3",
                            "run_id": r_cur,
                            "task_id": "task-s3",
                            "role": "developer",
                            "role_epoch": 2,
                            "session_id": "sess-s3",
                            "activity": "compacting",
                            "current": true
                        }),
                        intent: Intent::Record,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: "att-old/activity/2".into(),
                        kind: ProducedEventKind::PublicActivity,
                        payload: json!({
                            "block_id": "att-old/public/act/2",
                            "attempt_id": "att-s3",
                            "run_id": r_cur,
                            "task_id": "task-s3",
                            "role": "developer",
                            "role_epoch": 1,
                            "session_id": "sess-s3",
                            "activity": "stale_epoch",
                            "current": false
                        }),
                        intent: Intent::Record,
                    },
                ]).collect(),
                ..Commit::default()
            })
            .await?;

        host.store()
            .enqueue_input(NewInput {
                input_id: "in-s3-1".into(),
                run_id: r_cur.clone(),
                kind: "REPLY".into(),
                target_role: Some("commander".into()),
                payload: json!({"text": "hello s3"}),
            })
            .await?;
        host.store()
            .commit(Commit {
                events: vec![
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: child_id("in-s3-1", "delivered"),
                        kind: ProducedEventKind::InputDelivered,
                        payload: json!({
                            "input_id": "in-s3-1",
                            "to": "DELIVERED",
                            "role": "commander",
                            "role_epoch": 1,
                            "boundary": "turn"
                        }),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: child_id("in-s3-1", "applied"),
                        kind: ProducedEventKind::InputApplied,
                        payload: json!({
                            "input_id": "in-s3-1",
                            "to": "APPLIED",
                            "role": "commander",
                            "role_epoch": 1
                        }),
                        intent: Intent::Progress,
                    },
                ],
                ..Commit::default()
            })
            .await?;

        let reply = get(&host, &format!("/v1/runs/{r_cur}")).await?;
        assert_eq!(reply.status, 200);
        let body = reply.json()?;
        let h = body["watermark"].as_i64().ok_or("watermark")?;
        let ui = &body["projection"]["ui"];

        // spec
        assert_eq!(
            ui["spec"],
            json!({"id": "spec-s3", "revision": 2, "sha256": spec_sha})
        );
        // baseline (project COMPLETED ACCEPTED, never replaced by run_baseline)
        assert_eq!(ui["baseline"]["commit"], b_commit, "{ui}");
        assert!(
            ui["baseline"]["source"]
                .as_str()
                .is_some_and(|s| s.contains("cand-b")),
            "{ui}"
        );
        // run_baseline (discovery shape + baseline_complete)
        assert_eq!(ui["run_baseline"]["head"], b0_commit, "{ui}");
        assert_eq!(ui["run_baseline"]["baseline_complete"], true, "{ui}");
        // task (same H via ui_task_in)
        let expected_task = host.store().reader()?.ui_task(&r_cur, h)?;
        assert_eq!(ui["task"], serde_json::to_value(&expected_task)?, "{ui}");
        assert_eq!(ui["task"]["task_id"], "task-s3", "{ui}");
        // last_activity (current=true public.activity; skips current=false old epoch)
        assert_eq!(ui["last_activity"]["activity"], "compacting", "{ui}");
        assert_eq!(ui["last_activity"]["role"], "developer", "{ui}");
        assert_eq!(ui["last_activity"]["role_epoch"], 2, "{ui}");
        assert_eq!(ui["last_activity"]["attempt_id"], "att-s3", "{ui}");
        assert_eq!(ui["last_activity"]["session_id"], "sess-s3", "{ui}");
        assert!(
            ui["last_activity"]["observed_at"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{ui}"
        );
        // input_states page ref works against GET /v1/runs/{run_id}/inputs
        assert_eq!(
            ui["input_states"],
            json!([{"run_id": r_cur, "watermark": h, "limit": 100, "cursor": null}])
        );
        let inputs_reply = get(
            &host,
            &format!("/v1/runs/{r_cur}/inputs?watermark={h}&limit=100"),
        )
        .await?;
        assert_eq!(inputs_reply.status, 200);
        let page = inputs_reply.json()?;
        let items = page["items"].as_array().ok_or("items")?;
        assert_eq!(items.len(), 1, "{page}");
        assert_eq!(items[0]["input_id"], "in-s3-1");
        assert_eq!(items[0]["state"], "APPLIED");
        assert_eq!(items[0]["role"], "commander");
        assert_eq!(items[0]["role_epoch"], 1);
        assert_eq!(items[0]["boundary"], "turn");
        assert_eq!(ui["index_status"]["state"], "ready", "{ui}");

        R::Ok(())
    }
    .await;

    host.shutdown().await;
    outcome
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn s3_get_run_keeps_200_with_rebuilding_index_status_and_null_task() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3-rebuilding-")
        .tempdir()?;
    let index_gate = CommitBarrier::new();
    let mut cfg = config(dir.path());
    cfg.store.faults = std::sync::Arc::new(IndexBarrier(index_gate.clone()));
    let host = Host::start(cfg).await?;

    let outcome = async {
        let r1 = start_run_cmd(&host, "s3-rebuild", "observe rebuilding marker").await?;
        let db = dir.path().join(".hoh/state.db");
        let spec_sha = "5555555555555555555555555555555555555555555555555555555555555555";
        seed_sql(
            &db,
            &format!(
                "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES('spec-rb', '{proj}', '{spec_sha}', 1);
                 UPDATE runs SET spec_id='spec-rb', state='RUNNING' WHERE run_id='{r1}';
                 INSERT INTO tasks(task_id, run_id, spec_id, state, role, writer, created_seq)
                   VALUES('task-rb', '{r1}', 'spec-rb', 'RUNNING', 'developer', 1, 1);
                 INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision, started_at)
                   VALUES('att-rb', 'task-rb', 'RUNNING', 1, 1, 1, '2026-11-29T02:00:00Z');",
                proj = host.project_id
            ),
        )?;
        host.store()
            .commit(Commit {
                events: vec![
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r1.clone()),
                        event_id: "task-rb/created".into(),
                        kind: ProducedEventKind::PlanImported,
                        payload: json!({
                            "run_id": r1,
                            "tasks": [{
                                "task_id": "task-rb",
                                "title": "rebuild",
                                "state": "RUNNING",
                                "role": "developer",
                                "writer": true
                            }]
                        }),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r1.clone()),
                        event_id: "att-rb/running".into(),
                        kind: ProducedEventKind::AttemptMoved,
                        payload: json!({
                            "attempt_id": "att-rb",
                            "task_id": "task-rb",
                            "from": "STARTING",
                            "to": "RUNNING",
                            "role": "developer",
                            "role_epoch": 1
                        }),
                        intent: Intent::Progress,
                    },
                ],
                ..Commit::default()
            })
            .await?;

        let ready_reply = get(&host, &format!("/v1/runs/{r1}")).await?;
        assert_eq!(ready_reply.status, 200);
        let ready_body = ready_reply.json()?;
        assert_eq!(ready_body["projection"]["ui"]["task"]["task_id"], "task-rb");
        assert_eq!(
            ready_body["projection"]["ui"]["index_status"]["state"],
            "ready"
        );
        let serving_gen = ready_body["projection"]["ui"]["index_status"]["generation"]
            .as_i64()
            .ok_or("generation")?;

        // Pause backfill and deactivate the serving generation so no v5 generation covers H.
        index_gate.arm();
        let release = ReleaseIndex(index_gate.clone());
        let _ = host.store().debug_rebuild_ui_index(false).await?;
        seed_sql(
            &db,
            &format!("UPDATE ui_index_generations SET active=0 WHERE generation={serving_gen};"),
        )?;

        let rebuilding_reply = get(&host, &format!("/v1/runs/{r1}")).await?;
        assert_eq!(rebuilding_reply.status, 200);
        let rebuilding_body = rebuilding_reply.json()?;
        let h = rebuilding_body["watermark"].as_i64().ok_or("watermark")?;
        let ui = &rebuilding_body["projection"]["ui"];
        assert!(
            ui["task"].is_null(),
            "task must be null while rebuilding: {ui}"
        );
        assert_eq!(
            ui["index_status"],
            json!({"state": "rebuilding", "generation": null, "indexed_through": null})
        );
        // CR-046 D6 / CR046-304: unknown while rebuilding; the baseline object is kept with null
        // commit and source, the other three keys are themselves null, spec is still read.
        assert_eq!(ui["baseline"], json!({"commit": null, "source": null}), "{ui}");
        for key in ["run_baseline", "last_activity", "task"] {
            assert!(ui[key].is_null(), "{key} must be null while rebuilding: {ui}");
        }
        assert_eq!(
            ui["input_states"],
            json!([{"run_id": r1, "watermark": h, "limit": 100, "cursor": null}]),
            "input_states must keep the page ref while rebuilding, never an empty array: {ui}"
        );
        let inputs_503 = get(&host, &format!("/v1/runs/{r1}/inputs?watermark={h}&limit=100")).await?;
        assert_eq!(inputs_503.status, 503);
        assert_eq!(inputs_503.json()?["details"]["reason"], "index_rebuilding");

        drop(release);
        let mut st = host.store().ui_backfill().await?;
        while !st.index_ready {
            st = host.store().ui_backfill().await?;
        }
        let recovered = get(&host, &format!("/v1/runs/{r1}")).await?.json()?;
        assert_eq!(recovered["projection"]["ui"]["index_status"]["state"], "ready");
        assert_eq!(recovered["projection"]["ui"]["task"]["task_id"], "task-rb");

        R::Ok(())
    }
    .await;

    host.shutdown().await;
    outcome
}

/// M4T02S3-100: prove that `getRun.projection.ui` holds a single SQLite read snapshot at H
/// across key reads. While `ui_projection::read_in_tx` pauses between `spec` and `baseline`,
/// the writer commits a concurrent `candidate.accepted` (and completes a prior run + starts a
/// baseline process). `baseline`, `run_baseline`, and `input_states[0].watermark` must still
/// answer H1, while a subsequent `getRun` observes H2. Reviewer mutation M1 (COMMIT, read spec,
/// BEGIN) breaks the snapshot and fails this test as well as the static CR-044 guard.
#[cfg(debug_assertions)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_get_run_one_h_barrier_holds_same_watermark_across_concurrent_accept() -> R {
    use hoh_core::persistence::debug_install_ui_projection_read_barrier;
    use std::sync::{Arc, Condvar, Mutex};

    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3-one-h-barrier-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;

    let outcome = async {
        let r_prev0 = start_run_cmd(&host, "s3-bar-prev0", "completed baseline 0").await?;
        let r_prev1 = start_run_cmd(&host, "s3-bar-prev1", "completing concurrently").await?;
        let r_prev2 = start_run_cmd(&host, "s3-bar-prev2", "accepting concurrently").await?;
        let r_cur = start_run_cmd(&host, "s3-bar-cur", "current run under barrier").await?;

        let db = dir.path().join(".hoh/state.db");
        let commit_0 = "0000000000000000000000000000000000000000";
        let commit_1 = "1111111111111111111111111111111111111111";
        let commit_2 = "2222222222222222222222222222222222222222";
        let b0_commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let spec_sha = "1111111111111111111111111111111111111111111111111111111111111111";
        let tree_sha = "2222222222222222222222222222222222222222";
        let env_sha = "3333333333333333333333333333333333333333333333333333333333333333";
        let plan_sha = "4444444444444444444444444444444444444444444444444444444444444444";

        // At H1:
        // - r_prev0 is COMPLETED with cand-0 (commit_0) accepted at seq <= H1.
        // - r_prev1 is still RUNNING with cand-1 (commit_1) accepted at seq <= H1; moving r_prev1
        //   to COMPLETED during the barrier leaks commit_1 if a mutation (M1) drops the H1 snapshot.
        // - r_prev2 is VERIFYING; its cand-2 acceptance and COMPLETED result commit at H2 > H1.
        // - r_cur has run.baseline (head = b0_commit, baseline_complete = true) at seq <= H1.
        seed_sql(
            &db,
            &format!(
                "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES('spec-bar', '{proj}', '{spec_sha}', 1);
                 UPDATE runs SET state='COMPLETED' WHERE run_id='{r_prev0}';
                 UPDATE runs SET state='RUNNING' WHERE run_id='{r_prev1}';
                 UPDATE runs SET state='VERIFYING' WHERE run_id='{r_prev2}';
                 UPDATE runs SET spec_id='spec-bar', state='RUNNING' WHERE run_id='{r_cur}';
                 INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at)
                   VALUES('cand-0', '{r_prev0}', '{commit_0}', '{tree_sha}', '{spec_sha}', '{env_sha}', '{plan_sha}', '/repo', 'ACCEPTED', '2026-11-29T00:00:00Z');
                 INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at)
                   VALUES('cand-1', '{r_prev1}', '{commit_1}', '{tree_sha}', '{spec_sha}', '{env_sha}', '{plan_sha}', '/repo', 'ACCEPTED', '2026-11-29T00:00:01Z');
                 INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at)
                   VALUES('cand-2', '{r_prev2}', '{commit_2}', '{tree_sha}', '{spec_sha}', '{env_sha}', '{plan_sha}', '/repo', 'ACCEPTED', '2026-11-29T00:00:02Z');",
                proj = host.project_id
            ),
        )?;

        for (run,candidate) in [(&r_prev0,"cand-0"),(&r_prev1,"cand-1"),(&r_prev2,"cand-2")] {s3_seed_candidate_tasks(&db,run,candidate,"spec-bar")?;}
        let prev0_revision=get(&host,&format!("/v1/runs/{r_prev0}")).await?.json()?["revision"].as_i64().ok_or("previous revision")?;
        let prev1_revision=get(&host,&format!("/v1/runs/{r_prev1}")).await?.json()?["revision"].as_i64().ok_or("previous revision")?;
        let prev2_revision=get(&host,&format!("/v1/runs/{r_prev2}")).await?.json()?["revision"].as_i64().ok_or("previous revision")?;

        host.store()
            .commit(Commit {
                cas:vec![StateCas{id:r_prev0.clone(),expected_revision:prev0_revision,change:Change::Touch(Entity::Run)}],
                events:s3_candidate_events(&host,&r_prev0,"cand-0").into_iter().chain(s3_candidate_events(&host,&r_prev1,"cand-1")).chain(s3_candidate_events(&host,&r_prev2,"cand-2")).chain([
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_prev0.clone()),
                        event_id: child_id("cand-0", "accepted"),
                        kind: ProducedEventKind::CandidateAccepted,
                        payload: json!({"candidate_id": "cand-0", "git_commit": commit_0}),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_prev1.clone()),
                        event_id: child_id("cand-1", "accepted"),
                        kind: ProducedEventKind::CandidateAccepted,
                        payload: json!({"candidate_id": "cand-1", "git_commit": commit_1}),
                        intent: Intent::Progress,
                    },
                    NewEvent {
                        project_id: host.project_id.clone(),
                        run_id: Some(r_cur.clone()),
                        event_id: child_id(&r_cur, "baseline"),
                        kind: ProducedEventKind::RunBaseline,
                        payload: json!({
                            "run_id": r_cur,
                            "head": b0_commit,
                            "dirty": [],
                            "untracked": [],
                            "build_commands": ["cargo build"],
                            "test_commands": ["unknown"]
                        }),
                        intent: Intent::Progress,
                    },
                ]).collect(),
                ..Commit::default()
            })
            .await?;

        let h1 = *host.store().watermark().borrow();

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let released = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_hook = Arc::clone(&entered);
        let released_hook = Arc::clone(&released);
        let barrier_guard = debug_install_ui_projection_read_barrier(r_cur.clone(), move || {
            {
                let (lock, cvar) = &*entered_hook;
                *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                cvar.notify_all();
            }
            let (lock, cvar) = &*released_hook;
            let mut done = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while !*done {
                let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                    break;
                };
                let (guard, timeout) = cvar
                    .wait_timeout(done, rem)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                done = guard;
                if timeout.timed_out() {
                    break;
                }
            }
        });

        let run_path = format!("/v1/runs/{r_cur}");
        let get_fut = get(&host, &run_path);
        let writer_fut = async {
            // Wait until the reader has executed `read_spec` and paused before `read_project_baseline`.
            let entered_wait = Arc::clone(&entered);
            tokio::task::spawn_blocking(move || {
                let (lock, cvar) = &*entered_wait;
                let mut seen = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                while !*seen {
                    let Some(rem) = deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        return false;
                    };
                    let (guard, timeout) = cvar
                        .wait_timeout(seen, rem)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    seen = guard;
                    if timeout.timed_out() {
                        return false;
                    }
                }
                true
            })
            .await
            .map_err(|e| format!("join barrier wait: {e}"))?
            .then_some(())
            .ok_or("timed out waiting for ui_projection read barrier")?;

            // Between the two key reads: complete r_prev1, commit cand-2's candidate.accepted at H2,
            // and start an unsettled baseline process on r_cur so H2 flips baseline_complete to false.
            // Historical query fixture: publish the completion facts through the writer's result path.
            seed_sql(&db,&format!("UPDATE runs SET state='COMPLETED' WHERE run_id IN ('{r_prev1}','{r_prev2}');"))?;
            host.store()
                .commit(Commit {
                    cas:vec![StateCas{id:r_prev1.clone(),expected_revision:prev1_revision,change:Change::Touch(Entity::Run)},StateCas{id:r_prev2.clone(),expected_revision:prev2_revision,change:Change::Touch(Entity::Run)}],
                    events: vec![
                        NewEvent {
                            project_id: host.project_id.clone(),
                            run_id: Some(r_prev2.clone()),
                            event_id: child_id("cand-2", "accepted"),
                            kind: ProducedEventKind::CandidateAccepted,
                            payload: json!({"candidate_id": "cand-2", "git_commit": commit_2}),
                            intent: Intent::Progress,
                        },
                        NewEvent {
                            project_id: host.project_id.clone(),
                            run_id: Some(r_cur.clone()),
                            event_id: child_id(&r_cur, "baseline/process/0/barrier"),
                            kind: ProducedEventKind::RunBaselineProcess,
                            // FLAKE-2: a record the host cannot settle, so it stays open: a
                            // recorded pid without its boot id and start id is Unverifiable (host
                            // control.rs settle_baseline: "an incomplete record ... gets no signal
                            // and stays open"). The pid is above any pid_max (at most 2^22), so no
                            // process ever has it.
                            payload: json!({
                                "run_id": r_cur,
                                "index": 0,
                                "nonce": "barrier",
                                "command": "cargo test",
                                "pid": i64::from(i32::MAX)
                            }),
                            intent: Intent::Progress,
                        },
                    ],
                    ..Commit::default()
                })
                .await?;

            // Release the reader to finish reading baseline, run_baseline, input_states.
            let (lock, cvar) = &*released;
            *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            cvar.notify_all();
            R::Ok(())
        };

        let (reply_res, write_res) = tokio::join!(get_fut, writer_fut);
        // Always release the barrier even if writer_fut erred, so get_fut cannot hang.
        {
            let (lock, cvar) = &*released;
            *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            cvar.notify_all();
        }
        drop(barrier_guard);
        write_res?;
        let reply = reply_res?;
        assert_eq!(reply.status, 200);
        let body = reply.json()?;
        let ui = &body["projection"]["ui"];

        assert_eq!(body["watermark"].as_i64(), Some(h1), "{body}");
        assert_eq!(
            ui["baseline"]["commit"], commit_0,
            "M4T02S3-100: baseline must stay at H1 (cand-0), not leak concurrent commit: {ui}"
        );
        assert!(
            ui["baseline"]["source"]
                .as_str()
                .is_some_and(|s| s.contains("cand-0")),
            "{ui}"
        );
        assert_eq!(ui["run_baseline"]["head"], b0_commit, "{ui}");
        assert_eq!(
            ui["run_baseline"]["baseline_complete"], true,
            "M4T02S3-100: run_baseline must stay at H1: {ui}"
        );
        assert_eq!(
            ui["input_states"][0]["watermark"].as_i64(),
            Some(h1),
            "M4T02S3-100: input_states.watermark must match H1: {ui}"
        );

        // A fresh getRun after the barrier must observe H2 with cand-2 and baseline_complete=false,
        // after the host's settle pass has gone over the barrier's process record (FLAKE-2).
        settled_past(&host, &r_cur).await?;
        let reply2 = get(&host, &format!("/v1/runs/{r_cur}")).await?;
        assert_eq!(reply2.status, 200);
        let body2 = reply2.json()?;
        let h2 = body2["watermark"].as_i64().ok_or("watermark2")?;
        assert!(h2 > h1, "expected H2 > H1: h1={h1} h2={h2}");
        let ui2 = &body2["projection"]["ui"];
        assert_eq!(ui2["baseline"]["commit"], commit_2, "{ui2}");
        assert_eq!(ui2["run_baseline"]["baseline_complete"], false, "{ui2}");
        assert_eq!(ui2["input_states"][0]["watermark"].as_i64(), Some(h2), "{ui2}");

        R::Ok(())
    }
    .await;

    host.shutdown().await;
    outcome
}

/// FLAKE-2: the host's control loop settles the project's recorded baseline processes on every
/// tick, one pass over all unsettled records in seq order (host/control.rs `settle_baseline`).
/// This commits, after `run`'s other records, one the host does settle (no pid: gone) and waits on
/// the watermark, never a fixed sleep, until its end is recorded. By then every record committed
/// before it has been through a settle pass, so the next getRun sees what that pass left.
#[cfg(debug_assertions)]
async fn settled_past(host: &Host, run: &str) -> R {
    let marker = child_id(run, "baseline/process/1/settle-marker");
    let mut watermark = host.store().watermark();
    host.store()
        .commit(Commit {
            events: vec![NewEvent {
                project_id: host.project_id.clone(),
                run_id: Some(run.to_owned()),
                event_id: marker.clone(),
                kind: ProducedEventKind::RunBaselineProcess,
                payload: json!({"run_id": run, "index": 1, "nonce": "settle-marker", "command": "cargo test"}),
                intent: Intent::Progress,
            }],
            ..Commit::default()
        })
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let ended = host
            .store()
            .reader()?
            .events(run)?
            .iter()
            .any(|(kind, payload)| {
                kind == "run.baseline_process_ended" && payload["process"] == json!(marker)
            });
        if ended {
            return Ok(());
        }
        tokio::time::timeout_at(deadline, watermark.changed())
            .await
            .map_err(|_| format!("the host did not settle {marker} within 30 s"))??;
    }
}

// Historical query fixtures still supply the source facts a producer commits together.
// Real producer/state equivalence is independently exercised in core ui/producers.rs.
pub(super) fn s3_seed_candidate_tasks(db: &Path, run: &str, candidate: &str, spec: &str) -> R {
    seed_sql(
        db,
        &format!(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
      ('{candidate}/qa','{run}','{spec}','READY','qa',0,0),
      ('{candidate}/reviewer','{run}','{spec}','READY','reviewer',0,0);"
        ),
    )
}
pub(super) fn s3_candidate_events(host: &Host, run: &str, candidate: &str) -> [NewEvent; 2] {
    [
        NewEvent {
            project_id: host.project_id.clone(),
            run_id: Some(run.into()),
            event_id: child_id(candidate, "frozen"),
            kind: ProducedEventKind::CandidateFrozen,
            payload: json!({"candidate_id":candidate,"superseded":[],"source_path":"/repo"}),
            intent: Intent::Progress,
        },
        NewEvent {
            project_id: host.project_id.clone(),
            run_id: Some(run.into()),
            event_id: child_id(candidate, "round"),
            kind: ProducedEventKind::VerificationRoundOpened,
            payload: json!({"candidate_id":candidate,"round_id":child_id(candidate,"round"),"tasks":{"qa":format!("{candidate}/qa"),"reviewer":format!("{candidate}/reviewer")}}),
            intent: Intent::Progress,
        },
    ]
}
