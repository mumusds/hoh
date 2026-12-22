//! The reconcile at a host's start, its reads and writes (REQ-041 b1–b2; docs/adr/ADR-019.md decision 5): the
//! project's unfinished attempts with their tasks and effects, then per attempt one transaction with its
//! disposition, its effects, its task and its events, between a `reconcile.started` and a `reconcile.completed`.

use super::attempts::{self, AttemptFacts, AttemptMove};
use super::writer::{self, Change, Commit, Ctx, Intent, NewEvent, StateCas};
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use crate::lifecycle::{AttemptState, Lifecycle};
use crate::protocol::TaskState;
use crate::reconcile::{Disposition, EffectMove, EffectState, Process};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// One effect of an unfinished attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRow {
    pub key: String,
    pub state: EffectState,
    pub external_ref: Option<String>,
}

/// An unfinished attempt (PREPARED, STARTING or RUNNING) with its task, its process record and its effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedRow {
    /// Host-observed draft boundary, after process termination and before the ending transaction.
    pub draft_boundary: Option<(String, Vec<String>)>,
    pub project_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub task_id: String,
    pub state: AttemptState,
    pub task_state: TaskState,
    pub task_revision: i64,
    /// Its task's role and whether it is the write lease's (`tasks.writer`), and its attempt's role epoch: a writer's
    /// work observed done is completed from its bridge, which must name them (docs/adr/ADR-028.md decisions 2, 4).
    pub role: String,
    pub writer: bool,
    /// Its task is a verification round's verifier (docs/adr/ADR-028.md decision 11).
    pub verifier: bool,
    pub role_epoch: i64,
    pub pid: Option<i64>,
    pub boot_id: Option<String>,
    pub process_start_id: Option<String>,
    pub effects: Vec<EffectRow>,
    /// A lease it holds expired at the time of the scan.
    pub lease_expired: bool,
    /// The epoch of the lease it holds (the latest), if any.
    pub lease_epoch: Option<i64>,
    /// The outcome its work's `effect.observed` event recorded, if any.
    pub work_outcome: Option<bool>,
    /// How its work failed, as that event recorded it (ADR-020 decision 1), if it did.
    pub work_class: Option<crate::retry::FailureClass>,
    /// When its work ended, as that event recorded it (M2T19R-03).
    pub work_ended_at: Option<std::time::SystemTime>,
    /// The instant its provider said the limit its work failed on lifts, as that event recorded it (`retry_at`):
    /// the only source of its retry's time on every recovery path (docs/adr/ADR-022.md decision 16's design correction,
    /// rule 3).
    pub work_retry_at: Option<std::time::SystemTime>,
    /// Cancellation requested by its run or a specification change (ADR-021 decision 8e, ADR-033 Q10).
    pub cancel_requested: bool,
    /// The workspace's record its end carries: none from the scan; the host adds it, taken after its stop, when the
    /// store asks for it (REQ-019 behaviour 6, docs/adr/ADR-024.md decision 9).
    pub workspace: Option<serde_json::Value>,
    /// What held its termination proof when its stop could not complete it (DC-FLAKE35, docs/adr/ADR-021.md decision
    /// 8d): `{holders, more}`, which an unreaped disposition's `reconcile.attempt` carries; none from the scan, the host
    /// adds it after its stop.
    pub held: Option<serde_json::Value>,
}

/// One attempt's disposition as [`ReconcileJob::Apply`] carries it.
#[derive(Debug, Clone)]
pub(super) struct Apply {
    pub row: UnfinishedRow,
    pub public_end_gap: Option<crate::public_output::PublicEndGap>,
    pub disposition: Disposition,
    pub process: Process,
    pub cause: &'static str,
    pub at: std::time::SystemTime,
    pub draw: u32,
}

/// One step of a reconcile.
#[derive(Debug, Clone)]
pub(super) enum ReconcileJob {
    Scan(String, std::time::SystemTime),
    Started {
        project_id: String,
        host_epoch: i64,
        unfinished: usize,
    },
    /// The disposition, what was found of the process, why (`reconcile`, `lease_expired`), when (the caller's
    /// clock) and a jitter draw for a failure's retry.
    Apply(Box<Apply>),
    Completed {
        project_id: String,
        host_epoch: i64,
        summary: Value,
    },
}

/// What a step gave: the rows scanned, or the seq of the step's (last) event.
#[derive(Debug)]
pub(super) enum ReconcileDone {
    Scanned(Vec<UnfinishedRow>),
    Event(i64),
}

pub(super) fn run(
    conn: &mut Connection,
    job: ReconcileJob,
    ctx: &Ctx<'_>,
) -> Result<ReconcileDone, PersistError> {
    match job {
        ReconcileJob::Scan(project_id, now) => {
            scan(conn, &project_id, now).map(ReconcileDone::Scanned)
        }
        ReconcileJob::Started {
            project_id,
            host_epoch,
            unfinished,
        } => host_event(
            conn,
            ctx,
            &project_id,
            host_epoch,
            crate::kinds::ProducedEventKind::ReconcileStarted,
            // The start to the millisecond (created_at has seconds): AC-041-01's kill-to-reconcile time.
            json!({"host_epoch": host_epoch, "unfinished": unfinished, "at_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis())}),
        ),
        ReconcileJob::Apply(step) => apply(conn, &step, ctx),
        ReconcileJob::Completed {
            project_id,
            host_epoch,
            summary,
        } => host_event(
            conn,
            ctx,
            &project_id,
            host_epoch,
            crate::kinds::ProducedEventKind::ReconcileCompleted,
            json!({"host_epoch": host_epoch, "attempts": summary}),
        ),
    }
}

/// The project's unfinished attempts in the order they were made, as of `now`.
fn scan(
    conn: &Connection,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<Vec<UnfinishedRow>, PersistError> {
    type Raw = (
        (String, String, String, String, String, i64),
        (
            Option<i64>,
            Option<String>,
            Option<String>,
            bool,
            Option<i64>,
        ),
        (String, bool, i64),
    );
    let mut statement = conn
        .prepare(
            "SELECT r.run_id, a.attempt_id, a.task_id, a.state, t.state, t.revision, a.pid, a.boot_id, \
             a.process_start_id, EXISTS(SELECT 1 FROM leases l WHERE l.attempt_id = a.attempt_id AND l.expires_at <= ?2), \
             (SELECT max(l.epoch) FROM leases l WHERE l.attempt_id = a.attempt_id), t.role, t.writer, a.role_epoch \
             FROM attempts a JOIN tasks t ON t.task_id = a.task_id JOIN runs r ON r.run_id = t.run_id \
             WHERE r.project_id = ?1 AND a.state IN ('PREPARED', 'STARTING', 'RUNNING') ORDER BY a.rowid",
        )
        .map_err(sqlite_error)?;
    let raws: Vec<Raw> = statement
        .query_map(params![project_id, crate::time::rfc3339_utc(now)], |r| {
            Ok((
                (
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ),
                (r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?),
                (r.get(11)?, r.get(12)?, r.get(13)?),
            ))
        })
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    let mut rows = Vec::with_capacity(raws.len());
    for (ids, process, (role, task_writer, role_epoch)) in raws {
        let (run_id, attempt_id, task_id, state, task_state, task_revision) = ids;
        let (pid, boot_id, start, lease_expired, lease_epoch) = process;
        let effects = effects_of(conn, &attempt_id)?;
        let observed = child_id(&crate::reconcile::work_key(&attempt_id), "effect.observed");
        let recorded: Option<(Option<bool>, Option<String>)> = conn
            .query_row(
                "SELECT json_extract(payload_json, '$.detail.success'), json_extract(payload_json, '$.detail') \
                 FROM events WHERE event_id = ?1",
                params![observed],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sqlite_error)?;
        let (work_outcome, detail) = recorded.unwrap_or((None, None));
        let detail = detail.and_then(|d| serde_json::from_str::<Value>(&d).ok());
        let work_class = detail
            .as_ref()
            .and_then(crate::retry::FailureClass::from_json);
        let work_ended_at = detail.as_ref().and_then(|d| {
            d.get("ended_at")?
                .as_str()
                .and_then(crate::time::parse_rfc3339)
        });
        let work_retry_at = detail.as_ref().and_then(|d| {
            d.get("retry_at")?
                .as_str()
                .and_then(crate::time::parse_rfc3339)
        });
        let cancel_requested: bool = conn
            .query_row(
                "SELECT cancel_requested FROM attempts WHERE attempt_id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        let verifier = super::verification::round_of_task(conn, &run_id, &task_id)?.is_some();
        rows.push(UnfinishedRow {
            draft_boundary: None,
            project_id: project_id.to_owned(),
            run_id,
            state: writer::parse::<AttemptState>(&state)?,
            task_state: writer::parse::<TaskState>(&task_state)?,
            attempt_id,
            task_id,
            task_revision,
            verifier,
            role,
            writer: task_writer,
            role_epoch,
            pid,
            boot_id,
            process_start_id: start,
            effects,
            lease_expired,
            lease_epoch,
            work_outcome,
            work_class,
            work_ended_at,
            work_retry_at,
            cancel_requested,
            workspace: None,
            held: None,
        });
    }
    Ok(rows)
}

fn effects_of(conn: &Connection, attempt_id: &str) -> Result<Vec<EffectRow>, PersistError> {
    let mut statement = conn
        .prepare(
            "SELECT effect_key, state, external_ref FROM effects WHERE attempt_id = ?1 ORDER BY rowid",
        )
        .map_err(sqlite_error)?;
    let raws: Vec<(String, String, Option<String>)> = statement
        .query_map(params![attempt_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    raws.into_iter()
        .map(|(key, state, external_ref)| {
            let state = EffectState::parse(&state).ok_or_else(|| {
                PersistError::IntegrityViolation(format!("effect {key}: unknown state {state:?}"))
            })?;
            Ok(EffectRow {
                key,
                state,
                external_ref,
            })
        })
        .collect()
}

/// A host-level event (no run) of the reconcile.
fn host_event(
    conn: &mut Connection,
    ctx: &Ctx<'_>,
    project_id: &str,
    host_epoch: i64,
    kind: crate::kinds::ProducedEventKind,
    payload: Value,
) -> Result<ReconcileDone, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let done = writer::write(
        &tx,
        &Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: project_id.to_owned(),
                event_id: child_id(&format!("host-epoch/{host_epoch}"), kind.as_str()),
                run_id: None,
                kind,
                payload,
            }],
            ..Commit::default()
        },
        ctx,
    )?;
    super::writer::commit_unhooked(tx, ctx)?;
    Ok(ReconcileDone::Event(
        done.event_seqs.last().copied().unwrap_or(0),
    ))
}

fn process_json(process: &Process) -> Value {
    match process {
        Process::NotStarted => json!({"found": "not_started"}),
        Process::Gone { basis } => json!({"found": "gone", "basis": basis, "signals": 0}),
        Process::Stopped { steps, reaped } => {
            json!({"found": "ours", "steps": steps, "reaped": reaped})
        }
        Process::Uncertain { basis } => json!({"found": "uncertain", "basis": basis, "signals": 0}),
    }
}

/// One attempt's disposition in one transaction: its effects, its move (which lets its leases go at an end), its
/// task and its events (a diagnostic too when an effect is unknown or the process could not be reaped).
fn apply(
    conn: &mut Connection,
    step: &Apply,
    ctx: &Ctx<'_>,
) -> Result<ReconcileDone, PersistError> {
    let Apply {
        row,
        public_end_gap,
        disposition,
        process,
        cause,
        at,
        draw,
    } = step;
    let cause = *cause;
    // An end its work recorded is when it ended: the duration accrued and its retry counted from it, not from this
    // reconcile, which may come long after (a host down meanwhile, M2T19R-03), but only once its work effect was
    // COMMITTED, i.e. its group was seen empty (a leader's end with its group still running is not the work's end,
    // M2T19R-155). Otherwise its end is not known and is taken as now: the conservative side for a budget.
    let committed = row.effects.iter().any(|e| {
        e.key == crate::reconcile::work_key(&row.attempt_id) && e.state == EffectState::Committed
    });
    let reconciled_at = *at;
    let at = &row.work_ended_at.filter(|_| committed).unwrap_or(*at);
    let none: &[EffectMove] = &[];
    let (name, attempt_to, task_to, moves, unknown): (_, _, _, &[EffectMove], &[String]) =
        match disposition {
            Disposition::Redeliver => ("redeliver", None, None, none, &[]),
            Disposition::Unreaped => ("unreaped", None, None, none, &[]),
            Disposition::Ended {
                to,
                task_to,
                effects,
            } => ("ended", Some(*to), Some(*task_to), effects.as_slice(), &[]),
            // Its effects only: the host completes it next, its attempt RUNNING and its lease held until then.
            Disposition::Complete { effects } => {
                ("completion", None, None, effects.as_slice(), &[])
            }
            Disposition::Completed { effects, task_to } => (
                "completed",
                Some(AttemptState::Settled),
                *task_to,
                effects.as_slice(),
                &[],
            ),
            Disposition::UnknownEffect { effects, unknown } => (
                "unknown_effect",
                Some(AttemptState::UnknownEffect),
                None,
                effects.as_slice(),
                unknown.as_slice(),
            ),
        };
    let tx = writer::begin(conn, ctx)?;
    // Cancellation dominates every disposition that proves the process ended, including an expired PREPARED or
    // unstarted STARTING attempt and a completion awaiting its bridge (M3B-200). Read both facts in this transaction:
    // approval may have cancelled the task after the scan. The cancel owns the task; no retry or completion may
    // revive it. Unreaped still needs a termination proof and keeps its slot. Effect moves/diagnostics are retained.
    let cancelled: bool = tx
        .query_row(
            "SELECT a.cancel_requested OR t.state = 'CANCELLED' FROM attempts a \
             JOIN tasks t ON t.task_id = a.task_id WHERE a.attempt_id = ?1",
            params![row.attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let (attempt_to, task_to) = if cancelled {
        match disposition {
            Disposition::Unreaped => (None, None),
            Disposition::Redeliver
            | Disposition::Ended { .. }
            | Disposition::Complete { .. }
            | Disposition::Completed { .. }
            | Disposition::UnknownEffect { .. } => (Some(AttemptState::Cancelled), None),
        }
    } else {
        (attempt_to, task_to)
    };
    let draft_blocked = !cancelled
        && row.task_state == TaskState::Running
        && !matches!(
            disposition,
            Disposition::Unreaped | Disposition::Redeliver | Disposition::Complete { .. }
        )
        && row.draft_boundary.is_some()
        && super::drafting::is_draft(&tx, &row.task_id)?;
    let task_to = if draft_blocked {
        if let Some((detail, paths)) = &row.draft_boundary {
            super::drafting::blocked(&tx, &row.attempt_id, detail, Some(paths), ctx)?;
        }
        None
    } else {
        task_to
    };
    // An attempt left unfinished (redelivered, unreaped) is disposed of again later: each pass its own event ids.
    let pass: i64 = tx
        .query_row(
            "SELECT count(*) FROM events WHERE kind = 'reconcile.attempt' AND json_extract(payload_json, '$.attempt_id') = ?1",
            params![row.attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    for m in moves {
        let changed = tx
            .execute(
                "UPDATE effects SET state = ?1, external_ref = COALESCE(?2, external_ref) \
                 WHERE effect_key = ?3 AND attempt_id = ?4 AND state = ?5",
                params![
                    m.to.as_str(),
                    m.external_ref,
                    m.key,
                    row.attempt_id,
                    m.from.as_str()
                ],
            )
            .map_err(sqlite_error)?;
        if changed != 1 {
            return Err(PersistError::IntegrityViolation(format!(
                "effect {} of {} is no longer {}",
                m.key,
                row.attempt_id,
                m.from.as_str()
            )));
        }
    }
    // How far this reconcile's own time is behind the attempt's start, whatever its disposition: a diagnostic
    // (ADR-020 decision 4, M2T19R-452, -500).
    let behind = super::retry::behind_start(&tx, &row.attempt_id, reconciled_at)?;
    if let Some(to) = attempt_to {
        attempts::move_attempt(
            &tx,
            &AttemptMove {
                attempt_id: row.attempt_id.clone(),
                from: row.state,
                to,
                facts: AttemptFacts {
                    ended_at: Some(crate::time::rfc3339_utc(*at)),
                    workspace: row.workspace.clone(),
                    ..AttemptFacts::default()
                },
            },
            ctx,
        )?;
        super::retry::accrue_wall(&tx, &row.run_id, &row.attempt_id, *at, row.work_ended_at)?;
    }
    // A failed attempt's task by the retry policy, with the class its work recorded (a process that ended without a
    // record failed in a way nothing classified: transient), as on the runner's own path (ADR-020 decision 3). A
    // cancelled one (its work never started) goes back to READY as it did.
    let mut task_moves = Vec::new();
    let mut task_events = Vec::new();
    let mut task_to = task_to;
    if attempt_to == Some(AttemptState::Failed) && task_to == Some(TaskState::Ready) {
        let failed = super::retry::fail_task(
            &tx,
            &super::retry::TaskRef {
                project_id: &row.project_id,
                run_id: &row.run_id,
                task_id: &row.task_id,
                state: row.task_state,
                revision: row.task_revision,
            },
            &row.attempt_id,
            &super::retry::Failure {
                class: recovered_class(row.work_class, row.work_retry_at, *at),
                at: *at,
                draw: *draw,
            },
        )?;
        task_to = failed.cas.as_ref().and_then(|c| match c.change {
            Change::Task(to) => Some(to),
            _ => None,
        });
        task_moves.extend(failed.cas);
        task_events = failed.events;
    } else if let Some(to) = task_to
        && !(to == TaskState::Implemented && super::consult::is_child(&tx, &row.task_id)?)
    {
        // A supervision turn's task never goes back to READY: CANCELLED, its wake rearmed (docs/adr/ADR-025.md
        // decision 3).
        let to = if to == TaskState::Ready && super::wakes::is_supervision(&tx, &row.task_id)? {
            TaskState::Cancelled
        } else {
            to
        };
        task_to = Some(to);
        task_moves.push(StateCas {
            id: row.task_id.clone(),
            expected_revision: row.task_revision,
            change: Change::Task(to),
        });
    } else if !draft_blocked
        && attempt_to == Some(AttemptState::UnknownEffect)
        && !super::consult::is_child(&tx, &row.task_id)?
        && let Some((cas, decision)) = super::verification::unknown_effect(
            &tx,
            (&row.project_id, &row.run_id, &row.task_id),
            (row.task_state, row.task_revision),
            &row.attempt_id,
        )?
    {
        // A verifier's unknown effect waits for a decision (docs/adr/ADR-028.md decision 11).
        task_to = Some(TaskState::Blocked);
        task_moves.push(cas);
        task_events.push(decision);
    }
    let mut events = vec![NewEvent {
        intent: Intent::Progress,
        project_id: row.project_id.clone(),
        event_id: child_id(&row.attempt_id, &format!("{cause}/{pass}/attempt")),
        run_id: Some(row.run_id.clone()),
        kind: crate::kinds::ProducedEventKind::ReconcileAttempt,
        payload: json!({
            "attempt_id": row.attempt_id,
            "task_id": row.task_id,
            "cause": cause,
            "disposition": name,
            "attempt": {"from": row.state.as_str(), "to": attempt_to.map(|s| s.as_str())},
            "task": {"from": row.task_state.as_str(), "to": task_to.map(|s| s.as_str())},
            "process": process_json(process),
            "recorded": {"pid": row.pid, "boot_id": row.boot_id, "process_start_id": row.process_start_id},
            // How far this reconcile's time is behind the attempt's own start (ADR-020 decision 4): a diagnostic.
            "clock_behind_ms": behind.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            "effects": moves.iter().map(|m| json!({
                "effect_key": m.key, "from": m.from.as_str(), "to": m.to.as_str(), "external_ref": m.external_ref,
            })).collect::<Vec<_>>(),
        }),
    }];
    // What held its proof, on an unreaped disposition (DC-FLAKE35): this user's processes by pid, name, start time
    // and reason, never a command line or an environment.
    if matches!(disposition, Disposition::Unreaped)
        && let Some(held) = &row.held
    {
        events[0].payload["holders"] = held["holders"].clone();
        events[0].payload["more"] = held["more"].clone();
    }
    let diagnostic = match disposition {
        Disposition::UnknownEffect { .. } => Some(json!({
            "code": "UNKNOWN_EFFECT", "attempt_id": row.attempt_id, "effect_keys": unknown,
            "detail": "an effect that started cannot be confirmed; its task gets no new attempt by itself",
        })),
        Disposition::Unreaped => Some(json!({
            "code": "PROCESS_NOT_REAPED", "attempt_id": row.attempt_id, "process": process_json(process),
            "detail": "its process group may still run (it outlived its stop, or cannot be told apart); its lease stays held and no writer lease is granted",
        })),
        _ => None,
    };
    if let Some(payload) = diagnostic {
        events.push(NewEvent {
            intent: Intent::Record,
            project_id: row.project_id.clone(),
            event_id: child_id(&row.attempt_id, &format!("{cause}/{pass}/diagnostic")),
            run_id: Some(row.run_id.clone()),
            kind: crate::kinds::ProducedEventKind::ReconcileDiagnostic,
            payload,
        });
    }
    // Use the transition in this transaction, including cancellation. Only an actual end has
    // repaired the retained facts. In particular, an unreaped attempt is still pending.
    if let Some(to) = attempt_to
        && (to.is_terminal() || to == AttemptState::UnknownEffect)
        && let Some(end) = public_end_gap
        && let Some(event) = super::public::ended(&tx, &row.attempt_id, end, ctx)?
    {
        events.push(event);
    }
    events.extend(task_events);
    let done = writer::write(
        &tx,
        &Commit {
            cas: task_moves,
            events,
            ..Commit::default()
        },
        ctx,
    )?;
    // A specification review's attempt settled here has no report to take in (its final message is not kept across a
    // restart): its review ends without one and its revision is reviewed again (REQ-031 behaviour 3).
    if attempt_to == Some(AttemptState::Settled) && task_to == Some(TaskState::Implemented) {
        super::spec_review::ended_without_report(
            &tx,
            &row.attempt_id,
            &format!(
                "report_not_collected: its attempt was settled by a {cause}; its final message is not kept across \
                 a restart"
            ),
            ctx,
        )?;
    }
    super::consult::finish(&tx, &row.attempt_id, ctx)?;
    super::writer::commit_unhooked(tx, ctx)?;
    Ok(ReconcileDone::Event(
        done.event_seqs.last().copied().unwrap_or(0),
    ))
}

/// The class a recovered failure is retried by, its end taken at `at` (the work's recorded end, or the reconcile's own
/// time when its work was not committed): the recorded class, except that a wait which was its provider's reset (the
/// recorded `retry_at`, the class's Retry-After) is made again from that instant, never from `at` plus the recorded
/// wait (docs/adr/ADR-022.md decision 16's design correction, rule 3): due at the reset, or at once when it is past.
fn recovered_class(
    class: Option<crate::retry::FailureClass>,
    retry_at: Option<std::time::SystemTime>,
    at: std::time::SystemTime,
) -> crate::retry::FailureClass {
    use crate::retry::FailureClass;
    match (class, retry_at) {
        (
            Some(FailureClass::Transient {
                retry_after: Some(_),
            }),
            Some(reset),
        ) if reset > at => {
            FailureClass::Transient { retry_after: None }.with_reset(Some(reset), at)
        }
        (
            Some(FailureClass::Transient {
                retry_after: Some(_),
            }),
            Some(_),
        ) => FailureClass::Transient {
            retry_after: Some(std::time::Duration::ZERO),
        },
        (class, _) => class.unwrap_or(FailureClass::Transient { retry_after: None }),
    }
}
