//! DC-STALLVERIFY (STALL-VERIFY-01): a verification round the next reconcile closes is work that moves on its own.
//! A host tick reconciles a run's verification and, later in the same tick, runs the stall detector in a writer
//! transaction of its own (host/runner.rs `tick`); a verifier's end commits in between whenever its attempt ends. Each
//! test here orders those transactions itself on a real store, with no host and no sleeps: the completion world (run R
//! RUNNING on s1, its developer task D, its qa and reviewer bound) with its Commander bound, so the detector looks at
//! it. The outcomes are written from the ADRs, never computed: docs/adr/ADR-031.md E12 (a run is stalled only when
//! nothing of its work, its supervision or its verification has anything to do) and correction C's (b) (nothing of its
//! work moves on its own); docs/adr/ADR-028.md decision 10 (a VERIFYING source and an IMPLEMENTED verifier are not in
//! flight themselves; one verifier BLOCKED_AUTH and the other done: the run stalls and is BLOCKED with BLOCKED_AUTH)
//! and decision 11 (a round whose two verifier tasks are settled — IMPLEMENTED or CANCELLED — is closed by the
//! reconcile); docs/adr/ADR-025.md decision 5 (the pace's claim: what blocks the BLOCKED tasks of a run none of whose
//! tasks can move on); docs/adr/ADR-037.md Q5 (STALLED is for a run with no movement at all).

use super::super::Detected;
use crate::decision::Context;
use crate::persistence::completion::tests::{
    R, consistent, ending, evidence_of, fresh_objects, open, texts, verifier_completion, verifiers,
    verifying,
};
use crate::persistence::{Store, VerifierOutcome};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The completion world supervised: its Commander (codex, session sc) bound; with `extra` (SQL) beside it.
fn supervised(dir: &Path, extra: &str) -> R<(Store, PathBuf)> {
    let (store, path) = open(dir)?;
    Connection::open(&path)?.execute_batch(&format!(
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('sc', 'codex', 'commander', '1', '{{}}');
         INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
           ('R', 'commander', 'codex', 'sc', 1, 1, '2026-11-12T00:00:00Z');
         {extra}"
    ))?;
    Ok((store, path))
}

/// Developer task D2 of R BLOCKED for a decision, its question's anchor `need_decision` beside it, D2 no source of a
/// round: what the pace's claim names once nothing of the run moves.
const D2_BLOCKED: &str = "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, \
     blocked_reason) VALUES ('D2', 'R', 's1', 'BLOCKED', 1, 'developer', 0, 2, 'NEED_DECISION');
   INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES ('p1', 'D2/need', 'R',
     'need_decision', '{\"run_id\": \"R\", \"task_id\": \"D2\", \"reason\": \"retries_exhausted\", \"detail\": \"d\",
       \"fingerprint\": \"f2\"}', '2026-11-12T00:00:00Z');";

/// The host's clock `s` seconds after the world's attempts ended.
fn at(s: u64) -> Context {
    let now = ending().at + Duration::from_secs(s);
    Context {
        now: Some(now),
        wall: Some(now),
        ..Context::default()
    }
}

/// One verifier of the round: its role, task and attempt.
type Verifier = (String, String, String);

/// D completed into C1's round 1 and both its verifier tasks dispatched and started: the round, the candidate, and its
/// verifiers, qa first.
async fn verifiers_running(store: &Store, path: &Path) -> R<(String, String, [Verifier; 2])> {
    let round = verifying(store).await?;
    let candidate = texts(path, "SELECT candidate_id FROM candidates")?.remove(0);
    let mut started = Vec::new();
    for _ in 0..2 {
        let d = store
            .schedule_round("R", verifiers())
            .await?
            .dispatched
            .ok_or("nothing dispatched")?;
        Connection::open(path)?.execute_batch(&format!(
            "UPDATE attempts SET state = 'RUNNING' WHERE attempt_id = '{0}';
             UPDATE tasks SET state = 'RUNNING', revision = revision + 1 WHERE task_id = '{1}';",
            d.attempt_id, d.task_id
        ))?;
        let role = if d.task_id.ends_with("/qa") {
            "qa"
        } else {
            "reviewer"
        };
        started.push((role.to_owned(), d.task_id, d.attempt_id));
    }
    started.sort();
    let [qa, reviewer]: [Verifier; 2] = started.try_into().map_err(|_| "not two verifiers")?;
    Ok((round, candidate, [qa, reviewer]))
}

/// Verifier `verifier`'s attempt ends with a COMPLETED PASS report, in its own transaction: its task IMPLEMENTED.
async fn settle(store: &Store, path: &Path, (role, _, attempt): &Verifier) -> R {
    store
        .complete_verifier_attempt(verifier_completion(
            attempt,
            VerifierOutcome::Settle {
                report: Box::new(consistent(
                    path,
                    attempt,
                    (role, "PASS"),
                    fresh_objects(path)?,
                )?),
            },
        ))
        .await?;
    Ok(())
}

/// The round's planned check PASS on its one criterion, its rows published when it closes: a passable round.
fn passing(path: &Path, (_, _, qa): &Verifier, candidate: &str) -> R {
    evidence_of(
        path,
        (qa, candidate, "rec-1"),
        ("unit", "PASS"),
        &[("AC-1-01", "PASS")],
        true,
    )
}

/// The reasons of R's `supervisor.retrigger` events, in order.
fn retriggers(path: &Path) -> R<Vec<String>> {
    texts(
        path,
        "SELECT json_extract(payload_json, '$.reason') FROM events WHERE kind = 'supervisor.retrigger' ORDER BY seq",
    )
}

/// The pace's claim an answer recomputes (`retry::stall_reasons`), read now.
fn claim(path: &Path) -> R<Vec<String>> {
    Ok(
        crate::persistence::retry::stall_reasons(&Connection::open(path)?, "R", at(1).now())?
            .iter()
            .map(|r| r.as_str().to_owned())
            .collect(),
    )
}

/// R's state and its blocked reasons.
fn run(path: &Path) -> R<Vec<String>> {
    texts(
        path,
        "SELECT state || ':' || coalesce(blocked_reasons_json, '[]') FROM runs WHERE run_id = 'R'",
    )
}

#[tokio::test]
async fn the_last_verifier_settling_between_the_reconcile_and_the_detection_is_no_stall() -> R {
    // DC-STALLVERIFY S3 (a): the tick's reconcile with one verifier left (qa settled, the reviewer still running)
    // closes nothing; the reviewer's end commits; the detector, later in the same tick, finds the round closable — the
    // next reconcile closes it, so the run's verification moves on its own (ADR-031 E12 and correction C's (b); ADR-037
    // Q5): no STALLED. That next reconcile closes the round passable and joins its candidate (ADR-028 decision 11).
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), "")?;
    let (round, candidate, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    settle(&store, &path, &qa).await?;
    assert_eq!(
        store
            .reconcile_verification("R", Default::default())
            .await?
            .closed,
        []
    );
    settle(&store, &path, &reviewer).await?;
    assert_eq!(
        store.detect_stall("R", Default::default(), at(1)).await?,
        Detected::Nothing
    );
    assert_eq!(retriggers(&path)?, Vec::<String>::new());
    passing(&path, &qa, &candidate)?;
    let done = store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(done.closed, [(round, "passable".to_owned())]);
    assert_eq!(done.joinable, [candidate]);
    Ok(())
}

#[tokio::test]
async fn both_verifiers_settled_before_the_reconcile_and_the_detection_first_is_no_stall() -> R {
    // DC-STALLVERIFY S3 (b): both verifiers end after a reconcile looked, and the detector looks before the next one:
    // the round is closable, nothing is stalled (no STALLED); then the reconcile closes it passable and joins C1.
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), "")?;
    let (round, candidate, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    settle(&store, &path, &qa).await?;
    settle(&store, &path, &reviewer).await?;
    assert_eq!(
        store.detect_stall("R", Default::default(), at(1)).await?,
        Detected::Nothing
    );
    assert_eq!(retriggers(&path)?, Vec::<String>::new());
    passing(&path, &qa, &candidate)?;
    let done = store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(done.closed, [(round, "passable".to_owned())]);
    assert_eq!(done.joinable, [candidate]);
    Ok(())
}

#[tokio::test]
async fn a_genuine_stall_after_the_round_closed_is_still_stalled_and_claimed() -> R {
    // Counterexample (nothing closable, nothing moves): the round closed and C1 joined (D ACCEPTED), D2 BLOCKED for a
    // decision, the supervisor's cursor past every event (each taken in, nothing owed): the detector writes STALLED
    // (ADR-031 E12); the pace's claim is NEED_DECISION and the pace blocks the run with it (ADR-025 decision 5).
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), D2_BLOCKED)?;
    let (round, candidate, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    settle(&store, &path, &qa).await?;
    settle(&store, &path, &reviewer).await?;
    passing(&path, &qa, &candidate)?;
    let done = store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(done.closed, [(round, "passable".to_owned())]);
    Connection::open(&path)?.execute_batch(
        "INSERT INTO supervisor_cursor(run_id, last_handled_seq) SELECT 'R', max(seq) FROM events;",
    )?;
    assert_eq!(
        store.detect_stall("R", Default::default(), at(1)).await?,
        Detected::Retriggered(1)
    );
    assert_eq!(retriggers(&path)?, ["STALLED"]);
    assert_eq!(claim(&path)?, ["NEED_DECISION"]);
    store.pace_run("R", at(2)).await?;
    assert_eq!(run(&path)?, ["BLOCKED:[\"NEED_DECISION\"]"]);
    Ok(())
}

#[tokio::test]
async fn a_round_with_a_blocked_verifier_is_not_closable_and_its_run_stalls_as_before() -> R {
    // Counterexample (ADR-028 decision 10, M2T16D-202): qa BLOCKED_AUTH (its binding BLOCKED with it), the reviewer
    // done. Closing settles a verifier only IMPLEMENTED or CANCELLED (decision 11): the reconcile closes nothing, the
    // round is not closable, nothing of the run moves. The detector writes STALLED; the pace's claim is BLOCKED_AUTH
    // and the pace blocks the run with it.
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), "")?;
    let (_, _, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    Connection::open(&path)?.execute_batch(&format!(
        "UPDATE tasks SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH', revision = revision + 1
           WHERE task_id = '{0}';
         UPDATE attempts SET state = 'FAILED' WHERE attempt_id = '{1}';
         UPDATE role_bindings SET state = 'BLOCKED', blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R' AND role = 'qa';",
        qa.1, qa.2
    ))?;
    settle(&store, &path, &reviewer).await?;
    assert_eq!(
        store
            .reconcile_verification("R", Default::default())
            .await?
            .closed,
        []
    );
    assert_eq!(
        store.detect_stall("R", Default::default(), at(1)).await?,
        Detected::Retriggered(1)
    );
    assert_eq!(retriggers(&path)?, ["STALLED"]);
    assert_eq!(claim(&path)?, ["BLOCKED_AUTH"]);
    store.pace_run("R", at(2)).await?;
    assert_eq!(run(&path)?, ["BLOCKED:[\"BLOCKED_AUTH\"]"]);
    Ok(())
}

#[tokio::test]
async fn the_pace_claims_nothing_while_a_round_is_closable_and_its_claim_follows_the_close() -> R {
    // DC-STALLVERIFY S1 and S4: D2 BLOCKED for a decision beside D's round, both of whose verifiers ended: the round
    // is closable and its close moves D on, so a task of the run can still move: the pace claims nothing and leaves the
    // run RUNNING. Once the reconcile closed the round and joined C1, nothing of the run moves: the pace claims
    // NEED_DECISION and blocks the run with it (ADR-025 decision 5).
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), D2_BLOCKED)?;
    let (round, candidate, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    settle(&store, &path, &qa).await?;
    settle(&store, &path, &reviewer).await?;
    store.pace_run("R", at(1)).await?;
    assert_eq!(run(&path)?, ["RUNNING:[]"]);
    passing(&path, &qa, &candidate)?;
    let done = store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(done.closed, [(round, "passable".to_owned())]);
    assert_eq!(done.joinable, [candidate]);
    store.pace_run("R", at(2)).await?;
    assert_eq!(run(&path)?, ["BLOCKED:[\"NEED_DECISION\"]"]);
    Ok(())
}

#[tokio::test]
async fn an_answers_recomputed_claim_is_empty_while_a_round_is_closable_and_follows_the_close() -> R
{
    // DC-STALLVERIFY S4: the pace's claim an answer recomputes (`retry::stall_reasons`, the pace's own predicate,
    // ADR-031 decision 7) in the same world: empty while the round is closable, NEED_DECISION once it closed.
    let dir = tempfile::tempdir()?;
    let (store, path) = supervised(dir.path(), D2_BLOCKED)?;
    let (_, candidate, [qa, reviewer]) = verifiers_running(&store, &path).await?;
    settle(&store, &path, &qa).await?;
    settle(&store, &path, &reviewer).await?;
    assert_eq!(claim(&path)?, Vec::<String>::new());
    passing(&path, &qa, &candidate)?;
    store
        .reconcile_verification("R", Default::default())
        .await?;
    assert_eq!(claim(&path)?, ["NEED_DECISION"]);
    Ok(())
}
