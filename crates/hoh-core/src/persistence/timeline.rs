//! Typed project and run Timeline queries with query-time kind classification (CR-028 §2, REQ-064, REQ-013).

use super::pages::{Cursor, CursorError, QueryError, QueryStats, query_digest};
use super::{PersistError, sqlite_error};
use crate::kinds::{EventIdentity, EventKind, Layer, ProducedEventKind};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

/// Maximum serialized JSON byte budget for `items` per TimelinePage (CR-028 §1 / OpenAPI `TimelinePage`).
const MAX_PAGE_BODY_BYTES: usize = 256 << 10;
/// Maximum public summary byte length per block descriptor.
const MAX_SUMMARY_BYTES: usize = 512;
/// Maximum index entries visited per Timeline page before returning a window-end continuation
/// cursor (DC-M4T03S5a Rule 2, M4T03S5-301/403).
const TIMELINE_WINDOW_ENTRIES: usize = 768;
/// Hard per-page row-read and payload-decode cap when a post-decode filter (H13 `handoff.prepared`
/// tuple matching) rejects candidates; hitting this cap returns a continuation cursor rather than
/// scanning unbounded history.
const POST_DECODE_SCAN_CAP: usize = 256;

/// Query parameters for `/v1/timeline` and `/v1/runs/{run_id}/timeline`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineFilter {
    pub run_id: Option<String>,
    pub level: Option<Layer>,
    pub iteration_id: Option<String>,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub attempt_id: Option<String>,
    pub session_id: Option<String>,
    pub after_seq: Option<i64>,
    pub before_seq: Option<i64>,
    pub watermark: Option<i64>,
    pub limit: usize,
    pub cursor: Option<String>,
}

/// Exact OpenAPI `BlockRef`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRef {
    #[serde(rename = "type")]
    pub ref_type: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Exact OpenAPI `BlockDescriptor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDescriptor {
    pub block_id: String,
    pub seq: i64,
    pub kind: String,
    pub run_id: Option<String>,
    pub iteration_id: Option<String>,
    pub role: Option<String>,
    pub attempt_id: Option<String>,
    pub session_id: Option<String>,
    pub spec_id: Option<String>,
    pub candidate_id: Option<String>,
    pub role_epoch: Option<i64>,
    pub summary: String,
    pub refs: Vec<BlockRef>,
}

/// Exact OpenAPI `TimelinePage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelinePage {
    pub items: Vec<BlockDescriptor>,
    pub next_cursor: Option<String>,
    pub watermark: i64,
}

struct RawIndexRow {
    seq: i64,
    run_id: Option<String>,
    raw_iteration_key: Option<String>,
    close_seq: Option<i64>,
    attempt_id: Option<String>,
    role: Option<String>,
    role_epoch: Option<i64>,
    session_id: Option<String>,
    project_id: String,
    kind: String,
    payload_json: Option<String>,
}

fn filter_digest(filter: &TimelineFilter) -> String {
    query_digest(&json!({
        "run_id": filter.run_id,
        "level": filter.level.map(Layer::as_str),
        "iteration_id": filter.iteration_id,
        "role": filter.role,
        "role_epoch": filter.role_epoch,
        "attempt_id": filter.attempt_id,
        "session_id": filter.session_id,
        "after_seq": filter.after_seq,
        "before_seq": filter.before_seq,
        "limit": filter.limit,
    }))
}

pub(super) fn query(
    conn: &Connection,
    route: &str,
    filter: &TimelineFilter,
) -> Result<TimelinePage, QueryError> {
    query_with_stats(conn, route, filter).map(|(page, _)| page)
}

pub(super) fn query_with_stats(
    conn: &Connection,
    route: &str,
    filter: &TimelineFilter,
) -> Result<(TimelinePage, QueryStats), QueryError> {
    if !(1..=500).contains(&filter.limit) {
        return Err(QueryError::Invalid {
            param: "limit",
            message: "limit must be between 1 and 500".to_owned(),
        });
    }
    if filter.role_epoch.is_some_and(|e| e < 1) {
        return Err(QueryError::Invalid {
            param: "role_epoch",
            message: "role_epoch must be >= 1".to_owned(),
        });
    }
    if filter.after_seq.is_some_and(|s| s < 0) {
        return Err(QueryError::Invalid {
            param: "after_seq",
            message: "after_seq must be non-negative".to_owned(),
        });
    }
    if filter.before_seq.is_some_and(|s| s < 0) {
        return Err(QueryError::Invalid {
            param: "before_seq",
            message: "before_seq must be non-negative".to_owned(),
        });
    }
    if filter.watermark.is_some_and(|w| w < 0) {
        return Err(QueryError::Invalid {
            param: "watermark",
            message: "watermark must be non-negative".to_owned(),
        });
    }

    conn.execute_batch("BEGIN").map_err(sqlite_error)?;
    let res = query_in_tx(conn, route, filter);
    let _ = conn.execute_batch("COMMIT");
    res
}

fn query_in_tx(
    conn: &Connection,
    route: &str,
    filter: &TimelineFilter,
) -> Result<(TimelinePage, QueryStats), QueryError> {
    let mut stats = QueryStats::default();
    let current_max: i64 = stats.query_row(
        conn,
        "SELECT coalesce(max(seq), 0) FROM events",
        [],
        |r| r.get(0),
    )?;

    // Explicitly named Run must exist (404 RUN_NOT_FOUND).
    if let Some(run_id) = &filter.run_id {
        let exists: bool = stats.query_row(
            conn,
            "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?1)",
            params![run_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(QueryError::RunNotFound(run_id.clone()));
        }
    }

    let digest = filter_digest(filter);
    // Validate cursor binding, watermark upper bound (<= current_max), and position syntax BEFORE
    // checking index readiness so invalid/future-H cursors never masquerade as retryable 503 DB_BUSY.
    let (h, parsed_cursor, cursor_seq) = if let Some(raw_cursor) = &filter.cursor {
        let parsed = Cursor::decode(raw_cursor).map_err(|e| QueryError::Invalid {
            param: "cursor",
            message: e.to_string(),
        })?;
        parsed
            .verify_binding(route, filter.run_id.as_deref(), &digest, filter.watermark)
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
        let pos = parsed
            .position
            .parse::<i64>()
            .map_err(|_| QueryError::Invalid {
                param: "cursor",
                message: "cursor position is invalid".to_owned(),
            })?;
        if pos < 0 || pos > parsed.h {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: "cursor position out of watermark range".to_owned(),
            });
        }
        let h = parsed.h;
        (h, Some(parsed), Some(pos))
    } else {
        let h = filter.watermark.unwrap_or(current_max);
        if h > current_max {
            return Err(QueryError::Invalid {
                param: "watermark",
                message: format!("watermark {h} exceeds committed watermark {current_max}"),
            });
        }
        (h, None, None)
    };

    // Check UI index readiness before reading derived tables.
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

    // Cross-Run rejection for iteration_id and attempt_id (CR-028 §2).
    validate_cross_run(conn, idx.generation, filter, &mut stats)?;

    if filter.before_seq == Some(0) || h == 0 {
        return Ok((
            TimelinePage {
                items: Vec::new(),
                next_cursor: None,
                watermark: h,
            },
            stats,
        ));
    }

    let min_exclusive = filter.after_seq.unwrap_or(0).max(cursor_seq.unwrap_or(0));
    let max_inclusive = match filter.before_seq {
        Some(before) => h.min(before.saturating_sub(1)),
        None => h,
    };
    if min_exclusive >= max_inclusive {
        return Ok((
            TimelinePage {
                items: Vec::new(),
                next_cursor: None,
                watermark: h,
            },
            stats,
        ));
    }

    // Per-run tail-hidden state at H, resolved in O(1) indexed seeks via `ui::tail_hidden_counted`
    // and cached per distinct run_id visited in this page's window (never enumerating all runs in
    // the project up front, DC-M4T03S5a Rule 3).
    let mut tail_hidden_cache: HashMap<String, bool> = HashMap::new();
    let single_run_hidden: Option<bool> = if let Some(run_id) = &filter.run_id {
        let hidden = super::ui::tail_hidden_counted(conn, run_id, h, Some(&mut stats))?;
        tail_hidden_cache.insert(run_id.clone(), hidden);
        // Fast path: filtering by an open iteration of a tail-hidden run matches nothing.
        if hidden && let Some(iter_key) = &filter.iteration_id {
            let iter_info: Option<(String, Option<i64>)> = stats.query_row_optional(
                conn,
                "SELECT run_id, close_seq FROM ui_iteration_ranges WHERE generation = ?1 AND iteration_key = ?2",
                params![idx.generation, iter_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if let Some((iter_run, close_seq)) = iter_info
                && iter_run == *run_id
                && close_seq.is_none_or(|c| c > h)
            {
                return Ok((
                    TimelinePage {
                        items: Vec::new(),
                        next_cursor: None,
                        watermark: h,
                    },
                    stats,
                ));
            }
        }
        Some(hidden)
    } else {
        None
    };

    let window_cap = TIMELINE_WINDOW_ENTRIES.max(filter.limit.saturating_add(1));
    let decode_cap = POST_DECODE_SCAN_CAP.max(filter.limit.saturating_add(1));
    let mut items: Vec<BlockDescriptor> = Vec::new();
    let mut body_bytes: usize = 2; // "[]"
    let mut cursor_pos: Option<i64> = None;
    let mut scan_after = min_exclusive;
    let mut entries_visited: usize = 0;
    let mut post_decode_checked: usize = 0;
    let mut batch_win: usize = filter.limit.saturating_add(1).min(window_cap);

    while cursor_pos.is_none()
        && scan_after < max_inclusive
        && entries_visited < window_cap
        && post_decode_checked < decode_cap
    {
        let rem_win = window_cap - entries_visited;
        let mut take = batch_win.min(rem_win);
        if post_decode_checked > 0 {
            take = take.min(decode_cap - post_decode_checked);
        }
        let batch = fetch_window(
            conn,
            idx.generation,
            filter,
            h,
            single_run_hidden,
            scan_after,
            max_inclusive,
            i64::try_from(take).unwrap_or(TIMELINE_WINDOW_ENTRIES as i64),
            &mut stats,
        )?;
        let batch_len = batch.len();
        if batch_len == 0 {
            break;
        }
        let mut overflowed = false;
        for row in batch {
            entries_visited += 1;
            if row.seq > scan_after {
                scan_after = row.seq;
            }
            let Some(raw_payload) = row.payload_json.as_deref() else {
                continue;
            };

            let is_open_tail =
                row.raw_iteration_key.is_some() && row.close_seq.is_none_or(|c| c > h);
            let tail_hidden = if is_open_tail
                && let Some(r) = row.run_id.as_deref()
            {
                if let Some(&cached) = tail_hidden_cache.get(r) {
                    cached
                } else {
                    let computed = super::ui::tail_hidden_counted(conn, r, h, Some(&mut stats))?;
                    tail_hidden_cache.insert(r.to_owned(), computed);
                    computed
                }
            } else {
                false
            };

            let effective_iter = if tail_hidden {
                None
            } else {
                row.raw_iteration_key.clone()
            };

            if !matches_cheap_filters(&row, effective_iter.as_deref(), tail_hidden, filter) {
                continue;
            }

            stats.rows_read += 1;
            stats.payloads_decoded += 1;
            post_decode_checked += 1;
            let payload: Value = serde_json::from_str(raw_payload).unwrap_or(Value::Null);

            if !matches_filters(
                &row,
                effective_iter.as_deref(),
                tail_hidden,
                &payload,
                filter,
            ) {
                if post_decode_checked >= decode_cap && scan_after < max_inclusive {
                    cursor_pos = Some(scan_after);
                    overflowed = true;
                    break;
                }
                continue;
            }

            let desc = build_descriptor(&row, effective_iter, &payload);
            let encoded_len = serde_json::to_vec(&desc).map(|v| v.len()).unwrap_or(0) + 1;

            if items.len() >= filter.limit
                || (!items.is_empty()
                    && body_bytes.saturating_add(encoded_len) > MAX_PAGE_BODY_BYTES)
            {
                cursor_pos = items.last().map(|last| last.seq);
                overflowed = true;
                break;
            }
            body_bytes = body_bytes.saturating_add(encoded_len);
            items.push(desc);

            if post_decode_checked >= decode_cap && scan_after < max_inclusive {
                cursor_pos = Some(scan_after);
                overflowed = true;
                break;
            }
        }

        if overflowed {
            break;
        }
        // Short SQL window means all index entries <= max_inclusive were exhausted.
        if batch_len < take {
            break;
        }
        // Exhausted the bounded seek window or decode cap before reaching max_inclusive: return a
        // continuation cursor at scan_after rather than scanning unbounded history.
        if (entries_visited >= window_cap || post_decode_checked >= decode_cap)
            && scan_after < max_inclusive
        {
            cursor_pos = Some(scan_after);
            break;
        }
        batch_win = (batch_win * 2).min(window_cap);
    }

    let next_cursor = cursor_pos.map(|pos| {
        Cursor {
            route: route.to_owned(),
            run: filter.run_id.clone(),
            query_digest: digest,
            h,
            generation: idx.generation,
            position: pos.to_string(),
        }
        .encode()
    });

    Ok((
        TimelinePage {
            items,
            next_cursor,
            watermark: h,
        },
        stats,
    ))
}

fn validate_cross_run(
    conn: &Connection,
    generation: i64,
    filter: &TimelineFilter,
    stats: &mut QueryStats,
) -> Result<(), QueryError> {
    let iter_run: Option<String> = match &filter.iteration_id {
        Some(iter_key) => {
            let from_ranges: Option<String> = stats.query_row_optional(
                conn,
                "SELECT run_id FROM ui_iteration_ranges WHERE generation = ?1 AND iteration_key = ?2 LIMIT 1",
                params![generation, iter_key],
                |r| r.get(0),
            )?;
            match from_ranges {
                Some(r) => Some(r),
                None => stats.query_row_optional(
                    conn,
                    "SELECT run_id FROM iterations WHERE iteration_id = ?1 LIMIT 1",
                    params![iter_key],
                    |r| r.get(0),
                )?,
            }
        }
        None => None,
    };

    let att_run: Option<String> = match &filter.attempt_id {
        Some(att_id) => stats.query_row_optional(
            conn,
            "SELECT t.run_id FROM attempts a JOIN tasks t USING(task_id) WHERE a.attempt_id = ?1 LIMIT 1",
            params![att_id],
            |r| r.get(0),
        )?,
        None => None,
    };

    if let Some(run_id) = &filter.run_id {
        if iter_run.as_deref().is_some_and(|ir| ir != run_id.as_str()) {
            return Err(QueryError::Invalid {
                param: "iteration_id",
                message: "iteration_id belongs to another run".to_owned(),
            });
        }
        if att_run.as_deref().is_some_and(|ar| ar != run_id.as_str()) {
            return Err(QueryError::Invalid {
                param: "attempt_id",
                message: "attempt_id belongs to another run".to_owned(),
            });
        }
    }
    if let (Some(ir), Some(ar)) = (&iter_run, &att_run)
        && ir != ar
    {
        return Err(QueryError::Invalid {
            param: "attempt_id",
            message: "attempt_id and iteration_id belong to different runs".to_owned(),
        });
    }
    Ok(())
}

/// Pre-formatted SQL kind lists derived directly from the central slice-2 [`ProducedEventKind`]
/// classification registry (never hand-maintained).
struct KindSqlSets {
    all_known: String,
    project: String,
    iteration: String,
    agent: String,
    iteration_only: String,
}

fn kind_sql_sets() -> &'static KindSqlSets {
    static SETS: OnceLock<KindSqlSets> = OnceLock::new();
    SETS.get_or_init(|| {
        let quote = |k: ProducedEventKind| format!("'{}'", k.as_str().replace('\'', "''"));
        let join = |iter: Vec<String>| iter.join(",");
        let all_known = join(ProducedEventKind::ALL.iter().copied().map(quote).collect());
        let project = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Project)
                })
                .map(quote)
                .collect(),
        );
        let iteration = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Iteration)
                })
                .map(quote)
                .collect(),
        );
        let agent = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Agent)
                })
                .map(quote)
                .collect(),
        );
        let iteration_only = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class() == [Layer::Iteration]
                })
                .map(quote)
                .collect(),
        );
        KindSqlSets {
            all_known,
            project,
            iteration,
            agent,
            iteration_only,
        }
    })
}

/// Build a boolean SQL expression (evaluated per row inside the bounded index window, never as a
/// `WHERE` predicate that would cause SQLite to scan past `win_limit`) that determines whether
/// `e.payload_json` should be returned to Rust for decoding. Zero `json_extract` on hot paths
/// (DC-M4T03S5a Rules 2 & 5).
fn build_payload_match_expr(
    args: &mut Vec<SqlValue>,
    filter: &TimelineFilter,
    h: i64,
    single_run_hidden: Option<bool>,
    primary: &str,
) -> String {
    let mut conds: Vec<String> = Vec::new();
    if primary != "run_id"
        && let Some(run_id) = &filter.run_id
    {
        args.push(SqlValue::Text(run_id.clone()));
        conds.push(format!("i.run_id = ?{}", args.len()));
    }
    if primary != "attempt_id"
        && let Some(attempt_id) = &filter.attempt_id
    {
        args.push(SqlValue::Text(attempt_id.clone()));
        conds.push(format!("i.attempt_id = ?{}", args.len()));
    }
    if primary != "iteration_id"
        && let Some(iter_id) = &filter.iteration_id
    {
        args.push(SqlValue::Text(iter_id.clone()));
        conds.push(format!("i.iteration_key = ?{}", args.len()));
    }
    if primary != "role"
        && let Some(role) = &filter.role
    {
        args.push(SqlValue::Text(role.clone()));
        conds.push(format!("i.role = ?{}", args.len()));
    }
    if let Some(epoch) = filter.role_epoch {
        args.push(SqlValue::Integer(epoch));
        let p = args.len();
        conds.push(format!(
            "(i.role_epoch = ?{p} OR e.kind = 'handoff.prepared')"
        ));
    }
    if primary != "session_id"
        && let Some(session_id) = &filter.session_id
    {
        args.push(SqlValue::Text(session_id.clone()));
        let p = args.len();
        conds.push(format!(
            "(i.session_id = ?{p} OR e.kind IN ('handoff.prepared', 'handoff.delivered', 'handoff.undelivered', 'handoff.superseded', 'session.start'))"
        ));
    }

    if let Some(level) = filter.level {
        let sets = kind_sql_sets();
        match level {
            Layer::Agent => {
                if single_run_hidden == Some(true) {
                    args.push(SqlValue::Integer(h));
                    let p_h = args.len();
                    conds.push(format!(
                        "NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq > ?{p_h}))"
                    ));
                }
                conds.push(format!(
                    "(e.kind IN ({agent}) \
                      OR (e.kind = 'session.native' AND i.role IS NOT NULL AND i.role_epoch IS NOT NULL) \
                      OR (i.attempt_id IS NOT NULL AND (e.kind = 'public.diagnostic' OR e.kind NOT IN ({all}))))",
                    agent = sets.agent,
                    all = sets.all_known,
                ));
            }
            Layer::Iteration => {
                if single_run_hidden == Some(true) {
                    args.push(SqlValue::Integer(h));
                    let p_h = args.len();
                    conds.push(format!(
                        "NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq > ?{p_h}))"
                    ));
                }
                conds.push(format!(
                    "i.run_id IS NOT NULL \
                      AND (e.kind IN ({iter}) OR e.kind = 'public.diagnostic' OR e.kind NOT IN ({all}))",
                    iter = sets.iteration,
                    all = sets.all_known,
                ));
            }
            Layer::Project => {
                let open_tail_or = match single_run_hidden {
                    Some(false) => String::new(),
                    Some(true) | None => {
                        args.push(SqlValue::Integer(h));
                        let p_h = args.len();
                        format!(
                            " OR (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq > ?{p_h}))"
                        )
                    }
                };
                conds.push(format!(
                    "(e.kind IN ({proj}) \
                      OR (e.kind = 'session.native' AND (i.role IS NULL OR i.role_epoch IS NULL)) \
                      OR (i.run_id IS NULL AND e.kind IN ({iter_only})) \
                      OR e.kind = 'public.diagnostic' \
                      OR e.kind NOT IN ({all}){open_tail_or})",
                    proj = sets.project,
                    iter_only = sets.iteration_only,
                    all = sets.all_known,
                ));
            }
        }
    }

    if conds.is_empty() {
        "1".to_owned()
    } else {
        conds.join(" AND ")
    }
}

/// Fetch a strictly bounded indexed seek window of at most `win_limit` index entries from the most
/// selective designated `ui_event_index` index (DC-M4T03S5a Rule 2).
///
/// Non-matching rows inside the window have `payload_json = NULL` via `CASE WHEN` so their JSON is
/// never transferred or decoded while SQLite still stops strictly at `win_limit` index entries.
#[allow(clippy::too_many_arguments)]
fn fetch_window(
    conn: &Connection,
    generation: i64,
    filter: &TimelineFilter,
    h: i64,
    single_run_hidden: Option<bool>,
    after_seq: i64,
    max_seq: i64,
    win_limit: i64,
    stats: &mut QueryStats,
) -> Result<Vec<RawIndexRow>, PersistError> {
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<RawIndexRow> {
        Ok(RawIndexRow {
            seq: row.get(0)?,
            run_id: row.get(1)?,
            raw_iteration_key: row.get(2)?,
            close_seq: row.get(3)?,
            attempt_id: row.get(4)?,
            role: row.get(5)?,
            role_epoch: row.get(6)?,
            session_id: row.get(7)?,
            project_id: row.get(8)?,
            kind: row.get(9)?,
            payload_json: row.get(10)?,
        })
    };

    let mut args: Vec<SqlValue> = Vec::with_capacity(14);
    let mut sql = String::with_capacity(2048);

    if let Some(attempt_id) = &filter.attempt_id {
        // Uses ui_events_attempt_seq(attempt_id, seq, generation).
        args.push(SqlValue::Text(attempt_id.clone()));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        args.push(SqlValue::Integer(generation));
        let match_expr =
            build_payload_match_expr(&mut args, filter, h, single_run_hidden, "attempt_id");
        args.push(SqlValue::Integer(win_limit));
        let p_lim = args.len();
        sql.push_str(&format!(
            "SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                    i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END \
             FROM ui_event_index i \
             JOIN events e ON e.seq = i.seq \
             LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
             WHERE i.attempt_id = ?1 AND i.seq > ?2 AND i.seq <= ?3 AND i.generation = ?4 \
             ORDER BY i.seq ASC LIMIT ?{p_lim}"
        ));
    } else if let Some(iteration_id) = &filter.iteration_id {
        // Uses ui_events_iteration_seq(iteration_key, seq, generation).
        args.push(SqlValue::Text(iteration_id.clone()));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        args.push(SqlValue::Integer(generation));
        let match_expr =
            build_payload_match_expr(&mut args, filter, h, single_run_hidden, "iteration_id");
        args.push(SqlValue::Integer(win_limit));
        let p_lim = args.len();
        sql.push_str(&format!(
            "SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                    i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END \
             FROM ui_event_index i \
             JOIN events e ON e.seq = i.seq \
             LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
             WHERE i.iteration_key = ?1 AND i.seq > ?2 AND i.seq <= ?3 AND i.generation = ?4 \
             ORDER BY i.seq ASC LIMIT ?{p_lim}"
        ));
    } else if let Some(role) = &filter.role {
        // Uses ui_events_role_seq(role, seq, generation).
        args.push(SqlValue::Text(role.clone()));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        args.push(SqlValue::Integer(generation));
        let match_expr = build_payload_match_expr(&mut args, filter, h, single_run_hidden, "role");
        args.push(SqlValue::Integer(win_limit));
        let p_lim = args.len();
        sql.push_str(&format!(
            "SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                    i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END \
             FROM ui_event_index i \
             JOIN events e ON e.seq = i.seq \
             LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
             WHERE i.role = ?1 AND i.seq > ?2 AND i.seq <= ?3 AND i.generation = ?4 \
             ORDER BY i.seq ASC LIMIT ?{p_lim}"
        ));
    } else if let (Some(session_id), Some(run_id)) = (&filter.session_id, &filter.run_id) {
        // Disjoint bounded index-seek union: ui_events_session_seq + 5 events_run_kind branches
        // (for H13 handoff/session.start events whose session_id may not sit in ui_event_index),
        // zero json_extract, zero fullscan steps.
        args.push(SqlValue::Text(session_id.clone()));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        args.push(SqlValue::Integer(generation));
        args.push(SqlValue::Text(run_id.clone()));
        args.push(SqlValue::Integer(win_limit));
        let match_expr =
            build_payload_match_expr(&mut args, filter, h, single_run_hidden, "session_id");
        sql.push_str(&format!(
            "SELECT seq, run_id, iteration_key, close_seq, attempt_id, role, role_epoch, \
                    session_id, project_id, kind, payload_json \
             FROM ( \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM ui_event_index i \
                     JOIN events e ON e.seq = i.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE i.session_id = ?1 AND i.seq > ?2 AND i.seq <= ?3 AND i.generation = ?4 \
                     ORDER BY i.seq ASC LIMIT ?6 \
                 ) \
                 UNION ALL \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM events e \
                     JOIN ui_event_index i ON i.generation = ?4 AND i.seq = e.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE e.run_id = ?5 AND e.kind = 'handoff.prepared' AND e.seq > ?2 AND e.seq <= ?3 \
                       AND (i.session_id IS NULL OR i.session_id <> ?1) \
                     ORDER BY e.seq ASC LIMIT ?6 \
                 ) \
                 UNION ALL \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM events e \
                     JOIN ui_event_index i ON i.generation = ?4 AND i.seq = e.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE e.run_id = ?5 AND e.kind = 'handoff.delivered' AND e.seq > ?2 AND e.seq <= ?3 \
                       AND (i.session_id IS NULL OR i.session_id <> ?1) \
                     ORDER BY e.seq ASC LIMIT ?6 \
                 ) \
                 UNION ALL \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM events e \
                     JOIN ui_event_index i ON i.generation = ?4 AND i.seq = e.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE e.run_id = ?5 AND e.kind = 'handoff.undelivered' AND e.seq > ?2 AND e.seq <= ?3 \
                       AND (i.session_id IS NULL OR i.session_id <> ?1) \
                     ORDER BY e.seq ASC LIMIT ?6 \
                 ) \
                 UNION ALL \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM events e \
                     JOIN ui_event_index i ON i.generation = ?4 AND i.seq = e.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE e.run_id = ?5 AND e.kind = 'handoff.superseded' AND e.seq > ?2 AND e.seq <= ?3 \
                       AND (i.session_id IS NULL OR i.session_id <> ?1) \
                     ORDER BY e.seq ASC LIMIT ?6 \
                 ) \
                 UNION ALL \
                 SELECT * FROM ( \
                     SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                            i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END AS payload_json \
                     FROM events e \
                     JOIN ui_event_index i ON i.generation = ?4 AND i.seq = e.seq \
                     LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
                     WHERE e.run_id = ?5 AND e.kind = 'session.start' AND e.seq > ?2 AND e.seq <= ?3 \
                       AND (i.session_id IS NULL OR i.session_id <> ?1) \
                     ORDER BY e.seq ASC LIMIT ?6 \
                 ) \
             ) \
             ORDER BY seq ASC LIMIT ?6"
        ));
    } else if let Some(run_id) = &filter.run_id {
        // Uses ui_events_run_seq(run_id, seq, generation).
        args.push(SqlValue::Text(run_id.clone()));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        args.push(SqlValue::Integer(generation));
        let match_expr =
            build_payload_match_expr(&mut args, filter, h, single_run_hidden, "run_id");
        args.push(SqlValue::Integer(win_limit));
        let p_lim = args.len();
        sql.push_str(&format!(
            "SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                    i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END \
             FROM ui_event_index i \
             JOIN events e ON e.seq = i.seq \
             LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
             WHERE i.run_id = ?1 AND i.seq > ?2 AND i.seq <= ?3 AND i.generation = ?4 \
             ORDER BY i.seq ASC LIMIT ?{p_lim}"
        ));
    } else {
        // Project-wide bounded window: uses PRIMARY KEY(generation, seq).
        args.push(SqlValue::Integer(generation));
        args.push(SqlValue::Integer(after_seq));
        args.push(SqlValue::Integer(max_seq));
        let match_expr =
            build_payload_match_expr(&mut args, filter, h, single_run_hidden, "project");
        args.push(SqlValue::Integer(win_limit));
        let p_lim = args.len();
        sql.push_str(&format!(
            "SELECT i.seq, i.run_id, i.iteration_key, r.close_seq, i.attempt_id, i.role, i.role_epoch, \
                    i.session_id, e.project_id, e.kind, CASE WHEN ({match_expr}) THEN e.payload_json ELSE NULL END \
             FROM ui_event_index i \
             JOIN events e ON e.seq = i.seq \
             LEFT JOIN ui_iteration_ranges r ON r.generation = i.generation AND r.iteration_key = i.iteration_key \
             WHERE i.generation = ?1 AND i.seq > ?2 AND i.seq <= ?3 \
             ORDER BY i.seq ASC LIMIT ?{p_lim}"
        ));
    }

    let mut stmt = conn.prepare(&sql).map_err(sqlite_error)?;
    let out = {
        let rows = stmt
            .query_map(params_from_iter(args.iter()), map_row)
            .map_err(sqlite_error)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sqlite_error)
    };
    stats.record_stmt(&stmt);
    out
}

/// Fast pre-decode filter check after resolving `tail_hidden` lazily, avoiding JSON decoding for
/// rows excluded by `iteration_id` or `level` after open-tail hiding.
fn matches_cheap_filters(
    row: &RawIndexRow,
    effective_iter: Option<&str>,
    tail_hidden: bool,
    filter: &TimelineFilter,
) -> bool {
    if let Some(want_run) = &filter.run_id
        && row.run_id.as_deref() != Some(want_run.as_str())
    {
        return false;
    }
    if let Some(want_iter) = &filter.iteration_id
        && effective_iter != Some(want_iter.as_str())
    {
        return false;
    }
    if let Some(want_att) = &filter.attempt_id
        && row.attempt_id.as_deref() != Some(want_att.as_str())
    {
        return false;
    }
    if let Some(want_layer) = filter.level {
        let layers = if tail_hidden {
            vec![Layer::Project]
        } else {
            let id = EventIdentity {
                has_run: row.run_id.is_some(),
                has_iteration: effective_iter.is_some(),
                has_role_epoch: row.role.is_some() && row.role_epoch.is_some(),
                has_attempt: row.attempt_id.is_some(),
            };
            EventKind::from_wire(&row.kind).layers_for(id)
        };
        if !layers.contains(&want_layer) {
            return false;
        }
    }
    true
}

fn matches_filters(
    row: &RawIndexRow,
    effective_iter: Option<&str>,
    tail_hidden: bool,
    payload: &Value,
    filter: &TimelineFilter,
) -> bool {
    // 1. Run filter: null project events never appear under a Run.
    if let Some(want_run) = &filter.run_id
        && row.run_id.as_deref() != Some(want_run.as_str())
    {
        return false;
    }

    // 2. Iteration filter (at H, after tail_hidden).
    if let Some(want_iter) = &filter.iteration_id
        && effective_iter != Some(want_iter.as_str())
    {
        return false;
    }

    // 3. Attempt filter (handoffs without attempt_id never match an attempt filter).
    if let Some(want_att) = &filter.attempt_id
        && row.attempt_id.as_deref() != Some(want_att.as_str())
    {
        return false;
    }

    // 4. Role / role_epoch / session_id filter with H13 handoff tuple semantics (CR-028 lines 408-410).
    let has_identity_filter =
        filter.role.is_some() || filter.role_epoch.is_some() || filter.session_id.is_some();
    if has_identity_filter {
        let matched = match row.kind.as_str() {
            "handoff.prepared" => match_handoff_prepared(payload, filter),
            "handoff.delivered"
            | "handoff.undelivered"
            | "handoff.superseded"
            | "session.start" => {
                let role = payload["role"].as_str().or(row.role.as_deref());
                let epoch = payload["role_epoch"]
                    .as_i64()
                    .filter(|&n| n > 0)
                    .or(row.role_epoch);
                let session = payload["session_id"].as_str().or(row.session_id.as_deref());
                tuple_matches(role, epoch, session, filter)
            }
            _ => tuple_matches(
                row.role.as_deref(),
                row.role_epoch,
                row.session_id.as_deref(),
                filter,
            ),
        };
        if !matched {
            return false;
        }
    }

    // 5. Layer filter via query-time central kind classification.
    if let Some(want_layer) = filter.level {
        let layers = if tail_hidden {
            vec![Layer::Project]
        } else {
            let id = EventIdentity {
                has_run: row.run_id.is_some(),
                has_iteration: effective_iter.is_some(),
                has_role_epoch: row.role.is_some() && row.role_epoch.is_some(),
                has_attempt: row.attempt_id.is_some(),
            };
            EventKind::from_wire(&row.kind).layers_for(id)
        };
        if !layers.contains(&want_layer) {
            return false;
        }
    }

    true
}

/// H13: `handoff.prepared` sender tuple `(role, from.role_epoch, from.session_id)` and receiver tuple
/// `(role, to.role_epoch, to.session_id)`; all active `(role, role_epoch, session_id)` filters must match
/// on the SAME tuple (never mixing `from.session_id` with `to.role_epoch`).
fn match_handoff_prepared(payload: &Value, filter: &TimelineFilter) -> bool {
    let role = payload["role"].as_str();
    let check_side = |side: &Value| -> bool {
        if !side.is_object() {
            return false;
        }
        let epoch = side["role_epoch"].as_i64().filter(|&n| n > 0);
        let session = side["session_id"].as_str().filter(|s| !s.is_empty());
        tuple_matches(role, epoch, session, filter)
    };
    check_side(&payload["from"]) || check_side(&payload["to"])
}

fn tuple_matches(
    role: Option<&str>,
    epoch: Option<i64>,
    session: Option<&str>,
    filter: &TimelineFilter,
) -> bool {
    if let Some(want_role) = &filter.role
        && role != Some(want_role.as_str())
    {
        return false;
    }
    if let Some(want_epoch) = filter.role_epoch
        && epoch != Some(want_epoch)
    {
        return false;
    }
    if let Some(want_session) = &filter.session_id
        && session != Some(want_session.as_str())
    {
        return false;
    }
    true
}

fn build_descriptor(
    row: &RawIndexRow,
    effective_iter: Option<String>,
    payload: &Value,
) -> BlockDescriptor {
    let block_id = payload["block_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("event:{}:{}:0", row.project_id, row.seq));

    let spec_id = payload["spec_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let candidate_id = payload["candidate_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let session_id = row.session_id.clone().or_else(|| {
        if matches!(
            row.kind.as_str(),
            "handoff.delivered" | "handoff.undelivered" | "handoff.superseded" | "session.start"
        ) {
            payload["session_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        }
    });

    let summary = public_summary(&row.kind, payload);
    let refs = extract_refs(
        payload,
        spec_id.as_deref(),
        candidate_id.as_deref(),
        row.attempt_id.as_deref(),
    );

    BlockDescriptor {
        block_id,
        seq: row.seq,
        kind: row.kind.clone(),
        run_id: row.run_id.clone(),
        iteration_id: effective_iter,
        role: row.role.clone(),
        attempt_id: row.attempt_id.clone(),
        session_id,
        spec_id,
        candidate_id,
        role_epoch: row.role_epoch,
        summary,
        refs,
    }
}

fn sanitise_public_text(raw: &str, max_bytes: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control() && *c != '\u{2028}' && *c != '\u{2029}')
        .collect();
    if cleaned.len() <= max_bytes {
        return cleaned;
    }
    let mut end = max_bytes;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

fn public_summary(kind: &str, payload: &Value) -> String {
    if EventKind::from_wire(kind).is_unknown() {
        return format!("UI_UNKNOWN_EVENT: {}", sanitise_public_text(kind, 128));
    }
    for key in [
        "summary", "text", "reason", "message", "goal", "state", "outcome", "activity",
    ] {
        if let Some(s) = payload
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return sanitise_public_text(s, MAX_SUMMARY_BYTES);
        }
    }
    if let Some(name) = payload
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return sanitise_public_text(&format!("{kind}: {name}"), MAX_SUMMARY_BYTES);
    }
    sanitise_public_text(kind, MAX_SUMMARY_BYTES)
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn extract_refs(
    payload: &Value,
    spec_id: Option<&str>,
    candidate_id: Option<&str>,
    attempt_id: Option<&str>,
) -> Vec<BlockRef> {
    let mut refs = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut push = |ref_type: &str,
                    id: &str,
                    sp: Option<&str>,
                    cand: Option<&str>,
                    att: Option<&str>,
                    sha: Option<&str>| {
        if id.is_empty() {
            return;
        }
        if !seen.insert((ref_type.to_owned(), id.to_owned())) {
            return;
        }
        refs.push(BlockRef {
            ref_type: ref_type.to_owned(),
            id: id.to_owned(),
            spec_id: sp.filter(|s| !s.is_empty()).map(str::to_owned),
            candidate_id: cand.filter(|s| !s.is_empty()).map(str::to_owned),
            attempt_id: att.filter(|s| !s.is_empty()).map(str::to_owned),
            sha256: sha.filter(|s| is_sha256_hex(s)).map(str::to_owned),
        });
    };

    if let Some(req) = payload["requirement_id"].as_str() {
        push("requirement", req, spec_id, candidate_id, attempt_id, None);
    }
    if let Some(arr) = payload["requirement_ids"].as_array() {
        for v in arr {
            if let Some(req) = v.as_str() {
                push("requirement", req, spec_id, candidate_id, attempt_id, None);
            }
        }
    }
    if let Some(issue) = payload["issue_id"].as_str() {
        push("issue", issue, spec_id, candidate_id, attempt_id, None);
    }
    if let Some(dec) = payload["decision_id"].as_str() {
        push("decision", dec, spec_id, candidate_id, attempt_id, None);
    }
    for key in ["git_commit", "commit"] {
        if let Some(commit) = payload[key].as_str() {
            push("commit", commit, spec_id, candidate_id, attempt_id, None);
        }
    }
    for key in ["evidence_id", "record_id"] {
        if let Some(ev) = payload[key].as_str() {
            push("evidence", ev, spec_id, candidate_id, attempt_id, None);
        }
    }
    if let Some(art_id) = payload["artifact_id"].as_str() {
        push(
            "artifact",
            art_id,
            spec_id,
            candidate_id,
            attempt_id,
            payload["sha256"].as_str(),
        );
    }
    for arr_key in ["artifacts", "refs"] {
        if let Some(arr) = payload[arr_key].as_array() {
            for item in arr {
                let id = item["artifact_id"]
                    .as_str()
                    .or_else(|| item["id"].as_str())
                    .or_else(|| item["path"].as_str());
                if let Some(id) = id {
                    push(
                        "artifact",
                        id,
                        spec_id,
                        candidate_id,
                        attempt_id,
                        item["sha256"].as_str(),
                    );
                }
            }
        }
    }
    refs
}

#[cfg(test)]
mod tests;
