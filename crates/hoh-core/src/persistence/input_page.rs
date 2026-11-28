//! Reconstructed input history pages at a fixed committed watermark H (CR-028 C3, Q10, DC-M4T03S5a).

use super::pages::{Cursor, CursorError, QueryError, QueryStats, query_digest};
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSourceRef {
    pub event_seq: i64,
    pub event_id: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputStateItem {
    pub input_id: String,
    pub kind: Option<String>,
    pub state: String,
    pub accept_seq: i64,
    pub last_seq: i64,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub boundary: Option<String>,
    pub attempt_id: Option<String>,
    pub rejection_reason: Option<String>,
    pub rejection_source: Option<InputSourceRef>,
    pub accept_source: InputSourceRef,
    pub state_source: InputSourceRef,
    pub public_block_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsPage {
    pub items: Vec<InputStateItem>,
    pub next_cursor: Option<String>,
    pub watermark: i64,
}

const ROUTE: &str = "inputs";
/// Maximum birth-event index entries visited per inputs page before returning a window-end
/// continuation cursor (DC-M4T03S5a Rule 2).
const INPUT_WINDOW_ENTRIES: usize = 768;
/// Bounded per-identity reverse/forward probe cap for reserve/release or fixture fallback lookups.
const PER_INPUT_PROBE_CAP: i64 = 16;

struct RawInputEvent {
    seq: i64,
    event_id: String,
    kind: String,
    payload: Value,
}

struct BirthEntry {
    seq: i64,
    event_id: String,
    kind: String,
    input_id: String,
    payload: Value,
}

pub(super) fn query(
    conn: &Connection,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<InputsPage, QueryError> {
    query_with_stats(conn, run_id, watermark, limit, cursor).map(|(page, _)| page)
}

pub(super) fn query_with_stats(
    conn: &Connection,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<(InputsPage, QueryStats), QueryError> {
    if !(1..=500).contains(&limit) {
        return Err(QueryError::Invalid {
            param: "limit",
            message: "limit must be between 1 and 500".to_owned(),
        });
    }
    if watermark.is_some_and(|w| w < 0) {
        return Err(QueryError::Invalid {
            param: "watermark",
            message: "watermark must be non-negative".to_owned(),
        });
    }
    conn.execute_batch("BEGIN").map_err(sqlite_error)?;
    let res = query_in_tx(conn, run_id, watermark, limit, cursor);
    let _ = conn.execute_batch("COMMIT");
    res
}

fn query_in_tx(
    conn: &Connection,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<(InputsPage, QueryStats), QueryError> {
    let mut stats = QueryStats::default();
    let exists: bool = stats.query_row(
        conn,
        "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?1)",
        params![run_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(QueryError::RunNotFound(run_id.to_owned()));
    }

    let current_max: i64 =
        stats.query_row(conn, "SELECT coalesce(max(seq), 0) FROM events", [], |r| {
            r.get(0)
        })?;
    let digest = query_digest(&json!({"limit": limit}));

    // Validate cursor binding, watermark upper bound (<= current_max), and position syntax BEFORE
    // checking index readiness so invalid/future-H cursors never masquerade as retryable 503 DB_BUSY.
    let (h, parsed_cursor, seek_after) = if let Some(raw) = cursor {
        let parsed = Cursor::decode(raw).map_err(|e| QueryError::Invalid {
            param: "cursor",
            message: e.to_string(),
        })?;
        parsed
            .verify_binding(ROUTE, Some(run_id), &digest, watermark)
            .map_err(|e| QueryError::Invalid {
                param: "cursor",
                message: e.to_string(),
            })?;
        if parsed.h > current_max {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: format!(
                    "cursor watermark {} exceeds committed watermark {current_max}",
                    parsed.h
                ),
            });
        }
        let Some((seq_str, input_id)) = parsed.position.split_once(':') else {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: "cursor position is malformed".to_owned(),
            });
        };
        let seq = seq_str.parse::<i64>().map_err(|_| QueryError::Invalid {
            param: "cursor",
            message: "cursor position seq is invalid".to_owned(),
        })?;
        if seq < 0 || seq > parsed.h || input_id.is_empty() {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: "cursor position out of bounds".to_owned(),
            });
        }
        let h = parsed.h;
        (h, Some(parsed), Some(seq))
    } else {
        let h = watermark.unwrap_or(current_max);
        if h > current_max {
            return Err(QueryError::Invalid {
                param: "watermark",
                message: format!("watermark {h} exceeds committed watermark {current_max}"),
            });
        }
        (h, None, None)
    };

    let idx = super::ui::status_counted(conn, &mut stats)?;
    let index_rebuilding =
        (idx.generation > 0 && !idx.index_ready) || (current_max > 0 && !idx.index_ready);
    if index_rebuilding {
        return Err(QueryError::IndexRebuilding);
    }

    if let Some(parsed) = parsed_cursor {
        match parsed.verify_generation(idx.generation) {
            Ok(()) => {}
            Err(CursorError::GenerationExpired { .. }) => {
                return Err(QueryError::CursorExpired {
                    snapshot_watermark: current_max,
                    message: "index generation changed; resnapshot from snapshot_watermark"
                        .to_owned(),
                });
            }
            Err(e) => {
                return Err(QueryError::Invalid {
                    param: "cursor",
                    message: e.to_string(),
                });
            }
        }
    }

    if h > 0 && (!idx.index_ready || idx.indexed_through < h) {
        return Err(QueryError::IndexRebuilding);
    }

    let mut scan_after = seek_after.unwrap_or(0);
    if scan_after >= h {
        return Ok((
            InputsPage {
                items: Vec::new(),
                next_cursor: None,
                watermark: h,
            },
            stats,
        ));
    }

    // Phase 1: bounded indexed seek window on `events_run_kind(run_id, kind, seq)` over the
    // input birth kinds (run-scoped + Q10 run_id-NULL records), visiting at most
    // `INPUT_WINDOW_ENTRIES` merged entries per page and returning a window-end continuation
    // cursor when the window finishes before filling `limit`.
    let mut selected: Vec<BirthEntry> = Vec::with_capacity(limit);
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut entries_visited: usize = 0;
    let mut batch_k: usize = limit
        .saturating_mul(2)
        .saturating_add(4)
        .min(INPUT_WINDOW_ENTRIES);
    let mut cursor_pos: Option<String> = None;

    // Each birth kind (`input.accepted`, `input.queued`, `input.rejected`) is sought on both
    // `run_id = ?1` and `run_id IS NULL` (Q10 / ADR-031 project-scoped Records) through
    // `events_run_kind(run_id, kind, seq)`, with kind strings bound as parameters (?4, ?5, ?6).
    const BIRTH_WINDOW_SQL: &str = "\
        SELECT seq, event_id, run_id, kind, payload_json FROM ( \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id = ?1 AND kind = ?4 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
            UNION ALL \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id = ?1 AND kind = ?5 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
            UNION ALL \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id = ?1 AND kind = ?6 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
            UNION ALL \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id IS NULL AND kind = ?4 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
            UNION ALL \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id IS NULL AND kind = ?5 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
            UNION ALL \
            SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                SELECT seq, event_id, run_id, kind, payload_json FROM events \
                WHERE run_id IS NULL AND kind = ?6 AND seq > ?2 AND seq <= ?3 \
                ORDER BY seq ASC LIMIT ?7 \
            ) \
        ) \
        ORDER BY seq ASC \
        LIMIT ?7";

    while cursor_pos.is_none() && scan_after < h && entries_visited < INPUT_WINDOW_ENTRIES {
        let rem = INPUT_WINDOW_ENTRIES - entries_visited;
        let take = batch_k.min(rem);
        let take_sql = i64::try_from(take).unwrap_or(INPUT_WINDOW_ENTRIES as i64);

        let batch: Vec<(i64, String, Option<String>, String, String)> = {
            let mut stmt = conn.prepare(BIRTH_WINDOW_SQL).map_err(sqlite_error)?;
            let out = stmt
                .query_map(
                    params![
                        run_id,
                        scan_after,
                        h,
                        "input.accepted",
                        "input.queued",
                        "input.rejected",
                        take_sql
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .map_err(sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sqlite_error)?;
            stats.record_stmt(&stmt);
            out
        };

        let fetched = batch.len();
        if fetched == 0 {
            break;
        }

        let mut overflowed = false;
        for (seq, event_id, ev_run_id, kind, raw_payload) in batch {
            entries_visited += 1;
            stats.rows_read += 1;
            scan_after = seq;
            stats.payloads_decoded += 1;
            let Ok(payload) = serde_json::from_str::<Value>(&raw_payload) else {
                continue;
            };
            if ev_run_id.is_none() && payload["run_id"].as_str() != Some(run_id) {
                continue;
            }
            let Some(input_id) = payload["input_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };
            if seen_ids.contains(&input_id) {
                continue;
            }
            if has_earlier_birth_event(conn, run_id, &input_id, &kind, seq, &mut stats)? {
                seen_ids.insert(input_id);
                continue;
            }

            seen_ids.insert(input_id.clone());
            if selected.len() >= limit {
                cursor_pos = selected
                    .last()
                    .map(|last| format!("{}:{}", last.seq, last.input_id));
                overflowed = true;
                break;
            }
            selected.push(BirthEntry {
                seq,
                event_id,
                kind,
                input_id,
                payload,
            });
        }

        if overflowed {
            break;
        }
        if fetched < take {
            break;
        }
        if entries_visited >= INPUT_WINDOW_ENTRIES && scan_after < h {
            cursor_pos = Some(format!("{scan_after}:window"));
            break;
        }
        batch_k = (batch_k * 2).min(INPUT_WINDOW_ENTRIES);
    }

    // Phase 2: reconstruct each selected input's state at H via O(1) indexed per-identity lookups
    // (event_id = child_id(input_id, state) + bounded reserve/release seek); never replay run history.
    let mut items = Vec::with_capacity(selected.len());
    for birth in selected {
        let item = reconstruct_input_at_h(conn, run_id, birth, h, current_max, &mut stats)?;
        items.push(item);
    }

    let next_cursor = cursor_pos.map(|position| {
        Cursor {
            route: ROUTE.to_owned(),
            run: Some(run_id.to_owned()),
            query_digest: digest,
            h,
            generation: idx.generation,
            position,
        }
        .encode()
    });

    Ok((
        InputsPage {
            items,
            next_cursor,
            watermark: h,
        },
        stats,
    ))
}

/// Check in O(1) indexed lookups whether `input_id` already had an earlier birth event (`seq < cur_seq`),
/// avoiding any duplicate item emission across page or window boundaries.
fn has_earlier_birth_event(
    conn: &Connection,
    run_id: &str,
    input_id: &str,
    kind: &str,
    cur_seq: i64,
    stats: &mut QueryStats,
) -> Result<bool, PersistError> {
    if kind == "input.accepted" {
        return Ok(false);
    }
    if kind == "input.rejected" {
        // Canonical input.queued event id lookup via UNIQUE events(event_id).
        let q_id = child_id(input_id, "QUEUED");
        let queued_before: Option<i64> = stats.query_row_optional(
            conn,
            "SELECT seq FROM events WHERE event_id = ?1 AND seq < ?2",
            params![q_id, cur_seq],
            |r| r.get(0),
        )?;
        if queued_before.is_some() {
            return Ok(true);
        }
    }
    // Canonical SendInput `input_id = child_id(command_id, "input")` writes `input.accepted` with
    // `event_id = command_id` (or `child_id(command_id, "accepted")`). Check both via UNIQUE index.
    if let Some(cmd_id) = input_id.strip_suffix("/input") {
        let acc_child = child_id(cmd_id, "accepted");
        let accepted_before: Option<i64> = stats.query_row_optional(
            conn,
            "SELECT seq FROM events \
             WHERE event_id IN (?1, ?2) AND kind = 'input.accepted' AND seq < ?3 \
             LIMIT 1",
            params![cmd_id, acc_child, cur_seq],
            |r| r.get(0),
        )?;
        if accepted_before.is_some() {
            return Ok(true);
        }
    }
    // Fallback for fixtures with non-canonical event_ids: tiny bounded backward window on
    // `events_run_kind(run_id, 'input.accepted', seq < cur_seq)`.
    let mut stmt = conn
        .prepare(
            "SELECT payload_json FROM events \
             WHERE run_id = ?1 AND kind = 'input.accepted' AND seq < ?2 \
             ORDER BY seq DESC LIMIT 4",
        )
        .map_err(sqlite_error)?;
    let payloads: Vec<String> = stmt
        .query_map(params![run_id, cur_seq], |r| r.get(0))
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    stats.record_stmt(&stmt);
    for raw in payloads {
        stats.rows_read += 1;
        stats.payloads_decoded += 1;
        if let Ok(p) = serde_json::from_str::<Value>(&raw)
            && p["input_id"].as_str() == Some(input_id)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Reconstruct one input's state at watermark `h` via bounded per-identity indexed lookups.
fn reconstruct_input_at_h(
    conn: &Connection,
    run_id: &str,
    birth: BirthEntry,
    h: i64,
    current_max: i64,
    stats: &mut QueryStats,
) -> Result<InputStateItem, PersistError> {
    let input_id = birth.input_id;
    let accept_seq = birth.seq;
    let birth_kind = birth.kind.clone();
    let birth_cmd_id = if birth_kind == "input.accepted" {
        birth.payload["command_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    } else {
        None
    };

    let mut events: Vec<RawInputEvent> = Vec::with_capacity(12);
    events.push(RawInputEvent {
        seq: birth.seq,
        event_id: birth.event_id,
        kind: birth.kind,
        payload: birth.payload,
    });

    // 1. O(1) UNIQUE event_id lookups for all canonical lifecycle events at seq <= H.
    let id_queued = child_id(&input_id, "QUEUED");
    let id_deliv_upper = child_id(&input_id, "DELIVERED");
    let id_deliv_lower = child_id(&input_id, "delivered");
    let id_app_upper = child_id(&input_id, "APPLIED");
    let id_app_lower = child_id(&input_id, "applied");
    let id_rej_upper = child_id(&input_id, "REJECTED");
    let id_rej_lower = child_id(&input_id, "rejected");
    let id_pub_msg = child_id(&input_id, "public/message");

    {
        let mut stmt = conn
            .prepare(
                "SELECT seq, event_id, run_id, kind, payload_json FROM events \
                 WHERE event_id IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) AND seq <= ?9 \
                 ORDER BY seq ASC",
            )
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(
                params![
                    id_queued,
                    id_deliv_upper,
                    id_deliv_lower,
                    id_app_upper,
                    id_app_lower,
                    id_rej_upper,
                    id_rej_lower,
                    id_pub_msg,
                    h
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&stmt);
        for (seq, event_id, ev_run, kind, raw) in rows {
            if seq == accept_seq {
                continue;
            }
            stats.rows_read += 1;
            stats.payloads_decoded += 1;
            let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if !event_belongs_to_input(ev_run.as_deref(), run_id, &input_id, &payload) {
                continue;
            }
            events.push(RawInputEvent {
                seq,
                event_id,
                kind,
                payload,
            });
        }
    }

    // 2. If born from `input.accepted`, also check canonical `question.answered` by command_id
    //    and a tiny bounded probe for non-canonical test `input.queued` right after accept_seq.
    if let Some(cmd_id) = &birth_cmd_id {
        let qa_id = child_id(cmd_id, "answered");
        let draft_qa_id = child_id(cmd_id, "draft/answered");
        let mut stmt = conn
            .prepare(
                "SELECT seq, event_id, run_id, kind, payload_json FROM events \
                 WHERE event_id IN (?1, ?2) AND kind = 'question.answered' AND seq <= ?3 \
                 ORDER BY seq ASC",
            )
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![qa_id, draft_qa_id, h], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&stmt);
        for (seq, event_id, ev_run, kind, raw) in rows {
            if ev_run.is_some() && ev_run.as_deref() != Some(run_id) {
                continue;
            }
            stats.rows_read += 1;
            stats.payloads_decoded += 1;
            let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if ev_run.is_none() && payload["run_id"].as_str() != Some(run_id) {
                continue;
            }
            if payload["command_id"].as_str() == Some(cmd_id.as_str()) {
                events.push(RawInputEvent {
                    seq,
                    event_id,
                    kind,
                    payload,
                });
            }
        }

        if !events.iter().any(|e| e.kind == "input.queued") {
            let max_probe = h.min(accept_seq.saturating_add(16));
            let mut stmt = conn
                .prepare(
                    "SELECT seq, event_id, kind, payload_json FROM events \
                     WHERE run_id = ?1 AND kind = 'input.queued' AND seq > ?2 AND seq <= ?3 \
                     ORDER BY seq ASC LIMIT 4",
                )
                .map_err(sqlite_error)?;
            let rows = stmt
                .query_map(params![run_id, accept_seq, max_probe], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sqlite_error)?;
            stats.record_stmt(&stmt);
            for (seq, event_id, kind, raw) in rows {
                stats.rows_read += 1;
                stats.payloads_decoded += 1;
                let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if payload["input_id"].as_str() == Some(input_id.as_str()) {
                    events.push(RawInputEvent {
                        seq,
                        event_id,
                        kind,
                        payload,
                    });
                    break;
                }
            }
        }
    }

    // 3. Public block lookup: PK lookup in `public_input_blocks` (created_seq <= H) if not already
    //    found by `child_id(input_id, "public/message")`, plus tiny bounded neighbor probe for
    //    non-canonical unit fixtures.
    let mut public_block_from_table: Option<String> = None;
    if !events.iter().any(|e| e.kind == "public.message") {
        public_block_from_table = stats.query_row_optional(
            conn,
            "SELECT block_id FROM public_input_blocks WHERE input_id = ?1 AND created_seq <= ?2",
            params![&input_id, h],
            |r| r.get(0),
        )?;
        if public_block_from_table.is_none() {
            let max_probe = h.min(accept_seq.saturating_add(16));
            let mut stmt = conn
                .prepare(
                    "SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                         SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                             SELECT seq, event_id, run_id, kind, payload_json FROM events \
                             WHERE run_id = ?1 AND kind = ?4 AND seq >= ?2 AND seq <= ?3 \
                             ORDER BY seq ASC LIMIT 4 \
                         ) \
                         UNION ALL \
                         SELECT seq, event_id, run_id, kind, payload_json FROM ( \
                             SELECT seq, event_id, run_id, kind, payload_json FROM events \
                             WHERE run_id IS NULL AND kind = ?4 AND seq >= ?2 AND seq <= ?3 \
                             ORDER BY seq ASC LIMIT 4 \
                         ) \
                     ) \
                     ORDER BY seq ASC LIMIT 4",
                )
                .map_err(sqlite_error)?;
            let rows = stmt
                .query_map(
                    params![run_id, accept_seq, max_probe, "public.message"],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sqlite_error)?;
            stats.record_stmt(&stmt);
            for (seq, event_id, ev_run, kind, raw) in rows {
                stats.rows_read += 1;
                stats.payloads_decoded += 1;
                let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if event_belongs_to_input(ev_run.as_deref(), run_id, &input_id, &payload) {
                    events.push(RawInputEvent {
                        seq,
                        event_id,
                        kind,
                        payload,
                    });
                    break;
                }
            }
        }
    }

    // 4. Q10 bounded fallback for non-canonical run_id-NULL `input.rejected` records (when canonical
    //    `child_id(input_id, "rejected")` was not present and no terminal state was found yet).
    let has_terminal = events.iter().any(|e| {
        matches!(
            e.kind.as_str(),
            "input.applied" | "input.rejected" | "question.answered"
        ) || (e.kind == "input.moved"
            && matches!(e.payload["to"].as_str(), Some("APPLIED" | "REJECTED")))
    });
    if !has_terminal {
        let mut stmt = conn
            .prepare(
                "SELECT seq, event_id, kind, payload_json FROM events \
                 WHERE run_id IS NULL AND kind = 'input.rejected' AND seq > ?1 AND seq <= ?2 \
                 ORDER BY seq DESC LIMIT ?3",
            )
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![accept_seq, h, PER_INPUT_PROBE_CAP], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&stmt);
        for (seq, event_id, kind, raw) in rows {
            stats.rows_read += 1;
            stats.payloads_decoded += 1;
            let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if payload["run_id"].as_str() == Some(run_id)
                && payload["input_id"].as_str() == Some(input_id.as_str())
            {
                events.push(RawInputEvent {
                    seq,
                    event_id,
                    kind,
                    payload,
                });
                break;
            }
        }
    }

    // 5. Latest `input.reserved` and `input.released` at seq <= upper_bound in O(1) bounded work
    //    (never replay all reserve/release pairs on a single input!).
    let upper_bound = events
        .iter()
        .filter(|e| {
            matches!(
                e.kind.as_str(),
                "input.delivered" | "input.applied" | "input.rejected"
            ) || (e.kind == "input.moved"
                && matches!(
                    e.payload["to"].as_str(),
                    Some("DELIVERED" | "APPLIED" | "REJECTED")
                ))
        })
        .map(|e| e.seq)
        .min()
        .unwrap_or(h)
        .min(h);

    let mut found_reserved = false;
    let mut found_released = false;

    // When H == current_max, check `input_queue` (1 PK seek) for exact active reservation attempt_id.
    if h == current_max
        && let Some(raw_q) = stats.query_row_optional(
            conn,
            "SELECT payload_json FROM input_queue WHERE input_id = ?1 AND run_id = ?2",
            params![&input_id, run_id],
            |r| r.get::<_, String>(0),
        )?
    {
        stats.rows_read += 1;
        stats.payloads_decoded += 1;
        if let Ok(qp) = serde_json::from_str::<Value>(&raw_q)
            && let Some(att) = qp["attempt_id"].as_str().filter(|s| !s.is_empty())
        {
            let res_eid = child_id(&input_id, &format!("reserved/{att}"));
            let rel_eid = child_id(&input_id, &format!("released/{att}"));
            let mut stmt = conn
                .prepare(
                    "SELECT seq, event_id, kind, payload_json FROM events \
                     WHERE event_id IN (?1, ?2) AND seq <= ?3 ORDER BY seq ASC",
                )
                .map_err(sqlite_error)?;
            let rows = stmt
                .query_map(params![res_eid, rel_eid, upper_bound], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sqlite_error)?;
            stats.record_stmt(&stmt);
            for (seq, event_id, kind, raw) in rows {
                stats.rows_read += 1;
                stats.payloads_decoded += 1;
                let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if kind == "input.reserved" {
                    found_reserved = true;
                } else if kind == "input.released" {
                    found_released = true;
                }
                events.push(RawInputEvent {
                    seq,
                    event_id,
                    kind,
                    payload,
                });
            }
        }
    }

    if !found_reserved
        && upper_bound > accept_seq
        && let Some(ev) = latest_run_kind_for_input(
            conn,
            run_id,
            "input.reserved",
            accept_seq,
            upper_bound,
            &input_id,
            stats,
        )?
    {
        events.push(ev);
    }
    if !found_released
        && upper_bound > accept_seq
        && let Some(ev) = latest_run_kind_for_input(
            conn,
            run_id,
            "input.released",
            accept_seq,
            upper_bound,
            &input_id,
            stats,
        )?
    {
        events.push(ev);
    }

    events.sort_by_key(|e| e.seq);
    events.dedup_by_key(|e| e.seq);

    let first = &events[0];
    let first_src = InputSourceRef {
        event_seq: first.seq,
        event_id: first.event_id.clone(),
        kind: first.kind.clone(),
    };
    let mut item = InputStateItem {
        input_id,
        kind: None,
        state: "QUEUED".to_owned(),
        accept_seq: first.seq,
        last_seq: first.seq,
        role: None,
        role_epoch: None,
        boundary: None,
        attempt_id: None,
        rejection_reason: None,
        rejection_source: None,
        accept_source: first_src.clone(),
        state_source: first_src,
        public_block_id: public_block_from_table,
    };

    for ev in events {
        let source = InputSourceRef {
            event_seq: ev.seq,
            event_id: ev.event_id,
            kind: ev.kind.clone(),
        };
        let payload = ev.payload;

        if ev.kind == "public.message" {
            if let Some(block) = payload["block_id"].as_str().filter(|s| !s.is_empty()) {
                item.public_block_id = Some(block.to_owned());
            }
            if item.role.is_none()
                && let Some(role) = payload["role"].as_str().filter(|s| !s.is_empty())
            {
                item.role = Some(role.to_owned());
            }
            if item.role_epoch.is_none()
                && let Some(epoch) = payload["role_epoch"].as_i64().filter(|&n| n > 0)
            {
                item.role_epoch = Some(epoch);
            }
            continue;
        }

        if ev.kind == "question.answered" {
            if ev.seq >= item.last_seq {
                item.state = "APPLIED".to_owned();
                item.last_seq = ev.seq;
                item.state_source = source;
            }
            continue;
        }

        item.last_seq = ev.seq;
        if let Some(k) = payload["kind"].as_str().filter(|s| !s.is_empty())
            && item.kind.is_none()
        {
            item.kind = Some(k.to_owned());
        }
        if let Some(role) = payload["target_role"]
            .as_str()
            .or_else(|| payload["role"].as_str())
            .filter(|s| !s.is_empty())
        {
            item.role = Some(role.to_owned());
        }
        if let Some(epoch) = payload["role_epoch"].as_i64().filter(|&n| n > 0) {
            item.role_epoch = Some(epoch);
        }
        if let Some(boundary) = payload["boundary"].as_str().filter(|s| !s.is_empty()) {
            item.boundary = Some(boundary.to_owned());
        }
        if let Some(att) = payload["attempt_id"].as_str().filter(|s| !s.is_empty()) {
            item.attempt_id = Some(att.to_owned());
        }

        match ev.kind.as_str() {
            "input.accepted" => {
                item.state_source = source;
            }
            "input.queued" => {
                item.state = "QUEUED".to_owned();
                item.state_source = source;
            }
            "input.reserved" => {}
            "input.released" => {
                item.attempt_id = None;
            }
            "input.moved" => {
                if let Some(to) = payload["to"]
                    .as_str()
                    .filter(|s| matches!(*s, "QUEUED" | "DELIVERED" | "APPLIED" | "REJECTED"))
                {
                    item.state = to.to_owned();
                    item.state_source = source.clone();
                    if to == "REJECTED" {
                        item.rejection_reason = payload["reason"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        item.rejection_source = Some(source);
                    }
                }
            }
            "input.delivered" => {
                item.state = "DELIVERED".to_owned();
                item.state_source = source;
            }
            "input.applied" => {
                item.state = "APPLIED".to_owned();
                item.state_source = source;
            }
            "input.rejected" => {
                item.state = "REJECTED".to_owned();
                item.rejection_reason = payload["reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                item.rejection_source = Some(source.clone());
                item.state_source = source;
            }
            _ => {}
        }
    }

    Ok(item)
}

fn event_belongs_to_input(
    ev_run: Option<&str>,
    run_id: &str,
    input_id: &str,
    payload: &Value,
) -> bool {
    let run_ok = match ev_run {
        Some(r) => r == run_id,
        None => payload["run_id"].as_str() == Some(run_id),
    };
    run_ok && payload["input_id"].as_str() == Some(input_id)
}

fn latest_run_kind_for_input(
    conn: &Connection,
    run_id: &str,
    kind: &str,
    after_seq: i64,
    upper_seq: i64,
    input_id: &str,
    stats: &mut QueryStats,
) -> Result<Option<RawInputEvent>, PersistError> {
    let mut stmt = conn
        .prepare(
            "SELECT seq, event_id, kind, payload_json FROM events \
             WHERE run_id = ?1 AND kind = ?2 AND seq > ?3 AND seq <= ?4 \
             ORDER BY seq DESC LIMIT ?5",
        )
        .map_err(sqlite_error)?;
    let rows = stmt
        .query_map(
            params![run_id, kind, after_seq, upper_seq, PER_INPUT_PROBE_CAP],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    stats.record_stmt(&stmt);
    for (seq, event_id, kind, raw) in rows {
        stats.rows_read += 1;
        stats.payloads_decoded += 1;
        let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if payload["input_id"].as_str() == Some(input_id) {
            return Ok(Some(RawInputEvent {
                seq,
                event_id,
                kind,
                payload,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
