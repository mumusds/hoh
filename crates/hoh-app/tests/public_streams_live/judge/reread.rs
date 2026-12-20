//! DC-T05-TOOLSTREAM BR-12 (ADR-045 DC-S2C-FRAMES, its B' note): the live judge's B' branch. A B' part is a part with
//! ordinal >= 1 on `item/completed/{id}` at a frame the PRODUCT's reader reduced with accepted provenance (BR-1), on a
//! native stream judged under `codex-app-server-v2` (BR-12.3). Its block is verified here, against the raw frame the
//! product's reader located, by the judge's own checks (BR-12.4); nothing here runs the product's re-read code.

use super::Part;
use super::native::{self, Family, Log};
use hoh_agents::frame::Frame as Read;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The judge's own copies of BR-6.2's line and part caps and of the product's line rule (public_stream.rs
/// `SECRET_KEYWORDS`, `push_marker`), from which it computes a block's expected parts (BR-12.4 item 5).
/// D7 checks these independent copies against the product.
const LINE_CAP: usize = 262_144;
const PART_CAP: usize = 262_144;
const KEYWORDS: [&str; 10] = [
    "authorization:",
    "bearer ",
    "api_key",
    "api-key",
    "apikey",
    "password",
    "access_token",
    "secret",
    "private_key",
    "token=",
];
const REDACTED: &str = "[redacted]";

/// The gap reasons of a B' block (BR-10, BR-6.8): a withheld line, and the two terminal gaps of a failure.
const LINE_WITHHELD: &str = "native_tool_output_line_withheld";
const MISMATCH: &str = "native_tool_output_mismatch";
const UNFINISHED: &str = "native_tool_output_unfinished";
const TOOL_END: &str = "public.tool_completed";
const GAP: &str = "public.gap";

/// BR-12.3: the item id of a part that may be a B' part by its own fields, an ordinal >= 1 on `item/completed/{id}`
/// (whether it is one is the reader's frame at its received offset, under the grant).
pub fn candidate(p: &Part) -> Option<&str> {
    p.native_item_id
        .strip_prefix("item/completed/")
        .filter(|_| p.part >= 1)
}

/// BR-1's acceptance condition on the provenance the product's reader gives a reduced frame: exactly one reduction,
/// the watched member, each of its three keys once on the path.
fn accepted(frame: &Read) -> bool {
    matches!(frame, Read::Reduced { provenance: Some(p), .. }
        if p.reductions == 1 && p.watched.is_some() && p.watched_keys == [1, 1, 1])
}

/// The B' blocks of one raw log judged under the holding family, with BR-12.4's verdict on each.
#[derive(Debug, Default)]
pub struct Blocks {
    /// The received offsets of the frames the product's reader reduced with accepted provenance.
    accepted: BTreeSet<u64>,
    /// Each block (native stream, received offset, item id) a B' part names, and its verdict.
    verdicts: BTreeMap<(String, u64, String), Result<Verified, String>>,
}

/// A block that passed BR-12.4.
#[derive(Debug)]
pub struct Verified {
    shape: Shape,
    /// Each part's verified text by its ordinal: a body's expected redacted text, a gap's or the empty end's "".
    texts: BTreeMap<u64, String>,
    /// The frame's reduced value with the member replaced by an empty string: what the product's guard judges for a
    /// granted frame (BR-3, BR-4.8).
    substituted: Value,
}

/// The BR-6.8 shape a verified block has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Success { withheld: bool },
    Failure,
}

impl Verified {
    /// BR-12.5: a marker in a B' part is carried only when it lies in that part's verified text.
    pub fn carries(&self, p: &Part, marker: &str) -> bool {
        self.texts.get(&p.part).is_some_and(|t| t.contains(marker))
    }
    /// BR-12.5 (AC-027-06): a B' part reads its file only from a success with no withheld entry.
    pub fn reads_file(&self) -> bool {
        self.shape == Shape::Success { withheld: false }
    }
}

impl Blocks {
    /// The B' blocks among `parts` (the parts of `log`'s raw log `raw`, one native stream) and their verdicts; none when
    /// `log` is not the holding family's table.
    pub fn of(log: &Log, raw: &[u8], parts: &[&Part]) -> Self {
        if log.family != Family::CodexHeld || !parts.iter().any(|p| candidate(p).is_some()) {
            return Self::default();
        }
        let frames = native::frames(Family::CodexHeld, raw);
        let accepted: BTreeSet<u64> = frames
            .iter()
            .filter(|(_, frame)| accepted(frame))
            .map(|(at, _)| *at)
            .collect();
        let mut verdicts = BTreeMap::new();
        for p in parts {
            let (Some(id), Some(at)) = (candidate(p), p.received_offset) else {
                continue;
            };
            let key = (p.native_stream.clone(), at, id.to_owned());
            if accepted.contains(&at) && !verdicts.contains_key(&key) {
                let verdict = verify(log, raw, &frames, parts, &key);
                verdicts.insert(key, verdict);
            }
        }
        Self { accepted, verdicts }
    }

    /// BR-12.3: the verdict of `p`'s block when `p` is a B' part of this log; `None` for every other part, which the
    /// existing rules judge (BR-12.2).
    pub fn verdict(&self, p: &Part) -> Option<Result<&Verified, &str>> {
        let id = candidate(p)?;
        let at = p.received_offset.filter(|at| self.accepted.contains(at))?;
        Some(
            match self
                .verdicts
                .get(&(p.native_stream.clone(), at, id.to_owned()))
            {
                Some(Ok(block)) => Ok(block),
                Some(Err(why)) => Err(why.as_str()),
                None => Err("its block was not judged with the attempt's parts"),
            },
        )
    }

    /// The frames whose B' block passed BR-12.4, each with its substituted value.
    pub fn substituted(&self) -> impl Iterator<Item = (u64, &Value)> {
        self.verdicts
            .iter()
            .filter_map(|((_, at, _), v)| v.as_ref().ok().map(|b| (*at, &b.substituted)))
    }
}

/// BR-12.4 item 1: the raw frame the product's reader reduced, found by the reader's own `frame_start` and `original`
/// (never by a splitter of the judge's, ADR-045 DC-S2C-FRAMES): the `original.length` bytes at `frame_start`, when they
/// hash to `original.sha256` and an LF (or a CR and an LF) follows them; `None` otherwise.
pub fn raw_frame<'r>(raw: &'r [u8], frame: &Read) -> Option<&'r [u8]> {
    let Read::Reduced {
        original,
        provenance: Some(provenance),
        ..
    } = frame
    else {
        return None;
    };
    let start = usize::try_from(provenance.frame_start).ok()?;
    let end = start.checked_add(usize::try_from(original.length).ok()?)?;
    let bytes = raw.get(start..end)?;
    let rest = &raw[end..];
    ((rest.starts_with(b"\n") || rest.starts_with(b"\r\n"))
        && hex(&Sha256::digest(bytes)) == original.sha256)
        .then_some(bytes)
}

/// Lowercase hex, as the reader writes `original.sha256` and the reducer the marker's `sha256`.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// BR-12.4 items 2-4: the judge's own strict parse. Every object of the JSON text `line`, at any depth (arrays
/// included), has pairwise distinct keys as serde decodes them (escapes resolved); a text that is no JSON is not unique.
pub fn unique_keys(line: &[u8]) -> bool {
    use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
    struct Strict;
    impl<'de> DeserializeSeed<'de> for Strict {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Strict {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON whose objects have distinct keys")
        }
        fn visit_bool<E>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_str<E>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while seq.next_element_seed(Strict)?.is_some() {}
            Ok(())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            let mut keys = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !keys.insert(key) {
                    return Err(A::Error::custom("duplicate key"));
                }
                map.next_value_seed(Strict)?;
            }
            Ok(())
        }
    }
    let mut de = serde_json::Deserializer::from_slice(line);
    Strict.deserialize(&mut de).and_then(|()| de.end()).is_ok()
}

/// The JSON value of a frame the reader gave whole (a line, or a reduced line).
fn value_of(frame: &Read) -> Option<(&[u8], Value)> {
    let (Read::Line(line) | Read::Reduced { line, .. }) = frame else {
        return None;
    };
    serde_json::from_slice(line)
        .ok()
        .map(|v| (line.as_slice(), v))
}

/// BR-12.4 for the block `(stream, at, id)` of `parts` (one native stream's) over `raw`, whose frames are the product
/// reader's (`frames`, [`native::frames`]) and whose table is `log` ([`Log::new`]).
fn verify(
    log: &Log,
    raw: &[u8],
    frames: &[(u64, Read)],
    parts: &[&Part],
    (stream, at, id): &(String, u64, String),
) -> Result<Verified, String> {
    let at = *at;
    let frame = frames
        .iter()
        .find(|(offset, _)| *offset == at)
        .map(|(_, frame)| frame)
        .ok_or("the reader gives no frame at its offset")?;
    let Read::Reduced {
        line: reduced,
        provenance: Some(provenance),
        ..
    } = frame
    else {
        return Err("its frame is no reduced frame".into());
    };
    // 1. The raw frame, by the reader's boundaries; its content checked here.
    let bytes = raw_frame(raw, frame).ok_or(
        "item 1: the bytes at the reader's frame_start do not hash to its original or end without LF",
    )?;
    // 2. The member, from the judge's own strict parse of the raw frame.
    if !unique_keys(bytes) {
        return Err("item 2: the raw frame is no JSON with distinct keys".into());
    }
    let completion: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("item 2: the raw frame: {e}"))?;
    let item = &completion["params"]["item"];
    if completion["method"] != "item/completed"
        || item["type"] != "commandExecution"
        || item["id"] != id.as_str()
    {
        return Err(format!(
            "item 2: the raw frame is no commandExecution completion of {id}"
        ));
    }
    let output = item["aggregatedOutput"]
        .as_str()
        .ok_or("item 2: the raw member is no string")?;
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&Sha256::digest(output.as_bytes()));
    let mut substituted: Value =
        serde_json::from_slice(reduced).map_err(|e| format!("item 2: the reduced line: {e}"))?;
    let member = provenance
        .watched
        .as_ref()
        .ok_or("item 2: no watched member")?;
    let marker = substituted["params"]["item"]["aggregatedOutput"]
        .as_object()
        .ok_or("item 2: the reduced member is no marker")?;
    let marked = marker.len() == 4
        && marker.get("truncated") == Some(&Value::Bool(true))
        && marker.get("prefix").is_some_and(Value::is_string)
        && marker.get("original_bytes").and_then(Value::as_u64) == Some(output.len() as u64)
        && marker.get("sha256").and_then(Value::as_str) == Some(hex(&digest).as_str());
    if !marked || member.length != output.len() as u64 || member.sha256 != digest {
        return Err(
            "item 2: the raw member's length or sha256 is not the marker's and the reducer's"
                .into(),
        );
    }
    substituted["params"]["item"]["aggregatedOutput"] = Value::String(String::new());
    // 3. The routing: the attempt's one Thread and one TurnStart success response.
    let (thread, turn) = scope(frames)?;
    if completion["params"]["threadId"] != thread || completion["params"]["turnId"] != turn {
        return Err(
            "item 3: the completion's threadId or turnId is not the unique responses'".into(),
        );
    }
    // 4. The real start, and its public part.
    let start = real_start(log, frames, parts, stream, at, id, &thread, &turn)?;
    // 6. No reduced gap at the frame.
    if parts.iter().any(|p| {
        p.native_stream == *stream
            && p.received_offset == Some(at)
            && p.kind == GAP
            && p.activity.as_deref() == Some(native::REDUCED)
    }) {
        return Err("item 6: the frame has a native_frame_reduced gap".into());
    }
    // 5. The parts: exactly one BR-6.8 shape of the member's entries.
    let completed = format!("item/completed/{id}");
    let block: Vec<&Part> = parts
        .iter()
        .copied()
        .filter(|p| p.native_stream == *stream && p.received_offset == Some(at))
        .filter(|p| p.native_item_id == completed || p.block_id == start.block_id)
        .collect();
    let (shape, texts) = shape_of(
        &block,
        &plan(output),
        output.len() as u64,
        start,
        &completed,
    )?;
    Ok(Verified {
        shape,
        texts,
        substituted,
    })
}

/// BR-12.4 item 3: the thread and turn ids of the raw log's exactly one response frame carrying `result.thread.id` and
/// exactly one carrying `result.turn.id`: each strict-unique, a success response (an `id`, no `method`, no `error`),
/// with distinct response ids.
fn scope(frames: &[(u64, Read)]) -> Result<(Value, Value), String> {
    let carrying = |path: &str| -> Vec<(&[u8], Value)> {
        frames
            .iter()
            .filter_map(|(_, frame)| value_of(frame))
            .filter(|(_, v)| v.pointer(path).is_some())
            .collect()
    };
    let response = |what: &str, path: &str| -> Result<Value, String> {
        let [(line, v)] = carrying(path).try_into().map_err(|found: Vec<_>| {
            format!(
                "item 3: {} response frames carry {what}, not exactly one",
                found.len()
            )
        })?;
        let id = &v["id"];
        if !unique_keys(line)
            || !(id.is_string() || id.is_number())
            || v.get("method").is_some()
            || v.get("error").is_some()
            || !v.pointer(path).is_some_and(Value::is_string)
        {
            return Err(format!(
                "item 3: the response carrying {what} is no strict-unique success response"
            ));
        }
        Ok(v)
    };
    let thread = response("result.thread.id", "/result/thread/id")?;
    let turn = response("result.turn.id", "/result/turn/id")?;
    if thread["id"] == turn["id"] {
        return Err("item 3: the Thread and TurnStart responses share their id".into());
    }
    Ok((
        thread["result"]["thread"]["id"].clone(),
        turn["result"]["turn"]["id"].clone(),
    ))
}

/// BR-12.4 item 4: the public `tool_started` part of the only `item/started` of `id` in the raw log, an earlier,
/// strict-unique `commandExecution` start of the same thread and turn, located by the existing identity rule, stream
/// `input`, on the block `tool/{id}`.
#[allow(clippy::too_many_arguments)]
fn real_start<'p>(
    log: &Log,
    frames: &[(u64, Read)],
    parts: &[&'p Part],
    stream: &str,
    at: u64,
    id: &str,
    thread: &Value,
    turn: &Value,
) -> Result<&'p Part, String> {
    let starts: Vec<(u64, &Read, Value)> = frames
        .iter()
        .filter_map(|(offset, frame)| value_of(frame).map(|(_, v)| (*offset, frame, v)))
        .filter(|(_, _, v)| v["method"] == "item/started" && v["params"]["item"]["id"] == id)
        .collect();
    let [(offset, frame, v)] = starts.as_slice() else {
        return Err(format!(
            "item 4: {} item/started frames of {id}, not exactly one",
            starts.len()
        ));
    };
    let Read::Line(line) = frame else {
        return Err("item 4: the start is no whole line".into());
    };
    if *offset >= at
        || !unique_keys(line)
        || v["params"]["item"]["type"] != "commandExecution"
        || v["params"]["threadId"] != *thread
        || v["params"]["turnId"] != *turn
    {
        return Err(format!(
            "item 4: the start of {id} is no earlier strict-unique commandExecution start of the turn"
        ));
    }
    let started = format!("item/started/{id}");
    let public: Vec<&'p Part> = parts
        .iter()
        .copied()
        .filter(|p| p.native_stream == stream && p.received_offset == Some(*offset))
        .filter(|p| p.kind == "public.tool_started" && p.native_item_id == started)
        .collect();
    let [start] = public.as_slice() else {
        return Err(format!(
            "item 4: {} tool_started parts at the start, not exactly one",
            public.len()
        ));
    };
    let start = *start;
    let block = super::persisted_block(&start.attempt_id, stream, &format!("tool/{id}"));
    if !log.identity_holds(start) || start.stream != "input" || start.block_id != block {
        return Err(
            "item 4: the start's part is not located, not on stream input or not on its block"
                .into(),
        );
    }
    Ok(start)
}

/// One planned entry of the member (BR-6.3 step 5): a body with its expected public text, or a withheld line.
#[derive(Debug)]
enum Entry {
    Body { len: u64, text: String },
    Withheld { len: u64 },
}

impl Entry {
    /// The decoded member bytes it names (BR-6.7's unit).
    fn len(&self) -> u64 {
        match self {
            Entry::Body { len, .. } | Entry::Withheld { len } => *len,
        }
    }
}

/// BR-6.3 step 5 with the judge's caps: whole lines (LF included) of at most L into bodies of at most P decoded bytes,
/// a longer line withheld whole; each body's public text by the line rule.
fn plan(output: &str) -> Vec<Entry> {
    fn close(body: &mut String, entries: &mut Vec<Entry>) {
        if !body.is_empty() {
            entries.push(Entry::Body {
                len: body.len() as u64,
                text: redact(body),
            });
            body.clear();
        }
    }
    let mut entries = Vec::new();
    let mut body = String::new();
    for line in output.split_inclusive('\n') {
        if line.len() > LINE_CAP {
            close(&mut body, &mut entries);
            entries.push(Entry::Withheld {
                len: line.len() as u64,
            });
        } else {
            if body.len() + line.len() > PART_CAP {
                close(&mut body, &mut entries);
            }
            body.push_str(line);
        }
    }
    close(&mut body, &mut entries);
    entries
}

/// The product's line rule, the judge's copy: a line holding a keyword (ASCII case-insensitive) is replaced whole by
/// the marker, its LF kept.
fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let low = line.to_ascii_lowercase();
        if KEYWORDS.iter().any(|k| low.contains(k)) {
            out.push_str(REDACTED);
            if line.ends_with('\n') {
                out.push('\n');
            }
        } else {
            out.push_str(line);
        }
    }
    out
}

/// One expected part of a shape.
#[derive(Debug)]
struct Want {
    kind: &'static str,
    part: u64,
    first_offset: u64,
    text: String,
    complete: bool,
    /// A gap's reason (its `activity`).
    reason: Option<&'static str>,
    withheld: Option<u64>,
}

impl Want {
    fn body(part: u64, first_offset: u64, text: &str, complete: bool) -> Self {
        Want {
            kind: TOOL_END,
            part,
            first_offset,
            text: text.to_owned(),
            complete,
            reason: None,
            withheld: None,
        }
    }
    fn gap(part: u64, first_offset: u64, reason: &'static str, withheld: u64) -> Self {
        Want {
            kind: GAP,
            part,
            first_offset,
            text: String::new(),
            complete: false,
            reason: Some(reason),
            withheld: Some(withheld),
        }
    }
    fn holds(&self, p: &Part) -> bool {
        p.kind == self.kind
            && p.part == self.part
            && p.first_offset == self.first_offset
            && p.text == self.text
            && p.complete == self.complete
            && p.withheld_bytes == self.withheld
            && (self.kind != GAP || p.activity.as_deref() == self.reason)
    }
}

/// BR-6.8's success shape of `entries`: every entry in order (ordinals from 1, public offsets from 0), the last body
/// complete iff no entry is withheld, and an empty end when no body was published.
fn success(entries: &[Entry]) -> Vec<Want> {
    let withheld = entries.iter().any(|e| matches!(e, Entry::Withheld { .. }));
    let mut out = Vec::new();
    let mut offset = 0u64;
    for (k, entry) in entries.iter().enumerate() {
        let part = k as u64 + 1;
        match entry {
            Entry::Body { text, .. } => {
                let last = k + 1 == entries.len();
                out.push(Want::body(part, offset, text, last && !withheld));
                offset += text.len() as u64;
            }
            Entry::Withheld { len } => out.push(Want::gap(part, offset, LINE_WITHHELD, *len)),
        }
    }
    if !entries.iter().any(|e| matches!(e, Entry::Body { .. })) {
        out.push(Want::body(entries.len() as u64 + 1, offset, "", false));
    }
    out
}

/// BR-12.4 item 5: `block` (in persisted order, its seq increasing) is exactly one BR-6.8 shape of `entries` of a member
/// of `member` decoded bytes: the success shape, or a failure (entries 1..k-1 as in success, at most one consumed
/// ordinal skipped, one terminal gap naming every decoded byte no published entry names, then an empty incomplete end
/// iff no body was published). Every part is on the start's block and attempt, stream `output`, `item/completed/{id}`.
fn shape_of(
    block: &[&Part],
    entries: &[Entry],
    member: u64,
    start: &Part,
    completed: &str,
) -> Result<(Shape, BTreeMap<u64, String>), String> {
    if let Some(p) = block.iter().find(|p| {
        p.native_item_id != completed
            || p.block_id != start.block_id
            || p.attempt_id != start.attempt_id
            || p.stream != "output"
    }) {
        return Err(format!(
            "item 5: part {} ({}) is not of the block's item, block, attempt and output stream",
            p.seq, p.native_item_id
        ));
    }
    if !block.windows(2).all(|w| w[0].seq < w[1].seq) {
        return Err("item 5: the block's parts are not in persisted order".into());
    }
    let texts = |wants: &[Want]| -> BTreeMap<u64, String> {
        wants.iter().map(|w| (w.part, w.text.clone())).collect()
    };
    let all = success(entries);
    if block.len() == all.len() && all.iter().zip(block).all(|(w, p)| w.holds(p)) {
        let withheld = entries.iter().any(|e| matches!(e, Entry::Withheld { .. }));
        return Ok((Shape::Success { withheld }, texts(&all)));
    }
    let terminal = |p: &Part| {
        p.kind == GAP && matches!(p.activity.as_deref(), Some(MISMATCH) | Some(UNFINISHED))
    };
    let failure = || -> Option<Vec<Want>> {
        let k = block.iter().position(|p| terminal(p))?;
        if k >= entries.len() {
            return None;
        }
        let mut wants: Vec<Want> = all.into_iter().take(k).collect();
        let offset = wants
            .iter()
            .filter(|w| w.kind == TOOL_END)
            .map(|w| w.text.len() as u64)
            .sum();
        let named: u64 = entries[..k].iter().map(Entry::len).sum();
        let reason = if block[k].activity.as_deref() == Some(MISMATCH) {
            MISMATCH
        } else {
            UNFINISHED
        };
        let ordinal = block[k].part;
        if ordinal != k as u64 + 1 && ordinal != k as u64 + 2 {
            return None;
        }
        wants.push(Want::gap(ordinal, offset, reason, member - named));
        if !entries[..k].iter().any(|e| matches!(e, Entry::Body { .. })) {
            wants.push(Want::body(ordinal + 1, offset, "", false));
        }
        Some(wants)
    };
    match failure() {
        Some(wants)
            if block.len() == wants.len() && wants.iter().zip(block).all(|(w, p)| w.holds(p)) =>
        {
            Ok((Shape::Failure, texts(&wants)))
        }
        _ => Err("item 5: the block's parts are no BR-6.8 shape of the member".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::native::{self, Family};
    use super::super::{
        Part, marker_origins_hold_by, markers_hold_by, native_end_after, native_end_by,
        no_invented_complete, parts_locate_frames, parts_locate_frames_by, persisted_block,
        raw_usage_holds, seq_follows_raw_order_by,
    };
    use super::{Read, raw_frame};
    use serde_json::json;

    const V2: [&str; 1] = ["codex-app-server-v2"];
    const V1: [&str; 1] = ["codex-app-server-v1"];
    const ATTEMPT: &str = "D/attempt-1";
    const STREAM: &str = "codex-app-server";
    const TOOL: &str = "cmd-d1";
    const THREAD: &str = "THREAD";
    const TURN: &str = "TURN";
    const FILE: &str = "t014-05-d1.txt";
    const REPLY: &str = "HOH-D1-REPLY";
    const MARK1: &str = "HOH-D1-PART1";
    const MARK2: &str = "HOH-D1-PART2";
    /// The completion's received offset in [`stdout`].
    const AT: u64 = 4;
    const LINE: usize = 64;
    /// The test's own expectation of a full part (BR-6.2's P = L = 262,144 decoded bytes): 4,096 lines of 64 bytes.
    const PART: usize = 4096 * LINE;
    const FILES: [(&str, &str); 2] = [(FILE, MARK1), (FILE, MARK2)];

    // D7. The product uses a single decoded byte limit for both lines and parts.
    #[test]
    fn judge_reread_constants_match_the_product() {
        let (cap, keywords) = hoh_agents::public_stream::reread_constants();
        assert_eq!(super::LINE_CAP, cap);
        assert_eq!(super::PART_CAP, cap);
        assert_eq!(super::KEYWORDS, keywords);
    }

    fn block(id: &str) -> String {
        persisted_block(ATTEMPT, STREAM, &format!("tool/{id}"))
    }

    /// The B' body with ordinal `n` (persisted at seq `n + 2`, after [`head`]).
    fn part(n: u64, first: u64, text: &str, complete: bool) -> Part {
        Part::of(
            n + 2,
            "public.tool_completed",
            &json!({
                "attempt_id":ATTEMPT, "native_stream":STREAM, "block_id":block(TOOL),
                "native_item_id":format!("item/completed/{TOOL}"), "part":n, "received_offset":AT,
                "first_offset":first, "stream":"output", "name":"command", "complete":complete
            }),
            text.into(),
        )
    }

    /// The B' gap with ordinal `n` (BR-6.4, BR-6.8): its reason is the payload's `activity` (persistence/public.rs).
    fn gap(n: u64, first: u64, reason: &str, bytes: usize) -> Part {
        Part::of(
            n + 2,
            "public.gap",
            &json!({
                "attempt_id":ATTEMPT, "native_stream":STREAM, "block_id":block(TOOL),
                "native_item_id":format!("item/completed/{TOOL}"), "part":n, "received_offset":AT,
                "first_offset":first, "stream":"output", "complete":false, "activity":reason,
                "reason":reason, "withheld_bytes":bytes
            }),
            String::new(),
        )
    }

    /// The parts before the completion: the command's start (offset 2) and the assistant's reply (offset 3).
    fn head() -> Vec<Part> {
        vec![
            Part::of(
                1,
                "public.tool_started",
                &json!({
                    "attempt_id":ATTEMPT, "native_stream":STREAM, "block_id":block(TOOL),
                    "native_item_id":format!("item/started/{TOOL}"), "part":0, "received_offset":2,
                    "first_offset":0, "stream":"input", "name":"command", "complete":false
                }),
                format!("cat {FILE}"),
            ),
            Part::of(
                2,
                "public.message",
                &json!({
                    "attempt_id":ATTEMPT, "native_stream":STREAM,
                    "block_id":persisted_block(ATTEMPT, STREAM, "message/m"),
                    "native_item_id":"item/completed/m", "part":0, "received_offset":3,
                    "first_offset":0, "speaker":"assistant", "stream":"text", "complete":true
                }),
                REPLY.into(),
            ),
        ]
    }

    /// One App Server turn: the Thread and TurnStart success responses, the command's start, the reply and the
    /// command's completion carrying `output`. The completion keeps the App Server's member order, so its first bytes
    /// are the reduction rule's prefix (app_server.rs `REDUCE`).
    fn stdout(output: &str) -> Vec<String> {
        vec![
            json!({"id":1,"result":{"thread":{"id":THREAD}}}).to_string(),
            json!({"id":2,"result":{"turn":{"id":TURN}}}).to_string(),
            json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":TOOL,
                "command":format!("cat {FILE}")},"threadId":THREAD,"turnId":TURN}})
            .to_string(),
            json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m",
                "text":REPLY},"threadId":THREAD,"turnId":TURN}})
            .to_string(),
            format!(
                r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"{TOOL}","command":"cat {FILE}","aggregatedOutput":{},"status":"completed","exitCode":0}},"threadId":"{THREAD}","turnId":"{TURN}"}}}}"#,
                serde_json::to_string(output).expect("fixture")
            ),
        ]
    }

    fn join(lines: &[String]) -> Vec<u8> {
        format!("{}\n", lines.join("\n")).into_bytes()
    }

    /// The test's own success shape (BR-6.8): four parts of 4,096 distinct 64-byte lines each, the two markers in the
    /// last line of part 1 and the first line of part 2 (draft 4 section 5.0, D1(a)).
    fn fixture() -> (Vec<String>, Vec<Part>) {
        use std::fmt::Write;
        let mut body = String::new();
        for i in 0..4 * PART / LINE {
            let name = match i {
                4095 => MARK1.to_owned(),
                4096 => MARK2.to_owned(),
                _ => format!("{i:06}"),
            };
            writeln!(body, "{name:b<63}").expect("fixture");
        }
        assert_eq!(body.len(), 4 * PART);
        let mut parts = head();
        for i in 0..4 {
            parts.push(part(
                i as u64 + 1,
                (i * PART) as u64,
                &body[i * PART..(i + 1) * PART],
                i == 3,
            ));
        }
        (stdout(&body), parts)
    }

    /// The product's reader reduces the frame at `at` with accepted provenance (BR-1): the fixture is a candidate.
    fn require_accepted(raw: &[u8], at: u64) {
        let frames = native::frames(Family::CodexHeld, raw);
        let Some((
            offset,
            Read::Reduced {
                provenance: Some(p),
                ..
            },
        )) = frames.get(at as usize)
        else {
            panic!("fixture: the product's reader does not reduce the frame at {at}");
        };
        assert_eq!(*offset, at);
        assert_eq!(p.reductions, 1);
        assert_eq!(p.watched_keys, [1; 3]);
        assert!(p.watched.is_some());
    }

    fn assert_fi(parts: &[Part], granted: &[&str], raw: &[u8]) {
        let err = parts_locate_frames_by(parts, granted, |_| raw).expect_err("frame_identity");
        assert!(err.starts_with("frame_identity:"), "{err}");
    }

    /// D1, Red: on 726cbd98 (a) fails with `frame_identity` (J3: the reduced completion maps to one index-0 item, so
    /// no part >= 1 locates). BR-12.4: a B' block passes only as exactly one BR-6.8 shape of the raw member. Mutants
    /// killed: the `complete` flag trusted, contiguity (ordinals, first offsets) unchecked.
    #[test]
    fn judge_reread_block_passes_only_when_fully_verified() {
        let (lines, parts) = fixture();
        let raw = join(&lines);
        require_accepted(&raw, AT);
        // (a) The success shape under the v2 grant: located, ended, carried, both files read.
        assert_eq!(
            parts_locate_frames_by(&parts, &V2, |_| &raw),
            Ok(()),
            "frame_identity"
        );
        assert_eq!(
            markers_hold_by(&parts, &V2, |_| &raw, REPLY, &FILES),
            Ok(()),
            "markers and tool_read"
        );
        assert_eq!(
            no_invented_complete(&parts, |p| native_end_by(&parts, &V2, p, &raw)),
            Ok(()),
            "complete_with_native_end"
        );
        assert_eq!(
            seq_follows_raw_order_by(&parts, &V2, |_| &raw),
            Ok(()),
            "seq_order"
        );
        let refs: Vec<&Part> = parts.iter().collect();
        let log = native::Log::with_parts(Family::CodexHeld, &raw, &refs);
        let guard = log.guard_of(V2[0], &raw).expect("reviewed keys");
        assert_eq!(guard.get(&AT), Some(&native::Guard::Clean), "guard");
        assert!(
            log.counted(
                "unreviewed_native_shape",
                "item/completed/commandExecution",
                &refs,
                &guard
            )
            .is_empty(),
            "counted"
        );
        assert!(log.identity_holds(&parts[2]), "identity_holds");
        assert!(log.ended(parts.last().expect("fixture")), "ended");
        assert!(log.carries_text(&parts[2], MARK1), "carries_text");
        assert!(!log.carries_text(&parts[2], MARK2), "carries_text");
        assert!(log.carries_text(&parts[3], MARK2), "carries_text");

        // (b) A part shifted by one line.
        let mut shifted = parts.clone();
        shifted[3].text = format!(
            "{}{}",
            &parts[2].text[PART - LINE..],
            &parts[3].text[..PART - LINE]
        );
        assert_fi(&shifted, &V2, &raw);
        // (c) An ordinal hole in a success shape.
        let mut hole = parts.clone();
        for p in &mut hole[4..] {
            p.part += 1;
        }
        assert_fi(&hole, &V2, &raw);
        // (d) A first-offset gap.
        let mut discontinuous = parts.clone();
        discontinuous[3].first_offset += LINE as u64;
        assert_fi(&discontinuous, &V2, &raw);
        // (e) The last part incomplete without a withheld line.
        let mut open = parts.clone();
        open.last_mut().expect("fixture").complete = false;
        assert_fi(&open, &V2, &raw);
        // (f) The last part missing.
        assert_fi(&parts[..parts.len() - 1], &V2, &raw);
        // (g) A native_frame_reduced gap at the frame: the gap itself is the product's (located by the existing rule),
        // the block beside it is no B' block.
        let reduced = Part::of(
            7,
            "public.gap",
            &json!({
                "attempt_id":ATTEMPT, "native_stream":STREAM, "block_id":"reader-gap",
                "native_item_id":format!("gap/{AT}/{}", native::REDUCED), "part":0, "received_offset":AT,
                "first_offset":0, "complete":false, "activity":native::REDUCED, "reason":native::REDUCED
            }),
            String::new(),
        );
        assert_eq!(
            parts_locate_frames_by(std::slice::from_ref(&reduced), &V2, |_| &raw),
            Ok(())
        );
        let mut with_gap = parts.clone();
        with_gap.push(reduced);
        assert_fi(&with_gap, &V2, &raw);

        // Reordered parts, a part off its block, an extra part 0, a start of the wrong stream.
        let mut reordered = parts.clone();
        reordered.swap(2, 3);
        assert_fi(&reordered, &V2, &raw);
        let mut renumbered = parts.clone();
        (renumbered[2].seq, renumbered[3].seq) = (parts[3].seq, parts[2].seq);
        renumbered.swap(2, 3);
        assert_fi(&renumbered, &V2, &raw);
        let mut off_block = parts.clone();
        off_block[2].block_id = block("other");
        assert_fi(&off_block, &V2, &raw);
        let mut extra = parts.clone();
        let mut zero = part(0, 0, "", false);
        zero.seq = 7;
        extra.push(zero);
        assert_fi(&extra, &V2, &raw);
        let mut wrong_stream = parts.clone();
        wrong_stream[0].stream = "output".into();
        assert_fi(&wrong_stream, &V2, &raw);

        // CRLF frames after an empty line and a skipped over-limit frame: every offset moves by the reader's two
        // frames, and the block still passes.
        let mut prefixed = skipped_prefix();
        prefixed.extend_from_slice(lines.join("\r\n").as_bytes());
        prefixed.extend_from_slice(b"\r\n");
        let mut moved = parts.clone();
        for p in &mut moved {
            *p.received_offset.as_mut().expect("fixture") += 2;
        }
        assert_eq!(parts_locate_frames_by(&moved, &V2, |_| &prefixed), Ok(()));
        assert_eq!(
            markers_hold_by(&moved, &V2, |_| &prefixed, REPLY, &FILES),
            Ok(())
        );
    }

    /// D2, Guard (726cbd98 fails them too). Mutants killed: B' widened to v1, routing unchecked. BR-12.4 items 3 and 4
    /// with R-500's two cases (an unsolicited 90/91 pair, a second response reusing JSON-RPC id 2).
    #[test]
    fn judge_reread_requires_the_real_grant_and_routing() {
        let (lines, parts) = fixture();
        let raw = join(&lines);
        require_accepted(&raw, AT);
        // The grant: v1 and no grant judge the parts by the existing rules only.
        assert_fi(&parts, &V1, &raw);
        assert_fi(&parts, &[], &raw);
        // A part >= 1 at the frame stays an unmapped frame's part for the usage judge, under either family.
        let mut activity = parts[2].clone();
        activity.kind = "public.activity".into();
        activity.activity = Some("usage".into());
        for family in [V1[0], V2[0]] {
            let err = raw_usage_holds(family, &raw, std::slice::from_ref(&activity))
                .expect_err("unmapped");
            assert!(err.starts_with("unmapped_frame_yielded_part:"), "{err}");
        }

        // Routing (item 3): the completion's turn differs from the unique TurnStart response's.
        let mut wrong_turn = lines.clone();
        wrong_turn[1] = wrong_turn[1].replace(TURN, "OTHER");
        assert_fi(&parts, &V2, &join(&wrong_turn));
        // A second response carrying result.turn.id; R-500: unsolicited ids 90/91 with a second thread/turn pair, and
        // a second response reusing JSON-RPC id 2 with another turn id.
        for additional in [
            vec![json!({"id":3,"result":{"turn":{"id":TURN}}})],
            vec![
                json!({"id":90,"result":{"thread":{"id":"foreign-thread"}}}),
                json!({"id":91,"result":{"turn":{"id":"foreign-turn"}}}),
            ],
            vec![json!({"id":2,"result":{"turn":{"id":"foreign-turn"}}})],
        ] {
            let mut doubled = lines.clone();
            doubled.extend(additional.iter().map(ToString::to_string));
            assert_fi(&parts, &V2, &join(&doubled));
        }
        // The TurnStart response: the thread response's id, no id, an error, none, a duplicate (escaped) key.
        for reply in [
            r#"{"id":1,"result":{"turn":{"id":"TURN"}}}"#,
            r#"{"result":{"turn":{"id":"TURN"}}}"#,
            r#"{"id":2,"error":{},"result":{"turn":{"id":"TURN"}}}"#,
            r#"{"id":2,"error":{"code":-32600,"message":"refused"}}"#,
            r#"{"id":2,"result":{"turn":{"id":"x","\u0069d":"TURN"}}}"#,
        ] {
            let mut wrong = lines.clone();
            wrong[1] = reply.into();
            assert_fi(&parts, &V2, &join(&wrong));
        }

        // The start (item 4): no start frame, no start part, another type, another thread, a duplicate (escaped) key,
        // two starts of the id (after the completion, or before it).
        let mut no_start = lines.clone();
        no_start[2] = "{}".into();
        assert_fi(&parts[1..], &V2, &join(&no_start));
        assert_fi(&parts[1..], &V2, &raw);
        let mut wrong = lines.clone();
        wrong[2] = lines[2].replace("commandExecution", "agentMessage");
        assert_fi(&parts, &V2, &join(&wrong));
        wrong[2] = lines[2].replace(THREAD, "foreign-thread");
        assert_fi(&parts, &V2, &join(&wrong));
        wrong[2] = lines[2].replacen('{', r#"{"key":0,"\u006bey":1,"#, 1);
        assert_fi(&parts, &V2, &join(&wrong));
        let mut two = lines.clone();
        two.push(lines[2].clone());
        assert_fi(&parts, &V2, &join(&two));
        let mut prior = lines.clone();
        prior[3] = lines[2].clone();
        let mut no_message = parts.clone();
        no_message.remove(1);
        assert_fi(&no_message, &V2, &join(&prior));

        // The member (item 2): duplicate keys the reader keeps (it rejects duplicates of the fields it routes by only),
        // plain, escaped, and inside an array.
        for duplicate in [
            r#""note":0,"note":1"#,
            r#""note":0,"\u006eote":1"#,
            r#""array":[{"note":true,"\u006eote":false}]"#,
        ] {
            let mut dup = lines.clone();
            dup[4] = lines[4].replace(r#""exitCode":0"#, &format!(r#""exitCode":0,{duplicate}"#));
            let raw = join(&dup);
            require_accepted(&raw, AT);
            assert_fi(&parts, &V2, &raw);
        }
    }

    /// D3, Guard. Forged parts never pass: B' identities on a completion with two reductions, at a `Line` frame,
    /// carrying the marker's prefix, with a changed byte, and over a raw log whose member changed. Mutants killed: the
    /// judge reading the marker as output, trusting texts.
    #[test]
    fn judge_forged_reread_parts_never_pass() {
        let (lines, parts) = fixture();
        let raw = join(&lines);
        require_accepted(&raw, AT);
        // D3: even at an accepted reduced completion, part zero belongs to the ordinary rules.
        let log = native::Log::new(Family::CodexHeld, &raw);
        let blocks = super::Blocks::of(&log, &raw, &parts.iter().collect::<Vec<_>>());
        let mut zero = parts[2].clone();
        assert_eq!(zero.part, 1);
        assert!(matches!(blocks.verdict(&zero), Some(Ok(_))));
        zero.part = 0;
        assert!(
            blocks.verdict(&zero).is_none(),
            "part zero entered the reread branch"
        );
        // Two reductions: no accepted provenance, so no B' part.
        let mut two = lines.clone();
        two[4] = lines[4].replace(&format!("cat {FILE}"), &"z".repeat(5000));
        let two = join(&two);
        let reads = native::frames(Family::CodexHeld, &two);
        assert!(
            matches!(&reads[AT as usize].1, Read::Reduced { provenance: Some(p), .. } if p.reductions == 2)
        );
        assert_fi(&parts, &V2, &two);
        // A `Line` frame: B' identities on a small output.
        let short = "hello\n";
        let small = join(&stdout(short));
        assert!(matches!(
            native::frames(Family::CodexHeld, &small)[AT as usize].1,
            Read::Line(_)
        ));
        let mut one = head();
        one.push(part(1, 0, short, true));
        assert_fi(&one, &V2, &small);
        // The marker's prefix as the output.
        let reduced = native::frames(Family::CodexHeld, &raw)
            .swap_remove(AT as usize)
            .1;
        let Read::Reduced { line, .. } = &reduced else {
            panic!("fixture: reduction")
        };
        let marker: serde_json::Value = serde_json::from_slice(line).expect("reduced line");
        let prefix = marker["params"]["item"]["aggregatedOutput"]["prefix"]
            .as_str()
            .expect("marker prefix");
        one[2].text = prefix.to_owned();
        assert_fi(&one, &V2, &raw);
        // A changed byte in a body of the right length.
        let mut forged = parts.clone();
        forged[4].text.replace_range(..1, "X");
        assert_fi(&forged, &V2, &raw);
        // The raw log changed in the member: the parts' texts are the old output's.
        let mut changed = raw.clone();
        let at = changed.len() - 1024;
        changed[at] = if changed[at] == b'b' { b'c' } else { b'b' };
        assert_fi(&parts, &V2, &changed);
        // Item 1 on its own: the reader's frame of the old log no longer hashes to its `original` in the changed log,
        // nor without the LF after it.
        assert!(raw_frame(&raw, &reduced).is_some());
        assert!(raw_frame(&changed, &reduced).is_none(), "changed bytes");
        assert!(
            raw_frame(&raw[..raw.len() - 1], &reduced).is_none(),
            "no LF"
        );
    }

    /// D4, Guard. Every existing verdict stays: the Claude and the App Server tool reads (an ordinary part-0 tool end,
    /// even an incomplete one, under the v2 grant as well), and Pi's `fullOutputError` end stays incomplete. Mutant
    /// killed: a CodexHeld-only judge (R-108: B' verification asked of every tool end).
    #[test]
    fn judge_existing_verdicts_are_unchanged() {
        let claude = [
            json!({"type":"assistant","uuid":"start","message":{"content":[{"type":"tool_use","id":TOOL,"input":{"command":format!("cat {FILE}")}}]}}),
            json!({"type":"assistant","uuid":"m","message":{"content":[{"type":"text","text":REPLY}]}}),
            json!({"type":"user","uuid":"end","message":{"content":[{"type":"tool_result","tool_use_id":TOOL,"content":MARK1}]}}),
        ];
        for (stream, raw, ids) in [
            (
                "claude",
                super::super::replays::raw_of(&claude),
                ["start", "m", "end"],
            ),
            (
                STREAM,
                join(&stdout(MARK1)),
                [
                    "item/started/cmd-d1",
                    "item/completed/m",
                    "item/completed/cmd-d1",
                ],
            ),
        ] {
            let mut parts = head();
            parts.push(part(0, 0, MARK1, false));
            for (i, (p, id)) in parts.iter_mut().zip(ids).enumerate() {
                p.native_stream = stream.into();
                p.native_item_id = id.into();
                if stream == "claude" {
                    p.received_offset = Some(i as u64);
                }
            }
            for granted in [&V2[..], &[]] {
                assert_eq!(
                    parts_locate_frames_by(&parts, granted, |_| &raw),
                    Ok(()),
                    "{stream}"
                );
                assert_eq!(
                    markers_hold_by(&parts, granted, |_| &raw, REPLY, &FILES[..1]),
                    Ok(()),
                    "{stream}"
                );
            }
            assert!(native_end_after(&parts, &parts[2], &raw));
        }

        let pi_start = json!({
            "type": "tool_execution_start",
            "toolCallId": "c",
            "toolName": "bash",
            "args": {"command": "seq 1 100000"}
        });
        let pi_end = json!({
            "type": "tool_execution_end",
            "toolCallId": "c",
            "toolName": "bash",
            "isError": false,
            "result": {
                "content": [{"type": "text", "text": "99999\n[Output truncated]"}],
                "details": {"truncation": {"truncated": true}, "fullOutputError": "ENOSPC"}
            }
        });
        let raw = super::super::replays::raw_of(&[pi_start, pi_end]);
        let parts =
            super::super::replays::replay(hoh_agents::public_stream::Mode::Pi, "1.8.0", &raw, true);
        assert_eq!(parts_locate_frames(&parts, &raw), Ok(()), "pi");
        let end = parts
            .iter()
            .find(|p| p.kind == "public.tool_completed")
            .expect("fixture");
        assert!(!end.complete, "pi end stays incomplete");
        let mut forged = end.clone();
        forged.complete = true;
        assert!(
            no_invented_complete(std::slice::from_ref(&forged), |p| native_end_after(
                &parts, p, &raw
            ))
            .is_err(),
            "pi forged complete"
        );
        assert!(
            no_invented_complete(std::slice::from_ref(&forged), |p| native_end_by(
                &parts, &V2, p, &raw
            ))
            .is_err(),
            "pi forged complete, judged with the parts"
        );
    }

    /// D5, New-interface (`granted` for the marker judges); its behavioural red partner is D1
    /// (`judge_reread_block_passes_only_when_fully_verified`). A verified B' part's marker is carried under the v2
    /// grant and invented under `Family::of` alone; a non-B' part keeps `Family::of` under the grant. Mutant killed:
    /// the grant applied to every part.
    #[test]
    fn judge_marker_origins_use_the_grant_only_for_reread_parts() {
        let (lines, parts) = fixture();
        let raw = join(&lines);
        assert_eq!(
            marker_origins_hold_by(&parts, &V2, |_| &raw, REPLY, &FILES),
            Ok(()),
            "marker_invented"
        );
        let err = marker_origins_hold_by(&parts, &[], |_| &raw, REPLY, &FILES)
            .expect_err("Family::of alone");
        assert!(err.starts_with("marker_invented:"), "{err}");
        let mut failed = parts.clone();
        failed.last_mut().expect("fixture").complete = false;
        let err = marker_origins_hold_by(&failed, &V2, |_| &raw, REPLY, &FILES)
            .expect_err("a block that fails BR-12.4");
        assert!(err.starts_with("marker_invented:"), "{err}");

        // Not a B' part: `Family::of` (v1) suppresses a second message with the same id; the v2 table would not (its
        // dedup is the whole method and params), and the grant must not make it carried.
        let repeated = join(&[lines[3].replace(REPLY, "different"), lines[3].clone()]);
        let mut p = parts[1].clone();
        p.received_offset = Some(1);
        let only = [p];
        assert_eq!(parts_locate_frames_by(&only, &V2, |_| &repeated), Ok(()));
        for granted in [&V2[..], &[]] {
            let err = marker_origins_hold_by(&only, granted, |_| &repeated, REPLY, &[])
                .expect_err("Family::of");
            assert!(err.starts_with("marker_invented:"), "{err}");
        }
    }

    /// A located, carried block that reads no file (AC-027-06: no PASS on incomplete facts).
    fn not_read(parts: &[Part], raw: &[u8]) {
        assert_eq!(
            parts_locate_frames_by(parts, &V2, |_| raw),
            Ok(()),
            "frame_identity"
        );
        assert_eq!(
            marker_origins_hold_by(parts, &V2, |_| raw, REPLY, &FILES[..1]),
            Ok(()),
            "marker_invented"
        );
        let err = markers_hold_by(parts, &V2, |_| raw, REPLY, &FILES[..1]).expect_err("tool_read");
        assert!(err.starts_with("tool_read:"), "{err}");
    }

    /// D6, New-interface (`tool_read` for B' parts); its behavioural red partner is D1
    /// (`judge_reread_block_passes_only_when_fully_verified`). A verified block with a withheld line and the failure
    /// shapes are located and carried but read no file; a wrong `withheld_bytes` is `frame_identity`. Mutant killed:
    /// `tool_read` on any verified block.
    #[test]
    fn judge_withheld_and_failed_blocks_never_read_a_file() {
        let first = format!("{MARK1}\nSeCrEt=hidden\n");
        let public = format!("{MARK1}\n[redacted]\n");
        let big = format!("{}\n", "w".repeat(1 << 20));
        let raw = join(&stdout(&format!("{first}{big}tail")));
        require_accepted(&raw, AT);
        let offset = public.len() as u64;
        // Success with a withheld line: every body incomplete.
        let mut parts = head();
        parts.push(part(1, 0, &public, false));
        parts.push(gap(
            2,
            offset,
            "native_tool_output_line_withheld",
            big.len(),
        ));
        parts.push(part(3, offset, "tail", false));
        not_read(&parts, &raw);
        parts[3].withheld_bytes = Some(big.len() as u64 - 1);
        assert_fi(&parts, &V2, &raw);

        // Failure after part 1 (a mismatch at entry 2; an abandon whose interrupted entry consumed ordinal 2): the
        // terminal gap names every decoded byte no published entry names.
        for (reason, n) in [
            ("native_tool_output_mismatch", 2),
            ("native_tool_output_unfinished", 3),
        ] {
            let mut failed = parts[..3].to_vec();
            failed.push(gap(n, offset, reason, big.len() + 4));
            not_read(&failed, &raw);
            failed[3].withheld_bytes = Some(big.len() as u64 + 3);
            assert_fi(&failed, &V2, &raw);
            // No body published: the terminal gap and an empty, incomplete end.
            let mut no_body = head();
            no_body.push(gap(1, 0, reason, first.len() + big.len() + 4));
            assert_fi(&no_body, &V2, &raw);
            no_body.push(part(2, 0, "", false));
            not_read(&no_body, &raw);
        }

        // Success where every entry is withheld: the gap, then the empty end.
        let only = join(&stdout(&big));
        require_accepted(&only, AT);
        let mut withheld = head();
        withheld.push(gap(1, 0, "native_tool_output_line_withheld", big.len()));
        assert_fi(&withheld, &V2, &only);
        withheld.push(part(2, 0, "", false));
        not_read(&withheld, &only);
    }

    /// An empty line and a known over-limit frame the reader skips (app_server.rs `SKIP`): two frames before the rest.
    fn skipped_prefix() -> Vec<u8> {
        format!(
            "\n{{\"method\":\"turn/diff/updated\",\"params\":\"{}\"}}\n",
            "d".repeat(1 << 20)
        )
        .into_bytes()
    }

    /// D8, Guard. The B' verifier's frames are the product reader's: after an empty line, a skipped over-limit frame
    /// and a CRLF frame, the reduced completion's offset, start and length are the reader's, the raw frame is found by
    /// them, and the block's verdict equals its verdict on the plain log. Mutant killed: a hand-written splitter
    /// (ADR-045:50).
    #[test]
    fn judge_reread_frames_come_only_from_the_product_reader() {
        let (lines, parts) = fixture();
        let plain = join(&lines);
        let mut raw = skipped_prefix();
        raw.extend_from_slice(b"{}\r\n");
        let mut start = 0;
        for line in &lines {
            start = raw.len();
            raw.extend_from_slice(line.as_bytes());
            raw.extend_from_slice(b"\r\n");
        }
        let at = AT + 3;
        let frames = native::frames(Family::CodexHeld, &raw);
        assert_eq!(frames.len(), 8);
        assert!(matches!(&frames[0], (0, Read::Line(line)) if line.is_empty()));
        assert!(matches!(&frames[1], (1, Read::Skipped(_))));
        assert!(matches!(&frames[2], (2, Read::Line(line)) if line == b"{}"));
        require_accepted(&raw, at);
        let (
            offset,
            frame @ Read::Reduced {
                original,
                provenance: Some(p),
                ..
            },
        ) = &frames[at as usize]
        else {
            panic!("fixture: the reduction at {at}");
        };
        assert_eq!(*offset, at);
        assert_eq!(p.frame_start, start as u64);
        assert_eq!(original.length, lines[4].len() as u64);
        assert_eq!(raw_frame(&raw, frame), Some(lines[4].as_bytes()));

        let mut moved = parts.clone();
        for p in &mut moved {
            *p.received_offset.as_mut().expect("fixture") += 3;
        }
        assert_eq!(
            parts_locate_frames_by(&moved, &V2, |_| &raw).is_ok(),
            parts_locate_frames_by(&parts, &V2, |_| &plain).is_ok(),
            "the verdict depends on the reader's frames, not on line breaks"
        );
    }
}
