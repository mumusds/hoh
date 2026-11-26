//! [`super::Store::schedule_round`]: one scheduling round of a run in one IMMEDIATE transaction (REQ-035, REQ-037,
//! REQ-038). PENDING tasks whose dependencies are all ACCEPTED count as READY; the candidates are ranked with the run
//! snapshot's parameters ([`crate::schedule`]); the first whose slot is free is leased to a new PREPARED attempt.
//! A round is one selection: when nothing is selected, nothing is written. Otherwise the promotions, the lease, the
//! task's READY -> LEASED move, one `schedule.round` event (the parameters, the score, the waiting tasks) and the
//! dispatch message commit together, and every eligible task not selected counts one more waited round.

use super::decide::{self, LeaseRequest, Leased, child_id};
use super::leases;
use super::writer::{self, Change, Commit, Entity, Intent, NewEvent, NewOutbox, StateCas};
use super::{PersistError, sqlite_error};
use crate::decision::Context;
use crate::protocol::{RunState, SchedulerSettings, TaskState};
use crate::schedule::{self, Candidate, Eligibility, Params, Slots};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// A task dispatched by a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatched {
    pub task_id: String,
    pub attempt_id: String,
    pub lease: leases::Grant,
    /// `critical`, `aged`, `unblock` or `normal`.
    pub tier: &'static str,
    pub score: schedule::Score,
}

/// What a round did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoundOutcome {
    pub dispatched: Option<Dispatched>,
    /// The eligible tasks not selected, by task id.
    pub waited: Vec<String>,
    /// PENDING tasks moved to READY.
    pub promoted: Vec<String>,
    pub event_seq: Option<i64>,
}

/// The states in which a run dispatches (CR-003: BLOCKED stops new dispatches).
const WORKING: [RunState; 2] = [RunState::Running, RunState::Verifying];

struct Row {
    candidate: Candidate,
    state: TaskState,
    revision: i64,
    role: String,
    /// A scheduled retry: `fail_task` gave it a `next_retry_at`, cleared only when an attempt of it settles.
    retry: bool,
}

pub(super) fn round(
    conn: &mut Connection,
    run_id: &str,
    context: &Context,
    ctx: &super::writer::Ctx<'_>,
) -> Result<RoundOutcome, PersistError> {
    let now = context.now();
    let tx = super::writer::begin(conn, ctx)?;
    let run: Option<(String, String, i64, Option<String>, String)> = tx
        .query_row(
            "SELECT project_id, state, revision, spec_id, config_snapshot_json FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((project_id, state, run_revision, run_spec, snapshot)) = run else {
        return Err(PersistError::RunNotFound(run_id.to_owned()));
    };
    // A BLOCKED run dispatches its scheduled retries only: runtime-class dispatches, not decisions
    // (docs/adr/ADR-025.md decisions 3 and 5, CR-003).
    let state = writer::parse::<RunState>(&state)?;
    let retries_only = state == RunState::Blocked;
    // A specification review is dispatched in SPECIFYING and READY too, without moving the run (REQ-031 behaviour 3,
    // CR26D-201): there it is the only candidate.
    let reviews_only = matches!(state, RunState::Specifying | RunState::Ready);
    if !WORKING.contains(&state) && !retries_only && !reviews_only {
        return Ok(RoundOutcome::default());
    }
    let params = parameters(&snapshot)?;
    let mut rows = candidates(&tx, run_id, run_spec.as_deref(), context, ctx)?;
    // A round's verifier tasks are the Runtime's: dispatched on a BLOCKED run too (docs/adr/ADR-028.md decision 10).
    let verifiers = super::verification::verifier_tasks(&tx, run_id)?;
    // A writer an open round with an open Issue holds is not selected: it stays READY until the round closes
    // (docs/adr/ADR-028.md decision 13).
    let held = super::verification::held_by_open_rounds(&tx, run_id)?;
    // Nor a task whose refused repair waits for its decision, whatever would dispatch it (decision 12, M2T16D-853).
    let refused = super::verification::refused(&tx, run_id)?;
    // Nor a verifier of a candidate whose pending records failed to recover (decision 16).
    let recovering = super::closing::held_by_recovery(&tx, run_id)?;
    rows.retain(|r| {
        let task = &r.candidate.task_id;
        !held.contains(task) && !refused.contains(task) && !recovering.contains(task)
    });
    // The review tasks: never on a BLOCKED run (no new one is dispatched there, REQ-031 behaviour 3).
    let reviews = super::spec_review::review_tasks(&tx, run_id)?;
    if retries_only {
        rows.retain(|r| {
            r.state == TaskState::Ready
                && (r.retry || verifiers.contains(&r.candidate.task_id))
                && !reviews.contains(&r.candidate.task_id)
        });
    }
    if reviews_only {
        rows.retain(|r| reviews.contains(&r.candidate.task_id));
    }
    // Nor a task the dispatch admission refuses in this transaction (docs/adr/ADR-035.md decision 12): one not of the
    // run's current specification, or a planned task whose readiness under the run's current revision does not pass —
    // a revision approved after the tick's readiness step moved its tasks to it while they were READY, and they wait
    // for that step (REQ-031 behaviours 3 and 5, M3J-01, M3J-100: no planned work before the revision's review PASS).
    let ids: Vec<&str> = rows.iter().map(|r| r.candidate.task_id.as_str()).collect();
    let mut admitted =
        super::admission::admit(&tx, run_id, &ids, super::admission::By::Round, None)?;
    // A write task the admission holds for files the user had not committed at the run's baseline is BLOCKED
    // (NEED_DECISION) here with those files, asked once (REQ-028 behaviour 4, O3; docs/adr/ADR-039.md decision 7). Its
    // answer decides; nothing of the files is written, stashed or reset.
    let held_dirty = hold_dirty(&tx, &project_id, run_id, &rows, &admitted, ctx)?;
    let held_by_mode: Vec<String> = admitted
        .iter()
        .filter(|(_, verdict)| {
            matches!(
                verdict,
                Err(super::admission::Refusal::Mode(
                    crate::mode::WriteRefusal::PendingMode
                ))
            )
        })
        .map(|(task, _)| task.clone())
        .collect();
    rows.retain(|r| matches!(admitted.get(&r.candidate.task_id), Some(Ok(_))));
    // CR-028 §5: low space rejects new-writing Attempts (including write retries) while leaving read-only tasks,
    // controls, and existing executions untouched. Tasks stay READY and retry once space recovers.
    let mut low_space_rejected: Vec<Value> = Vec::new();
    let mut low_space_task_ids: Vec<String> = Vec::new();
    if rows.iter().any(|r| r.candidate.writer)
        && let Some(low) = ctx.writer_low_space(&tx)?
    {
        for row in &rows {
            if row.candidate.writer {
                low_space_task_ids.push(row.candidate.task_id.clone());
                low_space_rejected.push(json!({
                    "task_id": row.candidate.task_id,
                    "reason_code": "STORAGE_LOW_SPACE",
                    "available_bytes": low.available_bytes,
                    "required_bytes": low.required_bytes,
                    "min_free_bytes": low.min_free_bytes,
                }));
            }
        }
        rows.retain(|r| !r.candidate.writer);
    }
    let slots = Slots {
        writer: leases::free_slot(&tx, &project_id, true, context.reader_slots(), now)?.is_some(),
        readers: u32::from(
            leases::free_slot(&tx, &project_id, false, context.reader_slots(), now)?.is_some(),
        ),
    };
    let board: Vec<Candidate> = rows.iter().map(|r| r.candidate.clone()).collect();
    let outcome = schedule::round(&params, &board, slots);
    let Some(selected) = outcome.selected else {
        let mut wrote = !held_dirty.is_empty();
        if !low_space_rejected.is_empty() {
            low_space_task_ids.sort();
            let event_id = child_id(
                run_id,
                &format!(
                    "round/low-space/{run_revision}/{}",
                    low_space_task_ids.join(",")
                ),
            );
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE event_id = ?1)",
                    params![&event_id],
                    |r| r.get(0),
                )
                .map_err(sqlite_error)?;
            if !exists {
                let w = params.weights;
                writer::write(
                    &tx,
                    &Commit {
                        events: vec![NewEvent {
                            intent: Intent::Progress,
                            project_id,
                            event_id,
                            run_id: Some(run_id.to_owned()),
                            kind: crate::kinds::ProducedEventKind::ScheduleRound,
                            payload: json!({
                                "task_id": Value::Null,
                                "attempt_id": Value::Null,
                                "weights": {
                                    "user_value": w.user_value,
                                    "unblock_value": w.unblock_value,
                                    "risk_reduction": w.risk_reduction,
                                    "information_gain": w.information_gain,
                                },
                                "max_wait_rounds": params.max_wait_rounds,
                                "waited": [],
                                "promoted": [],
                                "held_by_open_round": held,
                                "mode_change_pending": held_by_mode,
                                "rejected": low_space_rejected,
                            }),
                        }],
                        ..Commit::default()
                    },
                    ctx,
                )?;
                wrote = true;
            }
        }
        if wrote {
            super::writer::commit_unhooked(tx, ctx)?;
        }
        return Ok(RoundOutcome::default());
    };
    let waited: Vec<String> = outcome
        .waited
        .iter()
        .map(|&i| rows[i].candidate.task_id.clone())
        .collect();
    let chosen = rows
        .iter()
        .position(|r| r.candidate.task_id == selected.task_id)
        .ok_or_else(|| PersistError::Storage(format!("{} left the round", selected.task_id)))?;
    let mut cas = vec![StateCas {
        id: run_id.to_owned(),
        expected_revision: run_revision,
        change: Change::Touch(Entity::Run),
    }];
    let mut promoted = Vec::new();
    for row in &mut rows {
        if row.state == TaskState::Pending {
            cas.push(StateCas {
                id: row.candidate.task_id.clone(),
                expected_revision: row.revision,
                change: Change::Task(TaskState::Ready),
            });
            row.revision += 1;
            promoted.push(row.candidate.task_id.clone());
        }
    }
    let task = &rows[chosen];
    let binding = decide::load_binding(&tx, run_id, &task.role, &ctx.resource_bundle.version())?
        .ok_or_else(|| PersistError::Storage(format!("role {} lost its binding", task.role)))?;
    // A verifier task goes with its round's current handoff, at its role's current epoch, in a session of its own; a
    // refusal is written and nothing is leased (docs/adr/ADR-028.md decisions 9 and 10).
    let mut verification = None;
    if verifiers.contains(&selected.task_id) {
        let session: Option<String> = tx
            .query_row(
                "SELECT session_id FROM role_bindings WHERE run_id = ?1 AND role = ?2",
                params![run_id, task.role],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        match super::verification::admit(
            &tx,
            ctx,
            &project_id,
            run_id,
            (&selected.task_id, task.revision),
            binding.role_epoch,
            session.as_deref(),
        )? {
            Some(super::verification::Admission::Go { round_id, handoff }) => {
                verification = Some((round_id, handoff));
            }
            Some(super::verification::Admission::Refused) => {
                super::writer::commit_unhooked(tx, ctx)?;
                return Ok(RoundOutcome::default());
            }
            None => {}
        }
    }
    // A review task goes in a session independent of its revision's drafters and the Commander (CR-029, the rule its
    // intake judges by); a refusal is recorded once and nothing is leased: a rebinding lets it go.
    let review = reviews.contains(&selected.task_id);
    if review {
        let session: Option<String> = tx
            .query_row(
                "SELECT session_id FROM role_bindings WHERE run_id = ?1 AND role = ?2",
                params![run_id, task.role],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        let shared = super::spec_review::shared_at_dispatch(
            &tx,
            run_id,
            &selected.task_id,
            session.as_deref(),
        )?;
        if let (Some(session), false) = (session, shared.is_empty()) {
            super::spec_review::dispatch_refused(
                &tx,
                (&project_id, run_id, &selected.task_id),
                &session,
                &shared,
                ctx,
            )?;
            super::writer::commit_unhooked(tx, ctx)?;
            return Ok(RoundOutcome::default());
        }
    }
    let attempts: i64 = tx
        .query_row(
            "SELECT count(*) FROM attempts WHERE task_id = ?1",
            params![selected.task_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let kind = leases::free_slot(
        &tx,
        &project_id,
        task.candidate.writer,
        context.reader_slots(),
        now,
    )?
    .ok_or_else(|| PersistError::Storage("the slot the round chose is held".to_owned()))?;
    let Leased { attempt_id, grant } = decide::lease_task(
        &tx,
        &LeaseRequest {
            project_id: &project_id,
            run_id,
            attempt_id: child_id(&selected.task_id, &format!("attempt-{}", attempts + 1)),
            task_id: &selected.task_id,
            role: &task.role,
            role_epoch: binding.role_epoch,
            kind: &kind,
            now,
            admission: admitted
                .remove(&selected.task_id)
                .and_then(Result::ok)
                .ok_or_else(|| {
                    PersistError::Storage(format!("{} was not admitted", selected.task_id))
                })?,
        },
    )?;
    cas.push(StateCas {
        id: selected.task_id.clone(),
        expected_revision: task.revision,
        change: Change::Task(TaskState::Leased),
    });
    let lease = json!({"kind": grant.kind, "epoch": grant.epoch, "expires_at": grant.expires_at});
    let mut notice = json!({
        "notice": "runtime",
        "kind": "dispatch",
        "task_id": selected.task_id,
        "role": task.role,
        "attempt_id": attempt_id,
        "lease": lease,
    });
    // A runtime-class dispatch carries its origin: the runner takes it on a BLOCKED or WAITING_EXTERNAL run too.
    if let Some((round_id, handoff)) = &verification {
        notice["origin"] = json!("verification");
        notice["round_id"] = json!(round_id);
        notice["handoff"] = json!(handoff);
    } else if review {
        // Runtime's, but for the run's working states only (the runner refuses it on a BLOCKED or WAITING_EXTERNAL
        // run).
        notice["origin"] = json!(super::spec_review::ORIGIN);
    } else if task.retry {
        notice["origin"] = json!("retry");
    }
    let w = params.weights;
    let commit = Commit {
        cas,
        events: vec![NewEvent {
            intent: Intent::Progress,
            project_id,
            event_id: child_id(&attempt_id, "round"),
            run_id: Some(run_id.to_owned()),
            kind: crate::kinds::ProducedEventKind::ScheduleRound,
            payload: json!({
                "task_id": selected.task_id,
                "attempt_id": attempt_id,
                "lease": lease,
                "sublayer": selected.tier.label(),
                "age_bonus": selected.age_bonus,
                "score": {
                    "numerator": selected.score.numerator,
                    "denominator": selected.score.denominator,
                    "value": selected.score.value(),
                },
                "weights": {
                    "user_value": w.user_value,
                    "unblock_value": w.unblock_value,
                    "risk_reduction": w.risk_reduction,
                    "information_gain": w.information_gain,
                },
                "max_wait_rounds": params.max_wait_rounds,
                "waited": waited,
                "promoted": promoted,
                "held_by_open_round": held,
                "mode_change_pending": held_by_mode,
                "rejected": low_space_rejected,
            }),
        }],
        outbox: vec![NewOutbox {
            message_id: child_id(&attempt_id, "dispatch"),
            event: 0,
            run_id: Some(run_id.to_owned()),
            recipient_role: task.role.clone(),
            role_epoch: decide::to_i64(binding.role_epoch, "role_epoch")?,
            payload: notice,
        }],
    };
    let done = writer::write(&tx, &commit, ctx)?;
    let seq = done.event_seqs[0];
    // The waiting tasks age by one round and keep the round they first became eligible in (the selected one was reset
    // when it was leased). Bookkeeping, not a state change: no revision moves.
    for id in &waited {
        tx.execute(
            "UPDATE tasks SET wait_rounds = wait_rounds + 1, first_eligible_seq = COALESCE(first_eligible_seq, ?1) \
             WHERE task_id = ?2",
            params![seq, id],
        )
        .map_err(sqlite_error)?;
    }
    super::writer::commit_unhooked(tx, ctx)?;
    Ok(RoundOutcome {
        dispatched: Some(Dispatched {
            task_id: selected.task_id,
            attempt_id,
            lease: grant,
            tier: selected.tier.label(),
            score: selected.score,
        }),
        waited,
        promoted,
        event_seq: Some(seq),
    })
}

/// The snapshot's scheduler parameters (CR-007); what it leaves out is the default.
fn parameters(snapshot: &str) -> Result<Params, PersistError> {
    let snapshot: Value = serde_json::from_str(snapshot)
        .map_err(|e| PersistError::IntegrityViolation(format!("config snapshot: {e}")))?;
    // An empty object leaves everything to the defaults, as a missing key does (CR-007 S2, M2T03R-58).
    let mut scheduler = snapshot.get("scheduler").cloned().unwrap_or(Value::Null);
    if let Some(members) = scheduler.as_object_mut() {
        members.retain(|_, v| !matches!(v, Value::Object(o) if o.is_empty()) && !v.is_null());
    }
    let settings = match &scheduler {
        Value::Null => None,
        Value::Object(members) if members.is_empty() => None,
        value => Some(
            crate::protocol::decode::<SchedulerSettings>(value).map_err(|e| {
                PersistError::IntegrityViolation(format!("config snapshot scheduler: {e}"))
            })?,
        ),
    };
    Ok(Params::from_settings(settings.as_ref()))
}

/// The run's READY tasks and the PENDING ones whose dependencies are all ACCEPTED, with the five facts (REQ-038); a
/// task waiting for its retry is no candidate until its `next_retry_at` (REQ-042 behaviour 2; it does not age
/// meanwhile). Approval can commit after verification reconciliation: a STALE candidate's verifiers must not
/// dispatch even if their READY tasks migrated to the new specification. Same-revision sibling rounds retain
/// their existing history/classification semantics when another round has rejected their shared candidate.
fn candidates(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    run_spec: Option<&str>,
    context: &Context,
    ctx: &super::writer::Ctx<'_>,
) -> Result<Vec<Row>, PersistError> {
    let mut statement = tx
        .prepare(
            "SELECT t.task_id, t.state, t.revision, t.spec_id, t.role, t.writer, t.created_seq, t.layer, t.user_value, \
             t.unblock_value, t.risk_reduction, t.information_gain, t.cost_estimate, t.wait_rounds, \
             t.first_eligible_seq, \
             (SELECT count(*) FROM task_dependencies d JOIN tasks u ON u.task_id = d.depends_on \
              WHERE d.task_id = t.task_id AND u.state <> 'ACCEPTED'), t.next_retry_at IS NOT NULL \
             FROM tasks t WHERE t.run_id = ?1 AND t.kind='work' AND t.state IN ('READY', 'PENDING') \
             AND NOT EXISTS (SELECT 1 FROM events o JOIN candidates c \
                 ON c.candidate_id = json_extract(o.payload_json, '$.candidate_id') \
                 WHERE o.run_id = t.run_id AND o.kind = 'verification.round_opened' \
                 AND t.task_id IN (json_extract(o.payload_json, '$.tasks.qa'), \
                                  json_extract(o.payload_json, '$.tasks.reviewer')) \
                 AND c.state = 'STALE') \
             AND (t.next_retry_at IS NULL OR t.next_retry_at <= ?2) ORDER BY t.created_seq, t.task_id",
        )
        .map_err(sqlite_error)?;
    let raw = statement
        .query_map(
            params![run_id, crate::time::rfc3339_utc(context.now())],
            |r| {
                Ok((
                    (
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, u8>(7)?,
                    ),
                    (
                        r.get::<_, u8>(8)?,
                        r.get::<_, u8>(9)?,
                        r.get::<_, u8>(10)?,
                        r.get::<_, u8>(11)?,
                        r.get::<_, u8>(12)?,
                        r.get::<_, u32>(13)?,
                        r.get::<_, Option<i64>>(14)?,
                        r.get::<_, i64>(15)?,
                        r.get::<_, bool>(16)?,
                    ),
                ))
            },
        )
        .map_err(sqlite_error)?;
    let mut rows = Vec::new();
    let mut bindings = std::collections::BTreeMap::new();
    let budget = super::budget_view::load(tx, run_id, context.now(), context.wall())?;
    for row in raw {
        let (
            (task_id, state, revision, spec_id, role, writer, created_seq, layer),
            (user, unblock, risk, info, cost, wait_rounds, first_eligible_seq, open, retry),
        ) = row.map_err(sqlite_error)?;
        let state = writer::parse::<TaskState>(&state)?;
        if budget.task_stop(&task_id).is_some() {
            continue;
        }
        if state == TaskState::Pending && open > 0 {
            continue;
        }
        if !bindings.contains_key(&role) {
            let binding = decide::load_binding(tx, run_id, &role, &ctx.resource_bundle.version())?;
            bindings.insert(role.clone(), binding);
        }
        let capable = match (
            bindings.get(&role).and_then(Option::as_ref),
            context.required_capabilities.get(&role),
        ) {
            (Some(binding), Some(required)) => {
                binding.active && required.is_subset(&binding.capabilities)
            }
            _ => false,
        };
        rows.push(Row {
            candidate: Candidate {
                task_id,
                created_seq,
                layer,
                writer,
                user_value: user,
                unblock_value: unblock,
                risk_reduction: risk,
                information_gain: info,
                cost_estimate: Some(cost),
                wait_rounds,
                first_eligible_seq,
                eligibility: Eligibility {
                    dependencies_accepted: open == 0,
                    current_spec: spec_id
                        .as_deref()
                        .is_some_and(|spec| run_spec == Some(spec)),
                    not_leased: true,
                    capable,
                    budget_reservable: context
                        .budget_headroom
                        .is_none_or(|headroom| u32::from(cost) <= headroom),
                },
            },
            state,
            revision,
            role,
            retry,
        });
    }
    Ok(rows)
}

/// Each task of `rows` the dispatch admission refused for its uncommitted files (`admitted`): BLOCKED (NEED_DECISION)
/// in `tx` with a `dirty_workspace` question listing those files (docs/adr/ADR-039.md decision 7). Their ids.
fn hold_dirty(
    tx: &rusqlite::Transaction<'_>,
    project_id: &str,
    run_id: &str,
    rows: &[Row],
    admitted: &std::collections::BTreeMap<
        String,
        Result<super::admission::Admission, super::admission::Refusal>,
    >,
    ctx: &super::writer::Ctx<'_>,
) -> Result<Vec<String>, PersistError> {
    let mut held = Vec::new();
    for r in rows {
        let task = &r.candidate.task_id;
        let Some(Err(super::admission::Refusal::DirtyWorkspace { paths: files })) =
            admitted.get(task)
        else {
            continue;
        };
        // Asked once: until the user answers, the task is only kept out of the round (M3N-052).
        if super::baseline::asked(tx, task)? {
            continue;
        }
        tx.execute(
            "UPDATE tasks SET blocked_reason = ?1, next_retry_at = NULL WHERE task_id = ?2",
            params![crate::protocol::BlockedReason::NeedDecision.as_str(), task],
        )
        .map_err(sqlite_error)?;
        let event = super::need::task_event(
            tx,
            super::need::TaskNeed {
                project_id,
                run_id,
                task_id: task,
                event_id: child_id(task, &format!("dirty_workspace/{}", r.revision)),
                reason: super::need::TaskReason::Work(super::need::WorkReason::DirtyWorkspace),
                fields: json!({"paths": files, "detail": format!(
                    "task {task}'s path scope holds files with uncommitted changes: {}", files.join(", "))}),
            },
        )?;
        writer::write(
            tx,
            &Commit {
                cas: vec![StateCas {
                    id: task.clone(),
                    expected_revision: r.revision,
                    change: Change::Task(TaskState::Blocked),
                }],
                events: vec![event],
                ..Commit::default()
            },
            ctx,
        )?;
        held.push(task.clone());
    }
    Ok(held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_008_02_drafts_with_and_without_spec_never_enter_schedule_candidates()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut conn = Connection::open_in_memory()?;
        super::super::migrate(&conn, super::super::MIGRATIONS)?;
        conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
            INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','PLAN','now');
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,kind)
              VALUES('draft','r',NULL,'PENDING','cto',1,1,'spec_draft');
            INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq,kind)
              VALUES('later','r','s','READY','cto',1,2,'spec_draft');")?;
        let tx = conn.transaction()?;
        for spec in [None, Some("s")] {
            assert!(
                candidates(&tx, "r", spec, &Context::default(), &writer::Ctx::quiet())?.is_empty()
            );
        }
        Ok(())
    }
}
