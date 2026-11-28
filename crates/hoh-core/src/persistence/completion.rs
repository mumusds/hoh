//! [`super::Store::complete_writer_attempt`]: a writer attempt's completion in one commit (docs/adr/ADR-028.md decisions
//! 3 and 4): the freeze's store side, the TaskResult's acceptance, a protocol correction or a decision, and the
//! attempt's settle, so a crash before it leaves nothing written and the write lease held, and the normal end and a
//! reconcile take the same path.

use super::candidates::{Freeze, Frozen};
use super::need::WorkReason;
use super::results::TaskResultOutcome;
use super::retry::{Repair, RepairRequest, RepairVerdict};
use super::runner::Ending;
use super::writer::{self, Change, Commit, Intent, NewEvent, StateCas};
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use crate::protocol::{BlockedReason, RejectionReason, TaskResult, TaskState};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;

/// What the host decided from a successful writer attempt's bridge (docs/adr/ADR-028.md decision 3).
#[derive(Debug, Clone)]
pub enum WriterOutcome {
    /// A committed, bounded specification draft; no candidate and no AC acceptance.
    Draft {
        git_commit: String,
        files: Box<super::SpecFiles>,
    },
    /// An uncertain or out-of-scope draft write set, preserved for the user.
    DraftBlocked { detail: String, paths: Vec<String> },
    /// Its TaskResult is COMPLETED and the workspace was prepared for a freeze: freeze, accept, settle.
    Freeze {
        job: Box<Freeze>,
        result: Box<TaskResult>,
        /// The self-test records its TaskResult names, as the host kept them (docs/adr/ADR-028.md decision 14).
        self_tests: SelfTests,
    },
    /// Its output must be corrected (missing, invalid, cut, a candidate id that is not the freeze's, a freeze refused,
    /// content already judged): one counted protocol correction, the task back to READY.
    Correct { reasons: Vec<String> },
    /// It needs a decision (FAILED, BLOCKED, INCOMPLETE, no AC to verify, a specification change, no verification
    /// team): the task BLOCKED for a decision, its question's reason a work task's (docs/adr/ADR-031.md correction A).
    Decide {
        reason: super::need::WorkReason,
        detail: String,
    },
}

/// A Developer's self-test records as the host kept them (docs/adr/ADR-028.md decision 14): the objects of those whose
/// bytes matched their digests (kind `self_test`), and those only referenced (`{name, sha256, error}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelfTests {
    pub items: Vec<super::runner::ArtifactRow>,
    pub failed: Vec<serde_json::Value>,
}

/// A writer attempt's completion.
#[derive(Debug, Clone)]
pub struct WriterCompletion {
    pub attempt_id: String,
    pub ending: Ending,
    pub outcome: WriterOutcome,
}

/// What the completion did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriterCompleted {
    /// The draft is IMPLEMENTED and awaits the user’s approval.
    Drafted,
    /// Frozen and accepted: the candidate under verification and its handoff messages.
    Verifying {
        candidate_id: String,
        handoffs: Vec<String>,
    },
    /// A protocol correction: granted (the task READY) or refused (the task BLOCKED for a decision).
    Corrected { verdict: RepairVerdict },
    /// The task BLOCKED for a decision.
    Blocked { reason: String },
    /// Failure items were attached to its task after its prompt: nothing frozen, the task back to READY for its rework
    /// (decision 3's row).
    Reworked,
    /// The attempt had already ended: nothing written (a completion asked again after its commit).
    AlreadyEnded,
    /// Its run is being cancelled: nothing frozen, accepted or counted; the attempt CANCELLED, its task the cancel's to
    /// move (ADR-021 decision 8e).
    Cancelled,
}

pub(super) fn complete(
    conn: &mut Connection,
    job: &WriterCompletion,
    ctx: &super::writer::Ctx<'_>,
) -> Result<WriterCompleted, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let attempt: Option<(String, bool, String, String, String, i64)> = tx
        .query_row(
            "SELECT a.state, a.cancel_requested, t.task_id, t.run_id, r.project_id, t.revision FROM attempts a \
             JOIN tasks t ON t.task_id = a.task_id JOIN runs r ON r.run_id = t.run_id WHERE a.attempt_id = ?1",
            params![job.attempt_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, cancelled, task_id, run_id, project_id, revision)) = attempt else {
        return Err(PersistError::IntegrityViolation(format!(
            "no attempt {}",
            job.attempt_id
        )));
    };
    // Its completion committed already (a reconcile asking again after the commit): nothing more.
    if state != "RUNNING" {
        return Ok(WriterCompleted::AlreadyEnded);
    }
    // A cancel takes precedence over how the work ended (ADR-021 decision 8e): nothing frozen, accepted or counted; the
    // settle ends the attempt CANCELLED (read again in its transaction) and leaves its task to the cancel.
    if cancelled {
        super::runner::finished_in(&tx, &job.attempt_id, &job.ending, ctx)?;
        super::writer::commit(tx, ctx)?;
        return Ok(WriterCompleted::Cancelled);
    }
    let task = Task {
        project_id,
        run_id,
        task_id,
        revision,
    };
    // Its self-test records, registered as its own products before anything references them (docs/adr/ADR-028.md
    // decision 14).
    if let WriterOutcome::Freeze { self_tests, .. } = &job.outcome {
        register_self_tests(&tx, &task, &job.attempt_id, self_tests, ctx)?;
    }
    // A refused repair standing is the first judgement of every exit (implementation correction 4, M2T16R-101): nothing
    // frozen, corrected or counted; the decision waits.
    let done = if super::verification::refused(&tx, &task.run_id)?.contains(&task.task_id) {
        refusal_holds(&tx, job, &task, ctx)?
    } else {
        match &job.outcome {
            WriterOutcome::Draft { git_commit, files } => {
                super::drafting::completed(&tx, &job.attempt_id, git_commit, files, ctx)?;
                WriterCompleted::Drafted
            }
            WriterOutcome::DraftBlocked { detail, paths } => {
                super::drafting::blocked(&tx, &job.attempt_id, detail, Some(paths), ctx)?;
                WriterCompleted::Blocked {
                    reason: if paths.is_empty() {
                        "draft_write_uncertain"
                    } else {
                        "plan.write_violation"
                    }
                    .into(),
                }
            }
            WriterOutcome::Freeze { .. } if super::drafting::is_draft(&tx, &task.task_id)? => {
                return Err(PersistError::IntegrityViolation(
                    "a specification draft cannot freeze a product candidate".into(),
                ));
            }
            WriterOutcome::Freeze {
                job: freeze,
                result,
                self_tests: _,
            } => freeze_and_accept(&tx, job, &task, freeze, result, ctx)?,
            WriterOutcome::Correct { reasons } => correct(&tx, job, &task, reasons, ctx)?,
            WriterOutcome::Decide { reason, detail } => {
                if super::drafting::is_draft(&tx, &task.task_id)? {
                    super::drafting::blocked(&tx, &job.attempt_id, detail, None, ctx)?;
                    WriterCompleted::Blocked {
                        reason: reason.as_str().into(),
                    }
                } else {
                    decide(&tx, job, &task, *reason, detail, ctx)?
                }
            }
        }
    };
    // The attempt settles in the same commit; its task has moved (VERIFYING, READY or BLOCKED), so the settle leaves it
    // alone, and the write lease goes with the attempt's end.
    super::runner::finished_in(&tx, &job.attempt_id, &job.ending, ctx)?;
    super::writer::commit(tx, ctx)?;
    Ok(done)
}

/// What the host decided from a successful verifier attempt's bridge (docs/adr/ADR-028.md decision 11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierOutcome {
    /// Its TaskResult is COMPLETED and its report valid: settled, its task IMPLEMENTED, its report registered.
    Settle { report: Box<VerifierReport> },
    /// Its result is missing, invalid or cut: one counted protocol correction within its round.
    Correct { reasons: Vec<String> },
    /// A legal FAILED, BLOCKED or INCOMPLETE result: verified again within its round, counted by `Repair::Reverify`.
    Reverify { status: String, reason: String },
}

/// A verifier's report kept as objects (docs/adr/ADR-028.md decision 15) as the host checked it (docs/adr/ADR-029.md
/// decision 7): its status, the report, its objects and its native attempt's sessions and status, which the store
/// judges at its intake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierReport {
    pub role: String,
    /// PASS, FAIL or UNKNOWN.
    pub status: String,
    /// Its findings' summaries, as its report gives them: a FAIL report's failure item names them (decision 12).
    pub findings: Vec<String>,
    pub report: super::runner::ArtifactRow,
    pub native_attempt: super::runner::ArtifactRow,
    /// The report as built (contracts/independent-report.schema.json).
    pub report_json: serde_json::Value,
    /// Its raw session log's object (the turn's stdout log).
    pub raw_session: super::runner::ArtifactRow,
    /// Its native attempt's `session_ids` and `status`, as the host read them from that object.
    pub native_session_ids: Vec<String>,
    pub native_status: String,
    /// Its TaskResult's `issues`, whose confirmations of the Issues it was delivered are kept with its report
    /// (docs/adr/ADR-029.md decision 10); anything else there is dropped with a diagnostic.
    pub confirmations: Vec<serde_json::Value>,
}

impl VerifierReport {
    /// Its intake by attempt `attempt_id` (docs/adr/ADR-029.md decision 7).
    pub fn intake(&self, attempt_id: &str) -> super::reports::ReportIntake {
        super::reports::ReportIntake {
            attempt_id: attempt_id.to_owned(),
            report: self.report_json.clone(),
            report_artifact: self.report.clone(),
            raw_artifact: self.raw_session.clone(),
            native_artifact: self.native_attempt.clone(),
            native_session_ids: self.native_session_ids.clone(),
            native_status: self.native_status.clone(),
        }
    }
}

/// A verifier attempt's completion.
#[derive(Debug, Clone)]
pub struct VerifierCompletion {
    pub attempt_id: String,
    pub ending: Ending,
    pub outcome: VerifierOutcome,
}

/// What a verifier's completion did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierCompleted {
    Settled,
    /// Settled with its report REJECTED (docs/adr/ADR-029.md decision 7): its task BLOCKED for a decision.
    ReportRejected {
        reasons: Vec<String>,
    },
    Corrected {
        verdict: RepairVerdict,
    },
    Reverified {
        verdict: RepairVerdict,
    },
    AlreadyEnded,
    Cancelled,
}

/// Complete verifier attempt `job.attempt_id` in one commit (docs/adr/ADR-028.md decision 11).
pub(super) fn complete_verifier(
    conn: &mut Connection,
    job: &VerifierCompletion,
    ctx: &super::writer::Ctx<'_>,
) -> Result<VerifierCompleted, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let attempt: Option<(String, bool, String, String, String, i64)> = tx
        .query_row(
            "SELECT a.state, a.cancel_requested, t.task_id, t.run_id, r.project_id, t.revision FROM attempts a \
             JOIN tasks t ON t.task_id = a.task_id JOIN runs r ON r.run_id = t.run_id WHERE a.attempt_id = ?1",
            params![job.attempt_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((state, cancelled, task_id, run_id, project_id, revision)) = attempt else {
        return Err(PersistError::IntegrityViolation(format!(
            "no attempt {}",
            job.attempt_id
        )));
    };
    if state != "RUNNING" {
        return Ok(VerifierCompleted::AlreadyEnded);
    }
    let finish = |tx: Transaction<'_>, done| -> Result<VerifierCompleted, PersistError> {
        super::runner::finished_in(&tx, &job.attempt_id, &job.ending, ctx)?;
        super::writer::commit(tx, ctx)?;
        Ok(done)
    };
    if cancelled {
        return finish(tx, VerifierCompleted::Cancelled);
    }
    let (round_id, root) =
        super::verification::round_of_task(&tx, &run_id, &task_id)?.ok_or_else(|| {
            PersistError::IntegrityViolation(format!("{task_id} is no round's verifier"))
        })?;
    let task = Task {
        project_id,
        run_id,
        task_id,
        revision,
    };
    let event =
        |name: &str, kind: crate::kinds::ProducedEventKind, payload: serde_json::Value| NewEvent {
            intent: Intent::Progress,
            project_id: task.project_id.clone(),
            event_id: child_id(&job.attempt_id, name),
            run_id: Some(task.run_id.clone()),
            kind,
            payload,
        };
    let (done, status) = match &job.outcome {
        VerifierOutcome::Settle { report } => {
            // Its report, judged and kept (docs/adr/ADR-029.md decision 7), and named for the round's classification
            // (ADR-028 decision 15).
            let intake = super::reports::intake_in(&tx, &report.intake(&job.attempt_id), ctx)?;
            // A report that stands (CURRENT or STALE): its findings as Issues, its confirmations of the Issues it was
            // delivered and its observations as facts (docs/adr/ADR-029.md decisions 9 and 10); a REJECTED one is
            // untrusted: none.
            let (confirmations, dropped) = match (&intake.report_id, intake.state) {
                (Some(report_id), state) if state != super::reports::ReportState::Rejected => {
                    let (kept, dropped) =
                        super::issues::confirmations(&tx, &job.attempt_id, &report.confirmations)?;
                    super::issues::take_report(
                        &tx,
                        &job.attempt_id,
                        report_id,
                        &report.report_json,
                        &kept,
                    )?;
                    (kept, dropped)
                }
                _ => (Vec::new(), Vec::new()),
            };
            let mut events = vec![event(
                "verification_report",
                crate::kinds::ProducedEventKind::VerificationReport,
                json!({"attempt_id": job.attempt_id, "task_id": task.task_id, "round_id": round_id,
                    "role": report.role, "status": report.status, "findings": report.findings,
                    "report": {"path": report.report.path, "sha256": report.report.sha256},
                    "native_attempt": {"path": report.native_attempt.path,
                        "sha256": report.native_attempt.sha256},
                    "report_id": intake.report_id, "state": intake.state.as_str(),
                    "confirmations": confirmations}),
            )];
            if !dropped.is_empty() {
                events.push(event(
                    "confirmations_dropped",
                    crate::kinds::ProducedEventKind::VerificationConfirmationsDropped,
                    json!({"attempt_id": job.attempt_id, "round_id": round_id, "dropped": dropped}),
                ));
            }
            writer::write(
                &tx,
                &Commit {
                    events,
                    ..Commit::default()
                },
                ctx,
            )?;
            super::issues::settle_all(&tx, &task.run_id, Intent::Progress)?;
            if intake.state == super::reports::ReportState::Rejected {
                // The exit of a verifier dispatched in a session not its own (ADR-028 decision 10, M2T16D-361): the
                // same session would only be refused again; its task waits for a decision (M2-T13's to clear).
                super::verification::refuse(
                    &tx,
                    ctx,
                    &super::verification::Refusal {
                        project_id: &task.project_id,
                        run_id: &task.run_id,
                        task_id: &task.task_id,
                        revision: task.revision,
                        round_id: &round_id,
                        cause: "report-rejected",
                        reason: super::need::VerifierReason::ReportRejected,
                        detail: intake.reasons.join("; "),
                        invalid: None,
                        facts: json!({"attempt_id": job.attempt_id, "report_id": intake.report_id,
                            "reasons": intake.reasons}),
                    },
                )?;
                (
                    VerifierCompleted::ReportRejected {
                        reasons: intake.reasons,
                    },
                    "COMPLETED".to_owned(),
                )
            } else {
                (VerifierCompleted::Settled, "COMPLETED".to_owned())
            }
        }
        VerifierOutcome::Correct { reasons } => {
            writer::write(
                &tx,
                &Commit {
                    events: vec![event(
                        "output_invalid",
                        crate::kinds::ProducedEventKind::VerificationOutputInvalid,
                        json!({"attempt_id": job.attempt_id, "task_id": task.task_id, "round_id": round_id,
                            "reasons": reasons}),
                    )],
                    ..Commit::default()
                },
                ctx,
            )?;
            (
                VerifierCompleted::Corrected {
                    verdict: correct_attempt(&tx, &job.attempt_id, &task, reasons, ctx)?,
                },
                "missing".to_owned(),
            )
        }
        VerifierOutcome::Reverify { status, reason } => {
            let request = RepairRequest {
                run_id: task.run_id.clone(),
                task_id: task.task_id.clone(),
                repair: Repair::Reverify { root: root.clone() },
                limit: super::retry::REVERIFY_LIMIT,
                detail: reason.clone(),
                action_id: Some(job.attempt_id.clone()),
                hold: false,
            };
            let (verdict, mut commit) = super::retry::repair_in(&tx, &request)?;
            super::verification::with_deferred(
                &mut commit,
                &super::verification::deferred_of(&tx, &round_id)?,
            );
            if let RepairVerdict::Granted { .. } = verdict {
                commit.cas.push(StateCas {
                    id: task.task_id.clone(),
                    expected_revision: task.revision,
                    change: Change::Task(TaskState::Ready),
                });
                commit.events.push(NewEvent {
                    intent: Intent::Progress,
                    project_id: task.project_id.clone(),
                    event_id: child_id(&job.attempt_id, "reverify"),
                    run_id: Some(task.run_id.clone()),
                    kind: crate::kinds::ProducedEventKind::TaskReverify,
                    payload: json!({"task_id": task.task_id, "attempt_id": job.attempt_id, "round_id": round_id,
                        "round_root": root, "status": status, "reason": reason}),
                });
            }
            writer::write(&tx, &commit, ctx)?;
            (VerifierCompleted::Reverified { verdict }, status.clone())
        }
    };
    writer::write(
        &tx,
        &Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: task.project_id.clone(),
                event_id: child_id(&job.attempt_id, "verification_result"),
                run_id: Some(task.run_id.clone()),
                kind: crate::kinds::ProducedEventKind::VerificationResult,
                payload: json!({"attempt_id": job.attempt_id, "task_id": task.task_id, "round_id": round_id,
                    "result_status": status}),
            }],
            ..Commit::default()
        },
        ctx,
    )?;
    finish(tx, done)
}

struct Task {
    project_id: String,
    run_id: String,
    task_id: String,
    revision: i64,
}

/// Freeze and accept; a refused acceptance rolls the freeze back (no candidate row, nothing made STALE) and becomes a
/// correction, or a decision for a specification the run does not have.
/// Register attempt `attempt_id`'s kept self-test records (`artifacts` rows) and their `attempt.artifacts` event, as
/// the runner registers its raw logs (docs/adr/ADR-026.md decision 10); nothing when it kept and referenced none.
fn register_self_tests(
    tx: &Transaction<'_>,
    task: &Task,
    attempt_id: &str,
    kept: &SelfTests,
    ctx: &super::writer::Ctx<'_>,
) -> Result<(), PersistError> {
    if kept.items.is_empty() && kept.failed.is_empty() {
        return Ok(());
    }
    super::runner::register(tx, &kept.items)?;
    let session: Option<String> = tx
        .query_row(
            "SELECT session_id FROM attempts WHERE attempt_id = ?1",
            params![attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let role: Option<String> = tx
        .query_row(
            "SELECT role FROM tasks WHERE task_id = ?1",
            params![task.task_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    writer::write(
        tx,
        &Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: task.project_id.clone(),
                event_id: child_id(attempt_id, super::context::SELF_TESTS_EVENT),
                run_id: Some(task.run_id.clone()),
                kind: crate::kinds::ProducedEventKind::AttemptArtifacts,
                payload: json!({"attempt_id": attempt_id, "run_id": task.run_id, "role": role,
                    "session_id": session, "items": kept.items.iter().map(super::runner::ArtifactRow::json)
                        .collect::<Vec<_>>(), "failed": kept.failed}),
            }],
            ..Commit::default()
        },
        ctx,
    )
    .map(drop)
}

fn freeze_and_accept(
    tx: &Transaction<'_>,
    job: &WriterCompletion,
    task: &Task,
    freeze: &Freeze,
    result: &TaskResult,
    ctx: &super::writer::Ctx<'_>,
) -> Result<WriterCompleted, PersistError> {
    let id = freeze.sealed.candidate_id.clone();
    if let Some(given) = result.candidate_id.as_ref().filter(|g| **g != id) {
        let reason = format!("the TaskResult names candidate {given}, not the frozen {id}");
        return correct(tx, job, task, &[reason], ctx);
    }
    // Failure items attached to its task after its prompt's context was read (the watermark its RUNNING commit recorded,
    // else its RUNNING move): its work did not see them, so nothing is frozen and it goes back to READY for the rework
    // its next attempt's context lists (decision 3's row; the items were counted when attached, M2T16D-800, M2T16R-01).
    let after_prompt: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM events a WHERE a.kind = 'verification.failures_attached' AND a.run_id = ?1 \
             AND json_extract(a.payload_json, '$.task_id') = ?2 AND a.seq > coalesce( \
               (SELECT json_extract(w.payload_json, '$.context_seq') FROM events w WHERE w.event_id = ?4), \
               (SELECT max(m.seq) FROM events m WHERE m.kind = 'attempt.moved' \
                 AND json_extract(m.payload_json, '$.attempt_id') = ?3 AND json_extract(m.payload_json, '$.to') = 'RUNNING'), \
               0))",
            params![
                task.run_id,
                task.task_id,
                job.attempt_id,
                child_id(&job.attempt_id, "workspace_start")
            ],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if after_prompt {
        tx.execute(
            "UPDATE tasks SET layer = 0, attempt_count = 0, next_retry_at = NULL WHERE task_id = ?1",
            params![task.task_id],
        )
        .map_err(sqlite_error)?;
        writer::write(
            tx,
            &Commit {
                cas: vec![StateCas {
                    id: task.task_id.clone(),
                    expected_revision: task.revision,
                    change: Change::Task(TaskState::Ready),
                }],
                events: vec![NewEvent {
                    intent: Intent::Progress,
                    project_id: task.project_id.clone(),
                    event_id: child_id(&job.attempt_id, "rework"),
                    run_id: Some(task.run_id.clone()),
                    kind: crate::kinds::ProducedEventKind::TaskRework,
                    payload: json!({"task_id": task.task_id, "attempt_id": job.attempt_id,
                        "reason": "failures_after_prompt"}),
                }],
                ..Commit::default()
            },
            ctx,
        )?;
        return Ok(WriterCompleted::Reworked);
    }
    // What would refuse the acceptance whole is decided before any freeze (M2T16D-353, -1055): no criterion to verify
    // under the run's specification, or no qa or reviewer bound to verify it.
    let criteria: i64 = tx
        .query_row(
            "SELECT count(*) FROM task_requirements tr JOIN runs r ON r.run_id = ?2 \
             JOIN acceptance_criteria ac ON ac.requirement_id = tr.requirement_id AND ac.spec_id = tr.spec_id \
             WHERE tr.task_id = ?1 AND tr.spec_id = r.spec_id",
            params![task.task_id, task.run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if criteria == 0 {
        return decide(
            tx,
            job,
            task,
            WorkReason::NoAcceptanceCriteria,
            "the task has no acceptance criterion under the run's specification: nothing to verify (REQ-053 \
             behaviour 8)",
            ctx,
        );
    }
    // "Missing" is no binding row only (docs/adr/ADR-030.md decision 8): a built-in role cannot be removed, so only a
    // hand-made fixture lacks one. A verifier's binding BLOCKED for any reason does not stop the freeze: its task is
    // marked and waits (decision 7), and without its report there is no join, so the candidate is never ACCEPTED.
    for role in super::results::VERIFIERS {
        if super::decide::load_binding(tx, &task.run_id, role, &ctx.resource_bundle.version())?
            .is_none()
        {
            return decide(
                tx,
                job,
                task,
                WorkReason::VerificationTeamMissing,
                &format!(
                    "no {role} is bound to verify the candidate (docs/adr/ADR-030.md decision 8)"
                ),
                ctx,
            );
        }
    }
    tx.execute_batch("SAVEPOINT completion_freeze")
        .map_err(sqlite_error)?;
    let rollback = |tx: &Transaction<'_>| {
        tx.execute_batch(
            "ROLLBACK TO SAVEPOINT completion_freeze; RELEASE SAVEPOINT completion_freeze",
        )
        .map_err(sqlite_error)
    };
    // The same content under verification gets a round of its own on that candidate (decision 3's row, M2T16D-101).
    let mut on_verifying = false;
    let refusal = match super::candidates::freeze_in(tx, freeze) {
        Ok(Frozen::New { .. }) => None,
        Ok(Frozen::Existing { state, .. }) if state == "FROZEN" => None,
        Ok(Frozen::Existing { state, .. }) if state == "VERIFYING" => {
            // A flaky round on it, or a flaky join of it: the same content cannot satisfy FLAKY, a new commit can
            // (M2T16D-454, -557; docs/adr/ADR-031.md decision 8's flaky row).
            if flaky(tx, &task.run_id, &id, &mut super::recovery::Work::default())? {
                Some(format!(
                    "the same content is under verification as {id} with a flaky criterion, which the same content \
                     cannot satisfy: a new commit is needed"
                ))
            } else {
                on_verifying = true;
                None
            }
        }
        Ok(Frozen::Existing { state, .. }) => Some(format!(
            "the same content was frozen before in this run and is {state}: commit anew"
        )),
        Err(PersistError::CandidateOfAnotherRun { run_id, .. }) => Some(format!(
            "the same content was frozen in run {run_id}: commit anew"
        )),
        Err(e) => return Err(e),
    };
    if let Some(reason) = refusal {
        rollback(tx)?;
        return correct(tx, job, task, &[reason], ctx);
    }
    let mut accepted = result.clone();
    accepted.candidate_id = Some(id.clone());
    match super::results::accept_in(tx, &accepted, on_verifying, ctx)? {
        TaskResultOutcome::Accepted { handoffs, .. } | TaskResultOutcome::Replayed { handoffs } => {
            tx.execute_batch("RELEASE SAVEPOINT completion_freeze")
                .map_err(sqlite_error)?;
            Ok(WriterCompleted::Verifying {
                candidate_id: id,
                handoffs,
            })
        }
        TaskResultOutcome::Rejected { reason, detail, .. } => {
            rollback(tx)?;
            if reason == RejectionReason::SpecMismatch {
                decide(
                    tx,
                    job,
                    task,
                    WorkReason::SpecMismatch,
                    &format!("{detail}: a specification change goes through M3-T02's flow"),
                    ctx,
                )
            } else {
                correct(tx, job, task, &[detail], ctx)
            }
        }
    }
}

/// Whether candidate `candidate` of run `run_id` was found flaky: a round on it closed `flaky`, or its join was of class
/// `flaky` (M2T16D-454, -557; docs/adr/ADR-031.md decision 8's flaky row): the same content cannot satisfy it. Its work
/// counted (M2T13R-302): read by the run's key (`events_run_kind`, one probe per kind), never other runs' events — a
/// round's close and a join are always the candidate's run's events (Progress, never written project-scoped).
pub(super) fn flaky(
    conn: &rusqlite::Connection,
    run_id: &str,
    candidate: &str,
    work: &mut super::recovery::Work,
) -> Result<bool, PersistError> {
    let mut statement = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM events WHERE run_id = ?2 AND kind = 'verification.round_closed' \
               AND json_extract(payload_json, '$.candidate_id') = ?1 AND json_extract(payload_json, '$.verdict') = 'flaky') \
             OR EXISTS(SELECT 1 FROM events WHERE run_id = ?2 AND kind = 'verification.joined' \
               AND json_extract(payload_json, '$.candidate_id') = ?1 AND json_extract(payload_json, '$.class') = 'flaky')",
        )
        .map_err(sqlite_error)?;
    let found = statement
        .query_row(params![candidate, run_id], |r| r.get(0))
        .map_err(sqlite_error)?;
    work.count(&statement);
    Ok(found)
}

/// One protocol correction of the task, counted by Repair::Protocol keyed by the first attempt of its chain (the
/// attempts since its last candidate_ready); granted, the task back to READY; refused, BLOCKED for a decision.
fn correct(
    tx: &Transaction<'_>,
    job: &WriterCompletion,
    task: &Task,
    reasons: &[String],
    ctx: &super::writer::Ctx<'_>,
) -> Result<WriterCompleted, PersistError> {
    correct_attempt(tx, &job.attempt_id, task, reasons, ctx)
        .map(|verdict| WriterCompleted::Corrected { verdict })
}

/// One counted protocol correction of `attempt_id`'s output (docs/adr/ADR-028.md decision 12): the task READY when
/// granted, BLOCKED for a decision when refused.
fn correct_attempt(
    tx: &Transaction<'_>,
    attempt_id: &str,
    task: &Task,
    reasons: &[String],
    ctx: &super::writer::Ctx<'_>,
) -> Result<RepairVerdict, PersistError> {
    let root = chain_root(tx, &task.task_id, attempt_id)?;
    let limit = repair_limit(tx, &task.run_id, "protocol")?;
    let request = RepairRequest {
        run_id: task.run_id.clone(),
        task_id: task.task_id.clone(),
        repair: Repair::Protocol {
            attempt_id: root.clone(),
        },
        limit,
        detail: reasons.join("; "),
        action_id: Some(attempt_id.to_owned()),
        hold: false,
    };
    let (verdict, mut commit) = super::retry::repair_in(tx, &request)?;
    if let RepairVerdict::Granted { .. } = verdict {
        commit.cas.push(StateCas {
            id: task.task_id.clone(),
            expected_revision: task.revision,
            change: Change::Task(TaskState::Ready),
        });
        commit.events.push(NewEvent {
            intent: Intent::Progress,
            project_id: task.project_id.clone(),
            event_id: child_id(attempt_id, "protocol_correction"),
            run_id: Some(task.run_id.clone()),
            kind: crate::kinds::ProducedEventKind::TaskProtocolCorrection,
            payload: json!({
                "task_id": task.task_id, "attempt_id": attempt_id, "root": root, "reasons": reasons,
            }),
        });
    }
    writer::write(tx, &commit, ctx)?;
    Ok(verdict)
}

/// The task BLOCKED for a decision, with the reason (W12, docs/adr/ADR-031.md correction A).
fn decide(
    tx: &Transaction<'_>,
    job: &WriterCompletion,
    task: &Task,
    reason: WorkReason,
    detail: &str,
    ctx: &super::writer::Ctx<'_>,
) -> Result<WriterCompleted, PersistError> {
    let event = super::need::task_event(
        tx,
        super::need::TaskNeed {
            project_id: &task.project_id,
            run_id: &task.run_id,
            task_id: &task.task_id,
            event_id: child_id(&job.attempt_id, super::need::KIND),
            reason: super::need::TaskReason::Work(reason),
            fields: json!({"attempt_id": job.attempt_id, "detail": detail}),
        },
    )?;
    block(tx, task, event, ctx)?;
    Ok(WriterCompleted::Blocked {
        reason: reason.as_str().to_owned(),
    })
}

/// The task BLOCKED again while a refused repair of it stands: no question of its own, its anchor stays the refusal
/// (docs/adr/ADR-031.md decision 6).
fn refusal_holds(
    tx: &Transaction<'_>,
    job: &WriterCompletion,
    task: &Task,
    ctx: &super::writer::Ctx<'_>,
) -> Result<WriterCompleted, PersistError> {
    let event = super::need::refusal_reblock(
        &task.project_id,
        &task.run_id,
        &task.task_id,
        child_id(&job.attempt_id, super::need::KIND),
        json!({"attempt_id": job.attempt_id, "detail": "a refused repair of this task waits for a decision; nothing \
            is frozen or corrected until it is cleared"}),
    );
    block(tx, task, event, ctx)?;
    Ok(WriterCompleted::Blocked {
        reason: "repair_refused".to_owned(),
    })
}

/// Task `task` BLOCKED (NEED_DECISION) with its `need_decision` `event`.
fn block(
    tx: &Transaction<'_>,
    task: &Task,
    mut event: NewEvent,
    ctx: &super::writer::Ctx<'_>,
) -> Result<(), PersistError> {
    let from: String = tx
        .query_row(
            "SELECT state FROM tasks WHERE task_id=?1",
            [&task.task_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    event.payload["task_transition"] = json!({"from":from,"to":"BLOCKED"});
    tx.execute(
        "UPDATE tasks SET blocked_reason = ?1, next_retry_at = NULL WHERE task_id = ?2",
        params![BlockedReason::NeedDecision.as_str(), task.task_id],
    )
    .map_err(sqlite_error)?;
    let commit = Commit {
        cas: vec![StateCas {
            id: task.task_id.clone(),
            expected_revision: task.revision,
            change: Change::Task(TaskState::Blocked),
        }],
        events: vec![event],
        ..Commit::default()
    };
    writer::write(tx, &commit, ctx).map(drop)
}

/// The run's repair limit `kind` (`local` or `protocol`) from its configuration snapshot; a run snapshotted before the
/// limits were has the configuration's defaults (`max_local_repairs` 3, `max_protocol_repairs` 2).
pub(super) fn repair_limit(
    tx: &Transaction<'_>,
    run_id: &str,
    kind: &str,
) -> Result<u32, PersistError> {
    let limit: Option<i64> = tx
        .query_row(
            &format!(
                "SELECT json_extract(config_snapshot_json, '$.repairs.{kind}') FROM runs WHERE run_id = ?1"
            ),
            params![run_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?
        .flatten();
    let budget = crate::config::Config::default().budget;
    let default = if kind == "local" {
        budget.max_local_repairs
    } else {
        budget.max_protocol_repairs
    };
    Ok(limit.and_then(|l| u32::try_from(l).ok()).unwrap_or(default))
}

/// The first attempt of the task since the attempt of its last candidate_ready (insertion order), else its first.
fn chain_root(
    tx: &Transaction<'_>,
    task_id: &str,
    attempt_id: &str,
) -> Result<String, PersistError> {
    let root: Option<String> = tx
        .query_row(
            "SELECT a.attempt_id FROM attempts a WHERE a.task_id = ?1 AND a.rowid > COALESCE((\
               SELECT b.rowid FROM attempts b WHERE b.attempt_id = (\
                 SELECT json_extract(e.payload_json, '$.attempt_id') FROM events e WHERE e.kind = 'candidate_ready' \
                 AND json_extract(e.payload_json, '$.task_id') = ?1 ORDER BY e.seq DESC LIMIT 1)), 0) \
             ORDER BY a.rowid LIMIT 1",
            params![task_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    Ok(root.unwrap_or_else(|| attempt_id.to_owned()))
}

#[cfg(test)]
pub(super) mod tests;

/// Read-only work uses the same bounded protocol correction policy as other work, without freezing a candidate.
pub(super) fn correct_readonly_output(
    tx: &Transaction<'_>,
    attempt: &str,
    task_id: &str,
    reasons: &[String],
    ctx: &super::writer::Ctx<'_>,
) -> Result<RepairVerdict, PersistError> {
    let task=tx.query_row("SELECT r.project_id,t.run_id,t.revision FROM tasks t JOIN runs r USING(run_id) WHERE t.task_id=?1",params![task_id],|r|Ok(Task {project_id:r.get(0)?,run_id:r.get(1)?,task_id:task_id.into(),revision:r.get(2)?})).map_err(sqlite_error)?;
    correct_attempt(tx, attempt, &task, reasons, ctx)
}
