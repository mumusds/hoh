//! DC-M4T02S3a / M4T02S3-200, DC-M4T02S3b / M4T02S3-300: behavioural one-H proof, product +
//! synthetic SQL fixture. Every barrier write changes the answer at the SAME H, and the read
//! connection's statement trace shows every named read inside the one read transaction H opened
//! (CR046I-100, CR046I-300: DC-CR046c, DC-CR046d; CR-047).
use super::s3_projection_ui::{s3_candidate_events, s3_seed_candidate_tasks};
use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{
    Change, DebugGetRunTrace, DebugUiProjectionReadPoint, Entity, StateCas,
    debug_install_ui_projection_read_barrier_at, debug_install_ui_projection_read_barrier_each,
    debug_observe_get_run_trace, debug_registered_sql,
};
use std::sync::{Arc, Mutex, mpsc};

/// How a read's input behaves while H stays fixed (DC-M4T02S3b Part 1 item 1).
enum Input {
    /// The value can change at the same H. The text names the barrier write that changes it.
    Mutable(&'static str),
    /// Append-only events with seq <= H, or rows that never change once a generation covers H.
    Immutable(&'static str),
}

/// One read of the getRun transaction, in execution order from the H read to the last
/// projection.ui read, callees included. Made by reading the code; the anchor test below keeps
/// it in step with the source, and the scratch mutant generator splits before every `at`.
struct Read {
    key: &'static str,
    file: &'static str,
    /// Unique source text the read starts at.
    at: &'static str,
    stmt: &'static str,
    rows: &'static str,
    input: Input,
}

const INVENTORY: &[Read] = &[
    Read {
        key: "H",
        file: "commands.rs",
        at: "    let read = (|| {\n        let watermark = max_seq(conn)?;\n",
        stmt: "max_seq",
        rows: "events: max(seq), fixes H (first read of the transaction)",
        input: Input::Mutable("not a key: every later read is bounded by this H"),
    },
    Read {
        key: "team_revision",
        file: "team.rs",
        at: "    let latest: Option<(i64, String)> = conn\n",
        stmt: "team::view inline SQL",
        rows: "team_revisions(project_id, state='APPLIED'): revision, config_json, newest first",
        input: Input::Mutable("insert an APPLIED revision 1"),
    },
    Read {
        key: "index_status",
        file: "ui_projection.rs",
        at: "    let max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;\n",
        stmt: "Watermark",
        rows: "events: max(seq), only the check H == max of the read snapshot (CR046-012)",
        input: Input::Mutable("events appended after H; the answer only needs H == max"),
    },
    Read {
        key: "spec",
        file: "ui_projection.rs",
        at: "    let spec = read_spec(conn, run_id, stats)?;\n",
        stmt: "UiRunSpec",
        rows: "runs(run_id).spec_id joined to specs(spec_id): spec_id, revision, sha256; no H bound",
        input: Input::Mutable("bind spec-b (revision 2) to the run: UPDATE runs.spec_id"),
    },
    Read {
        key: "index_status",
        file: "ui_projection.rs",
        at: "    let mut serving = super::ui::status_counted(conn, stats)?;\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations(active=1, index_ready=1, access_version=5): generation G, \
               indexed_through, target_watermark, index_ready; G also selects the fact rows that \
               baseline, run_baseline and last_activity read (CR-046)",
        input: Input::Mutable("commit after H (indexed_through advances), then deactivate G"),
    },
    Read {
        key: "baseline",
        file: "ui_projection.rs",
        at: "    let found: Option<BaselineFactRow> = stats.registered_row_optional(\n",
        stmt: "UiProjectBaselineAtH",
        rows: "ui_project_baseline_facts(generation=G, project_id, seq<=H): run_id, candidate_id, \
               git_commit, accepted_seq; runs.state and candidates.state are not read (CR-046 D3)",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let raw: Option<String> = stats.registered_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let tested_raw: Option<String> = stats.registered_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline/commands, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let unsettled: Option<i64> = stats.registered_row_optional(\n",
        stmt: "UiRunBaselineUnsettledAtH",
        rows: "ui_run_baseline_process_facts(generation=G, run_id, seq<=H): unsettled_count",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "            let asked: Option<String> = stats.registered_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline_tests/question, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
    },
    Read {
        key: "last_activity",
        file: "ui_projection.rs",
        at: "    let latest: Option<(i64, String, String, String)> = stats.registered_row_optional(\n",
        stmt: "UiRunLastActivityAtH",
        rows: "ui_run_last_activity_facts(generation=G, run_id, current=1, seq<=H) joined to \
               events(seq): seq, kind, payload_json, created_at",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let current_max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;\n",
        stmt: "Watermark",
        rows: "events: max(seq), only the bound check H <= max",
        input: Input::Mutable("events appended after H; the answer only needs H <= max"),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let serving = super::ui::status_counted(conn, stats)?;\n    stats.rows_read += usize::from(serving.generation != 0);\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations active ready v5: generation G, indexed_through, index_ready",
        input: Input::Mutable("deactivate G: a reader that sees it answers Busy (503)"),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let winner: Option<Option<String>> = stats.registered_row_optional(\n",
        stmt: "TaskWinnerAtH",
        rows: "ui_run_winner_facts(generation=G, run_id, seq<=H): task_id",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let state: Option<String> = stats.registered_row_optional(\n",
        stmt: "TaskStateAtH",
        rows: "ui_task_facts(generation=G, task_id, seq<=H): state",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let task: Option<(String, TaskMeta)> =\n",
        stmt: "ImmutableTaskMeta",
        rows: "tasks(task_id): run_id, role, writer, kind, created_seq (birth columns only)",
        input: Input::Immutable("birth columns are written once; tasks.state is not read"),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let serving = super::ui::status_counted(conn, stats)?;\n    if !serving.index_ready || serving.indexed_through < watermark {\n        return Err(PersistError::Busy(\"index_rebuilding\".to_owned()));\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations active ready v5, re-read for the phase",
        input: Input::Mutable("deactivate G: a reader that sees it answers Busy (503)"),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let work: Option<String> = stats.registered_row_optional(\n",
        stmt: "TaskWorkOf",
        rows: "ui_event_index(generation=G, task_id, kind=spec_review.opened, seq<=H) joined to events",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let rework: Option<i64> = stats.registered_row_optional(\n",
        stmt: "TaskRework",
        rows: "ui_event_index(generation=G, task_id, kind=task.rework, seq<=H) joined to events",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
    },
];

// input_states reads nothing: read_in_tx builds {run_id, watermark: H, limit: 100, cursor: null}.

fn persistence_source(file: &str) -> R<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../hoh-core/src/persistence")
        .join(file);
    Ok(std::fs::read_to_string(path)?)
}

fn between<'a>(text: &'a str, from: &str, to: &str) -> R<&'a str> {
    let start = text.find(from).ok_or_else(|| format!("missing {from}"))?;
    let rest = &text[start..];
    let end = rest
        .find(to)
        .ok_or_else(|| format!("missing {to} after {from}"))?;
    Ok(&rest[..end])
}

#[test]
fn s3_m4t02s3_300_inventory_names_every_registered_ui_read() -> R {
    // Each anchor is a real read, unique in its file, in execution order within the file.
    let mut last: Option<(&str, usize)> = None;
    for read in INVENTORY {
        let source = persistence_source(read.file)?;
        assert_eq!(
            source.matches(read.at).count(),
            1,
            "{} {}: {:?}",
            read.key,
            read.file,
            read.at
        );
        let at = source.find(read.at).ok_or("anchor")?;
        if let Some((file, previous)) = last
            && file == read.file
        {
            assert!(
                previous < at,
                "{} {}: out of execution order",
                read.key,
                read.file
            );
        }
        last = Some((read.file, at));
        match read.input {
            Input::Mutable(why) | Input::Immutable(why) => {
                assert!(
                    !why.is_empty() && !read.rows.is_empty(),
                    "{}: say what is read and why",
                    read.key
                );
            }
        }
    }
    // Completeness: every registered statement the projection.ui assembly and its callees use
    // is in the inventory (team::view's inline SQL and max_seq are listed by name).
    let ui_projection = persistence_source("ui_projection.rs")?;
    let ui_task = persistence_source("ui_task.rs")?;
    let ui = persistence_source("ui.rs")?;
    let bodies = [
        between(
            &ui_projection,
            "pub(super) fn read_in_tx(",
            "#[cfg(debug_assertions)]\nmod debug_barrier",
        )?,
        between(
            &ui_task,
            "fn ui_task_in_counted(",
            "#[cfg(test)]\nfn task_phase(",
        )?,
        between(&ui, "pub(super) fn status_counted(", "fn exact_one(")?,
    ];
    let used: BTreeSet<&str> = bodies
        .iter()
        .flat_map(|body| body.split("StmtId::").skip(1))
        .map(|tail| {
            tail.split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("")
        })
        .collect();
    let listed: BTreeSet<&str> = INVENTORY.iter().map(|read| read.stmt).collect();
    let missing: Vec<_> = used.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "registered reads missing from the inventory: {missing:?}"
    );
    Ok(())
}

// Dropping this on either success or error unblocks the reader before joining it.
struct ReleaseRead(Option<mpsc::Sender<()>>);
impl Drop for ReleaseRead {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

fn sql_json(db: &Path, sql: &str) -> R<Value> {
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg("import json,sqlite3,sys\nc=sqlite3.connect(sys.argv[1],timeout=10.0)\nprint(json.dumps(c.execute(sys.argv[2]).fetchall()))\nc.close()\n")
        .arg(db)
        .arg(sql)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "sql_json failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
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

fn event(
    host: &Host,
    run: &str,
    event_id: String,
    kind: ProducedEventKind,
    payload: Value,
) -> NewEvent {
    NewEvent {
        project_id: host.project_id.clone(),
        run_id: Some(run.to_owned()),
        event_id,
        kind,
        payload,
        intent: Intent::Progress,
    }
}

const SPEC_A: &str = "s3fix3-spec-a";
const SPEC_B: &str = "s3fix3-spec-b";
const CAND_DONE: &str = "s3fix3-cand-done";
const CAND_LIVE: &str = "s3fix3-cand-live";
const TASK: &str = "s3fix3-task";

/// The one-H fixture at H: every key of projection.ui has a value read through all of its reads.
struct OneH {
    run: String,
    live: String,
    h: i64,
    generation: i64,
    expected: Value,
}

async fn one_h_fixture(host: &Host, db: &Path) -> R<OneH> {
    let run = start_run_cmd(host, "s3fix3-current", "one-H fixture").await?;
    let done = start_run_cmd(host, "s3fix3-done", "COMPLETED at H, candidate ACCEPTED").await?;
    let live = start_run_cmd(host, "s3fix3-live", "accepted before H, completes after H").await?;
    let (sha_a, sha) = ("a".repeat(64), "f".repeat(64));
    let (commit_done, commit_live, head) = ("d".repeat(40), "e".repeat(40), "c".repeat(40));
    // The fixture at H: every key has a value read through all of its reads.
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_A}','{project}','{sha_a}',1);
         UPDATE runs SET spec_id='{SPEC_A}',state='RUNNING' WHERE run_id='{run}';
         UPDATE runs SET state='COMPLETED' WHERE run_id='{done}';
         UPDATE runs SET state='RUNNING' WHERE run_id='{live}';
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_DONE}','{done}','{commit_done}','{commit_done}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-11-30T00:00:00Z');
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_LIVE}','{live}','{commit_live}','{commit_live}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-11-30T00:00:01Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
           VALUES('{TASK}','{run}','{SPEC_A}','RUNNING','developer',1,1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at)
           VALUES('s3fix3-att','{TASK}','RUNNING',1,1,1,'2026-11-30T01:00:00Z');",
        project = host.project_id
    ))?;
    // CR-046 D3: the baseline at H comes from the events the writer commits with these rows:
    // frozen, round opened, accepted and the done run's run.result COMPLETED (Touch below).
    for (r, c) in [(&done, CAND_DONE), (&live, CAND_LIVE)] {
        s3_seed_candidate_tasks(db, r, c, SPEC_A)?;
    }
    let done_revision = sql_json(
        db,
        &format!("SELECT revision FROM runs WHERE run_id='{done}'"),
    )?[0][0]
        .as_i64()
        .ok_or("done revision")?;
    let process = child_id(&run, "baseline/process/0/s3fix3");
    let events = s3_candidate_events(host, &done, CAND_DONE).into_iter().chain(s3_candidate_events(host, &live, CAND_LIVE)).chain([
        event(host, &done, child_id(CAND_DONE, "accepted"), ProducedEventKind::CandidateAccepted,
            json!({"candidate_id": CAND_DONE, "git_commit": commit_done})),
        event(host, &live, child_id(CAND_LIVE, "accepted"), ProducedEventKind::CandidateAccepted,
            json!({"candidate_id": CAND_LIVE, "git_commit": commit_live})),
        event(host, &run, child_id(&run, "baseline"), ProducedEventKind::RunBaseline,
            json!({"run_id": run, "head": head, "dirty": [], "untracked": []})),
        event(host, &run, process.clone(), ProducedEventKind::RunBaselineProcess,
            json!({"run_id": run, "index": 0, "nonce": "s3fix3", "command": "cargo test"})),
        event(host, &run, child_id(&process, "ended"), ProducedEventKind::RunBaselineProcessEnded,
            json!({"run_id": run, "process": process, "exit_code": 0})),
        event(host, &run, format!("{TASK}/created"), ProducedEventKind::PlanImported,
            json!({"run_id": run, "tasks": [{"task_id": TASK, "title": "one-H", "state": "RUNNING", "role": "developer", "writer": true}]})),
        event(host, &run, "s3fix3-att/running".to_owned(), ProducedEventKind::AttemptMoved,
            json!({"attempt_id": "s3fix3-att", "task_id": TASK, "from": "STARTING", "to": "RUNNING", "role": "developer", "role_epoch": 1})),
        // CR-046: last_activity reads G's facts, so it has a value at H that rebuilding hides.
        event(host, &run, "s3fix3-activity-at-h".to_owned(), ProducedEventKind::PublicActivity,
            json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": "planning", "current": true})),
    ]).collect();
    let cas = vec![StateCas {
        id: done.clone(),
        expected_revision: done_revision,
        change: Change::Touch(Entity::Run),
    }];
    host.store()
        .commit(Commit {
            cas,
            events,
            ..Commit::default()
        })
        .await?;
    let ready = host.store().ui_backfill().await?;
    assert!(ready.index_ready);
    let h = *host.store().watermark().borrow();
    assert_eq!(ready.indexed_through, h);
    let done_seq = sql_json(
        db,
        &format!(
            "SELECT seq FROM events WHERE event_id='{}'",
            child_id(CAND_DONE, "accepted")
        ),
    )?[0][0]
        .clone();
    let activity = sql_json(
        db,
        "SELECT seq,created_at FROM events WHERE event_id='s3fix3-activity-at-h'",
    )?[0]
        .clone();
    // Independent oracle: the answer at H built from the fixture above, never from
    // getRun/read_in_tx. phase "implement": a writer developer's work task without rework
    // (skills::phase); baseline_complete: its one process ended and no tests were asked.
    let expected = json!({
        "spec": {"id": SPEC_A, "revision": 1, "sha256": sha_a},
        "baseline": {"commit": commit_done, "source": format!("run:{done}/candidate:{CAND_DONE}/seq:{done_seq}")},
        "run_baseline": {"run_id": run, "head": head, "dirty": [], "untracked": [], "baseline_complete": true, "baseline_tests": null},
        "task": {"task_id": TASK, "phase": "implement"},
        "last_activity": {"seq": activity[0], "kind": "public.activity", "activity": "planning", "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "session_id": null, "observed_at": activity[1]},
        "input_states": [{"run_id": run, "watermark": h, "limit": 100, "cursor": null}],
        "team_revision": 0,
        "index_status": {"state": "ready", "generation": ready.generation, "indexed_through": h}
    });
    Ok(OneH {
        run,
        live,
        h,
        generation: ready.generation,
        expected,
    })
}

async fn at_point(point: DebugUiProjectionReadPoint) -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix3-one-h-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let OneH { run, live, h, generation, expected } = one_h_fixture(&host, &db).await?;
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
        // CR046I-300: every statement the getRun's read connection runs, as SQLite reported it
        // (a runtime observation of the execution stream, not the source text or a sample).
        let traced = debug_observe_get_run_trace(run.clone());
        let path = format!("/v1/runs/{run}");
        let reader = get(&host, &path);
        let writer = async {
            let release = ReleaseRead(Some(release_tx));
            tokio::time::timeout(Duration::from_secs(20), entered_rx).await??;
            // A second connection changes the mutable state every later read joins (inventory
            // above); no event at or below H is edited and no answer comes from a mock reader.
            let live_revision = sql_json(&db, &format!("SELECT revision FROM runs WHERE run_id='{live}'"))?[0][0].as_i64().ok_or("live revision")?;
            same_h_writer(&db, &host.project_id, &run, &live)?;
            // Events after H for the immutable keys; the host's real commit path also advances
            // the serving generation's indexed_through past H.
            let events = vec![
                event(&host, &run, "s3fix3-activity".to_owned(), ProducedEventKind::PublicActivity,
                    json!({"run_id": run, "role": "developer", "role_epoch": 1, "activity": "working", "current": true})),
                event(&host, &run, child_id(&run, "baseline/commands"), ProducedEventKind::RunBaselineTests,
                    json!({"run_id": run, "commands": [{"command": "cargo test", "incomplete": true}]})),
                event(&host, &run, "s3fix3-team".to_owned(), ProducedEventKind::TeamConfigured,
                    json!({"team_revision": 1})),
            ];
            // The live run turns COMPLETED after H through the writer's own run.result, so the
            // baseline of every later H names it (CR-046 D3); getRun at H must not see it.
            let cas = vec![StateCas { id: live.clone(), expected_revision: live_revision, change: Change::Touch(Entity::Run) }];
            host.store().commit(Commit { cas, events, ..Commit::default() }).await?;
            // Deactivating the serving generation is the first statement of a rebuild's
            // activation; getRun at H must stay 200 with the ready answer.
            deactivate_serving(&db, generation)?;
            same_h_self_check(&host, &db, &run, h, &expected)?;
            drop(release);
            R::Ok(())
        };
        let (reply, wrote) = tokio::join!(reader, writer);
        drop(barrier);
        let traces = traced.take();
        drop(traced);
        wrote?;
        let reply = reply?;
        if reply.status != 200 { return Err(format!("HTTP {}: {:?}", reply.status, String::from_utf8_lossy(&reply.body)).into()); }
        let body = reply.json()?;
        let ownership = one_read_transaction(&traces);
        // Verify the writer actually changed EVERY key's answer in a subsequent snapshot.
        let after = get(&host, &path).await?;
        assert_eq!(after.status, 200);
        let after = after.json()?;
        assert!(after["watermark"].as_i64().ok_or("new snapshot watermark")? > h);
        for (key, value) in expected.as_object().ok_or("fixture UI object")? {
            assert_ne!(&after["projection"]["ui"][key], value, "fixture must change {key} at {point:?}: {after}");
        }
        let mut failures = Vec::new();
        if body["watermark"] != h || body["projection"]["ui"] != expected {
            failures.push(format!("expected H={h} ui={expected}; observed H={} ui={}", body["watermark"], body["projection"]["ui"]));
        }
        if let Err(error) = ownership {
            failures.push(error);
        }
        if failures.is_empty() { Ok(()) } else { Err(failures.join("; ").into()) }
    }.await;
    host.shutdown().await;
    outcome
}

/// The H read's SQL (commands.rs `max_seq`) and team_revision's (team.rs `team::view`), as the
/// statement trace reports them; the anchor test keeps them in step with the source.
const H_SQL: &str = "SELECT coalesce(max(seq), 0) FROM events";
const TEAM_REVISION_SQL: &str = "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' ORDER BY revision DESC LIMIT 1";

/// A traced statement as compared: whitespace collapsed, a trailing `;` dropped (`execute_batch`
/// reports `COMMIT;` for the first statement of `COMMIT; BEGIN`).
fn normalised(sql: &str) -> String {
    let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_end_matches(';').trim_end().to_owned()
}

fn first_keyword(sql: &str) -> String {
    sql.split(|c: char| !c.is_ascii_alphabetic())
        .find(|word| !word.is_empty())
        .unwrap_or("")
        .to_ascii_uppercase()
}

/// The text a named read of the inventory runs: H and team_revision are inline SQL, the others
/// registered statements.
fn inventory_sql(read: &Read) -> Result<String, String> {
    match read.stmt {
        "max_seq" => Ok(H_SQL.to_owned()),
        "team::view inline SQL" => Ok(TEAM_REVISION_SQL.to_owned()),
        name => debug_registered_sql(name)
            .map(|sql| normalised(&sql))
            .ok_or_else(|| format!("{name}: not a registered statement")),
    }
}

/// CR046I-300 (DC-CR046c, DC-CR046d item 2): the statement trace of the one getRun on its read
/// connection, from just before its read transaction began until just after it ended.
/// - exactly one transaction: the first statement is `BEGIN`, the last ends it (`COMMIT`, `END`
///   or `ROLLBACK`), and no other statement is transaction control;
/// - the H read is the first statement inside it;
/// - every other statement inside it is a read: it starts with `SELECT` (or a `WITH` without a
///   write), so no `PRAGMA`/`ATTACH`/`DETACH`/`VACUUM`, no `SAVEPOINT`/`RELEASE` and no write;
/// - every named read of the inventory runs inside it, in inventory order (registered text);
///   other getRun SELECTs may come in between;
/// - every registered statement prepared during the getRun was prepared, and so runs, on this
///   connection: a named read that also runs on another connection is not in this trace.
fn one_read_transaction(traces: &[DebugGetRunTrace]) -> Result<(), String> {
    let [trace] = traces else {
        return Err(format!(
            "expected one observed getRun, got {}",
            traces.len()
        ));
    };
    let statements: Vec<String> = trace.statements.iter().map(|s| normalised(s)).collect();
    let mut wrong = Vec::new();
    let control = |sql: &str| {
        matches!(
            first_keyword(sql).as_str(),
            "BEGIN" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE"
        )
    };
    let controls: Vec<(usize, &String)> = statements
        .iter()
        .enumerate()
        .filter(|(_, sql)| control(sql))
        .collect();
    let ends = statements.last().map(|sql| first_keyword(sql));
    if statements.len() < 3
        || first_keyword(&statements[0]) != "BEGIN"
        || !matches!(ends.as_deref(), Some("COMMIT" | "END" | "ROLLBACK"))
        || controls.len() != 2
    {
        wrong.push(format!(
            "not exactly one read transaction: transaction control {controls:?} in {} statements",
            statements.len()
        ));
    }
    let inner = statements
        .get(1..statements.len().saturating_sub(1))
        .unwrap_or(&[]);
    if inner.first().map(String::as_str) != Some(H_SQL) {
        wrong.push(format!(
            "the first statement inside the transaction is not H: {:?}",
            inner.first()
        ));
    }
    for sql in inner {
        let keyword = first_keyword(sql);
        let write = sql.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
            matches!(
                word.to_ascii_uppercase().as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "REPLACE"
            )
        });
        if !(keyword == "SELECT" || (keyword == "WITH" && !write)) {
            wrong.push(format!("not a read inside the transaction: {sql}"));
        }
    }
    let mut at = 0;
    for read in INVENTORY {
        let sql = inventory_sql(read)?;
        match inner[at..].iter().position(|statement| *statement == sql) {
            Some(found) => at += found + 1,
            None => wrong.push(format!(
                "{} {} does not run inside the transaction after the reads before it",
                read.key, read.stmt
            )),
        }
    }
    let registered: Vec<&str> = INVENTORY
        .iter()
        .filter(|read| debug_registered_sql(read.stmt).is_some())
        .map(|read| read.stmt)
        .collect();
    let prepared: Vec<&str> = trace
        .prepared
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let mut from = 0;
    for name in &registered {
        match prepared[from..].iter().position(|seen| seen == name) {
            Some(found) => from += found + 1,
            None => wrong.push(format!("{name} was not prepared during the getRun")),
        }
    }
    for (name, connection) in &trace.prepared {
        if *connection != trace.connection {
            wrong.push(format!(
                "{name} prepared on connection {connection:#x}, not the traced {:#x}",
                trace.connection
            ));
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!("trace: {}", wrong.join("; ")))
    }
}

/// The same-H changes of the inventory's mutable inputs, committed by a second connection.
fn same_h_writer(db: &Path, project: &str, run: &str, live: &str) -> R {
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_B}','{project}','{sha_b}',2);
         UPDATE runs SET spec_id='{SPEC_B}' WHERE run_id='{run}';
         UPDATE runs SET state='COMPLETED' WHERE run_id='{live}';
         UPDATE candidates SET state='INVALID' WHERE candidate_id='{CAND_DONE}';
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,state,created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' AND revision=0;",
        sha_b = "b".repeat(64)
    ))
}

fn deactivate_serving(db: &Path, generation: i64) -> R {
    seed_sql(
        db,
        &format!("UPDATE ui_index_generations SET active=0 WHERE generation={generation};"),
    )
}

/// DC-M4T02S3b Part 1 item 3: after the barrier write, each mutable key re-read directly at the
/// SAME H outside the getRun transaction must differ from the fixture answer at H.
fn same_h_self_check(host: &Host, db: &Path, run: &str, h: i64, expected: &Value) -> R {
    let mut unchanged = Vec::new();
    let spec = sql_json(
        db,
        &format!(
            "SELECT s.spec_id,s.revision,s.sha256 FROM runs r JOIN specs s ON s.spec_id=r.spec_id WHERE r.run_id='{run}'"
        ),
    )?;
    let spec_at_h = spec
        .get(0)
        .map(|r| json!({"id": r[0], "revision": r[1], "sha256": r[2]}))
        .unwrap_or(Value::Null);
    if spec_at_h == expected["spec"] {
        unchanged.push(format!("spec {spec_at_h}"));
    }
    // The product's own index read at the same H, in a fresh read transaction. CR-046: the
    // serving generation G is the one mutable input of baseline, run_baseline and
    // last_activity; their rows of G at seq <= H never change, and without a serving G
    // getRun answers rebuilding (baseline commit and source null, run_baseline null).
    let reader = host.store().reader()?;
    let serving = reader.ui_serving_index_status(h)?;
    let baseline_at_h = if serving.index_ready {
        let fact = sql_json(db, &format!(
            "SELECT git_commit,'run:'||run_id||'/candidate:'||candidate_id||'/seq:'||accepted_seq FROM ui_project_baseline_facts
              WHERE generation={g} AND project_id='{project}' AND seq<={h} ORDER BY seq DESC LIMIT 1",
            g = serving.generation, project = host.project_id))?;
        fact.get(0)
            .map(|r| json!({"commit": r[0], "source": r[1]}))
            .unwrap_or(json!({"commit": null, "source": null}))
    } else {
        json!({"commit": null, "source": null})
    };
    if baseline_at_h == expected["baseline"] {
        unchanged.push(format!("baseline {baseline_at_h}"));
    }
    if serving.index_ready {
        unchanged.push("run_baseline, last_activity: G still serves H".to_owned());
    }
    let team = sql_json(
        db,
        &format!(
            "SELECT revision FROM team_revisions WHERE project_id='{}' AND state='APPLIED' ORDER BY revision DESC LIMIT 1",
            host.project_id
        ),
    )?;
    let team_at_h = team.get(0).map_or(json!(0), |r| r[0].clone());
    if team_at_h == expected["team_revision"] {
        unchanged.push(format!("team_revision {team_at_h}"));
    }
    let index_at_h = if serving.index_ready {
        json!({"state": "ready", "generation": serving.generation, "indexed_through": serving.indexed_through})
    } else {
        json!({"state": "rebuilding", "generation": null, "indexed_through": null})
    };
    if index_at_h == expected["index_status"] {
        unchanged.push(format!("index_status {index_at_h}"));
    }
    match reader.ui_task(run, h) {
        Ok(task) => {
            if serde_json::to_value(&task)? == expected["task"] {
                unchanged.push(format!("task {task:?}"));
            }
        }
        Err(PersistError::Busy(_)) => {}
        Err(error) => return Err(error.into()),
    }
    // input_states: no read.
    if unchanged.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "self-check: the barrier write leaves these answers at H={h} unchanged: {}",
            unchanged.join("; ")
        )
        .into())
    }
}

// ---------------------------------------------------------------------------------------------
// DC-CR046e (CR046I-400): the one-H property on the output. getRun's whole answer is the
// projection at its H's snapshot. Two debug-only barriers hug the read so that no caller code
// can step between: B-pre (`BeforeBegin`) in `commands::run_projection` immediately before its
// BEGIN, and B-post (`AfterH`) inside the H read (`commands::max_seq`) immediately after the H
// statement returned. At each, this test commits on other connections a write that changes the
// components below. The answer must show all of B-pre's write and none of B-post's: a value
// served from a snapshot taken after H (a second connection, a statement cached on one, a
// second reader, another thread) shows B-post's write; one from a snapshot older than B-pre
// misses B-pre's.
//
// The oracle is the whole response body: it must equal the answer of a quiescent getRun of the
// state right after B-pre's write (taken while the measured getRun waits at B-pre). The
// self-checks show that each write changes each listed component where a misplaced read would
// see it: B-pre's against the answer before it, B-post's in place at the same H (a quiescent
// getRun while the measured one waits at B-post: no event is appended, so its H is the measured
// H), and B-post's appended event in a getRun after it (the H-class components).

/// How a B-post change of a component is seen by a read from a later snapshot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Post {
    /// Changed in place at the same H (no event appended).
    SameH,
    /// Only a later H shows it: B-post's appended event raises max(seq).
    LaterH,
}

/// One response component (a JSON pointer into the getRun body), the inventory read(s) or other
/// getRun read behind it, and what B-pre's and B-post's writes change for it.
struct Component {
    at: &'static str,
    reads: &'static str,
    pre: &'static str,
    post: &'static str,
    seen: Post,
}

const COMPONENTS: &[Component] = &[
    Component {
        at: "/watermark",
        reads: "inventory 1 H (max_seq)",
        pre: "events committed (activity, baseline tests, tracking, the live run's run.result)",
        post: "one event appended after the in-place writes",
        seen: Post::LaterH,
    },
    Component {
        at: "/projection/ui/input_states",
        reads: "none (built from H)",
        pre: "as /watermark",
        post: "as /watermark",
        seen: Post::LaterH,
    },
    Component {
        at: "/projection/ui/index_status",
        reads: "inventory 3 Watermark, 5 ServingGeneration",
        pre: "the commit advances G's indexed_through to the new H",
        post: "G's indexed_through and target_watermark +1000 in place (restored before release)",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/team_revision",
        reads: "inventory 2 team::view (team_revisions)",
        pre: "APPLIED team revision 1",
        post: "APPLIED team revision 2",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/team_revision",
        reads: "inventory 2 team::view (team_revisions)",
        pre: "APPLIED team revision 1",
        post: "APPLIED team revision 2",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/team",
        reads: "team::view (team_revisions, role_bindings)",
        pre: "qa bound (model cr046e-pre, epoch 1)",
        post: "qa rebound (model cr046e-post, epoch 2)",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/active_roles",
        reads: "getRun's active-roles read (tasks, attempts, role_bindings)",
        pre: "the task's role qa, bound at the attempt's epoch",
        post: "the task's role reviewer, unbound",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/spec",
        reads: "inventory 4 UiRunSpec (runs.spec_id, specs)",
        pre: "bind spec-b (revision 2)",
        post: "bind spec-c (revision 3)",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/acceptance",
        reads: "snapshot::view_in (runs, specs, candidates)",
        pre: "a FROZEN candidate of the run; spec-b",
        post: "the candidate VERIFYING; spec-c",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/baseline",
        reads: "inventory 5 ServingGeneration, 6 UiProjectBaselineAtH",
        pre: "the live run's run.result COMPLETED (G's baseline facts name its candidate)",
        post: "G's baseline fact rows' git_commit rewritten in place",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/run_baseline",
        reads: "inventory 7-10 (UiEventPayloadAtH x3, UiRunBaselineUnsettledAtH)",
        pre: "<run>/baseline/commands committed (tests asked)",
        post: "the <run>/baseline event's head rewritten in place; G's process fact unsettled",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/last_activity",
        reads: "inventory 11 UiRunLastActivityAtH",
        pre: "a current public.activity committed",
        post: "that event's activity text rewritten in place",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/ui/task",
        reads: "inventory 12-19 (task reads; ImmutableTaskMeta's role)",
        pre: "the task's role qa (phase verify)",
        post: "the task's role reviewer (phase review)",
        seen: Post::SameH,
    },
    Component {
        at: "/state",
        reads: "the run row (snapshot_rows)",
        pre: "PAUSED",
        post: "WAITING_EXTERNAL",
        seen: Post::SameH,
    },
    Component {
        at: "/revision",
        reads: "the run row",
        pre: "+1",
        post: "+1",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/mode",
        reads: "the run row",
        pre: "AUTO",
        post: "PLAN",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/resume_state",
        reads: "the run row",
        pre: "RUNNING",
        post: "PAUSED",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/blocked_reason",
        reads: "the run row",
        pre: "cr046e-pre",
        post: "cr046e-post",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/label",
        reads: "the run row",
        pre: "as /state",
        post: "as /state",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/result",
        reads: "results::view (runs, specs, requirements, candidates)",
        pre: "PAUSED, spec-b",
        post: "WAITING_EXTERNAL, spec-c",
        seen: Post::SameH,
    },
    Component {
        at: "/projection/degraded_tracking",
        reads: "getRun's attempt.tracking read (events)",
        pre: "an attempt.tracking (proc) event committed",
        post: "its reason rewritten in place",
        seen: Post::SameH,
    },
];

/// The other components of the body; the whole-body oracle compares them too, but the barrier
/// writes are not built to change them (reported, not asserted).
const UNTARGETED: &[&str] = &[
    "/run_id",
    "/projection/questions",
    "/projection/open_questions",
    "/projection/readiness",
    "/projection/trace",
    "/projection/regression",
];

const SPEC_C: &str = "cr046e-spec-c";
const CAND_RUN: &str = "cr046e-cand";

fn body_of(reply: Reply) -> R<Value> {
    if reply.status != 200 {
        return Err(format!(
            "HTTP {}: {:?}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        )
        .into());
    }
    reply.json()
}

fn at<'a>(body: &'a Value, pointer: &str) -> &'a Value {
    body.pointer(pointer).unwrap_or(&Value::Null)
}

/// The JSON pointers of the leaves where `a` and `b` differ.
fn differing(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for key in keys {
                differing(
                    x.get(key).unwrap_or(&Value::Null),
                    y.get(key).unwrap_or(&Value::Null),
                    &format!("{path}/{key}"),
                    out,
                );
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                differing(p, q, &format!("{path}/{i}"), out);
            }
        }
        _ if a != b => out.push(path.to_owned()),
        _ => {}
    }
}

/// B-pre's write: commits through the host's writer (events and the live run's run.result),
/// then changes the run, its task, its team and its acceptance on a second connection.
async fn b_pre_write(host: &Host, db: &Path, f: &OneH) -> R {
    let OneH { run, live, .. } = f;
    seed_sql(
        db,
        &format!("UPDATE runs SET state='COMPLETED' WHERE run_id='{live}';"),
    )?;
    let live_revision = sql_json(
        db,
        &format!("SELECT revision FROM runs WHERE run_id='{live}'"),
    )?[0][0]
        .as_i64()
        .ok_or("live revision")?;
    let events = vec![
        event(
            host,
            run,
            "cr046e-activity-pre".to_owned(),
            ProducedEventKind::PublicActivity,
            json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": "cr046e-pre", "current": true}),
        ),
        event(
            host,
            run,
            child_id(run, "baseline/commands"),
            ProducedEventKind::RunBaselineTests,
            json!({"run_id": run, "commands": [{"command": "cargo test", "incomplete": true}]}),
        ),
        event(
            host,
            run,
            "cr046e-tracking".to_owned(),
            ProducedEventKind::AttemptTracking,
            json!({"attempt_id": "s3fix3-att", "tracking": "proc", "reason": "cr046e-pre"}),
        ),
    ];
    let cas = vec![StateCas {
        id: live.clone(),
        expected_revision: live_revision,
        change: Change::Touch(Entity::Run),
    }];
    host.store()
        .commit(Commit {
            cas,
            events,
            ..Commit::default()
        })
        .await?;
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_B}','{project}','{sha_b}',2);
         UPDATE runs SET spec_id='{SPEC_B}', state='PAUSED', mode='AUTO', resume_state='RUNNING',
           blocked_reason='cr046e-pre', revision=revision+1 WHERE run_id='{run}';
         UPDATE tasks SET role='qa' WHERE task_id='{TASK}';
         INSERT INTO role_bindings(run_id,role,agent,model,role_epoch,config_revision,bound_at)
           VALUES('{run}','qa','codex','cr046e-pre',1,0,'2026-12-01T00:00:00Z')
           ON CONFLICT(run_id,role) DO UPDATE SET model=excluded.model, role_epoch=excluded.role_epoch;
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_RUN}','{run}','{commit}','{commit}','{sha_b}','{sha_b}','{sha_b}','/repo','FROZEN','2026-12-01T00:00:00Z');
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,'APPLIED',created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' ORDER BY revision DESC LIMIT 1;",
        project = host.project_id, sha_b = "b".repeat(64), commit = "7".repeat(40)
    ))
}

/// B-post's in-place write (no event appended, so a later snapshot's H is the measured H).
fn b_post_in_place(host: &Host, db: &Path, f: &OneH, generation: i64) -> R {
    let OneH { run, .. } = f;
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_C}','{project}','{sha_c}',3);
         UPDATE runs SET spec_id='{SPEC_C}', state='WAITING_EXTERNAL', mode='PLAN', resume_state='PAUSED',
           blocked_reason='cr046e-post', revision=revision+1 WHERE run_id='{run}';
         UPDATE tasks SET role='reviewer' WHERE task_id='{TASK}';
         UPDATE role_bindings SET model='cr046e-post', role_epoch=2 WHERE run_id='{run}' AND role='qa';
         UPDATE candidates SET state='VERIFYING' WHERE candidate_id='{CAND_RUN}';
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,'APPLIED',created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' ORDER BY revision DESC LIMIT 1;
         UPDATE ui_index_generations SET target_watermark=target_watermark+1000, indexed_through=indexed_through+1000
           WHERE generation={generation};
         UPDATE ui_project_baseline_facts SET git_commit='{commit}' WHERE generation={generation} AND git_commit IS NOT NULL;
         UPDATE ui_run_baseline_process_facts SET unsettled_count=unsettled_count+1 WHERE generation={generation} AND run_id='{run}';
         UPDATE events SET payload_json=json_set(payload_json,'$.head','{head}') WHERE event_id='{baseline}';
         UPDATE events SET payload_json=json_set(payload_json,'$.activity','cr046e-post') WHERE event_id='cr046e-activity-pre';
         UPDATE events SET payload_json=json_set(payload_json,'$.reason','cr046e-post') WHERE event_id='cr046e-tracking';",
        project = host.project_id, sha_c = "c".repeat(64), commit = "9".repeat(40), head = "8".repeat(40),
        baseline = child_id(run, "baseline")
    ))
}

/// After the same-H answer is taken: G's serving bounds back (the writer's live path keeps
/// working), then one event appended so that any later H differs from the measured one.
async fn b_post_append(host: &Host, db: &Path, f: &OneH, generation: i64) -> R {
    seed_sql(db, &format!(
        "UPDATE ui_index_generations SET indexed_through=indexed_through-1000, target_watermark=target_watermark-1000
           WHERE generation={generation};"
    ))?;
    // The run is not stopped (WAITING_EXTERNAL); a stopped run's progress is refused (hold.rs).
    let events = vec![event(
        host,
        &f.run,
        "cr046e-post-append".to_owned(),
        ProducedEventKind::PublicActivity,
        json!({"run_id": f.run, "role": "developer", "role_epoch": 1, "activity": "cr046e-post", "current": true}),
    )];
    host.store()
        .commit(Commit {
            events,
            ..Commit::default()
        })
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s3_cr046e_hugging_barriers_show_b_pre_and_none_of_b_post() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-cr046e-hug-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = hugging(&host, &db).await;
    host.shutdown().await;
    match &outcome {
        Ok(()) => eprintln!("hug B-pre/B-post: PASS"),
        Err(error) => {
            // One line: which checks failed, then every failure.
            let text = error.to_string();
            let mut checks: Vec<&str> = text
                .lines()
                .map(|line| line.split(':').next().unwrap_or(""))
                .collect();
            checks.dedup();
            eprintln!(
                "hug B-pre/B-post: FAIL [{}] {}",
                checks.join(","),
                text.replace('\n', " | ")
            );
        }
    }
    outcome
}

async fn hugging(host: &Host, db: &Path) -> R {
    let f = one_h_fixture(host, db).await?;
    let path = format!("/v1/runs/{}", f.run);
    let before = body_of(get(host, &path).await?)?;
    assert_eq!(
        before["projection"]["ui"], f.expected,
        "the fixture answer at H"
    );
    // Only the first getRun to reach B-pre is the measured one; B-post is its own H read (the
    // same thread: run_projection is synchronous). The quiescent getRuns pass through.
    let measured: Arc<Mutex<Option<std::thread::ThreadId>>> = Arc::default();
    let (pre_tx, pre_rx) = tokio::sync::oneshot::channel();
    let (post_tx, post_rx) = tokio::sync::oneshot::channel();
    let pre_tx = Mutex::new(Some(pre_tx));
    let post_tx = Mutex::new(Some(post_tx));
    let (pre_release_tx, pre_release_rx) = mpsc::channel::<()>();
    let (post_release_tx, post_release_rx) = mpsc::channel::<()>();
    let pre_release_rx = Mutex::new(pre_release_rx);
    let post_release_rx = Mutex::new(post_release_rx);
    let barrier = debug_install_ui_projection_read_barrier_each(f.run.clone(), move |point| {
        let me = std::thread::current().id();
        let (sender, release) = match point {
            DebugUiProjectionReadPoint::BeforeBegin => {
                let mut first = measured
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if first.is_some() {
                    return;
                }
                *first = Some(me);
                (
                    pre_tx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                    &pre_release_rx,
                )
            }
            DebugUiProjectionReadPoint::AfterH => {
                if *measured
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    != Some(me)
                {
                    return;
                }
                (
                    post_tx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                    &post_release_rx,
                )
            }
            _ => return,
        };
        if let Some(sender) = sender {
            let _ = sender.send(());
            let released = release
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(Duration::from_secs(30));
            assert!(
                released.is_ok(),
                "reader release at {point:?}: {released:?}"
            );
        }
    });
    let reader = get(host, &path);
    let writer = async {
        let release_pre = ReleaseRead(Some(pre_release_tx));
        let release_post = ReleaseRead(Some(post_release_tx));
        tokio::time::timeout(Duration::from_secs(30), pre_rx).await??;
        b_pre_write(host, db, &f).await?;
        // The answer of the state right after B-pre's write, by a quiescent getRun.
        let reference = body_of(get(host, &path).await?)?;
        drop(release_pre);
        tokio::time::timeout(Duration::from_secs(30), post_rx).await??;
        let generation = reference["projection"]["ui"]["index_status"]["generation"]
            .as_i64()
            .ok_or("serving generation")?;
        b_post_in_place(host, db, &f, generation)?;
        // Every in-place component read from a snapshot after B-post, at the measured H.
        let same_h = body_of(get(host, &path).await?)?;
        b_post_append(host, db, &f, generation).await?;
        drop(release_post);
        R::<(Value, Value)>::Ok((reference, same_h))
    };
    let (reply, wrote) = tokio::join!(reader, writer);
    drop(barrier);
    let (reference, same_h) = wrote?;
    let observed = body_of(reply?)?;
    let after = body_of(get(host, &path).await?)?;
    let mut failures = Vec::new();
    // The oracle: the whole body equals the projection of the state after B-pre, before B-post.
    let mut wrong = Vec::new();
    differing(&reference, &observed, "", &mut wrong);
    if !wrong.is_empty() {
        failures.push(format!(
            "oracle: the answer differs from the projection between B-pre and B-post at {wrong:?}: {}",
            wrong.iter().map(|p| format!("{p}: expected {} observed {}", at(&reference, p), at(&observed, p))).collect::<Vec<_>>().join("; ")
        ));
    }
    // Self-checks: each write changes each listed component where a misplaced read sees it.
    if at(&same_h, "/watermark") != at(&reference, "/watermark") {
        failures.push(format!(
            "self-check: the same-H answer is at H={} not {}",
            same_h["watermark"], reference["watermark"]
        ));
    }
    for c in COMPONENTS {
        let pre_changed = at(&reference, c.at) != at(&before, c.at);
        let later = if c.seen == Post::SameH {
            &same_h
        } else {
            &after
        };
        let post_changed = at(later, c.at) != at(&reference, c.at);
        eprintln!(
            "hug component {}: B-pre {} B-post {} ({}; pre: {}; post: {})",
            c.at,
            if pre_changed { "changes" } else { "UNCHANGED" },
            if post_changed { "changes" } else { "UNCHANGED" },
            c.reads,
            c.pre,
            c.post
        );
        if !pre_changed {
            failures.push(format!(
                "self-check: B-pre's write leaves {} unchanged: {}",
                c.at,
                at(&before, c.at)
            ));
        }
        if !post_changed {
            failures.push(format!(
                "self-check: B-post's write leaves {} unchanged: {}",
                c.at,
                at(&reference, c.at)
            ));
        }
    }
    for pointer in UNTARGETED {
        eprintln!(
            "hug untargeted {pointer}: B-pre {} B-post {}",
            if at(&reference, pointer) != at(&before, pointer) {
                "changes"
            } else {
                "unchanged"
            },
            if at(&same_h, pointer) != at(&reference, pointer) {
                "changes"
            } else {
                "unchanged"
            }
        );
    }
    if failures.is_empty() {
        Ok(())
    } else {
        eprintln!(
            "hug before={before}\nhug reference={reference}\nhug same_h={same_h}\nhug observed={observed}\nhug after={after}"
        );
        Err(failures.join("\n").into())
    }
}
