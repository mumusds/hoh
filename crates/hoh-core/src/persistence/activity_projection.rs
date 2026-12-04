//! The getRun read of CR-028 activity and usage (AC-014-04 host half).
//!
//! One call inside `run_projection`'s read transaction, after `projection.ui`. When the UI index
//! is rebuilding this reads no fact table and returns [`ActivityView::rebuilding`]. When it is
//! ready, every read is bounded whatever the Run's history (M4T06S3-105; listed in CR-046
//! `CONDITIONAL_READS`/`OUTSIDE_INVENTORY`, not in the named 20):
//!
//! - [`BINDING_WINDOW`], once per binding: the binding's own latest [`WINDOW`] rows (its Run, role
//!   and epoch) in the serving generation at seq <= H, by index `ui_events_binding_seq` (CR-052,
//!   M4T06S3-200), with their events. The UI reducer gives every event of an attempt its role and
//!   epoch (ui.rs `index_base`), so the window holds the binding's tool, message, activity and
//!   usage facts, its `attempt.moved`, `task.retry_scheduled` and `attempt.provider_reset`. Other
//!   Runs and older epochs of the role are never read. A fact older than the binding's latest
//!   [`WINDOW`] rows does not classify, and a Run-level wait older than a full window's oldest
//!   row is never applied to it (ADR-041, M4-T06 S3 fix2).
//! - [`IN_FLIGHT`], once: the Run's PREPARED, STARTING and RUNNING attempts, through its LEASED and
//!   RUNNING tasks (retry.rs:432) by `tasks_run_state` and `attempts_task`.
//! - [`LATEST_ROUND_WAITED`] and [`LATEST_RUN_WAITING`], once each: the roles of the tasks the
//!   Run's latest `schedule.round` waited (rounds.rs:380-420) and its latest `run.waiting` lists
//!   (retry.rs:822-829), each the newest event of its kind by `events_run_kind`, LIMIT 1.
//!
//! Classification is [`crate::verification::activity_view::project_with`].

use super::{PersistError, sqlite_error};
use crate::verification::activity_view::{
    ActivityView, AttemptInput, BindingInput, FactInput, RoleMark, Wait, project_with,
};
use rusqlite::{Connection, params};

/// How many of a binding's latest indexed rows its window reads (the LIMIT of [`BINDING_WINDOW`]).
const WINDOW: usize = 256;

/// The binding's latest [`WINDOW`] indexed rows of generation `?1` at seq <= `?3` (`?2` the role,
/// `?4` the Run, `?5` the epoch), oldest first, by `ui_events_binding_seq` (CR-052): bounded
/// whatever the history of the Run, of other Runs and of older epochs (M4T06S3-105, -200).
const BINDING_WINDOW: &str = "SELECT w.seq, e.kind, e.payload_json, e.created_at FROM (SELECT seq FROM ui_event_index INDEXED BY ui_events_binding_seq WHERE generation = ?1 AND run_id = ?4 AND role = ?2 AND role_epoch = ?5 AND seq <= ?3 ORDER BY seq DESC LIMIT 256) w JOIN events e ON e.seq = w.seq ORDER BY w.seq";

/// The Run's in-flight attempts (role, epoch, state, pid, resolved_model).
const IN_FLIGHT: &str = "SELECT t.role, a.role_epoch, a.state, a.pid, a.resolved_model FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE t.run_id = ?1 AND t.state IN ('LEASED', 'RUNNING') AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')";

/// The newest attempt's epoch and resolved model for a binding's session, bounded by LIMIT 1 on
/// `attempts_session` (M4T06S3-105).
const LATEST_SESSION_MODEL: &str = "SELECT a.role_epoch, a.resolved_model FROM (SELECT rowid FROM attempts WHERE session_id = ?1 ORDER BY rowid DESC LIMIT 1) w JOIN attempts a ON a.rowid = w.rowid";

/// The roles of the tasks the Run's latest `schedule.round` at seq <= `?2` waited, with its seq and time.
const LATEST_ROUND_WAITED: &str = "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'schedule.round' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waited') JOIN tasks t ON t.task_id = json_each.value";

/// The roles of the tasks the Run's latest `run.waiting` at seq <= `?2` lists, with its seq and time.
const LATEST_RUN_WAITING: &str = "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'run.waiting' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waiting') JOIN tasks t ON t.task_id = json_each.value";

/// Activity projection of `run_id` at `watermark`. `index` is the status `projection.ui` just read.
pub(super) fn load(
    conn: &Connection,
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
        let resolved_model = latest_session_model(
            conn,
            member.session_id.as_deref().unwrap_or(""),
            member.role_epoch,
        )?;
        bindings.push(BindingInput {
            role: member.role.clone(),
            role_epoch: member.role_epoch,
            agent: member.agent.clone(),
            session_id: member.session_id.clone(),
            resolved_model,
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
    let attempts = in_flight(conn, run_id)?;
    let mut marks = latest_marks(conn, LATEST_ROUND_WAITED, run_id, watermark, Wait::Queue)?;
    marks.extend(latest_marks(
        conn,
        LATEST_RUN_WAITING,
        run_id,
        watermark,
        Wait::Service,
    )?);
    // M4T06S3-200: a wait older than a full window's oldest row may have been ended by a fact the
    // window no longer holds; it is never applied to that binding.
    marks.retain(|mark| {
        covered
            .iter()
            .all(|(role, oldest)| *role != mark.role || mark.seq >= *oldest)
    });
    Ok(project_with(&bindings, &attempts, &facts, &marks))
}

fn binding_window(
    conn: &Connection,
    generation: i64,
    run_id: &str,
    watermark: i64,
    binding: &BindingInput,
) -> Result<Vec<FactInput>, PersistError> {
    let mut statement = conn.prepare(BINDING_WINDOW).map_err(sqlite_error)?;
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

fn in_flight(conn: &Connection, run_id: &str) -> Result<Vec<AttemptInput>, PersistError> {
    let mut statement = conn.prepare(IN_FLIGHT).map_err(sqlite_error)?;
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

fn latest_session_model(
    conn: &Connection,
    session_id: &str,
    role_epoch: i64,
) -> Result<Option<String>, PersistError> {
    let mut statement = conn.prepare(LATEST_SESSION_MODEL).map_err(sqlite_error)?;
    let mut rows = statement
        .query_map(params![session_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(sqlite_error)?;
    if let Some(row) = rows.next() {
        let (epoch, model) = row.map_err(sqlite_error)?;
        if epoch == role_epoch {
            return Ok(model);
        }
    }
    Ok(None)
}

fn latest_marks(
    conn: &Connection,
    sql: &str,
    run_id: &str,
    watermark: i64,
    wait: Wait,
) -> Result<Vec<RoleMark>, PersistError> {
    let mut statement = conn.prepare(sql).map_err(sqlite_error)?;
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
