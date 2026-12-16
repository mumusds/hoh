//! Task bounds are admission gates; default allocations also reserve their Run's headroom.
use super::*;
use std::time::SystemTime;

/// Actual task consumption, shared by its limit and its remaining Run reservation.
pub(in super::super) fn consumed(
    tx: &Transaction<'_>,
    task: &str,
    kind: &str,
    mut used: f64,
    now: SystemTime,
) -> Result<Option<f64>, PersistError> {
    if kind == "attempts" {
        // Pause/restart withdrawals did no work (ADR-021 decision 7). Keep active allocations,
        // started attempts and explicit cancellations charged in the shared task/Run budget view.
        let attempts: f64 = tx
            .query_row(
                "SELECT count(*) FROM attempts WHERE task_id=?1 \
                 AND NOT (state='CANCELLED' AND started_at IS NULL AND cancel_requested=0)",
                params![task],
                |r| r.get(0),
            )
            .map_err(sqlite_error)?;
        used = used.max(attempts);
    }
    if kind == "wall_seconds" {
        let mut q=tx.prepare("SELECT attempt_id,started_at FROM attempts WHERE task_id=?1 AND state IN ('STARTING','RUNNING') AND started_at IS NOT NULL").map_err(sqlite_error)?;
        for row in q
            .query_map(params![task], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sqlite_error)?
        {
            let (attempt, started) = row.map_err(sqlite_error)?;
            if let Some(started) = crate::time::parse_rfc3339(&started) {
                used += super::super::retry::ran(
                    started,
                    now,
                    super::super::retry::observed_end(tx, &attempt)?,
                ) as f64;
            }
        }
    }
    if matches!(kind, "tokens" | "usd") {
        let mut q=tx.prepare("SELECT usage_json,cost_usd FROM attempts WHERE task_id=?1 AND state NOT IN ('PREPARED','STARTING','RUNNING') AND started_at IS NOT NULL").map_err(sqlite_error)?;
        let mut total = 0.0;
        for row in q
            .query_map(params![task], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<f64>>(1)?))
            })
            .map_err(sqlite_error)?
        {
            let (usage, cost) = row.map_err(sqlite_error)?;
            let usage: Value = usage
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(|e| PersistError::IntegrityViolation(e.to_string()))?
                .unwrap_or(Value::Null);
            let value = if kind == "usd" {
                cost.or_else(|| usage["reported_cost_usd"].as_f64())
            } else {
                tokens(&usage)
            };
            let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
                return Ok(None);
            };
            total += value;
        }
        used = used.max(total);
    }
    Ok(Some(used))
}

/// What one attempt used, from its stored usage (DC-TOKACCT). Three shapes hold an attempt's own total:
/// `total.totalTokens`, every reduced attempt's and Codex App Server's object; Claude's four fields, its one turn when
/// it printed no `modelUsage`; and the same `input_tokens` and `output_tokens` of a fresh `codex exec`, whose cached
/// input is inside its input. The `native` block beside them holds the native session's running total and is not read
/// here. A top-level `totalTokens` is one Pi message, not an attempt, so it stays unknown. Any other shape stays
/// unknown: never 0.
fn tokens(usage: &Value) -> Option<f64> {
    usage
        .pointer("/total/totalTokens")
        .and_then(Value::as_f64)
        .or_else(|| {
            Some(
                usage.get("input_tokens")?.as_f64()?
                    + usage.get("output_tokens")?.as_f64()?
                    + usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                    + usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
            )
        })
}

/// A finished attempt's usage as its row keeps it: its own consumption, where that is known, and the `native` block its
/// native session's next resume is reduced by (DC-TOKACCT T8, T9).
///
/// The adapter reports the block from the agent's own frames: `id`, the native session or thread the process ran on;
/// `total_tokens` and, from Claude, `total_cost_usd`, the running totals the agent printed for it, unreduced (null: not
/// known); `scale`, what `total_tokens` counts (T18); `clean_exit`, whether the process exited by itself with status 0.
/// An App Server turn's `codex_thread_total` beside them is another scale's number and is not read here. `baseline`,
/// which is not stored, says what those totals started from:
/// - `none`: the attempt started the native session, so they are its own, unless an attempt ran on it before;
/// - `predecessor`: it resumed the session, so its own work is what they grew by since its latest predecessor;
/// - absent: the adapter settled the consumption itself. That is so for a process whose requests the provider refused
///   before it used anything: a measured 0 beside no running total ([`refused_unused`]).
///
/// What is not known is left out, never 0. A total below its baseline is not clamped either: the session's total was set
/// anew between them, and what it counts now is not known, so the row keeps none for the next resume (T19). The adapters
/// leave the running total null in the same case: after a Codex App Server turn whose thread total was rewritten
/// (crates/hoh-agents/src/codex/app_server.rs, `thread_total`) and after an exec turn that printed none.
pub(in super::super) fn reduce_attempt_usage(
    tx: &Transaction<'_>,
    attempt_id: &str,
    usage: Option<&Value>,
) -> Result<Option<Value>, PersistError> {
    let Some(mut usage) = usage.cloned() else {
        return Ok(None);
    };
    let Some(starts_from) = usage
        .get_mut("native")
        .and_then(Value::as_object_mut)
        .and_then(|native| native.remove("baseline"))
    else {
        return Ok(Some(usage));
    };
    let mut own = json!({ "native": usage["native"].clone() });
    let native = &usage["native"];
    let Some(id) = native["id"].as_str() else {
        return Ok(Some(own));
    };
    let others = other_attempts(tx, attempt_id)?;
    if starts_from == "none" {
        let first = others.iter().all(|other| other.native["id"] != id);
        return Ok(Some(if first { usage } else { own }));
    }
    let Some((tokens, cost)) = baseline(tx, attempt_id, native, &others)? else {
        return Ok(Some(own));
    };
    let Some(used) = native["total_tokens"]
        .as_u64()
        .and_then(|total| total.checked_sub(tokens))
    else {
        own["native"]["total_tokens"] = Value::Null;
        return Ok(Some(own));
    };
    own["total"] = json!({ "totalTokens": used });
    if let (Some(total), Some(before)) = (native["total_cost_usd"].as_f64(), cost) {
        let used = total - before;
        if used.is_finite() && used >= 0.0 {
            own["reported_cost_usd"] = json!(used);
        }
    }
    Ok(Some(own))
}

/// Another attempt of the same HoH session.
struct Other {
    in_flight: bool,
    /// A process was started for it.
    ran: bool,
    started: Option<SystemTime>,
    ended: Option<SystemTime>,
    /// Its `native` block; null when it recorded none.
    native: Value,
    /// Its requests were refused before it used anything ([`refused_unused`]).
    refused: bool,
}

/// Whether `usage`, as a row keeps it, is the measured 0 of a Claude process whose only results were the provider's
/// refusals and which used nothing (DC-TOKACCT T12): 0 tokens for 0 usd and, for the session it names, no running total,
/// as the adapter writes it (crates/hoh-agents/src/claude.rs, `materialize_usage` and `usage_for_attempt`). Nothing else
/// is stored so: a consumption the store reduced to 0 has its running total beside it, and rows of App Server turns
/// written before T19 can have 0 and no total, but no cost.
fn refused_unused(usage: &Value) -> bool {
    tokens(usage) == Some(0.0)
        && usage["reported_cost_usd"].as_f64() == Some(0.0)
        && usage["native"]["id"].is_string()
        && usage["native"]["total_tokens"].is_null()
}

/// The other attempts of `attempt_id`'s HoH session. No other attempt can have resumed the native session this one runs
/// on: a dispatch resumes only what a completed turn of its own HoH session recorded (persistence/team.rs, the
/// assignment's `native_session`; docs/adr/ADR-024.md decision 4). `sessions.native_id` is no source here: it names the
/// last completed turn's native session, and the attempts before that one may have run on others (BNTK-R-200).
fn other_attempts(tx: &Transaction<'_>, attempt_id: &str) -> Result<Vec<Other>, PersistError> {
    let mut q = tx
        .prepare(
            "SELECT o.state IN ('PREPARED','STARTING','RUNNING'), o.pid IS NOT NULL, o.started_at, o.ended_at, \
             o.usage_json FROM attempts a JOIN attempts o ON o.session_id = a.session_id \
             WHERE a.attempt_id = ?1 AND o.attempt_id != ?1",
        )
        .map_err(sqlite_error)?;
    let rows = q
        .query_map(params![attempt_id], |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(sqlite_error)?;
    let mut others = Vec::new();
    for row in rows {
        let (in_flight, ran, started, ended, usage) = row.map_err(sqlite_error)?;
        let usage: Value = usage
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|e| PersistError::IntegrityViolation(e.to_string()))?
            .unwrap_or(Value::Null);
        let at = |text: Option<String>| crate::time::parse_rfc3339(&text?);
        others.push(Other {
            in_flight,
            ran,
            started: at(started),
            ended: at(ended),
            native: usage["native"].clone(),
            refused: refused_unused(&usage),
        });
    }
    Ok(others)
}

/// The tokens and the cost of the native session of `native`, the block of `attempt_id`, as that attempt resumed it: the
/// running totals its latest predecessor printed, which already hold every earlier one's (T9). The predecessors are the
/// attempts whose block names the session's id; one that ran without recording any id may be one, so it counts as one of
/// unknown totals (T16).
///
/// First the attempts must have an order in time, all the predecessors, refused ones and those of no id too, and this
/// attempt (T20): each started after the one before it did, and not before that one had ended. Where two ran at once, or
/// a time is missing, any total printed since may hold the work of either, however many ran in order after them.
///
/// A predecessor whose requests were refused before it used anything left the totals as it found them, so it is passed
/// over: the baseline is the one it would have had itself, under the same conditions, and 0 when every predecessor was
/// refused so, for then the session holds no work (T14). The wait for the provider's reset is thereby not replaced by a
/// stop of the consult for an unknown consumption.
///
/// `None`, not known, when there is no predecessor; when an attempt of the HoH session is still in flight, a parallel one
/// too, for it may run on the session and the work of two attempts on one native session cannot be told apart (T15); when
/// there is no such order; or when the latest predecessor that was not passed over printed no total, did not exit by
/// itself, for then what it saved is not known (BNTK-R-201), or counted on another scale than this attempt or on none:
/// two totals are subtracted only where both count the same, and none is converted (T18).
fn baseline(
    tx: &Transaction<'_>,
    attempt_id: &str,
    native: &Value,
    others: &[Other],
) -> Result<Option<(u64, Option<f64>)>, PersistError> {
    if others.iter().any(|other| other.in_flight) {
        return Ok(None);
    }
    let mut predecessors: Vec<&Other> = others
        .iter()
        .filter(|other| {
            other.native["id"] == native["id"] || (other.ran && other.native["id"].is_null())
        })
        .collect();
    if predecessors.is_empty() {
        return Ok(None);
    }
    predecessors.sort_by_key(|other| other.started);
    let started: Option<String> = tx
        .query_row(
            "SELECT started_at FROM attempts WHERE attempt_id = ?1",
            params![attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let started = started.and_then(|text| crate::time::parse_rfc3339(&text));
    let next = predecessors.iter().skip(1).map(|other| other.started);
    let ordered = predecessors
        .iter()
        .zip(next.chain([started]))
        .all(|(other, next)| {
            let before = |at: Option<SystemTime>| at.zip(next);
            before(other.started).is_some_and(|(at, next)| at < next)
                && before(other.ended).is_some_and(|(at, next)| at <= next)
        });
    if !ordered {
        return Ok(None);
    }
    let Some(latest) = predecessors.iter().rev().find(|other| !other.refused) else {
        return Ok(Some((0, Some(0.0))));
    };
    let scale = &latest.native["scale"];
    if !scale.is_string() || *scale != native["scale"] || latest.native["clean_exit"] != true {
        return Ok(None);
    }
    Ok(latest.native["total_tokens"]
        .as_u64()
        .map(|tokens| (tokens, latest.native["total_cost_usd"].as_f64())))
}

pub(in super::super) fn accrue_wall(
    tx: &Transaction<'_>,
    run: &str,
    attempt: &str,
    seconds: f64,
) -> Result<(), PersistError> {
    // Transfer consumed default allocation from reserved to used, without double-counting Run time.
    let allocation:Option<(String,f64,f64)>=tx.query_row(
        "SELECT a.task_id,json_extract(e.payload_json,'$.reserved_budget.wall_seconds'),b.used_value FROM attempts a JOIN budgets b ON b.scope_kind='task' AND b.scope_id=a.task_id AND b.kind='wall_seconds' JOIN events e ON e.run_id=?2 AND e.kind='task.consult' AND json_extract(e.payload_json,'$.task_id')=a.task_id WHERE a.attempt_id=?1 AND json_extract(e.payload_json,'$.reserved_budget.wall_seconds') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM events d WHERE d.run_id=?2 AND d.kind='task.consult_finished' AND json_extract(d.payload_json,'$.task_id')=a.task_id)",
        params![attempt, run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional().map_err(sqlite_error)?;
    if let Some((_, limit, used)) = allocation {
        tx.execute("UPDATE budgets SET reserved_value=max(0,reserved_value-?1) WHERE scope_kind='run' AND scope_id=?2 AND kind='wall_seconds'",params![seconds.min((limit-used).max(0.0)),run]).map_err(sqlite_error)?;
    }
    tx.execute("UPDATE budgets SET used_value=used_value+?1 WHERE scope_kind='task' AND scope_id=(SELECT task_id FROM attempts WHERE attempt_id=?2) AND kind='wall_seconds'",params![seconds,attempt]).map_err(sqlite_error)?;
    Ok(())
}

pub(super) fn release(
    tx: &Transaction<'_>,
    run: &str,
    task: &str,
    meta: &Value,
) -> Result<(), PersistError> {
    for (kind, limit) in meta["reserved_budget"].as_object().into_iter().flatten() {
        let used: f64 = if kind == "wall_seconds" {
            tx.query_row("SELECT used_value FROM budgets WHERE scope_kind='task' AND scope_id=?1 AND kind=?2",params![task,kind],|r|r.get(0)).map_err(sqlite_error)?
        } else {
            0.0
        };
        let limit = limit
            .as_f64()
            .ok_or_else(|| PersistError::IntegrityViolation("invalid reserved budget".into()))?;
        tx.execute("UPDATE budgets SET reserved_value=max(0,reserved_value-?1) WHERE scope_kind='run' AND scope_id=?2 AND kind=?3",params![(limit-used).max(0.0),run,kind]).map_err(sqlite_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
