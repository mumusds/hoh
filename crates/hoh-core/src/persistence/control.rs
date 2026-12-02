//! Pause and cancel apart from the scheduler (REQ-043, docs/adr/ADR-021.md decisions 7 and 8): the record of one
//! cancel pass over an attempt's processes, and the run's last cancel transaction once nothing of it runs.

use super::attempts::{self, AttemptFacts, AttemptMove};
use super::writer::{self, Change, Commit, Ctx, Intent, NewEvent, StateCas};
use super::{PersistError, sqlite_error};
use crate::cancel::{PassEnd, Signal};
use crate::ids::child_id;
use crate::lifecycle::{AttemptState, Lifecycle};
use crate::protocol::{RunState, TaskState};
use crate::time::rfc3339_utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::time::SystemTime;

/// One cancel pass over an attempt's processes, as the host drove it (ADR-021 decision 8c).
#[derive(Debug, Clone, PartialEq)]
pub struct CancelPass {
    pub attempt_id: String,
    /// What was sent, when, in order.
    pub sent: Vec<(Signal, SystemTime)>,
    /// Its SIGTERM may have missed some of the attempt's processes: recorded as a `cancel.diagnostic` (CGW-50).
    pub term_incomplete: bool,
    pub end: PassEnd,
    /// When the pass ended.
    pub at: SystemTime,
    /// The workspace's record, taken after the pass found the group empty: a pass that ends the writer lease's RUNNING
    /// holder needs it (REQ-019 behaviour 6, docs/adr/ADR-024.md decision 9); `None` until the store asks for it.
    pub workspace: Option<Value>,
    /// What held its termination proof, to be recorded as a `cancel.diagnostic` PROOF_HELD (DC-FLAKE35): `None` when
    /// there is nothing new to say.
    pub held: Option<crate::cancel::Held>,
}

/// What [`finish_cancel`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// The run is CANCELLED.
    Cancelled,
    /// Attempts of it still start or run: the run stays CANCEL_REQUESTED.
    Running(usize),
    /// The run is not cancelling (anymore).
    NotCancelling,
    /// The run cannot end yet (docs/adr/ADR-031.md decision 4): a round of it cannot close, its candidate's check
    /// records still pending and it not superseded, or its supervisor has more events to take in than the end commit
    /// takes in. Nothing was written; the run stays CANCEL_REQUESTED until the recovery or the supervisor's steps catch
    /// up.
    Recovering,
}

/// What [`pause_step`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseStep {
    /// The run is PAUSED: nothing of it starts or runs.
    Paused,
    /// Attempts of it still start or run: the run stays PAUSE_REQUESTED until they end (they are not interrupted).
    Running(usize),
    /// The run is not pausing (anymore).
    NotPausing,
}

pub(super) enum ControlJob {
    /// The attempts of a run that start or run.
    Running(String),
    PauseStep {
        run_id: String,
        at: SystemTime,
    },
    CancelPass(CancelPass),
    FinishCancel {
        run_id: String,
        workspace: Value,
        /// The candidates with check records still to be recorded (`.hoh/pending/`).
        pending: std::collections::BTreeSet<String>,
        at: SystemTime,
    },
}

pub(super) enum ControlDone {
    Recorded(i64),
    Finished(Finished),
    Paused(PauseStep),
    Running(Vec<super::AttemptRow>),
}

pub(super) fn run(
    conn: &mut Connection,
    job: ControlJob,
    ctx: &Ctx<'_>,
) -> Result<ControlDone, PersistError> {
    match job {
        ControlJob::Running(run_id) => running_attempts(conn, &run_id).map(ControlDone::Running),
        ControlJob::PauseStep { run_id, at } => {
            pause_step(conn, &run_id, at, ctx).map(ControlDone::Paused)
        }
        ControlJob::CancelPass(pass) => record_pass(conn, &pass, ctx).map(ControlDone::Recorded),
        ControlJob::FinishCancel {
            run_id,
            workspace,
            pending,
            at,
        } => finish_cancel(conn, &run_id, &workspace, &pending, at, ctx).map(ControlDone::Finished),
    }
}

/// Active cancellation requests, read without a reconcile job or a write transaction (ADR-033 Q10).
pub(super) fn requested_attempts(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<(String, String)>, PersistError> {
    conn.prepare(
        "SELECT r.run_id,a.attempt_id FROM attempts a JOIN tasks t ON t.task_id=a.task_id \
         JOIN runs r ON r.run_id=t.run_id WHERE r.project_id=?1 AND a.cancel_requested=1 \
         AND a.state IN ('PREPARED','STARTING','RUNNING') ORDER BY r.run_id,a.attempt_id",
    )
    .map_err(sqlite_error)?
    .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))
    .map_err(sqlite_error)?
    .collect::<Result<_, _>>()
    .map_err(sqlite_error)
}

/// The attempts of run `run_id` that start or run, oldest first (what a cancel must stop, ADR-021 decision 8).
pub(super) fn running_attempts(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<super::AttemptRow>, PersistError> {
    let ids: Vec<String> = {
        let mut statement = conn
            .prepare(
                "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 \
                 AND a.state IN ('STARTING', 'RUNNING') ORDER BY a.rowid",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    let mut rows = Vec::with_capacity(ids.len());
    for id in ids {
        rows.extend(attempts::read_attempt(conn, &id)?);
    }
    Ok(rows)
}

/// Why PREPARED dispatches are withdrawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Withdraw {
    /// A pause: every one.
    Pause,
    /// The run enters BLOCKED: the decision-class ones; a dispatch whose notice carries an `origin` is runtime-class
    /// and stays (docs/adr/ADR-025.md decision 3, CR-003).
    Blocked,
}

/// Withdraw run `run_id`'s PREPARED dispatches for `why`, in the caller's transaction: each attempt CANCELLED, its
/// notice settled, its task READY again, nothing counted (docs/adr/ADR-021.md decision 7). The task moves and the
/// events.
pub(super) fn withdraw(
    tx: &rusqlite::Transaction<'_>,
    project_id: &str,
    run_id: &str,
    at: &str,
    why: Withdraw,
    ctx: &Ctx<'_>,
) -> Result<(Vec<StateCas>, Vec<NewEvent>), PersistError> {
    let prepared: Vec<(String, String, String, i64)> = {
        let mut statement = tx
            .prepare(
                "SELECT a.attempt_id, a.task_id, t.state, t.revision FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = ?1 AND a.state = 'PREPARED' AND (?2 OR NOT EXISTS (SELECT 1 FROM outbox o \
                 WHERE json_extract(o.payload_json, '$.notice') IS 'runtime' AND json_extract(o.payload_json, '$.kind') IS 'dispatch' \
                 AND json_extract(o.payload_json, '$.attempt_id') = a.attempt_id \
                 AND json_extract(o.payload_json, '$.origin') IS NOT NULL)) ORDER BY a.rowid",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id, why == Withdraw::Pause], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    let (kind, suffix) = match why {
        Withdraw::Pause => (
            crate::kinds::ProducedEventKind::PauseWithdrawn,
            "pause/withdrawn",
        ),
        Withdraw::Blocked => (
            crate::kinds::ProducedEventKind::BlockedWithdrawn,
            "blocked/withdrawn",
        ),
    };
    let mut cas = Vec::new();
    let mut events = Vec::new();
    for (attempt_id, task_id, task_state, task_revision) in prepared {
        attempts::move_attempt(
            tx,
            &AttemptMove {
                attempt_id: attempt_id.clone(),
                from: AttemptState::Prepared,
                to: AttemptState::Cancelled,
                facts: AttemptFacts {
                    ended_at: Some(at.to_owned()),
                    ..AttemptFacts::default()
                },
            },
            ctx,
        )?;
        tx.execute(
            "UPDATE outbox SET state = 'ACKED', next_retry_at = NULL WHERE state = 'PENDING' \
             AND json_extract(payload_json, '$.notice') IS 'runtime' AND json_extract(payload_json, '$.kind') IS 'dispatch' \
             AND json_extract(payload_json, '$.attempt_id') = ?1",
            params![attempt_id],
        )
        .map_err(sqlite_error)?;
        let mut task_transition = Value::Null;
        if writer::parse::<TaskState>(&task_state)? == TaskState::Leased {
            // A withdrawn supervision turn's task is CANCELLED, never READY: its wake is rearmed instead
            // (docs/adr/ADR-025.md decision 3).
            let to = if super::wakes::is_supervision(tx, &task_id)? {
                TaskState::Cancelled
            } else {
                TaskState::Ready
            };
            task_transition = json!({"from":task_state,"to":to.as_str()});
            cas.push(StateCas {
                id: task_id.clone(),
                expected_revision: task_revision,
                change: Change::Task(to),
            });
        }
        events.push(NewEvent {
            intent: Intent::Progress,
            project_id: project_id.to_owned(),
            event_id: child_id(&attempt_id, suffix),
            run_id: Some(run_id.to_owned()),
            kind,
            payload: json!({"attempt_id": attempt_id, "task_id": task_id,"task_transition":task_transition}),
        });
    }
    Ok((cas, events))
}

/// A pausing run's step (REQ-043 behaviour 1, docs/adr/ADR-021.md decision 7): its dispatches not yet taken are
/// withdrawn (the attempt CANCELLED, its task READY again, its notice acknowledged; not counted as a failure), and once
/// none of its attempts starts or runs (the safe point: an attempt is never interrupted) it is PAUSED, its pause notice
/// acknowledged.
fn pause_step(
    conn: &mut Connection,
    run_id: &str,
    at: SystemTime,
    ctx: &Ctx<'_>,
) -> Result<PauseStep, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let run: Option<(String, i64, String)> = tx
        .query_row(
            "SELECT state, revision, project_id FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, revision, project_id)) = run else {
        return Err(PersistError::RunNotFound(run_id.to_owned()));
    };
    if writer::parse::<RunState>(&state)? != RunState::PauseRequested {
        return Ok(PauseStep::NotPausing);
    }
    let (mut cas, mut events) = withdraw(
        &tx,
        &project_id,
        run_id,
        &rfc3339_utc(at),
        Withdraw::Pause,
        ctx,
    )?;
    let running: i64 = tx
        .query_row(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 \
             AND a.state IN ('STARTING', 'RUNNING')",
            params![run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    // A baseline test command of the run counts while its process is not known to have ended: the run is not PAUSED
    // while it can still write the project (docs/adr/ADR-039.md decision 8, DC-T07 (2)).
    let running = running.saturating_add(
        i64::try_from(super::baseline::unsettled_count(&tx, run_id)?).unwrap_or(i64::MAX),
    );
    let step = if running > 0 {
        PauseStep::Running(usize::try_from(running).unwrap_or(usize::MAX))
    } else {
        cas.push(StateCas {
            id: run_id.to_owned(),
            expected_revision: revision,
            change: Change::Run(RunState::Paused),
        });
        let number: i64 = tx
            .query_row(
                "SELECT count(*) FROM events WHERE run_id = ?1 AND kind = 'run.paused'",
                params![run_id],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        events.push(NewEvent {
            intent: Intent::Progress,
            project_id: project_id.clone(),
            event_id: child_id(run_id, &format!("paused/{number}")),
            run_id: Some(run_id.to_owned()),
            kind: crate::kinds::ProducedEventKind::RunPaused,
            payload: json!({"state": "PAUSED", "at": rfc3339_utc(at)}),
        });
        tx.execute(
            "UPDATE outbox SET state = 'ACKED', next_retry_at = NULL WHERE run_id = ?1 AND state = 'PENDING' \
             AND json_extract(payload_json, '$.kind') = 'run.control' \
             AND json_extract(payload_json, '$.control') = 'PAUSE_REQUESTED'",
            params![run_id],
        )
        .map_err(sqlite_error)?;
        PauseStep::Paused
    };
    if !cas.is_empty() || !events.is_empty() {
        writer::write(
            &tx,
            &Commit {
                cas,
                events,
                ..Commit::default()
            },
            ctx,
        )?;
        super::writer::commit_unhooked(tx, ctx)?;
    }
    Ok(step)
}

/// The steps of one pass and how it ended, committed together in their order (ADR-019 decision 7); a pass that found
/// the group empty ends the attempt CANCELLED with its time charged (ADR-020 decision 7) and its leases released.
fn record_pass(
    conn: &mut Connection,
    pass: &CancelPass,
    ctx: &Ctx<'_>,
) -> Result<i64, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let row: Option<(String, String, String, String)> = tx
        .query_row(
            "SELECT a.state, a.task_id, t.run_id, r.project_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             JOIN runs r ON r.run_id = t.run_id WHERE a.attempt_id = ?1",
            params![pass.attempt_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, _task_id, run_id, project_id)) = row else {
        return Err(PersistError::IntegrityViolation(format!(
            "no attempt {}",
            pass.attempt_id
        )));
    };
    let state = writer::parse::<AttemptState>(&state)?;
    let number: i64 = tx
        .query_row(
            "SELECT count(*) FROM events WHERE kind IN ('cancel.reaped', 'cancel.lost', 'cancel.unreaped') \
             AND json_extract(payload_json, '$.attempt_id') = ?1",
            params![pass.attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let event = |kind: crate::kinds::ProducedEventKind, suffix: &str, at: SystemTime| NewEvent {
        intent: Intent::Progress,
        project_id: project_id.clone(),
        event_id: child_id(&pass.attempt_id, &format!("cancel/{number}/{suffix}")),
        run_id: Some(run_id.clone()),
        kind,
        payload: json!({
            "attempt_id": pass.attempt_id,
            "at": rfc3339_utc(at),
            "at_ms": at.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()),
        }),
    };
    let mut events: Vec<NewEvent> = pass
        .sent
        .iter()
        .map(|(signal, at)| {
            event(
                crate::kinds::ProducedEventKind::from_cancel_signal(*signal),
                signal.as_str(),
                *at,
            )
        })
        .collect();
    // Its SIGTERM may have missed some of the attempt's processes (CGW-50, docs/adr/ADR-021.md decision 8d): said
    // whether or not it reached any, as stop() records `cgroup_sigterm_incomplete` on the other paths.
    if pass.term_incomplete {
        events.push(NewEvent {
            intent: Intent::Record,
            project_id: project_id.clone(),
            event_id: child_id(&pass.attempt_id, &format!("cancel/{number}/sigterm_incomplete")),
            run_id: Some(run_id.clone()),
            kind: crate::kinds::ProducedEventKind::CancelDiagnostic,
            payload: json!({
                "code": "CGROUP_SIGTERM_INCOMPLETE", "attempt_id": pass.attempt_id,
                "detail": "its SIGTERM may have missed some of its processes: the walk of its cgroup left part of the \
                           subtree (not read, or its time budget spent); the SIGKILL step's cgroup.kill covers it",
            }),
        });
    }
    // What holds its termination proof, when it changed (DC-FLAKE35, docs/adr/ADR-021.md decision 8d): this user's
    // processes by pid, name, start time and reason; never a command line or an environment.
    if let Some(held) = &pass.held {
        events.push(NewEvent {
            intent: Intent::Record,
            project_id: project_id.clone(),
            event_id: child_id(&pass.attempt_id, &format!("cancel/{number}/proof_held")),
            run_id: Some(run_id.clone()),
            kind: crate::kinds::ProducedEventKind::CancelDiagnostic,
            payload: json!({
                "code": "PROOF_HELD", "attempt_id": pass.attempt_id, "holders": held.holders, "more": held.more,
                "detail": if held.is_empty() {
                    "no process in particular holds its termination proof any more; the proof is not complete yet"
                } else {
                    "its group is empty but its termination proof waits for these processes, which may be its own: \
                     end them or let them exit"
                },
            }),
        });
    }
    let end_suffix = match pass.end {
        PassEnd::Empty => "reaped",
        PassEnd::Lost => "lost",
        PassEnd::Unreaped => "unreaped",
    };
    events.push(event(
        crate::kinds::ProducedEventKind::from_cancel_end(pass.end),
        end_suffix,
        pass.at,
    ));
    let ends = pass.end == PassEnd::Empty
        && matches!(
            state,
            AttemptState::Prepared | AttemptState::Starting | AttemptState::Running
        );
    // Its work, started and never observed, is not known to have happened or not (ADR-021 decision 8e), named as the
    // runner's end and a reconcile name it (docs/adr/ADR-022.md decision 12 v3, M2T07R-552).
    let unknown = if ends {
        attempts::started_effects(&tx, &pass.attempt_id)?
    } else {
        Vec::new()
    };
    if !unknown.is_empty() {
        events.push(NewEvent {
            intent: Intent::Record,
            project_id: project_id.clone(),
            event_id: child_id(&pass.attempt_id, &format!("cancel/{number}/diagnostic")),
            run_id: Some(run_id.clone()),
            kind: crate::kinds::ProducedEventKind::CancelDiagnostic,
            payload: json!({
                "code": "UNKNOWN_EFFECT", "attempt_id": pass.attempt_id, "effect_keys": unknown,
                "detail": "cancelled with effects started and never observed: what they did is not known",
            }),
        });
    }
    // The pass's steps first, then its end: the workspace's record a writer's end carries follows the stop it was
    // taken after (docs/adr/ADR-024.md decision 9, M2T17FR-51).
    let done = writer::write(
        &tx,
        &Commit {
            events,
            ..Commit::default()
        },
        ctx,
    )?;
    if ends {
        attempts::move_attempt(
            &tx,
            &AttemptMove {
                attempt_id: pass.attempt_id.clone(),
                from: state,
                to: AttemptState::Cancelled,
                facts: AttemptFacts {
                    ended_at: Some(rfc3339_utc(pass.at)),
                    workspace: pass.workspace.clone(),
                    ..AttemptFacts::default()
                },
            },
            ctx,
        )?;
        attempts::effects_unknown(&tx, &pass.attempt_id)?;
        super::retry::accrue_wall(&tx, &run_id, &pass.attempt_id, pass.at, None)?;
    }
    super::writer::commit_unhooked(tx, ctx)?;
    Ok(done.event_seqs.last().copied().unwrap_or(0))
}

/// The run's last cancel transaction (ADR-021 decision 8f), once none of its attempts starts or runs: its workspace
/// record, its attempts not yet started and its open tasks CANCELLED, its pending control notices acknowledged, then
/// its verification reconciled while it is still cancelling — every open round closed superseded, its handoffs
/// rejected (docs/adr/ADR-031.md decision 4, M2T13D-302) — and only then the run CANCELLED, its run.result last. A
/// round whose candidate is in `pending` and was not superseded cannot close yet: then nothing is committed and the
/// run stays CANCEL_REQUESTED ([`Finished::Recovering`]). No candidate is marked verified (REQ-043 behaviour 4).
fn finish_cancel(
    conn: &mut Connection,
    run_id: &str,
    workspace: &Value,
    pending: &std::collections::BTreeSet<String>,
    at: SystemTime,
    ctx: &Ctx<'_>,
) -> Result<Finished, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let run: Option<(String, i64, String)> = tx
        .query_row(
            "SELECT state, revision, project_id FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, _, project_id)) = run else {
        return Err(PersistError::RunNotFound(run_id.to_owned()));
    };
    if writer::parse::<RunState>(&state)? != RunState::CancelRequested {
        return Ok(Finished::NotCancelling);
    }
    // Its end commit takes in what its supervisor has not yet, at most one step's batch (docs/adr/ADR-031.md decision
    // 4, M2T13D-700): more, and it waits for the steps to take it in.
    let limit = ctx.unread_limit();
    if super::supervise::unread_wakes(&tx, run_id, limit)? > limit {
        return Ok(Finished::Recovering);
    }
    let running: i64 = tx
        .query_row(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 \
             AND a.state IN ('STARTING', 'RUNNING')",
            params![run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    // Nor CANCELLED while a baseline test process of the run is not known to have ended (DC-T07 (2), CONTRACT 13).
    let running = running.saturating_add(
        i64::try_from(super::baseline::unsettled_count(&tx, run_id)?).unwrap_or(i64::MAX),
    );
    if running > 0 {
        return Ok(Finished::Running(
            usize::try_from(running).unwrap_or(usize::MAX),
        ));
    }
    let prepared: Vec<String> = {
        let mut statement = tx
            .prepare(
                "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 \
                 AND a.state = 'PREPARED' ORDER BY a.rowid",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    for attempt_id in prepared {
        attempts::move_attempt(
            &tx,
            &AttemptMove {
                attempt_id,
                from: AttemptState::Prepared,
                to: AttemptState::Cancelled,
                facts: AttemptFacts {
                    ended_at: Some(rfc3339_utc(at)),
                    ..AttemptFacts::default()
                },
            },
            ctx,
        )?;
    }
    let tasks: Vec<(String, i64)> = {
        let mut statement = tx
            .prepare(
                "SELECT task_id, revision FROM tasks t WHERE run_id = ?1 AND state NOT IN ('ACCEPTED', 'CANCELLED') AND NOT EXISTS(SELECT 1 FROM events e WHERE e.kind='task.consult_finished' AND json_extract(e.payload_json,'$.task_id')=t.task_id) \
                 ORDER BY created_seq, task_id",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    tx.execute(
        "UPDATE outbox SET state = 'ACKED' WHERE run_id = ?1 AND state = 'PENDING' \
         AND json_extract(payload_json, '$.kind') = 'run.control'",
        params![run_id],
    )
    .map_err(sqlite_error)?;
    writer::write(
        &tx,
        &Commit {
            cas: tasks
                .into_iter()
                .map(|(id, expected_revision)| StateCas {
                    id,
                    expected_revision,
                    change: Change::Task(TaskState::Cancelled),
                })
                .collect(),
            ..Commit::default()
        },
        ctx,
    )?;
    // Its verification, while it is still cancelling: the rounds close superseded, in this transaction.
    super::closing::reconcile_in(&tx, run_id, pending, ctx)?;
    if super::closing::open_rounds(&tx, run_id)? > 0 {
        return Ok(Finished::Recovering);
    }
    let revision: i64 = tx
        .query_row(
            "SELECT revision FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let cas = vec![StateCas {
        id: run_id.to_owned(),
        expected_revision: revision,
        change: Change::Run(RunState::Cancelled),
    }];
    // The logs kept with the workspace record: each attempt's raw log (REQ-043 behaviour 4).
    let logs: Vec<Value> = {
        let mut statement = tx
            .prepare(
                "SELECT a.attempt_id, a.raw_log_path FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = ?1 ORDER BY a.rowid",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id], |r| {
                Ok(json!({"attempt_id": r.get::<_, String>(0)?, "raw_log_path": r.get::<_, Option<String>>(1)?}))
            })
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    let mut workspace = workspace.clone();
    if let Some(record) = workspace.as_object_mut() {
        record.insert("logs".to_owned(), Value::Array(logs));
    }
    let event = |kind: crate::kinds::ProducedEventKind, payload: Value| NewEvent {
        intent: Intent::Progress,
        project_id: project_id.clone(),
        event_id: child_id(run_id, kind.as_str()),
        run_id: Some(run_id.to_owned()),
        kind,
        payload,
    };
    writer::write(
        &tx,
        &Commit {
            cas,
            events: vec![
                event(crate::kinds::ProducedEventKind::CancelWorkspace, workspace),
                event(
                    crate::kinds::ProducedEventKind::RunCancelled,
                    json!({"state": "CANCELLED", "at": rfc3339_utc(at)}),
                ),
            ],
            ..Commit::default()
        },
        ctx,
    )?;
    super::writer::commit_unhooked(tx, ctx)?;
    Ok(Finished::Cancelled)
}

#[cfg(test)]
mod tests;
