//! The driver's pure judgements over what it read (ADR-045 decision 6 items 2-4 and 7, decision 1's class table,
//! decision 5's cli_version rule). Each returns whether its assertion holds and, if not, why: an input to
//! DC-S2-VERDICT's row (a) or (e), never a verdict.

#![allow(dead_code)]

use serde_json::Value;
use std::path::{Path, PathBuf};

/// A committed public part of one attempt as the driver read it (timeline or the host's export of `public.%`).
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub seq: u64,
    /// `public.message`, `public.tool_started`, `public.tool_completed`, `public.activity`, `public.gap`, ...
    pub kind: String,
    pub block_id: String,
    pub native_stream: String,
    pub native_item_id: String,
    pub part: u64,
    /// The byte offset in the raw log of the frame the part came from (`received_offset`, CR-028:166).
    /// `None` is a terminal gap with no native frame (S2C-R-204): it is not offset 0.
    pub received_offset: Option<u64>,
    pub speaker: Option<String>,
    pub activity: Option<String>,
    pub usage: Option<Value>,
    pub complete: bool,
    pub current: bool,
    pub text: String,
}

impl Part {
    /// A part from a committed event's payload (`crates/hoh-core/src/persistence/public.rs`) and its body text.
    pub fn of(seq: u64, kind: &str, payload: &Value, text: String) -> Part {
        let s = |k: &str| payload[k].as_str().unwrap_or_default().to_owned();
        Part {
            seq,
            kind: kind.to_owned(),
            block_id: s("block_id"),
            native_stream: s("native_stream"),
            native_item_id: s("native_item_id"),
            part: payload["part"].as_u64().unwrap_or_default(),
            received_offset: payload.get("received_offset").and_then(|v| v.as_u64()),
            speaker: payload["speaker"].as_str().map(str::to_owned),
            activity: payload["activity"].as_str().map(str::to_owned),
            usage: payload.get("usage").filter(|u| !u.is_null()).cloned(),
            complete: payload["complete"] == Value::Bool(true),
            current: payload["current"] != Value::Bool(false),
            text,
        }
    }
}

/// S2D-F-203: every public part of the attempt, in persisted `seq` order, has a raw offset no smaller than the one
/// before it (one frame may give several parts).
pub fn seq_follows_raw_order(parts: &[Part]) -> Result<(), String> {
    // A gap with no native offset is not a frame and does not take part in the order (S2C-R-204).
    let mut sorted: Vec<&Part> = parts
        .iter()
        .filter(|p| p.received_offset.is_some())
        .collect();
    sorted.sort_by_key(|p| p.seq);
    for pair in sorted.windows(2) {
        let (Some(earlier), Some(later)) = (pair[0].received_offset, pair[1].received_offset)
        else {
            return Err(format!(
                "seq_order: {} {} lost its offset after the filter",
                pair[0].kind, pair[0].seq
            ));
        };
        if later < earlier {
            return Err(format!(
                "seq_order: {} {} (offset {later}) after {} {} (offset {earlier})",
                pair[1].kind, pair[1].seq, pair[0].kind, pair[0].seq,
            ));
        }
    }
    Ok(())
}

/// The raw frame a part names: the line of `raw` starting at `offset` (item 2: one frame per identity).
pub fn frame_at(raw: &[u8], offset: u64) -> Option<&[u8]> {
    let at = usize::try_from(offset).ok()?;
    if at >= raw.len() || (at > 0 && raw[at - 1] != b'\n') {
        return None;
    }
    let end = raw[at..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(raw.len(), |n| at + n);
    Some(&raw[at..end])
}

/// Synthetic `native_item_id` prefixes minted in `crates/hoh-agents/src/public_stream.rs` (not native ids).
/// Offset-addressed: `usage/{offset}`, `receive/{offset}`, `error/{offset}`, `gap/{offset}[/…]`,
/// `message/{offset}` (Pi `message_start`). Composed: `message/{id}`, `message/{id}/{uuid}/text/{i}`,
/// `message/{uuid}/{uuid}/text/{i}`, `message/{offset}/text/{i}`, `tool/{id}`, `tool/{call}`,
/// `activity/{id}`, `{kind}/{response}` (`message_end/{responseId}`), `usage/{id}` (`usage/message_end/{responseId}`),
/// `usage/{kind}/{response}`, `delta/{id}/{offset}`, `diagnostic/{activity}/{kind}[/summary/{count}|/first]`,
/// `tail/{block}/{first}`, `input/{input_id}`, `error/{offset}`, `{native_item_id}/segment/{segment}`,
/// `gap/{offset}/{reason}[/{block}]`, `message_update/{ev}`.
const SYNTHETIC_HEADS: &[&str] = &[
    "usage",
    "receive",
    "error",
    "gap",
    "message",
    "message_end",
    "message_update",
    "delta",
    "tail",
    "diagnostic",
    "input",
    "tool",
    "activity",
    "segment",
    "text",
    "summary",
    "first",
];

/// Whether `frame` is the raw frame of a synthetic or native `native_item_id` (S2C-R-204).
/// Offset-addressed ids must name this part's offset. Composed ids must carry an embedded native id,
/// not the whole synthetic string as a literal substring.
fn frame_carries(frame: &str, native_item_id: &str, offset: u64) -> bool {
    let id = match native_item_id.rsplit_once("/segment/") {
        Some((base, seg)) if !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => native_item_id,
    };
    if frame.contains(id) {
        return true;
    }
    let segs: Vec<&str> = id.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 2 {
        let offset_head = matches!(segs[0], "usage" | "receive" | "error" | "gap" | "message");
        if offset_head && segs[1].parse::<u64>().ok() == Some(offset) {
            return true;
        }
        if segs[0] == "delta" && segs.get(2).and_then(|s| s.parse::<u64>().ok()) == Some(offset) {
            return true;
        }
    }
    segs.iter().any(|seg| {
        !SYNTHETIC_HEADS.contains(seg)
            && !seg.bytes().all(|b| b.is_ascii_digit())
            && frame.contains(seg)
    })
}

/// Every part locates its frame in the raw log, and that frame names its native item (when it has one).
pub fn parts_locate_frames(parts: &[Part], raw: &[u8]) -> Result<(), String> {
    for p in parts {
        let Some(offset) = p.received_offset else {
            if p.kind == "public.gap" {
                continue;
            }
            return Err(format!(
                "frame_identity: {} {} names no offset, which starts no frame",
                p.kind, p.seq
            ));
        };
        let Some(frame) = frame_at(raw, offset) else {
            return Err(format!(
                "frame_identity: {} {} names offset {offset}, which starts no frame",
                p.kind, p.seq
            ));
        };
        if !p.native_item_id.is_empty()
            && !frame_carries(&String::from_utf8_lossy(frame), &p.native_item_id, offset)
        {
            return Err(format!(
                "frame_identity: {} {}'s frame at {offset} does not carry its item {}",
                p.kind, p.seq, p.native_item_id
            ));
        }
    }
    Ok(())
}

/// Text-bearing fields of one raw frame (`text`, `delta.text`, `message.content`). Not the raw JSON.
fn text_fields(value: &Value) -> String {
    let mut out = String::new();
    if let Some(text) = value.get("text").and_then(|t| t.as_str()) {
        out.push_str(text);
    }
    if let Some(text) = value.pointer("/delta/text").and_then(|t| t.as_str()) {
        out.push_str(text);
    }
    match value.pointer("/message/content") {
        Some(Value::String(text)) => out.push_str(text),
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                    out.push_str(text);
                }
            }
        }
        _ => {}
    }
    out
}

/// Assistant text from `offset` through the completing frame, so a marker split across merged deltas is visible.
fn span_text(raw: &[u8], offset: u64) -> String {
    let mut out = String::new();
    let mut at = usize::try_from(offset).unwrap_or(usize::MAX);
    let mut frames = 0u32;
    while at < raw.len() && frames < 64 {
        let Some(frame) = frame_at(raw, at as u64) else {
            break;
        };
        let value: Value = serde_json::from_slice(frame).unwrap_or(Value::Null);
        let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if frames > 0 && matches!(kind, "content_block_start" | "message_start") {
            break;
        }
        out.push_str(&text_fields(&value));
        at += frame.len() + 1;
        frames += 1;
        let completed = matches!(
            kind,
            "content_block_stop" | "message_stop" | "message_end" | "tool_execution_end"
        ) || value.get("method").and_then(|m| m.as_str()) == Some("item/completed");
        if completed {
            break;
        }
    }
    out
}

/// DC-S2-MARKERS rev 2 and item 3: every occurrence of a marker on the persisted side lies in a part whose raw frame
/// carries it (no invented text); at least one assistant message block carries the role's reply marker and the LAST
/// assistant message block carries it; each seed file has a `tool_completed` whose `tool_started` names the file and
/// whose output carries the file's marker.
pub fn markers_hold(
    parts: &[Part],
    raw: &[u8],
    reply: &str,
    files: &[(&str, &str)],
) -> Result<(), String> {
    let all: Vec<&str> = std::iter::once(reply)
        .chain(files.iter().map(|(_, m)| *m))
        .collect();
    for p in parts {
        for marker in all.iter().filter(|m| p.text.contains(**m)) {
            let carried = p.received_offset.is_some_and(|offset| {
                if p.kind == "public.message" {
                    span_text(raw, offset).contains(*marker)
                } else {
                    frame_at(raw, offset)
                        .is_some_and(|f| String::from_utf8_lossy(f).contains(*marker))
                }
            });
            if !carried {
                return Err(format!(
                    "marker_invented: {marker} in {} {} is not in its raw frame",
                    p.kind, p.seq
                ));
            }
        }
    }
    let mut assistant: Vec<&Part> = parts
        .iter()
        .filter(|p| p.kind == "public.message" && p.speaker.as_deref() == Some("assistant"))
        .collect();
    assistant.sort_by_key(|p| p.seq);
    // A block may come in several parts: a block carries the marker if one of its parts does.
    let mut blocks: Vec<(&str, bool)> = Vec::new();
    for p in &assistant {
        match blocks.iter_mut().find(|(b, _)| *b == p.block_id) {
            Some((_, has)) => *has |= p.text.contains(reply),
            None => blocks.push((&p.block_id, p.text.contains(reply))),
        }
    }
    if !blocks.iter().any(|(_, has)| *has) {
        return Err(format!(
            "reply_marker: no assistant message block carries {reply}"
        ));
    }
    if let Some((last, false)) = blocks.last() {
        return Err(format!(
            "reply_marker: the last assistant message block {last} does not carry {reply}"
        ));
    }
    for (file, marker) in files {
        let read = parts.iter().any(|done| {
            done.kind == "public.tool_completed"
                && done.text.contains(*marker)
                && parts.iter().any(|start| {
                    start.kind == "public.tool_started"
                        && start.native_item_id == done.native_item_id
                        && start.text.contains(*file)
                })
        });
        if !read {
            return Err(format!(
                "tool_read: no tool_completed reads {file} with its marker"
            ));
        }
    }
    Ok(())
}

/// Item 2: at least two tool pairs (`tool_started` and `tool_completed` of one native item).
pub fn tool_pairs(parts: &[Part]) -> usize {
    let mut items: Vec<&str> = parts
        .iter()
        .filter(|p| p.kind == "public.tool_completed")
        .filter(|done| {
            parts
                .iter()
                .any(|s| s.kind == "public.tool_started" && s.native_item_id == done.native_item_id)
        })
        .map(|p| p.native_item_id.as_str())
        .collect();
    items.sort_unstable();
    items.dedup();
    items.len()
}

/// No part is `complete` unless its native item ended in the raw log: a `public.gap` or a completed part is what an
/// open part may end with (invariant 4). `ended` says whether the raw log has the item's own end.
pub fn no_invented_complete(parts: &[Part], ended: impl Fn(&Part) -> bool) -> Result<(), String> {
    match parts
        .iter()
        .find(|p| p.complete && p.kind != "public.gap" && !ended(p))
    {
        Some(p) => Err(format!(
            "complete_without_end: {} {} ({}) is complete without its native end",
            p.kind, p.seq, p.native_item_id
        )),
        None => Ok(()),
    }
}

/// A usage part as the family's mapping gives it (decision 6's source table): a `public.usage` part, or an activity
/// whose `activity` is `usage` (ui_projection.rs `read_last_activity` names both `usage`).
fn is_usage(p: &Part) -> bool {
    p.kind == "public.usage"
        || (p.kind == "public.activity" && p.activity.as_deref() == Some("usage"))
}

/// DC-S2-USAGE: the fold of the attempt's mapped usage parts committed by `h` (the latest one's value), or `None`.
pub fn usage_oracle(parts: &[Part], h: u64) -> Option<Value> {
    parts
        .iter()
        .filter(|p| p.seq <= h && is_usage(p))
        .max_by_key(|p| p.seq)
        .and_then(|p| p.usage.clone())
}

/// Whether `part` has a native end frame strictly after its own frame (S2C-R-204).
/// Claude: `result`, `content_block_stop`, `message_stop`. Codex: `item/completed` naming the id.
/// Pi: `message_end`, `tool_execution_end`. The part's own frame is not an end.
pub fn native_end_after(_parts: &[Part], part: &Part, raw: &[u8]) -> bool {
    let Some(offset) = part.received_offset else {
        return false;
    };
    let id = part
        .native_item_id
        .rsplit('/')
        .find(|seg| !seg.is_empty() && !seg.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or("");
    let Some(own) = frame_at(raw, offset) else {
        return false;
    };
    let mut at = usize::try_from(offset).unwrap_or(0) + own.len() + 1;
    while at < raw.len() {
        let Some(frame) = frame_at(raw, at as u64) else {
            break;
        };
        let value: Value = serde_json::from_slice(frame).unwrap_or(Value::Null);
        let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let method = value.get("method").and_then(|t| t.as_str()).unwrap_or("");
        let text = String::from_utf8_lossy(frame);
        let mentions = !id.is_empty() && text.contains(id);
        let ended = match kind {
            "result" => true,
            "message_stop" | "content_block_stop" | "message_end" | "tool_execution_end" => {
                mentions
            }
            _ => false,
        } || (method == "item/completed" && mentions);
        if ended {
            return true;
        }
        at += frame.len() + 1;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameUse {
    MappedUsage,
    MappedCompaction,
    Unmapped,
    None,
}

fn object_present(value: &Value) -> bool {
    value.is_object()
}

/// ADR-045's family source table: mapped usage/compaction versus frames that must not yield a part.
fn frame_use(family: &str, value: &Value) -> FrameUse {
    let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let method = value.get("method").and_then(|t| t.as_str()).unwrap_or("");
    match family {
        "claude-stream-json-v1" => {
            if kind == "result"
                && (object_present(&value["usage"]) || object_present(&value["modelUsage"]))
            {
                FrameUse::MappedUsage
            } else if kind == "system" && value["subtype"] == "compact_boundary" {
                FrameUse::MappedCompaction
            } else if kind == "assistant" && object_present(&value["message"]["usage"])
                || kind == "message_start" && object_present(&value["message"]["usage"])
                || kind == "stream_event" && object_present(&value["usage"])
            {
                FrameUse::Unmapped
            } else {
                FrameUse::None
            }
        }
        "codex-app-server-v1" => {
            let item_type = value
                .pointer("/params/item/type")
                .or_else(|| value.pointer("/item/type"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            if method == "thread/tokenUsage/updated" {
                FrameUse::MappedUsage
            } else if matches!(method, "item/started" | "item/completed")
                && item_type == "contextCompaction"
            {
                FrameUse::MappedCompaction
            } else {
                FrameUse::None
            }
        }
        "codex-exec-v1" => {
            if kind == "turn.completed" && object_present(&value["usage"]) {
                FrameUse::MappedUsage
            } else {
                FrameUse::None
            }
        }
        "pi-rpc-v1" => {
            if kind == "message_end"
                && value["message"]["role"] == "assistant"
                && object_present(&value["message"]["usage"])
            {
                FrameUse::MappedUsage
            } else if matches!(
                kind,
                "compaction_start" | "compaction_end" | "auto_retry_start" | "auto_retry_end"
            ) {
                FrameUse::MappedCompaction
            } else if kind == "message_update" && object_present(&value["usage"])
                || matches!(kind, "message_start" | "turn_end")
                    && object_present(&value["message"]["usage"])
                || kind.starts_with("auto_compaction_")
            {
                FrameUse::Unmapped
            } else {
                FrameUse::None
            }
        }
        _ => FrameUse::None,
    }
}

fn persisted_at(parts: &[Part], offset: u64, usage: bool) -> bool {
    parts.iter().any(|p| {
        p.received_offset == Some(offset)
            && if usage {
                is_usage(p)
            } else {
                p.kind == "public.activity"
                    && p.activity.as_deref().is_some_and(|a| {
                        matches!(
                            a,
                            "compaction_completed"
                                | "compacting"
                                | "compaction_start"
                                | "compaction_end"
                                | "auto_retry_start"
                                | "auto_retry_end"
                        )
                    })
            }
    })
}

/// DC-S2-USAGE from the raw mapped frames (ADR-045 family source table).
/// An unmapped frame that yielded a usage or compaction part fails `unmapped_frame_yielded_part`.
/// A mapped frame with no persisted part fails, and the reason is not `NOT_PROVIDED`.
/// An unmapped frame that yielded nothing is not a failure.
pub fn raw_usage_holds(family: &str, raw: &[u8], parts: &[Part]) -> Result<(), String> {
    let mut at = 0usize;
    while at < raw.len() {
        let Some(frame) = frame_at(raw, at as u64) else {
            break;
        };
        let offset = at as u64;
        let value: Value = serde_json::from_slice(frame).unwrap_or(Value::Null);
        match frame_use(family, &value) {
            FrameUse::Unmapped => {
                if persisted_at(parts, offset, true) || persisted_at(parts, offset, false) {
                    return Err(format!(
                        "unmapped_frame_yielded_part: {family} frame at {offset} yielded a part"
                    ));
                }
            }
            FrameUse::MappedUsage => {
                if !persisted_at(parts, offset, true) {
                    return Err(format!(
                        "mapped usage frame at {offset} has no persisted part"
                    ));
                }
            }
            FrameUse::MappedCompaction => {
                if !persisted_at(parts, offset, false) {
                    return Err(format!(
                        "mapped compaction frame at {offset} has no persisted part"
                    ));
                }
            }
            FrameUse::None => {}
        }
        at += frame.len() + 1;
    }
    Ok(())
}

/// Claude's family has usage only from `result`: no usage part before the result's part (`result_seq`, none while it
/// has not come).
pub fn claude_usage_only_after_result(
    parts: &[Part],
    result_seq: Option<u64>,
) -> Result<(), String> {
    match parts
        .iter()
        .find(|p| is_usage(p) && result_seq.is_none_or(|r| p.seq < r))
    {
        Some(p) => Err(format!(
            "usage_before_result: usage part {} before claude's result",
            p.seq
        )),
        None => Ok(()),
    }
}

/// An activity of the run as the projection's `last_activity` counts them (`ui/baseline.rs:133-138`).
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub seq: u64,
    pub attempt: String,
    pub activity: Option<String>,
    pub usage: Option<Value>,
    pub current: bool,
}

/// The 455 rule: the `last_activity` expected at `h` is the run's latest current activity before `h`, whatever it is.
pub fn expected_last_activity(run: &[Activity], h: u64) -> Option<&Activity> {
    run.iter()
        .filter(|a| a.seq <= h && a.current)
        .max_by_key(|a| a.seq)
}

/// The projection's `last_activity` at `h` against the 455 expectation (seq and usage).
pub fn last_activity_holds(run: &[Activity], h: u64, projected: &Value) -> Result<(), String> {
    match (expected_last_activity(run, h), projected) {
        (None, Value::Null) => Ok(()),
        (Some(a), p)
            if p["seq"].as_u64() == Some(a.seq)
                && p.get("usage").filter(|u| !u.is_null()) == a.usage.as_ref() =>
        {
            Ok(())
        }
        (want, got) => Err(format!(
            "last_activity at {h}: expected {:?}, projected {got}",
            want.map(|a| (a.seq, &a.usage))
        )),
    }
}

/// Decision 1's process class of an executable mapping, by the first row that matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExeClass {
    K1,
    K0,
    K3,
    K4a,
    K2,
    K4b,
}

/// The directories the class table needs.
#[derive(Debug, Clone)]
pub struct Classes {
    pub snapshot: PathBuf,
    /// The check's own directories (the fixture and checkouts, its TMPDIR, the evidence directory).
    pub owned: Vec<PathBuf>,
    pub home: PathBuf,
    pub xdg_config: PathBuf,
    pub xdg_cache: PathBuf,
}

impl Classes {
    /// The class of `path` (already a realpath).
    pub fn of(&self, path: &Path) -> ExeClass {
        let under = |d: &Path| path.starts_with(d);
        if under(&self.snapshot) {
            return ExeClass::K1;
        }
        if self.owned.iter().any(|d| under(d)) {
            return ExeClass::K0;
        }
        let h = &self.home;
        let user_install = [
            h.join(".local/share/claude"),
            h.join(".nvm"),
            h.join(".local/share/pi-node"),
            h.join(".pi/agent/install"),
            h.join(".pi/agent/bin"),
            h.join(".local/bin"),
        ];
        if user_install.iter().any(|d| under(d)) {
            return ExeClass::K3;
        }
        let config = [
            h.join(".pi/agent"),
            h.join(".claude"),
            h.join(".codex"),
            self.xdg_config.clone(),
            self.xdg_cache.clone(),
        ];
        if config.iter().any(|d| under(d)) {
            return ExeClass::K4a;
        }
        let system = [
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib32",
            "/lib64",
            "/libx32",
            "/etc/alternatives",
        ];
        if system.iter().any(|d| under(Path::new(d))) {
            return ExeClass::K2;
        }
        ExeClass::K4b
    }
}

/// The executable, path-named mappings of a `/proc/<pid>/maps` text (permissions with `x`).
pub fn executable_maps(maps: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = maps
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let perms = fields.nth(1)?;
            let path = fields.nth(3)?;
            (perms.contains('x') && path.starts_with('/')).then(|| PathBuf::from(path))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Decision 5: a session's `cli_version` is the snapshot's `version_line` or its `semver`, byte for byte.
pub fn cli_version_holds(text: &str, version_line: &str, semver: &str) -> Result<(), String> {
    if text == version_line || text == semver {
        Ok(())
    } else {
        Err(format!(
            "cli_version_mismatch: {text:?} is neither {version_line:?} nor {semver:?}"
        ))
    }
}

/// Before/after reads: every event read before the end is in the after read with the same seq and the same payload,
/// byte for byte (the before read is a prefix of the after read).
pub fn before_is_prefix(before: &[(u64, Value)], after: &[(u64, Value)]) -> Result<(), String> {
    for (seq, payload) in before {
        match after.iter().find(|(s, _)| s == seq) {
            Some((_, p)) if p == payload => {}
            Some(_) => return Err(format!("prefix: event {seq} changed after the end")),
            None => return Err(format!("prefix: event {seq} is gone after the end")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn part(seq: u64, kind: &str, item: &str, offset: u64, text: &str) -> Part {
        Part {
            seq,
            kind: kind.to_owned(),
            block_id: format!("B-{item}"),
            native_stream: "stdout".to_owned(),
            native_item_id: item.to_owned(),
            part: 0,
            received_offset: Some(offset),
            speaker: (kind == "public.message").then(|| "assistant".to_owned()),
            activity: None,
            usage: None,
            complete: true,
            current: true,
            text: text.to_owned(),
        }
    }

    /// A raw log of three frames, each naming its item and carrying its text.
    fn raw(frames: &[(&str, &str)]) -> (Vec<u8>, Vec<u64>) {
        let mut out = Vec::new();
        let mut offsets = Vec::new();
        for (item, text) in frames {
            offsets.push(out.len() as u64);
            out.extend(json!({"id": item, "text": text}).to_string().as_bytes());
            out.push(b'\n');
        }
        (out, offsets)
    }

    #[test]
    fn judge_every_public_part_follows_its_raw_frames_order() {
        let ok = [
            part(10, "public.tool_started", "t1", 0, "read a"),
            part(11, "public.tool_completed", "t1", 50, "A"),
            part(12, "public.activity", "u", 50, ""),
            part(13, "public.message", "m1", 90, "reply"),
        ];
        assert_eq!(seq_follows_raw_order(&ok), Ok(()));
        // A usage part committed after a message whose frame came later: red (S2D-F-203, not only reply blocks).
        let mut swapped = ok.clone();
        swapped[2].received_offset = Some(120);
        let err = seq_follows_raw_order(&swapped);
        assert!(
            err.is_err_and(|e| e.contains("public.message 13")),
            "any part out of order is red"
        );
    }

    #[test]
    fn judge_a_part_locates_exactly_its_frame() {
        let (log, at) = raw(&[("t1", "read a"), ("t1", "MARK-A")]);
        assert_eq!(
            frame_at(&log, at[1]).map(<[u8]>::len),
            Some(log.len() - at[1] as usize - 1)
        );
        assert_eq!(
            frame_at(&log, at[1] + 1),
            None,
            "an offset inside a frame starts none"
        );
        let parts = [part(1, "public.tool_completed", "t1", at[1], "MARK-A")];
        assert_eq!(parts_locate_frames(&parts, &log), Ok(()));
        let wrong = [part(1, "public.tool_completed", "t9", at[1], "MARK-A")];
        assert!(parts_locate_frames(&wrong, &log).is_err());
    }

    #[test]
    fn judge_markers_rev2_at_least_one_reply_block_and_the_last_one_carries_it() {
        let (log, at) = raw(&[
            ("s1", "read t014-05-developer-a.txt"),
            ("s1", "HOH-A"),
            ("s2", "read t014-05-developer-b.txt"),
            ("s2", "HOH-B"),
            ("m1", "first HOH-R"),
            ("m2", "done HOH-R"),
        ]);
        let mut parts = vec![
            part(
                1,
                "public.tool_started",
                "s1",
                at[0],
                "read t014-05-developer-a.txt",
            ),
            part(2, "public.tool_completed", "s1", at[1], "HOH-A"),
            part(
                3,
                "public.tool_started",
                "s2",
                at[2],
                "read t014-05-developer-b.txt",
            ),
            part(4, "public.tool_completed", "s2", at[3], "HOH-B"),
            part(5, "public.message", "m1", at[4], "first HOH-R"),
            part(6, "public.message", "m2", at[5], "done HOH-R"),
        ];
        let files = [
            ("t014-05-developer-a.txt", "HOH-A"),
            ("t014-05-developer-b.txt", "HOH-B"),
        ];
        // Two assistant blocks carry the reply marker: green (rev 2, S2D-F-204).
        assert_eq!(markers_hold(&parts, &log, "HOH-R", &files), Ok(()));
        // The last assistant block without it: red.
        parts[5].text = "done".to_owned();
        let e = markers_hold(&parts, &log, "HOH-R", &files);
        assert!(
            e.is_err_and(|e| e.contains("last assistant")),
            "the last block must carry it"
        );
        parts[5].text = "done HOH-R".to_owned();
        // A file no tool_completed reads with its marker: red.
        parts[3].text = "something else".to_owned();
        assert!(
            markers_hold(&parts, &log, "HOH-R", &files).is_err_and(|e| e.contains("tool_read"))
        );
        parts[3].text = "HOH-B".to_owned();
        // A marker on the persisted side that its raw frame does not carry: invented, red.
        parts[4].text = "first HOH-R HOH-B".to_owned();
        assert!(
            markers_hold(&parts, &log, "HOH-R", &files)
                .is_err_and(|e| e.contains("marker_invented"))
        );
    }

    #[test]
    fn judge_markers_ignore_the_raw_sides_prompt_echo() {
        // Pi and Codex echo the prompt (with every marker) on the raw side; only the persisted side is judged.
        let (log, at) = raw(&[
            ("u", "please read t014-05-qa-a.txt HOH-A HOH-R"),
            ("s1", "read t014-05-qa-a.txt"),
            ("s1", "HOH-A"),
            ("m1", "HOH-R"),
        ]);
        let parts = [
            part(
                1,
                "public.tool_started",
                "s1",
                at[1],
                "read t014-05-qa-a.txt",
            ),
            part(2, "public.tool_completed", "s1", at[2], "HOH-A"),
            part(3, "public.message", "m1", at[3], "HOH-R"),
        ];
        assert_eq!(
            markers_hold(&parts, &log, "HOH-R", &[("t014-05-qa-a.txt", "HOH-A")]),
            Ok(())
        );
    }

    #[test]
    fn judge_usage_follows_the_family_mapping() {
        let usage = |seq, v: u64| {
            let mut p = part(seq, "public.activity", "u", seq * 10, "");
            p.activity = Some("usage".to_owned());
            p.usage = Some(json!({"total_tokens": v}));
            p
        };
        // Codex's cumulative value: the oracle at h is the latest committed one.
        let parts = [usage(3, 10), usage(7, 25)];
        assert_eq!(usage_oracle(&parts, 5), Some(json!({"total_tokens": 10})));
        assert_eq!(usage_oracle(&parts, 9), Some(json!({"total_tokens": 25})));
        assert_eq!(
            usage_oracle(&parts, 2),
            None,
            "no usage part yet is null, not 0"
        );
        // Claude: a usage part before its result is red; after it, green.
        assert!(claude_usage_only_after_result(&parts, Some(5)).is_err());
        assert!(claude_usage_only_after_result(&parts, None).is_err());
        assert_eq!(claude_usage_only_after_result(&parts, Some(3)), Ok(()));
        // The wire name `public.usage` is a usage part too.
        let mut named = part(9, "public.usage", "u", 90, "");
        named.usage = Some(json!({"total_tokens": 30}));
        assert_eq!(
            usage_oracle(&[usage(3, 10), named], 9),
            Some(json!({"total_tokens": 30}))
        );
    }

    #[test]
    fn judge_455_last_activity_is_the_runs_latest_activity_not_the_fold() {
        let a = |seq, attempt: &str, activity: &str, usage: Option<Value>| Activity {
            seq,
            attempt: attempt.to_owned(),
            activity: Some(activity.to_owned()),
            usage,
            current: true,
        };
        // Another role's compaction after this attempt's usage: the expectation is that compaction.
        let run = [
            a(4, "A-dev", "usage", Some(json!({"total_tokens": 9}))),
            a(6, "A-qa", "compaction_completed", None),
        ];
        assert_eq!(expected_last_activity(&run, 7).map(|x| x.seq), Some(6));
        assert_eq!(
            last_activity_holds(&run, 7, &json!({"seq": 6, "usage": null})),
            Ok(())
        );
        // Comparing the fold directly with last_activity.usage is red.
        assert!(
            last_activity_holds(&run, 7, &json!({"seq": 4, "usage": {"total_tokens": 9}})).is_err()
        );
        assert_eq!(last_activity_holds(&run, 3, &Value::Null), Ok(()));
    }

    #[test]
    fn judge_exe_classes_by_first_match() {
        let c = Classes {
            snapshot: PathBuf::from("/s/snap-1"),
            owned: vec![
                PathBuf::from("/h/.cache/hoh-live/t014-05-x"),
                PathBuf::from("/ev"),
            ],
            home: PathBuf::from("/h"),
            xdg_config: PathBuf::from("/h/.config"),
            xdg_cache: PathBuf::from("/h/.cache"),
        };
        for (path, class) in [
            ("/s/snap-1/node/bin/node", ExeClass::K1),
            ("/h/.cache/hoh-live/t014-05-x/candidate/a.out", ExeClass::K0),
            ("/h/.pi/agent/bin/pi", ExeClass::K3),
            ("/h/.nvm/versions/node/v26/bin/node", ExeClass::K3),
            ("/h/.pi/agent/extensions/x.node", ExeClass::K4a),
            ("/h/.cache/other/lib.so", ExeClass::K4a),
            ("/usr/lib/x86_64-linux-gnu/libc.so.6", ExeClass::K2),
            ("/opt/thing/bin/x", ExeClass::K4b),
        ] {
            assert_eq!(c.of(Path::new(path)), class, "{path}");
        }
        let maps = "7f00-7f01 r-xp 00000000 08:01 12 /usr/lib/libc.so.6\n\
                    7f01-7f02 r--p 00000000 08:01 13 /h/.cache/hoh-live/t014-05-x/candidate/.git/objects/pack/p.pack\n\
                    7f02-7f03 r-xp 00000000 00:00 0 [vdso]\n";
        // Only executable path mappings are classified; git's read-only pack is data (S2D-R-557).
        assert_eq!(
            executable_maps(maps),
            vec![PathBuf::from("/usr/lib/libc.so.6")]
        );
    }

    #[test]
    fn judge_cli_version_is_the_version_line_or_the_semver() {
        assert_eq!(
            cli_version_holds("codex-cli 0.174.0", "codex-cli 0.174.0", "0.174.0"),
            Ok(())
        );
        assert_eq!(
            cli_version_holds("0.174.0", "codex-cli 0.174.0", "0.174.0"),
            Ok(())
        );
        assert!(cli_version_holds("0.174", "codex-cli 0.174.0", "0.174.0").is_err());
        assert!(cli_version_holds("codex-cli 0.174.0\n", "codex-cli 0.174.0", "0.174.0").is_err());
    }

    #[test]
    fn judge_the_before_read_is_a_byte_prefix_of_the_after_read() {
        let before = [(1, json!({"a": 1}))];
        assert_eq!(
            before_is_prefix(&before, &[(1, json!({"a": 1})), (2, json!({}))]),
            Ok(())
        );
        assert!(before_is_prefix(&before, &[(1, json!({"a": 2}))]).is_err());
        assert!(before_is_prefix(&before, &[]).is_err());
    }

    #[test]
    fn judge_an_open_part_is_never_complete_without_its_native_end() {
        let mut p = part(1, "public.tool_started", "t1", 0, "x");
        assert!(no_invented_complete(std::slice::from_ref(&p), |_| false).is_err());
        assert_eq!(
            no_invented_complete(std::slice::from_ref(&p), |_| true),
            Ok(())
        );
        p.complete = false;
        assert_eq!(no_invented_complete(&[p], |_| false), Ok(()));
        assert_eq!(
            tool_pairs(&[
                part(1, "public.tool_started", "a", 0, ""),
                part(2, "public.tool_completed", "a", 1, "")
            ]),
            1
        );
    }

    fn line(bytes: &mut Vec<u8>, text: &str) -> u64 {
        let at = bytes.len() as u64;
        bytes.extend(text.as_bytes());
        bytes.push(b'\n');
        at
    }

    /// S2C-R-204: a terminal gap whose payload has no received_offset is not offset 0.
    #[test]
    fn judge_a_terminal_gap_without_a_native_offset_does_not_break_seq_order() {
        let message = Part::of(
            10,
            "public.message",
            &json!({"native_item_id": "m", "received_offset": 40, "speaker": "assistant"}),
            "hi".to_owned(),
        );
        let gap = Part::of(
            11,
            "public.gap",
            &json!({"native_item_id": "gap/end", "block_id": "B"}),
            String::new(),
        );
        assert_eq!(seq_follows_raw_order(&[message, gap]), Ok(()));
    }

    /// S2C-R-204: synthetic native_item_ids are mapped by family, not as a literal substring.
    #[test]
    fn judge_synthetic_native_item_ids_locate_their_raw_frame_by_family() {
        let mut raw_bytes = Vec::new();
        let usage_at = line(
            &mut raw_bytes,
            r#"{"type":"message_end","message":{"role":"assistant","usage":{"input":3,"output":1}}}"#,
        );
        let receive_at = line(
            &mut raw_bytes,
            r#"{"type":"turn_end","message":{"role":"assistant"}}"#,
        );
        let end_at = line(
            &mut raw_bytes,
            r#"{"type":"message_end","message":{"role":"assistant","responseId":"resp-9"}}"#,
        );
        let cases = [
            (format!("usage/{usage_at}"), usage_at),
            (format!("receive/{receive_at}"), receive_at),
            ("message_end/resp-9".to_owned(), end_at),
            ("usage/message_end/resp-9".to_owned(), end_at),
        ];
        for (id, offset) in cases {
            let p = part(1, "public.usage", &id, offset, "");
            assert_eq!(
                parts_locate_frames(std::slice::from_ref(&p), &raw_bytes),
                Ok(()),
                "{id}"
            );
        }
    }

    /// S2C-R-204: a reply marker split across coalesced deltas is still in the raw span.
    #[test]
    fn judge_a_marker_split_across_merged_deltas_is_in_the_raw_span() {
        let mut raw_bytes = Vec::new();
        let first = line(
            &mut raw_bytes,
            r#"{"type":"content_block_delta","delta":{"text":"HOH-MARK-"}}"#,
        );
        let _second = line(
            &mut raw_bytes,
            r#"{"type":"content_block_delta","delta":{"text":"SPLIT-9"}}"#,
        );
        let p = part(1, "public.message", "m1", first, "HOH-MARK-SPLIT-9");
        assert_eq!(
            markers_hold(
                std::slice::from_ref(&p),
                &raw_bytes,
                "HOH-MARK-SPLIT-9",
                &[]
            ),
            Ok(())
        );
    }

    /// S2C-R-204: complete_with_native_end looks for a native end frame after the part, not `q.seq >= p.seq`.
    #[test]
    fn judge_complete_requires_a_native_end_frame_after_the_part() {
        let mut raw_bytes = Vec::new();
        let at = line(
            &mut raw_bytes,
            r#"{"type":"content_block_start","id":"m1"}"#,
        );
        let p = part(1, "public.message", "message/m1", at, "open");
        assert!(
            !native_end_after(std::slice::from_ref(&p), &p, &raw_bytes),
            "the part is not its own native end"
        );
        line(&mut raw_bytes, r#"{"type":"message_stop","id":"m1"}"#);
        assert!(
            native_end_after(std::slice::from_ref(&p), &p, &raw_bytes),
            "a later message_stop of m1 is the native end"
        );
    }

    /// S2C-R-204: Pi `message_update` top-level usage yielding a part is `unmapped_frame_yielded_part`.
    #[test]
    fn judge_an_unmapped_pi_message_update_usage_that_yielded_a_part_fails() {
        let raw = b"{\"type\":\"message_update\",\"usage\":{\"input\":9,\"output\":1}}\n";
        let mut p = part(1, "public.activity", "usage/0", 0, "");
        p.activity = Some("usage".to_owned());
        p.usage = Some(json!({"input": 9, "output": 1}));
        let err = raw_usage_holds("pi-rpc-v1", raw, std::slice::from_ref(&p));
        assert!(
            err.as_ref()
                .is_err_and(|e| e.contains("unmapped_frame_yielded_part")),
            "{err:?}"
        );
        // The same frame yielded no part: not a failure.
        assert_eq!(raw_usage_holds("pi-rpc-v1", raw, &[]), Ok(()));
        // A mapped frame with no persisted part fails, and the reason is not NOT_PROVIDED.
        let mapped = br#"{"type":"message_end","message":{"role":"assistant","usage":{"input":2,"output":3}}}"#;
        let mut mapped_raw = mapped.to_vec();
        mapped_raw.push(b'\n');
        let missing = raw_usage_holds("pi-rpc-v1", &mapped_raw, &[]);
        assert!(
            missing
                .as_ref()
                .is_err_and(|e| e.contains("mapped") && !e.contains("NOT_PROVIDED")),
            "{missing:?}"
        );
        let mut held = part(1, "public.activity", "usage/message_end/resp-9", 0, "");
        held.activity = Some("usage".to_owned());
        held.usage = Some(json!({"input": 2, "output": 3}));
        assert_eq!(
            raw_usage_holds("pi-rpc-v1", &mapped_raw, std::slice::from_ref(&held)),
            Ok(())
        );
        let claude = b"{\"type\":\"result\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\n";
        assert!(raw_usage_holds("claude-stream-json-v1", claude, &[]).is_err());
        let assistant = b"{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":4}}}\n";
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", assistant, &[]),
            Ok(())
        );
        let mut yielded = part(1, "public.activity", "usage/0", 0, "");
        yielded.activity = Some("usage".to_owned());
        yielded.usage = Some(json!({"input_tokens": 4}));
        assert!(
            raw_usage_holds(
                "claude-stream-json-v1",
                assistant,
                std::slice::from_ref(&yielded)
            )
            .is_err_and(|e| e.contains("unmapped_frame_yielded_part"))
        );
        let codex = b"{\"method\":\"thread/tokenUsage/updated\",\"params\":{\"tokenUsage\":{\"total\":{\"totalTokens\":1}}}}\n";
        assert!(raw_usage_holds("codex-app-server-v1", codex, &[]).is_err());
        let compact = b"{\"method\":\"item/completed\",\"params\":{\"item\":{\"type\":\"contextCompaction\"}}}\n";
        assert!(raw_usage_holds("codex-app-server-v1", compact, &[]).is_err());
        let exec =
            b"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\n";
        assert!(raw_usage_holds("codex-exec-v1", exec, &[]).is_err());
    }
}

#[cfg(test)]
mod replays;
