//! CR-062: lossless protocol Event pages. Run and project (NULL Run) are
//! disjoint scopes. The page and its continuation use one SQLite snapshot.

use super::commands::{EventRow, sse_event_json};
use super::pages::{Cursor, QueryError, QueryStats, query_digest};
use super::query_sql::{StmtId, stmt};
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, Params, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MAX_PAGE_BYTES: usize = 256 * 1024;

#[derive(Debug)]
pub struct EventFilter {
    /// The serving host's project, supplied by the host, never by a query parameter.
    pub project_id: String,
    pub run_id: Option<String>,
    pub attempt_id: Option<String>,
    pub kinds: Option<String>,
    pub descending: bool,
    pub after_seq: Option<i64>,
    pub before_seq: Option<i64>,
    pub watermark: Option<i64>,
    pub limit: usize,
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EventPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
    pub watermark: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oversize: Option<bool>,
}

fn invalid(param: &'static str, message: impl ToString) -> QueryError {
    QueryError::Invalid {
        param,
        message: message.to_string(),
    }
}

pub(super) fn query(conn: &Connection, filter: &EventFilter) -> Result<EventPage, QueryError> {
    if !(1..=500).contains(&filter.limit) {
        return Err(invalid("limit", "limit must be between 1 and 500"));
    }
    for (key, value) in [
        ("after_seq", filter.after_seq),
        ("before_seq", filter.before_seq),
        ("watermark", filter.watermark),
    ] {
        if value.is_some_and(|n| n < 0) {
            return Err(invalid(key, format!("{key} must be non-negative")));
        }
    }
    if filter.attempt_id.is_some()
        && (filter.run_id.is_none() || filter.attempt_id.as_deref() == Some(""))
    {
        return Err(invalid(
            "attempt_id",
            "expected a non-empty Attempt on a Run",
        ));
    }
    if filter
        .kinds
        .as_deref()
        .is_some_and(|s| s.split(',').any(str::is_empty))
    {
        return Err(invalid(
            "kinds",
            "expected a non-empty list of non-empty event kinds",
        ));
    }
    let tx = conn.unchecked_transaction().map_err(sqlite_error)?;
    query_in_tx(&tx, filter)
}

pub(super) fn query_in_tx(
    conn: &Connection,
    filter: &EventFilter,
) -> Result<EventPage, QueryError> {
    let in_tx = !conn.is_autocommit();
    debug_assert!(
        in_tx,
        "event_page::query_in_tx requires an active read transaction"
    );
    if !in_tx {
        return Err(QueryError::Store(PersistError::IntegrityViolation(
            "event_page::query_in_tx requires an active read transaction".into(),
        )));
    }
    let mut stats = QueryStats::default();
    let max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;
    let route = if let Some(run) = &filter.run_id {
        let exists: bool = stats.registered_row(conn, StmtId::RunExists, [run], |r| r.get(0))?;
        if !exists {
            return Err(QueryError::RunNotFound(run.clone()));
        }
        if let Some(attempt) = &filter.attempt_id {
            let owner: Option<String> =
                stats.registered_row_optional(conn, StmtId::AttemptRun, [attempt], |r| r.get(0))?;
            if owner.as_ref().is_some_and(|id| id != run) {
                return Err(invalid("attempt_id", "attempt_id belongs to another run"));
            }
        }
        "run_events"
    } else {
        "project_events"
    };
    let digest = query_digest(&json!({
        "project_id": filter.project_id,
        "attempt_id": filter.attempt_id, "kinds": filter.kinds,
        "descending": filter.descending, "limit": filter.limit,
        "after_seq": filter.after_seq, "before_seq": filter.before_seq,
    }));
    let mut after = filter.after_seq.unwrap_or(0);
    let mut through = filter.before_seq.map_or(max, |n| n - 1);
    let cursor = filter
        .cursor
        .as_deref()
        .map(Cursor::decode)
        .transpose()
        .map_err(|e| invalid("cursor", e))?;
    let h = if let Some(c) = &cursor {
        c.verify_binding(route, filter.run_id.as_deref(), &digest, filter.watermark)
            .map_err(|e| invalid("cursor", e))?;
        let seq: i64 = c
            .position
            .parse()
            .map_err(|_| invalid("cursor", "invalid position"))?;
        if c.h > max || seq <= after || seq > through.min(c.h) {
            return Err(invalid("cursor", "cursor outside the committed window"));
        }
        if filter.descending {
            through = seq - 1;
        } else {
            after = seq;
        }
        c.h
    } else {
        filter.watermark.unwrap_or(max)
    };
    if h > max {
        return Err(invalid("watermark", "watermark exceeds committed history"));
    }
    let idx = super::ui::status_counted(conn, &mut stats)?;
    if !idx.index_ready || idx.indexed_through < h {
        return Err(QueryError::IndexRebuilding);
    }
    if let Some(c) = cursor
        && c.verify_generation(idx.generation).is_err()
    {
        return Err(QueryError::CursorExpired {
            snapshot_watermark: max,
            message: "index generation changed; resnapshot from snapshot_watermark".into(),
        });
    }

    let positions = positions(conn, filter, idx.generation, after, through.min(h))?;
    let continuation = Cursor {
        route: route.into(),
        run: filter.run_id.clone(),
        query_digest: digest,
        h,
        generation: idx.generation,
        position: String::new(),
    };
    pack(conn, &positions, filter.limit, continuation)
}

fn seek(conn: &Connection, id: StmtId, args: impl Params) -> Result<Vec<i64>, PersistError> {
    let mut statement = stmt(conn, id)?;
    statement
        .query_map(args, |r| r.get(0))
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)
}

/// Each branch supplies at most limit + 1 positions, never bodies. Anything
/// beyond its prefix also lies beyond the prefix of their ordered union.
/// Keep one extra position to distinguish a full last page from a continuation.
fn positions(
    conn: &Connection,
    f: &EventFilter,
    generation: i64,
    after: i64,
    through: i64,
) -> Result<Vec<i64>, PersistError> {
    if after >= through {
        return Ok(Vec::new());
    }
    let cap = f.limit + 1;
    let sql_limit = cap as i64; // Validated above, at most 501.
    let direction = |asc, desc| if f.descending { desc } else { asc };
    let Some(kinds) = &f.kinds else {
        return if let Some(attempt) = &f.attempt_id {
            seek(
                conn,
                direction(StmtId::EventAttempt, StmtId::EventAttemptDesc),
                params![attempt, generation, after, through, sql_limit, f.run_id],
            )
        } else {
            seek(
                conn,
                direction(StmtId::EventScope, StmtId::EventScopeDesc),
                params![f.run_id, generation, after, through, sql_limit],
            )
        };
    };
    let mut merged = BTreeSet::new();
    for kind in kinds.split(',').collect::<BTreeSet<_>>() {
        let branch = if let Some(attempt) = &f.attempt_id {
            seek(
                conn,
                direction(StmtId::EventAttemptKind, StmtId::EventAttemptKindDesc),
                params![
                    f.run_id, kind, after, through, sql_limit, generation, attempt
                ],
            )?
        } else {
            seek(
                conn,
                direction(StmtId::EventKind, StmtId::EventKindDesc),
                params![f.run_id, kind, after, through, sql_limit],
            )?
        };
        for seq in branch {
            merged.insert(seq);
            if merged.len() > cap {
                if f.descending {
                    merged.pop_first();
                } else {
                    merged.pop_last();
                }
            }
        }
    }
    let mut result: Vec<_> = merged.into_iter().collect();
    if f.descending {
        result.reverse();
    }
    Ok(result)
}

fn event(conn: &Connection, seq: i64, run: Option<&str>) -> Result<Value, PersistError> {
    let (project_id, event_id, run_id, kind, raw, created_at) = stmt(conn, StmtId::EventBySeq)?
        .query_row(params![seq, run], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
                r.get(5)?,
            ))
        })
        .map_err(sqlite_error)?;
    let payload = serde_json::from_str(&raw).map_err(|e| {
        PersistError::IntegrityViolation(format!("event {seq} has an unreadable payload: {e}"))
    })?;
    Ok(sse_event_json(&EventRow {
        seq,
        project_id,
        event_id,
        run_id,
        kind,
        payload,
        created_at,
    }))
}

fn json_bytes(value: &impl Serialize) -> Result<usize, PersistError> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|e| PersistError::IntegrityViolation(format!("cannot serialize EventPage: {e}")))
}

fn pack(
    conn: &Connection,
    positions: &[i64],
    limit: usize,
    mut continuation: Cursor,
) -> Result<EventPage, QueryError> {
    let mut page = EventPage {
        items: Vec::new(),
        next_cursor: None,
        watermark: continuation.h,
        oversize: None,
    };
    // Start with the exact envelope of a terminal page. Ending the history
    // can save more cursor bytes than the last Event costs.
    let mut bytes = json_bytes(&page)?;
    let mut sizes = Vec::new();
    for &seq in positions.iter().take(limit) {
        let item = event(conn, seq, continuation.run.as_deref())?;
        let added = json_bytes(&item)? + usize::from(!page.items.is_empty());
        if !page.items.is_empty() && bytes + added > MAX_PAGE_BYTES {
            break;
        }
        bytes += added;
        sizes.push(added);
        page.items.push(item);
        if bytes >= MAX_PAGE_BYTES {
            break;
        }
    }
    // Charge the actual cursor of the last retained item. Recompute it on
    // each removal; dropped suffixes are re-read from the exclusive seek.
    while !page.items.is_empty() {
        let n = page.items.len();
        let mut total = bytes;
        if n < positions.len() {
            continuation.position = positions[n - 1].to_string();
            page.next_cursor = Some(continuation.encode());
            total = bytes - "null".len() + json_bytes(&page.next_cursor)?;
        }
        if total <= MAX_PAGE_BYTES {
            break;
        }
        if n == 1 {
            page.oversize = Some(true);
            break;
        }
        bytes -= sizes[n - 1];
        page.items.pop();
    }
    Ok(page)
}
