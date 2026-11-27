//! Reconstructed input history pages at a fixed committed watermark H (CR-028 C3, Q10).

use super::pages::{Cursor, CursorError, QueryError, query_digest};
use super::sqlite_error;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct QueryStats {
    pub(super) rows_read: usize,
    pub(super) payloads_decoded: usize,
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
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?1)",
            params![run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if !exists {
        return Err(QueryError::RunNotFound(run_id.to_owned()));
    }

    let current_max = super::commands::max_seq(conn)?;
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
        let input_id = input_id.to_owned();
        let h = parsed.h;
        (h, Some(parsed), Some((seq, input_id)))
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

    let idx = super::ui::status(conn)?;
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

    let mut stats = QueryStats::default();
    let (after_seq, after_id) = match &seek_after {
        Some((s, id)) => (*s, id.as_str()),
        None => (0, ""),
    };
    let fetch_limit = i64::try_from(limit).unwrap_or(500).saturating_add(1);

    // Phase 1: determine the bounded page of (accept_seq, input_id) identities after the cursor,
    // preserving Q10 run_id-NULL attribution via hold::of_run.
    let phase1_sql = format!(
        "SELECT e.seq, json_extract(e.payload_json, '$.input_id') AS input_id \
         FROM events e \
         WHERE {} \
           AND e.kind IN ( \
             'input.accepted', 'input.queued', 'input.reserved', 'input.released', \
             'input.moved', 'input.delivered', 'input.applied', 'input.rejected' \
           ) \
           AND e.seq <= ?2 \
           AND json_valid(e.payload_json) \
           AND json_extract(e.payload_json, '$.input_id') IS NOT NULL \
           AND json_extract(e.payload_json, '$.input_id') != '' \
           AND (e.seq > ?3 OR (e.seq = ?3 AND json_extract(e.payload_json, '$.input_id') > ?4)) \
           AND NOT EXISTS ( \
             SELECT 1 FROM events prev \
             WHERE {} \
               AND prev.kind IN ( \
                 'input.accepted', 'input.queued', 'input.reserved', 'input.released', \
                 'input.moved', 'input.delivered', 'input.applied', 'input.rejected' \
               ) \
               AND prev.seq < e.seq \
               AND json_valid(prev.payload_json) \
               AND json_extract(prev.payload_json, '$.input_id') = json_extract(e.payload_json, '$.input_id') \
           ) \
         ORDER BY e.seq ASC, input_id ASC \
         LIMIT ?5",
        super::hold::of_run("e", "?1"),
        super::hold::of_run("prev", "?1"),
    );
    let mut page_entries: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(&phase1_sql).map_err(sqlite_error)?;
        let mut rows = stmt
            .query(params![run_id, h, after_seq, after_id, fetch_limit])
            .map_err(sqlite_error)?;
        let mut out = Vec::with_capacity(limit.saturating_add(1));
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            stats.rows_read += 1;
            out.push((
                row.get(0).map_err(sqlite_error)?,
                row.get(1).map_err(sqlite_error)?,
            ));
        }
        out
    };

    let has_more = page_entries.len() > limit;
    page_entries.truncate(limit);
    if page_entries.is_empty() {
        return Ok((
            InputsPage {
                items: Vec::new(),
                next_cursor: None,
                watermark: h,
            },
            stats,
        ));
    }

    let min_accept_seq = page_entries[0].0;
    let page_ids: Vec<&str> = page_entries.iter().map(|(_, id)| id.as_str()).collect();
    let page_ids_json = serde_json::to_string(&page_ids).unwrap_or_else(|_| "[]".to_owned());

    // Phase 2: fold ONLY the selected page's input.* and public.message events with seq <= H.
    let phase2_sql = format!(
        "SELECT e.seq, e.event_id, e.kind, e.payload_json \
         FROM events e \
         WHERE {} \
           AND e.kind IN ( \
             'input.accepted', 'input.queued', 'input.reserved', 'input.released', \
             'input.moved', 'input.delivered', 'input.applied', 'input.rejected', \
             'public.message' \
           ) \
           AND e.seq >= ?2 \
           AND e.seq <= ?3 \
           AND json_valid(e.payload_json) \
           AND json_extract(e.payload_json, '$.input_id') IN (SELECT value FROM json_each(?4)) \
         ORDER BY e.seq ASC",
        super::hold::of_run("e", "?1")
    );
    let mut stmt = conn.prepare(&phase2_sql).map_err(sqlite_error)?;
    let mut rows = stmt
        .query(params![run_id, min_accept_seq, h, page_ids_json])
        .map_err(sqlite_error)?;

    let mut folded: HashMap<String, InputStateItem> = HashMap::with_capacity(page_entries.len());
    let mut cmd_to_input: HashMap<String, String> = HashMap::new();

    while let Some(row) = rows.next().map_err(sqlite_error)? {
        stats.rows_read += 1;
        let seq: i64 = row.get(0).map_err(sqlite_error)?;
        let event_id: String = row.get(1).map_err(sqlite_error)?;
        let kind: String = row.get(2).map_err(sqlite_error)?;
        let raw_payload: String = row.get(3).map_err(sqlite_error)?;
        stats.payloads_decoded += 1;
        let Ok(payload) = serde_json::from_str::<Value>(&raw_payload) else {
            continue;
        };

        let source = InputSourceRef {
            event_seq: seq,
            event_id,
            kind: kind.clone(),
        };

        let Some(input_id) = payload["input_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };

        if kind == "public.message" {
            if let Some(entry) = folded.get_mut(&input_id) {
                if let Some(block) = payload["block_id"].as_str().filter(|s| !s.is_empty()) {
                    entry.public_block_id = Some(block.to_owned());
                }
                if entry.role.is_none()
                    && let Some(role) = payload["role"].as_str().filter(|s| !s.is_empty())
                {
                    entry.role = Some(role.to_owned());
                }
                if entry.role_epoch.is_none()
                    && let Some(epoch) = payload["role_epoch"].as_i64().filter(|&n| n > 0)
                {
                    entry.role_epoch = Some(epoch);
                }
            }
            continue;
        }

        if kind == "input.accepted"
            && let Some(cmd_id) = payload["command_id"].as_str().filter(|s| !s.is_empty())
        {
            cmd_to_input.insert(cmd_id.to_owned(), input_id.clone());
        }

        let entry = folded
            .entry(input_id.clone())
            .or_insert_with(|| InputStateItem {
                input_id,
                kind: None,
                state: "QUEUED".to_owned(),
                accept_seq: seq,
                last_seq: seq,
                role: None,
                role_epoch: None,
                boundary: None,
                attempt_id: None,
                rejection_reason: None,
                rejection_source: None,
                accept_source: source.clone(),
                state_source: source.clone(),
                public_block_id: None,
            });

        entry.last_seq = seq;
        if let Some(k) = payload["kind"].as_str().filter(|s| !s.is_empty())
            && entry.kind.is_none()
        {
            entry.kind = Some(k.to_owned());
        }
        if let Some(role) = payload["target_role"]
            .as_str()
            .or_else(|| payload["role"].as_str())
            .filter(|s| !s.is_empty())
        {
            entry.role = Some(role.to_owned());
        }
        if let Some(epoch) = payload["role_epoch"].as_i64().filter(|&n| n > 0) {
            entry.role_epoch = Some(epoch);
        }
        if let Some(boundary) = payload["boundary"].as_str().filter(|s| !s.is_empty()) {
            entry.boundary = Some(boundary.to_owned());
        }
        if let Some(att) = payload["attempt_id"].as_str().filter(|s| !s.is_empty()) {
            entry.attempt_id = Some(att.to_owned());
        }

        match kind.as_str() {
            "input.accepted" => {
                entry.state_source = source;
            }
            "input.queued" => {
                entry.state = "QUEUED".to_owned();
                entry.state_source = source;
            }
            "input.reserved" => {}
            "input.released" => {
                entry.attempt_id = None;
            }
            "input.moved" => {
                if let Some(to) = payload["to"]
                    .as_str()
                    .filter(|s| matches!(*s, "QUEUED" | "DELIVERED" | "APPLIED" | "REJECTED"))
                {
                    entry.state = to.to_owned();
                    entry.state_source = source.clone();
                    if to == "REJECTED" {
                        entry.rejection_reason = payload["reason"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        entry.rejection_source = Some(source);
                    }
                }
            }
            "input.delivered" => {
                entry.state = "DELIVERED".to_owned();
                entry.state_source = source;
            }
            "input.applied" => {
                entry.state = "APPLIED".to_owned();
                entry.state_source = source;
            }
            "input.rejected" => {
                entry.state = "REJECTED".to_owned();
                entry.rejection_reason = payload["reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                entry.rejection_source = Some(source.clone());
                entry.state_source = source;
            }
            _ => {}
        }
    }
    drop(rows);
    drop(stmt);

    // Phase 2b: fold any matching question.answered events for accepted commands in this page only.
    if !cmd_to_input.is_empty() {
        let cmd_ids: Vec<&str> = cmd_to_input.keys().map(String::as_str).collect();
        let cmd_ids_json = serde_json::to_string(&cmd_ids).unwrap_or_else(|_| "[]".to_owned());
        let qa_sql = format!(
            "SELECT e.seq, e.event_id, e.kind, e.payload_json \
             FROM events e \
             WHERE {} \
               AND e.kind = 'question.answered' \
               AND e.seq >= ?2 \
               AND e.seq <= ?3 \
               AND json_valid(e.payload_json) \
               AND json_extract(e.payload_json, '$.command_id') IN (SELECT value FROM json_each(?4)) \
             ORDER BY e.seq ASC",
            super::hold::of_run("e", "?1")
        );
        let mut qa_stmt = conn.prepare(&qa_sql).map_err(sqlite_error)?;
        let mut qa_rows = qa_stmt
            .query(params![run_id, min_accept_seq, h, cmd_ids_json])
            .map_err(sqlite_error)?;
        while let Some(row) = qa_rows.next().map_err(sqlite_error)? {
            stats.rows_read += 1;
            let seq: i64 = row.get(0).map_err(sqlite_error)?;
            let event_id: String = row.get(1).map_err(sqlite_error)?;
            let kind: String = row.get(2).map_err(sqlite_error)?;
            let raw_payload: String = row.get(3).map_err(sqlite_error)?;
            stats.payloads_decoded += 1;
            let Ok(payload) = serde_json::from_str::<Value>(&raw_payload) else {
                continue;
            };
            if let Some(cmd_id) = payload["command_id"].as_str()
                && let Some(input_id) = cmd_to_input.get(cmd_id)
                && let Some(entry) = folded.get_mut(input_id)
                && seq >= entry.last_seq
            {
                entry.state = "APPLIED".to_owned();
                entry.last_seq = seq;
                entry.state_source = InputSourceRef {
                    event_seq: seq,
                    event_id,
                    kind,
                };
            }
        }
    }

    // Emit items in the exact stable (accept_seq ASC, input_id ASC) order chosen by Phase 1.
    let items: Vec<InputStateItem> = page_entries
        .into_iter()
        .filter_map(|(_, id)| folded.remove(&id))
        .collect();

    let next_cursor = if has_more {
        items.last().map(|last| {
            Cursor {
                route: ROUTE.to_owned(),
                run: Some(run_id.to_owned()),
                query_digest: digest,
                h,
                generation: idx.generation,
                position: format!("{}:{}", last.accept_seq, last.input_id),
            }
            .encode()
        })
    } else {
        None
    };

    Ok((
        InputsPage {
            items,
            next_cursor,
            watermark: h,
        },
        stats,
    ))
}

#[cfg(test)]
mod tests;
