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

/// Attempt-cumulative shapes only (DC-TOKACCT). Codex stores this attempt's own total at
/// `/total/totalTokens` (a resumed thread's earlier work is already subtracted). Claude stores
/// this attempt's own input, output and the two cache fields. A top-level `totalTokens` is one
/// Pi message, not an attempt, so it stays unknown. Any other shape stays unknown: never 0.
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

/// Rewrite a resumed attempt's account marker into that attempt's own consumption. The marker is
/// not a shape [`tokens`] reads. A fresh attempt's usage is returned unchanged. No established
/// baseline (no earlier finished attempt on that native session, or any of them unknown) stays
/// unknown, and the marker is not stored. A negative delta stays unknown; it is not clamped.
pub(in super::super) fn reduce_attempt_usage(
    tx: &Transaction<'_>,
    attempt_id: &str,
    usage: Option<&Value>,
) -> Result<Option<Value>, PersistError> {
    let Some(usage) = usage else {
        return Ok(None);
    };
    let Some(account) = usage.get("hoh_attempt_account") else {
        return Ok(Some(usage.clone()));
    };
    let kind = account.get("kind").and_then(Value::as_str);
    let cumulative = account.get("cumulative_tokens").and_then(Value::as_f64);
    let native = account.get("native_session").and_then(Value::as_str);
    let (Some(kind), Some(cumulative), Some(native)) = (kind, cumulative, native) else {
        return Ok(None);
    };
    if !cumulative.is_finite() || cumulative < 0.0 {
        return Ok(None);
    }
    let Some((baseline, cost_baseline)) = session_baseline(tx, attempt_id, native)? else {
        return Ok(None);
    };
    let delta = cumulative - baseline;
    if !delta.is_finite() || delta < 0.0 {
        return Ok(None);
    }
    Ok(Some(match kind {
        "claude" => claude_attempt_usage(delta, account, cost_baseline),
        "codex-exec" => json!({ "total": { "totalTokens": delta } }),
        _ => return Ok(None),
    }))
}

/// This attempt's Claude usage: the whole delta in `input_tokens` (the other three fields are 0)
/// and, when both sides of the cost are known, the `total_cost_usd` delta as `reported_cost_usd`.
fn claude_attempt_usage(delta: f64, account: &Value, cost_baseline: Option<f64>) -> Value {
    let mut usage = json!({
        "input_tokens": delta,
        "output_tokens": 0,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 0,
    });
    if let (Some(cumulative), Some(baseline)) = (
        account
            .get("cumulative_cost_usd")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite()),
        cost_baseline,
    ) {
        let cost = cumulative - baseline;
        if cost.is_finite() && cost >= 0.0 {
            usage["reported_cost_usd"] = json!(cost);
        }
    }
    usage
}

/// Sum of finished attempts on `native`, excluding `attempt_id`. `None` when that baseline cannot
/// be established. The cost sum is `None` when any earlier attempt has no finite `reported_cost_usd`.
fn session_baseline(
    tx: &Transaction<'_>,
    attempt_id: &str,
    native: &str,
) -> Result<Option<(f64, Option<f64>)>, PersistError> {
    let mut q = tx
        .prepare(
            "SELECT a.usage_json FROM attempts a \
             JOIN sessions s ON s.session_id = a.session_id \
             WHERE s.native_id = ?1 AND a.attempt_id != ?2 \
             AND a.state NOT IN ('PREPARED','STARTING','RUNNING') \
             AND a.started_at IS NOT NULL",
        )
        .map_err(sqlite_error)?;
    let rows = q
        .query_map(params![native, attempt_id], |r| {
            r.get::<_, Option<String>>(0)
        })
        .map_err(sqlite_error)?;
    let mut count = 0usize;
    let mut tokens_sum = 0.0;
    let mut cost_sum = 0.0;
    let mut cost_complete = true;
    for row in rows {
        count += 1;
        let Some(text) = row.map_err(sqlite_error)? else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| PersistError::IntegrityViolation(e.to_string()))?;
        let Some(n) = tokens(&value).filter(|n| n.is_finite() && *n >= 0.0) else {
            return Ok(None);
        };
        tokens_sum += n;
        match value.get("reported_cost_usd").and_then(Value::as_f64) {
            Some(cost) if cost.is_finite() && cost >= 0.0 => cost_sum += cost,
            _ => cost_complete = false,
        }
    }
    if count == 0 {
        return Ok(None);
    }
    Ok(Some((tokens_sum, cost_complete.then_some(cost_sum))))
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
