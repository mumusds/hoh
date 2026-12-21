//! The driver's pure judgements over what it read (ADR-045 decision 6 items 2-4 and 7, decision 1's class table,
//! decision 5's cli_version rule). Each returns whether its assertion holds and, if not, why: an input to
//! DC-S2-VERDICT's row (a) or (e), never a verdict.

#![allow(dead_code)]

use serde_json::Value;
mod claude_context;
mod gate;
mod native;
mod reread;
mod reuse;
use std::path::{Path, PathBuf};

/// A committed public part of one attempt as the driver read it (timeline or the host's export of `public.%`).
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub seq: u64,
    /// `public.message`, `public.tool_started`, `public.tool_completed`, `public.activity`, `public.gap`, ...
    pub kind: String,
    /// The block id the product persists ([`persisted_block`]), never the normaliser's block key.
    pub block_id: String,
    /// The payload's `attempt_id` (persistence/public.rs), the parent of the part's block id.
    pub attempt_id: String,
    pub native_stream: String,
    pub native_item_id: String,
    pub part: u64,
    /// The received offset of the frame the part came from (`received_offset`, CR-028:166, "一次已持久的接收 offset"):
    /// the frame's ordinal from 0 in its native stream's raw log, as the product's stdout reader counts the frames it
    /// reads (process.rs `read_stdout`; [`native::frames`]), never a byte position (S2C2-FIX1-H-OFFSET).
    /// `None` is a terminal gap with no native frame (S2C-R-204): it is not offset 0.
    pub received_offset: Option<u64>,
    pub first_offset: u64,
    pub speaker: Option<String>,
    pub activity: Option<String>,
    /// The payload's `name` (persistence/public.rs): a notice's category (DC-S2C-HELD (4)); `None` when uncategorised.
    pub name: Option<String>,
    pub usage: Option<Value>,
    pub complete: bool,
    pub current: bool,
    pub text: String,
    /// The payload's `stream` (persistence/public.rs): the part's stream in its block (`input`, `output`, `text`, ...),
    /// not its native stream; empty when the payload has none.
    pub stream: String,
    /// The payload's `withheld_bytes` (DC-T05-TOOLSTREAM BR-10): the decoded member bytes a tool output gap names.
    pub withheld_bytes: Option<u64>,
}

impl Part {
    /// A part from a committed event's payload (`crates/hoh-core/src/persistence/public.rs`) and its body text.
    pub fn of(seq: u64, kind: &str, payload: &Value, text: String) -> Part {
        let s = |k: &str| payload[k].as_str().unwrap_or_default().to_owned();
        Part {
            seq,
            kind: kind.to_owned(),
            block_id: s("block_id"),
            attempt_id: s("attempt_id"),
            native_stream: s("native_stream"),
            native_item_id: s("native_item_id"),
            part: payload["part"].as_u64().unwrap_or_default(),
            received_offset: payload.get("received_offset").and_then(|v| v.as_u64()),
            first_offset: payload["first_offset"].as_u64().unwrap_or_default(),
            speaker: payload["speaker"].as_str().map(str::to_owned),
            activity: payload["activity"].as_str().map(str::to_owned),
            name: payload["name"].as_str().map(str::to_owned),
            usage: payload.get("usage").filter(|u| !u.is_null()).cloned(),
            complete: payload["complete"] == Value::Bool(true),
            current: payload["current"] != Value::Bool(false),
            text,
            stream: s("stream"),
            withheld_bytes: payload["withheld_bytes"].as_u64(),
        }
    }
}

/// S2D-F-203 on parts that carry no raw frames (no end-time part among them): [`seq_follows_raw_order_by`].
pub fn seq_follows_raw_order(parts: &[Part]) -> Result<(), String> {
    seq_follows_raw_order_by(parts, &[], |_| &[][..])
}

/// The block id the product persists for a part of `attempt` on `native_stream` whose normaliser block key is `key`
/// (crates/hoh-core/src/persistence/public.rs l.294-297, and l.490-493 for a dropped part's gap: `child_id(attempt,
/// &format!("public/{}/{}", part.native_stream, part.block_key))`), through the product's own `child_id`
/// (hoh_core::ids, which shortens an id past its bound): a reader comparing a part's `block_id` with a block key
/// compares it with this (DC-S2C-E2E; S2C2-FIX2-BLOCK-ID).
pub fn persisted_block(attempt: &str, native_stream: &str, key: &str) -> String {
    hoh_core::ids::child_id(attempt, &format!("public/{native_stream}/{key}"))
}

/// DC-S2C-SEQ: an aggregated diagnostic's summary `diagnostic/<activity>/<kind>/summary/<count>` (written at the
/// stream's end, docs/m4-native-public-streams.md, "流结束时的汇总条") as (activity, kind, count); `None` for every
/// other part.
fn summary_of(p: &Part) -> Option<(&str, &str, u64)> {
    if p.kind != "public.diagnostic" {
        return None;
    }
    let (activity, rest) = p
        .native_item_id
        .strip_prefix("diagnostic/")?
        .split_once('/')?;
    let (kind, count) = rest.rsplit_once("/summary/")?;
    Some((activity, kind, native::decimal(count)?))
}

/// DC-S2C-SEQ: a held answer's end gap (written at the attempt's end with its registration's identity and offset,
/// docs/m4-native-public-streams.md "扣留的实现（CR-054 第 3 节）" / "完成永不到来（3.6）", "attempt 结束时" to
/// "恰有一个缺口、永不完整"; S2C2-R-105).
fn withheld_gap(p: &Part) -> bool {
    p.kind == "public.gap" && p.native_item_id.starts_with("withheld/")
}

/// S2D-F-203 as DC-S2C-SEQ (ADR-045) refines it. Every FRAME-TIME part of the attempt (written when its frame is
/// read), in persisted `seq` order, has a raw offset no smaller than the one before it on its native stream (one frame
/// may give several parts; a gap with no native offset is no frame, S2C-R-204). The END-TIME facts the stream doc
/// defines are checked by their own exact rules instead: an aggregated diagnostic's summary ([`summaries_hold`]) and a
/// held answer's end gap ([`held_answers_end`]: exactly one per uncompleted registration, after it). Nothing else is
/// exempt from the order.
pub fn seq_follows_raw_order_by<'a>(
    parts: &[Part],
    granted: &[&str],
    raw: impl Fn(&Part) -> &'a [u8],
) -> Result<(), String> {
    // M2 and N1 compare whole streams, even if every part of one
    // granted stream is missing. The driver resolves raw by native_stream.
    let mut seen = std::collections::BTreeSet::new();
    for name in granted
        .iter()
        .copied()
        .chain(parts.iter().map(|p| p.native_stream.as_str()))
    {
        let Some(family) = native::Family::of(judged_family(name, granted)) else {
            continue;
        };
        let stream = family.stream();
        if !seen.insert(stream) {
            continue;
        }
        let own: Vec<_> = parts.iter().filter(|p| p.native_stream == stream).collect();
        let selector = Part::of(
            0,
            "",
            &serde_json::json!({"native_stream":stream}),
            String::new(),
        );
        let log =
            native::Log::with_parts(family, raw(own.first().copied().unwrap_or(&selector)), &own);
        log.transport_gaps(&own, u64::MAX)?;
        if family == native::Family::CodexHeld {
            reuse::check(&own, &log.reuse)?;
        }
    }
    let mut sorted: Vec<&Part> = parts
        .iter()
        .filter(|p| p.received_offset.is_some())
        .filter(|p| summary_of(p).is_none() && !withheld_gap(p))
        .collect();
    sorted.sort_by_key(|p| p.seq);
    let mut previous = std::collections::BTreeMap::new();
    for p in sorted {
        let Some(offset) = p.received_offset else {
            continue;
        };
        if let Some((seq, earlier)) = previous.insert(p.native_stream.as_str(), (p.seq, offset))
            && offset < earlier
        {
            return Err(format!(
                "seq_order: {} {} (offset {offset}) after seq {seq} (offset {earlier}) in {}",
                p.kind, p.seq, p.native_stream
            ));
        }
    }
    summaries_hold(parts, granted, &raw)?;
    held_answers_end(parts)
}

/// DC-S2C-SEQ: each summary of an aggregated diagnostic (activity A, frame kind K, count N) is on its block
/// `diagnostic/A/K` (the block id the product persists for that key, [`persisted_block`]), at most one per (native
/// stream, A, K); its seq follows its first-occurrence entry's
/// (`diagnostic/A/K/first` on the same stream); its offset is the LAST frame of kind K the product counts under A in the
/// raw stream and N is the number of those frames (`native::Log::counted`, under the family `granted` names).
fn summaries_hold<'a>(
    parts: &[Part],
    granted: &[&str],
    raw: &impl Fn(&Part) -> &'a [u8],
) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for s in parts {
        let Some((activity, kind, count)) = summary_of(s) else {
            continue;
        };
        let block = persisted_block(
            &s.attempt_id,
            &s.native_stream,
            &format!("diagnostic/{activity}/{kind}"),
        );
        let why = |rule: String| {
            Err(format!(
                "summary: {} (seq {}, offset {:?}) {rule}",
                s.native_item_id, s.seq, s.received_offset
            ))
        };
        if s.block_id != block {
            return why(format!("is not on its block {block}"));
        }
        if !seen.insert((s.native_stream.as_str(), block.clone())) {
            return why("is a second summary of its frame kind".into());
        }
        let first = format!("diagnostic/{activity}/{kind}/first");
        if !parts.iter().any(|f| {
            f.kind == "public.diagnostic"
                && f.native_stream == s.native_stream
                && f.native_item_id == first
                && f.seq < s.seq
        }) {
            return why(format!("has no first-occurrence entry {first} before it"));
        }
        // M2 checked the entire multiset from raw, including first, last
        // and count even when no summary survived. Keep the seq rule above.
        if activity == reuse::REASON && judged_family(&s.native_stream, granted) == REREAD_FAMILY {
            continue;
        }
        let family_id = judged_family(&s.native_stream, granted);
        let Some(family) = native::Family::of(family_id) else {
            return why("is on an unknown native family".into());
        };
        let stream: Vec<&Part> = parts
            .iter()
            .filter(|p| p.native_stream == s.native_stream)
            .collect();
        // DC-T05-TOOLSTREAM BR-12.5: the table and the guard judge a B' block's frame by its verdict.
        let log = native::Log::with_parts(family, raw(s), &stream);
        // Every frame is unsupported without a grant: no guard ran.
        let guard = if activity == "public_stream_unsupported" {
            Default::default()
        } else {
            match log.guard_of(family_id, raw(s)) {
                Ok(guard) => guard,
                Err(e) => return why(e),
            }
        };
        let counted = log.counted(activity, kind, &stream, &guard);
        if counted.last().copied() != s.received_offset {
            return why(format!(
                "is not at the last counted frame of its kind ({:?})",
                counted.last()
            ));
        }
        if counted.len() as u64 != count {
            return why(format!("counts {count}, the raw stream {}", counted.len()));
        }
    }
    Ok(())
}

/// The raw frame a part names: the frame the product's reader gives of `raw` (a native log of the family `family_id`)
/// at the received offset `offset`, its ordinal ([`native::frames`]; item 2: one frame per identity; DC-S2C-FRAMES),
/// as the normaliser is fed it: a line without its CR, or a reduced line; none for a frame the reader did not give whole.
pub fn frame_at(family_id: &str, raw: &[u8], offset: u64) -> Option<Vec<u8>> {
    use hoh_agents::frame::Frame;
    native::frames(native::Family::of(family_id)?, raw)
        .into_iter()
        .find(|(at, _)| *at == offset)
        .and_then(|(_, read)| match read {
            Frame::Line(line) | Frame::Reduced { line, .. } => Some(line),
            Frame::Partial(_) | Frame::Skipped(_) | Frame::TooLarge(_) => None,
        })
}
/// DC-S2C-FRAMES: the number of frames the product's reader gives of `raw`, a native log of the family `family_id`.
pub fn frame_count(family_id: &str, raw: &[u8]) -> u64 {
    native::Family::of(family_id).map_or(0, |family| native::frames(family, raw).len() as u64)
}

/// Every part locates exactly a parsed native item or one of the product's generated identities.
pub fn parts_locate_frames(parts: &[Part], raw: &[u8]) -> Result<(), String> {
    parts_locate_frames_by(parts, &[], |_| raw)
}
/// DC-S2C-HELD: the family id a native stream (or a family id) is judged under: the family `granted` names for that
/// stream (the product's manifest selection, `codex-app-server-v2` for a held-answer App Server), else its own.
pub fn judged_family<'a>(stream: &'a str, granted: &'a [&'a str]) -> &'a str {
    let own = native::Family::of(stream).map(native::Family::stream);
    granted
        .iter()
        .copied()
        .find(|g| own.is_some() && native::Family::of(g).map(native::Family::stream) == own)
        .unwrap_or(stream)
}

/// The family id of the App Server family whose reduced command output the product re-reads (DC-T05-TOOLSTREAM).
const REREAD_FAMILY: &str = "codex-app-server-v2";

/// DC-T05-TOOLSTREAM BR-12.3, BR-12.5: the B' parts of an attempt's parts and their blocks' verdicts. A part is judged
/// here only when its native stream's family under the grant is [`REREAD_FAMILY`] and its own fields may make it a B'
/// part ([`reread::candidate`]); each raw log is read once, its table built with the parts of its native stream
/// ([`native::Log::with_parts`]).
struct Rereads<'p, 'a> {
    parts: &'p [Part],
    granted: &'p [&'p str],
    logs: Vec<(&'p str, &'a [u8], native::Log)>,
}

impl<'p, 'a> Rereads<'p, 'a> {
    fn new(parts: &'p [Part], granted: &'p [&'p str]) -> Self {
        Rereads {
            parts,
            granted,
            logs: Vec::new(),
        }
    }
    /// The verdict of `p`'s block when `p` is a B' part of the raw log `raw`; `None` for every other part, which the
    /// existing rules judge as before (BR-12.2: never a fallback).
    fn verdict(&mut self, p: &'p Part, raw: &'a [u8]) -> Option<Result<&reread::Verified, &str>> {
        if judged_family(&p.native_stream, self.granted) != REREAD_FAMILY {
            return None;
        }
        reread::candidate(p)?;
        let stream = p.native_stream.as_str();
        let at = match self
            .logs
            .iter()
            .position(|(s, r, _)| *s == stream && std::ptr::eq(*r, raw))
        {
            Some(at) => at,
            None => {
                let parts: Vec<&Part> = self
                    .parts
                    .iter()
                    .filter(|q| q.native_stream == stream)
                    .collect();
                let log = native::Log::with_parts(native::Family::CodexHeld, raw, &parts);
                self.logs.push((stream, raw, log));
                self.logs.len() - 1
            }
        };
        self.logs[at].2.reread.verdict(p)
    }
}

/// As [`parts_locate_frames`], each part judged under the family `granted` names for its native stream (DC-S2C-HELD);
/// a B' part only by its block's verdict (DC-T05-TOOLSTREAM BR-12.5).
pub fn parts_locate_frames_by<'a>(
    parts: &[Part],
    granted: &[&str],
    raw: impl Fn(&Part) -> &'a [u8],
) -> Result<(), String> {
    let mut rereads = Rereads::new(parts, granted);
    for p in parts {
        // Terminal gaps are created by persistence, with no received native frame.
        if p.received_offset.is_none() && p.kind == "public.gap" {
            continue;
        }
        let located = match rereads.verdict(p, raw(p)) {
            Some(Ok(_)) => true,
            Some(Err(why)) => {
                return Err(format!(
                    "frame_identity: {} {} item {} at {:?} is a B' part whose block fails BR-12.4: {why}",
                    p.kind, p.seq, p.native_item_id, p.received_offset
                ));
            }
            None => native::Family::of(judged_family(&p.native_stream, granted))
                .is_some_and(|family| native::Log::new(family, raw(p)).identity_holds(p)),
        };
        if !located {
            return Err(format!(
                "frame_identity: {} {} item {} at {:?} has no matching parsed native identity",
                p.kind, p.seq, p.native_item_id, p.received_offset
            ));
        }
    }
    held_answers_end(parts)?;
    unrecognised_pairs(parts)
}

/// DC-S2C-HELD's extension (S2C2-F-UNRECOGNISED): an unrecognised decision's diagnostic (its identity located by
/// `native::Log`) comes only together with the same message's uncategorised `final_answer_blocked` notice (the
/// complete message part at the same completion frame, no `name`), and at most once per message: one per completion
/// frame, and one per identity when the id is shown.
fn unrecognised_pairs(parts: &[Part]) -> Result<(), String> {
    let diagnostic = |p: &Part| {
        p.kind == "public.diagnostic" && p.activity.as_deref() == Some(native::UNRECOGNISED)
    };
    for d in parts.iter().filter(|p| diagnostic(p)) {
        let at = |p: &&Part| {
            p.native_stream == d.native_stream && p.received_offset == d.received_offset
        };
        let notices = parts
            .iter()
            .filter(at)
            .filter(|n| {
                n.kind == "public.message"
                    && n.activity.as_deref() == Some("final_answer_blocked")
                    && n.name.is_none()
                    && n.complete
            })
            .count();
        let here = parts.iter().filter(at).filter(|p| diagnostic(p)).count();
        let same = parts
            .iter()
            .filter(|p| diagnostic(p) && p.native_stream == d.native_stream)
            .filter(|p| p.native_item_id == d.native_item_id)
            .count();
        let shown = !d.native_item_id.ends_with("/(id not shown)");
        if notices != 1 || here != 1 || (shown && same != 1) {
            return Err(format!(
                "unrecognised: {} (seq {}) has {notices} uncategorised block notice(s) at its frame and {here} \
                 diagnostic(s) there, {same} with its identity",
                d.native_item_id, d.seq
            ));
        }
    }
    Ok(())
}

/// DC-S2C-HELD (6): every held answer (its registration, already located) ends as the doc says: completed, its whole
/// message published once (one complete part on its block) and no withheld gap; never completed, exactly one gap on
/// its block and nothing complete. Each withheld gap repeats an earlier registration's identity on its block.
fn held_answers_end(parts: &[Part]) -> Result<(), String> {
    let withheld = |p: &&Part| p.native_item_id.starts_with("withheld/");
    for r in parts
        .iter()
        .filter(|p| p.kind == "public.diagnostic")
        .filter(withheld)
    {
        let on_block = || parts.iter().filter(move |p| p.block_id == r.block_id);
        let complete = on_block().filter(|p| p.complete).count();
        let gaps: Vec<&Part> = on_block().filter(|p| p.kind == "public.gap").collect();
        let own = gaps
            .iter()
            .filter(|g| g.native_item_id == r.native_item_id)
            .count();
        let ends = match complete {
            0 => gaps.len() == 1,
            1 => own == 0,
            _ => false,
        };
        if !ends {
            return Err(format!(
                "held_answer: {} (seq {}) has {complete} complete part(s) and {} gap(s) on its block, {own} its \
                 withheld gap",
                r.native_item_id,
                r.seq,
                gaps.len()
            ));
        }
    }
    for g in parts
        .iter()
        .filter(|p| p.kind == "public.gap")
        .filter(withheld)
    {
        let registered = parts.iter().any(|r| {
            r.kind == "public.diagnostic"
                && r.native_item_id == g.native_item_id
                && r.block_id == g.block_id
                && r.seq < g.seq
        });
        if !registered {
            return Err(format!(
                "held_answer: the withheld gap {} (seq {}) has no registration before it",
                g.native_item_id, g.seq
            ));
        }
    }
    Ok(())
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
    markers_hold_by(parts, &[], |_| raw, reply, files)
}
pub fn markers_hold_by<'a>(
    parts: &[Part],
    granted: &[&str],
    raw: impl Fn(&Part) -> &'a [u8],
    reply: &str,
    files: &[(&str, &str)],
) -> Result<(), String> {
    marker_origins_hold_by(parts, granted, &raw, reply, files)?;
    let mut rereads = Rereads::new(parts, granted);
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
                        && start.block_id == done.block_id
                        && start.text.contains(*file)
                })
                // DC-T05-TOOLSTREAM BR-12.5 (AC-027-06): a B' part reads its file only when its block passed BR-12.4
                // as a success with no withheld entry.
                && rereads
                    .verdict(done, raw(done))
                    .is_none_or(|block| block.is_ok_and(reread::Verified::reads_file))
        });
        if !read {
            return Err(format!(
                "tool_read: no tool_completed reads {file} with its marker"
            ));
        }
    }
    Ok(())
}

/// A marker already committed is a pre-F fact even when later agent output is unavailable. A part is judged under its
/// own native stream's family (`Family::of`); a B' part only by its block's verdict under the grant
/// (DC-T05-TOOLSTREAM BR-12.5): its marker is carried iff its block passed BR-12.4 and the marker lies in its verified
/// text.
pub fn marker_origins_hold_by<'a>(
    parts: &[Part],
    granted: &[&str],
    raw: impl Fn(&Part) -> &'a [u8],
    reply: &str,
    files: &[(&str, &str)],
) -> Result<(), String> {
    let all: Vec<&str> = std::iter::once(reply)
        .chain(files.iter().map(|(_, m)| *m))
        .collect();
    let mut rereads = Rereads::new(parts, granted);
    for p in parts {
        for marker in all.iter().filter(|m| p.text.contains(**m)) {
            let carried = match rereads.verdict(p, raw(p)) {
                Some(block) => block.is_ok_and(|block| block.carries(p, marker)),
                None => native::Family::of(&p.native_stream)
                    .is_some_and(|family| native::Log::new(family, raw(p)).carries_text(p, marker)),
            };
            if !carried {
                return Err(format!(
                    "marker_invented: {marker} in {} {} is not in its raw frame",
                    p.kind, p.seq
                ));
            }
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
                .any(|s| s.kind == "public.tool_started" && s.block_id == done.block_id)
        })
        .map(|p| p.block_id.as_str())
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

/// The native end belongs to the located item and may be ON its own frame. A turn end never ends a tool.
pub fn native_end_after(_parts: &[Part], part: &Part, raw: &[u8]) -> bool {
    native_end_in(&[], part, raw)
}
/// As [`native_end_after`], the part judged under the family `granted` names for its native stream (DC-S2C-HELD).
pub fn native_end_in(granted: &[&str], part: &Part, raw: &[u8]) -> bool {
    native::Family::of(judged_family(&part.native_stream, granted))
        .is_some_and(|family| native::Log::new(family, raw).ended(part))
}
/// [`native_end_in`] judged together with the attempt's `parts` (DC-T05-TOOLSTREAM BR-12.5): a B' part ends iff its
/// block passed BR-12.4; every other part as [`native_end_in`] judges it.
pub fn native_end_by(parts: &[Part], granted: &[&str], part: &Part, raw: &[u8]) -> bool {
    match Rereads::new(parts, granted).verdict(part, raw) {
        Some(block) => block.is_ok(),
        None => native_end_in(granted, part, raw),
    }
}

/// Mapped usage is checked field for field against the parsed raw numbers. The same closed table supplies
/// identity, completion, text and mapped/unmapped status; unknown frames cannot supply activity or usage.
pub fn raw_usage_holds(family: &str, raw: &[u8], parts: &[Part]) -> Result<(), String> {
    // This predicate also accepts a projection of just the usage parts.
    // The whole attempt's gaps are checked in seq_follows_raw_order_by.
    usage_check(family, raw, parts, None)
}

/// [`raw_usage_holds`] with its two directions apart (S2C3-R-100): every activity or usage part of `judged` names a
/// frame of `raw` the normaliser was fed and carries that frame's parsed values (parts -> frames); each mapped activity
/// frame BEFORE the received offset `below` has its part among `required` (frames -> parts).
pub fn raw_usage_split(
    family: &str,
    raw: &[u8],
    judged: &[Part],
    required: &[Part],
    below: u64,
) -> Result<(), String> {
    usage_check(family, raw, judged, Some((required, below)))
}

fn usage_check(
    family: &str,
    raw: &[u8],
    judged: &[Part],
    cancel: Option<(&[Part], u64)>,
) -> Result<(), String> {
    let family = native::Family::of(family).ok_or_else(|| "unknown native family".to_owned())?;
    let frames = gate::attempt(family, raw)?;
    let claude_expected = if family == native::Family::Claude {
        Some(claude_context::derive_validated(&frames)?)
    } else {
        None
    };
    let (required, below) = cancel.unwrap_or((judged, u64::MAX));
    // The dedicated cancel turn has no seq_order check (driver::cancel_raw_usage).
    let log = if cancel.is_some() {
        let stream: Vec<_> = required.iter().collect();
        let log = native::Log::with_parts(family, raw, &stream);
        log.transport_gaps(&stream, below)?;
        log
    } else {
        native::Log::new(family, raw)
    };
    let parts = judged;
    for p in parts
        .iter()
        .filter(|p| p.kind == "public.activity" || is_usage(p) || p.usage.is_some())
    {
        if native::Family::of(&p.native_stream).map(native::Family::stream) != Some(family.stream())
            // DC-S2C-FRAMES: a frame the normaliser was not fed as JSON yields no activity or usage.
            || p
                .received_offset
                .and_then(|at| log.at(at))
                .is_none_or(|f| f.unread.is_some())
        {
            return Err(format!(
                "raw_usage_identity: part {} has no frame in this raw file",
                p.seq
            ));
        }
    }
    for f in &log.frames {
        let persisted: Vec<_> = parts
            .iter()
            .filter(|p| {
                p.received_offset == Some(f.offset)
                    && (p.kind == "public.activity" || is_usage(p) || p.usage.is_some())
            })
            .collect();
        if f.unmapped_activity && !persisted.is_empty() {
            return Err(format!(
                "unmapped_frame_yielded_part: frame at {} yielded activity/usage",
                f.offset
            ));
        }
        if let Some(activity) = &f.activity {
            if f.offset < below
                && !required.iter().any(|p| {
                    p.received_offset == Some(f.offset)
                        && (p.kind == "public.activity" || is_usage(p) || p.usage.is_some())
                        && p.activity.as_ref() == Some(activity)
                })
            {
                return Err(format!(
                    "mapped {activity} frame at {} has no persisted part",
                    f.offset
                ));
            }
            let expected_usage = if activity != "usage" {
                None
            } else if let Some(derived) = &claude_expected {
                Some(
                    claude_context::require_result_usage(derived, f.offset)?
                        .usage
                        .clone(),
                )
            } else {
                // N1: transport faults leave holes in the validated offsets.
                let index = frames
                    .binary_search_by_key(&f.offset, |(at, _)| *at)
                    .map_err(|_| format!("no validated usage frame at {}", f.offset))?;
                Some(native::usage(family, &frames[index].1)?)
            };
            for p in persisted {
                if p.activity.as_ref() != Some(activity) || p.usage != expected_usage {
                    return Err(format!(
                        "raw_usage_mismatch: part {} at {} differs from parsed native values",
                        p.seq, f.offset
                    ));
                }
                if !log.identity_holds(p) {
                    return Err(format!(
                        "raw_usage_identity: part {} at {}",
                        p.seq, f.offset
                    ));
                }
            }
        }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// Extension-owned roots declared for one agent family (`(agent, root)`), K4a for that family only.
    pub extensions: Vec<(String, PathBuf)>,
}

impl Classes {
    /// The class of `path` (already a realpath) in a turn of `agent`. A path that is not absolute, or that has a `.` or
    /// `..` component, is no realpath: the component prefixes below could place it under a directory it is not in, so
    /// it is K4b (S2D1-R-203; the kernel's paths and realpaths have neither).
    pub fn of(&self, agent: &str, path: &Path) -> ExeClass {
        use std::os::unix::ffi::OsStrExt as _;
        if !path.is_absolute()
            || path
                .as_os_str()
                .as_bytes()
                .split(|b| *b == b'/')
                .any(|c| c == b"." || c == b"..")
        {
            return ExeClass::K4b;
        }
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
        if self.config_dir(agent, path).is_some() {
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

    /// Row ④'s directory that holds `path` in a turn of `agent`, if one does: a configuration directory, or (CR-061) an
    /// extension-owned root declared for this family only (pi's `~/.pi-lens`). Not a class by itself: rows ①-③ first.
    pub fn config_dir(&self, agent: &str, path: &Path) -> Option<PathBuf> {
        let h = &self.home;
        [
            h.join(".pi/agent"),
            h.join(".claude"),
            h.join(".codex"),
            self.xdg_config.clone(),
            self.xdg_cache.clone(),
        ]
        .into_iter()
        .find(|d| path.starts_with(d))
        .or_else(|| self.extension_root(agent, path).map(Path::to_path_buf))
    }

    /// The extension-owned root declared for `agent`'s family that holds `path`, if one does.
    pub fn extension_root(&self, agent: &str, path: &Path) -> Option<&Path> {
        self.extensions
            .iter()
            .find(|(family, root)| family == agent && path.starts_with(root))
            .map(|(_, root)| root.as_path())
    }
}

/// An executable image as the kernel names it (a `/proc/<pid>/maps` path field or a `/proc/<pid>/exe` link): its path,
/// and whether the kernel marks it deleted (` (deleted)`: the file at that path now is not the one mapped).
#[derive(Debug, Clone, Eq)]
pub struct Mapped {
    pub path: PathBuf,
    pub deleted: bool,
}

// The kernel gives image names as bytes. Path component comparisons fold distinct
// memfd names before either maps deduplication or the observation's BTreeMap can retain them.
impl Ord for Mapped {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.path.as_os_str(), self.deleted).cmp(&(other.path.as_os_str(), other.deleted))
    }
}

impl PartialOrd for Mapped {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Mapped {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Mapped {
    pub fn new(path: impl Into<PathBuf>, deleted: bool) -> Mapped {
        Mapped {
            path: path.into(),
            deleted,
        }
    }
}

/// The extension-owned roots the live check declares (owner decision 2, CR-061), `(family, root)` under `home`.
pub fn extension_roots(home: &Path) -> Vec<(String, PathBuf)> {
    vec![("pi".to_owned(), home.join(".pi-lens"))]
}

/// Whether `image` is anonymous code: the kernel names a memfd mapping `/memfd:<name> (deleted)`, a name, not a path.
pub fn anonymous(image: &Mapped) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    image.deleted && image.path.as_os_str().as_bytes().starts_with(b"/memfd:")
}

/// The class of one executable image of a process: a path's by [`Classes::of`]; anonymous code by its owning process
/// (owner decision 2, CR-061): as the process's exe (`owner` `None`) FAIL, inside a K1 process FAIL until registered,
/// otherwise the owning process's exe class (`owner`, `Err` when that exe is itself unclassified). `Err` is FAIL
/// `exe_unclassified` with why.
pub fn image_class(
    classes: &Classes,
    agent: &str,
    image: &Mapped,
    owner: Option<Result<ExeClass, String>>,
) -> Result<ExeClass, String> {
    if !anonymous(image) {
        return Ok(classes.of(agent, &image.path));
    }
    match owner {
        None => Err("anonymous code as a process's exe".to_owned()),
        Some(Ok(ExeClass::K1)) => {
            Err("anonymous code inside a K1 process (not registered)".to_owned())
        }
        Some(Ok(class)) => Ok(class),
        Some(Err(why)) => Err(format!(
            "anonymous code inside a process whose exe is unclassified ({why})"
        )),
    }
}

/// The image a `/proc/<pid>/exe` link or a maps path field names: the kernel's ` (deleted)` mark taken off the path and
/// kept as `deleted` (S2D2-RCA-010).
pub fn image_name(link: &Path) -> Mapped {
    use std::os::unix::ffi::OsStrExt as _;
    match link.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(path) => Mapped::new(std::ffi::OsStr::from_bytes(path), true),
        None => Mapped::new(link, false),
    }
}

/// The executable mappings with a path of a `/proc/<pid>/maps` text (permissions with `x`): the path is the whole field
/// after the inode, spaces included, and the kernel's ` (deleted)` mark is `deleted` (S2D2-RCA-010). The text is the
/// kernel's bytes: a path that is no UTF-8 is built from its bytes, and no line hides the others (S2D1-R-200).
pub fn executable_maps(maps: impl AsRef<[u8]>) -> Vec<Mapped> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut out: Vec<Mapped> = maps
        .as_ref()
        .split(|b| *b == b'\n')
        .filter_map(|line| {
            let (fields, path) = leading_fields(line, 5)?;
            (fields[1].contains(&b'x') && path.starts_with(b"/"))
                .then(|| image_name(Path::new(std::ffi::OsStr::from_bytes(path))))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The first `n` space-separated fields of a maps line (address, permissions, offset, device, inode) and the rest of the
/// line after the spaces that follow them (the path field, empty when there is none).
fn leading_fields(line: &[u8], n: usize) -> Option<(Vec<&[u8]>, &[u8])> {
    fn after_spaces(s: &[u8]) -> &[u8] {
        &s[s.iter().position(|b| *b != b' ').unwrap_or(s.len())..]
    }
    let mut rest = line;
    let mut fields = Vec::with_capacity(n);
    for _ in 0..n {
        rest = after_spaces(rest);
        let end = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        fields.push(&rest[..end]);
        rest = &rest[end..];
    }
    Some((fields, after_spaces(rest)))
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

/// CR-028 D3: the full timeline at H includes the run's close events. A cancellation
/// after the before-read hides only the open iteration following the last close.
fn cancelled_tail(after: &[(u64, Value)], last_before: u64) -> Option<(&str, u64, String)> {
    let (_, cancel) = after.iter().find(|(seq, item)| {
        *seq > last_before
            && item["kind"] == "run.cancelled"
            && item["seq"] == *seq
            && item.get("iteration_id") == Some(&Value::Null)
    })?;
    let run = cancel.get("run_id")?.as_str()?;
    let mut lower = 0;
    let mut number = 1;
    for (seq, event) in after {
        if event["run_id"] == run && event["kind"] == "iteration.completed" {
            lower = lower.max(*seq);
            number += 1;
        }
    }
    Some((
        run,
        lower,
        hoh_core::ids::child_id(run, &format!("iteration/{number}")),
    ))
}

/// Before/after reads: compare the entire item at each seq. The only derived field
/// that can change on cancellation is the verified open tail's iteration_id.
pub fn before_is_prefix(before: &[(u64, Value)], after: &[(u64, Value)]) -> Result<(), String> {
    let tail = cancelled_tail(
        after,
        before.iter().map(|(seq, _)| *seq).max().unwrap_or_default(),
    );
    for (seq, payload) in before {
        let Some((_, actual)) = after.iter().find(|(s, _)| s == seq) else {
            return Err(format!("prefix: event {seq} is gone after the end"));
        };
        let mut expected = std::borrow::Cow::Borrowed(payload);
        if let Some((run, lower, id)) = &tail
            && seq > lower
            && payload["seq"] == *seq
            && payload["run_id"] == *run
            && payload["iteration_id"] == *id
        {
            expected.to_mut()["iteration_id"] = Value::Null;
        }
        if actual != expected.as_ref() {
            return Err(format!("prefix: event {seq} changed after the end"));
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
            attempt_id: "A".to_owned(),
            native_stream: "claude".to_owned(),
            native_item_id: format!("{item}@{offset}"),
            part: 0,
            received_offset: Some(offset),
            first_offset: offset,
            speaker: (kind == "public.message").then(|| "assistant".to_owned()),
            activity: None,
            name: None,
            usage: None,
            complete: true,
            current: true,
            text: text.to_owned(),
            stream: String::new(),
            withheld_bytes: None,
        }
    }

    /// A raw log of three frames, each naming its item and carrying its text, and their received offsets.
    fn raw(frames: &[(&str, &str)]) -> (Vec<u8>, Vec<u64>) {
        let mut out = Vec::new();
        let mut offsets = Vec::new();
        for (item, text) in frames {
            offsets.push(offsets.len() as u64);
            let frame = if text.starts_with("read ") {
                json!({"type":"assistant","uuid":format!("{item}@{}", offsets.last().unwrap_or(&0)),"message":{"id":item,"content":[{"type":"tool_use","id":item,"input":{"command":text}}]}})
            } else if item.starts_with('s') || item.starts_with('t') {
                json!({"type":"user","uuid":format!("{item}@{}", offsets.last().unwrap_or(&0)),"message":{"content":[{"type":"tool_result","tool_use_id":item,"content":text}]}})
            } else {
                json!({"type":"assistant","uuid":format!("{item}@{}", offsets.last().unwrap_or(&0)),"message":{"id":item,"content":[{"type":"text","text":text}]}})
            };
            out.extend(frame.to_string().as_bytes());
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
        let second = log.iter().position(|b| *b == b'\n').expect("a frame") + 1;
        assert_eq!(at, [0, 1], "received offsets are frame ordinals");
        let claude = "claude-stream-json-v1";
        assert_eq!(
            frame_at(claude, &log, at[1]),
            Some(log[second..log.len() - 1].to_vec()),
            "the second frame"
        );
        assert_eq!(
            frame_at(claude, &log, at[1] + 1),
            None,
            "an ordinal past the last frame names none"
        );
        assert_eq!(
            frame_at(claude, &log, second as u64),
            None,
            "a byte position is no received offset"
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
            extensions: Vec::new(),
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
            assert_eq!(c.of("pi", Path::new(path)), class, "{path}");
        }
        let maps = "7f00-7f01 r-xp 00000000 08:01 12 /usr/lib/libc.so.6\n\
                    7f01-7f02 r--p 00000000 08:01 13 /h/.cache/hoh-live/t014-05-x/candidate/.git/objects/pack/p.pack\n\
                    7f02-7f03 r-xp 00000000 00:00 0 [vdso]\n";
        // Only executable path mappings are classified; git's read-only pack is data (S2D-R-557).
        assert_eq!(
            executable_maps(maps),
            vec![Mapped::new("/usr/lib/libc.so.6", false)]
        );
    }

    #[test]
    fn pk4b_cancel_hides_only_the_open_iterations_membership() {
        let first =
            json!({"seq":1,"run_id":"R","kind":"run.created","iteration_id":"R/iteration/1"});
        let close = json!({"seq":2,"run_id":"R","kind":"iteration.completed","iteration_id":"R/iteration/1"});
        let open = json!({"seq":3,"run_id":"R","kind":"public.message","iteration_id":"R/iteration/2","text":"abc","complete":false});
        let cancel = json!({"seq":4,"run_id":"R","kind":"run.cancelled","iteration_id":null});
        let before = [(1, first.clone()), (2, close.clone()), (3, open.clone())];
        let mut after = vec![
            (1, first.clone()),
            (2, close),
            (3, open),
            (4, cancel.clone()),
        ];
        after[2].1["iteration_id"] = Value::Null;
        let refuse = |at: usize, field: &str, value: Value| {
            let mut forged = after.clone();
            forged[at].1[field] = value;
            assert!(
                before_is_prefix(&before, &forged).is_err(),
                "accepted change to {field} at {at}"
            );
        };
        refuse(0, "iteration_id", Value::Null);
        refuse(1, "iteration_id", Value::Null);
        refuse(2, "text", json!("changed"));
        refuse(2, "complete", json!(true));
        refuse(2, "iteration_id", json!("R/iteration/2"));
        refuse(2, "iteration_id", json!("R/iteration/9"));
        let mut wrong_before = before.clone();
        wrong_before[2].1["iteration_id"] = json!("R/iteration/9");
        assert!(before_is_prefix(&wrong_before, &after).is_err());
        refuse(3, "kind", json!("run.cancel_requested"));
        refuse(3, "run_id", json!("other"));
        let mut missing = after.clone();
        missing[2].1.as_object_mut().unwrap().remove("iteration_id");
        assert!(before_is_prefix(&before, &missing).is_err());
        assert!(before_is_prefix(&before, &after[..3]).is_err());
        assert_eq!(before_is_prefix(&before, &after), Ok(()));
        let mut hidden = first.clone();
        hidden["iteration_id"] = Value::Null;
        assert_eq!(
            before_is_prefix(&[(1, first)], &[(1, hidden), (4, cancel)]),
            Ok(())
        );
    }

    #[test]
    fn pk4b_memfd_names_are_bytes_not_path_components() {
        let names = ["/memfd:x/a", "/memfd:x//a", "/memfd:x/./a", "/memfd:x/a/"];
        let maps: String = names
            .iter()
            .chain(&names)
            .map(|name| format!("a-b r-xp 0 00:01 14 {name} (deleted)\n"))
            .collect();
        let images = executable_maps(maps);
        assert!(images.iter().all(anonymous));
        let observed: std::collections::BTreeSet<_> =
            images.iter().map(|i| i.path.as_os_str()).collect();
        assert_eq!(observed.len(), names.len());
        assert_eq!(images.len(), names.len());
        let keys: std::collections::BTreeSet<_> = images.into_iter().collect();
        assert_eq!(
            keys.len(),
            names.len(),
            "observation keys must also stay distinct"
        );
    }

    /// S2D2-RCA-010: a mapping's path is the whole path field (spaces included), and the kernel's ` (deleted)` mark is
    /// kept as a fact of its own, not as part of the path and never dropped; an exe link is read the same way.
    #[test]
    fn s2d1_010_executable_maps_keep_the_whole_path_and_the_deleted_mark() {
        let maps = "7f00-7f01 r-xp 00000000 08:01 12                         /opt/my tools/lib x.so\n\
                    7f01-7f02 r-xp 00000000 08:01 13                         /usr/lib/libgone.so.1 (deleted)\n\
                    7f02-7f03 r-xp 00000000 00:01 14                         /memfd:doublemapper (deleted)\n\
                    7f03-7f04 r-xp 00000000 08:01 15                         /usr/lib/libc.so.6\n\
                    7f04-7f05 r--p 00000000 08:01 16                         /data/with space.pack\n\
                    7f05-7f06 r-xp 00000000 00:00 0 \n\
                    7f06-7f07 r-xp 00000000 00:00 0                          [vdso]\n";
        assert_eq!(
            executable_maps(maps),
            vec![
                Mapped::new("/memfd:doublemapper", true),
                Mapped::new("/opt/my tools/lib x.so", false),
                Mapped::new("/usr/lib/libc.so.6", false),
                Mapped::new("/usr/lib/libgone.so.1", true),
            ]
        );
        assert_eq!(
            image_name(Path::new("/opt/a b/x (deleted)")),
            Mapped::new("/opt/a b/x", true)
        );
        assert_eq!(
            image_name(Path::new("/opt/a b/x")),
            Mapped::new("/opt/a b/x", false)
        );
    }

    /// S2D1-R-200: a maps text is the kernel's bytes; a path that is no UTF-8 is a path all the same (built from its
    /// bytes), and every other line of the same maps is still read.
    #[test]
    fn s2d1_fix1_200_executable_maps_read_the_bytes_of_a_path_that_is_no_utf8() {
        use std::os::unix::ffi::OsStrExt as _;
        let maps = b"7f00-7f01 r-xp 00000000 08:01 12                         /opt/a\xffb/lib x.so\n\
                     7f01-7f02 r-xp 00000000 00:01 13                         /memfd:bad\xfename (deleted)\n\
                     7f02-7f03 r-xp 00000000 08:01 14                         /usr/lib/libc.so.6\n";
        let path = |bytes: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        assert_eq!(
            executable_maps(&maps[..]),
            vec![
                Mapped::new(path(b"/memfd:bad\xfename"), true),
                Mapped::new(path(b"/opt/a\xffb/lib x.so"), false),
                Mapped::new("/usr/lib/libc.so.6", false),
            ]
        );
    }

    /// S2D1-R-203: the class table compares path components, so a path that is not absolute or that has a `..` or `.`
    /// component could match a directory it is not under; such a path is K4b (the kernel's realpaths have none).
    #[test]
    fn s2d1_fix1_203_a_path_not_absolute_or_with_dot_components_is_k4b() {
        let c = s2d1_classes();
        for path in [
            "/h/.pi-lens/../evil",
            "/h/.pi-lens/../.local/bin/evil",
            "/h/.pi-lens/./bin/marksman",
            "/s/snap-1/../evil",
            "/s/snap-1/./node/bin/node",
            "/h/.cache/hoh-live/t014-05-x/../../../usr/bin/x",
            "/usr/lib/../../opt/x",
            "h/.pi-lens/bin/marksman",
            "s/snap-1/node/bin/node",
            "",
        ] {
            assert_eq!(c.of("pi", Path::new(path)), ExeClass::K4b, "{path:?}");
        }
        // The same paths without such a component keep their class.
        assert_eq!(
            c.of("pi", Path::new("/h/.pi-lens/bin/marksman")),
            ExeClass::K4a
        );
        assert_eq!(
            c.of("pi", Path::new("/s/snap-1/node/bin/node")),
            ExeClass::K1
        );
        assert_eq!(c.of("pi", Path::new("/h/.pi-lens/bin/..x")), ExeClass::K4a);
    }

    fn s2d1_classes() -> Classes {
        Classes {
            snapshot: PathBuf::from("/s/snap-1"),
            owned: vec![PathBuf::from("/h/.cache/hoh-live/t014-05-x")],
            home: PathBuf::from("/h"),
            xdg_config: PathBuf::from("/h/.config"),
            xdg_cache: PathBuf::from("/h/.cache"),
            extensions: vec![
                ("pi".to_owned(), PathBuf::from("/h/.pi-lens")),
                ("pi".to_owned(), PathBuf::from("/h/.local/bin/ext")),
                (
                    "pi".to_owned(),
                    PathBuf::from("/h/.cache/hoh-live/t014-05-x/ext"),
                ),
            ],
        }
    }

    /// Owner decision 2 (2026-12-11, CR-061; S2D2-RCA-003): `~/.pi-lens` is an extension-owned root classed K4a for the
    /// pi family only, after K0 and K3 as row ④ is; nothing else under `$HOME` is added.
    #[test]
    fn s2d1_005_pi_lens_is_k4a_for_the_pi_family_only_after_k0_and_k3() {
        let c = s2d1_classes();
        let k = |agent: &str, path: &str| c.of(agent, Path::new(path));
        assert_eq!(k("pi", "/h/.pi-lens/bin/marksman"), ExeClass::K4a);
        assert_eq!(k("pi", "/h/.pi-lens/node_modules/x/y.node"), ExeClass::K4a);
        for agent in ["claude", "codex"] {
            assert_eq!(
                k(agent, "/h/.pi-lens/bin/marksman"),
                ExeClass::K4b,
                "{agent}"
            );
        }
        // A path component, never a string prefix; nothing else under $HOME.
        assert_eq!(k("pi", "/h/.pi-lensx/bin/marksman"), ExeClass::K4b);
        assert_eq!(k("pi", "/h/.local/share/uv/tools/ty/bin/ty"), ExeClass::K4b);
        // K3 and K0 first.
        assert_eq!(k("pi", "/h/.local/bin/ext/tool"), ExeClass::K3);
        assert_eq!(
            k("pi", "/h/.cache/hoh-live/t014-05-x/ext/tool"),
            ExeClass::K0
        );
        // Unchanged rows.
        assert_eq!(k("pi", "/h/.pi/agent/extensions/x.node"), ExeClass::K4a);
        assert_eq!(k("claude", "/usr/lib/libc.so.6"), ExeClass::K2);
        // The live check declares exactly this one root.
        assert_eq!(
            extension_roots(Path::new("/h")),
            vec![("pi".to_owned(), PathBuf::from("/h/.pi-lens"))]
        );
    }

    /// Owner decision 2 (CR-061; S2D2-RCA-005): an anonymous executable mapping (`/memfd:<name> (deleted)`) has no path
    /// to class; it is classed by its owning process: as a process's exe it is FAIL, inside a K1 process FAIL (until
    /// registered), otherwise the owning process's exe class. A path's class does not depend on its process.
    #[test]
    fn s2d1_005_an_anonymous_mapping_is_classed_by_its_owning_process() {
        let c = s2d1_classes();
        let memfd = Mapped::new("/memfd:doublemapper", true);
        let class = |owner: Option<Result<ExeClass, String>>| image_class(&c, "pi", &memfd, owner);
        assert!(
            class(None).is_err_and(|why| why.contains("exe")),
            "{:?}",
            class(None)
        );
        assert!(
            class(Some(Ok(ExeClass::K1))).is_err_and(|why| why.contains("K1")),
            "{:?}",
            class(Some(Ok(ExeClass::K1)))
        );
        assert!(class(Some(Err("memfd exe".into()))).is_err());
        for owner in [
            ExeClass::K0,
            ExeClass::K3,
            ExeClass::K4a,
            ExeClass::K2,
            ExeClass::K4b,
        ] {
            assert_eq!(class(Some(Ok(owner))), Ok(owner), "{owner:?}");
        }
        // A named path keeps its own class whatever its process.
        let lib = Mapped::new("/usr/lib/libc.so.6", false);
        assert_eq!(
            image_class(&c, "pi", &lib, Some(Ok(ExeClass::K1))),
            Ok(ExeClass::K2)
        );
        assert_eq!(image_class(&c, "pi", &lib, None), Ok(ExeClass::K2));
        // A memfd-like name inside a real directory is a path.
        let named = Mapped::new("/h/.pi-lens/memfd:x", false);
        assert_eq!(
            image_class(&c, "pi", &named, Some(Ok(ExeClass::K1))),
            Ok(ExeClass::K4a)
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

    /// Append `text` as a frame of `bytes`: its received offset.
    fn line(bytes: &mut Vec<u8>, text: &str) -> u64 {
        let at = bytes.iter().filter(|b| **b == b'\n').count() as u64;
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

    /// The exact Pi usage/receive form is offset addressed; arbitrary receive ids on unmapped frames are rejected.
    #[test]
    fn judge_synthetic_native_item_ids_locate_their_raw_frame_by_family() {
        let mut raw_bytes = Vec::new();
        let usage_at = line(
            &mut raw_bytes,
            r#"{"type":"message_end","message":{"role":"assistant","usage":{"input":3,"output":1}}}"#,
        );
        let end_at = line(
            &mut raw_bytes,
            r#"{"type":"message_end","message":{"role":"assistant","responseId":"resp-9","content":[{"type":"text","text":"hi"}]}}"#,
        );
        for (id, offset, kind, index) in [
            (
                format!("usage/receive/{usage_at}"),
                usage_at,
                "public.activity",
                0,
            ),
            ("message_end/resp-9".to_owned(), end_at, "public.message", 0),
            (
                "usage/message_end/resp-9".to_owned(),
                end_at,
                "public.activity",
                1,
            ),
        ] {
            let mut p = part(1, kind, &id, offset, "");
            p.native_stream = "pi".into();
            p.native_item_id = id.clone();
            p.part = index;
            assert_eq!(parts_locate_frames(&[p], &raw_bytes), Ok(()), "{id}");
        }
        let mut forged = part(1, "public.activity", "usage/receive/1", usage_at, "");
        forged.native_stream = "pi".into();
        forged.native_item_id = "usage/receive/1".into();
        assert!(parts_locate_frames(&[forged], &raw_bytes).is_err());
    }

    #[test]
    fn judge_a_marker_split_across_merged_deltas_is_in_the_raw_span() {
        let mut raw_bytes = Vec::new();
        let first = line(
            &mut raw_bytes,
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"HOH-"}}"#,
        );
        // Over 64 frames, interleaved with another item's text; only m1 can supply this marker.
        for _ in 0..90 {
            line(
                &mut raw_bytes,
                r#"{"method":"item/agentMessage/delta","params":{"itemId":"other","delta":"noise"}}"#,
            );
        }
        line(
            &mut raw_bytes,
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"MARK-SPLIT-9"}}"#,
        );
        let mut p = part(1, "public.message", "", first, "HOH-MARK-SPLIT-9");
        p.native_stream = "codex-app-server".into();
        p.native_item_id = format!("delta/m1/{first}");
        assert_eq!(
            markers_hold(&[p.clone()], &raw_bytes, "HOH-MARK-SPLIT-9", &[]),
            Ok(())
        );
        p.text = "HOH-noise".into();
        assert!(markers_hold(&[p], &raw_bytes, "HOH-noise", &[]).is_err());
    }

    #[test]
    fn judge_complete_requires_a_native_end_frame_at_or_after_the_part() {
        let mut raw_bytes = Vec::new();
        let at = line(
            &mut raw_bytes,
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"open"}}"#,
        );
        let mut p = part(1, "public.message", "", at, "open");
        p.native_stream = "codex-app-server".into();
        p.native_item_id = format!("delta/m1/{at}");
        assert!(!native_end_after(&[], &p, &raw_bytes));
        let done = line(
            &mut raw_bytes,
            r#"{"method":"item/completed","params":{"item":{"id":"m1","type":"agentMessage","text":"open"}}}"#,
        );
        assert!(native_end_after(&[], &p, &raw_bytes));
        p.received_offset = Some(done);
        p.native_item_id = "item/completed/m1".into();
        assert!(
            native_end_after(&[], &p, &raw_bytes),
            "the item's own end counts"
        );
    }

    /// S2C-R-204: Pi `message_update` top-level usage yielding a part is `unmapped_frame_yielded_part`.
    #[test]
    fn judge_an_unmapped_pi_message_update_usage_that_yielded_a_part_fails() {
        let raw = b"{\"type\":\"message_update\",\"usage\":{\"input\":9,\"output\":1}}\n";
        let mut p = part(1, "public.activity", "usage/0", 0, "");
        p.native_stream = "pi".into();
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
        let mut held = part(1, "public.activity", "", 0, "");
        held.native_item_id = "usage/receive/0".into();
        held.native_stream = "pi".into();
        held.activity = Some("usage".to_owned());
        held.usage = Some(
            json!({"input_tokens":2,"output_tokens":3,"total_tokens":null,"cost_usd":null,"context_used":null,"context_limit":null}),
        );
        assert_eq!(
            raw_usage_holds("pi-rpc-v1", &mapped_raw, std::slice::from_ref(&held)),
            Ok(())
        );
        let claude = b"{\"type\":\"result\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\n";
        assert!(raw_usage_holds("claude-stream-json-v1", claude, &[]).is_err());
        // J9: this assistant has no init. Recorded Claude streams start with system/init
        // (success/stdout.jsonl:1), so the attempt is non-conformant before the unmapped check.
        let assistant = b"{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":4}}}\n";
        let bare = raw_usage_holds("claude-stream-json-v1", assistant, &[]);
        assert!(
            bare.as_ref()
                .is_err_and(|err| err.contains("non-conformant")),
            "{bare:?}"
        );
        let mut yielded = part(1, "public.activity", "usage/0", 0, "");
        yielded.activity = Some("usage".to_owned());
        yielded.usage = Some(json!({"input_tokens": 4}));
        let yielded_err = raw_usage_holds(
            "claude-stream-json-v1",
            assistant,
            std::slice::from_ref(&yielded),
        );
        assert!(
            yielded_err
                .as_ref()
                .is_err_and(|err| err.contains("non-conformant")),
            "{yielded_err:?}"
        );
        let codex = b"{\"method\":\"thread/tokenUsage/updated\",\"params\":{\"tokenUsage\":{\"total\":{\"totalTokens\":1}}}}\n";
        assert!(raw_usage_holds("codex-app-server-v1", codex, &[]).is_err());
        let compact = b"{\"method\":\"item/completed\",\"params\":{\"item\":{\"type\":\"contextCompaction\",\"id\":\"compact-1\"}}}\n";
        assert!(raw_usage_holds("codex-app-server-v1", compact, &[]).is_err());
        let exec =
            b"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\n";
        assert!(raw_usage_holds("codex-exec-v1", exec, &[]).is_err());
    }
}

#[cfg(test)]
mod fix3;
#[cfg(test)]
mod fix4;
#[cfg(test)]
mod fix5;
#[cfg(test)]
mod fix5b;
#[cfg(test)]
mod frames;
#[cfg(test)]
mod held;
#[cfg(test)]
mod replays;
#[cfg(test)]
mod seq;
