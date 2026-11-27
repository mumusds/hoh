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

pub(super) fn query(
    conn: &Connection,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<InputsPage, QueryError> {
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
) -> Result<InputsPage, QueryError> {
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

    // Fold all input.* events (plus question.answered and public.message with input_id) with seq <= H,
    // including run_id-NULL project-scoped input events whose payload names this run (Q10, hold::of_run).
    let sql = format!(
        "SELECT e.seq, e.event_id, e.kind, e.payload_json \
         FROM events e \
         WHERE {} \
           AND e.kind IN ( \
             'input.accepted', 'input.queued', 'input.reserved', 'input.released', \
             'input.moved', 'input.delivered', 'input.applied', 'input.rejected', \
             'question.answered', 'public.message' \
           ) \
           AND e.seq <= ?2 \
         ORDER BY e.seq ASC",
        super::hold::of_run("e", "?1")
    );
    let mut stmt = conn.prepare(&sql).map_err(sqlite_error)?;
    let mut rows = stmt.query(params![run_id, h]).map_err(sqlite_error)?;

    let mut folded: HashMap<String, InputStateItem> = HashMap::new();
    let mut cmd_to_input: HashMap<String, String> = HashMap::new();

    while let Some(row) = rows.next().map_err(sqlite_error)? {
        let seq: i64 = row.get(0).map_err(sqlite_error)?;
        let event_id: String = row.get(1).map_err(sqlite_error)?;
        let kind: String = row.get(2).map_err(sqlite_error)?;
        let raw_payload: String = row.get(3).map_err(sqlite_error)?;
        let Ok(payload) = serde_json::from_str::<Value>(&raw_payload) else {
            continue;
        };

        let source = InputSourceRef {
            event_seq: seq,
            event_id,
            kind: kind.clone(),
        };

        if kind == "question.answered" {
            if let Some(cmd_id) = payload["command_id"].as_str()
                && let Some(input_id) = cmd_to_input.get(cmd_id)
                && let Some(entry) = folded.get_mut(input_id)
            {
                entry.state = "APPLIED".to_owned();
                entry.last_seq = seq;
                entry.state_source = source;
            }
            continue;
        }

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

    // Stable ordering: (accept_seq ASC, input_id ASC).
    let mut ordered: Vec<InputStateItem> = folded.into_values().collect();
    ordered.sort_by(|a, b| {
        a.accept_seq
            .cmp(&b.accept_seq)
            .then_with(|| a.input_id.cmp(&b.input_id))
    });

    let filtered: Vec<InputStateItem> = match seek_after {
        Some((after_seq, after_id)) => ordered
            .into_iter()
            .filter(|item| {
                (item.accept_seq, item.input_id.as_str()) > (after_seq, after_id.as_str())
            })
            .collect(),
        None => ordered,
    };

    let has_more = filtered.len() > limit;
    let items: Vec<InputStateItem> = filtered.into_iter().take(limit).collect();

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

    Ok(InputsPage {
        items,
        next_cursor,
        watermark: h,
    })
}
