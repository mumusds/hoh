//! CR-044 section 7: real Host/Store live fanout, fast SSE and urgent-control latency.
use super::*;
use hoh_core::persistence::WritePoint;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug)]
struct LiveCost {
    begun: tokio::sync::Notify,
    target: Mutex<Option<&'static str>>,
    queued_ack: Mutex<Vec<Duration>>,
    start: Mutex<Option<Instant>>,
    committed: Mutex<Option<(Instant, Duration)>>,
}
impl Default for LiveCost {
    fn default() -> Self {
        Self {
            begun: Default::default(),
            target: Mutex::new(Some("Plan")),
            queued_ack: Default::default(),
            start: Default::default(),
            committed: Default::default(),
        }
    }
}
impl FaultHooks for LiveCost {
    fn answered(&self, job: &'static str, elapsed: Duration) {
        if job == "Command" {
            self.queued_ack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(elapsed);
        }
    }

    fn at(&self, job: &'static str, point: WritePoint) {
        if Some(job)
            != *self
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }
        if point == WritePoint::Begun {
            *self
                .start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
            self.begun.notify_one();
        }
        if point == WritePoint::Committed
            && let Some(start) = self
                .start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            *self
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            let at = Instant::now();
            *self
                .committed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((at, at - start));
        }
    }
}
fn write_bytes() -> R<u64> {
    std::fs::read_to_string("/proc/self/io")?
        .lines()
        .find_map(|l| l.strip_prefix("write_bytes: ")?.trim().parse().ok())
        .ok_or_else(|| "/proc/self/io write_bytes".into())
}
fn summary(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    json!({"samples":values.len(),"p95_ms":values[(values.len()*95).div_ceil(100)-1],"max_ms":values.last(),"all_ms":values})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "CR-044 live cost sample; run explicitly under the shared test slot in release"]
async fn cr044_live_large_fanout_commit_sse_and_urgent_control_cost() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-impl3-live-cost-")
        .tempdir()?;
    let hooks = Arc::new(LiveCost::default());
    let mut cfg = config(dir.path());
    cfg.store.faults = hooks.clone();
    let host = Host::start(cfg).await?;
    let path = dir.path().join(".hoh/state.db");
    seed_sql(
        &path,
        &format!(
            "INSERT INTO specs VALUES('cost-spec','{}',printf('%064d',1),1); INSERT INTO requirements VALUES('REQ-X','cost-spec','cost fixture',1,'required');",
            host.project_id
        ),
    )?;
    let mut commits = Vec::new();
    let mut visible = Vec::new();
    let mut urgent = Vec::new();
    let mut physical = Vec::new();
    let mut sizes = Vec::new();
    for sample in 0..20 {
        let run = format!("cost-{sample}");
        seed_sql(
            &path,
            &format!(
                "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('{run}','{}','cost-spec','RUNNING','BUILD','now');",
                host.project_id
            ),
        )?;
        let h = *host.store().watermark().borrow();
        let (status, _, sse) =
            SseClient::connect(&host, &format!("/v1/events?after={h}"), &[]).await?;
        assert_eq!(status, 200);
        let mut sse = sse.ok_or("SSE")?;
        let tasks:Vec<_>=(0..1201).map(|i|json!({"task_id":format!("{run}/task/{i:04}"),"title":"fanout payload ".repeat(32),"role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]})).collect();
        let plan = json!({"tasks":tasks});
        sizes.push(serde_json::to_vec(&plan)?.len());
        let before = write_bytes()?;
        *hooks
            .target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("Plan");
        let importer = host.store().import_plan(&run, plan);
        let observation = async {
            tokio::time::timeout(Duration::from_secs(10), hooks.begun.notified()).await?;
            let control_start = Instant::now();
            let body = serde_json::to_vec(
                &json!({"schema_version":"1.0","command_id":format!("pause-{sample}"),"idempotency_key":format!("pause-{sample}"),"expected_revision":1,"run_id":run,"kind":"PauseRun","payload":{"reason":"cost sample"}}),
            )?;
            let receive = async {
                loop {
                    let (_, event) = sse
                        .next_event(Duration::from_secs(10))
                        .await?
                        .ok_or("SSE ended")?;
                    if event["kind"] == "plan.imported" {
                        return Ok::<Instant, Box<dyn std::error::Error + Send + Sync>>(
                            Instant::now(),
                        );
                    }
                }
            };
            let control = async {
                let reply = http_req(&host, "POST", "/v1/commands", &[], Some(&body)).await?;
                assert_eq!(reply.status, 202, "{:?}", reply.json());
                Ok::<Duration, Box<dyn std::error::Error + Send + Sync>>(control_start.elapsed())
            };
            let (seen, ack) = tokio::join!(receive, control);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((seen?, ack?))
        };
        let (imported, observed) = tokio::join!(importer, observation);
        let imported = imported?;
        let (seen, ack) = observed?;
        assert_eq!(imported.task_ids.len(), 1201);
        let (at, duration) = hooks
            .committed
            .lock()
            .expect("committed")
            .take()
            .ok_or("no commit observation")?;
        commits.push(duration.as_secs_f64() * 1000.);
        visible.push(seen.saturating_duration_since(at).as_secs_f64() * 1000.);
        urgent.push(ack.as_secs_f64() * 1000.);
        physical.push(write_bytes()?.saturating_sub(before));
        assert!(host.store().reader()?.snapshot(&run)?.is_some());
    }
    // Measure logical writes separately: probes add triggers, so their time is excluded above.
    seed_sql(
        &path,
        "CREATE TABLE cost_writes(table_name TEXT,op TEXT,n INTEGER,PRIMARY KEY(table_name,op));",
    )?;
    let derived = [
        "ui_event_index",
        "ui_iteration_ranges",
        "ui_task_facts",
        "ui_task_heads",
        "ui_attempt_heads",
        "ui_run_winner_facts",
        "ui_evidence_publications",
        "ui_pending_runs",
        "ui_index_generations",
    ];
    for table in derived
        .into_iter()
        .chain(["tasks", "task_requirements", "runs", "events"])
    {
        for op in ["INSERT", "UPDATE", "DELETE"] {
            seed_sql(
                &path,
                &format!(
                    "CREATE TRIGGER cost_{table}_{op} AFTER {op} ON {table} BEGIN INSERT INTO cost_writes VALUES('{table}','{op}',1) ON CONFLICT(table_name,op) DO UPDATE SET n=n+1; END;"
                ),
            )?;
        }
    }
    seed_sql(
        &path,
        &format!(
            "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('logical-cost','{}','cost-spec','RUNNING','BUILD','now'); DELETE FROM cost_writes;",
            host.project_id
        ),
    )?;
    let tasks:Vec<_>=(0..1201).map(|i|json!({"task_id":format!("logical-task-{i:04}"),"title":"fanout","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-X"]})).collect();
    host.store()
        .import_plan("logical-cost", json!({"tasks":tasks}))
        .await?;
    let output=std::process::Command::new("python3").arg("-c").arg("import json,sqlite3,sys;c=sqlite3.connect(sys.argv[1]);rows=c.execute('SELECT table_name,op,n FROM cost_writes ORDER BY table_name,op').fetchall();print(json.dumps(rows))").arg(&path).output()?;
    assert!(output.status.success());
    let logical: Value = serde_json::from_slice(&output.stdout)?;
    eprintln!(
        "CR044_LOGICAL_FANOUT_WRITES {}",
        json!({"operation":"plan","members":1201,"actual_trigger_counts":logical,"timing":"probe excluded from latency distribution"})
    );
    let queue = hooks
        .queued_ack
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|v| v.as_secs_f64() * 1000.)
        .collect::<Vec<_>>();
    assert_eq!(
        queue.len(),
        20,
        "writer submission-to-durable-reply observation"
    );
    let queued = summary(queue);
    let commit = summary(commits);
    let sse = summary(visible);
    let control = summary(urgent);
    eprintln!(
        "CR044_LIVE_FANOUT_COST {}",
        json!({"operation":"plan","kind":"product Store/Host, synthetic tasks, no live agent","members_per_commit":1201,"plan_input_bytes":sizes,"begin_to_commit":commit,"commit_to_fast_sse":sse,"concurrent_pause_http_durable_ack":control,"urgent_writer_submission_to_durable_reply":queued,"process_write_bytes_including_control":physical,"physical_scope":"Linux process write_bytes; includes concurrent control and Host work; no isolated attribution","self_test":"not acceptance"})
    );
    assert!(
        sse["p95_ms"].as_f64().ok_or("p95")? <= 500.,
        "AC-064-05 fast SSE p95: {sse}"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "CR-044 cancel/round-close cost; run explicitly in release under the shared slot"]
async fn cr044_live_cancel_and_round_publication_cost() -> R {
    use hoh_core::persistence::{Finished, RunTarget, SubmitCommand};
    for operation in ["cancel", "round"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-live-close-cost-")
            .tempdir()?;
        let hooks = Arc::new(LiveCost::default());
        *hooks
            .target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let mut cfg = config(dir.path());
        cfg.store.faults = hooks.clone();
        let host = Host::start(cfg).await?;
        let path = dir.path().join(".hoh/state.db");
        seed_sql(
            &path,
            &format!(
                "INSERT INTO specs VALUES('base','{}',printf('%.64c','1'),1); INSERT INTO requirements VALUES('REQ-1','base','fixture',1,'required');",
                host.project_id
            ),
        )?;
        let mut commits = Vec::new();
        let mut visible = Vec::new();
        let mut urgent = Vec::new();
        let mut physical = Vec::new();
        let mut payload = Vec::new();
        let mut queued = Vec::new();
        for sample in 0..21 {
            let run = format!("{operation}-{sample}");
            let control_run = format!("control-{sample}");
            seed_sql(
                &path,
                &format!(
                    "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('{control_run}','{}','base','RUNNING','BUILD','2026-11-28T00:00:00Z');",
                    host.project_id
                ),
            )?;
            *hooks
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            if sample == 20 {
                logical_probes(&path)?;
            }
            if operation == "round" {
                super::cr044_world::World::pending_round(
                    host.store(),
                    &path,
                    &host.project_id,
                    &run,
                    601,
                    false,
                )
                .await?;
                if sample == 20 {
                    seed_sql(&path, "DELETE FROM cost_writes;")?;
                }
            } else {
                seed_sql(
                    &path,
                    &format!(
                        "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('{run}','{}','base','RUNNING','BUILD','2026-11-28T00:00:00Z');",
                        host.project_id
                    ),
                )?;
                let tasks:Vec<_>=(0..1201).map(|n|json!({"task_id":format!("{run}/t{n:04}"),"title":"cancel fanout","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]})).collect();
                host.store()
                    .import_plan(&run, json!({"tasks":tasks}))
                    .await?;
                if sample == 20 {
                    seed_sql(&path, "DELETE FROM cost_writes;")?;
                }
                host.store()
                    .submit_command(SubmitCommand {
                        command_id: format!("cancel-{sample}"),
                        idempotency_key: format!("cancel-{sample}"),
                        kind: "CancelRun".into(),
                        run_id: run.clone(),
                        expected_revision: host
                            .store()
                            .reader()?
                            .snapshot(&run)?
                            .ok_or("run")?
                            .0
                            .revision,
                        payload: json!({}),
                        payload_sha256: "1".repeat(64),
                        target: RunTarget::To(hoh_core::protocol::RunState::CancelRequested),
                        event: NewEvent {
                            project_id: host.project_id.clone(),
                            run_id: Some(run.clone()),
                            event_id: format!("cancel/{sample}"),
                            kind: ProducedEventKind::RunCancelRequested,
                            payload: json!({"state":"CANCEL_REQUESTED"}),
                            intent: Intent::Progress,
                        },
                        outbox: None,
                    })
                    .await?;
            }
            hooks
                .queued_ack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            let h = *host.store().watermark().borrow();
            let (status, _, sse) =
                SseClient::connect(&host, &format!("/v1/events?after={h}"), &[]).await?;
            assert_eq!(status, 200);
            let mut sse = sse.ok_or("SSE")?;
            *hooks
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(if operation == "round" {
                    "VerificationReconcile"
                } else {
                    "Control"
                });
            let before = write_bytes()?;
            let source = async {
                if operation == "round" {
                    host.store()
                        .reconcile_verification(&run, Default::default())
                        .await?;
                } else {
                    assert_eq!(
                        host.store()
                            .finish_cancel(
                                &run,
                                json!({"fixture":"workspace"}),
                                Default::default(),
                                std::time::SystemTime::now()
                            )
                            .await?,
                        Finished::Cancelled
                    );
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            };
            let observe = async {
                tokio::time::timeout(Duration::from_secs(60), hooks.begun.notified()).await?;
                let start = Instant::now();
                let body = serde_json::to_vec(
                    &json!({"schema_version":"1.0","command_id":format!("pause-{sample}"),"idempotency_key":format!("pause-{sample}"),"expected_revision":0,"run_id":control_run,"kind":"PauseRun","payload":{"reason":"concurrent fanout"}}),
                )?;
                let receive = async {
                    loop {
                        let (_, v) = sse
                            .next_event(Duration::from_secs(60))
                            .await?
                            .ok_or("SSE ended")?;
                        if v["kind"]
                            == if operation == "round" {
                                "verification.round_closed"
                            } else {
                                "run.cancelled"
                            }
                        {
                            return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                                Instant::now(),
                            );
                        }
                    }
                };
                let control = async {
                    let reply = http_req(&host, "POST", "/v1/commands", &[], Some(&body)).await?;
                    assert_eq!(reply.status, 202, "{:?}", reply.json());
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(start.elapsed())
                };
                let (seen, ack) = tokio::join!(receive, control);
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((seen?, ack?))
            };
            let (written, observed) = tokio::join!(source, observe);
            written?;
            let (seen, ack) = observed?;
            *hooks
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            let (at, duration) = hooks
                .committed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .ok_or("commit")?;
            if sample < 20 {
                commits.push(duration.as_secs_f64() * 1000.);
                visible.push(seen.saturating_duration_since(at).as_secs_f64() * 1000.);
                urgent.push(ack.as_secs_f64() * 1000.);
                physical.push(write_bytes()?.saturating_sub(before));
            }
            let data = super::cr044_world::read(
                &path,
                &format!(
                    "SELECT length(CAST(payload_json AS BLOB)) FROM events WHERE run_id='{run}' AND kind='{}'",
                    if operation == "round" {
                        "verification.round_closed"
                    } else {
                        "run.cancelled"
                    }
                ),
            )?;
            payload.push(data[0][0].clone());
            let observed_queue = hooks
                .queued_ack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            assert_eq!(observed_queue.len(), 1);
            if sample < 20 {
                queued.push(observed_queue[0].as_secs_f64() * 1000.);
            }
            eprintln!(
                "CR044_URGENT_SAMPLE {}",
                json!({"operation":operation,"sample":sample,"writer_submission_to_durable_reply_ms":observed_queue[0].as_secs_f64()*1000.,"instrumented":sample==20})
            );
            if sample == 20 {
                eprintln!(
                    "CR044_LOGICAL_FANOUT_WRITES {}",
                    json!({"operation":operation,"members":if operation=="round"{601}else{1201},"actual_trigger_counts":super::cr044_world::read(&path,"SELECT table_name,op,n FROM cost_writes ORDER BY table_name,op")?,"timing":"excluded from latency distribution"})
                );
            }
        }
        let commit = summary(commits);
        let sse = summary(visible);
        let control = summary(urgent);
        eprintln!(
            "CR044_LIVE_FANOUT_COST {}",
            json!({"operation":operation,"kind":"product Store/Host, synthetic metadata/results, no live agent","members_per_commit":if operation=="round"{601}else{1201},"payload_bytes":payload,"begin_to_commit":commit,"commit_to_fast_sse":sse,"concurrent_pause_http_durable_ack":control,"urgent_writer_submission_to_durable_reply":summary(queued),"process_write_bytes_including_control":physical,"physical_scope":"Linux process write_bytes including concurrent control and Host; no isolated attribution","self_test":"not acceptance"})
        );
        assert!(
            sse["p95_ms"].as_f64().ok_or("p95")? <= 500.,
            "AC-064-05 fast SSE: {sse}"
        );
        assert!(host.shutdown().await);
    }
    Ok(())
}
fn logical_probes(path: &Path) -> R {
    seed_sql(
        path,
        "CREATE TABLE cost_writes(table_name TEXT,op TEXT,n INTEGER,PRIMARY KEY(table_name,op));",
    )?;
    for table in [
        "ui_event_index",
        "ui_iteration_ranges",
        "ui_task_facts",
        "ui_task_heads",
        "ui_attempt_heads",
        "ui_run_winner_facts",
        "ui_evidence_publications",
        "ui_pending_runs",
        "ui_index_generations",
        "tasks",
        "attempts",
        "task_requirements",
        "runs",
        "events",
        "acceptance_results",
    ] {
        for op in ["INSERT", "UPDATE", "DELETE"] {
            seed_sql(
                path,
                &format!(
                    "CREATE TRIGGER cost_{table}_{op} AFTER {op} ON {table} BEGIN INSERT INTO cost_writes VALUES('{table}','{op}',1) ON CONFLICT(table_name,op) DO UPDATE SET n=n+1; END;"
                ),
            )?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "CR-044 isolated logical write amplification; explicit release diagnostic"]
async fn cr044_logical_fanout_source_transaction_write_amplification() -> R {
    use hoh_core::persistence::{Finished, RunTarget, Store, SubmitCommand};
    for operation in ["plan", "cancel", "round"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-logical-fanout-")
            .tempdir()?;
        let path = dir.path().join("state.db");
        let store = Store::open(&path, config(dir.path()).store)?;
        seed_sql(&path, "INSERT INTO projects VALUES('p','/repo',0,'now');")?;
        let tasks: Vec<_> = (0..1201).map(|n|json!({"task_id":format!("t{n:04}"),"title":"isolated fanout","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]})).collect();
        if operation == "round" {
            super::cr044_world::World::pending_round(&store, &path, "p", "R", 601, false).await?;
        } else {
            seed_sql(
                &path,
                "INSERT INTO specs VALUES('s','p',printf('%.64c','1'),1); INSERT INTO requirements VALUES('REQ-1','s','fixture',1,'required'); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('R','p','s','RUNNING','BUILD','now');",
            )?;
            if operation == "cancel" {
                store.import_plan("R", json!({"tasks":tasks})).await?;
                store
                    .submit_command(SubmitCommand {
                        command_id: "cancel".into(),
                        idempotency_key: "cancel".into(),
                        kind: "CancelRun".into(),
                        run_id: "R".into(),
                        expected_revision: 1,
                        payload: json!({}),
                        payload_sha256: "1".repeat(64),
                        target: RunTarget::To(hoh_core::protocol::RunState::CancelRequested),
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
            }
        }
        logical_probes(&path)?;
        let h = *store.watermark().borrow();
        match operation {
            "plan" => {
                store.import_plan("R", json!({"tasks":tasks})).await?;
            }
            "cancel" => {
                assert_eq!(
                    store
                        .finish_cancel(
                            "R",
                            json!({"fixture":"workspace"}),
                            Default::default(),
                            std::time::SystemTime::now()
                        )
                        .await?,
                    Finished::Cancelled
                );
            }
            _ => {
                store
                    .reconcile_verification("R", Default::default())
                    .await?;
            }
        }
        let writes = super::cr044_world::read(
            &path,
            "SELECT table_name,op,n FROM cost_writes ORDER BY table_name,op",
        )?;
        let sources = super::cr044_world::read(
            &path,
            &format!(
                "SELECT kind,length(CAST(payload_json AS BLOB)) FROM events WHERE seq>{h} ORDER BY seq"
            ),
        )?;
        let rows = writes.as_array().ok_or("write counts")?;
        let derived: u64 = rows
            .iter()
            .filter(|r| r[0].as_str().is_some_and(|s| s.starts_with("ui_")))
            .map(|r| r[2].as_u64().unwrap_or(0))
            .sum();
        let event_count = sources.as_array().ok_or("source events")?.len();
        assert!(event_count > 0);
        assert!(derived > 500, "fanout must exceed a backfill batch");
        eprintln!(
            "CR044_ISOLATED_WRITE_AMPLIFICATION {}",
            json!({"operation":operation,"members":if operation=="round"{601}else{1201},"writes_by_table_and_operation":writes,"source_events_kind_and_payload_bytes":sources,"derived_rows":derived,"source_events":event_count,"derived_rows_per_source_event":derived as f64/event_count as f64,"scope":"one actual Store source transaction; no Host/background or concurrent control; triggers instrument writes, no latency claim","self_test":"not acceptance"})
        );
        let ended = store.writer_ended();
        drop(store);
        assert!(ended.await);
    }
    Ok(())
}
