//! Read model for `getRun.projection.ui.task` at snapshot H (CR-028 C3 / M4A-002 / M4A-502).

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
fn parse_utc_instant(raw: &str) -> Option<(u64, u32)> {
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

/// Select the primary RUNNING task for `run_id` at snapshot `watermark` (M4A-002 / M4A-502):
/// - Considers this Run's RUNNING tasks at snapshot H.
/// - Ordering timestamp is `attempts.started_at` of that Task's unique current RUNNING Attempt at H
///   (ignoring finished historical attempts, task creation time, first-ever start, or client clock).
/// - Compares parsed UTC instants descending, then `task_id` ascending.
/// - Missing/unparseable `started_at` or non-unique (0 or >=2) RUNNING Attempts yield unknown ordering time;
///   unknowns sort after known times and among themselves by `task_id` ascending.
/// - Returns `None` when there are no RUNNING tasks at H.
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
    let res = (|| {
        let current_max = super::commands::max_seq(conn)?;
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

        let mut entered_running_after_h: HashSet<String> = HashSet::new();

        // If querying a historical H < current_max, unwind attempt lifecycle events in (watermark, current_max].
        if watermark < current_max {
            let mut stmt = conn
                .prepare(
                    "SELECT kind, payload_json FROM events \
                     WHERE run_id = ?1 AND seq > ?2 AND seq <= ?3 \
                     AND kind IN ('attempt.moved', 'attempt.created') \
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
                    "attempt.moved" => {
                        let Some(attempt_id) = payload["attempt_id"].as_str() else {
                            continue;
                        };
                        let from = payload["from"].as_str();
                        let to = payload["to"].as_str();
                        if to == Some("RUNNING")
                            && from == Some("STARTING")
                            && let Some(task_id) = payload["task_id"].as_str()
                        {
                            entered_running_after_h.insert(task_id.to_owned());
                        }
                        if let (Some(from), Some(meta)) = (from, attempts.get_mut(attempt_id)) {
                            meta.state = from.to_owned();
                            if from == "PREPARED" && to == Some("STARTING") {
                                meta.started_at = None;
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

        // Keep tasks that are RUNNING at H.
        tasks.retain(|t| {
            running_attempts.contains_key(&t.task_id)
                || (t.state == "RUNNING" && !entered_running_after_h.contains(&t.task_id))
        });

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
    })();
    let _ = conn.execute_batch("COMMIT");
    res
}

fn task_phase(
    conn: &Connection,
    task: &TaskMeta,
    watermark: i64,
) -> Result<Option<String>, PersistError> {
    if super::spec_review::work_of(conn, &task.task_id)?.is_some() {
        return Ok(Some("readiness".to_owned()));
    }
    let rework: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE kind = 'task.rework' AND seq <= ?1 \
             AND json_extract(payload_json, '$.task_id') = ?2)",
            params![watermark, task.task_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let supervision = task.role == super::wakes::COMMANDER;
    Ok(
        crate::skills::phase(&task.role, &task.kind, task.writer, supervision, rework)
            .map(str::to_owned),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn db() -> R<Connection> {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        conn.execute_batch(
            "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
             INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p',printf('%064d',1),1);
             INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');",
        )?;
        Ok(conn)
    }

    fn add_task(
        conn: &Connection,
        task_id: &str,
        state: &str,
        role: &str,
        writer: i64,
        seq: i64,
    ) -> R {
        conn.execute(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES(?1,'r1','s1',?2,?3,?4,?5)",
            params![task_id, state, role, writer, seq],
        )?;
        Ok(())
    }

    fn add_attempt(
        conn: &Connection,
        attempt_id: &str,
        task_id: &str,
        state: &str,
        started_at: Option<&str>,
    ) -> R {
        conn.execute(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at) VALUES(?1,?2,?3,1,1,1,?4)",
            params![attempt_id, task_id, state, started_at],
        )?;
        Ok(())
    }

    fn add_event(conn: &Connection, kind: &str, payload: serde_json::Value) -> R<i64> {
        let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
            r.get(0)
        })?;
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1',?2,?3,'2026-11-26T00:00:00Z')",
            params![format!("ev/{seq}"), kind, payload.to_string()],
        )?;
        Ok(seq)
    }

    #[test]
    fn ui_task_returns_none_without_running_tasks() -> R {
        let conn = db()?;
        add_task(&conn, "T-ready", "READY", "developer", 1, 0)?;
        add_task(&conn, "T-done", "ACCEPTED", "developer", 1, 0)?;
        assert_eq!(ui_task(&conn, "r1", 0)?, None);
        Ok(())
    }

    #[test]
    fn ui_task_orders_by_current_running_attempt_started_at_retry_tie_and_unknowns() -> R {
        let conn = db()?;
        // T1 has an older failed attempt and a newer RUNNING retry attempt.
        add_task(&conn, "T1", "RUNNING", "developer", 1, 0)?;
        add_attempt(
            &conn,
            "A1-old",
            "T1",
            "FAILED",
            Some("2026-11-26T10:00:00Z"),
        )?;
        add_attempt(
            &conn,
            "A1-new",
            "T1",
            "RUNNING",
            Some("2026-11-26T12:00:00Z"),
        )?;

        // T2 has a FAILED attempt with a VERY recent started_at (must be ignored!) and an older RUNNING attempt.
        add_task(&conn, "T2", "RUNNING", "qa", 0, 0)?;
        add_attempt(
            &conn,
            "A2-old",
            "T2",
            "FAILED",
            Some("2026-11-26T23:00:00Z"),
        )?;
        add_attempt(
            &conn,
            "A2-run",
            "T2",
            "RUNNING",
            Some("2026-11-26T11:00:00Z"),
        )?;

        assert_eq!(
            ui_task(&conn, "r1", 0)?,
            Some(UiTask {
                task_id: "T1".to_owned(),
                phase: Some("implement".to_owned()),
            })
        );

        // Same UTC instant via different timezone offset: tie-break by task_id ascending ("T0" < "T1").
        add_task(&conn, "T0", "RUNNING", "reviewer", 0, 0)?;
        add_attempt(
            &conn,
            "A0-run",
            "T0",
            "RUNNING",
            Some("2026-11-26T07:00:00-05:00"),
        )?;
        assert_eq!(
            ui_task(&conn, "r1", 0)?,
            Some(UiTask {
                task_id: "T0".to_owned(),
                phase: Some("review".to_owned()),
            })
        );
        Ok(())
    }

    #[test]
    fn ui_task_sorts_unknown_started_at_and_non_unique_attempts_after_known() -> R {
        let conn = db()?;
        // Missing started_at
        add_task(&conn, "T-a-missing", "RUNNING", "developer", 1, 0)?;
        add_attempt(&conn, "A-miss", "T-a-missing", "RUNNING", None)?;
        // Unparseable started_at
        add_task(&conn, "T-b-bad", "RUNNING", "developer", 1, 0)?;
        add_attempt(
            &conn,
            "A-bad",
            "T-b-bad",
            "RUNNING",
            Some("not-a-timestamp"),
        )?;
        // Non-unique RUNNING attempts (2 RUNNING) -> unknown
        add_task(&conn, "T-c-dup", "RUNNING", "developer", 1, 0)?;
        add_attempt(
            &conn,
            "A-dup1",
            "T-c-dup",
            "RUNNING",
            Some("2026-11-26T20:00:00Z"),
        )?;
        add_attempt(
            &conn,
            "A-dup2",
            "T-c-dup",
            "RUNNING",
            Some("2026-11-26T21:00:00Z"),
        )?;
        // Zero RUNNING attempts -> unknown
        add_task(&conn, "T-d-none", "RUNNING", "developer", 1, 0)?;

        // All unknown: task_id ascending -> "T-a-missing"
        assert_eq!(
            ui_task(&conn, "r1", 0)?.map(|t| t.task_id),
            Some("T-a-missing".to_owned())
        );

        // Add one known started_at with lexicographically larger task_id -> beats all unknowns.
        add_task(&conn, "T-z-known", "RUNNING", "qa", 0, 0)?;
        add_attempt(
            &conn,
            "A-known",
            "T-z-known",
            "RUNNING",
            Some("2026-11-26T01:00:00Z"),
        )?;
        assert_eq!(
            ui_task(&conn, "r1", 0)?,
            Some(UiTask {
                task_id: "T-z-known".to_owned(),
                phase: Some("verify".to_owned()),
            })
        );
        Ok(())
    }

    #[test]
    fn ui_task_reconstructs_state_at_historical_watermark_h() -> R {
        let conn = db()?;
        add_task(&conn, "T1", "RUNNING", "developer", 1, 1)?;
        add_task(&conn, "T2", "RUNNING", "qa", 0, 1)?;
        add_attempt(&conn, "A1", "T1", "RUNNING", Some("2026-11-26T10:00:00Z"))?;
        let h1 = add_event(
            &conn,
            "attempt.moved",
            serde_json::json!({"attempt_id":"A1","task_id":"T1","from":"STARTING","to":"RUNNING"}),
        )?;
        add_attempt(&conn, "A2", "T2", "RUNNING", Some("2026-11-26T11:00:00Z"))?;
        add_event(
            &conn,
            "attempt.created",
            serde_json::json!({"attempt_id":"A2","task_id":"T2"}),
        )?;
        let h2 = add_event(
            &conn,
            "attempt.moved",
            serde_json::json!({"attempt_id":"A2","task_id":"T2","from":"STARTING","to":"RUNNING"}),
        )?;
        conn.execute(
            "UPDATE attempts SET state='FAILED' WHERE attempt_id='A1'",
            [],
        )?;
        add_event(
            &conn,
            "attempt.moved",
            serde_json::json!({"attempt_id":"A1","task_id":"T1","from":"RUNNING","to":"FAILED"}),
        )?;
        add_attempt(
            &conn,
            "A1-retry",
            "T1",
            "RUNNING",
            Some("2026-11-26T12:00:00Z"),
        )?;
        add_event(
            &conn,
            "attempt.created",
            serde_json::json!({"attempt_id":"A1-retry","task_id":"T1"}),
        )?;
        let h3 = add_event(
            &conn,
            "attempt.moved",
            serde_json::json!({"attempt_id":"A1-retry","task_id":"T1","from":"STARTING","to":"RUNNING"}),
        )?;

        assert_eq!(
            ui_task(&conn, "r1", h1)?.map(|t| t.task_id),
            Some("T1".to_owned())
        );
        assert_eq!(
            ui_task(&conn, "r1", h2)?.map(|t| t.task_id),
            Some("T2".to_owned())
        );
        assert_eq!(
            ui_task(&conn, "r1", h3)?.map(|t| t.task_id),
            Some("T1".to_owned())
        );
        assert!(ui_task(&conn, "r1", h3 + 1).is_err());
        Ok(())
    }
}
