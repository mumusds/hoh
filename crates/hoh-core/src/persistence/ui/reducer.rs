//! CR-044 shared event reducer. Authority reads here are immutable identity/start facts only.
use super::super::{
    PersistError,
    query_sql::{StmtId, stmt},
    sqlite_error,
};
use crate::lifecycle::{AttemptState, Lifecycle};
use crate::protocol::TaskState;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) enum Guard {
    Always,
    States(&'static [&'static str]),
    Cancel,
    Supervisor,
}
#[derive(Clone, Debug)]
pub(super) enum Change {
    Task {
        id: String,
        state: String,
        birth: bool,
        guard: Guard,
    },
    Attempt {
        id: String,
        task: Option<String>,
        state: String,
    },
    ViaAttempt {
        id: String,
        state: String,
        guard: Guard,
    },
    CancelRun(String),
    CloseRound(String),
    Publication(String),
    /// Latest freeze for one run, plus the ids its payload lists as superseded.
    CandidateFrozen {
        candidate_id: String,
        superseded: Vec<String>,
    },
    CandidateRound {
        candidate_id: String,
    },
    CandidateAccepted {
        candidate_id: String,
    },
    CandidateStale {
        candidate_id: String,
        reason: String,
    },
    EvidenceInvalid {
        evidence_id: String,
    },
    RunCompleted {
        run_id: String,
    },
    BaselineProcessStart {
        run_id: String,
    },
    BaselineProcessEnd {
        run_id: String,
    },
    LastActivity {
        run_id: String,
        current: i64,
    },
}
fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str, String> {
    p[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing {key}"))
}
fn task(id: &str, state: &str, birth: bool, guard: Guard) -> Result<Change, String> {
    if id.is_empty() || TaskState::parse(state).is_none() {
        return Err("invalid task identity/state".into());
    }
    Ok(Change::Task {
        id: id.into(),
        state: state.into(),
        birth,
        guard,
    })
}
fn transition(p: &Value, changes: &mut Vec<Change>) -> Result<bool, String> {
    let Some(t) = p.get("task_transition") else {
        return Ok(false);
    };
    if !t.is_null() {
        let from = text(t, "from")?;
        if TaskState::parse(from).is_none() {
            return Err("invalid task_transition.from".into());
        }
        changes.push(task(
            text(p, "task_id")?,
            text(t, "to")?,
            false,
            Guard::Always,
        )?);
    }
    Ok(true)
}

/// Decode the complete semantic input before any derived write. Empty/invalid is not a SQL error.
pub(super) fn classify(kind: &str, p: &Value, run: Option<&str>) -> Result<Vec<Change>, String> {
    let mut c = Vec::new();
    match kind {
        "plan.imported" => {
            for member in p["tasks"].as_array().ok_or("missing tasks array")? {
                c.extend(array_member(kind, "tasks", member)?);
            }
        }
        "spec.drafting" | "spec_review.opened" | "task.consult" => {
            one(&mut c, p, "READY", true, Guard::Always)?
        }
        "verification.round_opened" => {
            let ts = p["tasks"].as_object().ok_or("missing verifier tasks")?;
            for role in ["qa", "reviewer"] {
                c.push(task(
                    ts.get(role)
                        .and_then(Value::as_str)
                        .ok_or("missing verifier identity")?,
                    "READY",
                    true,
                    Guard::Always,
                )?);
            }
        }
        "supervisor.allocated" => {
            one(&mut c, p, "LEASED", true, Guard::Always)?;
            c.push(Change::Attempt {
                id: text(p, "attempt_id")?.into(),
                task: Some(text(p, "task_id")?.into()),
                state: "PREPARED".into(),
            });
        }
        "attempt.created" | "attempt.moved" => {
            let state = text(
                p,
                if kind == "attempt.created" {
                    "state"
                } else {
                    "to"
                },
            )?;
            if AttemptState::parse(state).is_none() {
                return Err("invalid attempt state".into());
            }
            c.push(Change::Attempt {
                id: text(p, "attempt_id")?.into(),
                task: Some(text(p, "task_id")?.into()),
                state: state.into(),
            });
            transition(p, &mut c)?;
        }
        "decision.applied" => {
            if !p["task"].is_null() {
                c.push(task(
                    text(&p["task"], "task_id")?,
                    text(&p["task"], "to")?,
                    false,
                    Guard::Always,
                )?);
            }
            if let Some(id) = p["attempt_id"].as_str() {
                c.push(Change::Attempt {
                    id: id.into(),
                    task: None,
                    state: "PREPARED".into(),
                });
            }
        }
        "schedule.round" => {
            for member in p["promoted"]
                .as_array()
                .ok_or("missing promoted identities")?
            {
                c.extend(array_member(kind, "promoted", member)?);
            }
            one_selected(p, &mut c)?;
        }
        "spec.draft_dispatched" => one_selected(p, &mut c)?,
        "spec.draft_completed" => one(&mut c, p, "IMPLEMENTED", false, Guard::Always)?,
        "spec.draft_note" => one(&mut c, p, "READY", false, Guard::Always)?,
        "question.asked" if p["reason"] == "draft_question" => {
            one(&mut c, p, "BLOCKED", false, Guard::Always)?
        }
        "question.answered" => {
            let reason = p["reason"].as_str().unwrap_or_default();
            let choice = p["choice_id"].as_str().unwrap_or_default();
            if reason == "spec_approval" {
                one(
                    &mut c,
                    p,
                    if choice == "reject" {
                        "READY"
                    } else {
                        "ACCEPTED"
                    },
                    false,
                    Guard::Always,
                )?;
            } else if matches!(
                p["subject"].as_str(),
                Some("task" | "work" | "source" | "verifier")
            ) {
                let exit = p["exit"].as_str().ok_or("missing question exit")?;
                let state = match (exit, choice) {
                    ("cancel", _) | ("continue" | "rework", "cancel") => "CANCELLED",
                    ("reverify", "rework") => "READY",
                    ("reverify", _) => "VERIFYING",
                    ("continue" | "rework" | "source_rework" | "redispatch", _) => "READY",
                    _ => return Err(format!("unknown task question exit {exit}")),
                };
                one(&mut c, p, state, false, Guard::Always)?;
            }
        }
        "runner.refused" if p["reason"] == "repair_refused" => one(
            &mut c,
            p,
            "BLOCKED",
            false,
            Guard::States(&["LEASED", "RUNNING"]),
        )?,
        "attempt.tracking" => {
            if !transition(p, &mut c)? {
                c.push(Change::ViaAttempt {
                    id: text(p, "attempt_id")?.into(),
                    state: "RUNNING".into(),
                    guard: Guard::States(&["LEASED"]),
                });
            }
        }
        // A direct adapter settle emits task.implemented without changing its Task. The runner
        // records the actual transition on attempt.moved in that same transaction.
        "task.implemented" => {
            transition(p, &mut c)?;
        }
        "spec.draft_start_refused" => c.push(Change::ViaAttempt {
            id: text(p, "attempt_id")?.into(),
            state: "READY".into(),
            guard: Guard::States(&["LEASED", "RUNNING"]),
        }),
        "candidate_ready" => one(&mut c, p, "VERIFYING", false, Guard::Always)?,
        "spec_review.reported" => c.push(Change::ViaAttempt {
            id: text(p, "attempt_id")?.into(),
            state: "ACCEPTED".into(),
            guard: Guard::States(&["IMPLEMENTED"]),
        }),
        "spec_review.ended" => one(
            &mut c,
            p,
            "ACCEPTED",
            false,
            Guard::States(&["IMPLEMENTED"]),
        )?,
        "supervisor.turn_failed" | "task.cancelled" => {
            one(&mut c, p, "CANCELLED", false, Guard::Always)?
        }
        "supervisor.withdrawn" => {
            if !transition(p, &mut c)? {
                one(&mut c, p, "CANCELLED", false, Guard::States(&["LEASED"]))?;
            }
        }
        "task.retry_scheduled"
        | "task.rework"
        | "task.reverify"
        | "task.protocol_correction"
        | "task.superseded" => one(&mut c, p, "READY", false, Guard::Always)?,
        "task.blocked" => one(&mut c, p, "BLOCKED", false, Guard::Always)?,
        "task.unblocked" => one(
            &mut c,
            p,
            p["to"].as_str().unwrap_or("READY"),
            false,
            Guard::Always,
        )?,
        "need_decision" if p["task_id"].is_string() => {
            if !transition(p, &mut c)? {
                if matches!(
                    p["reason"].as_str(),
                    Some("local_repairs_exhausted" | "protocol_repairs_exhausted")
                ) || (p["reason"] == "reverify_exhausted"
                    && p.get("count").is_some()
                    && p.get("limit").is_some())
                {
                    return Err("ambiguous legacy repair: missing task_transition".into());
                }
                one(
                    &mut c,
                    p,
                    "BLOCKED",
                    false,
                    Guard::States(&[
                        "PENDING",
                        "READY",
                        "LEASED",
                        "RUNNING",
                        "IMPLEMENTED",
                        "VERIFYING",
                    ]),
                )?;
            }
        }
        "verification.round_closed" => {
            if let Some(ts) = p["tasks"].as_object() {
                for role in ["qa", "reviewer"] {
                    c.push(task(
                        ts.get(role)
                            .and_then(Value::as_str)
                            .ok_or("missing closed verifier")?,
                        "ACCEPTED",
                        false,
                        Guard::States(&["IMPLEMENTED"]),
                    )?);
                }
            } else {
                c.push(Change::CloseRound(text(p, "round_id")?.into()));
            }
            for member in p["published"]
                .as_array()
                .ok_or("missing published identities")?
            {
                c.extend(array_member(kind, "published", member)?);
            }
        }
        "evidence.recorded" if p["deferred_rows"] == false => {
            c.push(Change::Publication(text(p, "evidence_id")?.into()));
        }

        "task.accepted" => one(&mut c, p, "ACCEPTED", false, Guard::Always)?,
        "task.migrated" => {
            transition(p, &mut c)?;
        }
        "task.consult_finished" => {
            if !matches!(
                p["status"].as_str(),
                Some("CANCELLED" | "COMPLETED" | "FAILED" | "BLOCKED" | "INCOMPLETE")
            ) {
                return Err("unknown consultation status".into());
            }
            one(
                &mut c,
                p,
                if p["status"] == "CANCELLED" {
                    "CANCELLED"
                } else {
                    "IMPLEMENTED"
                },
                false,
                Guard::Always,
            )?;
        }
        "supervisor.rearmed" if p["attempt_id"].is_string() => c.push(Change::ViaAttempt {
            id: text(p, "attempt_id")?.into(),
            state: "CANCELLED".into(),
            guard: Guard::States(&[
                "PENDING",
                "READY",
                "LEASED",
                "RUNNING",
                "VERIFYING",
                "BLOCKED",
            ]),
        }),
        "pause.withdrawn" | "blocked.withdrawn" => {
            if !transition(p, &mut c)? {
                one(&mut c, p, "READY", false, Guard::Supervisor)?;
            }
        }
        "run.cancelled" => c.push(Change::CancelRun(
            run.ok_or("missing cancelled Run")?.into(),
        )),
        "reconcile.attempt" if !p["task"]["to"].is_null() => {
            one(&mut c, p, text(&p["task"], "to")?, false, Guard::Always)?
        }
        _ => {}
    }
    Ok(c)
}
fn one(
    c: &mut Vec<Change>,
    p: &Value,
    state: &str,
    birth: bool,
    guard: Guard,
) -> Result<(), String> {
    c.push(task(text(p, "task_id")?, state, birth, guard)?);
    Ok(())
}

pub(super) fn array_member(kind: &str, field: &str, member: &Value) -> Result<Vec<Change>, String> {
    let change = match (kind, field) {
        ("plan.imported", "tasks") => task(
            text(member, "task_id")?,
            text(member, "state")?,
            true,
            Guard::Always,
        )?,
        ("schedule.round", "promoted") => task(
            member.as_str().ok_or("invalid promoted identity")?,
            "READY",
            false,
            Guard::Always,
        )?,
        ("verification.round_closed", "published") => Change::Publication(
            member
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("invalid published identity")?
                .into(),
        ),
        _ => return Ok(Vec::new()),
    };
    Ok(vec![change])
}

fn one_selected(p: &Value, c: &mut Vec<Change>) -> Result<(), String> {
    c.push(task(text(p, "task_id")?, "LEASED", false, Guard::Always)?);
    c.push(Change::Attempt {
        id: text(p, "attempt_id")?.into(),
        task: Some(text(p, "task_id")?.into()),
        state: "PREPARED".into(),
    });
    Ok(())
}

type Meta = (String, String, bool, String, i64);
fn metadata(conn: &Connection, id: &str) -> Result<Option<Meta>, PersistError> {
    stmt(conn, StmtId::ImmutableTaskMeta)?
        .query_row([id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()
        .map_err(sqlite_error)
}
fn attempt_source(
    conn: &Connection,
    id: &str,
) -> Result<Option<(Option<String>, String)>, PersistError> {
    stmt(conn, StmtId::AttemptStartSource)?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sqlite_error)
}
/// Resolve only immutable identities, and validate the whole change set before writing any member.
pub(super) fn resolve(
    conn: &Connection,
    generation: i64,
    changes: Vec<Change>,
) -> Result<Result<Vec<Change>, String>, PersistError> {
    let mut out = Vec::new();
    for change in changes {
        match change {
            Change::Task { ref id, .. } if metadata(conn, id)?.is_none() => {
                return Ok(Err(format!("missing immutable Task {id}")));
            }
            Change::ViaAttempt { id, state, guard } => {
                let Some((_, task)) = attempt_source(conn, &id)? else {
                    return Ok(Err(format!("missing immutable Attempt {id}")));
                };
                out.push(Change::Task {
                    id: task,
                    state,
                    birth: false,
                    guard,
                });
                continue;
            }
            Change::Attempt {
                ref id, ref task, ..
            } => {
                let Some((_, owner)) = attempt_source(conn, id)? else {
                    return Ok(Err(format!("missing immutable Attempt {id}")));
                };
                if task.as_ref().is_some_and(|t| t != &owner) {
                    return Ok(Err(format!("Attempt {id} belongs to another Task")));
                }
            }
            ref found @ (Change::CandidateFrozen { .. }
            | Change::CandidateRound { .. }
            | Change::CandidateAccepted { .. }
            | Change::CandidateStale { .. }
            | Change::EvidenceInvalid { .. }
            | Change::RunCompleted { .. }
            | Change::BaselineProcessStart { .. }
            | Change::BaselineProcessEnd { .. }
            | Change::LastActivity { .. }) => {
                if let Some(reason) = super::baseline::missing_identity(conn, found)? {
                    return Ok(Err(reason));
                }
            }
            Change::CloseRound(id) => {
                let source: Option<(i64, Option<String>, String)> =
                    stmt(conn, StmtId::SourceEventById)?
                        .query_row([crate::ids::child_id(&id, "opened")], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                        })
                        .optional()
                        .map_err(sqlite_error)?;
                let Some((birth, Some(run), kind)) = source else {
                    return Ok(Err(format!("missing round {id}")));
                };
                if kind != "verification.round_opened" {
                    return Ok(Err(format!("wrong source kind for round {id}")));
                }
                // The opened event has already projected exactly its two immutable births.
                // Resolve their explicit identities, never a task-id suffix or the whole old payload.
                let members = stmt(conn, StmtId::HistoricalTaskSameSeq)?
                    .query_map(params![generation, run, birth, "", birth, 3], |r| {
                        r.get::<_, String>(1)
                    })
                    .map_err(sqlite_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(sqlite_error)?;
                if members.len() != 2 {
                    return Ok(Err(format!("missing verifier birth set for round {id}")));
                }
                let mut roles = Vec::new();
                for task_id in members {
                    let Some((_, role, _, _, _)) = metadata(conn, &task_id)? else {
                        return Ok(Err(format!("missing verifier {task_id}")));
                    };
                    roles.push(role);
                    out.push(Change::Task {
                        id: task_id,
                        state: "ACCEPTED".into(),
                        birth: false,
                        guard: Guard::States(&["IMPLEMENTED"]),
                    });
                }
                roles.sort();
                if roles != ["qa", "reviewer"] {
                    return Ok(Err(format!("invalid verifier roles for round {id}")));
                }
                continue;
            }
            _ => {}
        }
        out.push(change);
    }
    Ok(Ok(out))
}

pub(super) fn apply(
    conn: &Connection,
    g: i64,
    seq: i64,
    changes: &[Change],
) -> Result<(), PersistError> {
    for c in changes {
        apply_one(conn, g, seq, c)?;
    }
    winners(conn, g, seq)?;
    Ok(())
}
pub(super) fn apply_one(
    conn: &Connection,
    g: i64,
    seq: i64,
    c: &Change,
) -> Result<(), PersistError> {
    match c {
        Change::Task {
            id,
            state,
            birth,
            guard,
        } => {
            let Some((run, role, _, _, _)) = metadata(conn, id)? else {
                return Err(PersistError::IntegrityViolation(format!(
                    "missing Task {id}"
                )));
            };
            let old: Option<String> = stmt(conn, StmtId::TaskHeadGet)?
                .query_row(params![g, id], |r| r.get(0))
                .optional()
                .map_err(sqlite_error)?;
            let accepted = match guard {
                Guard::Always => true,
                Guard::States(states) => old.as_ref().is_some_and(|s| states.contains(&s.as_str())),
                Guard::Cancel => {
                    !matches!(old.as_deref(), Some("ACCEPTED" | "CANCELLED"))
                        && !(old.as_deref() == Some("IMPLEMENTED")
                            && stmt(conn, StmtId::EffectiveEventAtH)?
                                .query_row(
                                    params![
                                        g,
                                        crate::ids::child_id(id, "consult/finished"),
                                        "task.consult_finished",
                                        seq - 1
                                    ],
                                    |_| Ok(()),
                                )
                                .optional()
                                .map_err(sqlite_error)?
                                .is_some())
                }
                Guard::Supervisor => old.as_ref().is_some_and(|s| s == "LEASED"),
            };
            if accepted {
                let state = if matches!(guard, Guard::Supervisor) && role == "commander" {
                    "CANCELLED"
                } else {
                    state
                };
                snapshot(conn, g, seq, id, &run, state, *birth)?;
            }
        }
        Change::Attempt { id, state, .. } => {
            let Some((start, task)) = attempt_source(conn, id)? else {
                return Err(PersistError::IntegrityViolation(format!(
                    "missing Attempt {id}"
                )));
            };
            let start = if state == "PREPARED" { None } else { start };
            crate::persistence::writer::write_stmt(
                &mut *stmt(conn, StmtId::AttemptHeadUpsert)?,
                params![g, id, task, state, start],
            )?;
            let state: Option<String> = stmt(conn, StmtId::TaskHeadGet)?
                .query_row(params![g, task], |r| r.get(0))
                .optional()
                .map_err(sqlite_error)?;
            if let Some(state) = state {
                let meta = metadata(conn, &task)?.ok_or_else(|| {
                    PersistError::IntegrityViolation("missing Attempt Task".into())
                })?;
                snapshot(conn, g, seq, &task, &meta.0, &state, false)?;
            }
        }
        Change::CancelRun(run) => {
            let mut key = (0, String::new());
            loop {
                let page = birth_page(conn, g, run, seq - 1, &key, 100)?;
                if page.is_empty() {
                    break;
                }
                for (birth, id) in page {
                    apply_one(
                        conn,
                        g,
                        seq,
                        &Change::Task {
                            id: id.clone(),
                            state: "CANCELLED".into(),
                            birth: false,
                            guard: Guard::Cancel,
                        },
                    )?;
                    key = (birth, id);
                }
            }
        }
        Change::Publication(id) => {
            crate::persistence::writer::write_stmt(
                &mut *stmt(conn, StmtId::PublicationInsert)?,
                params![g, id, seq],
            )?;
        }
        Change::CandidateFrozen { .. }
        | Change::CandidateRound { .. }
        | Change::CandidateAccepted { .. }
        | Change::CandidateStale { .. }
        | Change::EvidenceInvalid { .. }
        | Change::RunCompleted { .. }
        | Change::BaselineProcessStart { .. }
        | Change::BaselineProcessEnd { .. }
        | Change::LastActivity { .. } => super::baseline::apply_change(conn, g, seq, c)?,
        Change::ViaAttempt { .. } | Change::CloseRound(_) => {
            return Err(PersistError::IntegrityViolation(
                "unresolved UI change".into(),
            ));
        }
    }
    Ok(())
}
fn snapshot(
    conn: &Connection,
    g: i64,
    seq: i64,
    id: &str,
    run: &str,
    state: &str,
    birth: bool,
) -> Result<(), PersistError> {
    let running: Vec<(String, Option<String>)> = stmt(conn, StmtId::RunningAttemptSummary)?
        .query_map(params![g, id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    let unique = if running.len() == 1 {
        Some(&running[0])
    } else {
        None
    };
    let instant = unique
        .and_then(|a| a.1.as_deref())
        .and_then(super::super::ui_task::parse_utc_instant);
    let (sec, ns) = instant.unwrap_or_default();
    let sec = i64::try_from(sec)
        .map_err(|_| PersistError::IntegrityViolation("start seconds overflow".into()))?;
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::TaskHeadUpsert)?,
        params![g, id, run, state, instant.is_some(), sec, ns],
    )?;
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::TaskFactUpsert)?,
        params![
            g,
            seq,
            id,
            run,
            birth,
            state,
            running.len() as i64,
            unique.map(|a| &a.0),
            instant.is_some(),
            sec,
            ns
        ],
    )?;
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::PendingRunInsert)?,
        params![g, seq, run],
    )?;
    Ok(())
}
pub(super) fn birth_page(
    conn: &Connection,
    g: i64,
    run: &str,
    h: i64,
    key: &(i64, String),
    limit: i64,
) -> Result<Vec<(i64, String)>, PersistError> {
    birth_page_counted(conn, g, run, h, key, limit, None)
}
fn birth_page_counted(
    conn: &Connection,
    g: i64,
    run: &str,
    h: i64,
    key: &(i64, String),
    limit: i64,
    mut stats: Option<&mut super::super::pages::QueryStats>,
) -> Result<Vec<(i64, String)>, PersistError> {
    if !(1..=500).contains(&limit) {
        return Err(PersistError::IntegrityViolation(
            "birth page limit must be 1..=500".into(),
        ));
    }
    let mut page = Vec::new();
    for id in [StmtId::HistoricalTaskSameSeq, StmtId::HistoricalTaskPage] {
        let mut statement = stmt(conn, id)?;
        let rows = if id == StmtId::HistoricalTaskSameSeq {
            statement.query_map(params![g, run, key.0, key.1, h, limit], birth_row)
        } else {
            statement.query_map(
                params![g, run, key.0, h, limit - page.len() as i64],
                birth_row,
            )
        }
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
        if let Some(s) = stats.as_deref_mut() {
            s.rows_read += rows.len();
            s.record_stmt(&statement);
        }
        page.extend(rows);
        if page.len() == limit as usize {
            break;
        }
    }
    Ok(page)
}
fn birth_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, String)> {
    Ok((r.get(0)?, r.get(1)?))
}
pub(super) fn winners(conn: &Connection, g: i64, seq: i64) -> Result<(), PersistError> {
    loop {
        let runs: Vec<String> = stmt(conn, StmtId::PendingRunPage)?
            .query_map(params![g, seq, "", 100], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?;
        if runs.is_empty() {
            break;
        }
        for run in runs {
            winner(conn, g, seq, &run)?;
        }
    }
    Ok(())
}

pub(super) fn winner(conn: &Connection, g: i64, seq: i64, run: &str) -> Result<(), PersistError> {
    let winner: Option<String> = stmt(conn, StmtId::TaskHeadWinner)?
        .query_row(params![g, run], |r| r.get(0))
        .optional()
        .map_err(sqlite_error)?;
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::WinnerInsert)?,
        params![g, run, seq, winner],
    )?;
    crate::persistence::writer::write_stmt(
        &mut *stmt(conn, StmtId::PendingRunDelete)?,
        params![g, seq, run],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_064_01_cr044_immutable_birth_deep_cursor_limit_500_n16()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut measured = Vec::new();
        for n in [1000, 16000] {
            let conn = super::super::tests::db()?;
            conn.execute_batch("BEGIN; INSERT INTO events(seq,project_id,event_id,run_id,kind,payload_json,created_at) VALUES(1,'p','birth1','r','plan.imported','{}','now'),(2,'p','birth2','r','plan.imported','{}','now');")?;
            for i in 0..n {
                let id = format!("t{i:06}");
                let seq = if i < n / 2 { 1 } else { 2 };
                conn.execute(
                    "INSERT INTO ui_task_facts VALUES(1,?1,?2,'r',1,'READY',0,NULL,0,0,0)",
                    params![seq, id],
                )?;
                conn.execute(
                    "INSERT INTO ui_task_heads VALUES(1,?1,'r','CANCELLED',0,0,0)",
                    [id],
                )?;
            }
            conn.execute_batch("COMMIT")?;
            let mut costs = Vec::new();
            for limit in [1, 500] {
                for (seq, after, h) in [
                    (0, String::new(), 2),
                    (1, format!("t{:06}", n / 2 - 501), 2),
                    (1, format!("t{:06}", n / 2 - 1), 2),
                    (2, format!("t{:06}", n - 501), 2),
                    (2, String::new(), 1),
                ] {
                    let mut stats = super::super::super::pages::QueryStats::default();
                    let page = birth_page_counted(
                        &conn,
                        1,
                        "r",
                        h,
                        &(seq, after.clone()),
                        limit,
                        Some(&mut stats),
                    )?;
                    assert_eq!(page.len(), if h == 1 { 0 } else { limit as usize });
                    assert!(
                        page.iter()
                            .all(|(s, id)| *s <= h && (*s > seq || id > &after))
                    );
                    assert!(
                        stats.statements <= 2
                            && stats.rows_read <= limit as usize
                            && stats.fullscan_steps == 0
                    );
                    eprintln!(
                        "CR044_BIRTH_BUDGET n={n} limit={limit} key={seq}/{after} h={h} stats={stats:?}"
                    );
                    costs.push(stats);
                }
            }
            measured.push(costs);
        }
        for (a, b) in measured[0].iter().zip(&measured[1]) {
            assert!(b.vm_steps * 2 <= a.vm_steps * 3, "N={a:?} 16N={b:?}");
        }
        Ok(())
    }
}
