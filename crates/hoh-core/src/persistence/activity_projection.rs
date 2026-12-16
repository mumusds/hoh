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
//!   bounded by LIMIT 1 on `attempts_session`; only the matching epoch supplies an id and model.
//!   The lookup and the window share a read transaction. Only the event window is capped at
//!   H: a committed PREPARED attempt can already own the binding before its first indexed
//!   event. This can make a measurement unknown, never substitute another attempt's value.
//!   Without a session match, the window supplies the newest attempt represented for this
//!   role and epoch, by creation order rather than the order in which its facts arrived.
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
        let (latest_attempt_id, resolved_model) = latest_session_model(
            conn,
            member.session_id.as_deref().unwrap_or(""),
            member.role_epoch,
        )?;
        bindings.push(BindingInput {
            role: member.role.clone(),
            role_epoch: member.role_epoch,
            agent: member.agent.clone(),
            session_id: member.session_id.clone(),
            resolved_model: latest_attempt_id.map(|attempt_id| AttemptModel {
                attempt_id,
                model: resolved_model,
            }),
        });
    }
    let mut facts = Vec::new();
    // (role, oldest seq) of each binding whose window is full: it covers only its rows from there.
    // The oldest is the window's minimum seq, not its first row: it does not rest on the row order
    // the SQL returns (M4T06S3-403).
    let mut covered = Vec::new();
    for binding in &mut bindings {
        let (window, latest) = binding_window(conn, *generation, run_id, watermark, binding)?;
        // The session lookup wins even if its attempt has no events at H.
        if binding.resolved_model.is_none() {
            binding.resolved_model = latest;
        }
        if window.len() == WINDOW
            && let Some(oldest) = window.iter().map(|fact| fact.seq).min()
        {
            covered.push((binding.role.clone(), oldest));
        }
        facts.extend(window);
    }
    let attempts = in_flight(conn, run_id)?;
    let mut marks = latest_marks(
        conn,
        ReadSql::ActivityLatestRoundWaited,
        run_id,
        watermark,
        Wait::Queue,
    )?;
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
    Ok(project_with(&bindings, &attempts, &facts, &marks))
}

fn binding_window(
    conn: &dyn Reads,
    generation: i64,
    run_id: &str,
    watermark: i64,
    binding: &BindingInput,
) -> Result<(Vec<FactInput>, Option<AttemptModel>), PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityBindingWindow)?;
    // With no session match, use the newest attempt represented in this role/epoch
    // window. A primary-key lookup per indexed row gives creation order even when
    // the starts have fallen out of the window and an older attempt writes last.
    let mut latest = None;
    let mut newest = None;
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
                if binding.resolved_model.is_none()
                    && let Some(rowid) = row.get::<_, Option<i64>>(4)?
                    && newest.is_none_or(|previous| rowid > previous)
                {
                    newest = Some(rowid);
                    latest = Some(AttemptModel {
                        attempt_id: row.get(5)?,
                        model: row.get(6)?,
                    });
                }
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
    Ok((facts, latest))
}

fn in_flight(conn: &dyn Reads, run_id: &str) -> Result<Vec<AttemptInput>, PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityInFlight)?;
    let rows = statement
        .query_map(params![run_id], |row| {
            Ok(AttemptInput {
                role: row.get(0)?,
                role_epoch: row.get(1)?,
                state: row.get(2)?,
                pid: row.get(3)?,
                resolved_model: row.get(4)?,
            })
        })
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

// team::session_id is scoped to the run, role and epoch. Read identity alongside the
// model in the same transaction, even for a terminal attempt or a start outside the window.
fn latest_session_model(
    conn: &dyn Reads,
    session_id: &str,
    role_epoch: i64,
) -> Result<(Option<String>, Option<String>), PersistError> {
    let mut statement = conn.statement(ReadSql::ActivityLatestSessionModel)?;
    let mut rows = statement
        .query_map(params![session_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(sqlite_error)?;
    if let Some(row) = rows.next() {
        let (epoch, model, id) = row.map_err(sqlite_error)?;
        if epoch == role_epoch {
            return Ok((Some(id), model));
        }
    }
    Ok((None, None))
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
