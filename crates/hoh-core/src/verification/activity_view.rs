//! Classified activity and usage for one getRun (CR-028 §3 item 6, AC-014-04 host half).
//!
//! Pure: no I/O. The host loads committed public facts and calls [`project`]. A model summary is
//! `analysis` beside a determined tool state. It never changes that state and never changes
//! requirement acceptance (this function does not see acceptance).
//!
//! States come only from committed facts the producers actually write:
//! - an open `public.tool_started` (closed by `public.tool_completed` on the same `block_id`) is
//!   `tool_running`;
//! - an open compaction (`compacting` or `compaction_start`, closed by `compaction_completed` or
//!   `compaction_end`) is `compacting`;
//! - a tool end or a compaction end with nothing left open is `idle`;
//! - a RUNNING attempt that has a pid and no classifying fact is `unknown` / `process_alive`;
//! - a commander binding with no PREPARED, STARTING or RUNNING attempt is `monitoring`.
//!
//! `waiting_service` and `queued` are not derived. No supported native stream writes a wait or a
//! scheduler-queue activity (docs/m4-native-public-streams.md). Silence, process-alive and
//! `auto_retry` are not those states. An unknown activity string such as `planning` is not `idle`.
//!
//! Context percent is `input_tokens * 100 / context_limit` when both are present, the limit is
//! positive, and the fact's role epoch matches the binding. A session id on both sides that
//! differs is the same mismatch: context is null. Cost is `known_partial` when any binding has a
//! `cost_usd` and any does not. Missing dollars are listed. There is no total.

use serde::Serialize;
use serde_json::Value;

/// Determined activity: a tool call is open.
pub const TOOL_RUNNING: &str = "tool_running";
/// Determined activity: the last classifying fact closed the tool or the compaction, and nothing is open.
pub const IDLE: &str = "idle";
/// Determined activity: a compaction fact is open.
pub const COMPACTING: &str = "compacting";
/// Commander has no in-flight attempt.
pub const MONITORING: &str = "monitoring";
/// Process is alive and no classifying public fact determined a state.
pub const UNKNOWN: &str = "unknown";
/// Why [`UNKNOWN`]: the attempt row is RUNNING and names a pid. Not a measured activity.
pub const PROCESS_ALIVE: &str = "process_alive";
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
}

/// One attempt of the run. `pid` is the committed process id, absent when the row has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInput {
    pub role: String,
    pub role_epoch: i64,
    pub state: String,
    pub pid: Option<i64>,
}

/// One committed public fact at or before the getRun watermark, already restricted to the run.
#[derive(Debug, Clone, PartialEq)]
pub struct FactInput {
    pub seq: i64,
    pub kind: String,
    pub payload: Value,
    pub created_at: String,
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
    /// `tool_running`, `idle`, `compacting`, `monitoring`, `unknown`, or null when nothing classified.
    pub state: Option<String>,
    /// `process_alive` when `state` is `unknown` because only the process is alive. Otherwise null.
    pub reason: Option<String>,
    /// The committed time of the fact that determined `state`, or [`UNKNOWN_TIME`].
    pub last_activity_at: String,
    /// Assistant text beside `tool_running`. Null for every other state, including after the tool ends.
    pub analysis: Option<String>,
    /// Null when either side is missing, the limit is 0, or the fact is another identity.
    pub context: Option<ContextUse>,
}

/// `used` is `input_tokens`, `limit` is `context_limit`, `percent` is integer `used * 100 / limit`.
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

/// Classify every binding from `facts` (any order) and `attempts`.
pub fn project(
    bindings: &[BindingInput],
    attempts: &[AttemptInput],
    facts: &[FactInput],
) -> ActivityView {
    let mut ordered: Vec<&FactInput> = facts.iter().collect();
    ordered.sort_by_key(|fact| fact.seq);
    let mut known = Vec::new();
    let mut missing = Vec::new();
    let mut rows = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let scan = scan_binding(binding, &ordered);
        let (state, reason, last_activity_at, analysis) = state_of(binding, attempts, &scan);
        let context = scan.usage.as_ref().and_then(context_of);
        match scan.usage.as_ref().and_then(|usage| usage.cost) {
            Some(cost_usd) => known.push(KnownCost {
                role: binding.role.clone(),
                role_epoch: binding.role_epoch,
                agent: binding.agent.clone(),
                cost_usd,
            }),
            None => missing.push(MissingCost {
                role: binding.role.clone(),
                role_epoch: binding.role_epoch,
                agent: binding.agent.clone(),
            }),
        }
        rows.push(RoleActivity {
            role: binding.role.clone(),
            role_epoch: binding.role_epoch,
            agent: binding.agent.clone(),
            state,
            reason,
            last_activity_at,
            analysis,
            context,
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
    at: String,
}

struct UsageSnap {
    used: Option<u64>,
    limit: Option<u64>,
    cost: Option<f64>,
}

struct Scan {
    tools: Vec<OpenBlock>,
    compactions: Vec<OpenBlock>,
    last_close_at: Option<String>,
    analysis: Option<String>,
    usage: Option<UsageSnap>,
}

fn scan_binding(binding: &BindingInput, facts: &[&FactInput]) -> Scan {
    let mut scan = Scan {
        tools: Vec::new(),
        compactions: Vec::new(),
        last_close_at: None,
        analysis: None,
        usage: None,
    };
    for fact in facts {
        if !same_epoch(&fact.payload, &binding.role, binding.role_epoch) {
            continue;
        }
        apply_fact(binding, fact, &mut scan);
    }
    scan
}

fn apply_fact(binding: &BindingInput, fact: &FactInput, scan: &mut Scan) {
    let kind = fact.kind.as_str();
    let payload = &fact.payload;
    if kind == "public.tool_started" {
        if let Some(block_id) = block_id(payload) {
            open_block(&mut scan.tools, block_id, fact.created_at.clone());
        }
        return;
    }
    if kind == "public.tool_completed" {
        close_matching(&mut scan.tools, block_id(payload).as_deref());
        scan.last_close_at = Some(fact.created_at.clone());
        return;
    }
    if kind == "public.message" {
        if payload["speaker"].as_str() == Some("assistant")
            && let Some(text) = payload["text"].as_str()
            && !text.is_empty()
        {
            scan.analysis = Some(text.to_owned());
        }
        return;
    }
    if is_usage(kind, payload) {
        if session_matches(payload, binding.session_id.as_deref()) {
            scan.usage = Some(usage_snap(payload));
        }
        return;
    }
    if kind != "public.activity" {
        return;
    }
    match payload["activity"].as_str() {
        Some("compacting" | "compaction_start") => {
            if let Some(block_id) = block_id(payload) {
                open_block(&mut scan.compactions, block_id, fact.created_at.clone());
            }
        }
        Some("compaction_completed" | "compaction_end") => {
            close_compaction(&mut scan.compactions, block_id(payload).as_deref());
            scan.last_close_at = Some(fact.created_at.clone());
        }
        // auto_retry, planning, and any other string do not classify.
        _ => {}
    }
}

fn state_of(
    binding: &BindingInput,
    attempts: &[AttemptInput],
    scan: &Scan,
) -> (Option<String>, Option<String>, String, Option<String>) {
    if let Some(tool) = scan.tools.last() {
        return (
            Some(TOOL_RUNNING.to_owned()),
            None,
            tool.at.clone(),
            scan.analysis.clone(),
        );
    }
    if let Some(compaction) = scan.compactions.last() {
        return (
            Some(COMPACTING.to_owned()),
            None,
            compaction.at.clone(),
            None,
        );
    }
    if let Some(at) = &scan.last_close_at {
        return (Some(IDLE.to_owned()), None, at.clone(), None);
    }
    if running_with_pid(attempts, &binding.role, binding.role_epoch) {
        return (
            Some(UNKNOWN.to_owned()),
            Some(PROCESS_ALIVE.to_owned()),
            UNKNOWN_TIME.to_owned(),
            None,
        );
    }
    if binding.role == "commander" && !in_flight(attempts, &binding.role, binding.role_epoch) {
        return (
            Some(MONITORING.to_owned()),
            None,
            UNKNOWN_TIME.to_owned(),
            None,
        );
    }
    (None, None, UNKNOWN_TIME.to_owned(), None)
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

fn same_epoch(payload: &Value, role: &str, epoch: i64) -> bool {
    payload["role"].as_str() == Some(role) && payload["role_epoch"].as_i64() == Some(epoch)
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

fn open_block(open: &mut Vec<OpenBlock>, block_id: String, at: String) {
    if let Some(existing) = open.iter_mut().find(|block| block.block_id == block_id) {
        existing.at = at;
        return;
    }
    open.push(OpenBlock { block_id, at });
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
        used: json_u64(&usage["input_tokens"]),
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
        }
    }

    fn fact(seq: i64, kind: &str, payload: Value, at: &str) -> FactInput {
        FactInput {
            seq,
            kind: kind.to_owned(),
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

    /// Kills a projection that lets the summary replace tool_running or move t1.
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
        assert_eq!(dev.last_activity_at, "t1");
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

    /// Kills deriving idle from process-alive, and from an unknown activity string.
    #[test]
    fn process_alive_and_planning_are_not_idle() {
        let alive = AttemptInput {
            role: "developer".into(),
            role_epoch: 1,
            state: "RUNNING".into(),
            pid: Some(9),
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
        assert!(row(&retry, "developer").state.is_none());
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
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 25, "context_limit": 100, "cost_usd": 1.25}}),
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
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 10}}),
                "tu",
            )],
        );
        assert!(row(&no_limit, "developer").context.is_none());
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
                json!({"role": "developer", "role_epoch": 1, "activity": "usage", "usage": {"input_tokens": 25, "context_limit": 100, "cost_usd": 1.25}}),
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
                json!({"role": "developer", "role_epoch": 1, "session_id": "sess-b", "activity": "usage", "usage": {"input_tokens": 25, "context_limit": 100, "cost_usd": 1.25}}),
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
}
