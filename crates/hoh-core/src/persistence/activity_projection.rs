//! The getRun read of CR-028 activity and usage (AC-014-04 host half).
//!
//! One call inside `run_projection`'s read transaction, after `projection.ui`. When the UI index
//! is rebuilding this reads no fact table and returns [`ActivityView::rebuilding`]. When it is
//! ready, every read is bounded whatever the Run's history (M4T06S3-105; listed in CR-046
//! `CONDITIONAL_READS`/`OUTSIDE_INVENTORY`, not in the named 20):
//!
//! - [`BINDING_WINDOW`], once per binding: the latest 256 rows of the binding's role in
//!   the serving generation at seq <= H (index `ui4_events_role_seq`), then the binding's own Run
//!   and epoch among them with their events. The UI reducer gives every event of an attempt its
//!   role and epoch (ui.rs `index_base`), so the window holds the binding's tool, message,
//!   activity and usage facts, its `attempt.moved`, `task.retry_scheduled` and
//!   `attempt.provider_reset`. A fact older than its role's latest 256 rows does not
//!   classify (ADR-041, M4-T06 S3 fix1).
//! - [`IN_FLIGHT`], once: the Run's PREPARED, STARTING and RUNNING attempts, through its LEASED and
//!   RUNNING tasks (retry.rs:432) by `tasks_run_state` and `attempts_task`.
//!
//! Classification is [`crate::verification::activity_view::project`].

use super::{PersistError, sqlite_error};
use crate::verification::activity_view::{
    ActivityView, AttemptInput, BindingInput, FactInput, project,
};
use rusqlite::{Connection, params};

/// The binding's facts among its role's latest 256 indexed rows of generation `?1` at seq <= `?3`
/// (`?2` the role, `?4` the Run, `?5` the epoch): bounded whatever the Run's history (M4T06S3-105).
const BINDING_WINDOW: &str = "SELECT w.seq, e.kind, e.payload_json, e.created_at FROM (SELECT seq, run_id, role_epoch FROM ui_event_index WHERE generation = ?1 AND role = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT 256) w JOIN events e ON e.seq = w.seq WHERE w.run_id = ?4 AND w.role_epoch = ?5 ORDER BY w.seq";

/// The Run's in-flight attempts (role, epoch, state, pid).
const IN_FLIGHT: &str = "SELECT t.role, a.role_epoch, a.state, a.pid FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE t.run_id = ?1 AND t.state IN ('LEASED', 'RUNNING') AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')";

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
    let bindings = team
        .members
        .iter()
        .filter(|member| !member.removed)
        .map(|member| BindingInput {
            role: member.role.clone(),
            role_epoch: member.role_epoch,
            agent: member.agent.clone(),
            session_id: member.session_id.clone(),
        })
        .collect::<Vec<_>>();
    let mut facts = Vec::new();
    for binding in &bindings {
        facts.extend(binding_window(
            conn,
            *generation,
            run_id,
            watermark,
            binding,
        )?);
    }
    let attempts = in_flight(conn, run_id)?;
    Ok(project(&bindings, &attempts, &facts))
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
            })
        })
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

#[cfg(test)]
mod tests;
