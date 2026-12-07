//! CR-046 project-baseline, baseline-process and last-activity maintenance.
//! The candidate half replays `candidates::apply_transition` (the writer's rule) onto one
//! frontier row per run: the candidate installed by the latest `candidate.frozen`.

use super::super::candidates::{CandidateTransition, apply_transition};
use super::super::query_sql::{StmtId, stmt};
use super::super::{PersistError, sqlite_error};
use super::reducer::Change;
use crate::ids::child_id;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// Shared live/backfill predicate for `public.activity` / `public.usage` `current`.
/// Bool true → 1, bool false → 0. Missing, null and every non-bool (including JSON integer `0` and float `0.0`,
/// which SQLite `IS NOT 0` would exclude) → 1. Not claimed equal to `IS NOT 0`.
pub(super) fn activity_current(value: &Value) -> i64 {
    match value {
        Value::Bool(true) => 1,
        Value::Bool(false) => 0,
        _ => 1,
    }
}

type Winner = Option<(String, String, String, i64)>;

#[derive(Clone, Debug)]
struct Frontier {
    completed: i64,
    candidate_id: Option<String>,
    git_commit: Option<String>,
    accepted_seq: Option<i64>,
    candidate_state: Option<String>,
}

impl Frontier {
    fn empty() -> Self {
        Self {
            completed: 0,
            candidate_id: None,
            git_commit: None,
            accepted_seq: None,
            candidate_state: None,
        }
    }
}

/// Append baseline changes after a successful `classify`. A string error is a semantic
/// diagnostic (the source event stays, `effective=0`); it is not a SQL failure.
pub(super) fn screen(
    conn: &Connection,
    generation: i64,
    seq: i64,
    kind: &str,
    payload: &Value,
    run: Option<&str>,
    changes: &mut Vec<Change>,
) -> Result<Result<(), String>, PersistError> {
    let need = |key: &str| -> Result<String, String> { text(payload, key) };
    match kind {
        "candidate.frozen" => {
            let Ok(candidate_id) = need("candidate_id") else {
                return Ok(Err("missing candidate_id".into()));
            };
            let superseded = payload["superseded"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            changes.push(Change::CandidateFrozen {
                candidate_id,
                superseded,
            });
        }
        "verification.round_opened" => {
            if let Some(candidate_id) = payload["candidate_id"].as_str().filter(|s| !s.is_empty()) {
                changes.push(Change::CandidateRound {
                    candidate_id: candidate_id.to_owned(),
                });
            }
        }
        "candidate.accepted" => {
            let Ok(candidate_id) = need("candidate_id") else {
                return Ok(Err("missing candidate_id".into()));
            };
            changes.push(Change::CandidateAccepted { candidate_id });
        }
        kind if super::super::recovery::is_judgment_event(kind) => {
            let (Ok(candidate_id), Ok(reason)) = (need("candidate_id"), need("reason")) else {
                return Ok(Err("missing candidate_id or reason".into()));
            };
            changes.push(Change::CandidateStale {
                candidate_id,
                reason,
            });
        }
        "evidence.recorded" if payload["outcome"] == "INVALID" => {
            let Ok(evidence_id) = need("evidence_id") else {
                return Ok(Err("missing evidence_id".into()));
            };
            changes.push(Change::EvidenceInvalid { evidence_id });
        }
        "run.result" if payload["state"] == "COMPLETED" => {
            let Some(run_id) = run else {
                return Ok(Err("missing completed Run".into()));
            };
            changes.push(Change::RunCompleted {
                run_id: run_id.to_owned(),
            });
        }
        "run.baseline_process" => {
            let Some(run_id) = run else {
                return Ok(Err("missing baseline process run".into()));
            };
            changes.push(Change::BaselineProcessStart {
                run_id: run_id.to_owned(),
            });
        }
        "run.baseline_process_ended" => {
            if let Err(reason) = valid_process_end(conn, generation, seq, payload, run)? {
                return Ok(Err(reason));
            }
            let Some(run_id) = run else {
                return Ok(Err("missing baseline process run".into()));
            };
            changes.push(Change::BaselineProcessEnd {
                run_id: run_id.to_owned(),
            });
        }
        "public.activity" | "public.usage" => {
            if let Some(run_id) = run {
                changes.push(Change::LastActivity {
                    run_id: run_id.to_owned(),
                    current: activity_current(&payload["current"]),
                });
            }
        }
        _ => {}
    }
    Ok(Ok(()))
}

fn text(payload: &Value, key: &str) -> Result<String, String> {
    payload[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("missing {key}"))
}

/// Identity checks for one baseline change. `Some` discards the whole change set.
pub(super) fn missing_identity(
    conn: &Connection,
    change: &Change,
) -> Result<Option<String>, PersistError> {
    let missing_candidate = |id: &str| -> Result<Option<String>, PersistError> {
        Ok(if candidate_meta(conn, id)?.is_none() {
            Some(format!("missing immutable candidate {id}"))
        } else {
            None
        })
    };
    match change {
        Change::CandidateFrozen {
            candidate_id,
            superseded,
        } => {
            if let Some(reason) = missing_candidate(candidate_id)? {
                return Ok(Some(reason));
            }
            for id in superseded {
                if let Some(reason) = missing_candidate(id)? {
                    return Ok(Some(reason));
                }
            }
            Ok(None)
        }
        Change::CandidateRound { candidate_id }
        | Change::CandidateAccepted { candidate_id }
        | Change::CandidateStale { candidate_id, .. } => missing_candidate(candidate_id),
        Change::EvidenceInvalid { evidence_id } => {
            Ok(if evidence_meta(conn, evidence_id)?.is_none() {
                Some(format!("missing immutable evidence {evidence_id}"))
            } else {
                None
            })
        }
        Change::RunCompleted { run_id }
        | Change::BaselineProcessStart { run_id }
        | Change::BaselineProcessEnd { run_id }
        | Change::LastActivity { run_id, .. } => Ok(if run_project(conn, run_id)?.is_none() {
            Some(format!("missing immutable run {run_id}"))
        } else {
            None
        }),
        _ => Ok(None),
    }
}

pub(super) fn apply_change(
    conn: &Connection,
    generation: i64,
    seq: i64,
    change: &Change,
) -> Result<(), PersistError> {
    match change {
        Change::CandidateFrozen {
            candidate_id,
            superseded,
        } => {
            let (run_id, git_commit, project_id) =
                candidate_meta(conn, candidate_id)?.ok_or_else(|| {
                    PersistError::IntegrityViolation(format!("missing candidate {candidate_id}"))
                })?;
            let mut row = load(conn, generation, &run_id)?.unwrap_or_else(Frontier::empty);
            for id in superseded {
                if row.candidate_id.as_deref() == Some(id.as_str()) {
                    apply_stored(&mut row, CandidateTransition::SupersededOrStale, seq, false);
                }
            }
            row.candidate_id = Some(candidate_id.clone());
            row.git_commit = Some(git_commit);
            row.accepted_seq = None;
            row.candidate_state = Some("FROZEN".into());
            save(conn, generation, &project_id, &run_id, &row)?;
            publish(conn, generation, &project_id, seq)?;
        }
        Change::CandidateRound { candidate_id } => {
            apply_if_current(
                conn,
                generation,
                seq,
                candidate_id,
                CandidateTransition::RoundOpened,
                false,
            )?;
        }
        Change::CandidateAccepted { candidate_id } => {
            apply_if_current(
                conn,
                generation,
                seq,
                candidate_id,
                CandidateTransition::Accepted,
                true,
            )?;
        }
        Change::CandidateStale {
            candidate_id,
            reason,
        } => {
            let event = if reason == "evidence_unrecoverable" {
                CandidateTransition::EvidenceUnrecoverable
            } else {
                CandidateTransition::SupersededOrStale
            };
            apply_if_current(conn, generation, seq, candidate_id, event, false)?;
        }
        Change::EvidenceInvalid { evidence_id } => {
            let Some((candidate_id, run_id, project_id)) = evidence_meta(conn, evidence_id)? else {
                return Err(PersistError::IntegrityViolation(format!(
                    "missing evidence {evidence_id}"
                )));
            };
            let Some(mut row) = load(conn, generation, &run_id)? else {
                return Ok(());
            };
            if row.candidate_id.as_deref() != Some(candidate_id.as_str()) {
                return Ok(());
            }
            apply_stored(&mut row, CandidateTransition::InvalidEvidence, seq, false);
            save(conn, generation, &project_id, &run_id, &row)?;
            publish(conn, generation, &project_id, seq)?;
        }
        Change::RunCompleted { run_id } => {
            let project_id = run_project(conn, run_id)?
                .ok_or_else(|| PersistError::IntegrityViolation(format!("missing run {run_id}")))?;
            let mut row = load(conn, generation, run_id)?.unwrap_or_else(Frontier::empty);
            row.completed = 1;
            save(conn, generation, &project_id, run_id, &row)?;
            publish(conn, generation, &project_id, seq)?;
        }
        Change::BaselineProcessStart { run_id } => {
            let prev = unsettled_at(conn, generation, run_id, seq - 1)?;
            insert_unsettled(conn, generation, run_id, seq, prev + 1)?;
        }
        Change::BaselineProcessEnd { run_id } => {
            let prev = unsettled_at(conn, generation, run_id, seq - 1)?;
            insert_unsettled(conn, generation, run_id, seq, prev.saturating_sub(1))?;
        }
        Change::LastActivity { run_id, current } => {
            crate::persistence::writer::write_stmt(
                &mut *stmt(conn, StmtId::RunLastActivityFactInsert)?,
                params![generation, run_id, current, seq],
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn apply_if_current(
    conn: &Connection,
    generation: i64,
    seq: i64,
    candidate_id: &str,
    event: CandidateTransition,
    accept_event: bool,
) -> Result<(), PersistError> {
    let (run_id, _commit, project_id) = candidate_meta(conn, candidate_id)?.ok_or_else(|| {
        PersistError::IntegrityViolation(format!("missing candidate {candidate_id}"))
    })?;
    let Some(mut row) = load(conn, generation, &run_id)? else {
        return Ok(());
    };
    if row.candidate_id.as_deref() != Some(candidate_id) {
        return Ok(());
    }
    apply_stored(&mut row, event, seq, accept_event);
    save(conn, generation, &project_id, &run_id, &row)?;
    publish(conn, generation, &project_id, seq)?;
    Ok(())
}

fn apply_stored(row: &mut Frontier, event: CandidateTransition, seq: i64, accept_event: bool) {
    let previous = row.candidate_state.clone();
    match apply_transition(previous.as_deref(), event) {
        Some("ACCEPTED") => {
            let entering = previous.as_deref() != Some("ACCEPTED");
            row.candidate_state = Some("ACCEPTED".into());
            if entering && accept_event {
                row.accepted_seq = Some(seq);
            }
        }
        Some(state) => {
            row.candidate_state = Some(state.to_owned());
            row.accepted_seq = None;
        }
        None => {
            row.candidate_id = None;
            row.git_commit = None;
            row.accepted_seq = None;
            row.candidate_state = None;
        }
    }
}

fn load(
    conn: &Connection,
    generation: i64,
    run_id: &str,
) -> Result<Option<Frontier>, PersistError> {
    stmt(conn, StmtId::ProjectBaselineRunGet)?
        .query_row(params![generation, run_id], |r| {
            Ok(Frontier {
                completed: r.get(0)?,
                candidate_id: r.get(1)?,
                git_commit: r.get(2)?,
                accepted_seq: r.get(3)?,
                candidate_state: r.get(4)?,
            })
        })
        .optional()
        .map_err(sqlite_error)
}

fn save(
    conn: &Connection,
    generation: i64,
    project_id: &str,
    run_id: &str,
    row: &Frontier,
) -> Result<(), PersistError> {
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::ProjectBaselineRunUpsert)?,
        params![
            generation,
            project_id,
            run_id,
            row.completed,
            row.candidate_id,
            row.git_commit,
            row.accepted_seq,
            row.candidate_state
        ],
    )?;
    Ok(())
}

/// Insert a fact only when the winner tuple changes. A missing fact and an all-NULL fact are
/// the same `None`, so a revocation row is written only when a previous winner disappears.
fn publish(
    conn: &Connection,
    generation: i64,
    project_id: &str,
    seq: i64,
) -> Result<(), PersistError> {
    let winner = head_winner(conn, generation, project_id)?;
    let previous = fact_at(conn, generation, project_id, seq - 1)?;
    if previous == winner {
        return Ok(());
    }
    let (run_id, candidate_id, git_commit, accepted_seq) = match &winner {
        Some((run_id, candidate_id, git_commit, accepted_seq)) => (
            Some(run_id.as_str()),
            Some(candidate_id.as_str()),
            Some(git_commit.as_str()),
            Some(*accepted_seq),
        ),
        None => (None, None, None, None),
    };
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::ProjectBaselineFactInsert)?,
        params![
            generation,
            project_id,
            seq,
            run_id,
            candidate_id,
            git_commit,
            accepted_seq
        ],
    )?;
    Ok(())
}

fn head_winner(
    conn: &Connection,
    generation: i64,
    project_id: &str,
) -> Result<Winner, PersistError> {
    stmt(conn, StmtId::ProjectBaselineHeadWinner)?
        .query_row(params![generation, project_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .map_err(sqlite_error)
}

fn fact_at(
    conn: &Connection,
    generation: i64,
    project_id: &str,
    seq: i64,
) -> Result<Winner, PersistError> {
    type BaselineFactRow = (Option<String>, Option<String>, Option<String>, Option<i64>);
    let row: Option<BaselineFactRow> = stmt(conn, StmtId::UiProjectBaselineAtH)?
        .query_row(params![generation, project_id, seq], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .map_err(sqlite_error)?;
    Ok(match row {
        Some((Some(run_id), Some(candidate_id), Some(git_commit), Some(accepted_seq))) => {
            Some((run_id, candidate_id, git_commit, accepted_seq))
        }
        _ => None,
    })
}

fn unsettled_at(
    conn: &Connection,
    generation: i64,
    run_id: &str,
    seq: i64,
) -> Result<i64, PersistError> {
    stmt(conn, StmtId::UiRunBaselineUnsettledAtH)?
        .query_row(params![generation, run_id, seq], |r| r.get(0))
        .optional()
        .map_err(sqlite_error)
        .map(|count| count.unwrap_or(0))
}

fn insert_unsettled(
    conn: &Connection,
    generation: i64,
    run_id: &str,
    seq: i64,
    count: i64,
) -> Result<(), PersistError> {
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::RunBaselineProcessFactInsert)?,
        params![generation, run_id, seq, count],
    )?;
    Ok(())
}

fn candidate_meta(
    conn: &Connection,
    candidate_id: &str,
) -> Result<Option<(String, String, String)>, PersistError> {
    stmt(conn, StmtId::ImmutableCandidateMeta)?
        .query_row([candidate_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(sqlite_error)
}

fn evidence_meta(
    conn: &Connection,
    evidence_id: &str,
) -> Result<Option<(String, String, String)>, PersistError> {
    stmt(conn, StmtId::ImmutableEvidenceCandidate)?
        .query_row([evidence_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(sqlite_error)
}

fn run_project(conn: &Connection, run_id: &str) -> Result<Option<String>, PersistError> {
    stmt(conn, StmtId::ImmutableRunProject)?
        .query_row([run_id], |r| r.get(0))
        .optional()
        .map_err(sqlite_error)
}

/// A canonical end names `child_id(process, "ended")`, the start is the same run's effective
/// `run.baseline_process` at a lower seq, and the previous unsettled count is at least 1.
/// Anything else is a diagnostic: the count is left unchanged and the source transaction stays.
fn valid_process_end(
    conn: &Connection,
    generation: i64,
    seq: i64,
    payload: &Value,
    run: Option<&str>,
) -> Result<Result<(), String>, PersistError> {
    let process = match payload["process"].as_str().filter(|s| !s.is_empty()) {
        Some(process) => process,
        None => return Ok(Err("baseline_process_end_not_effective".into())),
    };
    let Some(run_id) = run else {
        return Ok(Err("baseline_process_end_not_effective".into()));
    };
    let event_id: String = stmt(conn, StmtId::BackfillSourceAt)?
        .query_row([seq], |r| r.get(3))
        .map_err(sqlite_error)?;
    if event_id != child_id(process, "ended") {
        return Ok(Err("baseline_process_end_not_effective".into()));
    }
    let start: Option<(i64, Option<String>, String)> = stmt(conn, StmtId::SourceEventById)?
        .query_row([process], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(sqlite_error)?;
    let Some((start_seq, Some(start_run), start_kind)) = start else {
        return Ok(Err("baseline_process_end_not_effective".into()));
    };
    if start_run != run_id || start_kind != "run.baseline_process" || start_seq >= seq {
        return Ok(Err("baseline_process_end_not_effective".into()));
    }
    let effective: Option<i64> = stmt(conn, StmtId::EffectiveEventAtH)?
        .query_row(
            params![generation, process, "run.baseline_process", seq - 1],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    if effective.is_none() {
        return Ok(Err("baseline_process_end_not_effective".into()));
    }
    if unsettled_at(conn, generation, run_id, seq - 1)? < 1 {
        return Ok(Err("baseline_process_end_not_effective".into()));
    }
    Ok(Ok(()))
}
