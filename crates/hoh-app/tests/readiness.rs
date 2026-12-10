//! The Readiness Gate on the product's tick (REQ-031 behaviour 5, docs/adr/ADR-035.md decision 8). TEST-031-02
//! (AC-031-02): an in-process host whose runner is the scripted Team, which takes work; the approved revision holds a
//! complete requirement and a required one without a criterion, its specification review PASS.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;
mod pty;
mod world;

use pty::R;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use world::World;

/// How long a test waits for the product to get where it looks.
const WAIT: Duration = Duration::from_secs(30);

/// Requirement group A (REQ-A, complete) and B (REQ-B1, required, no criterion).
fn spec() -> Vec<world::Requirement> {
    vec![
        world::Requirement {
            id: "REQ-A".to_owned(),
            title: "需求组 A".to_owned(),
            criteria: vec![world::Criterion {
                id: "AC-A-01".to_owned(),
                body: "A 完成".to_owned(),
                test_id: "TEST-A-01".to_owned(),
                passes: true,
            }],
        },
        world::Requirement {
            id: "REQ-B1".to_owned(),
            title: "需求组 B".to_owned(),
            criteria: Vec::new(),
        },
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_02_unready_task_blocks_alone() -> R {
    let world = World::new()?;
    world.configure(&[], "")?;
    world.commit_project(&spec())?;
    // AC-031-02 starts with an already-running plan. A live SPECIFYING prologue with a missing AC now correctly
    // starts AUTO drafting, so establish the given state before enabling the runner.
    world.init_store().await?;
    let spec_id = world.seed_spec()?;
    let setup = world.start_plain_host(None).await?;
    let run = world::start_run(&setup, "readiness", "做 A 与 B").await?;
    world.staff(&run)?;
    let (ta, tb) = (format!("{run}-TA"), format!("{run}-TB"));
    world.exec(&format!(
        "UPDATE runs SET state='RUNNING',revision=revision+1 WHERE run_id='{run}';
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
           ('{ta}','{run}','{spec_id}','READY','developer',1,1),('{tb}','{run}','{spec_id}','READY','developer',1,2);
         INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES
           ('{ta}','REQ-A','{spec_id}'),('{tb}','REQ-B1','{spec_id}');
         INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES
           (:p,'{run}','readiness-plan','plan.imported',json_object('run_id','{run}','tasks',json_array(
             json_object('task_id','{ta}','paths',json_array('src/a')),
             json_object('task_id','{tb}','paths',json_array('src/b')))),'2026-11-23T00:00:00Z');"
    ))?;
    setup.shutdown().await;
    let host = world
        .team_host(
            world::Team::working(|_| Vec::new(), Duration::from_secs(60)),
            None,
        )
        .await?;
    let outcome = async {
        // Rounds run: TA is dispatched; three more ticks' worth of rounds go by.
        world
            .until(
                &format!("SELECT count(*) > 0 FROM attempts WHERE task_id = '{ta}'"),
                "1",
                WAIT,
            )
            .await?;
        let ticks = Instant::now();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(ticks.elapsed() >= Duration::from_secs(2));
        assert_eq!(
            world.query(&format!(
                "SELECT state || ' ' || coalesce(blocked_reason, '-') FROM tasks WHERE task_id = '{tb}'"
            ))?,
            "BLOCKED READINESS_NOT_MET"
        );
        let blocked: Vec<Value> = world
            .rows(&format!(
                "SELECT payload_json FROM events WHERE kind = 'task.blocked' \
                 AND json_extract(payload_json, '$.task_id') = '{tb}'"
            ))?
            .iter()
            .map(|r| serde_json::from_str(r["payload_json"].as_str().unwrap_or("null")))
            .collect::<Result<_, _>>()?;
        assert_eq!(blocked.len(), 1, "{blocked:?}");
        assert_eq!(
            blocked[0]["details"]["reasons"],
            json!([{"reason": "missing_ac", "ids": ["REQ-B1"]}]),
            "{blocked:?}"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM attempts WHERE task_id = '{tb}'"
            ))?,
            "0"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"
            ))?,
            "RUNNING []"
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'run.blocked'"
            ))?,
            "0"
        );
        if let Some(dir) = std::env::var_os("HOH_EVIDENCE_DIR") {
            std::fs::write(
                std::path::Path::new(&dir).join("test-031-02.json"),
                serde_json::to_vec_pretty(&json!({"run": run, "blocked": blocked}))?,
            )?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// READY-01's world (FLAKE23-R-001, docs/adr/ADR-035.md decision 8): run R RUNNING on the committed revision (REQ-A,
/// complete) that has no specification review yet, its planned TA (REQ-A) held as the readiness step leaves it
/// (BLOCKED(READINESS_NOT_MET) with its `task.blocked`, `details.reasons` spec_review missing) or, when `ta_reason` is
/// given, BLOCKED for that, and `rest(run, spec)` (SQL) for the rest of the world. The host's runner is the scripted Team, which takes
/// work; on its first tick no task of R can move on, so R parks BLOCKED (for what `rest` blocks: READINESS_NOT_MET never
/// blocks a run) and no review is opened in it (REQ-031 behaviour 3: none in BLOCKED). R, TA, the spec id and the host.
async fn parked(
    world: &World,
    ta_reason: Option<&str>,
    rest: impl Fn(&str, &str) -> String,
) -> R<(String, String, String, hoh_app::host::Host)> {
    world.configure(&[], "")?;
    world.commit_project(&spec()[..1])?;
    world.init_store().await?;
    let spec_id = world.seed_spec_unreviewed()?;
    let setup = world.start_plain_host(None).await?;
    let run = world::start_run(&setup, "ready01", "做 A").await?;
    world.staff(&run)?;
    let ta = format!("{run}-TA");
    let reason = ta_reason.unwrap_or("READINESS_NOT_MET");
    world.exec(&format!(
        "UPDATE runs SET state='RUNNING',revision=revision+1 WHERE run_id='{run}';
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,blocked_reason) VALUES
           ('{ta}','{run}','{spec_id}','BLOCKED','developer',1,1,'{reason}');
         INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES ('{ta}','REQ-A','{spec_id}');
         INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES
           (:p,'{run}','ready01-plan','plan.imported',json_object('run_id','{run}','tasks',json_array(
             json_object('task_id','{ta}','paths',json_array('src/a')))),'2026-12-07T00:00:00Z');
         {}
         {}",
        if ta_reason.is_none() {
            format!(
                "INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES
                   (:p,'{run}','ready01-blocked','task.blocked',json_object('task_id','{ta}','reason','{reason}',
                     'spec_revision',1,'details',json_object('reasons',json_array(json_object('reason','spec_review',
                     'ids',json_array(),'detail','missing')),'paths',json_array('src/a'))),'2026-12-07T00:00:00Z');"
            )
        } else if reason == "NEED_DECISION" {
            question(&run, &ta)
        } else {
            String::new()
        },
        rest(&run, &spec_id)
    ))?;
    setup.shutdown().await;
    let host = world
        .team_host(
            world::Team::working(|_| Vec::new(), Duration::from_secs(60)),
            None,
        )
        .await?;
    Ok((run, ta, spec_id, host))
}

/// A planned developer task `task` of run `run` on revision `spec` (REQ-A), BLOCKED for `reason` (for NEED_DECISION
/// with its question's `need_decision` anchor).
fn blocked_task(run: &str, spec: &str, task: &str, seq: i64, reason: &str) -> String {
    format!(
        "{}{}",
        blocked_plain(run, spec, task, seq, reason),
        if reason == "NEED_DECISION" {
            question(run, task)
        } else {
            String::new()
        }
    )
}

/// The `need_decision` anchor of task `task`'s open question (store invariant: a task BLOCKED(NEED_DECISION) has one).
fn question(run: &str, task: &str) -> String {
    format!(
        "INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES
           (:p,'{run}','question/{task}','need_decision',json_object('task_id','{task}','reason','retries_exhausted'),
            '2026-12-07T00:00:00Z');"
    )
}

/// [`blocked_task`] without a question anchor.
fn blocked_plain(run: &str, spec: &str, task: &str, seq: i64, reason: &str) -> String {
    format!(
        "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,blocked_reason) VALUES
           ('{task}','{run}','{spec}','BLOCKED','developer',1,{seq},'{reason}');
         INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES ('{task}','REQ-A','{spec}');
         INSERT INTO events(project_id,run_id,event_id,kind,payload_json,created_at) VALUES
           (:p,'{run}','ready01-plan-{seq}','plan.imported',json_object('run_id','{run}','tasks',json_array(
             json_object('task_id','{task}','paths',json_array('src/a')))),'2026-12-07T00:00:00Z');"
    )
}

/// Task `task`'s state and blocked reason.
fn task_state(world: &World, task: &str) -> R<String> {
    world.query(&format!(
        "SELECT state || ' ' || coalesce(blocked_reason, '-') FROM tasks WHERE task_id = '{task}'"
    ))
}

/// The `kind` events of run `run`'s task `task`: their payloads in order.
fn task_events(world: &World, run: &str, kind: &str, task: &str) -> R<Vec<Value>> {
    world
        .rows(&format!(
            "SELECT payload_json FROM events WHERE run_id = '{run}' AND kind = '{kind}' \
             AND json_extract(payload_json, '$.task_id') = '{task}' ORDER BY seq"
        ))?
        .iter()
        .map(|r| {
            Ok(serde_json::from_str(
                r["payload_json"].as_str().unwrap_or("null"),
            )?)
        })
        .collect()
}

/// READY-01 (TEST-031-04's family; REQ-031 behaviour 3 and 7, docs/adr/ADR-035.md decision 8): run R parked BLOCKED
/// -- its planned TA BLOCKED(READINESS_NOT_MET) for the revision's missing specification review, TB BLOCKED on a
/// question (NEED_DECISION) -- resumes once the review reports PASS, with no other input: the readiness step releases TA
/// (task.unblocked to READY), the pace then finds a task that can move on and takes R back to RUNNING (run.resumed,
/// ADR-025 decision 5), and TA is dispatched. TB's question stays unanswered and TB BLOCKED.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_a_review_pass_releases_the_readiness_block_of_a_parked_run() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, spec| {
        blocked_task(run, spec, &format!("{run}-TB"), 2, "NEED_DECISION")
    })
    .await?;
    let tb = format!("{run}-TB");
    let outcome = async {
        // Given: R parked BLOCKED for TB's question alone, TA held for the review, no review opened.
        world
            .until(
                &format!("SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"),
                "BLOCKED [\"NEED_DECISION\"]",
                WAIT,
            )
            .await?;
        assert_eq!(task_state(&world, &ta)?, "BLOCKED READINESS_NOT_MET");
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'spec_review.opened'"
            ))?,
            "0"
        );
        // When: the revision's review reports PASS (a CURRENT PASS report of the revision).
        world.review_spec(&spec)?;
        let reported = world.query(&format!(
            "SELECT seq FROM events WHERE kind = 'spec_review.reported' AND json_extract(payload_json, '$.spec_id') = '{spec}'"
        ))?;
        // Then, with no command: TA released by the readiness step, R resumed, TA dispatched.
        world
            .until(
                &format!(
                    "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'task.unblocked' \
                     AND json_extract(payload_json, '$.task_id') = '{ta}' AND seq > {reported}"
                ),
                "1",
                WAIT,
            )
            .await
            .map_err(|e| {
                format!(
                    "READY-01: the review's PASS released nothing; TA is {:?} and R {:?}: {e}",
                    task_state(&world, &ta),
                    world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))
                )
            })?;
        assert_eq!(
            task_events(&world, &run, "task.unblocked", &ta)?,
            [json!({"task_id": ta, "reason": "READINESS_NOT_MET", "to": "READY", "spec_revision": 1})]
        );
        world
            .until(
                &format!("SELECT count(*) > 0 FROM attempts WHERE task_id = '{ta}'"),
                "1",
                WAIT,
            )
            .await?;
        let resumed: Vec<Value> = world
            .rows(&format!(
                "SELECT payload_json FROM events WHERE run_id = '{run}' AND kind = 'run.resumed' AND seq > {reported}"
            ))?
            .iter()
            .map(|r| serde_json::from_str(r["payload_json"].as_str().unwrap_or("null")))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            resumed,
            [json!({"from": "BLOCKED", "to": "RUNNING", "due": [ta]})],
            "R resumed by its pace once TA could move on"
        );
        assert_eq!(
            world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?,
            "RUNNING"
        );
        assert_eq!(task_state(&world, &tb)?, "BLOCKED NEED_DECISION");
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM commands WHERE run_id = '{run}' AND kind <> 'StartRun'"
            ))?,
            "0",
            "no input but the review's report"
        );
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// What READY-01's negatives watch after the review's PASS: no tick of the next 3 s (15 of them) moves run `run` out
/// of `state` or gives TA an attempt or takes the run back to work.
async fn stays(world: &World, run: &str, ta: &str, state: &str) -> R {
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        assert_eq!(
            world.query(&format!(
                "SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"
            ))?,
            state
        );
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM attempts WHERE task_id = '{ta}'"
            ))?,
            "0"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        world.query(&format!(
            "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'run.resumed'"
        ))?,
        "0"
    );
    Ok(())
}

/// READY-01's negative for a question: run R parked BLOCKED for its planned TA's question (NEED_DECISION; the
/// revision has no review yet either) is not woken by the review's PASS. The readiness step releases only tasks it
/// blocked itself: TA keeps its question, no task.unblocked, R stays BLOCKED.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_a_review_pass_does_not_wake_a_run_parked_on_a_question() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, Some("NEED_DECISION"), |_, _| String::new()).await?;
    let outcome = async {
        let parked = "BLOCKED [\"NEED_DECISION\"]";
        world
            .until(
                &format!(
                    "SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"
                ),
                parked,
                WAIT,
            )
            .await?;
        world.review_spec(&spec)?;
        stays(&world, &run, &ta, parked).await?;
        assert_eq!(task_state(&world, &ta)?, "BLOCKED NEED_DECISION");
        assert_eq!(
            task_events(&world, &run, "task.unblocked", &ta)?,
            Vec::<Value>::new()
        );
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// READY-01's negative for a budget R cannot enforce (a cost limit with an unknown price: BUDGET_UNENFORCEABLE, the
/// budget's claim): the review's PASS releases TA (decision 8), but R stays BLOCKED for the budget, which the pace
/// keeps claiming, and TA is not dispatched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_a_review_pass_does_not_wake_a_run_blocked_for_its_budget() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, _| {
        format!(
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, price_known) VALUES \
             ('run', '{run}', 'usd', 5, 0);"
        )
    })
    .await?;
    let outcome = async {
        let parked = "BLOCKED [\"BUDGET_UNENFORCEABLE\"]";
        world
            .until(
                &format!("SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"),
                parked,
                WAIT,
            )
            .await?;
        world.review_spec(&spec)?;
        world
            .until(
                &format!(
                    "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'task.unblocked' \
                     AND json_extract(payload_json, '$.task_id') = '{ta}'"
                ),
                "1",
                WAIT,
            )
            .await?;
        stays(&world, &run, &ta, parked).await?;
        assert_eq!(task_state(&world, &ta)?, "READY -");
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// READY-01's negative for a budget stop (its deadline passed): R does not park BLOCKED but ends INCOMPLETE once
/// nothing of it runs (REQ-042 behaviour 6), a state the readiness step does not look at: the review's PASS releases
/// nothing and R stays INCOMPLETE.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_a_review_pass_does_not_wake_a_run_stopped_by_its_budget() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, _| {
        format!("UPDATE runs SET deadline_at = '2000-01-01T00:00:00Z' WHERE run_id = '{run}';")
    })
    .await?;
    let outcome = async {
        let stopped = "INCOMPLETE []";
        world
            .until(
                &format!(
                    "SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"
                ),
                stopped,
                WAIT,
            )
            .await?;
        world.review_spec(&spec)?;
        stays(&world, &run, &ta, stopped).await?;
        assert_eq!(task_state(&world, &ta)?, "BLOCKED READINESS_NOT_MET");
        assert_eq!(
            task_events(&world, &run, "task.unblocked", &ta)?,
            Vec::<Value>::new()
        );
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// READY-01's negative for authentication: R's developer binding is BLOCKED(BLOCKED_AUTH) and its TB BLOCKED for it, so
/// R parks BLOCKED(BLOCKED_AUTH). The review's PASS releases TA (decision 8); the pace finds TA's role vacant, marks TA
/// BLOCKED(BLOCKED_AUTH) (ADR-030 decision 7) and keeps R BLOCKED; TA is not dispatched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_a_review_pass_does_not_wake_a_run_blocked_for_authentication() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, spec| {
        format!(
            "UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' \
             WHERE run_id = '{run}' AND role = 'developer';
             {}",
            blocked_task(run, spec, &format!("{run}-TB"), 2, "BLOCKED_AUTH")
        )
    })
    .await?;
    let outcome = async {
        let parked = "BLOCKED [\"BLOCKED_AUTH\"]";
        world
            .until(
                &format!("SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"),
                parked,
                WAIT,
            )
            .await?;
        world.review_spec(&spec)?;
        world
            .until(
                &format!(
                    "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'task.unblocked' \
                     AND json_extract(payload_json, '$.task_id') = '{ta}'"
                ),
                "1",
                WAIT,
            )
            .await?;
        stays(&world, &run, &ta, parked).await?;
        assert_eq!(task_state(&world, &ta)?, "BLOCKED BLOCKED_AUTH");
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// READY01-R-002 / READY01-F4: a review PASS releases readiness, not an unavailable Commander's outstanding decision.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_low10_review_pass_preserves_commander_unavailable() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, _| {
        format!(
            "UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'AGENT_UNAVAILABLE' \
             WHERE run_id = '{run}' AND role = 'commander'; \
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
             (:p, 'low10-critical', '{run}', 'issue.opened', \
             json_object('issue_id','low10-I1','severity','critical','fingerprint','low10-critical'), \
             '2026-12-07T00:00:00Z');"
        )
    }).await?;
    let outcome = async {
        let parked = "BLOCKED [\"COMMANDER_UNAVAILABLE\"]";
        world.until(&format!("SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"), parked, WAIT).await?;
        world.review_spec(&spec)?;
        world.until(&format!("SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'task.unblocked' AND json_extract(payload_json, '$.task_id') = '{ta}'"), "1", WAIT).await?;
        stays(&world, &run, &ta, parked).await?;
        assert_eq!(task_state(&world, &ta)?, "READY -");
        Ok::<_, Box<dyn std::error::Error>>(())
    }.await;
    host.shutdown().await;
    outcome
}

/// READY01-R-002 / READY01-F4: a review PASS cannot make a role with missing capabilities dispatchable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_031_04_low10_review_pass_preserves_blocked_capability() -> R {
    let world = World::new()?;
    let (run, ta, spec, host) = parked(&world, None, |run, spec| {
        format!(
            "UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_CAPABILITY' \
             WHERE run_id = '{run}' AND role = 'developer'; {}",
            blocked_task(run, spec, &format!("{run}-TB"), 2, "BLOCKED_CAPABILITY")
        )
    })
    .await?;
    let outcome = async {
        let parked = "BLOCKED [\"BLOCKED_CAPABILITY\"]";
        world.until(&format!("SELECT state || ' ' || blocked_reasons_json FROM runs WHERE run_id = '{run}'"), parked, WAIT).await?;
        world.review_spec(&spec)?;
        world.until(&format!("SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'task.unblocked' AND json_extract(payload_json, '$.task_id') = '{ta}'"), "1", WAIT).await?;
        stays(&world, &run, &ta, parked).await?;
        assert_eq!(task_state(&world, &ta)?, "BLOCKED BLOCKED_CAPABILITY");
        Ok::<_, Box<dyn std::error::Error>>(())
    }.await;
    host.shutdown().await;
    outcome
}
