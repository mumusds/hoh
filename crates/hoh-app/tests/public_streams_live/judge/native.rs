//! DC-S2C-JUDGE: the independent, closed native frame table. Only parsed JSON fields are read here.
//! A native frame can locate several items (Claude content); the end belongs to those items, never every open tool.
use super::Part;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Claude,
    Codex,
    /// DC-S2C-HELD: the Codex App Server family that holds final answers (`codex-app-server-v2`, S2-b', CR-054).
    CodexHeld,
    Exec,
    Pi,
}
impl Family {
    pub fn of(name: &str) -> Option<Self> {
        match name {
            "claude" | "claude-stream-json-v1" => Some(Self::Claude),
            "codex-app-server" | "codex-app-server-v1" => Some(Self::Codex),
            "codex-app-server-v2" => Some(Self::CodexHeld),
            "codex-exec" | "codex-exec-v1" => Some(Self::Exec),
            "pi" | "pi-rpc-v1" => Some(Self::Pi),
            _ => None,
        }
    }
    /// The native stream the product names the family's parts by (public_stream.rs `Mode::name`): both App Server
    /// families name theirs `codex-app-server`.
    pub fn stream(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex | Self::CodexHeld => "codex-app-server",
            Self::Exec => "codex-exec",
            Self::Pi => "pi",
        }
    }
}
/// The aggregated diagnostics' activities (`diagnostic/{activity}/{frame_kind}/first|summary/{count}`, ADR-045).
const DIAGNOSTICS: [&str; 3] = [
    "private_or_unmapped_native_frame",
    "unreviewed_native_shape",
    "public_stream_unsupported",
];
/// DC-S2C-HELD (3): the holding family's further aggregated diagnostics (docs/m4-native-public-streams.md S2-b').
const HELD_DIAGNOSTICS: [&str; 3] = [
    "final_answer_held",
    "final_answer_item_id_reused",
    "streamed_answer_display_restricted",
];
/// DC-S2C-HELD (4): the holding family's notices, a message part's only activities.
const NOTICES: [&str; 2] = ["final_answer_replaced", "final_answer_blocked"];
/// DC-S2C-HELD (1), (2): a held answer's registration and its end-of-attempt gap.
const WITHHELD: &str = "final_answer_withheld";
#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub key: String,
    pub kind: &'static str,
    pub text: String,
    pub delta: bool,
    pub end: bool,
    pub index: u64,
    pub end_index: Option<u64>,
}
#[derive(Debug)]
pub struct Frame {
    pub offset: u64,
    pub suppressed: bool,
    pub dedup_key: Option<String>,
    pub native_kind: String,
    pub items: Vec<Item>,
    pub blocks: Vec<String>,
    pub usage: Option<Value>,
    pub activity: Option<String>,
    /// Unmapped usage fields do not make the other, mapped text/tool fields unmapped.
    pub unmapped_activity: bool,
    /// The item id an App Server item frame or agentMessage delta names (whose state the hold keeps).
    pub names: Option<String>,
    /// DC-S2C-HELD (1): the message this frame is the first frame of and the starting phase the doc gives it: an
    /// agentMessage item/started with phase `final_answer` (`final_answer`), an agentMessage delta (`unstarted`).
    pub opens: Option<(String, &'static str)>,
}
#[derive(Debug)]
pub struct Log {
    pub family: Family,
    pub frames: Vec<Frame>,
}

fn tag(v: &Value) -> Option<&str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
}
fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}
fn public_text(v: &Value) -> String {
    v.as_str().map(str::to_owned).unwrap_or_else(|| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["type"] == "text")
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    })
}
fn arguments(v: &Value) -> String {
    ["command", "file_path", "path"]
        .into_iter()
        .filter_map(|k| v[k].as_str().map(|s| format!("{k}: {s}")))
        .collect::<Vec<_>>()
        .join("\n")
}
fn tokens(v: &Value, camel: bool) -> Value {
    json!({"input_tokens": v[if camel {"inputTokens"} else {"input_tokens"}].as_u64(),
        "output_tokens": v[if camel {"outputTokens"} else {"output_tokens"}].as_u64(),
        "total_tokens": v[if camel {"totalTokens"} else {"total_tokens"}].as_u64(),
        "cost_usd":null, "context_limit":null})
}
fn cost(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}
fn item(id: &str, key: String, kind: &'static str, text: String, end: bool, index: u64) -> Item {
    Item {
        id: id.into(),
        key,
        kind,
        text,
        delta: false,
        end,
        index,
        end_index: None,
    }
}

impl Log {
    pub fn new(family: Family, raw: &[u8]) -> Self {
        let mut frames = Vec::new();
        let mut offset = 0;
        let mut pi_message = None;
        let mut seen = BTreeSet::new();
        let mut named = BTreeSet::new();
        for line in raw.split_inclusive(|b| *b == b'\n') {
            if let Ok(v) = serde_json::from_slice::<Value>(line) {
                let previous_pi = pi_message.clone();
                let mut mapped = frame(family, &v, offset, &mut pi_message);
                if mapped
                    .dedup_key
                    .as_ref()
                    .is_some_and(|key| !seen.insert(key.clone()))
                {
                    pi_message = previous_pi;
                    mapped.suppressed = true;
                    mapped.items.clear();
                    mapped.usage = None;
                    mapped.activity = None;
                    mapped.unmapped_activity = true;
                }
                // DC-S2C-HELD (1): only the first frame naming a message's id starts it.
                if mapped
                    .names
                    .as_ref()
                    .is_some_and(|id| !named.insert(id.clone()))
                    || mapped.suppressed
                {
                    mapped.opens = None;
                }
                frames.push(mapped);
            }
            offset += line.len() as u64;
        }
        Self { family, frames }
    }
    pub fn at(&self, offset: u64) -> Option<&Frame> {
        self.frames.iter().find(|f| f.offset == offset)
    }
    /// Exact generated ids, never a substring of an arbitrary field. The segment suffix is the product's decimal.
    pub fn located(&self, p: &Part) -> Vec<&Item> {
        let Some(at) = p.received_offset else {
            return Vec::new();
        };
        let Some(f) = self.at(at) else {
            return Vec::new();
        };
        let id = base_id(&p.native_item_id);
        let direct: Vec<_> = f
            .items
            .iter()
            .filter(|i| {
                (i.id == p.native_item_id || i.id == id)
                    && (i.kind == p.kind
                        || (i.kind == "public.activity" && p.kind == "public.usage"))
                    && (i.index == p.part || (p.complete && i.end_index == Some(p.part)))
            })
            .collect();
        if !direct.is_empty() {
            return direct;
        }
        if p.kind == "public.message"
            && !p.complete
            && self.frames.last().is_some_and(|f| f.offset == at)
        {
            // The product flushes held text on the final received frame, with its raw block key and text offset.
            if let Some(tail) = id.strip_prefix("tail/")
                && let Some((block, first)) = tail.rsplit_once('/')
                && decimal(first) == Some(p.first_offset)
                && p.part == 0
                && !self
                    .frames
                    .iter()
                    .flat_map(|f| &f.items)
                    .any(|i| i.key == block && i.kind == "public.message" && i.end)
            {
                return self
                    .frames
                    .iter()
                    .flat_map(|f| &f.items)
                    .filter(|i| i.kind == "public.message" && i.key == block)
                    .collect();
            }
        }
        Vec::new()
    }
    pub fn identity_holds(&self, p: &Part) -> bool {
        if p.received_offset.is_none() {
            return p.kind == "public.gap";
        }
        let Some(f) = p.received_offset.and_then(|at| self.at(at)) else {
            return false;
        };
        if p.native_item_id.starts_with("withheld/") {
            return self.withheld_holds(p, f);
        }
        let located = self.located(p);
        if !located.is_empty() {
            // DC-S2C-HELD (4): a message part carries an activity only as the holding family's notice, at an
            // agentMessage's completion.
            return p.kind != "public.message"
                || p.activity.as_deref().is_none_or(|activity| {
                    self.family == Family::CodexHeld
                        && NOTICES.contains(&activity)
                        && located
                            .iter()
                            .any(|i| i.end && i.key.starts_with("message/"))
                });
        }
        let id = base_id(&p.native_item_id);
        if p.kind == "public.diagnostic" {
            if f.suppressed {
                return false;
            }
            let Some(activity) = p.activity.as_deref() else {
                return false;
            };
            if !DIAGNOSTICS.contains(&activity)
                && !(self.family == Family::CodexHeld && HELD_DIAGNOSTICS.contains(&activity))
            {
                return false;
            }
            let head = format!("diagnostic/{activity}/{}/", f.native_kind);
            let Some(tail) = id.strip_prefix(&head) else {
                return false;
            };
            return tail == "first"
                || tail
                    .strip_prefix("summary/")
                    .and_then(decimal)
                    .is_some_and(|n| n > 1);
        }
        if p.kind == "public.gap" {
            let Some(reason) = p.activity.as_deref().filter(|s| !s.is_empty()) else {
                return false;
            };
            let head = format!("gap/{}/{reason}", f.offset);
            return id == head
                || id.strip_prefix(&(head + "/")).is_some_and(|block| {
                    self.frames
                        .iter()
                        .filter(|prior| prior.offset <= f.offset)
                        .flat_map(|prior| &prior.blocks)
                        .any(|key| key == block)
                });
        }
        false
    }
    /// DC-S2C-HELD (1), (2): the holding family's registration of a held answer (a diagnostic with no body, never
    /// complete) or the gap the attempt's end writes with its identity (`current` false, never complete), both
    /// `withheld/<offset>/<phase>/message/<id>` at the message's first frame: its offset, its item id, its phase.
    fn withheld_holds(&self, p: &Part, f: &Frame) -> bool {
        let shape = match p.kind.as_str() {
            "public.diagnostic" => !p.complete && p.text.is_empty(),
            "public.gap" => !p.complete && !p.current && p.text.is_empty(),
            _ => false,
        };
        self.family == Family::CodexHeld
            && shape
            && p.activity.as_deref() == Some(WITHHELD)
            && withheld(&p.native_item_id).is_some_and(|(offset, phase, id)| {
                Some(offset) == p.received_offset
                    && f.opens
                        .as_ref()
                        .is_some_and(|(opened, start)| opened == id && *start == phase)
            })
    }
    pub fn ended(&self, p: &Part) -> bool {
        if !self.identity_holds(p) {
            return false;
        }
        // Aggregated diagnostics are complete as an observation of that frame kind, not a native tool result.
        if p.kind == "public.diagnostic" && base_id(&p.native_item_id).starts_with("diagnostic/") {
            return base_id(&p.native_item_id)
                .rsplit_once("/summary/")
                .and_then(|(_, count)| decimal(count))
                .is_some_and(|count| count > 1);
        }
        let own = self.located(p);
        self.frames
            .iter()
            .filter(|f| Some(f.offset) >= p.received_offset)
            .any(|f| {
                f.items.iter().any(|end| {
                    end.end && own.iter().any(|i| i.key == end.key && i.kind == end.kind)
                })
            })
    }
    pub fn carries_text(&self, p: &Part, text: &str) -> bool {
        let own = self.located(p);
        own.iter().any(|source| {
            if p.kind != "public.message" {
                return source.text.contains(text);
            }
            let mut deltas = String::new();
            for i in self
                .frames
                .iter()
                .flat_map(|f| &f.items)
                .filter(|i| i.key == source.key && i.kind == "public.message")
            {
                if i.delta {
                    deltas.push_str(&i.text);
                } else if i.text.contains(text) {
                    return true;
                }
            }
            deltas.contains(text)
        })
    }
}
fn decimal(s: &str) -> Option<u64> {
    let n = s.parse::<u64>().ok()?;
    (n.to_string() == s).then_some(n)
}
/// DC-S2C-HELD: `withheld/<offset>/<phase>/message/<id>` as (offset, phase, id), the offset in canonical decimal.
fn withheld(id: &str) -> Option<(u64, &str, &str)> {
    let (offset, rest) = id.strip_prefix("withheld/")?.split_once('/')?;
    let (phase, item) = rest.split_once('/')?;
    Some((decimal(offset)?, phase, item.strip_prefix("message/")?))
}
fn base_id(id: &str) -> &str {
    match id.rsplit_once("/segment/") {
        Some((base, n)) if decimal(n).is_some() => base,
        _ => id,
    }
}

/// The ONE closed table: (family, parsed native frame type) -> identity paths, text paths, native ends,
/// usage values and mapped activity. Unknown rows yield only a diagnostic; no substring match on JSON bytes.
fn frame(family: Family, v: &Value, offset: u64, pi_message: &mut Option<String>) -> Frame {
    let kind = tag(&v[if matches!(family, Family::Codex | Family::CodexHeld) {
        "method"
    } else {
        "type"
    }])
    .unwrap_or("unknown");
    // Deduplication is a column of this same native table; consumers do not parse native paths again.
    let dedup_key = match (family, kind) {
        // DC-S2C-HELD (5), DC-S2BP-REUSE-DUP: under the hold only an item frame identical in method and params
        // repeats one; the (method, id) dedup decides nothing.
        (Family::CodexHeld, "item/started" | "item/completed") => {
            Some(format!("{kind}\n{}", v["params"]))
        }
        (Family::CodexHeld, _) => None,
        (Family::Claude, _) => v["uuid"].as_str().map(str::to_owned),
        (Family::Codex, _) => v["params"]["item"]["id"]
            .as_str()
            .map(|id| format!("{kind}/{id}")),
        (Family::Exec, _) => v["item"]["id"].as_str().map(|id| format!("{kind}/{id}")),
        (Family::Pi, "message_update") => None,
        (Family::Pi, _) => v["message"]["responseId"]
            .as_str()
            .or(v["toolCallId"].as_str())
            .map(|id| format!("{kind}/{id}")),
    };
    // DC-S2C-HELD: both App Server families read the same native frames; what the holding one publishes differs.
    let family = if family == Family::CodexHeld {
        Family::Codex
    } else {
        family
    };
    let mut out = Frame {
        offset,
        suppressed: false,
        dedup_key,
        native_kind: kind.into(),
        items: Vec::new(),
        blocks: Vec::new(),
        usage: None,
        activity: None,
        unmapped_activity: true,
        names: None,
        opens: None,
    };
    let receive = format!("receive/{offset}");
    match (family, kind) {
        (Family::Claude, "assistant" | "user") => {
            let id = v["uuid"].as_str().unwrap_or(&receive);
            let m = &v["message"];
            if let Some(first) = m["content"]
                .as_array()
                .and_then(|cs| cs.first())
                .and_then(|c| tag(&c["type"]))
            {
                out.native_kind = format!("{kind}/{first}");
            }
            for (index, c) in m["content"].as_array().into_iter().flatten().enumerate() {
                let index = index as u64;
                match (kind, c["type"].as_str()) {
                    ("assistant", Some("text")) => out.items.push(item(
                        id,
                        format!(
                            "message/{}/{id}/text/{index}",
                            m["id"].as_str().unwrap_or(id)
                        ),
                        "public.message",
                        string(&c["text"]),
                        true,
                        index,
                    )),
                    ("user", Some("text")) => {
                        if let Some(input) = v["input_id"].as_str().or(m["input_id"].as_str()) {
                            out.items.push(item(
                                id,
                                format!("input/{input}"),
                                "public.message",
                                string(&c["text"]),
                                true,
                                index,
                            ));
                        }
                    }
                    ("assistant", Some("tool_use")) => {
                        if let Some(call) = c["id"].as_str() {
                            out.items.push(item(
                                id,
                                format!("tool/{call}"),
                                "public.tool_started",
                                arguments(&c["input"]),
                                false,
                                index,
                            ));
                        }
                    }
                    ("user", Some("tool_result")) => {
                        if let Some(call) = c["tool_use_id"].as_str() {
                            out.items.push(item(
                                id,
                                format!("tool/{call}"),
                                "public.tool_completed",
                                public_text(&c["content"]),
                                true,
                                index,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        (Family::Claude, "result") => {
            let id = v["uuid"].as_str().unwrap_or(&receive);
            let mut usage = tokens(&v["usage"], false);
            usage["cost_usd"] = json!(cost(&v["total_cost_usd"]));
            if let Some(models) = v["modelUsage"].as_object().filter(|m| m.len() == 1)
                && let Some(model) = models.values().next()
            {
                usage["context_limit"] = json!(model["contextWindow"].as_u64());
            }
            out.usage = Some(usage);
            out.activity = Some("usage".into());
            out.items.push(item(
                id,
                id.into(),
                "public.activity",
                String::new(),
                true,
                0,
            ));
            // Result completes turn text, never a tool_use. Claude's mapped assistant text already ends on its frame.
            let error = v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            if v["is_error"] == true && !error.is_empty() {
                out.items.push(item(
                    &format!("error/{offset}"),
                    format!("error/{offset}"),
                    "public.diagnostic",
                    error,
                    true,
                    0,
                ));
            }
        }
        (Family::Claude, "system") => {
            if let Some(sub) = tag(&v["subtype"]) {
                out.native_kind = format!("system/{sub}");
            }
            if v["subtype"] == "compact_boundary" {
                let id = v["uuid"].as_str().unwrap_or(&receive);
                out.activity = Some("compaction_completed".into());
                out.items.push(item(
                    id,
                    id.into(),
                    "public.activity",
                    String::new(),
                    false,
                    0,
                ));
            }
        }
        (
            Family::Codex | Family::Exec,
            "item/started" | "item/completed" | "item.started" | "item.completed",
        ) => {
            let app = family == Family::Codex;
            let params = if app { &v["params"] } else { v };
            let it = &params["item"];
            let ty = it["type"].as_str().unwrap_or("");
            if let Some(ty) = tag(&it["type"]) {
                out.native_kind = format!("{kind}/{ty}");
            }
            if let Some(native) = it["id"].as_str() {
                let id = format!("{kind}/{native}");
                let done = matches!(kind, "item/completed" | "item.completed");
                if app {
                    out.names = Some(native.into());
                    if kind == "item/started"
                        && ty == "agentMessage"
                        && it["phase"] == "final_answer"
                    {
                        out.opens = Some((native.into(), "final_answer"));
                    }
                }
                if matches!(ty, "agentMessage" | "agent_message") {
                    out.blocks.push(format!("message/{native}"));
                }
                match ty {
                    "agentMessage" | "agent_message" if done => out.items.push(item(
                        &id,
                        format!("message/{native}"),
                        "public.message",
                        string(&it["text"]),
                        true,
                        0,
                    )),
                    "userMessage" | "user_message" if done => {
                        if let Some(input) = it["input_id"].as_str().or(params["input_id"].as_str())
                        {
                            out.items.push(item(
                                &id,
                                format!("input/{input}"),
                                "public.message",
                                public_text(&it["content"]),
                                true,
                                0,
                            ));
                        }
                    }
                    "commandExecution"
                    | "command_execution"
                    | "collabAgentToolCall"
                    | "mcpToolCall"
                    | "dynamicToolCall" => {
                        let command = ty == "commandExecution" || ty == "command_execution";
                        let output = if app {
                            "aggregatedOutput"
                        } else {
                            "aggregated_output"
                        };
                        // S2C-R-451: the product's OUTPUT_UNAVAILABLE condition read from the frame
                        // (public_stream.rs `unavailable = done && output.is_none()`): a command completed without its
                        // output (absent or null) is an end, never a complete one; an empty string is complete.
                        let unavailable = command && done && it[output].as_str().is_none();
                        let text = if command {
                            string(&it[if done { output } else { "command" }])
                        } else if !done {
                            arguments(&it["arguments"])
                        } else if ty == "mcpToolCall" {
                            public_text(&it["result"]["content"])
                        } else if ty == "dynamicToolCall" {
                            it["contentItems"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter(|c| c["type"] == "inputText")
                                .filter_map(|c| c["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            String::new()
                        };
                        out.items.push(item(
                            &id,
                            format!("tool/{native}"),
                            if done {
                                "public.tool_completed"
                            } else {
                                "public.tool_started"
                            },
                            text,
                            done && !unavailable,
                            0,
                        ));
                    }
                    "contextCompaction" => {
                        out.activity = Some(
                            if done {
                                "compaction_completed"
                            } else {
                                "compacting"
                            }
                            .into(),
                        );
                        out.items.push(item(
                            &id,
                            format!("activity/{native}"),
                            "public.activity",
                            String::new(),
                            done,
                            0,
                        ));
                    }
                    _ => {}
                }
            }
        }
        (Family::Codex, "item/agentMessage/delta") => {
            if let Some(id) = v["params"]["itemId"].as_str() {
                out.names = Some(id.into());
                out.opens = Some((id.into(), "unstarted"));
                let mut i = item(
                    &format!("delta/{id}/{offset}"),
                    format!("message/{id}"),
                    "public.message",
                    string(&v["params"]["delta"]),
                    false,
                    0,
                );
                i.delta = true;
                out.items.push(i);
            }
        }
        (Family::Codex, "thread/tokenUsage/updated") | (Family::Exec, "turn.completed") => {
            let app = family == Family::Codex;
            let mut usage = tokens(
                if app {
                    &v["params"]["tokenUsage"]["total"]
                } else {
                    &v["usage"]
                },
                app,
            );
            if app {
                usage["context_limit"] =
                    json!(v["params"]["tokenUsage"]["modelContextWindow"].as_u64());
            }
            out.usage = Some(usage);
            out.activity = Some("usage".into());
            out.items.push(item(
                &format!("usage/{offset}"),
                format!("usage/{offset}"),
                "public.activity",
                String::new(),
                !app,
                0,
            ));
        }
        (Family::Codex, "error")
        | (Family::Exec, "error" | "turn.failed")
        | (Family::Pi, "response") => {
            let error = match (family, kind) {
                (Family::Codex, _) => string(&v["params"]["error"]["message"]),
                (Family::Exec, "turn.failed") => string(&v["error"]["message"]),
                (Family::Exec, _) => string(&v["message"]),
                (Family::Pi, _) if v["success"] == false => string(&v["error"]),
                _ => String::new(),
            };
            if family == Family::Codex || !error.is_empty() {
                out.items.push(item(
                    &format!("error/{offset}"),
                    format!("error/{offset}"),
                    "public.diagnostic",
                    error,
                    family != Family::Codex,
                    0,
                ));
            }
        }
        (Family::Pi, "message_start") => {
            if v["message"]["role"] == "assistant" {
                *pi_message = Some(format!("message/{offset}"));
                out.blocks.push(format!("message/{offset}"));
            }
        }
        (Family::Pi, "message_update") => {
            let e = &v["assistantMessageEvent"];
            out.blocks
                .push(pi_message.as_deref().unwrap_or(&receive).into());
            if let Some(ty) = tag(&e["type"]) {
                out.native_kind = format!("message_update/{ty}");
            }
            if e["type"] == "text_delta" {
                let block = format!(
                    "{}/text/{}",
                    pi_message.as_deref().unwrap_or(&receive),
                    e["contentIndex"].as_u64().unwrap_or(0)
                );
                let mut i = item(
                    &receive,
                    block,
                    "public.message",
                    string(&e["delta"]),
                    false,
                    0,
                );
                i.delta = true;
                i.end_index = Some(e["contentIndex"].as_u64().unwrap_or(0));
                out.items.push(i);
            }
        }
        (Family::Pi, "message_end") => {
            let m = &v["message"];
            let id = m["responseId"]
                .as_str()
                .map(|r| format!("message_end/{r}"))
                .unwrap_or(receive.clone());
            if m["role"] == "assistant" {
                out.blocks.push(pi_message.as_deref().unwrap_or(&id).into());
                for (index, c) in m["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter(|(_, c)| c["type"] == "text")
                {
                    out.items.push(item(
                        &id,
                        format!("{}/text/{index}", pi_message.as_deref().unwrap_or(&id)),
                        "public.message",
                        string(&c["text"]),
                        true,
                        index as u64,
                    ));
                }
                out.usage = Some(
                    json!({"input_tokens":m["usage"]["input"].as_u64(), "output_tokens":m["usage"]["output"].as_u64(),
                    "total_tokens":m["usage"]["totalTokens"].as_u64(), "cost_usd":cost(&m["usage"]["cost"]["total"]), "context_limit":null}),
                );
                out.activity = Some("usage".into());
                // Product usage.part is the number of message parts this frame emitted (zero or more, coalescing dependent).
                let count = out.items.len();
                for index in 0..=count {
                    out.items.push(item(
                        &format!("usage/{id}"),
                        format!("usage/{id}"),
                        "public.activity",
                        String::new(),
                        false,
                        index as u64,
                    ));
                }
            } else if m["role"] == "user"
                && let Some(input) = m["input_id"].as_str().or(v["input_id"].as_str())
            {
                out.items.push(item(
                    &id,
                    format!("input/{input}"),
                    "public.message",
                    public_text(&m["content"]),
                    true,
                    0,
                ));
            }
            if m["errorMessage"].as_str().is_some_and(|s| !s.is_empty()) {
                out.items.push(item(
                    &format!("error/{offset}"),
                    format!("error/{offset}"),
                    "public.diagnostic",
                    string(&m["errorMessage"]),
                    true,
                    0,
                ));
            }
        }
        (Family::Pi, "tool_execution_start" | "tool_execution_end") => {
            if let Some(call) = v["toolCallId"].as_str() {
                let done = kind == "tool_execution_end";
                // S2C-R-451: the product's condition (public_stream.rs: a tool end whose full output could not be
                // saved, `result.details.fullOutputError`) ends the tool incomplete.
                let unavailable = done && v["result"]["details"].get("fullOutputError").is_some();
                out.items.push(item(
                    &format!("{kind}/{call}"),
                    format!("tool/{call}"),
                    if done {
                        "public.tool_completed"
                    } else {
                        "public.tool_started"
                    },
                    if done {
                        public_text(&v["result"]["content"])
                    } else {
                        arguments(&v["args"])
                    },
                    done && !unavailable,
                    0,
                ));
            }
        }
        (
            Family::Pi,
            "compaction_start" | "compaction_end" | "auto_retry_start" | "auto_retry_end",
        ) => {
            let id = v["message"]["responseId"]
                .as_str()
                .map(|r| format!("{kind}/{r}"))
                .unwrap_or(receive);
            out.activity = Some(kind.into());
            out.items.push(item(
                &id,
                id.clone(),
                "public.activity",
                String::new(),
                false,
                0,
            ));
        }
        _ => {
            if family == Family::Codex && tag(&v["method"]).is_none() && !v["id"].is_null() {
                out.native_kind = "jsonrpc_response".into();
            }
        }
    }
    out.unmapped_activity = out.activity.is_none();
    out.blocks
        .extend(out.items.iter().map(|item| item.key.clone()));
    out
}
