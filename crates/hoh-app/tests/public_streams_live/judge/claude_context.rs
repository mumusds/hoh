//! Independent Claude stream-json context oracle (DC-CTXUSE Amendment 8 J1-J5, Amendment 9 J9).
//!
//! The judge reads raw JSONL with its own closed member list. It does not import the
//! producer. A configuration no rule decides is an error. Unknown is a decided verdict.
//! A frame outside domain G is `non-conformant <kind>, <line>` and refuses every value.
//!
//! | Rule | Function | Tests |
//! | --- | --- | --- |
//! | 1. A main-loop block has `parent_tool_use_id` JSON null. A missing key is not null. A string parent is a sub-agent and does not count. | `parent_class` | `ctxuse_r101_judge_refuses_missing_parent_key`; `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` case `legal_subagent` |
//! | 2. Register every main-loop block by message id before reading usage. A block with no session id is the same message as any block with that id. Two explicit sessions are different messages. The first appearance decides. | `note_message` | `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `absent_to_named`, `named_to_absent`, `repair_with_sid`, `repair_without_sid`, `two_blocks_same_id`, `R203` |
//! | 3. The own session is the init `session_id`. | `session_prefix` | `ctxuse_r101_judge_refuses_init_session_conflict`; `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `R204_conflict`, `R204_number` |
//! | G1. A main-loop block whose explicit session differs from the own session makes the current sample unknown. | `evaluate_main` | `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` case `G1` |
//! | G2. With no init, the first main-loop block that names a session establishes it. A later block or the result naming another session makes the current sample unknown. | `establish_named` | `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `G2_absent`, `G2_foreign`, `G2_boundary`, `G2_ok`, `G2_first_missing`, `G2_own`, `no_init_valid_result` |
//! | G5. An init outside the closed list, or a second init that names a different session, leaves the session undetermined for the rest of the stream. A refused init is not "no init". | `session_prefix` | `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `G5_extra`, `G5_reinit` |
//! | 4. The current sample is the newest first appearance after the latest compaction boundary. All three usage fields must be present. There is no cap. | `evaluate_main` | `ctxuse_r101_judge_refuses_capped_value`; `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `sum`, `uncapped`, `R200` |
//! | 5. Unknown when the first block is incomplete, the sum overflows, the message id is missing, the block is outside the closed list, or the block's session differs from the own session. A later block of the same message does not repair it. A conflicting replay clears the current sample. | `evaluate_main` | `ctxuse_r101_judge_refuses_zero_filled_missing_cache_read`; `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` cases `R205`, `overflow`, `noid`, `new_unmeasurable`, `refused_newest`, `refused_repair`, `replayed_foreign`, `G1` |
//! | 6. A compaction boundary clears only the current sample. An unreviewed boundary is still a boundary. | `evaluate_main` | `ctxuse_r101_judge_refuses_replayed_message_after_compact`; `ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong` case `G2_boundary` |
//! | J2. Each frame kind has this module's closed member list, which is G's member and type table. `tool_use.input` keys `command`, `file_path` and `path` are strings when present. The drift test still compares the JSON both ways. | `shape_holds`, `closed_frame_shapes` | `ctxuse_j2_closed_member_list_matches_reviewed_keys_both_ways` |
//! | J5. A configuration no rule decides is an error, never a number and never a default unknown. Init with no `session_id` key, a `parent_tool_use_id` that is neither null nor a string, and an unreviewed result stay `undecided`. | `parent_class`, `session_prefix`, `derive_claude_results` | `ctxuse_j5_undecided_init_without_session_is_an_error` |
//! | J9. The judge decides only inside G. Any other frame in the attempt is `non-conformant <kind>, <line>`. A real frame outside G (an unrecorded shape, or a member the product's protocol review has not reviewed) fails the live check closed; it is caught, never judged. | `parse_events` | `ctxuse_r400_j9_round4_claude_cases_are_in_g_or_error`; `fix2_judge_accepts_every_real_recording_through_product_normalizer_p4` |
//!
//! Domain G (Amendment 9). A present member must match the cell. A round-4 shape with no
//! recorded real frame is outside G. Citations are type-only; no raw line is copied here.
//!
//! | Kind | Member | Type | Recorded frame |
//! | --- | --- | --- | --- |
//! | system/init | type, subtype, uuid, session_id | string | `tests/fixtures/protocol/claude/2.1.318/success/stdout.jsonl:1` |
//! | system/compact_boundary | type, subtype, uuid | string | no stdout line; `reviewed-keys.json:91` and `known-frames.json:173` sources `["binary"]`. A clean boundary is in G. An unreviewed member is not. |
//! | assistant | type, uuid, session_id | string | `success/stdout.jsonl:2` |
//! | assistant | parent_tool_use_id | null, or the declared string | JSON null at `success/stdout.jsonl:2`. No stdout line is a string. The string alternate stays because the closed list declares it and J1 is unchanged. |
//! | assistant | message | object | `success/stdout.jsonl:2` |
//! | assistant.message | content | array | `success/stdout.jsonl:2` |
//! | assistant.message | id, model | string | `success/stdout.jsonl:2`. An omitted id or an omitted usage object stays in G (docs item 5). |
//! | assistant.message.usage | input_tokens, cache_creation_input_tokens, cache_read_input_tokens | integer | `success/stdout.jsonl:2` |
//! | assistant.message.content text | type, text | string | `success/stdout.jsonl:2` |
//! | assistant.message.content tool_use | type, id, name | string; input object | `tests/fixtures/protocol/claude/2.1.318/tool-success/stdout.jsonl:2` |
//! | tool_use.input | command | string | `tool-success/stdout.jsonl:2` |
//! | tool_use.input | file_path | string | `tests/fixtures/protocol/claude/2.1.333/read-file-success/stdout.jsonl:2` |
//! | tool_use.input | path | string | no recorded frame. A non-string `path` is outside G. |
//! | tool_use.input | any other key | free | `tool-success/stdout.jsonl:2` has `description`. |
//! | result/* | type, subtype, uuid, session_id | string | `success/stdout.jsonl:4` |
//! | result/* | is_error | boolean | `success/stdout.jsonl:4` |
//! | result/* | total_cost_usd | number | `success/stdout.jsonl:4` |
//! | result/* | usage, modelUsage | object | `success/stdout.jsonl:4` |
//!
//! A main-loop assistant (`parent_tool_use_id` JSON null) with no non-empty string `session_id`
//! is outside G. An attempt with no `system/init` is outside G (`non-conformant system/init, 1`).
//!
//! Amendment 12 K2. G is the recorded real shapes whose every member is in the J2 table above.
//! `tests/fixtures/protocol/claude/2.1.318/unauthenticated/stdout.jsonl` line 2 is a recorded
//! assistant carrying `error` (string) and `is_api_error_message` (bool). Neither member is in
//! the J2 table, so the frame is outside G and the verdict is `non-conformant assistant, 2`.
//! Those members are not added to this table. A real frame outside G (an unrecorded shape, or a
//! member the product's protocol review has not reviewed) fails the live check closed; it is
//! caught, never judged.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const KEY_TYPE: &str = "type";
const KEY_SUBTYPE: &str = "subtype";
const KEY_UUID: &str = "uuid";
const KEY_SESSION_ID: &str = "session_id";
const KEY_PARENT_TOOL_USE_ID: &str = "parent_tool_use_id";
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

/// Closed member lists for the four frame kinds this judge reviews, copied from the
/// recorded frames. The drift test compares them; this function does not open the fixture.
const CLOSED_FRAME_SHAPES_JSON: &str = r#"{"system/init":{"mapped":{"type":"string","subtype":"string","uuid":"string","session_id":"string"},"reviewed_ignored":["additional_directories","agents","analytics_disabled","apiKeySource","capabilities","claude_code_version","cwd","fast_mode_disabled_reason","fast_mode_state","mcp_servers","memory_paths","messaging_socket_path","model","original_cwd","output_style","per_turn_effort_active","permissionMode","plugins","product_feedback_disabled","sandbox_enabled","served_by_anthropic","skills","slash_commands","terminal_slash_commands","tools","ultrathink_available","ultrathink_typed_raises","view_mode","written_at"]},"system/compact_boundary":{"mapped":{"type":"string","subtype":"string","uuid":"string"},"reviewed_ignored":["compact_metadata","session_id"]},"assistant":{"mapped":{"type":"string","uuid":"string","parent_tool_use_id":"string|null","session_id":"string","message":"object"},"reviewed_ignored":["request_id","timestamp","wire_tool_inputs"],"objects":{"message":{"mapped":{"content":"array","id":"string","model":"string","usage":"object"},"reviewed_ignored":["container","context_management","diagnostics","input_transformations","role","stop_details","stop_reason","stop_sequence","type"],"objects":{"usage":{"mapped":{"input_tokens":"integer","cache_creation_input_tokens":"integer","cache_read_input_tokens":"integer"},"reviewed_ignored":["cache_creation","fallback_credit","inference_geo","iterations","output_tokens","output_tokens_details","server_tool_use","service_tier","speed"]}},"arrays":{"content":{"discriminator":"type","unprojected":["thinking"],"variants":{"text":{"mapped":{"type":"string","text":"string"},"required":["text"]},"tool_use":{"mapped":{"type":"string","id":"string","name":"string","input":"object"},"required":["id"],"reviewed_ignored":["caller"],"bags":{"input":["command","file_path","path"]}}}}}}}},"result/*":{"mapped":{"type":"string","subtype":"string","uuid":"string","session_id":"string","is_error":"boolean","errors":"array","usage":"object","total_cost_usd":"number","modelUsage":"object"},"reviewed_ignored":["api_error_status","credential_expires_at","duration_api_ms","duration_ms","fast_mode_disabled_reason","fast_mode_state","first_content_frame_ms","model_usage_since_last_result","num_turns","permission_denials","queued_turn_count","result","result_index","safety_stops","stop_reason","subagent_stats","terminal_reason","time_to_request_ms","ttft_ms","ttft_stream_ms","written_at"],"objects":{"usage":{"mapped":{"input_tokens":"integer","output_tokens":"integer","total_tokens":"integer"},"reviewed_ignored":["cache_creation","cache_creation_input_tokens","cache_read_input_tokens","fallback_credit","inference_geo","iterations","output_tokens_details","server_tool_use","service_tier","speed"]}},"elements":{"errors":"string"},"maps":{"modelUsage":{"mapped":{"canonicalModel":"string","contextWindow":"integer"},"reviewed_ignored":["cacheCreationEphemeral1hInputTokens","cacheCreationEphemeral5mInputTokens","cacheCreationInputTokens","cacheReadInputTokens","costBasis","costUSD","inputTokens","maxOutputTokens","outputTokens","provider","thinkingTokens","webSearchRequests"]}}}}"#;

/// Why a Claude result's current context occupancy is unknown.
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

/// Amendment 8 J2: the judge's own closed member list, one entry per reviewed frame kind.
pub fn closed_frame_shapes() -> BTreeMap<&'static str, Value> {
    let mut out = BTreeMap::new();
    let Ok(parsed) = serde_json::from_str::<Value>(CLOSED_FRAME_SHAPES_JSON) else {
        return out;
    };
    let Some(obj) = parsed.as_object() else {
        return out;
    };
    for kind in [
        "system/init",
        "system/compact_boundary",
        "assistant",
        "result/*",
    ] {
        if let Some(shape) = obj.get(kind) {
            out.insert(kind, shape.clone());
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionSlot<'a> {
    Absent,
    Valid(&'a str),
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionOwned {
    Absent,
    Valid(String),
    Malformed,
}

enum ParsedEvent {
    Init {
        clean: bool,
        session: SessionOwned,
    },
    Compact,
    Main {
        clean: bool,
        session: SessionOwned,
        message_id: Option<String>,
        model: Option<String>,
        usage_sum: Result<u64, UnknownWhy>,
    },
    Result {
        offset: u64,
        clean: bool,
        session: SessionOwned,
        accounting: AccountingFields,
        model_usage: Option<SingleModelWindow>,
    },
}

#[derive(PartialEq, Eq)]
enum ParentClass {
    Main,
    NotMain,
}

#[derive(Default)]
struct Seen {
    explicit: BTreeSet<String>,
    sessionless: bool,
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

fn type_ok(spec: &str, value: &Value) -> bool {
    spec.split('|').any(|one| match one {
        "string" => value.is_string(),
        "null" => value.is_null(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.as_f64().is_some(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        _ => false,
    })
}

fn listed(shape: &Value, field: &str, key: &str) -> bool {
    shape
        .get(field)
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(key)))
}

fn bag_key(shape: &Value, key: &str) -> bool {
    shape
        .get("bags")
        .and_then(Value::as_object)
        .is_some_and(|bags| bags.contains_key(key))
}

/// Declared bag children are strings when present. Undeclared children stay free.
fn bag_members_are_strings(shape: &Value, key: &str, value: &Value) -> bool {
    let bags = match shape.get("bags").and_then(Value::as_object) {
        Some(bags) => bags,
        None => return true,
    };
    let names = match bags.get(key).and_then(Value::as_array) {
        Some(names) => names,
        None => return true,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return true,
    };
    for name in names {
        let Some(field) = name.as_str() else {
            continue;
        };
        if let Some(child) = obj.get(field)
            && !child.is_string()
        {
            return false;
        }
    }
    true
}

fn nonconformant(kind: &str, offset: u64) -> String {
    format!("non-conformant {kind}, {}", offset + 1)
}

/// A frame holds when every present member is mapped or ignored, mapped types match,
/// required variant members are present, and bag objects are not closed.
fn shape_holds(shape: &Value, obj: &Map<String, Value>) -> bool {
    let mapped = shape.get("mapped").and_then(Value::as_object);
    for (key, value) in obj {
        if let Some(spec) = mapped
            .and_then(|table| table.get(key))
            .and_then(Value::as_str)
        {
            if !type_ok(spec, value) {
                return false;
            }
            if !bag_members_are_strings(shape, key, value) {
                return false;
            }
            continue;
        }
        if bag_key(shape, key) || listed(shape, "reviewed_ignored", key) {
            continue;
        }
        return false;
    }
    if let Some(objects) = shape.get("objects").and_then(Value::as_object) {
        for (key, sub) in objects {
            if let Some(child) = obj.get(key).and_then(Value::as_object)
                && !shape_holds(sub, child)
            {
                return false;
            }
        }
    }
    if let Some(arrays) = shape.get("arrays").and_then(Value::as_object) {
        for (key, spec) in arrays {
            let Some(items) = obj.get(key).and_then(Value::as_array) else {
                continue;
            };
            let disc = spec
                .get("discriminator")
                .and_then(Value::as_str)
                .unwrap_or("type");
            for item in items {
                let Some(element) = item.as_object() else {
                    return false;
                };
                let ty = element.get(disc).and_then(Value::as_str);
                if ty.is_some_and(|name| listed(spec, "unprojected", name)) {
                    continue;
                }
                let Some(name) = ty else {
                    return false;
                };
                let Some(variant) = spec
                    .get("variants")
                    .and_then(Value::as_object)
                    .and_then(|variants| variants.get(name))
                else {
                    return false;
                };
                if !shape_holds(variant, element) {
                    return false;
                }
                if let Some(required) = variant.get("required").and_then(Value::as_array) {
                    for field in required {
                        if field
                            .as_str()
                            .is_some_and(|name| !element.contains_key(name))
                        {
                            return false;
                        }
                    }
                }
            }
        }
    }
    if let Some(elements) = shape.get("elements").and_then(Value::as_object) {
        for (key, spec) in elements {
            let Some(spec) = spec.as_str() else {
                continue;
            };
            let Some(items) = obj.get(key).and_then(Value::as_array) else {
                continue;
            };
            for item in items {
                if !type_ok(spec, item) {
                    return false;
                }
            }
        }
    }
    if let Some(maps) = shape.get("maps").and_then(Value::as_object) {
        for (key, sub) in maps {
            let Some(map) = obj.get(key).and_then(Value::as_object) else {
                continue;
            };
            for (_name, entry) in map {
                let Some(child) = entry.as_object() else {
                    return false;
                };
                if !shape_holds(sub, child) {
                    return false;
                }
            }
        }
    }
    true
}

fn parent_class(obj: &Map<String, Value>) -> Result<ParentClass, String> {
    match obj.get(KEY_PARENT_TOOL_USE_ID) {
        None => Ok(ParentClass::NotMain),
        Some(Value::Null) => Ok(ParentClass::Main),
        Some(Value::String(_)) => Ok(ParentClass::NotMain),
        Some(_) => Err("undecided: parent_tool_use_id is neither null nor a string".to_owned()),
    }
}

fn parse_events(raw: &[u8]) -> Result<Vec<ParsedEvent>, String> {
    let shapes = closed_frame_shapes();
    let init_shape = &shapes["system/init"];
    let boundary_shape = &shapes["system/compact_boundary"];
    let assistant_shape = &shapes["assistant"];
    let result_shape = &shapes["result/*"];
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
                    if !shape_holds(init_shape, &obj) {
                        return Err(nonconformant("system/init", offset));
                    }
                    let session = own_session_slot(read_session_slot(&obj));
                    // J5: a shape-clean init that omits session_id is undecided, not non-G.
                    if matches!(session, SessionOwned::Absent) {
                        return Err("undecided: init names no session_id".to_owned());
                    }
                    events.push(ParsedEvent::Init {
                        clean: true,
                        session,
                    });
                }
                Some(SUBTYPE_COMPACT_BOUNDARY) => {
                    if !shape_holds(boundary_shape, &obj) {
                        return Err(nonconformant("system/compact_boundary", offset));
                    }
                    events.push(ParsedEvent::Compact);
                }
                _ => {}
            },
            TYPE_ASSISTANT => {
                // J5 parent type before the shape failure, including a sub-agent frame.
                let parent = parent_class(&obj)?;
                if !shape_holds(assistant_shape, &obj) {
                    return Err(nonconformant("assistant", offset));
                }
                if parent == ParentClass::NotMain {
                    continue;
                }
                let session = own_session_slot(read_session_slot(&obj));
                // Every recorded main-loop assistant has a non-empty string session_id.
                if !matches!(session, SessionOwned::Valid(_)) {
                    return Err(nonconformant("assistant", offset));
                }
                let msg_obj = obj.get(KEY_MESSAGE).and_then(Value::as_object);
                let model = msg_obj
                    .and_then(|message| message.get(KEY_MODEL))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let message_id = msg_obj
                    .and_then(|message| message.get(KEY_ID))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                let usage_sum = match msg_obj {
                    Some(message) => checked_context_total(message),
                    None => Err(UnknownWhy::MissingUsageField),
                };
                events.push(ParsedEvent::Main {
                    clean: true,
                    session,
                    message_id,
                    model,
                    usage_sum,
                });
            }
            // A result outside the closed list stays J5 undecided (clean = false).
            TYPE_RESULT => events.push(ParsedEvent::Result {
                offset,
                clean: shape_holds(result_shape, &obj),
                session: own_session_slot(read_session_slot(&obj)),
                accounting: parse_accounting(&obj),
                model_usage: parse_single_model_window(&obj),
            }),
            _ => {}
        }
    }
    let saw_init = events
        .iter()
        .any(|ev| matches!(ev, ParsedEvent::Init { .. }));
    if !saw_init {
        return Err("non-conformant system/init, 1".to_owned());
    }
    Ok(events)
}

fn session_prefix(prior: &[ParsedEvent]) -> Result<(bool, Option<String>, bool), String> {
    let mut poison = false;
    let mut established: Option<String> = None;
    let mut saw_init = false;
    for ev in prior {
        let ParsedEvent::Init { clean, session } = ev else {
            continue;
        };
        saw_init = true;
        if !clean {
            poison = true;
            continue;
        }
        match session {
            SessionOwned::Valid(sid) => {
                if established.as_ref().is_some_and(|prev| prev != sid) {
                    poison = true;
                } else if !poison && established.is_none() {
                    established = Some(sid.clone());
                }
            }
            SessionOwned::Absent => {
                return Err("undecided: init names no session_id".to_owned());
            }
            SessionOwned::Malformed => poison = true,
        }
    }
    if poison {
        established = None;
    }
    Ok((poison, established, !saw_init))
}

fn same_message(seen: &Seen, sid: Option<&str>) -> bool {
    match sid {
        None => true,
        Some(_) if seen.sessionless => true,
        Some(sid) => seen.explicit.contains(sid),
    }
}

fn note_message(seen: &mut BTreeMap<String, Seen>, mid: &str, sid: Option<&str>) {
    let entry = seen.entry(mid.to_owned()).or_default();
    match sid {
        Some(sid) => {
            entry.explicit.insert(sid.to_owned());
        }
        None => entry.sessionless = true,
    }
}

fn establish_named(established: &mut Option<String>, allow: bool, session: &SessionOwned) {
    if !allow || established.is_some() {
        return;
    }
    if let SessionOwned::Valid(sid) = session {
        *established = Some(sid.clone());
    }
}

fn evaluate_main(
    prior: &[ParsedEvent],
    result_session: &SessionOwned,
    mut established: Option<String>,
    allow_establish: bool,
) -> ContextVerdict {
    let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
    let mut current = ContextVerdict::Unknown(UnknownWhy::NoSample);
    for ev in prior {
        match ev {
            ParsedEvent::Init { .. } | ParsedEvent::Result { .. } => {}
            ParsedEvent::Compact => {
                current = ContextVerdict::Unknown(UnknownWhy::Compacted);
            }
            ParsedEvent::Main {
                clean,
                session,
                message_id,
                model,
                usage_sum,
            } => {
                establish_named(&mut established, allow_establish, session);
                let block_sid = match session {
                    SessionOwned::Malformed => {
                        current = ContextVerdict::Unknown(UnknownWhy::MalformedSession);
                        continue;
                    }
                    SessionOwned::Absent => None,
                    SessionOwned::Valid(sid) => Some(sid.as_str()),
                };
                let Some(mid) = message_id.as_deref() else {
                    current = ContextVerdict::Unknown(UnknownWhy::MissingMessageId);
                    continue;
                };
                let same = seen
                    .get(mid)
                    .is_some_and(|prior_seen| same_message(prior_seen, block_sid));
                // Record this appearance even when it is the same message, so a
                // session-less block stays a bridge for a later explicit session.
                note_message(&mut seen, mid, block_sid);
                let conflicts = matches!(
                    (established.as_deref(), block_sid),
                    (Some(own), Some(sid)) if own != sid
                );
                if conflicts {
                    current = ContextVerdict::Unknown(UnknownWhy::SessionConflict);
                    continue;
                }
                if same {
                    continue;
                }
                current = if !clean {
                    ContextVerdict::Unknown(UnknownWhy::MalformedSession)
                } else {
                    match usage_sum {
                        Err(why) => ContextVerdict::Unknown(*why),
                        Ok(_) if established.is_none() => {
                            ContextVerdict::Unknown(UnknownWhy::NoSample)
                        }
                        Ok(used) => ContextVerdict::Known {
                            used: *used,
                            model: model.clone(),
                        },
                    }
                };
            }
        }
    }
    match result_session {
        SessionOwned::Malformed => ContextVerdict::Unknown(UnknownWhy::MalformedSession),
        SessionOwned::Valid(sid) if established.as_ref().is_some_and(|own| own != sid) => {
            ContextVerdict::Unknown(UnknownWhy::SessionConflict)
        }
        SessionOwned::Valid(_) | SessionOwned::Absent => current,
    }
}

/// Independently derive the expected persisted usage JSON for every deduplicated Claude
/// `result` frame in `raw`, keyed by its 0-based raw frame offset.
pub fn derive_claude_results(raw: &[u8]) -> Result<BTreeMap<u64, ExpectedClaudeResult>, String> {
    let events = parse_events(raw)?;
    let mut out = BTreeMap::new();
    for (idx, ev) in events.iter().enumerate() {
        let ParsedEvent::Result {
            offset,
            clean,
            session,
            accounting,
            model_usage,
        } = ev
        else {
            continue;
        };
        if !clean {
            return Err(format!(
                "undecided: result at offset {offset} is outside the closed member list"
            ));
        }
        let (poison, established, allow_establish) = session_prefix(&events[..idx])?;
        let verdict = if poison {
            ContextVerdict::Unknown(UnknownWhy::SessionConflict)
        } else {
            evaluate_main(&events[..idx], session, established, allow_establish)
        };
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
