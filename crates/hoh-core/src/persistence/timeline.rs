//! Typed project and run Timeline queries with query-time kind classification (CR-028 §2, REQ-064, REQ-013).

use super::pages::{Cursor, CursorError, QueryError, QueryStats, query_digest};
use super::query_sql::{StmtId, stmt};
use super::{PersistError, sqlite_error};
use crate::kinds::{EventIdentity, EventKind, Layer};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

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
    pub descending: bool,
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
    /// An accepted text whose `attempt_id` and `session_id` are the delivery's, not its own event's (S5B-F1).
    delivered: bool,
}

fn filter_digest(filter: &TimelineFilter) -> String {
    let mut query = json!({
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
    });
    // Keep previously issued ascending cursors valid, including explicit order=asc.
    if filter.descending {
        query["order"] = json!("desc");
    }
    query_digest(&query)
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
    let current_max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;

    // Explicitly named Run must exist (404 RUN_NOT_FOUND).
    if let Some(run_id) = &filter.run_id {
        let exists: bool =
            stats.registered_row(conn, StmtId::RunExists, params![run_id], |r| r.get(0))?;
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
    if !idx.index_ready {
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
    let attempt_run = validate_cross_run(conn, idx.generation, filter, &mut stats)?;
    let delivery_run = delivery_run(conn, filter, attempt_run, &mut stats)?;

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

    let mut window = SeqWindow {
        after: filter.after_seq.unwrap_or(0),
        through: filter.before_seq.map_or(h, |before| h.min(before - 1)),
        descending: filter.descending,
    };
    if let Some(pos) = cursor_seq {
        window.consume(pos);
    }
    if window.empty() {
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
            let iter_info: Option<(String, Option<i64>)> = stats.registered_row_optional(
                conn,
                StmtId::IterationRange,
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
    // The limit is at most 500; a continuation replaces decoding a 501st lookahead descriptor.
    let decode_cap = POST_DECODE_SCAN_CAP.max(filter.limit);
    let mut items: Vec<BlockDescriptor> = Vec::new();
    let mut body_bytes: usize = 2; // "[]"
    let mut cursor_pos: Option<i64> = None;
    let mut entries_visited: usize = 0;
    let mut post_decode_checked: usize = 0;
    let mut batch_win: usize = filter.limit.saturating_add(1).min(window_cap);

    while cursor_pos.is_none()
        && !window.empty()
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
            delivery_run.as_deref(),
            window.after,
            window.through,
            i64::try_from(take).unwrap_or(TIMELINE_WINDOW_ENTRIES as i64),
            &mut stats,
        )?;
        let batch_len = batch.len();
        if batch_len == 0 {
            break;
        }
        let last_seq = batch.last().map(|row| row.seq);
        let mut overflowed = false;
        for row in batch {
            entries_visited += 1;
            window.consume(row.seq);
            let Some(raw_payload) = row.payload_json.as_deref() else {
                continue;
            };

            let is_open_tail =
                row.raw_iteration_key.is_some() && row.close_seq.is_none_or(|c| c > h);
            let tail_hidden = if is_open_tail && let Some(r) = row.run_id.as_deref() {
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
                if post_decode_checked >= decode_cap && !window.empty() {
                    cursor_pos = Some(row.seq);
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

            if post_decode_checked >= decode_cap && !window.empty() {
                cursor_pos = Some(row.seq);
                overflowed = true;
                break;
            }
        }

        if overflowed {
            break;
        }
        // A short union means every branch exhausted its remaining range.
        if batch_len < take {
            break;
        }
        // A scan or decode cap can stop either direction before the remaining range is empty.
        // Continue at the last consumed seq, including rejected rows.
        if (entries_visited >= window_cap || post_decode_checked >= decode_cap) && !window.empty() {
            cursor_pos = last_seq;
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
) -> Result<Option<String>, QueryError> {
    let iter_run: Option<String> = match &filter.iteration_id {
        Some(iter_key) => {
            let from_ranges: Option<String> = stats.registered_row_optional(
                conn,
                StmtId::IterationRun,
                params![generation, iter_key],
                |r| r.get(0),
            )?;
            match from_ranges {
                Some(r) => Some(r),
                None => stats.registered_row_optional(
                    conn,
                    StmtId::LegacyIterationRun,
                    params![iter_key],
                    |r| r.get(0),
                )?,
            }
        }
        None => None,
    };

    let att_run: Option<String> = match &filter.attempt_id {
        Some(att_id) => {
            stats
                .registered_row_optional(conn, StmtId::AttemptRun, params![att_id], |r| r.get(0))?
        }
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
    Ok(att_run)
}

/// The Run whose accepted texts the Timeline of an Attempt or a session adds by their delivery (S5B-F1); `None` where
/// neither is named, or the one named is of no Run.
fn delivery_run(
    conn: &Connection,
    filter: &TimelineFilter,
    attempt_run: Option<String>,
    stats: &mut QueryStats,
) -> Result<Option<String>, QueryError> {
    if filter.attempt_id.is_some() {
        return Ok(attempt_run);
    }
    match (&filter.session_id, &filter.run_id) {
        (None, _) => Ok(None),
        (Some(_), Some(run)) => Ok(Some(run.clone())),
        (Some(session), None) => Ok(stats.registered_row_optional(
            conn,
            StmtId::SessionRun,
            params![session],
            |r| r.get(0),
        )?),
    }
}

/// SQL reads (after, through]. Move only the consumed edge so H still controls
/// iteration visibility. No H + 1 sentinel is needed, even at i64::MAX.
struct SeqWindow {
    after: i64,
    through: i64,
    descending: bool,
}

impl SeqWindow {
    fn consume(&mut self, seq: i64) {
        if self.descending {
            self.through = self.through.min(seq - 1);
        } else {
            self.after = self.after.max(seq);
        }
    }

    fn empty(&self) -> bool {
        self.after >= self.through
    }
}

/// Seek only the named identity's history (DC-S5d). H13 branches are exact-key windows,
/// each limited to win_limit. After a sorted union, only the first win_limit distinct seqs
/// are consumed. The common seq cursor is every branch's consumed frontier; prefetched
/// entries beyond it are re-read next time. Thus overlapping members neither skip nor repeat.
///
/// `delivery_run` adds the Run's accepted texts by their delivery (S5B-F1) as one more such window; a text without a
/// delivery that matches is an entry without a payload there, so an empty stretch still moves the frontier.
#[allow(clippy::too_many_arguments)]
fn fetch_window(
    conn: &Connection,
    generation: i64,
    filter: &TimelineFilter,
    h: i64,
    single_run_hidden: Option<bool>,
    delivery_run: Option<&str>,
    after_seq: i64,
    max_seq: i64,
    win_limit: i64,
    stats: &mut QueryStats,
) -> Result<Vec<RawIndexRow>, PersistError> {
    let mut args: Vec<SqlValue> = vec![
        generation.into(),
        after_seq.into(),
        max_seq.into(),
        generation.into(),
        filter.run_id.clone().into(),
        filter.attempt_id.clone().into(),
        filter.iteration_id.clone().into(),
        filter.role.clone().into(),
        filter.role_epoch.into(),
        filter.session_id.clone().into(),
        filter.level.map(|level| level.as_str().to_owned()).into(),
        single_run_hidden.map(i64::from).into(),
        h.into(),
        win_limit.into(),
    ];
    let ids: &[(StmtId, StmtId)] = if filter.attempt_id.is_some() {
        &[(StmtId::TimelineAttempt, StmtId::TimelineAttemptDesc)]
    } else if filter.iteration_id.is_some() {
        &[(StmtId::TimelineIteration, StmtId::TimelineIterationDesc)]
    } else if filter.run_id.is_some() {
        &[(StmtId::TimelineRun, StmtId::TimelineRunDesc)]
    } else if filter.session_id.is_some() {
        &[
            (StmtId::TimelineSession, StmtId::TimelineSessionDesc),
            (StmtId::TimelineH13Session, StmtId::TimelineH13SessionDesc),
            (
                StmtId::TimelineH13FromSession,
                StmtId::TimelineH13FromSessionDesc,
            ),
            (
                StmtId::TimelineH13ToSession,
                StmtId::TimelineH13ToSessionDesc,
            ),
        ]
    } else if filter.role.is_some() {
        &[(StmtId::TimelineRole, StmtId::TimelineRoleDesc)]
    } else if filter.role_epoch.is_some() {
        &[
            (StmtId::TimelineEpoch, StmtId::TimelineEpochDesc),
            (
                StmtId::TimelineH13FromEpoch,
                StmtId::TimelineH13FromEpochDesc,
            ),
            (StmtId::TimelineH13ToEpoch, StmtId::TimelineH13ToEpochDesc),
        ]
    } else {
        &[(StmtId::TimelineProject, StmtId::TimelineProjectDesc)]
    };
    let mut rows = Vec::new();
    let mut read = |id: StmtId, args: &[SqlValue], delivered: bool| -> Result<(), PersistError> {
        let mut statement = stmt(conn, id)?;
        let branch = statement
            .query_map(params_from_iter(args.iter()), |row| {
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
                    delivered,
                })
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&statement);
        rows.extend(branch);
        Ok(())
    };
    for &(asc, desc) in ids {
        read(if filter.descending { desc } else { asc }, &args, false)?;
    }
    if let Some(run) = delivery_run {
        args.push(run.to_owned().into());
        let id = if filter.descending {
            StmtId::DeliveredInputsDesc
        } else {
            StmtId::DeliveredInputs
        };
        read(id, &args, true)?;
        // The branch reads one input past each edge of the window: its message can be on the other side.
        rows.retain(|r| r.seq > after_seq && r.seq <= max_seq);
    }
    // Of two entries of one event the one with its payload counts: a Run's window has a delivered text without it.
    rows.sort_unstable_by_key(|r| (r.seq, r.payload_json.is_none()));
    rows.dedup_by_key(|r| r.seq);
    if filter.descending {
        rows.reverse();
    }
    rows.truncate(win_limit as usize);
    Ok(rows)
}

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

    // 4. Role / role_epoch / session_id filter with shared H13 handoff tuple semantics (CR-028 lines 408-410, M4T03S5-952).
    let has_identity_filter =
        filter.role.is_some() || filter.role_epoch.is_some() || filter.session_id.is_some();
    if has_identity_filter {
        let matched = match super::ui::h13_membership(&row.kind, payload) {
            super::ui::H13Membership::Prepared { from, to } => [from, to]
                .into_iter()
                .flatten()
                .any(|t| tuple_matches(t.role, t.epoch, t.session, filter)),
            super::ui::H13Membership::Single(t) => tuple_matches(
                t.role.or(row.role.as_deref()),
                t.epoch.or(row.role_epoch),
                t.session.or(row.session_id.as_deref()),
                filter,
            ),
            super::ui::H13Membership::None => tuple_matches(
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
        row.attempt_id.as_deref().filter(|_| !row.delivered),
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
    // CR-065: a cut text ends with `…` inside the bound, so the reader sees that there was more.
    const MARK: &str = "…";
    let mut end = max_bytes.saturating_sub(MARK.len());
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{MARK}", &cleaned[..end])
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
