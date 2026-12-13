//! Rebuildable event identities. The engineering iteration counter and Task ownership are never changed here.
use super::query_sql::read_sql::RouteSql;
use super::query_sql::{StmtId, stmt};
use super::read_handle::RouteReads;
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

#[cfg(test)]
pub(super) mod audit;
mod backfill;
mod baseline;
#[cfg(test)]
mod cr046;
#[cfg(test)]
mod producers;
mod reducer;
mod stream;

// The actor reads this only after the source transaction has rolled back. Keeping the
// notification outside SQLite is necessary: a row written inside that transaction rolls back too.
pub(super) type LiveIndexFailure = (Option<String>, String);

thread_local! {
    static LIVE_FAILURE: std::cell::RefCell<Option<LiveIndexFailure>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn take_live_failure() -> Option<LiveIndexFailure> {
    LIVE_FAILURE.with(|failure| failure.borrow_mut().take())
}

pub(super) fn recover_live_failure(
    conn: &mut Connection,
    error: &LiveIndexFailure,
    ctx: &super::writer::Ctx<'_>,
) -> Result<UiIndexStatus, PersistError> {
    let tx = super::writer::begin(conn, ctx)?;
    let latest = status(&tx)?;
    let active = status_counted(&tx, &mut super::pages::QueryStats::default())?;
    if active.index_ready {
        stmt(&tx, StmtId::GenerationInvalidate)?
            .execute([active.generation])
            .map_err(sqlite_error)?;
    }
    if latest.index_ready || latest.generation == 0 {
        let max: i64 = stmt(&tx, StmtId::Watermark)?
            .query_row([], |r| r.get(0))
            .map_err(sqlite_error)?;
        begin_new_generation(&tx, latest.generation, max)?;
    }
    let state = status(&tx)?;
    let event_id = format!("ui-index/{}/live-failure", state.generation);
    let recorded = stmt(&tx, StmtId::SourceEventById)?
        .query_row([&event_id], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(sqlite_error)?
        .is_some();
    if !recorded && let Some(project) = error.0.as_ref() {
        super::writer::insert_event(
            &tx,
            &super::writer::NewEvent {
                intent: super::writer::Intent::Record,
                project_id: project.clone(),
                run_id: None,
                event_id,
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: serde_json::json!({"reason":"ui_live_projection_failed","generation":state.generation,"detail":error.1}),
            },
        )?;
    }
    super::writer::commit(tx, ctx)?;
    status(conn)
}

pub(super) fn inserted(
    conn: &Connection,
    seq: i64,
    run: Option<&str>,
    kind: &str,
    payload: &Value,
) -> Result<(), PersistError> {
    let result = insert_live(conn, seq, run, kind, payload);
    if let Err(error) = &result {
        let captured = stmt(conn, StmtId::LiveFailureProject).and_then(|mut found| {
            found
                .query_row([seq], |r| r.get::<_, String>(0))
                .optional()
                .map_err(sqlite_error)
        });
        let (project, detail) = match captured {
            Ok(project) => (project, error.to_string()),
            Err(probe) => (
                None,
                format!("{error}; failed to capture source project: {probe}"),
            ),
        };
        LIVE_FAILURE.with(|failure| *failure.borrow_mut() = Some((project, detail)));
    }
    result
}

fn insert_live(
    conn: &Connection,
    seq: i64,
    run: Option<&str>,
    kind: &str,
    payload: &Value,
) -> Result<(), PersistError> {
    // Production opens the newest migration (005) before it writes. A migration test may write
    // on an older schema. The probe asks whether the 004 structure is in place: 003 creates
    // ui_index_generations and 004 restructures it. On databases the Persistence sequence
    // migrated it agrees with the old sqlite_master probe except at 003, where the old probe
    // answered yes and this one answers no (CR046I-102).
    let exists: bool = stmt(conn, StmtId::UiIndexSchemaReady)?
        .query_row([], |r| r.get(0))
        .map_err(sqlite_error)?;
    if !exists {
        return Ok(());
    }
    if status(conn)?.generation == 0 {
        super::writer::write_stmt(
            &mut *stmt(conn, StmtId::GenerationCreate)?,
            params![1, seq, seq == 1],
        )?;
    }
    // A building generation is never a live target, even while it is the newest generation.
    let active = status_counted(conn, &mut super::pages::QueryStats::default())?;
    if active.index_ready {
        if kind == "iteration.completed"
            && let Some(run) = run
        {
            let (expected, _) = iteration_bounds(conn, active.generation, run)?;
            if payload["iteration"].as_i64() != Some(expected) {
                // CR-028: a missing authoritative close is a distinct domain condition.
                // Keep the engineering event, diagnose it and refuse a complete index.
                // SQL errors in any of these operations still propagate and roll back.
                let changed = super::writer::write_stmt(
                    &mut *stmt(conn, StmtId::LiveBoundaryInvalidate)?,
                    params![active.generation],
                )?;
                exact_one(changed, "invalidate iteration boundary")?;
                diagnose(
                    conn,
                    active.generation,
                    seq,
                    &format!("UI iteration boundary at {seq}: expected {expected}"),
                )?;
                return Ok(());
            }
        }
        let diagnostic = try_index(conn, active.generation, seq, run, kind, payload)?;
        let changed = super::writer::write_stmt(
            &mut *stmt(conn, StmtId::LiveGenerationAdvance)?,
            params![active.generation, seq],
        )?;
        exact_one(changed, "LiveGenerationAdvance")?;
        if let Some(reason) = diagnostic {
            diagnose(conn, active.generation, seq, &reason)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn index_event(
    conn: &Connection,
    generation: i64,
    seq: i64,
    run: Option<&str>,
    kind: &str,
    payload: &Value,
) -> Result<(), PersistError> {
    validate(kind, payload)?;
    index_base(conn, generation, seq, run, kind, payload, true)
}

/// The next iteration number of `run` and the start of its range: the highest closed range's
/// number + 1 and close_seq, or (1, 0) before the first close. CR046I-101: one end-point read of
/// the primary key. It equals max(number) + 1 and max(close_seq) because `index_base` closes only
/// range K+1, so closed ranges are 1..K with rising close_seq and K+1 is the only open one
/// (`cr046i_101_writer_keeps_iteration_ranges_in_number_order`).
fn iteration_bounds(
    conn: &Connection,
    generation: i64,
    run: &str,
) -> Result<(i64, i64), PersistError> {
    Ok(stmt(conn, StmtId::IterationBounds)?
        .query_row(params![generation, run], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sqlite_error)?
        .unwrap_or((1, 0)))
}

fn index_base(
    conn: &Connection,
    generation: i64,
    seq: i64,
    run: Option<&str>,
    kind: &str,
    payload: &Value,
    effective: bool,
) -> Result<(), PersistError> {
    let iteration = if let Some(run) = run {
        let (number, start) = iteration_bounds(conn, generation, run)?;
        let key = child_id(run, &format!("iteration/{number}"));
        super::writer::write_stmt(
            &mut *stmt(conn, StmtId::IterationRangeInsert)?,
            params![generation, run, number, key, start],
        )?;
        if kind == "iteration.completed" {
            if payload["iteration"].as_i64() != Some(number) {
                return Err(PersistError::IntegrityViolation(format!(
                    "UI iteration boundary at {seq}: expected {number}"
                )));
            }
            super::writer::write_stmt(
                &mut *stmt(conn, StmtId::IterationRangeClose)?,
                params![seq, generation, run, number],
            )?;
        }
        Some(key)
    } else {
        None
    };
    let attempt = payload["attempt_id"].as_str();
    // Only immutable attempt-creation facts (task role, attempt role_epoch) are joined here;
    // mutable attempts.session_id (updated via COALESCE in move_attempt) is never read so online
    // indexing and forced rebuild produce identical rows field by field (M4T09R-002).
    let facts: Option<(String, Option<i64>)> = if let Some(id) = attempt {
        stmt(conn, StmtId::AttemptRoleFacts)?
            .query_row(params![id, run], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(sqlite_error)?
    } else {
        None
    };
    let role = payload["role"]
        .as_str()
        .or(payload["target_role"].as_str())
        .or_else(|| facts.as_ref().map(|f| f.0.as_str()));
    let epoch = payload["role_epoch"]
        .as_i64()
        .or_else(|| facts.as_ref().and_then(|f| f.1))
        .filter(|n| *n > 0);
    let named = payload["session_id"].as_str();
    let session: Option<String> = if let Some(id) = named {
        stmt(conn, StmtId::SessionKnown)?
            .query_row([id], |r| r.get(0))
            .optional()
            .map_err(sqlite_error)?
    } else {
        None
    };
    let h13 = h13_members(kind, payload);
    super::writer::write_stmt(
        &mut *super::query_sql::stmt(conn, super::query_sql::StmtId::ProjectionInsert)?,
        params![
            generation,
            seq,
            run,
            iteration,
            attempt.filter(|_| facts.is_some()),
            role,
            epoch,
            session,
            payload["input_id"].as_str().filter(|s| !s.is_empty()),
            payload["task_id"].as_str().filter(|s| !s.is_empty()),
            payload["candidate_id"].as_str().filter(|s| !s.is_empty()),
            kind,
            effective,
            h13.session,
            h13.from_session,
            h13.to_session,
            h13.from_epoch,
            h13.to_epoch
        ],
    )?;
    Ok(())
}

/// One H13 membership tuple `(role, role_epoch, session_id)` extracted from a handoff or
/// `session.start` payload (CR-028 H13, M4T03S5-952). Shared between write-side seek columns
/// (`ui::index_base`) and read-side timeline residual filtering (`timeline::matches_filters`) so
/// the two sides cannot drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct H13Tuple<'a> {
    pub role: Option<&'a str>,
    pub epoch: Option<i64>,
    pub session: Option<&'a str>,
}

/// All H13 membership tuples carried by one event payload (M4T03S5-952).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum H13Membership<'a> {
    /// `handoff.prepared`: independent sender (`from`) and receiver (`to`) tuples; a side is
    /// `Some` only when `payload[side]` is a JSON object.
    Prepared {
        from: Option<H13Tuple<'a>>,
        to: Option<H13Tuple<'a>>,
    },
    /// `handoff.delivered` / `handoff.undelivered` / `handoff.superseded` / `session.start`:
    /// single payload-derived tuple (raw unregistered `session_id` preserved).
    Single(H13Tuple<'a>),
    /// Non-H13 event: use the standard `ui_event_index` identity columns.
    None,
}

pub(super) fn h13_membership<'a>(kind: &str, payload: &'a Value) -> H13Membership<'a> {
    match kind {
        "handoff.prepared" => {
            let role = payload["role"].as_str();
            let side = |key: &str| {
                let value = &payload[key];
                value.is_object().then(|| H13Tuple {
                    role,
                    epoch: value["role_epoch"].as_i64().filter(|&e| e > 0),
                    session: value["session_id"].as_str().filter(|s| !s.is_empty()),
                })
            };
            H13Membership::Prepared {
                from: side("from"),
                to: side("to"),
            }
        }
        "handoff.delivered" | "handoff.undelivered" | "handoff.superseded" | "session.start" => {
            H13Membership::Single(H13Tuple {
                role: payload["role"].as_str(),
                epoch: payload["role_epoch"].as_i64().filter(|&e| e > 0),
                session: payload["session_id"].as_str(),
            })
        }
        _ => H13Membership::None,
    }
}

/// Exact H13 member facts. Session keys need not have a registered sessions row;
/// they are source identities, not foreign keys and never imply an Attempt.
#[derive(Debug, PartialEq, Eq)]
struct H13Members<'a> {
    session: Option<&'a str>,
    from_session: Option<&'a str>,
    to_session: Option<&'a str>,
    from_epoch: Option<i64>,
    to_epoch: Option<i64>,
}

fn h13_members<'a>(kind: &str, payload: &'a Value) -> H13Members<'a> {
    match h13_membership(kind, payload) {
        H13Membership::Prepared { from, to } => H13Members {
            session: None,
            from_session: from.and_then(|t| t.session),
            to_session: to.and_then(|t| t.session),
            from_epoch: from.and_then(|t| t.epoch),
            to_epoch: to.and_then(|t| t.epoch),
        },
        H13Membership::Single(t) => H13Members {
            session: t.session,
            from_session: None,
            to_session: None,
            from_epoch: None,
            to_epoch: None,
        },
        H13Membership::None => H13Members {
            session: None,
            from_session: None,
            to_session: None,
            from_epoch: None,
            to_epoch: None,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UiIdentity {
    pub seq: i64,
    pub run_id: Option<String>,
    pub iteration_key: Option<String>,
    pub attempt_id: Option<String>,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub session_id: Option<String>,
}

pub(super) fn at(
    conn: &Connection,
    run: &str,
    watermark: i64,
) -> Result<Vec<UiIdentity>, PersistError> {
    let tx = conn.unchecked_transaction().map_err(sqlite_error)?;
    let state = status_counted(&tx, &mut super::pages::QueryStats::default())?;
    if !state.index_ready || state.indexed_through < watermark {
        return Err(PersistError::Busy("index_rebuilding".into()));
    }
    let hidden = tail_hidden(&tx, run, watermark)?;
    let rows=tx.prepare("SELECT i.seq,i.run_id,CASE WHEN ?3 AND (r.close_seq IS NULL OR r.close_seq>?2) THEN NULL ELSE i.iteration_key END,i.attempt_id,i.role,i.role_epoch,i.session_id FROM ui_event_index i LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key WHERE i.generation=?4 AND i.run_id=?1 AND i.seq<=?2 ORDER BY i.seq").map_err(sqlite_error)?
        .query_map(params![run,watermark,hidden,state.generation],|r|Ok(UiIdentity{seq:r.get(0)?,run_id:r.get(1)?,iteration_key:r.get(2)?,attempt_id:r.get(3)?,role:r.get(4)?,role_epoch:r.get(5)?,session_id:r.get(6)?})).map_err(sqlite_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(sqlite_error)?;
    // A read snapshot needs no commit and invokes none of the writer lifecycle hooks.
    drop(tx);
    Ok(rows)
}

#[cfg(test)]
mod tests;

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UiIndexStatus {
    pub generation: i64,
    pub indexed_through: i64,
    pub target_watermark: i64,
    pub index_ready: bool,
    pub pending_seq: Option<i64>,
    pub pending_key: Option<String>,
}
impl UiIndexStatus {
    /// Durable progress includes the exact sub-checkpoint bytes, not only the source-event seq.
    pub fn progress_key(&self) -> (i64, i64, Option<i64>, Option<String>) {
        (
            self.generation,
            self.indexed_through,
            self.pending_seq,
            self.pending_key.clone(),
        )
    }
}

/// The latest build, for the Host supervisor. It may differ from the serving generation.
pub(super) fn status(conn: &Connection) -> Result<UiIndexStatus, PersistError> {
    stmt(conn, StmtId::BuildStatus)?
        .query_row([], |r| {
            Ok(UiIndexStatus {
                generation: r.get(0)?,
                indexed_through: r.get(1)?,
                target_watermark: r.get(2)?,
                index_ready: r.get::<_, bool>(3)? && r.get::<_, i64>(4)? == 5,
                pending_seq: r.get(5)?,
                pending_key: r.get(6)?,
            })
        })
        .optional()
        .map_err(sqlite_error)
        .map(Option::unwrap_or_default)
}

/// Only an active, ready v5 generation is a reader's snapshot source.
pub(super) fn status_counted(
    db: &dyn RouteReads,
    stats: &mut super::pages::QueryStats,
) -> Result<UiIndexStatus, PersistError> {
    stats
        .read_row_optional(db, RouteSql::ServingGeneration, [], |r| {
            Ok(UiIndexStatus {
                generation: r.get(0)?,
                indexed_through: r.get(1)?,
                target_watermark: r.get(2)?,
                index_ready: r.get(3)?,
                pending_seq: None,
                pending_key: None,
            })
        })
        .map(Option::unwrap_or_default)
}

pub(super) fn serving_at(conn: &Connection, h: i64) -> Result<UiIndexStatus, PersistError> {
    if conn.is_autocommit() {
        return Err(PersistError::IntegrityViolation(
            "UI serving status requires the caller's read transaction".into(),
        ));
    }
    let mut stats = super::pages::QueryStats::default();
    let max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;
    if h < 0 || h > max {
        return Err(PersistError::IntegrityViolation(
            "UI serving watermark is outside the read snapshot".into(),
        ));
    }
    let mut serving = status_counted(conn, &mut stats)?;
    serving.index_ready &= serving.indexed_through >= h;
    Ok(serving)
}

fn exact_one(changed: usize, operation: &str) -> Result<(), PersistError> {
    if changed == 1 {
        Ok(())
    } else {
        Err(PersistError::IntegrityViolation(format!(
            "UI {operation} affected {changed} rows, expected exactly one"
        )))
    }
}

fn activate(conn: &Connection, generation: i64, watermark: i64) -> Result<(), PersistError> {
    stmt(conn, StmtId::GenerationDeactivate)?
        .execute([])
        .map_err(sqlite_error)?;
    let changed = stmt(conn, StmtId::GenerationReady)?
        .execute(params![generation, watermark])
        .map_err(sqlite_error)?;
    exact_one(changed, "GenerationReady")
}

pub(super) fn backfill(
    conn: &mut Connection,
    ctx: &super::writer::Ctx<'_>,
) -> Result<UiIndexStatus, PersistError> {
    // A healthy index needs an integrity read, not an empty write transaction. In particular,
    // starting the background observer must not acquire a write lock or consume a command's write hooks.
    // Startup integrity cost is O(N) in `indexed_through` (see `has_holes`, M4T03S5-805).
    let current = status(conn)?;
    if current.index_ready {
        let max: i64 = stmt(conn, StmtId::Watermark)?
            .query_row([], |r| r.get(0))
            .map_err(sqlite_error)?;
        let holes = has_holes(conn, current.generation, current.indexed_through)?;
        if current.indexed_through == max
            && !holes
            && missing_boundary(conn, current.generation)?.is_none()
        {
            return Ok(current);
        }
    }
    let tx = super::writer::begin(conn, ctx)?;
    let changes_before = tx.total_changes();
    let max: i64 = stmt(&tx, StmtId::Watermark)?
        .query_row([], |r| r.get(0))
        .map_err(sqlite_error)?;
    if status(&tx)?.generation == 0 {
        stmt(&tx, StmtId::GenerationCreate)?
            .execute(params![1, max, false])
            .map_err(sqlite_error)?;
    }
    let mut state = status(&tx)?;
    // A damaged active generation must stop serving, whereas an explicitly requested
    // later v4 rebuild retains its healthy predecessor until the final atomic switch.
    if state.index_ready {
        // M4T03S5-804 / LOW20-R-104: a ready, hole-free, caught-up generation that only fails
        // `missing_boundary` because the authoritative `iteration.completed` event is genuinely
        // absent takes `complete_boundaries` directly (invalidate + one diagnostic) instead of
        // rebuilding. If the authoritative close event IS present, only the derived `close_seq`
        // was damaged, so fall through and rebuild a new generation.
        if state.indexed_through == max
            && !has_holes(&tx, state.generation, state.indexed_through)?
            && let Some((_, run, number)) = missing_boundary(&tx, state.generation)?
            && !has_authoritative_close(&tx, &run, number)?
        {
            complete_boundaries(&tx, state.generation)?;
            super::writer::commit(tx, ctx)?;
            return status(conn);
        }
        stmt(&tx, StmtId::GenerationInvalidate)?
            .execute([state.generation])
            .map_err(sqlite_error)?;
        begin_new_generation(&tx, state.generation, max)?;
        state = status(&tx)?;
    }
    let batch = backfill::run(&tx, &state, max)?;
    let through = batch.through;
    let boundaries = if batch.pending_seq.is_none() && through == max {
        complete_boundaries(&tx, state.generation)?
    } else {
        true
    };
    // The boundary check and malformed-event diagnostic may have appended events in this batch.
    let watermark: i64 = stmt(&tx, StmtId::Watermark)?
        .query_row([], |r| r.get(0))
        .map_err(sqlite_error)?;
    let changed = stmt(&tx, StmtId::GenerationAdvance)?
        .execute(params![
            state.generation,
            through,
            watermark,
            batch.pending_seq,
            batch.pending_key,
            state.indexed_through,
            state.pending_seq,
            state.pending_key
        ])
        .map_err(sqlite_error)?;
    exact_one(changed, "GenerationAdvance")?;
    if boundaries && through == watermark && batch.pending_seq.is_none() {
        activate(&tx, state.generation, watermark)?;
    }
    if tx.total_changes() - changes_before > 500
        || batch.stats.input + batch.stats.carried > 1 << 20
    {
        return Err(PersistError::IntegrityViolation(
            "UI sub-batch exceeded row/input budget".into(),
        ));
    }
    #[cfg(test)]
    backfill::record_stats(backfill::Stats {
        rows: tx.total_changes() - changes_before,
        ..batch.stats
    });
    super::writer::commit(tx, ctx)?;
    status(conn)
}

/// Start a fresh index generation in the caller's write transaction (shared by production hole repair
/// and debug rebuild triggers, CR-028 §2).
fn begin_new_generation(conn: &Connection, current_gen: i64, max: i64) -> Result<(), PersistError> {
    let next = current_gen
        .checked_add(1)
        .ok_or_else(|| PersistError::IntegrityViolation("UI generation overflow".into()))?;
    stmt(conn, StmtId::GenerationCreate)?
        .execute(params![next, max, false])
        .map_err(sqlite_error)?;
    Ok(())
}

/// Trigger a new index generation and optionally backfill to completion using the exact production
/// `backfill` function (CR-028 §2 debug rebuild hook).
#[cfg(debug_assertions)]
pub(super) fn debug_rebuild(
    conn: &mut Connection,
    finish: bool,
    ctx: &super::writer::Ctx<'_>,
) -> Result<UiIndexStatus, PersistError> {
    let tx = super::writer::begin(conn, ctx)?;
    let max: i64 = tx
        .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    let current = status(&tx)?;
    begin_new_generation(&tx, current.generation, max)?;
    super::writer::commit(tx, ctx)?;
    if !finish {
        return status(conn);
    }
    let mut state = backfill(conn, ctx)?;
    while !state.index_ready && state.indexed_through < state.target_watermark {
        let prev = state.progress_key();
        state = backfill(conn, ctx)?;
        if state.progress_key() == prev {
            break;
        }
    }
    Ok(state)
}

/// One-shot startup integrity hole check (M4T03S5-805):
///
/// - **When it runs**: once per Host startup on the single `hoh-db-writer` thread (when the index
///   worker's initial `first = true` probe calls `ui_backfill()` on an already-ready generation),
///   and on direct `Store::ui_backfill()` calls; never on live event commits or HTTP reads.
/// - **Exact cost**: read-only (no write lock or command hook consumed), scanning `events.seq <=
///   indexed_through` in PK order and probing `ui_event_index(generation, seq)` for each row —
///   `O(N)` in `indexed_through` (short-circuiting on the first missing row; visiting all `N` rows
///   on a healthy store). Coupled with `missing_boundary` (`O(|iterations|)`), this one-shot read
///   runs on the writer thread during startup and is not O(1)-bounded at 1M events.
/// - **What is covered**: detects any missing `ui_event_index` row for `seq <= indexed_through`
///   and (with `missing_boundary`) any closed `iterations` row missing its `ui_iteration_ranges`
///   close; **not covered**: column-level corruption of existing derived rows (requires explicit
///   rebuild).
fn has_holes(
    conn: &Connection,
    generation: i64,
    indexed_through: i64,
) -> Result<bool, PersistError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events e LEFT JOIN ui_event_index i ON i.seq=e.seq AND i.generation=?1 WHERE e.seq<=?2 AND i.seq IS NULL)",
        params![generation, indexed_through],
        |r| r.get(0),
    )
    .map_err(sqlite_error)
}

// Engineering rows are only a corruption check, never the source of an event's membership.
fn missing_boundary(
    conn: &Connection,
    generation: i64,
) -> Result<Option<(String, String, i64)>, PersistError> {
    conn.query_row(
        "SELECT r.project_id,i.run_id,i.number FROM iterations i JOIN runs r USING(run_id) WHERE NOT EXISTS(SELECT 1 FROM ui_iteration_ranges u WHERE u.generation=?1 AND u.run_id=i.run_id AND u.number=i.number AND u.close_seq IS NOT NULL) ORDER BY i.run_id,i.number LIMIT 1",
        [generation], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional().map_err(sqlite_error)
}
fn has_authoritative_close(
    conn: &Connection,
    run_id: &str,
    number: i64,
) -> Result<bool, PersistError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE run_id=?1 AND kind='iteration.completed' AND json_extract(payload_json,'$.iteration')=?2)",
        params![run_id, number],
        |r| r.get(0),
    )
    .map_err(sqlite_error)
}
fn complete_boundaries(conn: &Connection, generation: i64) -> Result<bool, PersistError> {
    let Some((project, run, number)) = missing_boundary(conn, generation)? else {
        return Ok(true);
    };
    stmt(conn, StmtId::GenerationInvalidate)?
        .execute([generation])
        .map_err(sqlite_error)?;
    let event_id = child_id(
        &run,
        &format!("ui-index/{generation}/missing-close/{number}"),
    );
    let recorded = stmt(conn, StmtId::SourceEventById)?
        .query_row([&event_id], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(sqlite_error)?
        .is_some();
    if !recorded {
        super::writer::insert_event(
            conn,
            &super::writer::NewEvent {
                intent: super::writer::Intent::Record,
                project_id: project,
                run_id: None,
                event_id,
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: serde_json::json!({"reason":"ui_missing_close","run_id":run,"iteration":number,"generation":generation}),
            },
        )?;
    }
    Ok(false)
}

fn validate(kind: &str, p: &Value) -> Result<(), PersistError> {
    if kind == "need_decision"
        && p["reason"] == "local_repairs_exhausted"
        && p.get("task_transition").is_none()
    {
        return Err(PersistError::IntegrityViolation(
            "ambiguous legacy repair: missing task_transition".into(),
        ));
    }
    if kind == "run.result"
        && !matches!(
            p["state"].as_str(),
            Some(
                "CREATED"
                    | "DISCOVERING"
                    | "SPECIFYING"
                    | "READY"
                    | "VERIFYING"
                    | "PAUSE_REQUESTED"
                    | "CANCEL_REQUESTED"
                    | "RUNNING"
                    | "WAITING_EXTERNAL"
                    | "BLOCKED"
                    | "PAUSED"
                    | "INCOMPLETE"
                    | "COMPLETED"
                    | "FAILED"
                    | "CANCELLED"
            )
        )
    {
        return Err(PersistError::IntegrityViolation(
            "UI lifecycle state is missing or unknown".into(),
        ));
    }
    if kind == "run.resumed"
        && !((p["command_id"].is_string() && p["reason"].is_string())
            || (p["from"].is_string() && p["to"].is_string() && !p["due"].is_null()))
    {
        return Err(PersistError::IntegrityViolation(
            "UI resume state fields are missing".into(),
        ));
    }
    if kind == "run.cancelled" && p["state"] != "CANCELLED" {
        return Err(PersistError::IntegrityViolation(
            "UI cancellation state is missing".into(),
        ));
    }
    if kind == "run.incomplete"
        && !(p["stop"].is_string() && p["from"].is_string() && p["remaining"].is_array())
    {
        return Err(PersistError::IntegrityViolation(
            "UI incomplete state fields are missing".into(),
        ));
    }
    Ok(())
}
fn classification(
    conn: &Connection,
    generation: i64,
    seq: i64,
    kind: &str,
    p: &Value,
    run: Option<&str>,
) -> Result<Result<Vec<reducer::Change>, String>, PersistError> {
    let classified = if crate::kinds::ProducedEventKind::parse(kind).is_none() {
        Err(format!("unclassified event kind: {kind}"))
    } else if let Err(error) = validate(kind, p) {
        Err(error.to_string())
    } else {
        reducer::classify(kind, p, run)
    };
    match classified {
        Ok(mut changes) => {
            match baseline::screen(conn, generation, seq, kind, p, run, &mut changes)? {
                Ok(()) => reducer::resolve(conn, generation, changes),
                Err(reason) => Ok(Err(reason)),
            }
        }
        Err(reason) => Ok(Err(reason)),
    }
}
/// Classification failures have no state transition. SQL and authoritative-boundary errors
/// from applying the base identity remain errors and roll back the source transaction.
fn try_index(
    conn: &Connection,
    generation: i64,
    seq: i64,
    run: Option<&str>,
    kind: &str,
    p: &Value,
) -> Result<Option<String>, PersistError> {
    let classified = classification(conn, generation, seq, kind, p, run)?;
    let diagnostic = match classified {
        Ok(changes) => {
            reducer::apply(conn, generation, seq, &changes)?;
            None
        }
        Err(reason) => Some(format!("{kind}: {reason}")),
    };
    index_base(conn, generation, seq, run, kind, p, diagnostic.is_none())?;
    Ok(diagnostic)
}

fn diagnose(
    conn: &Connection,
    generation: i64,
    seq: i64,
    reason: &str,
) -> Result<(), PersistError> {
    let event_id = format!("ui-index/{generation}/invalid/{seq}");
    let recorded = stmt(conn, StmtId::SourceEventById)?
        .query_row([&event_id], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(sqlite_error)?
        .is_some();
    if !recorded {
        let project: String = stmt(conn, StmtId::LiveFailureProject)?
            .query_row([seq], |r| r.get(0))
            .map_err(sqlite_error)?;
        super::writer::insert_event(
            conn,
            &super::writer::NewEvent {
                intent: super::writer::Intent::Record,
                project_id: project,
                run_id: None,
                event_id,
                kind: crate::kinds::ProducedEventKind::RunnerDiagnostic,
                payload: serde_json::json!({"reason":"ui_index_invalid","source_seq":seq,"generation":generation,"detail":reason}),
            },
        )?;
    }
    Ok(())
}
pub(super) fn tail_hidden(conn: &Connection, run: &str, h: i64) -> Result<bool, PersistError> {
    tail_hidden_counted(conn, run, h, None)
}

/// Determine whether `run`'s open tail iteration is hidden at watermark `h` (terminal or INCOMPLETE
/// at `h`) via O(1) indexed seeks on `events_run_kind(run_id, kind, seq)` — never replaying full
/// run lifecycle history (DC-M4T03S5a Rule 3, M4T03S5-301).
pub(super) fn tail_hidden_counted(
    conn: &Connection,
    run: &str,
    h: i64,
    mut stats: Option<&mut super::pages::QueryStats>,
) -> Result<bool, PersistError> {
    let generation = status_counted(
        conn,
        stats
            .as_deref_mut()
            .unwrap_or(&mut super::pages::QueryStats::default()),
    )?
    .generation;
    let parse_and_validate = |kind: &str,
                              raw: &str,
                              stats: &mut Option<&mut super::pages::QueryStats>|
     -> Result<Value, PersistError> {
        if let Some(s) = stats.as_deref_mut() {
            s.rows_read += 1;
            s.payloads_decoded += 1;
        }
        let p: Value = serde_json::from_str(raw)
            .map_err(|_| PersistError::Busy("index_rebuilding: invalid lifecycle".into()))?;
        validate(kind, &p)
            .map_err(|_| PersistError::Busy("index_rebuilding: invalid lifecycle".into()))?;
        Ok(p)
    };

    let latest_kind = |kind: &str,
                       stats: &mut Option<&mut super::pages::QueryStats>|
     -> Result<Option<(i64, String)>, PersistError> {
        let mut stmt = super::query_sql::stmt(conn, super::query_sql::StmtId::TailKind)?;
        let found: Option<(i64, String)> = stmt
            .query_row(params![run, kind, h, generation], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(sqlite_error)?;
        super::pages::record_stmt_opt(stats.as_deref_mut(), &stmt);
        Ok(found)
    };

    // 1. Any `run.cancelled` at seq <= h is irreversible terminal -> hidden.
    if let Some((_, raw)) = latest_kind("run.cancelled", &mut stats)? {
        let _ = parse_and_validate("run.cancelled", &raw, &mut stats)?;
        return Ok(true);
    }

    // 2. Latest `run.result` at seq <= h: terminal states are irreversibly hidden; INCOMPLETE hides
    //    unless a later `run.resumed` leaves INCOMPLETE.
    let mut last_hide_seq: i64 = 0;
    if let Some((seq, raw)) = latest_kind("run.result", &mut stats)? {
        let p = parse_and_validate("run.result", &raw, &mut stats)?;
        let state = p["state"].as_str().unwrap_or("");
        if matches!(state, "COMPLETED" | "FAILED" | "CANCELLED") {
            return Ok(true);
        }
        if state == "INCOMPLETE" {
            last_hide_seq = seq;
        }
    }

    // 3. Latest `run.incomplete` at seq <= h.
    if let Some((seq, raw)) = latest_kind("run.incomplete", &mut stats)? {
        let _ = parse_and_validate("run.incomplete", &raw, &mut stats)?;
        last_hide_seq = last_hide_seq.max(seq);
    }

    if last_hide_seq == 0 {
        return Ok(false);
    }

    // 4. Non-terminal INCOMPLETE at `last_hide_seq`: check the earliest `run.resumed` in
    //    (last_hide_seq, h] (bounded to 4 via `events_run_kind`). While INCOMPLETE, a run cannot
    //    enter PAUSED before resuming from INCOMPLETE, so the first resume after `last_hide_seq`
    //    decides whether the tail unhid (including reconciled resumes paired with `reconcile.run`).
    let resumed_rows: Vec<(i64, String)> = {
        let mut stmt = super::query_sql::stmt(conn, super::query_sql::StmtId::TailResumed)?;
        let rows = stmt
            .query_map(params![run, last_hide_seq, h, generation], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        super::pages::record_stmt_opt(stats.as_deref_mut(), &stmt);
        rows
    };

    for (res_seq, raw) in resumed_rows {
        let p = parse_and_validate("run.resumed", &raw, &mut stats)?;
        if p["from"] == "INCOMPLETE"
            && matches!(
                p["to"].as_str(),
                Some(
                    "RUNNING"
                        | "DISCOVERING"
                        | "SPECIFYING"
                        | "READY"
                        | "WAITING_EXTERNAL"
                        | "BLOCKED"
                )
            )
        {
            return Ok(false);
        }
        if let Some(cmd_id) = p["command_id"].as_str().filter(|s| !s.is_empty()) {
            let rec_raw: Option<String> = {
                let mut stmt =
                    super::query_sql::stmt(conn, super::query_sql::StmtId::TailReconcile)?;
                let found: Option<String> = stmt
                    .query_row(params![run, res_seq], |r| r.get(0))
                    .optional()
                    .map_err(sqlite_error)?;
                super::pages::record_stmt_opt(stats.as_deref_mut(), &stmt);
                found
            };
            if let Some(rec_raw) = rec_raw {
                let rec = parse_and_validate("reconcile.run", &rec_raw, &mut stats)?;
                if rec["from"] == "INCOMPLETE" && rec["command_id"].as_str() == Some(cmd_id) {
                    return Ok(false);
                }
            }
        }
    }

    Ok(true)
}
