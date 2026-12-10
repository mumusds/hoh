//! A check's evidence against a real database (docs/adr/ADR-027.md decisions 5, 7 to 9, principle two).

use super::*;
use crate::persistence::{Freeze, Frozen, Options, Store, selftest};
use crate::verification::{FileRef, Manifest, NamedRef, Runner, Status};
use rusqlite::Connection;
use serde_json::json;
use std::path::{Path, PathBuf};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Runs R and S on spec s1 (REQ-001 required, its AC-001-01 scenario-checked by unit); R's qa task Q and developer task
/// D, S's qa task Q2, each with an attempt.
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-11T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-11T00:00:00Z'),
  ('S', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-11T00:00:00Z');
INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-001', 's1', 'one', 1);
INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES
  ('AC-001-01', 'REQ-001', 's1', 'it works', 'unit');
INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES
  ('Q', 'R', 's1', 'RUNNING', 'qa', 1), ('D', 'R', 's1', 'RUNNING', 'developer', 2),
  ('Q2', 'S', 's1', 'RUNNING', 'qa', 1);
INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
  ('Q/attempt-1', 'Q', 'RUNNING', 1, 1, 1), ('D/attempt-1', 'D', 'RUNNING', 1, 1, 1),
  ('Q2/attempt-1', 'Q2', 'RUNNING', 1, 1, 1);
";

fn object(n: u8, kind: &str, name: &str) -> ArtifactRow {
    let sha256: String = format!("{n:x}").repeat(64).chars().take(64).collect();
    ArtifactRow {
        path: format!(".hoh/objects/sha256/{}/{sha256}", &sha256[..2]),
        text_kind: None,
        sha256: sha256.into(),
        bytes: 10 + u64::from(n),
        mime: "application/octet-stream".to_owned(),
        kind: kind.to_owned(),
        name: name.to_owned(),
    }
}

/// A store holding WORLD and candidate C frozen for run R.
async fn world(dir: &Path) -> R<(Store, PathBuf, String)> {
    let path = dir.join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(WORLD)?;
    let file = |p: &str, n: u8| FileRef {
        path: p.to_owned(),
        sha256: object(n, "", "").sha256.to_string(),
    };
    let sealed = Manifest {
        git_commit: "a".repeat(40),
        git_tree: "b".repeat(40),
        spec: file("docs/spec/index.json", 1),
        environment: file("environment.json", 2),
        test_plan: file("tests/check-plan.json", 3),
        source_files: vec![file("src/lib.rs", 4)],
    }
    .seal();
    let id = sealed.candidate_id.clone();
    let frozen = store
        .freeze_candidate(Freeze {
            diff: Default::default(),
            run_id: "R".to_owned(),
            sealed,
            export: object(9, "candidate", "candidate.json"),
            inputs: vec![
                object(1, "spec", "docs/spec/index.json"),
                object(2, "environment", "environment.json"),
                object(3, "test_plan", "tests/check-plan.json"),
            ],
        })
        .await?;
    assert!(matches!(frozen, Frozen::New { .. }));
    Ok((store, path, id))
}

/// A unit check's record `record_id` on `candidate` by `producer`, that passed.
pub(in crate::persistence) fn recording(
    record_id: &str,
    candidate: &str,
    producer: &str,
) -> Recording {
    let dir = format!(".hoh/evidence/{candidate}/unit/{record_id}");
    let named = |name: &str, n: u8| {
        let o = object(n, "", "");
        FileRef {
            path: format!("{dir}/{name}"),
            sha256: o.sha256.to_string(),
        }
    };
    let record = Record {
        schema_version: "1.1".to_owned(),
        record_type: "command_execution".to_owned(),
        started: true,
        record_id: record_id.to_owned(),
        check_id: "unit".to_owned(),
        candidate_id: candidate.to_owned(),
        spec_sha256: object(1, "", "").sha256.to_string(),
        mode: "product".to_owned(),
        command: vec!["bash".to_owned(), "qa.sh".to_owned()],
        cwd: ".".to_owned(),
        started_at: "2026-11-11T10:00:00Z".to_owned(),
        finished_at: "2026-11-11T10:00:05Z".to_owned(),
        duration_seconds: 5.0,
        exit_code: 0,
        timed_out: false,
        stdout: named("stdout.log", 5),
        stderr: named("stderr.log", 6),
        candidate_manifest: FileRef {
            path: object(9, "", "").path,
            sha256: object(9, "", "").sha256.to_string(),
        },
        source_unchanged: true,
        environment_sha256: object(2, "", "").sha256.to_string(),
        test_plan_sha256: object(3, "", "").sha256.to_string(),
        artifacts: vec![NamedRef {
            name: "test-results.jsonl".to_owned(),
            path: format!("{dir}/artifacts/test-results.jsonl"),
            sha256: object(7, "", "").sha256.to_string(),
        }],
        missing_artifacts: Vec::new(),
        producer_attempt_id: producer.to_owned(),
        runner: Runner {
            tool: "hoh".to_owned(),
            euid: 1000,
            boot_id: None,
        },
    };
    Recording {
        record,
        record_object: object(8, "execution", "execution.json"),
        objects: vec![
            object(5, "stdout", "stdout.log"),
            object(6, "stderr", "stderr.log"),
            object(7, "artifact", "test-results.jsonl"),
        ],
        outcome: Outcome {
            status: Status::Pass,
            reason: None,
        },
        reasons: Vec::new(),
        tree_before: json!({"head": "a", "tree": "b"}),
        tree_after: json!({"head": "a", "tree": "b"}),
        clock: json!({"wall_finished_at": "2026-11-11T10:00:05Z", "monotonic_seconds": 5.0}),
        observations: vec![json!({"test_id": "TEST-001-01", "status": "PASS"})],
        rows: vec![AcceptanceRow {
            ac_id: "AC-001-01".to_owned(),
            spec_id: "s1".to_owned(),
            status: "PASS",
            reason: "TEST-001-01 case: PASS".to_owned(),
            failing: Vec::new(),
        }],
        integrity: Vec::new(),
        source: crate::persistence::RecordingSource::Run,
    }
}

fn texts(path: &Path, sql: &str) -> R<Vec<String>> {
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

// REQ-012 producer contract, DC-T05-KINDS r4 decision 1. Client acceptance belongs to S5b.
#[tokio::test]
async fn evidence_event_carries_the_bound_candidate() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path, candidate) = world(dir.path()).await?;
    store
        .record_evidence(recording("bound", &candidate, "Q/attempt-1"))
        .await?;
    let events = texts(
        &path,
        "SELECT payload_json FROM events WHERE kind='evidence.recorded'",
    )?;
    let payload: Value = serde_json::from_str(&events[0])?;
    assert_eq!(payload["candidate_id"], candidate);
    Ok(())
}

#[tokio::test]
async fn evidence_event_kind_is_intake_kind_even_for_a_planned_check_without_output() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path, candidate) = world(dir.path()).await?;
    for (id, command, expected) in [
        (
            "attempt-kind",
            crate::verification::ATTEMPT_MARKER,
            "attempt",
        ),
        ("check-kind", "bash", "check"),
    ] {
        let mut job = recording(id, &candidate, "Q/attempt-1");
        job.record.check_id = "independent-review".into();
        job.record.command = vec![command.into()];
        job.observations.clear();
        job.rows.clear();
        store.record_evidence(job).await?;
        let conn = Connection::open(&path)?;
        let (kind, payload): (String, String) = conn.query_row(
            "SELECT ev.kind,e.payload_json FROM evidence ev JOIN events e ON e.event_id=ev.evidence_id||'/evidence' WHERE ev.evidence_id=?1",
            [id], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(kind, expected);
        assert_eq!(serde_json::from_str::<Value>(&payload)?["kind"], expected);
    }
    Ok(())
}

#[tokio::test]
async fn a_passing_evidence_writes_its_row_its_acceptance_rows_its_objects_and_its_producer_event()
-> R {
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    let job = recording("r1", &c, "Q/attempt-1");
    store.record_evidence(job.clone()).await?;
    assert_eq!(
        texts(
            &path,
            "SELECT json_array(evidence_id, candidate_id, attempt_id, artifact_id, check_id, kind, outcome, mode) \
             FROM evidence"
        )?,
        vec![
            json!([
                "r1",
                c,
                "Q/attempt-1",
                format!("{}:{}", job.record_object.sha256, job.record_object.path),
                "unit",
                "check",
                "PASS",
                "product"
            ])
            .to_string()
        ]
    );
    assert_eq!(
        texts(
            &path,
            "SELECT json_array(ac_id, spec_id, candidate_id, evidence_id, status, reason) FROM acceptance_results"
        )?,
        vec![json!(["AC-001-01", "s1", c, "r1", "PASS", "TEST-001-01 case: PASS"]).to_string()]
    );
    // The record and its outputs are registered objects.
    let registered = texts(&path, "SELECT path FROM artifacts")?;
    for o in std::iter::once(&job.record_object).chain(&job.objects) {
        assert!(registered.contains(&o.path), "{} registered", o.name);
    }
    // One evidence.recorded event, the producer's registration of this record (decision 8).
    let events = texts(
        &path,
        "SELECT json_array(event_id, run_id, json(payload_json)) FROM events WHERE kind = 'evidence.recorded'",
    )?;
    assert_eq!(events.len(), 1);
    let event: Value = serde_json::from_str(&events[0])?;
    assert_eq!(event[0], "r1/evidence");
    assert_eq!(event[1], "R");
    let payload = &event[2];
    assert_eq!(payload["evidence_id"], "r1");
    assert_eq!(payload["record_id"], "r1");
    assert_eq!(payload["attempt_id"], "Q/attempt-1");
    assert_eq!(payload["check_id"], "unit");
    assert_eq!(payload["outcome"], "PASS");
    assert_eq!(payload["tree_before"], job.tree_before);
    assert_eq!(payload["observations"], json!(job.observations));
    assert_eq!(payload["reasons"], json!([]));
    assert_eq!(payload["artifacts"].as_array().map(Vec::len), Some(4));
    // Nothing else: the candidate is as it was, no integrity event.
    assert_eq!(
        texts(&path, "SELECT state FROM candidates WHERE run_id = 'R'")?,
        ["FROZEN"]
    );
    assert!(
        texts(
            &path,
            "SELECT event_id FROM events WHERE kind = 'integrity_violation'"
        )?
        .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn an_invalid_evidence_vetoes_its_candidate_for_good_and_a_changed_source_raises_integrity()
-> R {
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    let mut job = recording("r1", &c, "Q/attempt-1");
    job.record.source_unchanged = false;
    job.outcome = Outcome {
        status: Status::Invalid,
        reason: None,
    };
    job.reasons = vec!["SOURCE_CHANGED"];
    job.tree_after = json!({"head": "a", "tree": "b", "diff": "c"});
    job.rows = vec![AcceptanceRow {
        ac_id: "AC-001-01".to_owned(),
        spec_id: "s1".to_owned(),
        status: "INVALID",
        reason: "SOURCE_CHANGED".to_owned(),
        failing: Vec::new(),
    }];
    job.integrity = vec!["source changed: src/lib.rs".to_owned()];
    store.record_evidence(job.clone()).await?;
    assert_eq!(texts(&path, "SELECT outcome FROM evidence")?, ["INVALID"]);
    assert_eq!(
        texts(&path, "SELECT status FROM acceptance_results")?,
        ["INVALID"]
    );
    assert_eq!(
        texts(&path, "SELECT state FROM candidates WHERE run_id = 'R'")?,
        ["INVALID"]
    );
    let integrity = texts(
        &path,
        "SELECT json_array(event_id, json(payload_json)) FROM events WHERE kind = 'integrity_violation'",
    )?;
    assert_eq!(integrity.len(), 1);
    let event: Value = serde_json::from_str(&integrity[0])?;
    assert_eq!(
        event,
        json!(["r1/integrity", {"candidate_id": c, "check_id": "unit", "record_id": "r1",
               "reasons": ["source changed: src/lib.rs"], "tree_before": job.tree_before,
               "tree_after": job.tree_after}])
    );
    // A later passing evidence does not revive it: INVALID is terminal.
    store
        .record_evidence(recording("r2", &c, "Q/attempt-1"))
        .await?;
    assert_eq!(
        texts(&path, "SELECT state FROM candidates WHERE run_id = 'R'")?,
        ["INVALID"]
    );
    Ok(())
}

#[tokio::test]
async fn evidence_from_no_qa_or_reviewer_attempt_of_the_candidates_run_is_refused_and_writes_nothing()
-> R {
    // Principle two, checked again at insert (the pre-check checks first, M2T10D-252, -256).
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    for (producer, named) in [
        ("D/attempt-1", "PRODUCER_NOT_INDEPENDENT"),
        ("Q2/attempt-1", "PRODUCER_MISMATCH"),
        ("nobody", "PRODUCER_MISSING"),
    ] {
        let refused = store.record_evidence(recording("r1", &c, producer)).await;
        let Err(e) = refused else {
            return Err(format!("{producer}: recorded").into());
        };
        assert!(e.to_string().contains(named), "{producer}: {e}");
    }
    let unknown = store
        .record_evidence(recording("r1", "CAND-unknown", "Q/attempt-1"))
        .await;
    assert!(unknown.is_err(), "{unknown:?}");
    assert!(texts(&path, "SELECT evidence_id FROM evidence")?.is_empty());
    assert!(
        texts(
            &path,
            "SELECT event_id FROM events WHERE kind <> 'candidate.frozen'"
        )?
        .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_handover_references_an_attempts_check_outputs_with_its_turn_artifacts_deduplicated_and_limited()
-> R {
    // docs/adr/ADR-027.md decision 8 (M2T10D-102, -161, -259; ADR-026 decision 10's note): the reference reader merges
    // an attempt's attempt.artifacts with each of its evidence.recorded, in event order, without duplicates, up to the
    // limit.
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    store
        .record_evidence(recording("r1", &c, "Q/attempt-1"))
        .await?;
    let mut second = recording("r2", &c, "Q/attempt-1");
    second.record_object = object(10, "execution", "execution.json");
    second.objects.push(object(11, "artifact", "report.json"));
    store.record_evidence(second.clone()).await?;
    // The turn's own artifacts, written at its end, name one object the checks named too.
    let turn = json!({"items": [object(5, "stdout", "stdout.log").json(), object(12, "raw_log", "stdout.jsonl").json()]});
    Connection::open(&path)?.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
         VALUES ('p1', 'Q/attempt-1/artifacts', 'R', 'attempt.artifacts', ?1, '2026-11-11T11:00:00Z')",
        [turn.to_string()],
    )?;
    let conn = Connection::open(&path)?;
    let attempts = ["Q/attempt-1".to_owned()];
    let all = crate::persistence::context::references(&conn, &attempts, 100)?;
    let paths: Vec<String> = all.iter().map(|r| r.path.clone()).collect();
    // r1's record and outputs, then r2's (its stdout and stderr are r1's objects: once), then the turn's raw log.
    let expected: Vec<String> = [8, 5, 6, 7, 10, 11, 12]
        .iter()
        .map(|n| object(*n, "", "").path)
        .collect();
    assert_eq!(paths, expected);
    let limited = crate::persistence::context::references(&conn, &attempts, 3)?;
    assert_eq!(limited.len(), 3);
    Ok(())
}

#[tokio::test]
async fn recording_a_record_again_is_nothing_and_another_record_under_its_id_is_refused() -> R {
    // docs/adr/ADR-027.md decision 8, recovery protocol (M2T10R-101, -150): the same record committed by its finishing
    // task and by a reconciliation is one evidence; a different record under the same id is refused, nothing written.
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    let job = recording("r1", &c, "Q/attempt-1");
    store.record_evidence(job.clone()).await?;
    store.record_evidence(job.clone()).await?;
    assert_eq!(texts(&path, "SELECT evidence_id FROM evidence")?, ["r1"]);
    assert_eq!(
        texts(
            &path,
            "SELECT event_id FROM events WHERE kind = 'evidence.recorded'"
        )?,
        ["r1/evidence"]
    );
    let mut other = job.clone();
    other.record_object = object(9, "execution", "execution.json");
    let refused = store.record_evidence(other).await;
    assert!(
        matches!(&refused, Err(PersistError::EvidenceRefused(why)) if why.contains("r1")),
        "{refused:?}"
    );
    assert_eq!(texts(&path, "SELECT evidence_id FROM evidence")?, ["r1"]);
    Ok(())
}

#[tokio::test]
async fn test_053_02_a_fail_row_is_not_updated_to_pass() -> R {
    // AC-053-02 and REQ-053 failure mode 4 (docs/adr/ADR-029.md decision 6, J1): the repository interface issues the
    // UPDATE of a FAIL row to PASS and the database refuses it: AppendOnly, the row unchanged. On a connection guarded
    // as the writer's, every way to change or remove a row of acceptance_results or evidence is refused (UPDATE,
    // DELETE, INSERT OR REPLACE, REPLACE INTO, an upsert's DO UPDATE), and INSERT OR IGNORE only leaves it.
    let dir = tempfile::tempdir()?;
    let (store, path, c) = world(dir.path()).await?;
    let mut job = recording("r1", &c, "Q/attempt-1");
    job.outcome.status = Status::Fail;
    job.rows[0].status = "FAIL";
    store.record_evidence(job).await?;
    let rows = "SELECT json_array(ac_id, spec_id, candidate_id, evidence_id, status, reason) FROM acceptance_results";
    let evidence = "SELECT json_array(evidence_id, candidate_id, attempt_id, artifact_id, check_id, kind, outcome) FROM evidence";
    let before = (texts(&path, rows)?, texts(&path, evidence)?);
    assert_eq!(before.0.len(), 1);
    assert!(before.0[0].contains("\"FAIL\""), "{before:?}");
    let refused = store
        .update_acceptance_result(
            AcceptanceKey {
                ac_id: "AC-001-01".to_owned(),
                spec_id: "s1".to_owned(),
                candidate_id: c.clone(),
                evidence_id: "r1".to_owned(),
            },
            "PASS",
        )
        .await;
    assert!(
        matches!(&refused, Err(PersistError::AppendOnly(t)) if t == "acceptance_results"),
        "{refused:?}"
    );
    assert_eq!((texts(&path, rows)?, texts(&path, evidence)?), before);
    let conn = Connection::open(&path)?;
    super::super::guard_append_only(&conn)?;
    let key = format!("'AC-001-01', 's1', '{c}', 'r1'");
    for sql in [
        "UPDATE acceptance_results SET status = 'PASS' WHERE evidence_id = 'r1'".to_owned(),
        "DELETE FROM acceptance_results".to_owned(),
        format!(
            "INSERT OR REPLACE INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason) VALUES ({key}, 'PASS', '')"
        ),
        format!(
            "REPLACE INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason) VALUES ({key}, 'PASS', '')"
        ),
        format!(
            "INSERT INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason) VALUES ({key}, 'PASS', '') \
                 ON CONFLICT(ac_id, spec_id, candidate_id, evidence_id) DO UPDATE SET status = 'PASS'"
        ),
        "UPDATE evidence SET outcome = 'PASS'".to_owned(),
        "DELETE FROM evidence".to_owned(),
    ] {
        assert!(conn.execute_batch(&sql).is_err(), "refused: {sql}");
    }
    conn.execute_batch(&format!(
        "INSERT OR IGNORE INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason) VALUES ({key}, 'PASS', '')"
    ))?;
    let after = (texts(&path, rows)?, texts(&path, evidence)?);
    assert_eq!(after, before);
    println!(
        "{}",
        json!({"before": before.0, "after": after.0, "refused": refused.err().map(|e| e.to_string())})
    );
    Ok(())
}

#[tokio::test]
async fn a_stopped_runs_history_backfill_is_written_as_records_and_its_live_recording_is_held() -> R
{
    // docs/adr/ADR-031.md correction D (-401, -502; the test plan's 停住之后的写入口 (7), at the store): candidate C,
    // superseded by a later freeze, is no live obligation; its run R has ended (its COMPLETED published). A recovered
    // record of C carrying SOURCE_CHANGED is history: its evidence row is written and its evidence.recorded and
    // integrity_violation are Records, project-scoped (run_id null, R in the payload, ids kept); R stays stopped. The
    // same record handed over by a check's own run is R's progress: Held, nothing written.
    for source in [RecordingSource::Recovery, RecordingSource::Run] {
        let dir = tempfile::tempdir()?;
        let (store, path, c) = world(dir.path()).await?;
        Connection::open(&path)?.execute_batch(&format!(
            "UPDATE attempts SET state = 'SETTLED', ended_at = '2026-11-11T00:00:05Z';
             INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
               ('p1', 'later/frozen', 'R', 'candidate.frozen', json_object('candidate_id', 'C9', 'superseded',
                json_array('{c}')), '2026-11-11T00:00:06Z');
             UPDATE runs SET state = 'VERIFYING' WHERE run_id = 'R';"
        ))?;
        let revision: i64 = Connection::open(&path)?.query_row(
            "SELECT revision FROM runs WHERE run_id = 'R'",
            [],
            |r| r.get(0),
        )?;
        store
            .commit(crate::persistence::Commit {
                cas: vec![crate::persistence::StateCas {
                    id: "R".to_owned(),
                    expected_revision: revision,
                    change: crate::persistence::Change::Run(crate::protocol::RunState::Completed),
                }],
                ..crate::persistence::Commit::default()
            })
            .await?;
        let mut job = recording("rec-1", &c, "Q/attempt-1");
        job.integrity = vec!["SOURCE_CHANGED: src/lib.rs".to_owned()];
        job.source = source;
        let recorded = store.record_evidence(job).await;
        let events = texts(
            &path,
            "SELECT kind || ' ' || coalesce(run_id, 'null') || ' ' || coalesce(json_extract(payload_json, '$.run_id'), '-') \
             FROM events WHERE kind IN ('evidence.recorded', 'integrity_violation') ORDER BY seq",
        )?;
        let latest = texts(
            &path,
            "SELECT kind FROM events WHERE run_id = 'R' ORDER BY seq DESC LIMIT 1",
        )?;
        let rows = texts(&path, "SELECT evidence_id FROM evidence")?;
        if source == RecordingSource::Recovery {
            recorded?;
            assert_eq!(
                events,
                ["evidence.recorded null R", "integrity_violation null R"]
            );
            assert_eq!(rows, ["rec-1"]);
        } else {
            assert!(
                matches!(recorded, Err(PersistError::Held { .. })),
                "{recorded:?}"
            );
            assert!(events.is_empty(), "{events:?}");
            assert!(rows.is_empty(), "{rows:?}");
        }
        assert_eq!(latest, ["run.result"], "{source:?}");
    }
    Ok(())
}

mod cr044 {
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
            let text = json!({"pid":pid,"start":start_time(pid).expect("own process"),"job":self.job,"point":point}).to_string();
            // FLK-21: the parent parses the marker as soon as it exists, so it appears whole: written under a
            // temporary name, then renamed. The pause between create and write keeps a non-atomic write visible
            // to the parent's 5 ms poll (an empty file), so this test fails again if the rename is dropped.
            let partial = self.marker.with_extension("json.partial");
            let mut file = std::fs::File::create(&partial).expect("crash marker");
            std::thread::sleep(Duration::from_millis(50));
            std::io::Write::write_all(&mut file, text.as_bytes()).expect("crash marker");
            drop(file);
            std::fs::rename(&partial, &self.marker).expect("crash marker");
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
}
