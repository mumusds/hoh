//! The getRun read of CR-028 activity and usage (AC-014-04 host half).
//!
//! One call inside `run_projection`'s read transaction, after `projection.ui`. When the UI index
//! is rebuilding this reads no fact table and returns [`ActivityView::rebuilding`]. When it is
//! ready, three statements run (listed in CR-046 `OUTSIDE_INVENTORY`, not in the named 20):
//!
//! - activity and usage facts of this generation at or before H, from `ui_run_last_activity_facts`;
//! - one events read, executed for `public.tool_started`, `public.tool_completed` and
//!   `public.message` (tools and messages are not in that index);
//! - attempts of the run (role, epoch, state, pid) for process-alive and commander monitoring.
//!
//! Classification is [`crate::verification::activity_view::project`]. Epoch and session identity
//! are applied there. `current = 1` is not an epoch filter: an old epoch's row stays current.

use super::{PersistError, sqlite_error};
use crate::verification::activity_view::{
    ActivityView, AttemptInput, BindingInput, FactInput, project,
};
use rusqlite::{Connection, params};

/// Activity and usage rows of generation `?1` for run `?2` at seq <= `?3`.
const ACTIVITY_FACTS: &str = "SELECT f.seq, e.kind, e.payload_json, e.created_at FROM ui_run_last_activity_facts f JOIN events e ON e.seq = f.seq WHERE f.generation = ?1 AND f.run_id = ?2 AND f.seq <= ?3 ORDER BY f.seq";

/// One statement for every public kind that is not in the activity index. `?2` is the kind.
const EVENTS_OF_KIND: &str = "SELECT seq, kind, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = ?2 AND seq <= ?3 ORDER BY seq";

/// Attempts of the run, joined to the task role. Not filtered to RUNNING: monitoring needs the absence of an in-flight row.
const ATTEMPTS: &str = "SELECT t.role, a.role_epoch, a.state, a.pid FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1";

const PUBLIC_KINDS: [&str; 3] = [
    "public.tool_started",
    "public.tool_completed",
    "public.message",
];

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
    let mut facts = activity_facts(conn, *generation, run_id, watermark)?;
    for kind in PUBLIC_KINDS {
        facts.extend(events_of_kind(conn, run_id, kind, watermark)?);
    }
    let attempts = attempts(conn, run_id)?;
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
    Ok(project(&bindings, &attempts, &facts))
}

fn activity_facts(
    conn: &Connection,
    generation: i64,
    run_id: &str,
    watermark: i64,
) -> Result<Vec<FactInput>, PersistError> {
    let mut statement = conn.prepare(ACTIVITY_FACTS).map_err(sqlite_error)?;
    let rows = statement
        .query_map(params![generation, run_id, watermark], read_fact_row)
        .map_err(sqlite_error)?;
    into_facts(run_id, rows)
}

fn events_of_kind(
    conn: &Connection,
    run_id: &str,
    kind: &str,
    watermark: i64,
) -> Result<Vec<FactInput>, PersistError> {
    let mut statement = conn.prepare(EVENTS_OF_KIND).map_err(sqlite_error)?;
    let rows = statement
        .query_map(params![run_id, kind, watermark], read_fact_row)
        .map_err(sqlite_error)?;
    into_facts(run_id, rows)
}

fn read_fact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, String, String, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn into_facts<F>(
    run_id: &str,
    rows: rusqlite::MappedRows<'_, F>,
) -> Result<Vec<FactInput>, PersistError>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<(i64, String, String, String)>,
{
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

fn attempts(conn: &Connection, run_id: &str) -> Result<Vec<AttemptInput>, PersistError> {
    let mut statement = conn.prepare(ATTEMPTS).map_err(sqlite_error)?;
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
