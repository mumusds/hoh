//! Read model for `getRun.projection.ui.task` at snapshot H (CR-028 C3 / M4A-002 / M4A-502).

use super::pages::QueryStats;
use super::query_sql::read_sql::RouteSql;
use super::read_handle::RouteReads;
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::UNIX_EPOCH;

/// Selected current RUNNING task for `getRun.projection.ui.task`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTask {
    pub task_id: String,
    pub phase: Option<String>,
}

/// Exact UTC instant (seconds since UNIX epoch, nanoseconds 0..1_000_000_000) parsed from RFC 3339.
pub(super) fn parse_utc_instant(raw: &str) -> Option<(u64, u32)> {
    let whole = crate::time::parse_rfc3339(raw)?;
    let secs = whole.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let nanos = raw
        .get(19..)
        .and_then(|rest| rest.strip_prefix('.'))
        .map(|rest| {
            let digits: String = rest
                .chars()
                .take_while(char::is_ascii_digit)
                .take(9)
                .collect();
            let mut padded = digits;
            while padded.len() < 9 {
                padded.push('0');
            }
            padded.parse::<u32>().unwrap_or(0)
        })
        .unwrap_or(0);
    Some((secs, nanos))
}

struct TaskMeta {
    task_id: String,
    state: String,
    role: String,
    writer: bool,
    kind: String,
}

/// Select the primary RUNNING task for `run_id` at snapshot `watermark` inside its own read transaction
/// (M4A-002 / M4A-502). Wraps [`ui_task_in`].
pub(super) fn ui_task(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
) -> Result<Option<UiTask>, PersistError> {
    if watermark < 0 {
        return Err(PersistError::BadRequest(
            "watermark must be non-negative".to_owned(),
        ));
    }
    conn.execute_batch("BEGIN").map_err(sqlite_error)?;
    let res = ui_task_in(conn, run_id, watermark);
    let _ = conn.execute_batch("COMMIT");
    res
}

/// Transaction-free entry for [`ui_task`]: runs inside the caller's active read transaction at the
/// caller's `watermark` without issuing `BEGIN`/`COMMIT` (CR-028 C3 / M4T03S5-L1).
/// - Considers this Run's RUNNING tasks at snapshot H.
/// - Ordering timestamp is `attempts.started_at` of that Task's unique current RUNNING Attempt at H
///   (ignoring finished historical attempts, task creation time, first-ever start, or client clock).
/// - Compares parsed UTC instants descending, then `task_id` ascending.
/// - Missing/unparseable `started_at` or non-unique (0 or >=2) RUNNING Attempts yield unknown ordering time;
///   unknowns sort after known times and among themselves by `task_id` ascending.
/// - Returns `None` when there are no RUNNING tasks at H.
pub(super) fn ui_task_in(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
) -> Result<Option<UiTask>, PersistError> {
    ui_task_in_counted(conn, run_id, watermark, &mut QueryStats::default())
}

pub(super) fn ui_task_in_counted(
    db: &dyn RouteReads,
    run_id: &str,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<UiTask>, PersistError> {
    if db.is_autocommit() {
        return Err(PersistError::BadRequest(
            "ui_task_in requires an active read transaction".into(),
        ));
    }
    if watermark < 0 {
        return Err(PersistError::BadRequest(
            "watermark must be non-negative".into(),
        ));
    }
    let current_max: i64 = stats.read_row(db, RouteSql::Watermark, [], |r| r.get(0))?;
    stats.rows_read += 1;
    if watermark > current_max {
        return Err(PersistError::BadRequest(format!(
            "watermark {watermark} exceeds committed watermark {current_max}"
        )));
    }
    let serving = super::ui::status_counted(db, stats)?;
    stats.rows_read += usize::from(serving.generation != 0);
    if !serving.index_ready || serving.indexed_through < watermark {
        return Err(PersistError::Busy("index_rebuilding".into()));
    }
    let winner: Option<Option<String>> = stats.read_row_optional(
        db,
        RouteSql::TaskWinnerAtH,
        params![serving.generation, run_id, watermark],
        |r| r.get(0),
    )?;
    stats.rows_read += usize::from(winner.is_some());
    let Some(id) = winner.flatten() else {
        return Ok(None);
    };
    let state: Option<String> = stats.read_row_optional(
        db,
        RouteSql::TaskStateAtH,
        params![serving.generation, id, watermark],
        |r| r.get(1),
    )?;
    stats.rows_read += usize::from(state.is_some());
    let Some(state) = state else {
        return Err(PersistError::IntegrityViolation(format!(
            "winner {id} has no Task fact at H"
        )));
    };
    let task: Option<(String, TaskMeta)> =
        stats.read_row_optional(db, RouteSql::ImmutableTaskMeta, [&id], |r| {
            Ok((
                r.get(0)?,
                TaskMeta {
                    task_id: id.clone(),
                    state,
                    role: r.get(1)?,
                    writer: r.get(2)?,
                    kind: r.get(3)?,
                },
            ))
        })?;
    stats.rows_read += usize::from(task.is_some());
    let Some((owner, task)) = task else {
        return Err(PersistError::IntegrityViolation(format!(
            "winner {id} has no immutable Task identity"
        )));
    };
    if owner != run_id || task.state != "RUNNING" {
        return Err(PersistError::IntegrityViolation(format!(
            "winner {id} contradicts its Run/Task fact"
        )));
    }
    let phase = task_phase_counted(db, &task, watermark, stats)?;
    Ok(Some(UiTask { task_id: id, phase }))
}

fn task_phase_counted(
    db: &dyn RouteReads,
    task: &TaskMeta,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<String>, PersistError> {
    let serving = super::ui::status_counted(db, stats)?;
    if !serving.index_ready || serving.indexed_through < watermark {
        return Err(PersistError::Busy("index_rebuilding".to_owned()));
    }
    let work: Option<String> = stats.read_row_optional(
        db,
        RouteSql::TaskWorkOf,
        params![
            serving.generation,
            task.task_id,
            super::spec_review::OPENED,
            0,
            watermark
        ],
        |row| row.get(4),
    )?;
    if let Some(raw) = work {
        stats.rows_read += 1;
        stats.payloads_decoded += 1;
        let work: Value = serde_json::from_str(&raw).map_err(|error| {
            PersistError::IntegrityViolation(format!("invalid spec_review.opened: {error}"))
        })?;
        // Retain the authority helper's required fields: a damaged work record is not a
        // valid readiness phase. The snapshot bounds and identity come from the registered seek.
        if work["review_id"].as_str().is_none()
            || work["spec_revision"].as_i64().is_none()
            || work["spec_sha256"].as_str().is_none()
            || work["git_commit"].as_str().is_none()
        {
            return Err(PersistError::IntegrityViolation(
                "invalid spec_review.opened work fields".to_owned(),
            ));
        }
        return Ok(Some("readiness".to_owned()));
    }
    let rework: Option<i64> = stats.read_row_optional(
        db,
        RouteSql::TaskRework,
        params![
            serving.generation,
            task.task_id,
            "task.rework",
            0,
            watermark
        ],
        |row| row.get(0),
    )?;
    stats.rows_read += usize::from(rework.is_some());
    let supervision = task.role == super::wakes::COMMANDER;
    Ok(crate::skills::phase(
        &task.role,
        &task.kind,
        task.writer,
        supervision,
        rework.is_some(),
    )
    .map(str::to_owned))
}

#[cfg(test)]
fn task_phase(
    conn: &Connection,
    task: &TaskMeta,
    watermark: i64,
) -> Result<Option<String>, PersistError> {
    task_phase_counted(conn, task, watermark, &mut QueryStats::default())
}

#[cfg(test)]
mod tests;
