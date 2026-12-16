//! Classified activity and usage for one getRun (CR-028 §3 item 6, AC-014-04 host half).
//!
//! Pure: no I/O. The host loads committed facts and calls [`project_with`]. A model summary is
//! `analysis` beside a determined tool state. It never changes that state and never changes
//! requirement acceptance (this function does not see acceptance).
//!
//! States come only from committed facts the producers actually write (CTO ruling on M4T06S3-102,
//! 106, 107):
//! - 等待服务 `waiting_service`: a committed service wait of the binding newer than every fact
//!   that ends it: `task.retry_scheduled` (retry.rs:155-170), `attempt.provider_reset` (hoh-app
//!   runner.rs:2559-2568), Pi's native `auto_retry_start` (public_stream.rs:1036-1044), or the Run's
//!   latest `run.waiting` naming a task of the binding's role (retry.rs:822-829);
//! - 调度排队 `queued`: the Run's latest `schedule.round` waited a task of the binding's role
//!   (rounds.rs:380-420), newer than every fact that ends it, and the binding has no STARTING or
//!   RUNNING attempt;
//! - a wait or a queue ends at the binding's next attempt start (`attempt.moved` to STARTING or
//!   RUNNING), tool or compaction fact, terminal `attempt.moved`, or Pi's `auto_retry_end`. The
//!   time is the fact's commit time; nothing expires by the clock;
//! - an open `public.tool_started` (closed by `public.tool_completed` on the same `block_id`) is
//!   `tool_running`;
//! - an open compaction (`compacting` or `compaction_start`, closed by `compaction_completed` or
//!   `compaction_end`) is `compacting`;
//! - a tool end, a compaction end or a terminal attempt (SETTLED, FAILED, CANCELLED) with nothing
//!   left open is `idle` only when the binding's window is not full, or an attempt boundary was
//!   applied inside it. A full window (at least [`WINDOW`] of the binding's own rows; the
//!   projection's `covered` flag, and that read's LIMIT is [`WINDOW`]) with no boundary does
//!   not report `idle`: an older tool start may lie outside the window, so classification
//!   falls through (BR-11, REQ-014);
//! - an attempt boundary (`attempt.moved` to STARTING, RUNNING, SETTLED, FAILED or CANCELLED)
//!   closes what the attempt left open;
//! - the next attempt's start (`attempt.moved` to STARTING or RUNNING) also ends that `idle`: the
//!   previous attempt's terminal fact no longer classifies the binding (M4T06S3-500);
//! - a RUNNING attempt that has a pid and no classifying fact that determined a state is
//!   `unknown` / `process_alive`; a STARTING one has no state;
//! - a commander binding with no PREPARED, STARTING or RUNNING attempt is `monitoring`.
//!
//! `last_activity_at` is the commit time of the binding's newest activity fact: a tool start or
//! end, a compaction, an assistant `public.message`, any `public.activity`, a service wait or
//! queue fact above, or a terminal `attempt.moved`. Only the current attempt can supply
//! attempt activity. STARTING and RUNNING supply no time, so a run or task wait can still
//! be the latest activity. Without any qualifying fact the time is unknown. An unknown
//! activity string such as `planning` moves that time but is not `idle`.
//!
//! Context percent is `context_used * 100 / context_limit` when both are present, the limit is
//! positive, and the fact's role epoch matches the binding. A session id on both sides that
//! differs is the same mismatch: context is null. Cost is `known_partial` when any binding has a
//! `cost_usd` and any does not. Missing dollars are listed. There is no total.

use serde::Serialize;
use serde_json::Value;

/// Determined activity: a tool call is open.
pub const TOOL_RUNNING: &str = "tool_running";
/// Determined activity: the last classifying fact closed the tool or the compaction, and nothing
/// is open. A full window without an attempt boundary does not use this state (BR-11).
pub const IDLE: &str = "idle";
/// Determined activity: a compaction fact is open.
pub const COMPACTING: &str = "compacting";
/// A service wait (retry, provider reset, native auto-retry) is the binding's newest fact.
pub const WAITING_SERVICE: &str = "waiting_service";
/// The Run's latest scheduling round waited a task of the binding's role.
pub const QUEUED: &str = "queued";
/// Commander has no in-flight attempt.
pub const MONITORING: &str = "monitoring";
/// Process is alive and no classifying public fact determined a state.
pub const UNKNOWN: &str = "unknown";
/// Why [`UNKNOWN`]: the attempt row is RUNNING and names a pid. Not a measured activity.
pub const PROCESS_ALIVE: &str = "process_alive";

/// Rows of one binding the activity window reads. `activity_projection`'s `BINDING_WINDOW` LIMIT
/// is this value, so the loader passes at most this many rows of one binding. A binding with at
/// least this many of its own facts is its `covered` flag: the window is full and may have
/// dropped an older tool start. `>=` is that flag on every list the loader can pass
/// (`len() == WINDOW` there) and stays full when a direct caller passes more.
pub(crate) const WINDOW: usize = 256;
/// No committed fact determined the time. The string is the value, not JSON null.
pub const UNKNOWN_TIME: &str = "unknown";

const KNOWN_PARTIAL: &str = "known_partial";
const KNOWN: &str = "known";
const COST_UNKNOWN: &str = "unknown";

/// One role binding the projection classifies. `removed` members are not passed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingInput {
    pub role: String,
    pub role_epoch: i64,
    pub agent: Option<String>,
    pub session_id: Option<String>,
    /// The latest attempt's model lookup at H, never configured `role_bindings.model`.
    pub resolved_model: Option<AttemptModel>,
}

/// The bounded lookup selects the newest session row if it matches this
/// Run, role and epoch, otherwise the newest attempt of the binding. Its
/// id is known even with a NULL model or a start outside the event window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptModel {
    pub attempt_id: String,
    pub model: Option<String>,
}

/// One attempt of the run. `pid` is the committed process id, absent when the row has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInput {
    pub role: String,
    pub role_epoch: i64,
    pub state: String,
    pub pid: Option<i64>,
    pub resolved_model: Option<String>,
}

/// One committed fact at or before the getRun watermark, already restricted to the run, with
/// the binding identity the UI index gives it (an `attempt.moved` names no role in its payload).
#[derive(Debug, Clone, PartialEq)]
pub struct FactInput {
    pub seq: i64,
    pub kind: String,
    pub payload: Value,
    pub created_at: String,
    pub role: String,
    pub role_epoch: i64,
}

/// Which wait a Run-level fact names for the tasks of a role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// `schedule.round{waited}`.
    Queue,
    /// `run.waiting{waiting}`.
    Service,
}

/// A Run-level wait fact for a role's current binding: its seq and commit time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleMark {
    pub role: String,
    pub seq: i64,
    pub at: String,
    pub wait: Wait,
}

/// `getRun.projection.activity`. Not a field of the closed `UiProjection` or `ProgressProjection`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityView {
    pub bindings: Vec<RoleActivity>,
    pub cost: CostView,
    /// Set only when the UI index was rebuilding and no fact table was read. Absent on a real read.
    /// An empty `known` here is "not read", not a cost of zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// One binding's classified activity, context and the summary beside it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoleActivity {
    pub role: String,
    pub role_epoch: i64,
    pub agent: Option<String>,
    /// Actual resolved model observed from this binding's own attempts/facts (never configured model).
    pub resolved_model: Option<String>,
    /// `tool_running`, `idle`, `compacting`, `waiting_service`, `queued`, `monitoring`, `unknown`, or
    /// null when nothing classified.
    pub state: Option<String>,
    /// `process_alive` when `state` is `unknown` because only the process is alive. Otherwise null.
    pub reason: Option<String>,
    /// The commit time of the binding's newest activity fact, or [`UNKNOWN_TIME`].
    pub last_activity_at: String,
    /// Assistant text beside `tool_running`. Null for every other state, including after the tool ends.
    pub analysis: Option<String>,
    /// Null when either side is missing, the limit is 0, or the fact is another identity.
    pub context: Option<ContextUse>,
    /// Why `context` is null (`no_usage`, `missing_used`, `missing_limit`, `identity_mismatch`),
    /// or null when `context` is present.
    pub context_unknown_reason: Option<String>,
}

/// `used` is `context_used`, `limit` is `context_limit`, `percent` is integer `used * 100 / limit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextUse {
    pub used: u64,
    pub limit: u64,
    pub percent: u64,
}

/// Dollars the committed usage facts name. Never a sum and never a `total` field.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CostView {
    /// `known` when every binding has a cost, `known_partial` when some do, `unknown` when none do.
    pub status: String,
    pub known: Vec<KnownCost>,
    pub missing: Vec<MissingCost>,
}

/// One binding whose latest matching usage names `cost_usd`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KnownCost {
    pub role: String,
    pub role_epoch: i64,
    pub agent: Option<String>,
    pub cost_usd: f64,
}

/// One binding whose latest matching usage has no `cost_usd`, or that has no usage fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingCost {
    pub role: String,
    pub role_epoch: i64,
    pub agent: Option<String>,
    /// Why cost is unknown: `no_cost_usd`, `identity_mismatch`, or `no_usage`.
    pub reason: String,
}

impl ActivityView {
    /// The index is rebuilding: fact tables were not read. Not a measurement of zero.
    pub fn rebuilding() -> Self {
        Self {
            bindings: Vec::new(),
            cost: CostView {
                status: COST_UNKNOWN.to_owned(),
                known: Vec::new(),
                missing: Vec::new(),
            },
            unavailable: Some("rebuilding".to_owned()),
        }
    }
}

/// Classify every binding from `facts` (any order) and `attempts`, with no Run-level wait facts.
pub fn project(
    bindings: &[BindingInput],
    attempts: &[AttemptInput],
    facts: &[FactInput],
) -> ActivityView {
    project_with(bindings, attempts, facts, &[])
}

/// Classify every binding from its `facts` (any order), the Run's in-flight `attempts` and the
/// Run-level wait `marks` of its role. A binding with at least [`WINDOW`] of its own facts is a
/// full window. `activity_projection` passes at most that many (the window read's LIMIT) and
/// records `covered` when the read returned that many; this count is that flag, and it stays
/// set when a direct caller passes more, so 256 and 257 do not fall back to idle.
pub fn project_with(
    bindings: &[BindingInput],
    attempts: &[AttemptInput],
    facts: &[FactInput],
    marks: &[RoleMark],
) -> ActivityView {
    let mut ordered: Vec<&FactInput> = facts.iter().collect();
    ordered.sort_by_key(|fact| fact.seq);
    let mut known = Vec::new();
    let mut missing = Vec::new();
    let mut rows = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let own: Vec<&RoleMark> = marks.iter().filter(|m| m.role == binding.role).collect();
        let scan = scan_binding(binding, &ordered, &own);
        // This binding's own rows. At least `WINDOW` of them is a full window: the projection's
        // `covered` flag when its LIMIT read returns `WINDOW` rows. `>=` matches that flag on
        // every list the loader can pass, and a direct caller with more rows stays full.
        let window_full = ordered
            .iter()
            .filter(|fact| fact.role == binding.role && fact.role_epoch == binding.role_epoch)
            .count()
            >= WINDOW;
        let (state, reason, analysis) = state_of(binding, attempts, &scan, window_full);
        let last_activity_at = scan
            .last_activity
            .clone()
            .unwrap_or_else(|| UNKNOWN_TIME.to_owned());
        let sample = scan.usage.as_ref().filter(|_| !scan.compacted);
        let context = sample.and_then(context_of);
        let context_unknown_reason = if context.is_some() {
            None
        } else if let Some(usage) = sample {
            if usage.used.is_none() {
                Some("missing_used".to_owned())
            } else {
                Some("missing_limit".to_owned())
            }
        } else if scan.usage_mismatched {
            Some("identity_mismatch".to_owned())
        } else {
            Some("no_usage".to_owned())
        };
        // An in-flight row cannot override the latest attempt, even if that
        // attempt has not reported its resolved model yet.
        let resolved_model = scan.resolved_model.clone().or_else(|| {
            let model = match &binding.resolved_model {
                Some(latest) => latest.model.as_deref(),
                None => attempts.iter().rev().find_map(|attempt| {
                    (attempt.role == binding.role && attempt.role_epoch == binding.role_epoch)
                        .then_some(attempt.resolved_model.as_deref())
                        .flatten()
                        .filter(|model| !model.is_empty())
                }),
            };
            model.filter(|model| !model.is_empty()).map(str::to_owned)
        });
        match scan.usage.as_ref().and_then(|usage| usage.cost) {
            Some(cost_usd) => known.push(KnownCost {
                role: binding.role.clone(),
                role_epoch: binding.role_epoch,
                agent: binding.agent.clone(),
                cost_usd,
            }),
            None => {
                let cost_reason = if scan.usage.is_some() {
                    "no_cost_usd"
                } else if scan.usage_mismatched {
                    "identity_mismatch"
                } else {
                    "no_usage"
                };
                missing.push(MissingCost {
                    role: binding.role.clone(),
                    role_epoch: binding.role_epoch,
                    agent: binding.agent.clone(),
                    reason: cost_reason.to_owned(),
                });
            }
        }
        rows.push(RoleActivity {
            role: binding.role.clone(),
            role_epoch: binding.role_epoch,
            agent: binding.agent.clone(),
            resolved_model,
            state,
            reason,
            last_activity_at,
            analysis,
            context,
            context_unknown_reason,
        });
    }
    let status = match (known.is_empty(), missing.is_empty()) {
        (false, false) => KNOWN_PARTIAL,
        (false, true) => KNOWN,
        (true, _) => COST_UNKNOWN,
    };
    ActivityView {
        bindings: rows,
        cost: CostView {
            status: status.to_owned(),
            known,
            missing,
        },
        unavailable: None,
    }
}

struct OpenBlock {
    block_id: String,
}

struct UsageSnap {
    used: Option<u64>,
    limit: Option<u64>,
    cost: Option<f64>,
}

struct Scan {
    tools: Vec<OpenBlock>,
    compactions: Vec<OpenBlock>,
    /// A tool end, a compaction end or a terminal attempt was seen since the binding's latest
    /// attempt start (idle when nothing is open, and the window proves that).
    closed: bool,
    /// An `attempt.moved` to STARTING, RUNNING or a terminal state was applied in this window.
    boundary: bool,
    analysis: Option<String>,
    usage: Option<UsageSnap>,
    /// A completed compaction invalidates occupancy, never the accounting sample.
    compacted: bool,
    usage_mismatched: bool,
    resolved_model: Option<String>,
    /// The newest service wait or queue fact not yet ended by a later fact of the binding.
    waiting: Option<Wait>,
    /// The commit time of the newest activity fact (CTO ruling on M4T06S3-106).
    last_activity: Option<String>,
}

/// One step of a binding's history: its own fact, or a Run-level mark of its role.
enum Step<'a> {
    Fact(&'a FactInput),
    Mark(&'a RoleMark),
}

fn scan_binding(binding: &BindingInput, facts: &[&FactInput], marks: &[&RoleMark]) -> Scan {
    let mut scan = Scan {
        tools: Vec::new(),
        compactions: Vec::new(),
        closed: false,
        boundary: false,
        analysis: None,
        usage: None,
        compacted: false,
        usage_mismatched: false,
        resolved_model: None,
        waiting: None,
        last_activity: None,
    };
    let mut steps: Vec<(i64, Step<'_>)> = facts
        .iter()
        .filter(|fact| fact.role == binding.role && fact.role_epoch == binding.role_epoch)
        .map(|fact| (fact.seq, Step::Fact(fact)))
        .chain(marks.iter().map(|mark| (mark.seq, Step::Mark(mark))))
        .collect();
    steps.sort_by_key(|(seq, _)| *seq);
    // Direct callers may have facts but no attempt rows. Only a start
    // identifies a new owner here: a late sample or terminal never does.
    let fallback = if binding.resolved_model.is_none() {
        steps.iter().rev().find_map(|(_, step)| match step {
            Step::Fact(fact)
                if fact.kind == "attempt.moved"
                    && matches!(fact.payload["to"].as_str(), Some("STARTING" | "RUNNING")) =>
            {
                fact.payload["attempt_id"].as_str()
            }
            _ => None,
        })
    } else {
        None
    };
    for (_, step) in steps {
        match step {
            Step::Fact(fact) => apply_fact(binding, fact, fallback, &mut scan),
            Step::Mark(mark) => {
                scan.waiting = Some(mark.wait);
                scan.last_activity = Some(mark.at.clone());
            }
        }
    }
    scan
}

fn apply_fact(binding: &BindingInput, fact: &FactInput, fallback: Option<&str>, scan: &mut Scan) {
    let kind = fact.kind.as_str();
    let payload = &fact.payload;
    // current describes the write, not the snapshot. The end transaction can already
    // have left RUNNING when it publishes this attempt's own final sample.
    let public = kind.starts_with("public.");
    if (public || matches!(kind, "attempt.moved" | "attempt.provider_reset"))
        && let Some(latest) = &binding.resolved_model
        && payload["attempt_id"].as_str() != Some(latest.attempt_id.as_str())
    {
        return;
    }
    if public {
        if binding.resolved_model.is_none() {
            let belongs = match (fallback, payload["attempt_id"].as_str()) {
                (Some(latest), Some(id)) => latest == id,
                _ => payload["current"] != false,
            };
            if !belongs {
                return;
            }
        }
        if let Some(model) = payload["model"].as_str().filter(|m| !m.is_empty())
            && session_matches(payload, binding.session_id.as_deref())
        {
            scan.resolved_model = Some(model.to_owned());
        }
    }
    let at = || Some(fact.created_at.clone());
    match kind {
        "public.tool_started" => {
            if let Some(block_id) = block_id(payload) {
                open_block(&mut scan.tools, block_id);
            }
            scan.waiting = None;
            scan.last_activity = at();
        }
        "public.tool_completed" => {
            close_matching(&mut scan.tools, block_id(payload).as_deref());
            scan.closed = true;
            scan.waiting = None;
            scan.last_activity = at();
        }
        "public.message" => {
            if payload["speaker"].as_str() == Some("assistant") {
                if let Some(text) = payload["text"].as_str()
                    && !text.is_empty()
                {
                    scan.analysis = Some(text.to_owned());
                }
                scan.last_activity = at();
            }
        }
        "task.retry_scheduled" | "attempt.provider_reset" => {
            scan.waiting = Some(Wait::Service);
            scan.last_activity = at();
        }
        "attempt.moved" => match payload["to"].as_str() {
            // An attempt boundary closes what the attempt left open, ends a wait and ends the
            // previous attempt's idle (M4T06S3-500).
            Some("STARTING" | "RUNNING") => {
                scan.tools.clear();
                scan.compactions.clear();
                scan.analysis = None;
                scan.usage = None;
                scan.usage_mismatched = false;
                scan.compacted = false;
                scan.resolved_model = None;
                scan.waiting = None;
                scan.closed = false;
                scan.boundary = true;
            }
            Some("SETTLED" | "FAILED" | "CANCELLED") => {
                scan.tools.clear();
                scan.compactions.clear();
                scan.waiting = None;
                scan.closed = true;
                scan.boundary = true;
                scan.last_activity = at();
            }
            _ => {}
        },
        _ if is_usage(kind, payload) => {
            if session_matches(payload, binding.session_id.as_deref()) {
                scan.usage = Some(usage_snap(payload));
                scan.compacted = false;
                scan.usage_mismatched = false;
            } else {
                scan.usage_mismatched = true;
            }
            scan.last_activity = at();
        }
        "public.activity" => {
            scan.last_activity = at();
            match payload["activity"].as_str() {
                Some("compacting" | "compaction_start") => {
                    if let Some(block_id) = block_id(payload) {
                        open_block(&mut scan.compactions, block_id);
                    }
                    scan.waiting = None;
                }
                Some("compaction_completed" | "compaction_end") => {
                    scan.compacted = true;
                    close_compaction(&mut scan.compactions, block_id(payload).as_deref());
                    scan.closed = true;
                    scan.waiting = None;
                }
                Some("auto_retry_start") => scan.waiting = Some(Wait::Service),
                Some("auto_retry_end") => scan.waiting = None,
                // planning and any other string do not classify.
                _ => {}
            }
        }
        _ => {}
    }
}

fn state_of(
    binding: &BindingInput,
    attempts: &[AttemptInput],
    scan: &Scan,
    window_full: bool,
) -> (Option<String>, Option<String>, Option<String>) {
    match scan.waiting {
        Some(Wait::Service) => return (Some(WAITING_SERVICE.to_owned()), None, None),
        Some(Wait::Queue) if !started(attempts, &binding.role, binding.role_epoch) => {
            return (Some(QUEUED.to_owned()), None, None);
        }
        _ => {}
    }
    if !scan.tools.is_empty() {
        return (Some(TOOL_RUNNING.to_owned()), None, scan.analysis.clone());
    }
    if !scan.compactions.is_empty() {
        return (Some(COMPACTING.to_owned()), None, None);
    }
    // A close proves idle only when this window is the whole history, or an attempt boundary
    // inside it cleared every older open tool. Otherwise an open start may sit outside a full
    // window: fall through to process_alive, Commander monitoring, or no state (BR-11).
    if scan.closed && (!window_full || scan.boundary) {
        return (Some(IDLE.to_owned()), None, None);
    }
    if running_with_pid(attempts, &binding.role, binding.role_epoch) {
        return (
            Some(UNKNOWN.to_owned()),
            Some(PROCESS_ALIVE.to_owned()),
            None,
        );
    }
    if binding.role == "commander" && !in_flight(attempts, &binding.role, binding.role_epoch) {
        return (Some(MONITORING.to_owned()), None, None);
    }
    (None, None, None)
}

fn context_of(usage: &UsageSnap) -> Option<ContextUse> {
    let used = usage.used?;
    let limit = usage.limit.filter(|limit| *limit > 0)?;
    let percent = u64::try_from(u128::from(used).saturating_mul(100) / u128::from(limit)).ok()?;
    Some(ContextUse {
        used,
        limit,
        percent,
    })
}

fn session_matches(payload: &Value, binding_session: Option<&str>) -> bool {
    match (
        binding_session,
        payload.get("session_id").and_then(Value::as_str),
    ) {
        (Some(bound), Some(fact)) => bound == fact,
        _ => true,
    }
}

fn is_usage(kind: &str, payload: &Value) -> bool {
    kind == "public.usage"
        || (kind == "public.activity" && payload["activity"].as_str() == Some("usage"))
}

fn block_id(payload: &Value) -> Option<String> {
    payload["block_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn open_block(open: &mut Vec<OpenBlock>, block_id: String) {
    if !open.iter().any(|block| block.block_id == block_id) {
        open.push(OpenBlock { block_id });
    }
}

fn close_matching(open: &mut Vec<OpenBlock>, block_id: Option<&str>) {
    let Some(block_id) = block_id else {
        return;
    };
    if let Some(pos) = open.iter().position(|block| block.block_id == block_id) {
        open.remove(pos);
    }
}

/// A compaction end whose block id is not the open one still closes the latest open compaction.
/// Pi start and end ids differ; Codex start and end share `activity/{id}`.
fn close_compaction(open: &mut Vec<OpenBlock>, block_id: Option<&str>) {
    if let Some(block_id) = block_id
        && let Some(pos) = open.iter().position(|block| block.block_id == block_id)
    {
        open.remove(pos);
        return;
    }
    open.pop();
}

fn usage_snap(payload: &Value) -> UsageSnap {
    let usage = &payload["usage"];
    UsageSnap {
        used: json_u64(&usage["context_used"]),
        limit: json_u64(&usage["context_limit"]),
        cost: json_f64(&usage["cost_usd"]),
    }
}

fn json_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
}

fn json_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 0.0)
}

fn running_with_pid(attempts: &[AttemptInput], role: &str, epoch: i64) -> bool {
    attempts.iter().any(|attempt| {
        attempt.role == role
            && attempt.role_epoch == epoch
            && attempt.state == "RUNNING"
            && attempt.pid.is_some()
    })
}

/// A STARTING or RUNNING attempt of the binding: a queued task's binding is not queued then.
fn started(attempts: &[AttemptInput], role: &str, epoch: i64) -> bool {
    attempts.iter().any(|attempt| {
        attempt.role == role
            && attempt.role_epoch == epoch
            && matches!(attempt.state.as_str(), "STARTING" | "RUNNING")
    })
}

fn in_flight(attempts: &[AttemptInput], role: &str, epoch: i64) -> bool {
    attempts.iter().any(|attempt| {
        attempt.role == role
            && attempt.role_epoch == epoch
            && matches!(attempt.state.as_str(), "PREPARED" | "STARTING" | "RUNNING")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn binding(role: &str, epoch: i64) -> BindingInput {
        BindingInput {
            role: role.to_owned(),
            role_epoch: epoch,
            agent: Some("claude".to_owned()),
            session_id: None,
            resolved_model: None,
        }
    }

    /// A fact indexed under the payload's role and epoch (developer 1 when it names none, as the
    /// UI index gives an `attempt.moved` its attempt's).
    fn fact(seq: i64, kind: &str, payload: Value, at: &str) -> FactInput {
        FactInput {
            seq,
            kind: kind.to_owned(),
            role: payload["role"].as_str().unwrap_or("developer").to_owned(),
            role_epoch: payload["role_epoch"].as_i64().unwrap_or(1),
            payload,
            created_at: at.to_owned(),
        }
    }

    fn tool(seq: i64, kind: &str, block: &str, at: &str) -> FactInput {
        fact(
            seq,
            kind,
            json!({"role": "developer", "role_epoch": 1, "block_id": block}),
            at,
        )
    }

    fn row<'a>(view: &'a ActivityView, role: &str) -> &'a RoleActivity {
        view.bindings
            .iter()
            .find(|row| row.role == role)
            .unwrap_or_else(|| panic!("no {role}"))
    }

    /// Kills a projection that lets the summary replace tool_running. The summary is an assistant
    /// message of the binding: it moves last_activity_at (CTO ruling on M4T06S3-106).
    #[test]
    fn summary_stays_analysis_beside_the_open_tool() {
        let view = project(
            &[binding("developer", 1)],
            &[],
            &[
                tool(1, "public.tool_started", "tool/call-1", "t1"),
                fact(
                    2,
                    "public.message",
                    json!({"role": "developer", "role_epoch": 1, "speaker": "assistant", "text": "任务已完成"}),
                    "t-msg",
                ),
            ],
        );
        let dev = row(&view, "developer");
        assert_eq!(dev.state.as_deref(), Some(TOOL_RUNNING));
        assert_eq!(dev.last_activity_at, "t-msg");
        assert_eq!(dev.analysis.as_deref(), Some("任务已完成"));
    }

    /// Kills keeping t1 after the tool-end fact, and treating the end as still running.
    #[test]
    fn tool_end_is_idle_at_the_end_fact() {
        let view = project(
            &[binding("developer", 1)],
            &[AttemptInput {
                role: "developer".into(),
                role_epoch: 1,
                state: "RUNNING".into(),
                pid: Some(1),
                resolved_model: None,
            }],
            &[
                tool(1, "public.tool_started", "tool/call-1", "t1"),
                tool(2, "public.tool_completed", "tool/call-1", "t2"),
            ],
        );
        let dev = row(&view, "developer");
        assert_eq!(dev.state.as_deref(), Some(IDLE));
        assert_eq!(dev.last_activity_at, "t2");
        assert!(dev.analysis.is_none());
    }

    /// Kills counting an open tool and an open compaction as compacting. The tool wins.
    #[test]
    fn open_tool_wins_over_open_compaction() {
        let view = project(
            &[binding("developer", 1)],
            &[],
            &[
                fact(
                    1,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "compacting", "block_id": "activity/c"}),
                    "tc",
                ),
                tool(2, "public.tool_started", "tool/call-1", "tt"),
            ],
        );
        assert_eq!(row(&view, "developer").state.as_deref(), Some(TOOL_RUNNING));
    }

    /// Kills treating `compaction_completed` with nothing open as compacting.
    #[test]
    fn completed_compaction_alone_is_idle() {
        let view = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "compaction_completed", "block_id": "activity/c"}),
                "tc",
            )],
        );
        assert_eq!(row(&view, "developer").state.as_deref(), Some(IDLE));
    }

    /// Kills popping nothing when Pi's compaction end block id differs from the start.
    #[test]
    fn compaction_end_with_a_different_block_closes_the_open_one() {
        let view = project(
            &[binding("developer", 1)],
            &[],
            &[
                fact(
                    1,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "compaction_start", "block_id": "start"}),
                    "t1",
                ),
                fact(
                    2,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "compaction_end", "block_id": "end"}),
                    "t2",
                ),
            ],
        );
        let dev = row(&view, "developer");
        assert_eq!(dev.state.as_deref(), Some(IDLE));
        assert_eq!(dev.last_activity_at, "t2");
    }

    /// Kills deriving idle from process-alive, and from an unknown activity string. Pi's
    /// auto_retry_start is a service wait (CTO ruling on M4T06S3-102).
    #[test]
    fn process_alive_and_planning_are_not_idle() {
        let alive = AttemptInput {
            role: "developer".into(),
            role_epoch: 1,
            state: "RUNNING".into(),
            pid: Some(9),
            resolved_model: None,
        };
        let none = project(
            &[binding("developer", 1)],
            std::slice::from_ref(&alive),
            &[],
        );
        let dev = row(&none, "developer");
        assert_eq!(dev.state.as_deref(), Some(UNKNOWN));
        assert_eq!(dev.reason.as_deref(), Some(PROCESS_ALIVE));
        assert_eq!(dev.last_activity_at, UNKNOWN_TIME);
        assert!(dev.context.is_none());
        let planning = project(
            &[binding("developer", 1)],
            &[alive],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "planning"}),
                "tp",
            )],
        );
        assert_eq!(row(&planning, "developer").state.as_deref(), Some(UNKNOWN));
        let retry = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "auto_retry_start", "block_id": "r"}),
                "tr",
            )],
        );
        let retrying = row(&retry, "developer");
        assert_eq!(retrying.state.as_deref(), Some(WAITING_SERVICE));
        assert_eq!(retrying.last_activity_at, "tr");
    }

    /// Kills treating a commander with no attempt as idle.
    #[test]
    fn commander_without_a_turn_is_monitoring() {
        let view = project(&[binding("commander", 1)], &[], &[]);
        let commander = row(&view, "commander");
        assert_eq!(commander.state.as_deref(), Some(MONITORING));
        assert_eq!(commander.last_activity_at, UNKNOWN_TIME);
        assert!(commander.analysis.is_none());
    }

    /// Kills a percent of 0 when a side is missing, and a non-integer ratio.
    #[test]
    fn context_percent_needs_both_sides() {
        let full = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 25, "context_used": 25, "context_limit": 100, "cost_usd": 1.25}}),
                "tu",
            )],
        );
        assert_eq!(
            row(&full, "developer").context,
            Some(ContextUse {
                used: 25,
                limit: 100,
                percent: 25
            })
        );
        let no_used = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"context_limit": 100}}),
                "tu",
            )],
        );
        assert!(row(&no_used, "developer").context.is_none());
        let no_limit = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 10, "context_used": 10}}),
                "tu",
            )],
        );
        assert!(row(&no_limit, "developer").context.is_none());
    }

    /// CTXUSE-R-103: a current occupancy over the window is not capped.
    /// Hand: used 150, limit 100, 150*100/100 = 150. Accounting input 230 must not be read.
    #[test]
    fn context_percent_over_window_is_not_capped() {
        let over = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 230, "context_used": 150, "context_limit": 100, "cost_usd": 0.1}}),
                "tu",
            )],
        );
        assert_eq!(
            row(&over, "developer").context,
            Some(ContextUse {
                used: 150,
                limit: 100,
                percent: 150
            })
        );
    }

    /// Kills applying epoch 1's tokens to epoch 2, and summing the two costs.
    #[test]
    fn a_new_epoch_does_not_keep_the_old_usage() {
        let view = project(
            &[binding("developer", 2)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 25, "context_used": 25, "context_limit": 100, "cost_usd": 1.25}}),
                "t1",
            )],
        );
        let dev = row(&view, "developer");
        assert!(dev.context.is_none());
        assert!(view.cost.known.is_empty());
        assert_eq!(view.cost.missing.len(), 1);
        assert_eq!(view.cost.status, COST_UNKNOWN);
        let value = serde_json::to_value(&view.cost).expect("cost json");
        assert!(value.get("total").is_none());
    }

    /// Kills copying the other session's numbers onto this binding.
    #[test]
    fn a_session_mismatch_nulls_context_and_cost() {
        let mut bound = binding("developer", 1);
        bound.session_id = Some("sess-a".into());
        let view = project(
            &[bound],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "session_id": "sess-b", "activity": "usage", "usage": {"input_tokens": 25, "context_used": 25, "context_limit": 100, "cost_usd": 1.25}}),
                "tu",
            )],
        );
        assert!(row(&view, "developer").context.is_none());
        assert!(view.cost.known.is_empty());
    }

    /// Kills a single total in place of the known and missing identities.
    #[test]
    fn partial_cost_lists_both_sides_and_no_total() {
        let view = project(
            &[binding("developer", 1), binding("qa", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 25, "context_limit": 100, "cost_usd": 1.25}}),
                "tu",
            )],
        );
        assert_eq!(view.cost.status, KNOWN_PARTIAL);
        assert_eq!(view.cost.known.len(), 1);
        assert_eq!(view.cost.known[0].cost_usd, 1.25);
        assert_eq!(view.cost.missing[0].role, "qa");
        let value = serde_json::to_value(&view.cost).expect("cost json");
        assert!(value.get("total").is_none());
        assert!(
            value
                .as_object()
                .expect("object")
                .keys()
                .all(|key| !key.contains("total"))
        );
    }

    fn moved(seq: i64, to: &str, at: &str) -> FactInput {
        fact(
            seq,
            "attempt.moved",
            json!({"attempt_id": "a1", "to": to}),
            at,
        )
    }

    fn mark(seq: i64, wait: Wait, at: &str) -> RoleMark {
        RoleMark {
            role: "developer".into(),
            seq,
            at: at.into(),
            wait,
        }
    }

    fn attempt(state: &str) -> AttemptInput {
        AttemptInput {
            role: "developer".into(),
            role_epoch: 1,
            state: state.into(),
            pid: Some(7),
            resolved_model: None,
        }
    }

    /// M4T06S3-102: a retry or a provider reset of the binding is a service wait at its commit
    /// time; the next attempt start ends it, a tool fact ends it, an older wait does not count.
    #[test]
    fn a_service_wait_is_the_newest_fact_until_an_attempt_starts() {
        for kind in ["task.retry_scheduled", "attempt.provider_reset"] {
            let waiting = project(
                &[binding("developer", 1)],
                &[],
                &[
                    tool(1, "public.tool_started", "tool/a", "t1"),
                    moved(2, "FAILED", "t2"),
                    fact(3, kind, json!({"attempt_id": "a1"}), "t3"),
                ],
            );
            let dev = row(&waiting, "developer");
            assert_eq!(dev.state.as_deref(), Some(WAITING_SERVICE), "{kind}");
            assert_eq!(dev.last_activity_at, "t3");
            let restarted = project(
                &[binding("developer", 1)],
                &[attempt("STARTING")],
                &[
                    fact(3, kind, json!({"attempt_id": "a1"}), "t3"),
                    moved(4, "STARTING", "t4"),
                ],
            );
            let dev = row(&restarted, "developer");
            assert_ne!(dev.state.as_deref(), Some(WAITING_SERVICE), "{kind}");
            assert_eq!(
                dev.last_activity_at, "t3",
                "an attempt start is not an activity fact"
            );
            let tooled = project(
                &[binding("developer", 1)],
                &[],
                &[
                    fact(3, kind, json!({"attempt_id": "a1"}), "t3"),
                    tool(4, "public.tool_started", "tool/b", "t4"),
                ],
            );
            assert_eq!(
                row(&tooled, "developer").state.as_deref(),
                Some(TOOL_RUNNING)
            );
        }
    }

    /// M4T06S3-102: the Run's run.waiting naming the role's task is a service wait; Pi's
    /// auto_retry_end ends its own wait.
    #[test]
    fn run_waiting_marks_and_auto_retry_end() {
        let marked = project_with(
            &[binding("developer", 1), binding("qa", 1)],
            &[],
            &[tool(1, "public.tool_completed", "tool/a", "t1")],
            &[mark(2, Wait::Service, "t2")],
        );
        let dev = row(&marked, "developer");
        assert_eq!(dev.state.as_deref(), Some(WAITING_SERVICE));
        assert_eq!(dev.last_activity_at, "t2");
        assert!(row(&marked, "qa").state.is_none(), "another role's mark");
        let ended = project(
            &[binding("developer", 1)],
            &[],
            &[
                fact(
                    1,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "auto_retry_start"}),
                    "t1",
                ),
                fact(
                    2,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "auto_retry_end"}),
                    "t2",
                ),
            ],
        );
        let dev = row(&ended, "developer");
        assert!(dev.state.is_none(), "{dev:?}");
        assert_eq!(dev.last_activity_at, "t2");
    }

    /// M4T06S3-102: a queue mark is queued while the binding has no STARTING/RUNNING attempt;
    /// a PREPARED attempt does not end it, a newer binding fact does.
    #[test]
    fn a_queue_mark_is_queued_without_a_started_attempt() {
        let queued = project_with(
            &[binding("developer", 1)],
            &[attempt("PREPARED")],
            &[],
            &[mark(5, Wait::Queue, "t5")],
        );
        let dev = row(&queued, "developer");
        assert_eq!(dev.state.as_deref(), Some(QUEUED));
        assert_eq!(dev.last_activity_at, "t5");
        let started = project_with(
            &[binding("developer", 1)],
            &[attempt("RUNNING")],
            &[],
            &[mark(5, Wait::Queue, "t5")],
        );
        assert_ne!(row(&started, "developer").state.as_deref(), Some(QUEUED));
        let later = project_with(
            &[binding("developer", 1)],
            &[],
            &[tool(6, "public.tool_completed", "tool/a", "t6")],
            &[mark(5, Wait::Queue, "t5")],
        );
        let dev = row(&later, "developer");
        assert_eq!(dev.state.as_deref(), Some(IDLE));
        assert_eq!(dev.last_activity_at, "t6");
    }

    /// M4T06S3-107: a terminal attempt with no newer fact is idle at the terminal fact's time,
    /// whether or not it had a tool end, and closes a tool it left open.
    #[test]
    fn a_terminal_attempt_is_idle_at_its_time() {
        for to in ["SETTLED", "FAILED", "CANCELLED"] {
            let bare = project(&[binding("developer", 1)], &[], &[moved(1, to, "tz")]);
            let dev = row(&bare, "developer");
            assert_eq!(dev.state.as_deref(), Some(IDLE), "{to}");
            assert_eq!(dev.last_activity_at, "tz");
            let open = project(
                &[binding("developer", 1)],
                &[],
                &[
                    tool(1, "public.tool_started", "tool/a", "t1"),
                    moved(2, to, "tz"),
                ],
            );
            let dev = row(&open, "developer");
            assert_eq!(dev.state.as_deref(), Some(IDLE), "{to}");
            assert_eq!(dev.last_activity_at, "tz");
        }
        let unknown_effect = project(
            &[binding("developer", 1)],
            &[],
            &[moved(1, "UNKNOWN_EFFECT", "tz")],
        );
        assert!(row(&unknown_effect, "developer").state.is_none());
    }

    /// One history of the M4T06S3-500 boundary test and the state and time it shows.
    struct Case {
        name: &'static str,
        facts: Vec<FactInput>,
        marks: Vec<RoleMark>,
        state: Option<&'static str>,
        at: &'static str,
    }

    fn case(
        name: &'static str,
        facts: Vec<FactInput>,
        marks: Vec<RoleMark>,
        state: Option<&'static str>,
        at: &'static str,
    ) -> Case {
        Case {
            name,
            facts,
            marks,
            state,
            at,
        }
    }

    fn developer_activity(seq: i64, what: &str, at: &str) -> FactInput {
        fact(
            seq,
            "public.activity",
            json!({"role": "developer", "role_epoch": 1, "activity": what, "block_id": "activity/c"}),
            at,
        )
    }

    /// M4T06S3-500: a new attempt's start (`attempt.moved` to STARTING or RUNNING) ends what the
    /// previous attempt left: its idle (a tool end, a compaction end or its terminal fact), as it
    /// already ended an open tool, an open compaction, a service wait and a queue. With no newer
    /// fact of the binding the RUNNING attempt with a pid is unknown / process_alive and a
    /// STARTING one has no state; last_activity_at stays the newest activity fact, since a start
    /// is not one. A newer fact of the new attempt classifies as usual.
    #[test]
    fn m4t06s3_500_a_new_attempt_ends_the_previous_attempts_state() {
        let activity = developer_activity;
        // What the previous attempt left (no attempt in flight), its newest activity fact at "tz".
        let previous = [
            case(
                "terminal",
                vec![moved(1, "FAILED", "tz")],
                vec![],
                Some(IDLE),
                "tz",
            ),
            case(
                "tool end, then settled",
                vec![
                    tool(1, "public.tool_started", "tool/a", "t1"),
                    tool(2, "public.tool_completed", "tool/a", "t2"),
                    moved(3, "SETTLED", "tz"),
                ],
                vec![],
                Some(IDLE),
                "tz",
            ),
            case(
                "compaction end, then cancelled",
                vec![
                    activity(1, "compaction_start", "t1"),
                    activity(2, "compaction_end", "t2"),
                    moved(3, "CANCELLED", "tz"),
                ],
                vec![],
                Some(IDLE),
                "tz",
            ),
            case(
                "tool end, no terminal",
                vec![
                    tool(1, "public.tool_started", "tool/a", "t1"),
                    tool(2, "public.tool_completed", "tool/a", "tz"),
                ],
                vec![],
                Some(IDLE),
                "tz",
            ),
            case(
                "open tool",
                vec![tool(1, "public.tool_started", "tool/a", "tz")],
                vec![],
                Some(TOOL_RUNNING),
                "tz",
            ),
            case(
                "open compaction",
                vec![activity(1, "compacting", "tz")],
                vec![],
                Some(COMPACTING),
                "tz",
            ),
            case(
                "retry scheduled",
                vec![
                    moved(1, "FAILED", "t1"),
                    fact(2, "task.retry_scheduled", json!({"attempt_id": "a1"}), "tz"),
                ],
                vec![],
                Some(WAITING_SERVICE),
                "tz",
            ),
            case(
                "run.waiting",
                vec![moved(1, "FAILED", "t1")],
                vec![mark(2, Wait::Service, "tz")],
                Some(WAITING_SERVICE),
                "tz",
            ),
            case(
                "queued",
                vec![moved(1, "SETTLED", "t1")],
                vec![mark(2, Wait::Queue, "tz")],
                Some(QUEUED),
                "tz",
            ),
        ];
        for before in previous {
            let name = before.name;
            let view = project_with(
                &[binding("developer", 1)],
                &[],
                &before.facts,
                &before.marks,
            );
            let dev = row(&view, "developer");
            assert_eq!(dev.state.as_deref(), before.state, "{name}: {dev:?}");
            assert_eq!(dev.last_activity_at, before.at, "{name}");
            let marks = before.marks;
            let mut facts = before.facts;
            facts.push(moved(10, "STARTING", "ts"));
            let starting = project_with(
                &[binding("developer", 1)],
                &[attempt("STARTING")],
                &facts,
                &marks,
            );
            let dev = row(&starting, "developer");
            assert_eq!(
                (dev.state.as_deref(), dev.reason.as_deref()),
                (None, None),
                "{name}: a STARTING attempt and no newer fact: {dev:?}"
            );
            assert_eq!(dev.last_activity_at, "tz", "{name}");
            facts.push(moved(11, "RUNNING", "tr"));
            let running = project_with(
                &[binding("developer", 1)],
                &[attempt("RUNNING")],
                &facts,
                &marks,
            );
            let dev = row(&running, "developer");
            assert_eq!(
                (dev.state.as_deref(), dev.reason.as_deref()),
                (Some(UNKNOWN), Some(PROCESS_ALIVE)),
                "{name}: a RUNNING attempt with a pid and no newer fact: {dev:?}"
            );
            assert_eq!(dev.last_activity_at, "tz", "{name}");
            assert!(dev.analysis.is_none(), "{name}");
            // A newer fact of the new attempt (RUNNING with its pid): the usual rules.
            let newer = [
                case(
                    "tool start",
                    vec![tool(12, "public.tool_started", "tool/b", "tn")],
                    vec![],
                    Some(TOOL_RUNNING),
                    "tn",
                ),
                case(
                    "tool end",
                    vec![
                        tool(12, "public.tool_started", "tool/b", "tn"),
                        tool(13, "public.tool_completed", "tool/b", "te"),
                    ],
                    vec![],
                    Some(IDLE),
                    "te",
                ),
                case(
                    "compaction",
                    vec![activity(12, "compaction_start", "tn")],
                    vec![],
                    Some(COMPACTING),
                    "tn",
                ),
                case(
                    "provider reset",
                    vec![fact(
                        12,
                        "attempt.provider_reset",
                        json!({"attempt_id": "a2"}),
                        "tn",
                    )],
                    vec![],
                    Some(WAITING_SERVICE),
                    "tn",
                ),
                case(
                    "native auto-retry",
                    vec![activity(12, "auto_retry_start", "tn")],
                    vec![],
                    Some(WAITING_SERVICE),
                    "tn",
                ),
                case(
                    "a newer queue mark while started",
                    vec![],
                    vec![mark(12, Wait::Queue, "tn")],
                    Some(UNKNOWN),
                    "tn",
                ),
                case(
                    "assistant message",
                    vec![fact(
                        12,
                        "public.message",
                        json!({"role": "developer", "role_epoch": 1, "speaker": "assistant", "text": "x"}),
                        "tn",
                    )],
                    vec![],
                    Some(UNKNOWN),
                    "tn",
                ),
            ];
            for after in newer {
                let what = after.name;
                let mut all = facts.clone();
                all.extend(after.facts);
                let mut all_marks = marks.clone();
                all_marks.extend(after.marks);
                let view = project_with(
                    &[binding("developer", 1)],
                    &[attempt("RUNNING")],
                    &all,
                    &all_marks,
                );
                let dev = row(&view, "developer");
                assert_eq!(
                    dev.state.as_deref(),
                    after.state,
                    "{name}, then {what}: {dev:?}"
                );
                assert_eq!(dev.last_activity_at, after.at, "{name}, then {what}");
            }
            // The new attempt's own terminal fact, no longer in flight: idle at its time.
            let mut all = facts.clone();
            all.push(moved(12, "SETTLED", "tn"));
            let view = project_with(&[binding("developer", 1)], &[], &all, &marks);
            let dev = row(&view, "developer");
            assert_eq!(
                dev.state.as_deref(),
                Some(IDLE),
                "{name}, then settled: {dev:?}"
            );
            assert_eq!(dev.last_activity_at, "tn", "{name}, then settled");
        }
        // The commander's binding has the same boundary.
        let commander = |seq: i64, to: &str, at: &str| FactInput {
            seq,
            kind: "attempt.moved".into(),
            payload: json!({"attempt_id": "c2", "to": to}),
            created_at: at.into(),
            role: "commander".into(),
            role_epoch: 1,
        };
        let running = AttemptInput {
            role: "commander".into(),
            ..attempt("RUNNING")
        };
        let view = project(
            &[binding("commander", 1)],
            std::slice::from_ref(&running),
            &[
                commander(1, "SETTLED", "tz"),
                commander(2, "STARTING", "ts"),
                commander(3, "RUNNING", "tr"),
            ],
        );
        let lead = row(&view, "commander");
        assert_eq!(
            (lead.state.as_deref(), lead.reason.as_deref()),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "{lead:?}"
        );
        assert_eq!(lead.last_activity_at, "tz");
    }

    /// M4T06S3-106: last_activity_at is the newest of the binding's tool, compaction, assistant
    /// message, public.activity (usage included) and wait facts; a user message is not one.
    #[test]
    fn last_activity_is_the_newest_activity_fact() {
        let view = project(
            &[binding("developer", 1)],
            &[],
            &[
                tool(1, "public.tool_completed", "tool/a", "t1"),
                fact(
                    2,
                    "public.activity",
                    json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 1}}),
                    "t2",
                ),
                fact(
                    3,
                    "public.message",
                    json!({"role": "developer", "role_epoch": 1, "speaker": "user", "text": "hi"}),
                    "t3",
                ),
            ],
        );
        let dev = row(&view, "developer");
        assert_eq!(dev.state.as_deref(), Some(IDLE));
        assert_eq!(dev.last_activity_at, "t2");
        let messaged = project(
            &[binding("developer", 1)],
            &[],
            &[fact(
                1,
                "public.message",
                json!({"role": "developer", "role_epoch": 1, "speaker": "assistant", "text": "ok"}),
                "t1",
            )],
        );
        let dev = row(&messaged, "developer");
        assert!(dev.state.is_none());
        assert_eq!(dev.last_activity_at, "t1");
    }

    /// M4-T06 S4: resolved_model comes from matching epoch facts/attempts only; unknown reasons
    /// distinguish no_usage, missing_used, missing_limit, identity_mismatch, and no_cost_usd.
    #[test]
    fn resolved_model_and_unknown_reasons_are_explicit() {
        let mut qa = binding("qa", 1);
        qa.agent = Some("pi".into());
        qa.session_id = Some("s-qa".into());
        let view = project(
            &[qa.clone()],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({
                    "role": "qa",
                    "role_epoch": 1,
                    "session_id": "s-qa",
                    "activity": "usage",
                    "model": "resolved-Y",
                    "usage": {"input_tokens": 10, "context_used": 10}
                }),
                "tu",
            )],
        );
        let r = row(&view, "qa");
        assert_eq!(r.resolved_model.as_deref(), Some("resolved-Y"));
        assert!(r.context.is_none());
        assert_eq!(r.context_unknown_reason.as_deref(), Some("missing_limit"));
        assert_eq!(view.cost.missing[0].reason, "no_cost_usd");

        let mismatch = project(
            &[qa],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({
                    "role": "qa",
                    "role_epoch": 1,
                    "session_id": "s-other",
                    "activity": "usage",
                    "model": "other-model",
                    "usage": {"input_tokens": 10, "context_used": 10, "context_limit": 100, "cost_usd": 0.5}
                }),
                "tu",
            )],
        );
        let rm = row(&mismatch, "qa");
        assert!(rm.resolved_model.is_none());
        assert!(rm.context.is_none());
        assert_eq!(
            rm.context_unknown_reason.as_deref(),
            Some("identity_mismatch")
        );
        assert_eq!(mismatch.cost.missing[0].reason, "identity_mismatch");
    }

    /// One binding's facts numbering `WINDOW` are a full window: the projection's `covered` flag.
    const FULL_WINDOW: i64 = WINDOW as i64;

    /// Latest `FULL_WINDOW` `tool_completed` rows of block B: tool A's start, and B's start, are
    /// outside the window the projection would pass in.
    fn full_window_of_b_completions() -> Vec<FactInput> {
        (1..=FULL_WINDOW)
            .map(|seq| tool(seq, "public.tool_completed", "tool/B", "tb"))
            .collect()
    }

    /// REQ-014 / BR-11. Kills reporting idle whenever a tool end set `closed`. A full window with
    /// no attempt boundary has not proved the close: an older tool start may lie outside it.
    /// The projection variant of this name drives the same history through real SQL.
    #[test]
    fn test_014_04_a_parallel_tool_outside_a_full_window_is_not_idle() {
        let window = full_window_of_b_completions();
        let running = project(&[binding("developer", 1)], &[attempt("RUNNING")], &window);
        let dev = row(&running, "developer");
        assert_eq!(
            (dev.state.as_deref(), dev.reason.as_deref()),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "full window, no attempt boundary, attempt running with a pid: {dev:?}"
        );
        let commander_window: Vec<FactInput> = (1..=FULL_WINDOW)
            .map(|seq| {
                fact(
                    seq,
                    "public.tool_completed",
                    json!({"role": "commander", "role_epoch": 1, "block_id": "tool/B"}),
                    "tb",
                )
            })
            .collect();
        let commander = project(&[binding("commander", 1)], &[], &commander_window);
        let lead = row(&commander, "commander");
        assert_eq!(
            (lead.state.as_deref(), lead.reason.as_deref()),
            (Some(MONITORING), None),
            "full window, no boundary, Commander with no in-flight attempt: {lead:?}"
        );
        let none = project(&[binding("developer", 1)], &[], &window);
        let dev = row(&none, "developer");
        assert_eq!(
            (dev.state.as_deref(), dev.reason.as_deref()),
            (None, None),
            "full window, no boundary, no running attempt: {dev:?}"
        );
    }

    /// REQ-014 / BR-11. Green guard. Kills "never idle on a full window" and "a boundary inside
    /// the window is ignored": (a) a window that is not full still goes idle when B is done;
    /// (b) a full window that holds `attempt.moved` RUNNING, then a tool start and its completion,
    /// still goes idle.
    #[test]
    fn test_014_04_full_window_with_a_boundary_or_a_partial_window_still_reports_idle() {
        let partial = project(
            &[binding("developer", 1)],
            &[attempt("RUNNING")],
            &[
                tool(1, "public.tool_started", "tool/B", "t1"),
                tool(2, "public.tool_completed", "tool/B", "t2"),
            ],
        );
        let dev = row(&partial, "developer");
        assert_eq!(
            dev.state.as_deref(),
            Some(IDLE),
            "window not full, B done: {dev:?}"
        );
        assert!(dev.reason.is_none(), "{dev:?}");

        let mut facts = Vec::with_capacity(FULL_WINDOW as usize);
        for seq in 1..=FULL_WINDOW - 3 {
            facts.push(fact(
                seq,
                "public.message",
                json!({"role": "developer", "role_epoch": 1, "speaker": "assistant", "text": "m"}),
                "tm",
            ));
        }
        facts.push(moved(FULL_WINDOW - 2, "RUNNING", "tr"));
        facts.push(tool(FULL_WINDOW - 1, "public.tool_started", "tool/B", "ts"));
        facts.push(tool(FULL_WINDOW, "public.tool_completed", "tool/B", "te"));
        assert_eq!(facts.len(), FULL_WINDOW as usize, "the window is full");
        let full = project(&[binding("developer", 1)], &[attempt("RUNNING")], &facts);
        let dev = row(&full, "developer");
        assert_eq!(
            dev.state.as_deref(),
            Some(IDLE),
            "full window holding attempt.moved RUNNING, then the tool's start and completion: {dev:?}"
        );
        assert!(dev.reason.is_none(), "{dev:?}");
        assert_eq!(dev.last_activity_at, "te");
    }

    /// REQ-014 / BR-11. Green guard. Kills each end part toggling the block back open: ten
    /// `tool_completed` rows after X's start leave X closed (idle when X is alone; an even toggle
    /// would leave it running), and parallel tool Y stays running.
    #[test]
    fn test_014_04_many_end_parts_of_one_tool_close_it_once() {
        let mut only_x = vec![tool(1, "public.tool_started", "tool/X", "t0")];
        for n in 0..10 {
            only_x.push(tool(2 + n, "public.tool_completed", "tool/X", "tx"));
        }
        let closed = project(&[binding("developer", 1)], &[], &only_x);
        let closed_row = row(&closed, "developer");
        assert_eq!(
            (closed_row.state.as_deref(), closed_row.reason.as_deref()),
            (Some(IDLE), None),
            "ten end parts of X close it once: {closed_row:?}"
        );
        let mut both = vec![
            tool(1, "public.tool_started", "tool/X", "t0"),
            tool(2, "public.tool_started", "tool/Y", "t1"),
        ];
        for n in 0..10 {
            both.push(tool(3 + n, "public.tool_completed", "tool/X", "tx"));
        }
        let running = project(&[binding("developer", 1)], &[], &both);
        let running_row = row(&running, "developer");
        assert_eq!(
            (running_row.state.as_deref(), running_row.reason.as_deref()),
            (Some(TOOL_RUNNING), None),
            "parallel tool Y stays running: {running_row:?}"
        );
    }

    /// `n` `tool_completed` rows of one block, indexed under `role` at epoch 1. No attempt move.
    fn completions(role: &str, n: usize) -> Vec<FactInput> {
        (1..=i64::try_from(n).expect("n fits"))
            .map(|seq| {
                fact(
                    seq,
                    "public.tool_completed",
                    json!({"role": role, "role_epoch": 1, "block_id": "tool/B"}),
                    "tb",
                )
            })
            .collect()
    }

    /// Alternate `left` and `right`, rewriting seq so the two bindings' rows are interleaved.
    fn interleaved(left: &[FactInput], right: &[FactInput]) -> Vec<FactInput> {
        let mut out = Vec::with_capacity(left.len() + right.len());
        let mut seq = 1_i64;
        let mut i = 0;
        let mut j = 0;
        while i < left.len() || j < right.len() {
            if i < left.len() {
                let mut fact = left[i].clone();
                fact.seq = seq;
                seq += 1;
                out.push(fact);
                i += 1;
            }
            if j < right.len() {
                let mut fact = right[j].clone();
                fact.seq = seq;
                seq += 1;
                out.push(fact);
                j += 1;
            }
        }
        out
    }

    fn pair<'a>(view: &'a ActivityView, role: &str) -> (Option<&'a str>, Option<&'a str>) {
        let row = row(view, role);
        (row.state.as_deref(), row.reason.as_deref())
    }

    /// REQ-014 / TSB-R-100. Kills a full window that is only exactly [`WINDOW`] rows: 255 of one
    /// binding's own facts are not full (`idle`); 256 and 257 with no attempt boundary stay
    /// `unknown` / `process_alive`. `project` forwards to `project_with`, so both entry points
    /// share this comparison.
    #[test]
    fn test_014_04_a_full_window_stays_full_at_256_and_257_facts() {
        assert_eq!(WINDOW, 256, "the pinned counts below are 255, 256 and 257");
        let running = [attempt("RUNNING")];
        let bindings = [binding("developer", 1)];
        let idle = project(&bindings, &running, &completions("developer", WINDOW - 1));
        assert_eq!(
            pair(&idle, "developer"),
            (Some(IDLE), None),
            "255 facts, no boundary, is not a full window: {idle:?}"
        );
        let full = project(&bindings, &running, &completions("developer", WINDOW));
        assert_eq!(
            pair(&full, "developer"),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "256 facts, no boundary: {full:?}"
        );
        let past = project(&bindings, &running, &completions("developer", WINDOW + 1));
        assert_eq!(
            pair(&past, "developer"),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "257 facts, no boundary, stays full: {past:?}"
        );
    }

    /// A full window: assistant messages, then `attempt.moved` to `to`, then one tool's start and
    /// completion. The move is the boundary under test; the completion is the close.
    fn full_window_with_move(to: &str) -> Vec<FactInput> {
        let mut facts = Vec::with_capacity(WINDOW);
        for seq in 1..=(WINDOW as i64) - 3 {
            facts.push(fact(
                seq,
                "public.message",
                json!({"role": "developer", "role_epoch": 1, "speaker": "assistant", "text": "m"}),
                "tm",
            ));
        }
        facts.push(moved((WINDOW as i64) - 2, to, "tr"));
        facts.push(tool(
            (WINDOW as i64) - 1,
            "public.tool_started",
            "tool/B",
            "ts",
        ));
        facts.push(tool(WINDOW as i64, "public.tool_completed", "tool/B", "te"));
        assert_eq!(facts.len(), WINDOW, "the window is full");
        facts
    }

    /// REQ-014 / TSB-R-101. Kills `rev-boundary-only-for-running`. A full window whose boundary is
    /// `attempt.moved` to STARTING, SETTLED, FAILED or CANCELLED, followed by that tool's own
    /// start and completion, is idle. UNKNOWN_EFFECT is not a boundary: the module documents the
    /// boundary set as those five states (plus RUNNING, covered by the guard above), and
    /// `apply_fact` leaves every other `to` unset. The same full window then stays
    /// `unknown` / `process_alive`.
    #[test]
    fn test_014_04_a_full_window_boundary_is_starting_or_a_terminal_move_not_unknown_effect() {
        let running = [attempt("RUNNING")];
        let bindings = [binding("developer", 1)];
        for to in ["STARTING", "SETTLED", "FAILED", "CANCELLED"] {
            let view = project(&bindings, &running, &full_window_with_move(to));
            assert_eq!(
                pair(&view, "developer"),
                (Some(IDLE), None),
                "full window, boundary attempt.moved {to}: {view:?}"
            );
        }
        let unknown = project(
            &bindings,
            &running,
            &full_window_with_move("UNKNOWN_EFFECT"),
        );
        assert_eq!(
            pair(&unknown, "developer"),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "UNKNOWN_EFFECT is not a boundary: {unknown:?}"
        );
    }

    /// REQ-014 / TSB-R-101. Kills `rev-boundary-from-another-binding` and
    /// `rev-window-full-counts-other-binding`. Facts of two bindings are interleaved. The other
    /// binding's `attempt.moved` does not bound this one, and its row count does not fill or
    /// empty this one's window.
    #[test]
    fn test_014_04_another_binding_does_not_fill_or_bound_this_window() {
        let running = [attempt("RUNNING")];
        let bindings = [binding("developer", 1), binding("qa", 1)];
        let qa_boundary = [fact(
            1,
            "attempt.moved",
            json!({"role": "qa", "role_epoch": 1, "attempt_id": "a-qa", "to": "SETTLED"}),
            "tq",
        )];
        let full = interleaved(&completions("developer", WINDOW), &qa_boundary);
        assert_eq!(full.len(), WINDOW + 1, "the other binding adds a row");
        let view = project(&bindings, &running, &full);
        assert_eq!(
            pair(&view, "developer"),
            (Some(UNKNOWN), Some(PROCESS_ALIVE)),
            "a full window stays unbounded by the other binding's move: {view:?}"
        );
        assert_eq!(
            pair(&view, "qa"),
            (Some(IDLE), None),
            "the other binding's own terminal move is idle, and this window does not fill it: {view:?}"
        );

        let qa_one = completions("qa", 1);
        let partial = interleaved(&completions("developer", WINDOW - 1), &qa_one);
        assert_eq!(partial.len(), WINDOW, "together they number WINDOW");
        let view = project(&bindings, &running, &partial);
        assert_eq!(
            pair(&view, "developer"),
            (Some(IDLE), None),
            "255 of this binding's facts are not full, whatever the other binding adds: {view:?}"
        );
        assert_eq!(
            pair(&view, "qa"),
            (Some(IDLE), None),
            "one fact of qa is not a full window: {view:?}"
        );
    }

    /// T11S2D5-R-105 / C2: activity_view reads context occupancy strictly from `context_used`
    /// with no fallback to `input_tokens`. Both an old payload lacking `context_used` and an
    /// explicit `context_used: null` report `context: None` and `reason: "missing_used"`.
    #[test]
    fn ctxuse_activity_view_rejects_missing_or_null_context_used_without_input_fallback() {
        let missing_key = project(
            &[binding("reviewer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({
                    "role": "reviewer",
                    "role_epoch": 1,
                    "activity": "usage",
                    "usage": {
                        "input_tokens": 397_490,
                        "context_limit": 258_400
                    }
                }),
                "t1",
            )],
        );
        let r_missing = row(&missing_key, "reviewer");
        assert_eq!(
            r_missing.context, None,
            "old event without context_used must never fall back to input_tokens"
        );
        assert_eq!(
            r_missing.context_unknown_reason.as_deref(),
            Some("missing_used"),
            "old event without context_used must report missing_used"
        );

        let explicit_null = project(
            &[binding("reviewer", 1)],
            &[],
            &[fact(
                1,
                "public.activity",
                json!({
                    "role": "reviewer",
                    "role_epoch": 1,
                    "activity": "usage",
                    "usage": {
                        "input_tokens": 397_490,
                        "context_used": null,
                        "context_limit": 258_400
                    }
                }),
                "t2",
            )],
        );
        let r_null = row(&explicit_null, "reviewer");
        assert_eq!(
            r_null.context, None,
            "explicit context_used=null must never fall back to input_tokens"
        );
        assert_eq!(
            r_null.context_unknown_reason.as_deref(),
            Some("missing_used"),
            "explicit context_used=null must report missing_used"
        );
    }

    // DC-CTXUSE H1-H6. AC-014-01/03/04: a binding can reuse the very same session.
    mod ctxhist {
        use super::*;

        fn developer() -> BindingInput {
            BindingInput {
                session_id: Some("same".into()),
                resolved_model: Some(AttemptModel {
                    attempt_id: "b".into(),
                    model: Some("row-b".into()),
                }),
                ..binding("developer", 1)
            }
        }

        fn movement(seq: i64, id: &str, to: &str) -> FactInput {
            fact(
                seq,
                "attempt.moved",
                json!({"attempt_id":id, "to":to}),
                "move",
            )
        }

        fn sample(
            seq: i64,
            id: &str,
            current: bool,
            used: u64,
            usd: f64,
            model: &str,
        ) -> FactInput {
            fact(
                seq,
                "public.activity",
                json!({
                    "attempt_id":id, "session_id":"same", "current":current, "activity":"usage",
                    "usage":{"input_tokens":used,"context_used":used,"context_limit":100,"cost_usd":usd}, "model":model
                }),
                if id == "a" { "time-a" } else { "time-b" },
            )
        }

        fn check_b(view: &ActivityView) {
            let b = row(view, "developer");
            assert_eq!(
                b.context,
                Some(ContextUse {
                    used: 40,
                    limit: 100,
                    percent: 40
                }),
                "{view:?}"
            );
            assert_eq!(view.cost.known.len(), 1);
            assert_eq!(view.cost.known[0].cost_usd, 0.2);
            assert_eq!(b.resolved_model.as_deref(), Some("model-b"));
            assert_eq!(b.last_activity_at, "time-b");
        }

        #[test]
        fn late_usage_cannot_replace_b() {
            // Identity wins even if a previously current fact is replayed out of order.
            for current in [false, true] {
                let facts = [
                    movement(1, "a", "SETTLED"),
                    movement(2, "b", "RUNNING"),
                    sample(4, "a", current, 90, 1.7, "old-model"),
                    sample(3, "b", true, 40, 0.2, "model-b"),
                ];
                let view = project(&[developer()], &[attempt("RUNNING")], &facts);
                check_b(&view);
                assert_eq!(facts[2].payload["usage"]["input_tokens"], 90);
            }
        }

        #[test]
        fn late_tool_cannot_start_work_for_b() {
            let facts = [
                movement(1, "b", "RUNNING"),
                sample(2, "b", true, 40, 0.2, "model-b"),
                fact(
                    3,
                    "public.tool_started",
                    json!({
                        "attempt_id":"a","session_id":"same","current":false,"block_id":"late"
                    }),
                    "late",
                ),
            ];
            let view = project(&[developer()], &[attempt("RUNNING")], &facts);
            let b = row(&view, "developer");
            assert_eq!(b.state.as_deref(), Some("unknown"), "{view:?}");
            assert_eq!(b.reason.as_deref(), Some("process_alive"));
            check_b(&view);
        }

        // AC-014-04 / M4T06S3-500-L1: A and B can occupy two reader slots.
        #[test]
        fn late_move_cannot_close_b_tool() {
            let facts = [
                movement(1, "a", "RUNNING"),
                movement(2, "b", "RUNNING"),
                fact(
                    3,
                    "public.tool_started",
                    json!({"attempt_id":"b","current":true,"session_id":"same","block_id":"tool-b"}),
                    "00:50",
                ),
                fact(
                    4,
                    "attempt.moved",
                    json!({"attempt_id":"a","to":"SETTLED"}),
                    "00:55",
                ),
            ];
            let view = project(&[developer()], &[attempt("RUNNING")], &facts);
            let b = row(&view, "developer");
            assert_eq!(
                (b.state.as_deref(), b.last_activity_at.as_str()),
                (Some("tool_running"), "00:50")
            );
        }

        #[test]
        fn provider_reset_applies_only_to_its_attempt() {
            for (id, state, time) in [
                ("a", "unknown", "time-b"),
                ("b", "waiting_service", "00:55"),
            ] {
                let facts = [
                    sample(1, "b", true, 40, 0.2, "model-b"),
                    fact(
                        2,
                        "attempt.provider_reset",
                        json!({"attempt_id":id}),
                        "00:55",
                    ),
                ];
                let view = project(&[developer()], &[attempt("RUNNING")], &facts);
                let b = row(&view, "developer");
                assert_eq!(
                    (b.state.as_deref(), b.last_activity_at.as_str()),
                    (Some(state), time)
                );
            }
        }

        // E-F2: a superseded terminal must not displace a run or task mark,
        // even when the retry payload names the attempt that prompted it.
        #[test]
        fn starts_keep_only_qualifying_activity_times() {
            let retry = fact(
                1,
                "task.retry_scheduled",
                json!({"attempt_id":"a"}),
                "retry",
            );
            for (facts, marks, expected) in [
                (vec![], vec![], "unknown"),
                (vec![retry], vec![], "retry"),
                (vec![], vec![mark(1, Wait::Service, "paced")], "paced"),
            ] {
                let mut facts = facts;
                facts.push(movement(2, "a", "SETTLED"));
                for (seq, state) in [(3, "STARTING"), (4, "RUNNING")] {
                    facts.push(movement(seq, "b", state));
                    let view = project_with(&[developer()], &[attempt(state)], &facts, &marks);
                    assert_eq!(
                        row(&view, "developer").last_activity_at,
                        expected,
                        "{state}"
                    );
                }
            }
        }

        // No session lookup. Pick B's own drain despite A's later sample and
        // the newer start of another epoch of the same role.
        #[test]
        fn unbound_drain_follows_the_latest_start_of_this_epoch() {
            let mut next_epoch = movement(7, "c", "STARTING");
            next_epoch.role_epoch = 2;
            let facts = [
                movement(1, "a", "RUNNING"),
                movement(2, "b", "RUNNING"),
                sample(3, "b", true, 25, 1.25, "model-b"),
                sample(4, "b", false, 30, 2.0, "model-b"),
                movement(5, "b", "SETTLED"),
                sample(6, "a", false, 90, 1.7, "old-model"),
                next_epoch,
            ];
            let view = project(&[binding("developer", 1)], &[], &facts);
            let b = row(&view, "developer");
            assert_eq!(
                (
                    b.context.as_ref().map(|ctx| ctx.percent),
                    view.cost.known[0].cost_usd
                ),
                (Some(30), 2.0)
            );
            assert_eq!(b.resolved_model.as_deref(), Some("model-b"));
        }

        #[test]
        fn new_attempt_has_no_sample() {
            let facts = [
                movement(1, "a", "RUNNING"),
                sample(2, "a", true, 25, 1.25, "old-model"),
                movement(3, "a", "SETTLED"),
                movement(4, "b", "STARTING"),
                movement(5, "b", "RUNNING"),
            ];
            for (state, prefix) in [("STARTING", &facts[..4]), ("RUNNING", &facts[..])] {
                // Also cover a legacy binding with no session lookup.
                for (dev, model) in [
                    (developer(), Some("row-b")),
                    (binding("developer", 1), None),
                ] {
                    let view = project(&[dev], &[attempt(state)], prefix);
                    let b = row(&view, "developer");
                    assert!(b.context.is_none(), "{state}: {view:?}");
                    assert_eq!(b.context_unknown_reason.as_deref(), Some("no_usage"));
                    assert!(view.cost.known.is_empty());
                    assert_eq!(view.cost.missing[0].reason, "no_usage");
                    assert_eq!(b.resolved_model.as_deref(), model);
                }
            }
        }

        #[test]
        fn incomplete_measurements_keep_their_reasons() {
            for (key, why) in [
                ("context_used", "missing_used"),
                ("context_limit", "missing_limit"),
            ] {
                let mut usage = sample(1, "b", true, 25, 1.25, "model-b");
                usage.payload["usage"][key] = Value::Null;
                let view = project(&[developer()], &[], &[usage]);
                let b = row(&view, "developer");
                assert!(b.context.is_none());
                assert_eq!(b.context_unknown_reason.as_deref(), Some(why));
            }
        }

        #[test]
        fn completed_compaction_invalidates_only_context() {
            for (start, end) in [
                ("compacting", "compaction_completed"),
                ("compaction_start", "compaction_end"),
            ] {
                let activity = |seq, what: &str| {
                    fact(
                        seq,
                        "public.activity",
                        json!({
                            "attempt_id":"b","session_id":"same","current":true,"block_id":"cmp","activity":what
                        }),
                        "compact",
                    )
                };
                let mut facts = vec![
                    sample(1, "b", true, 25, 1.25, "model-b"),
                    activity(2, start),
                ];
                let open = project(&[developer()], &[], &facts);
                assert_eq!(
                    row(&open, "developer")
                        .context
                        .as_ref()
                        .map(|ctx| ctx.percent),
                    Some(25)
                );
                facts.push(activity(3, end));
                let view = project(&[developer()], &[], &facts);
                let b = row(&view, "developer");
                assert!(b.context.is_none(), "{end}: {view:?}");
                assert_eq!(b.context_unknown_reason.as_deref(), Some("no_usage"));
                assert_eq!(view.cost.known[0].cost_usd, 1.25);
                assert_eq!(b.resolved_model.as_deref(), Some("model-b"));
                facts.push(sample(4, "b", true, 40, 0.2, "model-b"));
                check_b(&project(&[developer()], &[], &facts));
            }
        }

        #[test]
        fn full_window_keeps_only_own_final_sample() {
            let mut facts: Vec<_> = (1..255)
                .map(|seq| {
                    fact(
                        seq,
                        "public.message",
                        json!({"attempt_id":"b","speaker":"assistant","text":"work"}),
                        "earlier",
                    )
                })
                .collect();
            facts.push(sample(255, "b", false, 40, 0.2, "model-b"));
            facts.push(sample(256, "a", false, 90, 1.7, "old-model"));
            assert_eq!(facts.len(), 256);
            check_b(&project(&[developer()], &[], &facts));
        }

        #[test]
        fn history_cannot_change_analysis_compaction_or_wait() {
            let mut facts = vec![
                sample(1, "b", true, 40, 0.2, "model-b"),
                fact(
                    2,
                    "public.tool_started",
                    json!({"attempt_id":"b","block_id":"tool"}),
                    "time-b",
                ),
                fact(
                    3,
                    "public.message",
                    json!({"attempt_id":"b","speaker":"assistant","text":"B"}),
                    "time-b",
                ),
            ];
            for (kind, mut payload) in [
                ("public.message", json!({"speaker":"assistant","text":"A"})),
                ("public.tool_completed", json!({"block_id":"tool"})),
                ("public.activity", json!({"activity":"compaction_end"})),
                ("public.activity", json!({"activity":"auto_retry_start"})),
            ] {
                payload["attempt_id"] = json!("a");
                payload["current"] = json!(false);
                facts.push(fact(facts.len() as i64 + 1, kind, payload, "late"));
                let view = project(&[developer()], &[], &facts);
                let b = row(&view, "developer");
                assert_eq!(b.analysis.as_deref(), Some("B"), "{view:?}");
                assert_eq!(b.state.as_deref(), Some("tool_running"));
                check_b(&view);
            }
        }
    }
}
