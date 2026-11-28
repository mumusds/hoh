//! Read model for `getRun.projection.ui.task` at snapshot H (CR-028 C3 / M4A-002 / M4A-502).

use super::pages::QueryStats;
use super::query_sql::{StmtId, stmt};
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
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

struct AttemptMeta {
    task_id: String,
    state: String,
    started_at: Option<String>,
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
    if conn.is_autocommit() {
        return Err(PersistError::BadRequest(
            "ui_task_in requires an active read transaction".to_owned(),
        ));
    }
    if watermark < 0 {
        return Err(PersistError::BadRequest(
            "watermark must be non-negative".to_owned(),
        ));
    }
    let current_max: i64 = stmt(conn, StmtId::Watermark)?
        .query_row([], |row| row.get(0))
        .map_err(sqlite_error)?;
    if watermark > current_max {
        return Err(PersistError::BadRequest(format!(
            "watermark {watermark} exceeds committed watermark {current_max}"
        )));
    }

    let mut tasks: Vec<TaskMeta> = conn
        .prepare(
            "SELECT task_id, state, role, writer, kind FROM tasks \
                 WHERE run_id = ?1 AND created_seq <= ?2 ORDER BY task_id",
        )
        .map_err(sqlite_error)?
        .query_map(params![run_id, watermark], |r| {
            Ok(TaskMeta {
                task_id: r.get(0)?,
                state: r.get(1)?,
                role: r.get(2)?,
                writer: r.get::<_, i64>(3)? == 1,
                kind: r.get(4)?,
            })
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;

    let mut attempts: HashMap<String, AttemptMeta> = conn
        .prepare(
            "SELECT a.attempt_id, a.task_id, a.state, a.started_at \
                 FROM attempts a JOIN tasks t USING(task_id) \
                 WHERE t.run_id = ?1 AND t.created_seq <= ?2",
        )
        .map_err(sqlite_error)?
        .query_map(params![run_id, watermark], |r| {
            Ok((
                r.get::<_, String>(0)?,
                AttemptMeta {
                    task_id: r.get(1)?,
                    state: r.get(2)?,
                    started_at: r.get(3)?,
                },
            ))
        })
        .map_err(sqlite_error)?
        .collect::<Result<HashMap<_, _>, _>>()
        .map_err(sqlite_error)?;

    let mut task_states: HashMap<String, String> = tasks
        .iter()
        .map(|t| (t.task_id.clone(), t.state.clone()))
        .collect();
    let mut task_left_running_after_h: HashSet<String> = HashSet::new();

    // If querying a historical H < current_max, unwind task and attempt lifecycle events in (watermark, current_max].
    if watermark < current_max {
        let mut stmt = conn
            .prepare(
                "SELECT kind, payload_json FROM events \
                     WHERE run_id = ?1 AND seq > ?2 AND seq <= ?3 \
                     AND kind IN ( \
                       'attempt.moved', 'attempt.created', 'reconcile.attempt', \
                       'task.implemented', 'task.blocked', 'task.cancelled', \
                       'task.retry_scheduled', 'task.rework', 'task.accepted', 'task.superseded' \
                     ) \
                     ORDER BY seq DESC",
            )
            .map_err(sqlite_error)?;
        let mut rows = stmt
            .query(params![run_id, watermark, current_max])
            .map_err(sqlite_error)?;
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            let kind: String = row.get(0).map_err(sqlite_error)?;
            let raw: String = row.get(1).map_err(sqlite_error)?;
            let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            match kind.as_str() {
                "reconcile.attempt" => {
                    if let Some(task_id) = payload["task_id"].as_str()
                        && !payload["task"]["to"].is_null()
                        && let Some(from) = payload["task"]["from"].as_str()
                        && let Some(st) = task_states.get_mut(task_id)
                    {
                        *st = from.to_owned();
                    }
                }
                "task.implemented" => {
                    if let Some(task_id) = payload["task_id"].as_str() {
                        task_left_running_after_h.insert(task_id.to_owned());
                        if let Some(st) = task_states.get_mut(task_id) {
                            *st = "RUNNING".to_owned();
                        }
                    }
                }
                "task.blocked"
                | "task.cancelled"
                | "task.retry_scheduled"
                | "task.rework"
                | "task.accepted"
                | "task.superseded" => {
                    if let Some(task_id) = payload["task_id"].as_str() {
                        task_left_running_after_h.insert(task_id.to_owned());
                    }
                }
                "attempt.moved" => {
                    let Some(attempt_id) = payload["attempt_id"].as_str() else {
                        continue;
                    };
                    let from = payload["from"].as_str();
                    let to = payload["to"].as_str();
                    let task_id = payload["task_id"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| attempts.get(attempt_id).map(|m| m.task_id.clone()));
                    if let (Some(from), Some(meta)) = (from, attempts.get_mut(attempt_id)) {
                        meta.state = from.to_owned();
                        if from == "PREPARED" && to == Some("STARTING") {
                            meta.started_at = None;
                        }
                    }
                    if let Some(task_id) = task_id
                        && let Some(st) = task_states.get_mut(&task_id)
                    {
                        if from == Some("STARTING") && to == Some("RUNNING") && st == "RUNNING" {
                            *st = "LEASED".to_owned();
                        } else if from == Some("RUNNING")
                            && matches!(
                                to,
                                Some("SETTLED" | "FAILED" | "CANCELLED" | "UNKNOWN_EFFECT")
                            )
                            && (matches!(st.as_str(), "LEASED" | "READY" | "IMPLEMENTED")
                                || task_left_running_after_h.contains(&task_id))
                        {
                            *st = "RUNNING".to_owned();
                        }
                    }
                }
                "attempt.created" => {
                    if let Some(attempt_id) = payload["attempt_id"].as_str() {
                        attempts.remove(attempt_id);
                    }
                }
                _ => {}
            }
        }
    }

    // Group RUNNING attempts at H by task_id.
    let mut running_attempts: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
    for meta in attempts.values() {
        if meta.state == "RUNNING" {
            running_attempts
                .entry(meta.task_id.clone())
                .or_default()
                .push(meta.started_at.clone());
        }
    }

    // Keep ONLY tasks whose state is RUNNING at H (never bypass via a stray RUNNING attempt).
    tasks.retain(|t| task_states.get(&t.task_id).map(String::as_str) == Some("RUNNING"));

    if tasks.is_empty() {
        return Ok(None);
    }

    // Compute sort key: Some(instant) descending, then None (unknown), tie-break task_id ascending.
    let mut ranked: Vec<(Option<(u64, u32)>, TaskMeta)> = tasks
        .into_iter()
        .map(|t| {
            let instant = running_attempts
                .get(&t.task_id)
                .filter(|list| list.len() == 1)
                .and_then(|list| list[0].as_deref())
                .and_then(parse_utc_instant);
            (instant, t)
        })
        .collect();

    ranked.sort_by(|(ta, a), (tb, b)| match (ta, tb) {
        (Some(ia), Some(ib)) => ib.cmp(ia).then_with(|| a.task_id.cmp(&b.task_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.task_id.cmp(&b.task_id),
    });

    let selected = &ranked[0].1;
    let phase = task_phase(conn, selected, watermark)?;
    Ok(Some(UiTask {
        task_id: selected.task_id.clone(),
        phase,
    }))
}

fn task_phase(
    conn: &Connection,
    task: &TaskMeta,
    watermark: i64,
) -> Result<Option<String>, PersistError> {
    task_phase_counted(conn, task, watermark, &mut QueryStats::default())
}

fn task_phase_counted(
    conn: &Connection,
    task: &TaskMeta,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<String>, PersistError> {
    let serving = super::ui::status_counted(conn, stats)?;
    if !serving.index_ready || serving.indexed_through < watermark {
        return Err(PersistError::Busy("index_rebuilding".to_owned()));
    }
    let work: Option<String> = stats.registered_row_optional(
        conn,
        StmtId::TaskWorkOf,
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
    let rework: Option<i64> = stats.registered_row_optional(
        conn,
        StmtId::TaskRework,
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
mod tests;
