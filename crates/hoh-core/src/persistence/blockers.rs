//! Run-level blocker claims (docs/adr/ADR-025.md decision 5): a run's blocker set is the union of the reasons of its
//! claims not yet released. A claim is a `run.blocker_claimed{reason, source}` event and its release a
//! `run.blocker_released{reason, source}`, written with the run's `blocked_reasons_json` and `blocked_reason` in one
//! transaction; each source releases only its own claims. The sources: `pace` (what blocks the tasks of a run none of
//! whose tasks can move on), `budget` (a cost limit it cannot enforce), `supervisor` and `commander:<decision_id>`.

use super::writer::{self, Change, Commit, Ctx, Intent, NewEvent, StateCas};
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use crate::lifecycle::Lifecycle as _;
use crate::protocol::{BlockedReason, RunState};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The pace's source: what blocks the tasks of a stalled run.
pub(super) const PACE: &str = "pace";
/// The budget's source: a cost limit that cannot be enforced.
pub(super) const BUDGET: &str = "budget";

const CLAIMED: &str = "run.blocker_claimed";
const RELEASED: &str = "run.blocker_released";

/// BlockedReason precedence for a run (protocol.schema.json): BLOCKED_AUTH > COMMANDER_UNAVAILABLE >
/// BUDGET_UNENFORCEABLE > BLOCKED_CAPABILITY > NEED_DECISION; the others after them.
pub(super) fn precedence(reason: BlockedReason) -> u8 {
    match reason {
        BlockedReason::BlockedAuth => 0,
        BlockedReason::CommanderUnavailable => 1,
        BlockedReason::BudgetUnenforceable => 2,
        BlockedReason::BlockedCapability => 3,
        BlockedReason::NeedDecision => 4,
        _ => 5,
    }
}

/// Order reasons by precedence (then by name), each once; a reason that never blocks a run
/// ([`BlockedReason::blocks_run`]) is left out, so no run-level set or claim holds one.
pub(super) fn ordered(reasons: impl IntoIterator<Item = BlockedReason>) -> Vec<BlockedReason> {
    let mut reasons: Vec<BlockedReason> = reasons.into_iter().filter(|r| r.blocks_run()).collect();
    reasons.sort_by_key(|r| (precedence(*r), r.as_str()));
    reasons.dedup();
    reasons
}

/// A run's open claims, read in a transaction, and the claim events this transaction adds.
pub(super) struct Claims {
    project_id: String,
    run_id: String,
    /// (source, reason) of every claim not yet released.
    open: BTreeSet<(String, BlockedReason)>,
    /// The run's set as its row holds it.
    stored: Vec<BlockedReason>,
    events: Vec<NewEvent>,
    /// The run's claim events so far: the next one's number.
    next: usize,
}

impl Claims {
    /// The run's open claims. A row with a set and no claim event (a run M2-T19 blocked) is taken over: its reasons
    /// become the budget's (BUDGET_UNENFORCEABLE) and the pace's (the others) claims, recorded as `migrated`.
    pub(super) fn load(
        tx: &rusqlite::Connection,
        project_id: &str,
        run_id: &str,
    ) -> Result<Claims, PersistError> {
        let stored: String = tx
            .query_row(
                "SELECT blocked_reasons_json FROM runs WHERE run_id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        // The row's set as it is, a reason that never blocks a run included, so a row holding one differs from the
        // claims' set and is written back without it (M3A-150).
        let mut stored: Vec<BlockedReason> = serde_json::from_str::<Vec<String>>(&stored)
            .unwrap_or_default()
            .iter()
            .filter_map(|r| BlockedReason::parse(r))
            .collect();
        stored.sort_by_key(|r| (precedence(*r), r.as_str()));
        stored.dedup();
        // The latest claim event carries the open claims after it and its number (docs/adr/ADR-025.md v20,
        // M2T08R-403): two index lookups, not the run's whole claim history.
        let mut latest: Option<(i64, String)> = None;
        for kind in [CLAIMED, RELEASED] {
            let row: Option<(i64, String)> = tx
                .query_row(
                    "SELECT seq, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 ORDER BY seq DESC LIMIT 1",
                    params![run_id, kind],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?;
            if row.as_ref().map(|r| r.0) > latest.as_ref().map(|l| l.0) {
                latest = row;
            }
        }
        if let Some((_, payload)) = &latest {
            let payload: Value = serde_json::from_str(payload).map_err(|e| {
                PersistError::IntegrityViolation(format!("a claim event of {run_id}: {e}"))
            })?;
            if let (Some(open), Some(n)) = (payload["open"].as_array(), payload["n"].as_u64()) {
                // The event's own claim is checked as a replayed one is (M3A-151).
                if payload["source"].as_str().is_none()
                    || payload["reason"]
                        .as_str()
                        .and_then(BlockedReason::parse)
                        .filter(|r| r.blocks_run())
                        .is_none()
                {
                    return Err(PersistError::IntegrityViolation(format!(
                        "a claim event of {run_id} names no source or no reason that blocks a run: {payload}"
                    )));
                }
                let mut claims = Claims {
                    project_id: project_id.to_owned(),
                    run_id: run_id.to_owned(),
                    open: BTreeSet::new(),
                    stored,
                    events: Vec::new(),
                    next: usize::try_from(n).unwrap_or(usize::MAX - 1) + 1,
                };
                for pair in open {
                    let (Some(source), Some(reason)) = (
                        pair[0].as_str(),
                        pair[1]
                            .as_str()
                            .and_then(BlockedReason::parse)
                            .filter(|r| r.blocks_run()),
                    ) else {
                        return Err(PersistError::IntegrityViolation(format!(
                            "a claim snapshot of {run_id} names no source or no reason that blocks a run: {pair}"
                        )));
                    };
                    claims.open.insert((source.to_owned(), reason));
                }
                return Ok(claims);
            }
        }
        // Claim events written before their snapshot: replayed.
        let mut statement = tx
            .prepare(
                "SELECT kind, payload_json FROM events WHERE run_id = ?1 AND kind IN (?2, ?3) ORDER BY seq",
            )
            .map_err(sqlite_error)?;
        let rows: Vec<(String, String)> = statement
            .query_map(params![run_id, CLAIMED, RELEASED], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?;
        let mut claims = Claims {
            project_id: project_id.to_owned(),
            run_id: run_id.to_owned(),
            open: BTreeSet::new(),
            stored,
            events: Vec::new(),
            next: rows.len(),
        };
        for (kind, payload) in &rows {
            let payload: Value = serde_json::from_str(payload).map_err(|e| {
                PersistError::IntegrityViolation(format!("a claim event of {run_id}: {e}"))
            })?;
            let (Some(source), Some(reason)) = (
                payload["source"].as_str(),
                payload["reason"]
                    .as_str()
                    .and_then(BlockedReason::parse)
                    .filter(|r| r.blocks_run()),
            ) else {
                return Err(PersistError::IntegrityViolation(format!(
                    "a claim event of {run_id} names no source or no reason that blocks a run: {payload}"
                )));
            };
            let claim = (source.to_owned(), reason);
            if kind == CLAIMED {
                claims.open.insert(claim);
            } else {
                claims.open.remove(&claim);
            }
        }
        if rows.is_empty() {
            for reason in ordered(claims.stored.clone()) {
                let source = if reason == BlockedReason::BudgetUnenforceable {
                    BUDGET
                } else {
                    PACE
                };
                claims.open.insert((source.to_owned(), reason));
                claims.record(
                    crate::kinds::ProducedEventKind::RunBlockerClaimed,
                    source,
                    reason,
                    true,
                );
            }
        }
        Ok(claims)
    }

    fn record(
        &mut self,
        kind: crate::kinds::ProducedEventKind,
        source: &str,
        reason: BlockedReason,
        migrated: bool,
    ) {
        // With the open claims after it and its number: the next load reads this one event (v20).
        let open: Vec<Value> = self
            .open
            .iter()
            .map(|(s, r)| json!([s, r.as_str()]))
            .collect();
        let mut payload =
            json!({"reason": reason.as_str(), "source": source, "open": open, "n": self.next});
        if migrated {
            payload["migrated"] = json!(true);
        }
        self.events.push(NewEvent {
            intent: Intent::Progress,
            project_id: self.project_id.clone(),
            event_id: child_id(&self.run_id, &format!("blocker/{}", self.next)),
            run_id: Some(self.run_id.clone()),
            kind,
            payload,
        });
        self.next += 1;
    }

    /// Make `source`'s open claims exactly `reasons`: its claims no longer named are released, the new ones claimed.
    pub(super) fn set(&mut self, source: &str, reasons: &[BlockedReason]) {
        let want = ordered(reasons.iter().copied());
        let have: Vec<BlockedReason> = ordered(
            self.open
                .iter()
                .filter(|(s, _)| s == source)
                .map(|(_, r)| *r),
        );
        for reason in have.iter().filter(|r| !want.contains(r)) {
            self.open.remove(&(source.to_owned(), *reason));
            self.record(
                crate::kinds::ProducedEventKind::RunBlockerReleased,
                source,
                *reason,
                false,
            );
        }
        for reason in want.iter().filter(|r| !have.contains(r)) {
            self.open.insert((source.to_owned(), *reason));
            self.record(
                crate::kinds::ProducedEventKind::RunBlockerClaimed,
                source,
                *reason,
                false,
            );
        }
    }

    /// The sources holding `reason` open, in order (the run's questions are the NEED_DECISION ones, docs/adr/ADR-031.md
    /// decision 6).
    pub(super) fn held(&self, reason: BlockedReason) -> Vec<String> {
        self.open
            .iter()
            .filter(|(_, r)| *r == reason)
            .map(|(s, _)| s.clone())
            .collect()
    }

    /// Whether `source` holds any open claim.
    pub(super) fn held_by(&self, source: &str) -> bool {
        self.open.iter().any(|(s, _)| s == source)
    }

    /// The run's blocker set: the reasons of its open claims, by precedence.
    pub(super) fn reasons(&self) -> Vec<BlockedReason> {
        ordered(self.open.iter().map(|(_, r)| *r))
    }

    /// Whether the set differs from the one the run's row holds.
    pub(super) fn changed(&self) -> bool {
        self.reasons() != self.stored
    }

    /// Write the set into the run's row (its `blocked_reason` the first by precedence); the claim events to append in
    /// the same commit. A set emptied here is cleared by the run's own move out of BLOCKED (`Change::Unblock`), which
    /// the caller adds to the commit: a BLOCKED row always names a reason. A run in another state (PAUSED,
    /// INCOMPLETE, … where `follow` moves nothing) has its row cleared here, so a later ResumeRun finds the set as the
    /// claims leave it (docs/adr/ADR-031.md decisions 8 and 16: an answer's release on a stopped run).
    pub(super) fn store(self, tx: &Transaction<'_>) -> Result<Vec<NewEvent>, PersistError> {
        let reasons = self.reasons();
        if reasons != self.stored && reasons.is_empty() {
            tx.execute(
                "UPDATE runs SET blocked_reasons_json = '[]', blocked_reason = NULL WHERE run_id = ?1 \
                 AND state <> 'BLOCKED'",
                params![self.run_id],
            )
            .map_err(sqlite_error)?;
        }
        if reasons != self.stored && !reasons.is_empty() {
            let json: Vec<&str> = reasons.iter().map(|r| r.as_str()).collect();
            tx.execute(
                "UPDATE runs SET blocked_reasons_json = ?1, blocked_reason = ?2 WHERE run_id = ?3",
                params![
                    serde_json::to_string(&json)
                        .map_err(|e| PersistError::Storage(e.to_string()))?,
                    reasons.first().map(|r| r.as_str()),
                    self.run_id
                ],
            )
            .map_err(sqlite_error)?;
        }
        Ok(self.events)
    }
}

/// Run `run_id`'s blocker set as its row records it (`blocked_reasons_json`, in its order): never empty in BLOCKED (the
/// row's CHECK), and what keeps a working move out until the blocking mechanism's own move clears it. A ResumeRun of a
/// BLOCKED run is refused while it is not empty, and one of another stop state goes to BLOCKED with it
/// (docs/adr/ADR-031.md decision 16).
pub(super) fn recorded(tx: &Transaction<'_>, run_id: &str) -> Result<Vec<String>, PersistError> {
    let reasons: String = tx
        .query_row(
            "SELECT blocked_reasons_json FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    Ok(serde_json::from_str(&reasons).unwrap_or_default())
}

/// The run's move after its claims changed (`changed`) to `union`, in the caller's transaction: a working or
/// WAITING_EXTERNAL run with claims open is BLOCKED (its decision-class dispatches withdrawn, `run.blocked` with
/// `detail`); a BLOCKED run whose claims are all released goes back to its resume state (`Change::Unblock`); a
/// BLOCKED run whose set changed has its revision moved. Other states move nothing.
#[allow(clippy::too_many_arguments)]
pub(super) fn follow(
    tx: &rusqlite::Transaction<'_>,
    project_id: &str,
    run_id: &str,
    changed: bool,
    union: &[BlockedReason],
    at: &str,
    detail: &str,
    ctx: &Ctx<'_>,
) -> Result<Commit, PersistError> {
    let mut commit = Commit::default();
    let (state, revision, resume): (String, i64, Option<String>) = tx
        .query_row(
            "SELECT state, revision, resume_state FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(sqlite_error)?;
    let state = writer::parse::<RunState>(&state)?;
    let event =
        |id: String, kind: crate::kinds::ProducedEventKind, payload: serde_json::Value| NewEvent {
            intent: Intent::Progress,
            project_id: project_id.to_owned(),
            event_id: id,
            run_id: Some(run_id.to_owned()),
            kind,
            payload,
        };
    let working = crate::lifecycle::is_working(state) || state == RunState::WaitingExternal;
    if !union.is_empty() && working {
        let (moves, withdrawn) = super::control::withdraw(
            tx,
            project_id,
            run_id,
            at,
            super::control::Withdraw::Blocked,
            ctx,
        )?;
        commit.cas.extend(moves);
        commit.events.extend(withdrawn);
        commit.cas.push(StateCas {
            id: run_id.to_owned(),
            expected_revision: revision,
            change: Change::Run(RunState::Blocked),
        });
        commit.events.push(event(
            child_id(run_id, &format!("blocked/{revision}")),
            crate::kinds::ProducedEventKind::RunBlocked,
            serde_json::json!({"reasons": union.iter().map(|r| r.as_str()).collect::<Vec<_>>(), "detail": detail}),
        ));
    } else if state == RunState::Blocked && changed {
        if union.is_empty() {
            let to = resume
                .as_deref()
                .map(writer::parse::<RunState>)
                .transpose()?
                .unwrap_or(RunState::Running);
            commit.cas.push(StateCas {
                id: run_id.to_owned(),
                expected_revision: revision,
                change: Change::Unblock(to),
            });
            commit.events.push(event(
                child_id(run_id, &format!("resumed/{revision}")),
                crate::kinds::ProducedEventKind::RunResumed,
                serde_json::json!({"from": state.as_str(), "to": to.as_str(), "due": []}),
            ));
        } else {
            commit.cas.push(StateCas {
                id: run_id.to_owned(),
                expected_revision: revision,
                change: Change::Touch(writer::Entity::Run),
            });
        }
    }
    Ok(commit)
}

#[cfg(test)]
mod tests;
