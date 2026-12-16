//! The getRun read of CR-028 activity and usage (AC-014-04 host half).
//!
//! One call inside `run_projection`'s read transaction, after `projection.ui`. When the UI index
//! is rebuilding this reads no fact table and returns [`ActivityView::rebuilding`]. When it is
//! ready, every read is bounded whatever the Run's history (M4T06S3-105; listed in CR-046
//! `CONDITIONAL_READS`/`OUTSIDE_INVENTORY`, not in the named 20):
//!
//! - [`ReadSql::ActivityBindingWindow`], once per binding: the binding's own latest [`WINDOW`] rows (its Run, role
//!   and epoch) in the serving generation at seq <= H, by index `ui_events_binding_seq` (CR-052,
//!   M4T06S3-200), with their events. The UI reducer gives every event of an attempt its role and
//!   epoch (ui.rs `index_base`), so the window holds the binding's tool, message, activity and
//!   usage facts, its `attempt.moved`, `task.retry_scheduled` and `attempt.provider_reset`. Other
//!   Runs and older epochs of the role are never read. A fact older than the binding's latest
//!   [`WINDOW`] rows does not classify, and a Run-level wait older than a full window's oldest
//!   row is never applied to it (ADR-041, M4-T06 S3 fix2).
//! - [`ReadSql::ActivityInFlight`], once: the Run's PREPARED, STARTING and RUNNING attempts, through its LEASED and
//!   RUNNING tasks (retry.rs:432) by `tasks_run_state` and `attempts_task`.
//! - [`ReadSql::ActivityLatestSessionModel`], once per binding: the newest attempt of its session,
//!   bounded by LIMIT 1 on `attempts_session`; only the matching Run, role and epoch supply an id and model.
//!   The lookup and the window share a read transaction. Only the event window is capped at
//!   H: a committed PREPARED attempt can already own the binding before its first indexed
//!   event. This can make a measurement unknown, never substitute another attempt's value.
//!   On a miss, the same statement takes the newest attempt of this Run, role and epoch
//!   by `attempt_bindings.seq` (CR-064). The window supplies facts only. Only the selected
//!   attempt supplies a pid, but any started attempt of this binding precludes queueing.
//! - [`ReadSql::ActivityLatestRoundWaited`] and [`ReadSql::ActivityLatestRunWaiting`], once each: the roles of the tasks the
//!   Run's latest `schedule.round` waited (rounds.rs:380-420) and its latest `run.waiting` lists
//!   (retry.rs:822-829), each the newest event of its kind by `events_run_kind`, LIMIT 1.
//!
//! Classification is [`crate::verification::activity_view::project_with`].

use super::query_sql::read_sql::ReadSql;
use super::read_handle::Reads;
use super::{PersistError, sqlite_error};
use crate::verification::activity_view::{
    ActivityView, AttemptInput, AttemptModel, BindingInput, FactInput, RoleMark, Wait, project_with,
};
use rusqlite::params;

/// How many of a binding's latest indexed rows its window reads (the LIMIT of [`ReadSql::ActivityBindingWindow`]).
/// The same value as [`crate::verification::activity_view::WINDOW`]. Classification treats a binding
/// with at least this many of its own facts as covered. This read never returns more, so
/// `window.len() == WINDOW` below is that flag.
const WINDOW: usize = crate::verification::activity_view::WINDOW;

/// Activity projection using facts through `watermark` and the transaction's current attempts.
/// `index` is the status `projection.ui` just read.
pub(super) fn load(
    conn: &dyn Reads,
    run_id: &str,
    watermark: i64,
    index: &super::ui_projection::UiServingIndexStatus,
    team: &super::team::TeamView,
) -> Result<ActivityView, PersistError> {
    let super::ui_projection::UiServingIndexStatus::Ready { generation, .. } = index else {
        return Ok(ActivityView::rebuilding());
    };
    let mut bindings = Vec::new();
    for member in team.members.iter().filter(|member| !member.removed) {
        bindings.push(BindingInput {
            role: member.role.clone(),
            role_epoch: member.role_epoch,
            agent: member.agent.clone(),
            session_id: member.session_id.clone(),
            resolved_model: latest_session_model(
                conn,
                run_id,
                &member.role,
                member.role_epoch,
                member.session_id.as_deref(),
            )?,
        });
    }
    let mut facts = Vec::new();
    // (role, oldest seq) of each binding whose window is full: it covers only its rows from there.
    // The oldest is the window's minimum seq, not its first row: it does not rest on the row order
    // the SQL returns (M4T06S3-403).
    let mut covered = Vec::new();
    for binding in &bindings {
        let window = binding_window(conn, *generation, run_id, watermark, binding)?;
        if window.len() == WINDOW
            && let Some(oldest) = window.iter().map(|fact| fact.seq).min()
        {
            covered.push((binding.role.clone(), oldest));
        }
        facts.extend(window);
    }
    let attempts = in_flight(conn, run_id, &bindings)?;
    let mut marks = latest_marks(
        conn,
        ReadSql::ActivityLatestRoundWaited,
        run_id,
        watermark,
        Wait::Queue,
    )?;
    // ADR-041:474, CTXHIST-R-300. A round blocked by a running peer alone
    // supplies neither a queue state nor a time for the owner. If the owner
    // has started, state_of already excludes queued and keeps the round's
    // time as required by M4T06S3-500.
    marks.retain(|mark| {
        !attempts.started.contains(&mark.role) || attempts.started_owners.contains(&mark.role)
    });
    marks.extend(latest_marks(
        conn,
        ReadSql::ActivityLatestRunWaiting,
        run_id,
        watermark,
        Wait::Service,
    )?);
    // M4T06S3-200: a wait older than a full window's oldest row may have been ended by a fact the
    // window no longer holds; it is never applied to that binding.
    // BR-11: `project_with` treats at least `WINDOW` of a binding's own facts as covered.
    // `facts` holds exactly each binding's window (this LIMIT), so `WINDOW` rows is full here
    // and the loader cannot pass more.
    marks.retain(|mark| {
        covered
            .iter()
            .all(|(role, oldest)| *role != mark.role || mark.seq >= *oldest)
    });
    Ok(project_with(&bindings, &attempts.owners, &facts, &marks))
}

fn binding_window(
    conn: &dyn Reads,
    generation: i64,
    run_id: &str,
    watermark: i64,
    binding: &BindingInput,
) -> Result<Vec<FactInput>, PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityBindingWindow)?;
    let rows = statement
        .query_map(
            params![
                generation,
                binding.role,
                watermark,
                run_id,
                binding.role_epoch
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(sqlite_error)?;
    let mut facts = Vec::new();
    for row in rows {
        let (seq, kind, raw, created_at) = row.map_err(sqlite_error)?;
        let payload = serde_json::from_str(&raw).map_err(|error| {
            PersistError::IntegrityViolation(format!("run {run_id} {kind} at seq {seq}: {error}"))
        })?;
        facts.push(FactInput {
            seq,
            kind,
            payload,
            created_at,
            role: binding.role.clone(),
            role_epoch: binding.role_epoch,
        });
    }
    Ok(facts)
}

#[derive(Default)]
struct InFlight {
    owners: Vec<AttemptInput>,
    started: std::collections::HashSet<String>,
    started_owners: std::collections::HashSet<String>,
}

fn in_flight(
    conn: &dyn Reads,
    run_id: &str,
    bindings: &[BindingInput],
) -> Result<InFlight, PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityInFlight)?;
    let rows = statement
        .query_map(params![run_id], |row| {
            let id: String = row.get(5)?;
            Ok((
                id,
                AttemptInput {
                    role: row.get(0)?,
                    role_epoch: row.get(1)?,
                    state: row.get(2)?,
                    pid: row.get(3)?,
                    resolved_model: row.get(4)?,
                },
            ))
        })
        .map_err(sqlite_error)?;
    let mut flights = InFlight::default();
    for row in rows {
        let (id, attempt) = row.map_err(sqlite_error)?;
        let Some(binding) = bindings.iter().find(|binding| {
            binding.role == attempt.role && binding.role_epoch == attempt.role_epoch
        }) else {
            continue;
        };
        let started = matches!(attempt.state.as_str(), "STARTING" | "RUNNING");
        if started {
            flights.started.insert(attempt.role.clone());
        }
        if binding
            .resolved_model
            .as_ref()
            .is_some_and(|owner| owner.attempt_id == id)
        {
            if started {
                flights.started_owners.insert(attempt.role.clone());
            }
            flights.owners.push(attempt);
        }
    }
    Ok(flights)
}

// Check the newest session row's Run, role and epoch before falling back.
// A match with a NULL model still owns the binding.
fn latest_session_model(
    conn: &dyn Reads,
    run_id: &str,
    role: &str,
    role_epoch: i64,
    session_id: Option<&str>,
) -> Result<Option<AttemptModel>, PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityLatestSessionModel)?;
    let mut rows = statement
        .query_map(params![run_id, role, role_epoch, session_id], |row| {
            Ok(AttemptModel {
                attempt_id: row.get(2)?,
                model: row.get(1)?,
            })
        })
        .map_err(sqlite_error)?;
    rows.next().transpose().map_err(sqlite_error)
}

fn latest_marks(
    conn: &dyn Reads,
    sql: ReadSql,
    run_id: &str,
    watermark: i64,
    wait: Wait,
) -> Result<Vec<RoleMark>, PersistError> {
    let mut statement = conn.statement(sql)?;
    let rows = statement
        .query_map(params![run_id, watermark], |row| {
            Ok(RoleMark {
                seq: row.get(0)?,
                at: row.get(1)?,
                role: row.get(2)?,
                wait,
            })
        })
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod history;
