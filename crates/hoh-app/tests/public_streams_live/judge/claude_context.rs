//! Independent Claude stream-json context-occupancy oracle (DC-CTXUSE Amendment 5 E1 & E3).
//!
//! Parses raw JSONL frames directly with `serde_json` using its own field list, with zero
//! imports from the producer crate (`hoh_agents`) and no shared key table, state machine,
//! set, counter, or default. A missing judge input is a refusal (`Err`), never a pass-through.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

// Own closed field list for Claude stream-json frames.
const KEY_TYPE: &str = "type";
const KEY_SUBTYPE: &str = "subtype";
const KEY_UUID: &str = "uuid";
const KEY_SESSION_ID: &str = "session_id";
const KEY_PARENT_TOOL_USE_ID: &str = "parent_tool_use_id";
const KEY_ERROR: &str = "error";
const KEY_IS_API_ERROR_MESSAGE: &str = "is_api_error_message";
const KEY_MESSAGE: &str = "message";
const KEY_ID: &str = "id";
const KEY_MODEL: &str = "model";
const KEY_USAGE: &str = "usage";
const KEY_INPUT_TOKENS: &str = "input_tokens";
const KEY_CACHE_CREATION_INPUT_TOKENS: &str = "cache_creation_input_tokens";
const KEY_CACHE_READ_INPUT_TOKENS: &str = "cache_read_input_tokens";
const KEY_OUTPUT_TOKENS: &str = "output_tokens";
const KEY_TOTAL_TOKENS: &str = "total_tokens";
const KEY_TOTAL_COST_USD: &str = "total_cost_usd";
const KEY_MODEL_USAGE: &str = "modelUsage";
const KEY_CANONICAL_MODEL: &str = "canonicalModel";
const KEY_CONTEXT_WINDOW: &str = "contextWindow";

const TYPE_SYSTEM: &str = "system";
const TYPE_ASSISTANT: &str = "assistant";
const TYPE_RESULT: &str = "result";
const SUBTYPE_INIT: &str = "init";
const SUBTYPE_COMPACT_BOUNDARY: &str = "compact_boundary";

/// Why a Claude result's current context occupancy is unknown under Amendment 5 E1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownWhy {
    NoSample,
    Compacted,
    SessionConflict,
    MalformedSession,
    MissingMessageId,
    MissingUsageField,
    UsageOverflow,
}

/// Independent context-occupancy verdict for one Claude `result` frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextVerdict {
    Known { used: u64, model: Option<String> },
    Unknown(UnknownWhy),
}

/// Full expected persisted usage JSON and occupancy verdict for a Claude `result` frame.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedClaudeResult {
    pub usage: Value,
    pub verdict: ContextVerdict,
}

/// Strict parsing of a `session_id` member: absent/empty vs valid string vs ill-typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionSlot<'a> {
    Absent,
    Valid(&'a str),
    Malformed,
}

/// Parsed record of a deduplicated raw Claude JSONL line that participates in E1 evaluation.
enum ParsedEvent {
    Init(SessionOwned),
    CompactBoundary,
    MainLoopAssistant {
        session: SessionOwned,
        message_id: Option<String>,
        model: Option<String>,
        usage_sum: Result<u64, UnknownWhy>,
    },
    Result {
        offset: u64,
        session: SessionOwned,
        accounting: AccountingFields,
        model_usage: Option<SingleModelWindow>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionOwned {
    Absent,
    Valid(String),
    Malformed,
}

struct AccountingFields {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cost_usd: Option<f64>,
}

struct SingleModelWindow {
    model_key: String,
    canonical_model: Option<String>,
    context_window: Option<u64>,
}

/// Split raw JSONL bytes into LF-terminated lines with 0-based frame ordinals.
/// Trailing bytes without a terminating LF are incomplete frames and are excluded.
fn complete_lines(raw: &[u8]) -> Vec<(u64, &[u8])> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut ordinal = 0u64;
    for (idx, &byte) in raw.iter().enumerate() {
        if byte == b'\n' {
            let line = &raw[start..idx];
            let trimmed = match line.strip_suffix(b"\r") {
                Some(without_cr) => without_cr,
                None => line,
            };
            lines.push((ordinal, trimmed));
            ordinal += 1;
            start = idx + 1;
        }
    }
    lines
}

fn read_session_slot(obj: &Map<String, Value>) -> SessionSlot<'_> {
    match obj.get(KEY_SESSION_ID) {
        None => SessionSlot::Absent,
        Some(Value::String(s)) if s.is_empty() => SessionSlot::Absent,
        Some(Value::String(s)) => SessionSlot::Valid(s.as_str()),
        Some(_) => SessionSlot::Malformed,
    }
}

fn own_session_slot(slot: SessionSlot<'_>) -> SessionOwned {
    match slot {
        SessionSlot::Absent => SessionOwned::Absent,
        SessionSlot::Valid(s) => SessionOwned::Valid(s.to_owned()),
        SessionSlot::Malformed => SessionOwned::Malformed,
    }
}

fn checked_context_total(msg_obj: &Map<String, Value>) -> Result<u64, UnknownWhy> {
    let Some(usage_obj) = msg_obj.get(KEY_USAGE).and_then(Value::as_object) else {
        return Err(UnknownWhy::MissingUsageField);
    };
    let Some(inp) = usage_obj.get(KEY_INPUT_TOKENS).and_then(Value::as_u64) else {
        return Err(UnknownWhy::MissingUsageField);
    };
    let Some(created) = usage_obj
        .get(KEY_CACHE_CREATION_INPUT_TOKENS)
        .and_then(Value::as_u64)
    else {
        return Err(UnknownWhy::MissingUsageField);
    };
    let Some(read) = usage_obj
        .get(KEY_CACHE_READ_INPUT_TOKENS)
        .and_then(Value::as_u64)
    else {
        return Err(UnknownWhy::MissingUsageField);
    };
    let Some(ab) = inp.checked_add(created) else {
        return Err(UnknownWhy::UsageOverflow);
    };
    match ab.checked_add(read) {
        Some(total) => Ok(total),
        None => Err(UnknownWhy::UsageOverflow),
    }
}

fn parse_accounting(obj: &Map<String, Value>) -> AccountingFields {
    let usage_obj = obj.get(KEY_USAGE).and_then(Value::as_object);
    let input_tokens = usage_obj.and_then(|u| u.get(KEY_INPUT_TOKENS).and_then(Value::as_u64));
    let output_tokens = usage_obj.and_then(|u| u.get(KEY_OUTPUT_TOKENS).and_then(Value::as_u64));
    let total_tokens = usage_obj.and_then(|u| u.get(KEY_TOTAL_TOKENS).and_then(Value::as_u64));
    let cost_usd = obj
        .get(KEY_TOTAL_COST_USD)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0);
    AccountingFields {
        input_tokens,
        output_tokens,
        total_tokens,
        cost_usd,
    }
}

fn parse_single_model_window(obj: &Map<String, Value>) -> Option<SingleModelWindow> {
    let models = obj.get(KEY_MODEL_USAGE).and_then(Value::as_object)?;
    if models.len() != 1 {
        return None;
    }
    let (model_key, entry) = models.iter().next()?;
    let entry_obj = entry.as_object()?;
    let canonical_model = entry_obj
        .get(KEY_CANONICAL_MODEL)
        .and_then(Value::as_str)
        .map(str::to_owned);
    let context_window = entry_obj.get(KEY_CONTEXT_WINDOW).and_then(Value::as_u64);
    Some(SingleModelWindow {
        model_key: model_key.clone(),
        canonical_model,
        context_window,
    })
}

fn parse_events(raw: &[u8]) -> Vec<ParsedEvent> {
    let mut events = Vec::new();
    let mut seen_uuids: BTreeSet<String> = BTreeSet::new();

    for (offset, bytes) in complete_lines(raw) {
        let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };
        if let Some(Value::String(uuid)) = obj.get(KEY_UUID)
            && !seen_uuids.insert(uuid.clone())
        {
            continue;
        }
        let Some(frame_type) = obj.get(KEY_TYPE).and_then(Value::as_str) else {
            continue;
        };
        match frame_type {
            TYPE_SYSTEM => match obj.get(KEY_SUBTYPE).and_then(Value::as_str) {
                Some(SUBTYPE_INIT) => {
                    events.push(ParsedEvent::Init(own_session_slot(read_session_slot(&obj))));
                }
                Some(SUBTYPE_COMPACT_BOUNDARY) => {
                    events.push(ParsedEvent::CompactBoundary);
                }
                _ => {}
            },
            TYPE_ASSISTANT => {
                // Amendment 5 E1: a main-loop assistant block has parent_tool_use_id explicitly null.
                if !matches!(obj.get(KEY_PARENT_TOOL_USE_ID), Some(Value::Null)) {
                    continue;
                }
                // Local CLI synthetic API error messages (e.g. unauthenticated `<synthetic>` frames
                // carrying `is_api_error_message: true` / `error`) are not real model API calls.
                if obj.get(KEY_IS_API_ERROR_MESSAGE) == Some(&Value::Bool(true))
                    || obj.get(KEY_ERROR).is_some()
                {
                    continue;
                }
                let session = own_session_slot(read_session_slot(&obj));
                let msg_obj = obj.get(KEY_MESSAGE).and_then(Value::as_object);
                let model = msg_obj
                    .and_then(|m| m.get(KEY_MODEL))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if model.as_deref() == Some("<synthetic>") {
                    continue;
                }
                let message_id = msg_obj
                    .and_then(|m| m.get(KEY_ID))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                let usage_sum = match msg_obj {
                    Some(m) => checked_context_total(m),
                    None => Err(UnknownWhy::MissingUsageField),
                };
                events.push(ParsedEvent::MainLoopAssistant {
                    session,
                    message_id,
                    model,
                    usage_sum,
                });
            }
            TYPE_RESULT => {
                events.push(ParsedEvent::Result {
                    offset,
                    session: own_session_slot(read_session_slot(&obj)),
                    accounting: parse_accounting(&obj),
                    model_usage: parse_single_model_window(&obj),
                });
            }
            _ => {}
        }
    }
    events
}

/// Resolve the established native session across all prior `init` events and the `result` event.
/// Any malformed session_id or disagreement between present sides fails closed to `Err(UnknownWhy)`.
fn resolve_established_session<'a>(
    prior: &'a [ParsedEvent],
    result_session: &'a SessionOwned,
) -> Result<Option<&'a str>, UnknownWhy> {
    let mut init_sid: Option<&'a str> = None;
    for ev in prior {
        let ParsedEvent::Init(slot) = ev else {
            continue;
        };
        match slot {
            SessionOwned::Malformed => return Err(UnknownWhy::MalformedSession),
            SessionOwned::Absent => {}
            SessionOwned::Valid(sid) => match init_sid {
                None => init_sid = Some(sid.as_str()),
                Some(existing) if existing != sid.as_str() => {
                    return Err(UnknownWhy::SessionConflict);
                }
                Some(_) => {}
            },
        }
    }
    let result_sid = match result_session {
        SessionOwned::Malformed => return Err(UnknownWhy::MalformedSession),
        SessionOwned::Absent => None,
        SessionOwned::Valid(sid) => Some(sid.as_str()),
    };
    match (init_sid, result_sid) {
        (Some(a), Some(b)) if a != b => Err(UnknownWhy::SessionConflict),
        (Some(a), _) => Ok(Some(a)),
        (None, Some(b)) => Ok(Some(b)),
        (None, None) => Ok(None),
    }
}

/// Evaluate Amendment 5 E1 over the prefix `prior` for a single `result` frame.
fn evaluate_e1_for_result(prior: &[ParsedEvent], result_session: &SessionOwned) -> ContextVerdict {
    let established = match resolve_established_session(prior, result_session) {
        Ok(sid) => sid,
        Err(why) => return ContextVerdict::Unknown(why),
    };

    // Identity keys `(native_session, message.id)` registered at first appearance and preserved
    // across compaction boundaries (E1).
    let mut seen_keys: BTreeSet<(Option<&str>, &str)> = BTreeSet::new();
    let mut current = ContextVerdict::Unknown(UnknownWhy::NoSample);

    for ev in prior {
        match ev {
            ParsedEvent::Init(_) | ParsedEvent::Result { .. } => {}
            ParsedEvent::CompactBoundary => {
                // Compaction clears only the current sample; seen identity keys persist.
                current = ContextVerdict::Unknown(UnknownWhy::Compacted);
            }
            ParsedEvent::MainLoopAssistant {
                session,
                message_id,
                model,
                usage_sum,
            } => {
                let block_sid = match session {
                    SessionOwned::Malformed => {
                        current = ContextVerdict::Unknown(UnknownWhy::MalformedSession);
                        continue;
                    }
                    SessionOwned::Absent => None,
                    SessionOwned::Valid(s) => Some(s.as_str()),
                };
                // E1: a main-loop block without a message id makes the current context unknown.
                let Some(mid) = message_id.as_deref() else {
                    current = ContextVerdict::Unknown(UnknownWhy::MissingMessageId);
                    continue;
                };

                // E1: register (native session, message.id) at first appearance BEFORE looking at usage.
                let first_appearance = seen_keys.insert((block_sid, mid));

                // E1: a block whose session conflicts with the established session registered under
                // its own key above, never the established one, and makes current context unknown.
                if let (Some(est), Some(bs)) = (established, block_sid)
                    && est != bs
                {
                    current = ContextVerdict::Unknown(UnknownWhy::SessionConflict);
                    continue;
                }

                // Subsequent blocks of an already-registered key (replays after compaction or
                // later content blocks of the same message) never repair or overwrite current.
                if !first_appearance {
                    continue;
                }

                // First appearance of the newest main-loop message in this session decides current.
                current = match usage_sum {
                    Ok(used) => ContextVerdict::Known {
                        used: *used,
                        model: model.clone(),
                    },
                    Err(why) => ContextVerdict::Unknown(*why),
                };
            }
        }
    }
    current
}

/// Independently derive the expected persisted usage JSON for every deduplicated Claude `result`
/// frame in `raw`, keyed by its 0-based raw frame offset.
pub fn derive_claude_results(raw: &[u8]) -> Result<BTreeMap<u64, ExpectedClaudeResult>, String> {
    let events = parse_events(raw);
    let mut out = BTreeMap::new();

    for (idx, ev) in events.iter().enumerate() {
        let ParsedEvent::Result {
            offset,
            session,
            accounting,
            model_usage,
        } = ev
        else {
            continue;
        };
        let verdict = evaluate_e1_for_result(&events[..idx], session);
        let (context_used, sample_model) = match &verdict {
            ContextVerdict::Known { used, model } => (Some(*used), model.as_deref()),
            ContextVerdict::Unknown(_) => (None, None),
        };
        let context_limit = match model_usage {
            None => None,
            Some(mw) => {
                let model_ok = match sample_model {
                    None => true,
                    Some(sm) => {
                        sm == mw.model_key.as_str() || mw.canonical_model.as_deref() == Some(sm)
                    }
                };
                if model_ok { mw.context_window } else { None }
            }
        };
        let usage = json!({
            "input_tokens": accounting.input_tokens,
            "output_tokens": accounting.output_tokens,
            "total_tokens": accounting.total_tokens,
            "cost_usd": accounting.cost_usd,
            "context_used": context_used,
            "context_limit": context_limit,
        });
        out.insert(*offset, ExpectedClaudeResult { usage, verdict });
    }
    Ok(out)
}

/// Look up the independently derived Claude result usage at `offset`, refusing any missing input.
pub fn require_result_usage(
    derived: &BTreeMap<u64, ExpectedClaudeResult>,
    offset: u64,
) -> Result<&ExpectedClaudeResult, String> {
    match derived.get(&offset) {
        Some(expected) => Ok(expected),
        None => Err(format!(
            "missing_judge_input: no independent Claude result derivation at offset {offset}"
        )),
    }
}

/// Amendment 8 J2: the judge's own closed member list, one entry per frame kind it reviews.
/// The red list is empty on purpose: the drift test must fail until each kind is filled from
/// the recorded frames. Callers compare it; this function does not read a fixture.
pub fn closed_frame_shapes() -> BTreeMap<&'static str, Value> {
    [
        ("system/init", json!({})),
        ("system/compact_boundary", json!({})),
        ("assistant", json!({})),
        ("result/*", json!({})),
    ]
    .into_iter()
    .collect()
}
