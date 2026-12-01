//! DC-M4T02S3a / M4T02S3-200, DC-M4T02S3b / M4T02S3-300: behavioural one-H proof, product +
//! synthetic SQL fixture. Every barrier write changes the answer at the SAME H, and the read
//! connection's statement trace shows every named read inside the one read transaction H opened
//! (CR046I-100, CR046I-300: DC-CR046c, DC-CR046d; CR-047).
use super::s3_projection_ui::{s3_candidate_events, s3_seed_candidate_tasks};
use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{
    Change, DebugGetRunTrace, DebugUiProjectionReadPoint, Entity, StateCas,
    debug_install_ui_projection_read_barrier_at, debug_observe_get_run_trace, debug_registered_sql,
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

async fn at_point(point: DebugUiProjectionReadPoint) -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix3-one-h-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let run = start_run_cmd(&host, "s3fix3-current", "one-H fixture").await?;
        let done = start_run_cmd(&host, "s3fix3-done", "COMPLETED at H, candidate ACCEPTED").await?;
        let live = start_run_cmd(&host, "s3fix3-live", "accepted before H, completes after H").await?;
        let (sha_a, sha) = ("a".repeat(64), "f".repeat(64));
        let (commit_done, commit_live, head) = ("d".repeat(40), "e".repeat(40), "c".repeat(40));
        // The fixture at H: every key has a value read through all of its reads.
        seed_sql(&db, &format!(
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
            s3_seed_candidate_tasks(&db, r, c, SPEC_A)?;
        }
        let done_revision = sql_json(&db, &format!("SELECT revision FROM runs WHERE run_id='{done}'"))?[0][0].as_i64().ok_or("done revision")?;
        let process = child_id(&run, "baseline/process/0/s3fix3");
        let events = s3_candidate_events(&host, &done, CAND_DONE).into_iter().chain(s3_candidate_events(&host, &live, CAND_LIVE)).chain([
            event(&host, &done, child_id(CAND_DONE, "accepted"), ProducedEventKind::CandidateAccepted,
                json!({"candidate_id": CAND_DONE, "git_commit": commit_done})),
            event(&host, &live, child_id(CAND_LIVE, "accepted"), ProducedEventKind::CandidateAccepted,
                json!({"candidate_id": CAND_LIVE, "git_commit": commit_live})),
            event(&host, &run, child_id(&run, "baseline"), ProducedEventKind::RunBaseline,
                json!({"run_id": run, "head": head, "dirty": [], "untracked": []})),
            event(&host, &run, process.clone(), ProducedEventKind::RunBaselineProcess,
                json!({"run_id": run, "index": 0, "nonce": "s3fix3", "command": "cargo test"})),
            event(&host, &run, child_id(&process, "ended"), ProducedEventKind::RunBaselineProcessEnded,
                json!({"run_id": run, "process": process, "exit_code": 0})),
            event(&host, &run, format!("{TASK}/created"), ProducedEventKind::PlanImported,
                json!({"run_id": run, "tasks": [{"task_id": TASK, "title": "one-H", "state": "RUNNING", "role": "developer", "writer": true}]})),
            event(&host, &run, "s3fix3-att/running".to_owned(), ProducedEventKind::AttemptMoved,
                json!({"attempt_id": "s3fix3-att", "task_id": TASK, "from": "STARTING", "to": "RUNNING", "role": "developer", "role_epoch": 1})),
            // CR-046: last_activity reads G's facts, so it has a value at H that rebuilding hides.
            event(&host, &run, "s3fix3-activity-at-h".to_owned(), ProducedEventKind::PublicActivity,
                json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": "planning", "current": true})),
        ]).collect();
        let cas = vec![StateCas { id: done.clone(), expected_revision: done_revision, change: Change::Touch(Entity::Run) }];
        host.store().commit(Commit { cas, events, ..Commit::default() }).await?;
        let ready = host.store().ui_backfill().await?;
        assert!(ready.index_ready);
        let h = *host.store().watermark().borrow();
        assert_eq!(ready.indexed_through, h);
        let done_seq = sql_json(&db, &format!("SELECT seq FROM events WHERE event_id='{}'", child_id(CAND_DONE, "accepted")))?[0][0].clone();
        let activity = sql_json(&db, "SELECT seq,created_at FROM events WHERE event_id='s3fix3-activity-at-h'")?[0].clone();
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
            deactivate_serving(&db, ready.generation)?;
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
