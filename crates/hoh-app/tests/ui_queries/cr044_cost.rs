//! CR-044 section 7: real Host/Store live fanout, fast SSE and urgent-control latency.
use super::*;
use hoh_core::persistence::WritePoint;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Default)]
struct LiveCost {
    begun: tokio::sync::Notify,
    start: Mutex<Option<Instant>>,
    committed: Mutex<Option<(Instant, Duration)>>,
}
impl FaultHooks for LiveCost {
    fn at(&self, job: &'static str, point: WritePoint) {
        if job != "Plan" {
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
        json!({"members":1201,"actual_trigger_counts":logical,"timing":"probe excluded from latency distribution"})
    );
    let commit = summary(commits);
    let sse = summary(visible);
    let control = summary(urgent);
    eprintln!(
        "CR044_LIVE_FANOUT_COST {}",
        json!({"kind":"product Store/Host, synthetic tasks, no live agent","members_per_commit":1201,"plan_input_bytes":sizes,"begin_to_commit":commit,"commit_to_fast_sse":sse,"concurrent_pause_http_durable_ack":control,"process_write_bytes_including_control":physical,"physical_scope":"Linux process write_bytes; includes concurrent control and Host work; no isolated attribution","self_test":"not acceptance"})
    );
    assert!(
        sse["p95_ms"].as_f64().ok_or("p95")? <= 500.,
        "AC-064-05 fast SSE p95: {sse}"
    );
    assert!(host.shutdown().await);
    Ok(())
}
