//! M4-T04 gaps A (T04GA-R-300, T04GA-R-301; DC-T04-GAPS R52, R54): getRun says which change of mode waits. The host's rule,
//! written here a second time over the events that the test committed: the last `run.mode_change_pending` after the last
//! `run.mode_changed`, and nothing in a Run that has ended.
use super::*;

/// The five facts of the small history (BUILD at its start), by kind and target.
const FACTS: [(ProducedEventKind, &str); 5] = [
    (ProducedEventKind::RunModeChangePending, "PLAN"),
    (ProducedEventKind::RunModeChangePending, "AUTO"),
    (ProducedEventKind::RunModeChanged, "AUTO"),
    (ProducedEventKind::RunModeChangePending, "BUILD"),
    (ProducedEventKind::RunModeChanged, "BUILD"),
];

/// Every order of `0..n`.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    orders(n - 1)
        .into_iter()
        .flat_map(|short| {
            (0..n).map(move |at| {
                let mut order = short.clone();
                order.insert(at, n - 1);
                order
            })
        })
        .collect()
}

/// What waits after `committed`, oldest first.
fn waits(committed: &[(i64, usize)]) -> Value {
    let changed = |fact: usize| FACTS[fact].0 == ProducedEventKind::RunModeChanged;
    match committed.last() {
        Some(&(seq, fact)) if !changed(fact) => json!({"to": FACTS[fact].1, "seq": seq}),
        _ => Value::Null,
    }
}

/// Runs of another project: the host's own loops leave them alone, so nothing but the test writes their events.
fn runs_of_another_project(db: &Path, runs: &[String]) -> R {
    let mut sql = "INSERT INTO projects(project_id,repo_path,created_at) \
         VALUES('mode-other','/fixture/mode-other','2026-12-30T00:00:00Z');"
        .to_owned();
    for run in runs {
        sql.push_str(&format!(
            "INSERT INTO runs(run_id,project_id,state,mode,created_at) \
             VALUES('{run}','mode-other','RUNNING','BUILD','2026-12-30T00:00:00Z');"
        ));
    }
    seed_sql(db, &sql)
}

async fn commit(host: &Host, run: &str, fact: usize, nth: usize) -> R<i64> {
    let (kind, to) = FACTS[fact];
    let done = host
        .store()
        .commit(Commit {
            events: vec![NewEvent {
                project_id: "mode-other".to_owned(),
                run_id: Some(run.to_owned()),
                event_id: format!("{run}/{nth}"),
                kind,
                payload: json!({"from": "BUILD", "to": to, "command_id": format!("{run}-{nth}")}),
                intent: Intent::Progress,
            }],
            ..Commit::default()
        })
        .await?;
    Ok(done.event_seqs[0])
}

async fn shown(host: &Host, run: &str) -> R<(i64, Option<Value>)> {
    let body = get(host, &format!("/v1/runs/{run}")).await?;
    assert_eq!(body.status, 200, "{run}");
    let body = body.json()?;
    let projection = body["projection"].as_object().ok_or("no projection")?;
    let h = body["watermark"].as_i64().ok_or("no watermark")?;
    Ok((h, projection.get("mode_pending").cloned()))
}

/// AC-010-02, R54 (1): in every order of the small history, at each H, getRun's `mode_pending` is there and is what the rule
/// says of the events up to that H. A second Run's events in between are not of this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_010_02_mode_pending_is_the_rule_at_every_h_in_every_order() -> R {
    let dir = tempfile::Builder::new().prefix("m4t04-mode-").tempdir()?;
    let host = start_host(dir.path()).await?;
    let outcome = async {
        let orders = orders(FACTS.len());
        assert_eq!(orders.len(), 120);
        let mut runs: Vec<_> = (0..orders.len())
            .map(|n| format!("mode-order-{n}"))
            .collect();
        runs.push("mode-beside".to_owned());
        runs_of_another_project(&dir.path().join(".hoh/state.db"), &runs)?;
        let (mut wrong, mut judged) = (Vec::new(), 0);
        for (order, run) in orders.iter().zip(&runs) {
            let mut committed = Vec::new();
            for step in 0..=order.len() {
                if step > 0 {
                    let fact = order[step - 1];
                    committed.push((commit(&host, run, fact, step).await?, fact));
                    if step == 3 {
                        commit(&host, "mode-beside", fact, judged).await?;
                    }
                }
                let (h, pending) = shown(&host, run).await?;
                let is = waits(&committed);
                assert!(committed.iter().all(|(seq, _)| *seq <= h));
                if pending.as_ref() != Some(&is) {
                    wrong.push(format!(
                        "order {order:?}, {step} committed, H{h}: {pending:?}, not {is}"
                    ));
                }
                judged += 1;
            }
        }
        assert!(
            wrong.is_empty(),
            "{} of {judged} answers:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(8)].join("\n")
        );
        eprintln!("mode_pending: {judged} answers, {} orders", orders.len());
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// R52: a change that can take effect no more does not wait. `modes::step` leaves a Run that has ended alone, so in
/// COMPLETED, FAILED and CANCELLED it is null; an INCOMPLETE Run can be resumed, and its change waits on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_010_02_mode_pending_is_null_once_the_run_has_ended() -> R {
    const STATES: [(&str, bool); 15] = [
        ("CREATED", true),
        ("DISCOVERING", true),
        ("SPECIFYING", true),
        ("READY", true),
        ("RUNNING", true),
        ("VERIFYING", true),
        ("PAUSE_REQUESTED", true),
        ("PAUSED", true),
        ("WAITING_EXTERNAL", true),
        ("BLOCKED", true),
        ("CANCEL_REQUESTED", true),
        ("INCOMPLETE", true),
        ("CANCELLED", false),
        ("FAILED", false),
        ("COMPLETED", false),
    ];
    let dir = tempfile::Builder::new().prefix("m4t04-mode-").tempdir()?;
    let host = start_host(dir.path()).await?;
    let outcome = async {
        let runs: Vec<_> = STATES
            .iter()
            .map(|(state, _)| format!("mode-{state}"))
            .collect();
        let db = dir.path().join(".hoh/state.db");
        runs_of_another_project(&db, &runs)?;
        for ((state, waits), run) in STATES.iter().zip(&runs) {
            let seq = commit(&host, run, 0, 1).await?;
            seed_sql(
                &db,
                &format!(
                    "UPDATE runs SET state='{state}' WHERE run_id='{run}' AND '{state}'<>'BLOCKED';
                     UPDATE runs SET state='{state}', blocked_reason='BLOCKED_AUTH', \
                       blocked_reasons_json='[\"BLOCKED_AUTH\"]' WHERE run_id='{run}' AND '{state}'='BLOCKED';"
                ),
            )?;
            let is = if *waits {
                json!({"to": "PLAN", "seq": seq})
            } else {
                Value::Null
            };
            assert_eq!(shown(&host, run).await?.1, Some(is), "{state}");
        }
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}
