//! Amendment 14 M1. The usage domain G. This module reads the wire, never a
//! normalizer verdict. Validation finishes for the attempt before evaluation starts.
//! Line numbers below are in tests/fixtures/protocol/families/<family>/reviewed-keys.json. Only the codex tables are
//! read from there; the claude and pi tables are the judge's own (J2; DC-LIVESHAPE L7).
//!
//! | family | mapped rows (including descendants) | explicitly ignored kinds |
//! | --- | --- | --- |
//! | claude-stream-json-v1 | J2 in claude_context.rs, plus user:53-69 | :7-29, see CLAUDE_IGNORED below |
//! | codex-app-server-v1 | :34-81 started/completed, delta, usage, error, shared item :82-99 | :7-32 unprojected + responses |
//! | codex-app-server-v2 | :104-272 same five, shared item :273-523 | :7-102 unprojected + responses |
//! | codex-exec-v1 | :9-32 item.started/completed, turn.completed/failed, error | :7 item.updated, thread.started, turn.started |
//! | pi-rpc-v1 | gate/pi.rs, each row with the recorded line that shows it | its ignored-frame and ignored-variant rows |
//!
//! Each family's literal unprojected array is its exhaustive ignore list, including
//! nested variants. No catch-all method, system subtype or unknown discriminator.
//! Reviewed opaque payloads are not projected. Counter types in ignored
//! members are pinned by recordings too (see ignored_member). Declared bag children have string type, other bag keys are free.
use super::{
    claude_context,
    native::{self, Family},
};
use serde_json::{Value, json};
use std::sync::LazyLock;

mod pi;

macro_rules! family_table {
    ($family:literal) => {
        LazyLock::new(|| {
            serde_json::from_str(include_str!(concat!(
                "../../../../../tests/fixtures/protocol/families/",
                $family,
                "/reviewed-keys.json"
            )))
            .expect("protocol review JSON")
        })
    };
}

static APP: LazyLock<Value> = family_table!("codex-app-server-v1");
static HELD: LazyLock<Value> = family_table!("codex-app-server-v2");
static EXEC: LazyLock<Value> = family_table!("codex-exec-v1");
static PI: LazyLock<Value> = LazyLock::new(pi::table);

// Claude recordings, stdout.jsonl: 2.1.317/max-turns-error:3,
// 2.1.317/sigint-cancel:4-5, 2.1.346/read-file-success:2. The other two
// ignored types are explicitly reviewed (claude-stream-json-v1:7-8).
// DC-LIVESHAPE L3, 2.1.346/thinking-background-success, stdout.jsonl:
// system/thinking_tokens :3, system/background_tasks_changed :11,
// system/task_updated :15. thinking_tokens is a running estimate of the current
// response's thinking output while it streams (estimated_tokens and its
// delta), never an API usage sample and never context occupancy: the samples
// are the assistant frames' message.usage and the result's usage (J2), so
// ignoring it hides no usage. The other two list background tasks' states.
// DC-LIVESHAPE Amendment 3 (S2B5F1B-01), _provider-faults/claude/2.1.333/
// fault-429-retry-after-short/stdout.jsonl:2,3: system/api_retry, Claude's notice
// that it retries a failed request itself (attempt, max_retries, retry_delay_ms,
// error_status, error). It is never a usage sample, never context occupancy and
// never a turn end: a turn retried and then completed has its usage in the
// assistant frames and the result after the notices, and a final failure is its
// assistant API-error message and result (faults.rs), never a notice.
const CLAUDE_IGNORED: &[&str] = &[
    "rate_limit_event",
    "system/api_retry",
    "system/task_started",
    "system/task_notification",
    "system/task_updated",
    "system/background_tasks_changed",
    "system/thinking_tokens",
    "system/commands_changed",
    "keep_alive",
    "stream_event",
];

static CLAUDE: LazyLock<Value> = LazyLock::new(|| {
    // The four context rows are independent of the protocol review (J2).
    // user is not a sample. It still has a closed shape, including tool results.
    let mut frames = json!(claude_context::closed_frame_shapes());
    let text = json!({"mapped":{"type":"string","text":"string"},"required":["text"]});
    frames["user"] = json!({
        "mapped":{"type":"string","uuid":"string","message":"object","input_id":"string"},
        "reviewed_ignored":["parent_tool_use_id","session_id","timestamp","tool_result_meta","tool_use_result"],
        "objects":{"message":{
            "mapped":{"content":"array|string","input_id":"string"},"reviewed_ignored":["role"],
            "arrays":{"content":{"discriminator":"type","variants":{
                "text":text,
                "tool_result":{"mapped":{"type":"string","tool_use_id":"string","content":"string|array","is_error":"boolean"},
                    "required":["tool_use_id"],"arrays":{"content":{"discriminator":"type","variants":{"text":text}}}}
            }}}
        }}
    });
    json!({"frames":frames,"unprojected":CLAUDE_IGNORED})
});

pub(super) fn table(family: Family) -> &'static Value {
    match family {
        Family::Claude => &CLAUDE,
        Family::Codex => &APP,
        Family::CodexHeld => &HELD,
        Family::Exec => &EXEC,
        Family::Pi => &PI,
    }
}

fn listed(shape: &Value, field: &str, key: &str) -> bool {
    shape[field]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == key))
}

fn type_ok(spec: &str, v: &Value) -> bool {
    spec.split('|').any(|ty| match ty {
        "string" => v.is_string(),
        "null" => v.is_null(),
        "integer" => v.is_u64() || v.is_i64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        _ => false,
    })
}

// The family reviews name these ignored usage members, but do not give
// them scalar types. Pin those types independently from stdout.jsonl in
// codex/0.166.0/app-server-interrupt:31 and claude/2.1.317/max-turns-error:2,5.
// The thinking frame's two members: claude/2.1.346/thinking-background-success:7.
// The API-error result's two (DC-LIVESHAPE Amendment 3): _provider-faults/claude/
// 2.1.333/fault-usage-limit:4. The API-error assistant's five: claude_assistant_api_error.
fn ignored_member(key: &str, v: &Value) -> bool {
    match key {
        "cacheWriteInputTokens"
        | "cachedInputTokens"
        | "reasoningOutputTokens"
        | "inputTokens"
        | "outputTokens"
        | "output_tokens"
        | "cache_creation_input_tokens"
        | "cache_read_input_tokens"
        | "cacheCreationEphemeral1hInputTokens"
        | "cacheCreationEphemeral5mInputTokens"
        | "cacheCreationInputTokens"
        | "cacheReadInputTokens"
        | "maxOutputTokens"
        | "thinkingTokens"
        | "webSearchRequests"
        | "thinking_duration_ms"
        | "emittedAtMs" => type_ok("integer", v),
        "costUSD" => v.is_number(),
        "threadId" | "turnId" | "session_id" | "costBasis" | "thinking_display"
        | "api_error_type" | "api_error" => v.is_string(),
        _ => true,
    }
}

/// Follow every declared edge, even when the containing frame will be ignored.
/// A missing optional member is distinct from a present null.
fn conforms(review: &Value, shape: &Value, value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let shape = match shape["$shared"].as_str() {
        Some(name) => &review["shared"][name],
        None => shape,
    };
    if let Some(disc) = shape["discriminator"].as_str() {
        let Some(name) = value[disc].as_str() else {
            return false;
        };
        return listed(shape, "unprojected", name)
            || shape["variants"]
                .get(name)
                .is_some_and(|variant| conforms(review, variant, value));
    }
    let Some(mapped) = shape["mapped"].as_object() else {
        return false;
    };
    if shape["required"].as_array().is_some_and(|keys| {
        keys.iter()
            .any(|k| !k.as_str().is_some_and(|key| obj.contains_key(key)))
    }) {
        return false;
    }
    for (key, v) in obj {
        let Some(spec) = mapped.get(key).and_then(Value::as_str) else {
            if (listed(shape, "reviewed_ignored", key) && ignored_member(key, v))
                || listed(shape, "decisions", key)
            {
                continue;
            }
            return false;
        };
        if !type_ok(spec, v) {
            return false;
        }
        if let Some(names) = shape["bags"][key].as_array()
            && names
                .iter()
                .filter_map(Value::as_str)
                .any(|name| v.get(name).is_some_and(|x| !x.is_string()))
        {
            return false;
        }
        if v.is_object() {
            if let Some(child) = shape["objects"].get(key)
                && !conforms(review, child, v)
            {
                return false;
            }
            if let Some(entry) = shape["maps"].get(key)
                && v.as_object()
                    .is_some_and(|map| map.values().any(|x| !conforms(review, entry, x)))
            {
                return false;
            }
        }
        if let Some(array) = v.as_array() {
            if let Some(child) = shape["arrays"].get(key)
                && !array.iter().all(|x| conforms(review, child, x))
            {
                return false;
            }
            if let Some(ty) = shape["elements"][key].as_str()
                && !array.iter().all(|x| type_ok(ty, x))
            {
                return false;
            }
        }
    }
    true
}

fn kind(family: Family, v: &Value) -> String {
    let key = if matches!(family, Family::Codex | Family::CodexHeld) {
        "method"
    } else {
        "type"
    };
    let name = v[key].as_str().unwrap_or("unknown");
    if family == Family::Claude && name == "system" {
        format!("system/{}", v["subtype"].as_str().unwrap_or("unknown"))
    } else {
        name.to_owned()
    }
}

/// None means no such kind. The diagnostic judge distinguishes this from a
/// reviewed kind with a bad member. Neither can yield an accepted usage.
pub(super) fn reviewed(family: Family, v: &Value) -> Option<bool> {
    let t = table(family);
    let k = kind(family, v);
    // system/foo and result/* are table selectors, never wire type values.
    if family == Family::Claude && v["type"].as_str().is_some_and(|name| name.contains('/')) {
        return None;
    }
    if listed(t, "unprojected", &k) {
        return Some(true);
    }
    if t["responses_unprojected"] == true
        && v.get("method").is_none()
        && (v["id"].is_string() || type_ok("integer", &v["id"]))
        && v.as_object().is_some_and(|o| o.len() == 2)
        && (v["result"].is_object() || v["error"].is_object())
    {
        return Some(true);
    }
    let row = if family == Family::Claude
        && k == "result"
        && v["subtype"].as_str().is_some_and(|s| !s.is_empty())
    {
        "result/*"
    } else {
        k.as_str()
    };
    let shape = t["frames"].get(row)?;
    Some(
        conforms(t, shape, v)
            && (family != Family::Claude || row != "assistant" || claude_assistant_api_error(v)),
    )
}

// DC-LIVESHAPE Amendment 4 D2, Q2: the claude assistant's ignored API-error members, typed from
// _provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl:3 (all five; claude/2.1.318/unauthenticated:2 has
// error alone). Pinned for this frame only, not by name in ignored_member: codex's mcpToolCall `error` is an object
// (both App Server tables), and the result's api_error_status is null at claude/2.1.318/unauthenticated:3.
fn claude_assistant_api_error(v: &Value) -> bool {
    [
        ("error", "string"),
        ("api_error_status", "integer"),
        ("api_error_type", "string"),
        ("api_error", "string"),
        ("api_error_params", "object"),
    ]
    .iter()
    .all(|(key, ty)| v.get(*key).is_none_or(|x| type_ok(ty, x)))
}

pub(super) const INIT_SESSION: &str = "init names no session_id";
pub(super) const PARENT_TYPE: &str = "parent_tool_use_id is neither null nor a string";

pub(super) fn j5(kind: &str, offset: u64, reason: &str) -> String {
    format!("non-conformant {kind}, {} (J5: {reason})", offset + 1)
}

fn validate(family: Family, v: &Value, offset: u64) -> Result<(), String> {
    let k = kind(family, v);
    let failure = || format!("non-conformant {k}, {}", offset + 1);
    // K2 replays both App Server versions through the common stream.
    // v2 extends the item rows (e.g. contentTokenCount, 0.174.0/
    // app-server-read-file-success/stdout.jsonl:14) and declares phase's
    // type. Use this closed superset for items even on the common reader.
    // Diagnostic classification still uses exactly the granted review.
    let schema =
        if family == Family::Codex && matches!(k.as_str(), "item/started" | "item/completed") {
            Family::CodexHeld
        } else {
            family
        };
    let valid = reviewed(schema, v) == Some(true);
    if family == Family::Claude {
        let named = v["session_id"].as_str().is_some_and(|s| !s.is_empty());
        let reason = match k.as_str() {
            "system/init" if valid && !named => Some(INIT_SESSION),
            "assistant"
                if v.get("parent_tool_use_id")
                    .is_some_and(|p| !p.is_null() && !p.is_string()) =>
            {
                Some(PARENT_TYPE)
            }
            "assistant" if v.get("parent_tool_use_id") == Some(&Value::Null) && !named => {
                return Err(failure());
            }
            "result" if !valid => Some("result is outside the closed member list"),
            _ => None,
        };
        if let Some(reason) = reason {
            return Err(j5(&k, offset, reason));
        }
    }
    if valid { Ok(()) } else { Err(failure()) }
}

/// M1 visits every complete JSON frame before any deduplication. N1
/// transport faults are checked against the stream's gaps, not against G.
pub(super) fn attempt(family: Family, raw: &[u8]) -> Result<Vec<(u64, Value)>, String> {
    let mut frames = Vec::new();
    for (offset, _, v) in native::complete_frames(&native::frames(family, raw)) {
        validate(family, &v, offset)?;
        frames.push((offset, v));
    }
    if family == Family::Claude && !frames.iter().any(|(_, v)| kind(family, v) == "system/init") {
        return Err("non-conformant system/init, 1".into());
    }
    Ok(frames)
}
