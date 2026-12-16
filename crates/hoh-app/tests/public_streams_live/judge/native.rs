//! DC-S2C-JUDGE: the independent, closed native frame table. Only parsed JSON fields are read here.
//! A native frame can locate several items (Claude content); the end belongs to those items, never every open tool.
use super::Part;
use hoh_agents::frame::Frame as Read;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Local hold-state classification for Codex App Server v2 `item/started` reuse checks,
/// avoiding any import of `hoh_agents::public_stream` in this judge module (DC-CTXUSE E3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldClass {
    Streamed,
    Held(&'static str),
    Done,
    Completed,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReuseKind {
    Mapped,
    Repeated,
    Reused,
}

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
/// DC-S2C-HELD's extension (S2C2-F-UNRECOGNISED): the diagnostic beside the uncategorised block notice of a display
/// decision the product does not recognise, `diagnostic/final_answer_display_unrecognised/<id>` at the completion frame.
pub const UNRECOGNISED: &str = "final_answer_display_unrecognised";
/// The id the product names a message by in that diagnostic when its item id is no safe discriminant.
const ID_NOT_SHOWN: &str = "(id not shown)";
/// The holding family's id, which the unrecognised decision's diagnostic names in its body.
const HELD_FAMILY: &str = "codex-app-server-v2";
/// DC-S2C-SEQ: exceptional paths that write a gap on frames they count. `unreviewed_native_shape` is decided by
/// [`guard_of`] (a tainted block's later frame has no gap). `final_answer_item_id_reused` counts the forward scan
/// ([`Log::reused_offsets`]). Amendment 12 K1 compares that scan's expected gap set both ways
/// ([`Log::expected_reuse_gaps`]): a missing gap is refused, and a gap at a non-reuse position is refused.
/// `streamed_answer_display_restricted` stays first-or-gap: a block already tainted is not
/// recorded again, so the product and the gap agree.
const GAPPED: [&str; 3] = [
    "unreviewed_native_shape",
    "final_answer_item_id_reused",
    "streamed_answer_display_restricted",
];
const UNREVIEWED: &str = "unreviewed_native_shape";
const ID_REUSED: &str = "final_answer_item_id_reused";
const RESTRICTED: &str = "streamed_answer_display_restricted";
/// The fixed tail after the unrecognised diagnostic's reason clause (public_stream.rs `publish_held`'s template).
const UNRECOGNISED_TAIL: &str = "；按 block 处理，原文不公开（CR-054）";
/// The product guard's verdict on a frame (docs/adr/ADR-043.md decision 4; public_stream.rs `feed_mapped`): the
/// granted family's reviewed keys report a key or type finding (`unreviewed_native_shape`), only a frame finding (a
/// frame the family does not review: `private_or_unmapped_native_frame`), or nothing (the mode's mapping decides).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    Clean,
    Unreviewed,
    Unprojected,
}
/// [`Guard`] of every frame of `raw` the normaliser judges, by its received offset ([`frames`]), under the reviewed keys of the family
/// `family_id` (the product's embedded table, hoh_agents::compat::public::reviewed_keys, the one the runtime guard
/// reads).
pub fn guard_of(
    family_id: &str,
    raw: &[u8],
) -> Result<std::collections::BTreeMap<u64, Guard>, String> {
    use hoh_agents::compat::public::reviewed_keys;
    let table = reviewed_keys(family_id)
        .map_err(|e| format!("no reviewed keys of family {family_id}: {e}"))?;
    let family = Family::of(family_id).ok_or_else(|| format!("no family {family_id}"))?;
    let mut out = std::collections::BTreeMap::new();
    // The guard judges what the normaliser is fed: a JSON line, reduced or not (process.rs `normalise`).
    for (offset, read) in frames(family, raw) {
        let (Read::Line(line) | Read::Reduced { line, .. }) = &read else {
            continue;
        };
        if let Ok(v) = serde_json::from_slice::<Value>(line) {
            out.insert(offset, verdict(&table.check(&v)));
        }
    }
    Ok(out)
}
/// The [`Guard`] of the reviewed keys' findings on one frame value.
fn verdict(findings: &[hoh_agents::compat::public::keys::Finding]) -> Guard {
    use hoh_agents::compat::public::keys::Finding;
    if findings.iter().any(|f| !matches!(f, Finding::Frame { .. })) {
        Guard::Unreviewed
    } else if findings.is_empty() {
        Guard::Clean
    } else {
        Guard::Unprojected
    }
}

/// DC-S2C-FRAMES (ADR-045): the frames of a native log of `family` as the PRODUCT's frame reader yields them, each with
/// the received offset the product gives it. The reader is hoh_agents::frame::FrameReader configured as the live host
/// configures it for the family's transport: the frame limit and read chunk of process.rs `Config::default`, then the
/// family's rules as process.rs `Process::spawn` installs them (`reducing`, then `skipping`) from the adapter's
/// `config`: claude.rs `SKIP`; pi.rs `SKIP` (both of pi's configs); app_server.rs `SKIP` and `REDUCE` for both App
/// Server families; codex/exec.rs `REDUCE` for exec (exposed as `codex::EXEC_REDUCE`, the lead's S2C4-EXEC-REDUCE). The
/// offset is the product's stdout reader's (process.rs `read_stdout`: `receive_offset` from 0, one more per frame the
/// reader yields), never re-derived here: no line splitter of the judge's own (S2C2-R-100, -101).
pub fn frames(family: Family, raw: &[u8]) -> Vec<(u64, Read)> {
    use hoh_agents::codex::app_server;
    use hoh_agents::frame::{FRAME_LIMIT, FrameReader, READ_CHUNK};
    let reader = FrameReader::new(raw, FRAME_LIMIT, READ_CHUNK);
    let mut reader = match family {
        Family::Claude => reader.skipping(hoh_agents::claude::SKIP),
        Family::Pi => reader.skipping(hoh_agents::pi::SKIP),
        Family::Codex | Family::CodexHeld => reader
            .reducing(app_server::REDUCE)
            .skipping(app_server::SKIP),
        Family::Exec => reader.reducing(hoh_agents::codex::EXEC_REDUCE),
    };
    let mut out = Vec::new();
    let mut receive_offset = 0u64;
    // The reader ends at the stream's end or after a refused frame (`TooLarge`), as the product's does.
    while let Ok(Some(frame)) = ready(reader.next()) {
        out.push((receive_offset, frame));
        receive_offset += 1;
    }
    out
}

/// `future` polled to its end on this thread: the frame reader over bytes in memory never waits for input (its
/// cooperative yields are ready at the next poll), and the judge also runs inside the end-to-end test's runtime, where
/// no runtime of its own may block.
fn ready<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// The reasons of the gaps the product writes for what its reader made of a frame (process.rs `normalise`): a line
/// that is no JSON; a frame cut short at the stream's end, skipped or refused; a reduced one.
pub const INVALID: &str = "invalid_native_frame";
pub const UNREAD: &str = "native_frame_incomplete_or_skipped";
pub const REDUCED: &str = "native_frame_reduced";
/// The reason of the gap the product writes at the stream's end, its received offset the number of frames read
/// (process.rs `read_stdout`: unsettled, refused or abandoned).
pub const UNFINISHED: &str = "native_stream_unfinished";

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
    /// Its received offset: its ordinal in the raw log ([`frames`]).
    pub offset: u64,
    /// DC-S2C-FRAMES: a frame the product's reader gave that the normaliser was not fed as JSON, with the reason of the
    /// gap the product writes at it ([`INVALID`], [`UNREAD`]); such a frame has no item, usage or activity.
    pub unread: Option<&'static str>,
    /// A frame the reader reduced (CR-041): mapped as reduced, with the product's [`REDUCED`] gap at it.
    pub reduced: bool,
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
    /// DC-S2C-HELD (1) and its erratum (S2C2-F-PHASE): the message this frame is the first frame of and the starting
    /// phase label the product's `hold::class_of` gives it: an agentMessage item/started by its `phase` ([`phase_label`]),
    /// an agentMessage delta (`unstarted`). A streamed (commentary, partial_answer) message opens nothing.
    pub opens: Option<(String, &'static str)>,
    /// Local hold classification of an agentMessage `item/started`, kept after [`Log::new`] clears `opens` on a
    /// later frame that names the same id (the reuse state machine reads it; S2C2-FIX1-GUARD-RR).
    pub hold_class: Option<HoldClass>,
    /// An App Server agentMessage delta whose `params.delta` is a string: the product's delta mapping records the id's
    /// state only then (public_stream.rs `codex`, LOW19-R-103).
    pub delta_text: bool,
    /// DC-S2C-HELD's extension: every string, number and boolean leaf inside an agentMessage completion's
    /// `moderation` member. The unrecognised decision's diagnostic must not carry one, except the exact words
    /// `show`, `hide` and `block` (S2C2-FIX1-MEMBER).
    pub moderation_values: Vec<String>,
}
impl Frame {
    /// DC-S2C-FRAMES: a frame of the reader's the normaliser was not fed as JSON, the product's gap at it for `reason`.
    fn unread(offset: u64, reason: &'static str, reduced: bool) -> Self {
        Self {
            offset,
            unread: Some(reason),
            reduced,
            suppressed: false,
            dedup_key: None,
            native_kind: String::new(),
            items: Vec::new(),
            blocks: Vec::new(),
            usage: None,
            activity: None,
            unmapped_activity: false,
            names: None,
            opens: None,
            hold_class: None,
            delta_text: false,
            moderation_values: Vec::new(),
        }
    }
}
#[derive(Debug)]
pub struct Log {
    pub family: Family,
    pub frames: Vec<Frame>,
    /// DC-T05-TOOLSTREAM BR-12: the B' blocks of the parts the table was built with ([`Log::with_parts`]); none in
    /// [`Log::new`]'s table, which judges every part by the rules below alone.
    pub reread: super::reread::Blocks,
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
        "cost_usd":null, "context_used":null, "context_limit":null})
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
    /// DC-T05-TOOLSTREAM BR-12: [`Log::new`]'s table of `raw` judged together with `parts`, the attempt's parts on its
    /// native stream. Under the holding family every B' part among them (BR-12.3: [`super::reread::Blocks`]) is
    /// located, ended and carried only by its block's verdict (BR-12.4), never by the rules of [`Log::new`]; every other
    /// part is judged exactly as [`Log::new`] judges it (BR-12.2).
    pub fn with_parts(family: Family, raw: &[u8], parts: &[&Part]) -> Self {
        let mut log = Self::new(family, raw);
        log.reread = super::reread::Blocks::of(&log, raw, parts);
        log
    }
    /// [`guard_of`] as the product's guard judges this table's frames (BR-12.5): the frame of a B' block that passed
    /// BR-12.4 by its substituted value (the member replaced by an empty string, BR-3, BR-4.8), as the product judges a
    /// granted frame; every other frame as [`guard_of`] judges it.
    pub fn guard_of(
        &self,
        family_id: &str,
        raw: &[u8],
    ) -> Result<std::collections::BTreeMap<u64, Guard>, String> {
        let mut out = guard_of(family_id, raw)?;
        let mut substituted = self.reread.substituted().peekable();
        if substituted.peek().is_some() {
            let table = hoh_agents::compat::public::reviewed_keys(family_id)
                .map_err(|e| format!("no reviewed keys of family {family_id}: {e}"))?;
            for (offset, value) in substituted {
                out.insert(offset, verdict(&table.check(value)));
            }
        }
        Ok(out)
    }

    /// The table of every frame of `raw` the product's reader gives ([`frames`]), each at its received offset: the
    /// frames the normaliser is fed (a JSON line, reduced or not) mapped by the table, the others unread with the
    /// reason of the product's gap.
    pub fn new(family: Family, raw: &[u8]) -> Self {
        let mut mapped_frames = Vec::new();
        let mut pi_message = None;
        let claude_results = if family == Family::Claude {
            super::claude_context::derive_claude_results(raw).unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        let mut seen = BTreeSet::new();
        let mut named = BTreeSet::new();
        for (offset, read) in frames(family, raw) {
            let (line, reduced) = match &read {
                Read::Line(line) => (line, false),
                Read::Reduced { line, .. } => (line, true),
                Read::Partial(_) | Read::Skipped(_) | Read::TooLarge(_) => {
                    mapped_frames.push(Frame::unread(offset, UNREAD, false));
                    continue;
                }
            };
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                mapped_frames.push(Frame::unread(offset, INVALID, reduced));
                continue;
            };
            {
                let previous_pi = pi_message.clone();
                let mut mapped = frame(
                    family,
                    &v,
                    offset,
                    &mut pi_message,
                    claude_results.get(&offset).map(|r| &r.usage),
                );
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
                mapped.reduced = reduced;
                mapped_frames.push(mapped);
            }
        }
        Self {
            family,
            frames: mapped_frames,
            reread: Default::default(),
        }
    }
    /// The last frame the normaliser judged (fed as JSON): the one the product flushes held text on at the stream's
    /// end (public_stream.rs `flush_held_tails`, at the last received offset it was fed).
    fn last_judged(&self) -> Option<&Frame> {
        self.frames.iter().rev().find(|f| f.unread.is_none())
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
            && self.last_judged().is_some_and(|f| f.offset == at)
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
        // BR-12.5: a B' part is located only by its block's verdict.
        if let Some(block) = self.reread.verdict(p) {
            return block.is_ok();
        }
        if p.received_offset.is_none() {
            return p.kind == "public.gap";
        }
        let gap = |p: &Part, at: u64, reason: &str| {
            p.kind == "public.gap"
                && p.activity.as_deref() == Some(reason)
                && p.native_item_id == format!("gap/{at}/{reason}")
        };
        // DC-S2C-FRAMES: the stream's end gap, at the number of frames the product had read, which is at most the
        // number its reader gives of the raw log.
        if p.activity.as_deref() == Some(UNFINISHED) {
            return p
                .received_offset
                .is_some_and(|at| at <= self.frames.len() as u64 && gap(p, at, UNFINISHED));
        }
        let Some(f) = p.received_offset.and_then(|at| self.at(at)) else {
            return false;
        };
        // A frame the normaliser was not fed locates only the product's gap for it (and a reduced one's).
        if let Some(reason) = f.unread {
            return gap(p, f.offset, reason) || (f.reduced && gap(p, f.offset, REDUCED));
        }
        // The reader's reasons are located only on their own kind of frame.
        if p.kind == "public.gap"
            && matches!(p.activity.as_deref(), Some(INVALID | UNREAD | REDUCED))
        {
            return f.reduced && gap(p, f.offset, REDUCED);
        }
        if p.native_item_id.starts_with("withheld/") {
            return self.withheld_holds(p, f);
        }
        if p.kind == "public.diagnostic" && p.activity.as_deref() == Some(UNRECOGNISED) {
            return self.unrecognised_holds(p, f);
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
    /// DC-S2C-HELD's extension (S2C2-F-UNRECOGNISED): the diagnostic of a display decision the product does not
    /// recognise, holding family only: `diagnostic/final_answer_display_unrecognised/<id>` on its own block (the id the
    /// product persists for that block key, judge.rs `persisted_block`), located at
    /// an agentMessage's `item/completed` (the completion frame), `<id>` that frame's item id or, when the id is no safe
    /// discriminant, the product's literal `(id not shown)`; complete, one part, with a body that names the family, the
    /// revision and `<id>` and carries no member value of the frame's `moderation` (HoH's own treatment `block`, which
    /// the body names, aside: the doc's 无类别拦截通知). That it comes with the same message's uncategorised
    /// `final_answer_blocked` notice, once, is judged over the attempt's parts (judge.rs `unrecognised_pairs`).
    /// LOW19-R-101, R-102: the body is the product's template exactly
    /// ([`unrecognised_reason`]: the family, the mapping's revision, `<id>` and the fixed tail around a non-empty
    /// reason clause), and a leaf of `moderation` (string, number or boolean; null skipped) must not appear in the
    /// reason clause, except the exact words `show`, `hide` and `block` (the product's own why names those paths).
    fn unrecognised_holds(&self, p: &Part, f: &Frame) -> bool {
        let Some(item) = f.names.as_deref() else {
            return false;
        };
        let named = Value::String(item.to_owned());
        let shown = tag(&named).unwrap_or(ID_NOT_SHOWN);
        let id = format!("diagnostic/{UNRECOGNISED}/{shown}");
        self.family == Family::CodexHeld
            && !f.suppressed
            && f.native_kind == "item/completed/agentMessage"
            && p.native_item_id == id
            && p.block_id == super::persisted_block(&p.attempt_id, &p.native_stream, &id)
            && p.part == 0
            && p.complete
            && unrecognised_reason(&p.text, shown)
                .is_some_and(|why| !leaks_member(&f.moderation_values, why))
    }
    /// DC-S2C-SEQ: the offsets, in raw order, of the frames of kind `kind` the product counts in the aggregated
    /// diagnostic `activity` (`diagnostic/<activity>/<kind>/first|summary/<count>`), by this table and the attempt's
    /// parts on the same stream: never a frame the dedup column suppresses; `public_stream_unsupported` every frame;
    /// `final_answer_held` (holding family) every agentMessage delta of a held message (one whose first frame opens it)
    /// before that message's own agentMessage `item/completed` that the guard passes; `unreviewed_native_shape` every
    /// frame the guard rejects (`guard`: [`guard_of`] the granted family) that carries no gap of a reused id (that check
    /// comes first); `private_or_unmapped_native_frame` every frame the guard reports only as unreviewed by its family,
    /// and every frame it passes that the table maps to nothing (no item, usage or activity), that registers no held
    /// message, and that carries no gap of an exceptional path; `final_answer_item_id_reused` (holding family) the
    /// offsets [`Self::reused_offsets`] returns for that kind (the forward scan, not a frame that only carries a
    /// gap). The summary check also requires the first diagnostic on that first offset and every gap of this kind
    /// to sit inside that set; a frame the state machine refuses is never
    /// `unreviewed_native_shape` (the reuse check comes before the guard); the other [`GAPPED`] activities the frames
    /// carrying their gap and their first entry's.
    pub fn counted(
        &self,
        activity: &str,
        kind: &str,
        parts: &[&Part],
        guard: &std::collections::BTreeMap<u64, Guard>,
    ) -> Vec<u64> {
        let verdict = |offset: u64| guard.get(&offset).copied();
        let gap_at = |offset: u64, reason: &str| {
            parts.iter().any(|g| {
                g.kind == "public.gap"
                    && g.received_offset == Some(offset)
                    && g.activity.as_deref() == Some(reason)
            })
        };
        let first = format!("diagnostic/{activity}/{kind}/first");
        let first_at = parts
            .iter()
            .find(|p| p.kind == "public.diagnostic" && p.native_item_id == first)
            .and_then(|p| p.received_offset);
        let held = self.family == Family::CodexHeld;
        // The frames the product's reuse check refuses (holding family only: no other family runs it).
        let reused = if held {
            self.reused_offsets(kind, guard)
        } else {
            Vec::new()
        };
        // Amendment 9 J10: the counted offsets are the scan's reuse positions, including a reuse
        // that owes no gap. summaries_hold compares the gap set with [`Self::expected_reuse_gaps`].
        if activity == ID_REUSED && held {
            return self
                .frames
                .iter()
                .filter(|f| f.native_kind == kind && reused.contains(&f.offset))
                .map(|f| f.offset)
                .collect();
        }
        let opened: BTreeSet<&str> = self
            .frames
            .iter()
            .filter_map(|f| f.opens.as_ref().map(|(id, _)| id.as_str()))
            .collect();
        let completed_at = |id: &str| {
            self.frames
                .iter()
                .find(|f| {
                    f.native_kind == "item/completed/agentMessage" && f.names.as_deref() == Some(id)
                })
                .map(|f| f.offset)
        };
        self.frames
            .iter()
            .filter(|f| !f.suppressed && f.native_kind == kind)
            .filter(|f| match activity {
                "public_stream_unsupported" => true,
                "final_answer_held" => {
                    held && kind == "item/agentMessage/delta"
                        && verdict(f.offset) == Some(Guard::Clean)
                        && f.names.as_deref().is_some_and(|id| {
                            opened.contains(id) && completed_at(id).is_none_or(|end| f.offset < end)
                        })
                }
                "private_or_unmapped_native_frame" => match verdict(f.offset) {
                    Some(Guard::Unprojected) => true,
                    Some(Guard::Unreviewed) | None => false,
                    Some(Guard::Clean) => {
                        f.items.is_empty()
                            && f.usage.is_none()
                            && f.activity.is_none()
                            && !(held && f.opens.is_some())
                            && !GAPPED.iter().any(|reason| gap_at(f.offset, reason))
                    }
                },
                UNREVIEWED => {
                    verdict(f.offset) == Some(Guard::Unreviewed)
                        && !gap_at(f.offset, ID_REUSED)
                        && !reused.contains(&f.offset)
                }
                gapped if GAPPED.contains(&gapped) => {
                    Some(f.offset) == first_at || gap_at(f.offset, gapped)
                }
                _ => false,
            })
            .map(|f| f.offset)
            .collect()
    }
    /// DC-S2BP-REUSE (`docs/m4-native-public-streams.md`, the item-id reuse paragraph): once an id's own
    /// item/completed has been processed, a later frame with that id is reuse, except an exact duplicate of an
    /// already-processed item/started or item/completed, which is a repeat and not a gap. An agentMessage on an id
    /// opened as another type, another type on an agentMessage id, and a withheld-phase item/started that restarts
    /// an unfinished streamed message are reuse too. This is a forward scan keyed by item id, plus the set of
    /// already-processed frames. It does not call hold.rs.
    ///
    /// Offsets of frames of `kind` the scan calls reuse, walked in raw order over every frame including ones
    /// the judge's dedup marks suppressed. The processed set records a digest only for a frame the scan maps, so
    /// two identical frames that were both refused are both counted; a duplicate of a mapped frame is not.
    /// The digest is this table's `dedup_key` (`method` + params), which is the preimage of the product's digest, so
    /// equality matches without rebuilding a frame value. State updates that the product applies only after a mapped
    /// return (the first agentMessage class, an unstarted delta, `item/completed` terminal, `turn/completed`
    /// withholding) are applied here the same way; the first two only for a frame the guard passes (`guard`), and an
    /// unstarted delta only when its `params.delta` is a string: the product records them in its codex mapping, which
    /// a guard-rejected frame never reaches (public_stream.rs `feed_mapped`, `codex`; LOW19-R-103). `hold::reuse` is not
    /// called: a reconstructed value is not the frame.
    fn reused_offsets(
        &self,
        kind: &str,
        guard: &std::collections::BTreeMap<u64, Guard>,
    ) -> Vec<u64> {
        let mut ids: std::collections::BTreeMap<String, HoldClass> =
            std::collections::BTreeMap::new();
        let mut processed: BTreeSet<String> = BTreeSet::new();
        let mut out = Vec::new();
        for f in &self.frames {
            if f.unread.is_some() {
                continue;
            }
            if f.native_kind == "turn/completed" {
                for hold in ids.values_mut() {
                    if matches!(hold, HoldClass::Held(_)) {
                        *hold = HoldClass::Done;
                    }
                }
                continue;
            }
            let Some(id) = f.names.as_deref() else {
                continue;
            };
            let started =
                f.native_kind == "item/started" || f.native_kind.starts_with("item/started/");
            let completed =
                f.native_kind == "item/completed" || f.native_kind.starts_with("item/completed/");
            let delta = f.native_kind == "item/agentMessage/delta";
            if !started && !completed && !delta {
                continue;
            }
            let message =
                delta || f.hold_class.is_some() || f.native_kind.ends_with("/agentMessage");
            let digest = (started || completed)
                .then(|| f.dedup_key.clone())
                .flatten();
            let verdict = match ids.get(id).copied() {
                Some(HoldClass::Completed)
                    if digest.as_ref().is_some_and(|d| processed.contains(d)) =>
                {
                    ReuseKind::Repeated
                }
                Some(HoldClass::Completed) => ReuseKind::Reused,
                Some(HoldClass::Other) if message => ReuseKind::Reused,
                Some(HoldClass::Other) if started => ReuseKind::Repeated,
                Some(HoldClass::Streamed | HoldClass::Held(_) | HoldClass::Done) if !message => {
                    ReuseKind::Reused
                }
                Some(HoldClass::Streamed) if started => {
                    if f.hold_class == Some(HoldClass::Streamed) {
                        ReuseKind::Repeated
                    } else {
                        ids.insert(id.to_owned(), HoldClass::Completed);
                        ReuseKind::Reused
                    }
                }
                Some(HoldClass::Held(_) | HoldClass::Done) if started => ReuseKind::Repeated,
                Some(_) => ReuseKind::Mapped,
                None => {
                    if started && !message {
                        ids.insert(id.to_owned(), HoldClass::Other);
                    }
                    ReuseKind::Mapped
                }
            };
            if let (ReuseKind::Mapped, Some(digest)) = (verdict, digest) {
                processed.insert(digest);
            }
            if verdict == ReuseKind::Reused && f.native_kind == kind {
                out.push(f.offset);
            }
            if verdict != ReuseKind::Mapped {
                continue;
            }
            let clean = guard.get(&f.offset) == Some(&Guard::Clean);
            if clean && started && message && !ids.contains_key(id) {
                ids.insert(
                    id.to_owned(),
                    f.hold_class.unwrap_or(HoldClass::Held("phase_missing")),
                );
            }
            if clean && delta && f.delta_text {
                ids.entry(id.to_owned())
                    .or_insert(HoldClass::Held("unstarted"));
            }
            if completed {
                ids.insert(id.to_owned(), HoldClass::Completed);
            }
        }
        out
    }
    /// Amendment 12 K1. Offsets that owe a `final_answer_item_id_reused` gap for `kind`.
    ///
    /// The docs sentence (docs/m4-native-public-streams.md, DC-S2BP-REUSE) requires one gap on
    /// the block the reuse would write, once per block, at the receive position when the id is
    /// not a safe discriminant (the same section, and S1-e: an id over 128 bytes or with a
    /// control character is not used to name the gap). [`Self::reuse_gap_exempt`] removes the
    /// documented exemptions. The persisted gap offsets must equal this set.
    pub fn expected_reuse_gaps(
        &self,
        kind: &str,
        parts: &[&Part],
        guard: &std::collections::BTreeMap<u64, Guard>,
    ) -> BTreeSet<u64> {
        if self.family != Family::CodexHeld {
            return BTreeSet::new();
        }
        self.reused_offsets(kind, guard)
            .into_iter()
            .filter(|&offset| {
                self.at(offset)
                    .is_some_and(|frame| !self.reuse_gap_exempt(frame, parts))
            })
            .collect()
    }
    /// Whether `f` owes no reuse gap. Restated from 92139d6db `reuse_gap_exempt` on the raw frame
    /// and the public parts only.
    ///
    /// (b) A kind that names no block writes no gap. docs/m4-native-public-streams.md: a reasoning
    /// item does not enter a public block, and the reuse sentence records the gap on the block
    /// the frame would write.
    /// (a) A block already tainted by an earlier gap writes none. The reuse sentence records the
    /// gap once per block; S1-e says a tainted block gets no second gap (`taint` returns empty).
    /// An earlier `final_answer_item_id_reused` or `streamed_answer_display_restricted` gap taints
    /// the block it names. An earlier `unreviewed_native_shape` gap taints a message block only
    /// (S1-e: `reject` taints the streamed blocks; a tool gap taints nothing). The gap names the
    /// block (`gap/<offset>/<reason>/<block>`, or a block under that name) or, when the id is not
    /// a safe discriminant, is the unnamed `gap/<offset>/<reason>` of the frame whose block it is.
    fn reuse_gap_exempt(&self, f: &Frame, parts: &[&Part]) -> bool {
        let Some(block) = reuse_block(f) else {
            return true;
        };
        parts.iter().any(|g| {
            let (Some(at), Some(reason)) = (g.received_offset, g.activity.as_deref()) else {
                return false;
            };
            let taints = match reason {
                ID_REUSED | RESTRICTED => true,
                UNREVIEWED => block.starts_with("message/"),
                _ => false,
            };
            if g.kind != "public.gap" || at >= f.offset || !taints {
                return false;
            }
            match g.native_item_id.strip_prefix(&format!("gap/{at}/{reason}")) {
                Some("") => self
                    .at(at)
                    .and_then(reuse_block)
                    .is_some_and(|named| under(&block, &named)),
                Some(rest) => rest
                    .strip_prefix('/')
                    .is_some_and(|named| under(&block, named)),
                None => false,
            }
        })
    }
    pub fn ended(&self, p: &Part) -> bool {
        // BR-12.5: a B' part ends with its block's verified completion.
        if let Some(block) = self.reread.verdict(p) {
            return block.is_ok();
        }
        if !self.identity_holds(p) {
            return false;
        }
        // The unrecognised decision's diagnostic is located at its message's completion: its native end.
        if p.kind == "public.diagnostic" && p.activity.as_deref() == Some(UNRECOGNISED) {
            return true;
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
        // BR-12.5: a B' part carries a text only when its block passed and the text lies in its verified text.
        if let Some(block) = self.reread.verdict(p) {
            return block.is_ok_and(|block| block.carries(p, text));
        }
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
/// The block a holding-family frame would write, read from the raw frame's kind and item id.
/// docs/m4-native-public-streams.md: an agentMessage is `message/<id>`, a tool item is
/// `tool/<id>`, a context compaction is `activity/<id>`. A reasoning item does not enter a
/// public block (the same doc: reasoning items stay out of public blocks), so it names none.
fn reuse_block(f: &Frame) -> Option<String> {
    let id = f.names.as_deref()?;
    if f.native_kind == "item/agentMessage/delta" {
        return Some(format!("message/{id}"));
    }
    let ty = f
        .native_kind
        .strip_prefix("item/started/")
        .or_else(|| f.native_kind.strip_prefix("item/completed/"))?;
    match ty {
        "agentMessage" | "agent_message" => Some(format!("message/{id}")),
        "commandExecution"
        | "command_execution"
        | "collabAgentToolCall"
        | "mcpToolCall"
        | "dynamicToolCall" => Some(format!("tool/{id}")),
        "contextCompaction" => Some(format!("activity/{id}")),
        _ => None,
    }
}
/// `block` is `key`, or it lies under `key` (`key/...`).
fn under(block: &str, key: &str) -> bool {
    block == key
        || block
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('/'))
}
/// S2C2-F-PHASE: the starting phase label of a message whose first frame is its agentMessage item/started, by the rule
/// of the product's reviewed `hold::class_of` (docs/m4-native-public-streams.md, the five labels): `commentary` and
/// `partial_answer` stream (no label); `final_answer`; no `phase` key `phase_missing`; `phase: null` `phase_null`; any
/// other value (a string outside the schema's enum, or another JSON type) `phase_unknown`.
fn phase_label(item: &Value) -> Option<&'static str> {
    match item.get("phase") {
        Some(Value::String(p)) if p == "commentary" || p == "partial_answer" => None,
        Some(Value::String(p)) if p == "final_answer" => Some("final_answer"),
        None => Some("phase_missing"),
        Some(Value::Null) => Some("phase_null"),
        Some(_) => Some("phase_unknown"),
    }
}
/// Every string, number and boolean leaf of `v` (null skipped). Numbers and bools use their JSON rendering.
fn leaf_values(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Number(n) => out.push(n.to_string()),
        Value::Bool(b) => out.push(b.to_string()),
        Value::Array(items) => items.iter().for_each(|i| leaf_values(i, out)),
        Value::Object(members) => members.values().for_each(|m| leaf_values(m, out)),
        Value::Null => {}
    }
}
/// The reason clause of an unrecognised decision's diagnostic `body` built by the product's template exactly
/// (public_stream.rs `publish_held`): `公开流 final_answer_display_unrecognised：族 codex-app-server-v2 rev <revision>；
/// 消息 <shown>；原因：<why>；按 block 处理，原文不公开（CR-054）`, the revision the holding family's reviewed keys'
/// `mapping_revision` (the table the product's admitted normaliser holds). `None` when the envelope differs or the
/// reason clause is empty.
fn unrecognised_reason<'a>(body: &'a str, shown: &str) -> Option<&'a str> {
    let revision = hoh_agents::compat::public::reviewed_keys(HELD_FAMILY)
        .ok()?
        .mapping_revision;
    let head =
        format!("公开流 {UNRECOGNISED}：族 {HELD_FAMILY} rev {revision}；消息 {shown}；原因：");
    body.strip_prefix(head.as_str())?
        .strip_suffix(UNRECOGNISED_TAIL)
        .filter(|why| !why.is_empty())
}
/// True when a moderation leaf other than the exact words `show`, `hide` and `block` appears in the reason clause
/// `why` (LOW19-R-101, R-102: the envelope around it is checked exactly, so nothing is scrubbed).
fn leaks_member(values: &[String], why: &str) -> bool {
    values.iter().any(|v| {
        !v.is_empty()
            && !matches!(v.as_str(), "show" | "hide" | "block")
            && why.contains(v.as_str())
    })
}
pub fn decimal(s: &str) -> Option<u64> {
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
fn frame(
    family: Family,
    v: &Value,
    offset: u64,
    pi_message: &mut Option<String>,
    claude_usage: Option<&Value>,
) -> Frame {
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
        unread: None,
        reduced: false,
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
        hold_class: None,
        delta_text: false,
        moderation_values: Vec::new(),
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
            out.usage = claude_usage.cloned();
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
                    if kind == "item/started" && ty == "agentMessage" {
                        let phase = phase_label(it);
                        out.opens = phase.map(|label| (native.into(), label));
                        out.hold_class = Some(match phase {
                            None => HoldClass::Streamed,
                            Some(label) => HoldClass::Held(label),
                        });
                    }
                    if done && ty == "agentMessage" {
                        leaf_values(&it["moderation"], &mut out.moderation_values);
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
                out.delta_text = v["params"]["delta"].is_string();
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
                usage["context_used"] =
                    json!(v["params"]["tokenUsage"]["last"]["totalTokens"].as_u64());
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
                let invalid_stop = matches!(m["stopReason"].as_str(), Some("aborted" | "error"));
                let context_used = if invalid_stop {
                    None
                } else {
                    m["usage"]["totalTokens"].as_u64().filter(|&n| n > 0)
                };
                out.usage = Some(
                    json!({"input_tokens":m["usage"]["input"].as_u64(), "output_tokens":m["usage"]["output"].as_u64(),
                    "total_tokens":m["usage"]["totalTokens"].as_u64(), "cost_usd":cost(&m["usage"]["cost"]["total"]), "context_used":context_used, "context_limit":null}),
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

#[cfg(test)]
mod ctxuse_tests {
    use super::super::{Part, raw_usage_holds};
    use super::*;

    /// T11S2D5-R-105 (f) / dc-ctxuse A4: the live judge's oracle derives expected `context_used`
    /// independently from raw frames. A product mapping that uses Codex `total.inputTokens` or
    /// ignores Claude's cache fields must be judged a mismatch, while the true occupancy holds.
    #[test]
    fn ctxuse_live_judge_derives_context_used_and_rejects_accounting_or_cacheless_mapping() {
        // 1. Codex app-server frame 13: total.inputTokens=397490, last.totalTokens=39714, window=258400.
        let codex_raw = format!(
            "{}\n",
            json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "th-judge",
                    "turnId": "turn-judge",
                    "tokenUsage": {
                        "total": {
                            "inputTokens": 397_490,
                            "outputTokens": 5_598,
                            "totalTokens": 403_088,
                            "cachedInputTokens": 0,
                            "reasoningOutputTokens": 0,
                            "cacheWriteInputTokens": 0
                        },
                        "last": {
                            "inputTokens": 39_045,
                            "outputTokens": 669,
                            "totalTokens": 39_714,
                            "cachedInputTokens": 37_099,
                            "reasoningOutputTokens": 7,
                            "cacheWriteInputTokens": 0
                        },
                        "modelContextWindow": 258_400
                    }
                }
            })
        );
        let codex_part = |usage: Value| {
            Part::of(
                1,
                "public.activity",
                &json!({
                    "native_stream": "codex-app-server",
                    "native_item_id": "usage/0",
                    "received_offset": 0,
                    "activity": "usage",
                    "usage": usage,
                }),
                String::new(),
            )
        };
        let codex_true = codex_part(json!({
            "input_tokens": 397_490,
            "output_tokens": 5_598,
            "total_tokens": 403_088,
            "cost_usd": null,
            "context_used": 39_714,
            "context_limit": 258_400,
        }));
        let codex_buggy_total = codex_part(json!({
            "input_tokens": 397_490,
            "output_tokens": 5_598,
            "total_tokens": 403_088,
            "cost_usd": null,
            "context_used": 397_490,
            "context_limit": 258_400,
        }));
        let codex_buggy_missing = codex_part(json!({
            "input_tokens": 397_490,
            "output_tokens": 5_598,
            "total_tokens": 403_088,
            "cost_usd": null,
            "context_limit": 258_400,
        }));
        assert_eq!(
            raw_usage_holds("codex-app-server-v2", codex_raw.as_bytes(), &[codex_true]),
            Ok(()),
            "judge must accept Codex context_used=39714 (last.totalTokens)"
        );
        assert!(
            raw_usage_holds(
                "codex-app-server-v2",
                codex_raw.as_bytes(),
                &[codex_buggy_total]
            )
            .is_err(),
            "judge must reject Codex context_used=397490 (total.inputTokens)"
        );
        assert!(
            raw_usage_holds(
                "codex-app-server-v2",
                codex_raw.as_bytes(),
                &[codex_buggy_missing]
            )
            .is_err(),
            "judge must reject Codex usage missing context_used"
        );

        // 2. Claude: init + main-loop step 1 (dup id) + sub-agent + main-loop step 2 (40606) + result (in=10).
        // J9: an attempt with no system/init is non-conformant before any sample is read. This lock is the
        // derivation, so the sample starts with a recorded init shape (string type, subtype, uuid, session_id).
        let claude_lines = [
            json!({
                "type": "system",
                "subtype": "init",
                "uuid": "u-jinit",
                "session_id": "sess-j"
            }),
            json!({
                "type": "assistant",
                "uuid": "u-j1",
                "session_id": "sess-j",
                "parent_tool_use_id": null,
                "message": {
                    "id": "msg_j1",
                    "model": "claude-opus-5-5",
                    "content": [{"type": "text", "text": "s1"}],
                    "usage": {
                        "input_tokens": 2,
                        "cache_creation_input_tokens": 20_905,
                        "cache_read_input_tokens": 12_001,
                        "output_tokens": 17
                    }
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "u-jsub",
                "session_id": "sess-j",
                "parent_tool_use_id": "toolu_sub",
                "message": {
                    "id": "msg_jsub",
                    "model": "claude-opus-5-5",
                    "content": [{"type": "text", "text": "sub"}],
                    "usage": {
                        "input_tokens": 500,
                        "cache_creation_input_tokens": 100_000,
                        "cache_read_input_tokens": 200_000,
                        "output_tokens": 50
                    }
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "u-j2",
                "session_id": "sess-j",
                "parent_tool_use_id": null,
                "message": {
                    "id": "msg_j2",
                    "model": "claude-opus-5-5",
                    "content": [{"type": "text", "text": "s2"}],
                    "usage": {
                        "input_tokens": 2,
                        "cache_creation_input_tokens": 1_337,
                        "cache_read_input_tokens": 39_267,
                        "output_tokens": 527
                    }
                }
            }),
            json!({
                "type": "result",
                "subtype": "success",
                "uuid": "u-jres",
                "session_id": "sess-j",
                "is_error": false,
                "usage": {
                    "input_tokens": 10,
                    "cache_creation_input_tokens": 28_603,
                    "cache_read_input_tokens": 156_300,
                    "output_tokens": 4_254
                },
                "total_cost_usd": 0.42,
                "modelUsage": {
                    "claude-opus-5-5": {
                        "canonicalModel": "claude-opus-5-5",
                        "contextWindow": 1_000_000
                    }
                }
            }),
        ];
        let claude_raw = claude_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        let claude_part = |usage: Value| {
            Part::of(
                1,
                "public.activity",
                &json!({
                    "native_stream": "claude",
                    "native_item_id": "u-jres",
                    "received_offset": 4,
                    "activity": "usage",
                    "usage": usage,
                }),
                String::new(),
            )
        };
        let claude_true = claude_part(json!({
            "input_tokens": 10,
            "output_tokens": 4_254,
            "total_tokens": null,
            "cost_usd": 0.42,
            "context_used": 40_606,
            "context_limit": 1_000_000,
        }));
        let claude_buggy_no_cache = claude_part(json!({
            "input_tokens": 10,
            "output_tokens": 4_254,
            "total_tokens": null,
            "cost_usd": 0.42,
            "context_used": 10,
            "context_limit": 1_000_000,
        }));
        let claude_buggy_missing = claude_part(json!({
            "input_tokens": 10,
            "output_tokens": 4_254,
            "total_tokens": null,
            "cost_usd": 0.42,
            "context_limit": 1_000_000,
        }));
        assert_eq!(
            raw_usage_holds(
                "claude-stream-json-v1",
                claude_raw.as_bytes(),
                &[claude_true]
            ),
            Ok(()),
            "judge must accept Claude context_used=40606 (latest main-loop input+cache_create+cache_read)"
        );
        assert!(
            raw_usage_holds(
                "claude-stream-json-v1",
                claude_raw.as_bytes(),
                &[claude_buggy_no_cache]
            )
            .is_err(),
            "judge must reject Claude mapping that ignored cache fields (context_used=10)"
        );
        assert!(
            raw_usage_holds(
                "claude-stream-json-v1",
                claude_raw.as_bytes(),
                &[claude_buggy_missing]
            )
            .is_err(),
            "judge must reject Claude usage missing context_used"
        );
    }

    fn claude_lines(lines: &[Value]) -> String {
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn claude_activity(offset: u64, item: &str, activity: &str, usage: Option<Value>) -> Part {
        let mut payload = json!({
            "native_stream": "claude",
            "native_item_id": item,
            "received_offset": offset,
            "activity": activity,
        });
        if let Some(usage) = usage {
            payload["usage"] = usage;
        }
        Part::of(1, "public.activity", &payload, String::new())
    }

    /// Judge-shaped usage. Hand numbers only: the caller passes the derived sample, not a product call.
    fn claude_usage(input: u64, output: u64, context_used: Option<u64>, limit: u64) -> Value {
        json!({
            "input_tokens": input,
            "output_tokens": output,
            "total_tokens": null,
            "cost_usd": null,
            "context_used": context_used,
            "context_limit": limit,
        })
    }

    fn refuses(raw: &str, wrong: Part) -> bool {
        raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[wrong]).is_err()
    }

    /// CTXUSE-R-101: A (2+3+35=40), compaction, A' same message id. Persisted 40 must be refused.
    /// The hand sample after the boundary is unknown. Limit stays 100.
    #[test]
    fn ctxuse_r101_judge_refuses_replayed_message_after_compact() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-j-init","session_id":"sess-j"}),
            json!({
                "type":"assistant","uuid":"u-j-a","session_id":"sess-j","parent_tool_use_id":null,
                "message":{"id":"msg-a","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":35,"output_tokens":1}}
            }),
            json!({"type":"system","subtype":"compact_boundary","uuid":"u-j-c","session_id":"sess-j"}),
            json!({
                "type":"assistant","uuid":"u-j-a2","session_id":"sess-j","parent_tool_use_id":null,
                "message":{"id":"msg-a","model":"claude-opus-5-5","content":[{"type":"text","text":"a2"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":35,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-j-r","session_id":"sess-j","is_error":false,
                "usage":{"input_tokens":9,"output_tokens":1},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let compact = claude_activity(2, "u-j-c", "compaction_completed", None);
        let wrong = claude_activity(4, "u-j-r", "usage", Some(claude_usage(9, 1, Some(40), 100)));
        let right = claude_activity(4, "u-j-r", "usage", Some(claude_usage(9, 1, None, 100)));
        assert!(
            raw_usage_holds(
                "claude-stream-json-v1",
                raw.as_bytes(),
                &[compact.clone(), wrong]
            )
            .is_err(),
            "judge must refuse persisted context_used 40 for a message id replayed after compact"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[compact, right]),
            Ok(()),
            "judge must accept context_used null for that replay"
        );
    }

    /// CTXUSE-R-101 / R-104: init session differs from the assistant. Persisted 40 must be refused.
    #[test]
    fn ctxuse_r101_judge_refuses_init_session_conflict() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-id-init","session_id":"sess-init"}),
            json!({
                "type":"assistant","uuid":"u-id-a","session_id":"sess-asst","parent_tool_use_id":null,
                "message":{"id":"msg-id","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":35,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-id-r","is_error":false,
                "usage":{"input_tokens":9,"output_tokens":1},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let wrong = claude_activity(
            2,
            "u-id-r",
            "usage",
            Some(claude_usage(9, 1, Some(40), 100)),
        );
        let right = claude_activity(2, "u-id-r", "usage", Some(claude_usage(9, 1, None, 100)));
        assert!(
            refuses(&raw, wrong),
            "judge must refuse persisted 40 when init sess-init conflicts with assistant sess-asst"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[right]),
            Ok(()),
            "judge must accept context_used null for that identity conflict"
        );
    }

    /// CTXUSE-R-101: current 140+10+0 = 150, window 100. A capped persisted 100 must be refused.
    #[test]
    fn ctxuse_r101_judge_refuses_capped_value() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-cap-init","session_id":"sess-cap"}),
            json!({
                "type":"assistant","uuid":"u-cap-a","session_id":"sess-cap","parent_tool_use_id":null,
                "message":{"id":"msg-cap","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":140,"cache_creation_input_tokens":10,"cache_read_input_tokens":0,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-cap-r","session_id":"sess-cap","is_error":false,
                "usage":{"input_tokens":230,"output_tokens":0},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let wrong = claude_activity(
            2,
            "u-cap-r",
            "usage",
            Some(claude_usage(230, 0, Some(100), 100)),
        );
        let right = claude_activity(
            2,
            "u-cap-r",
            "usage",
            Some(claude_usage(230, 0, Some(150), 100)),
        );
        assert!(
            refuses(&raw, wrong),
            "judge must refuse persisted context_used 100 when the hand sample is 150"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[right]),
            Ok(()),
            "judge must accept context_used 150 over window 100"
        );
    }

    /// CTXUSE-R-101: persisted context_used equal to the result's accounting input must be refused.
    /// Hand sample is 2+3+35 = 40. Accounting input is 230.
    #[test]
    fn ctxuse_r101_judge_refuses_accounting_value() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-ac-init","session_id":"sess-ac"}),
            json!({
                "type":"assistant","uuid":"u-ac-a","session_id":"sess-ac","parent_tool_use_id":null,
                "message":{"id":"msg-ac","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":35,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-ac-r","session_id":"sess-ac","is_error":false,
                "usage":{"input_tokens":230,"output_tokens":30},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let wrong = claude_activity(
            2,
            "u-ac-r",
            "usage",
            Some(claude_usage(230, 30, Some(230), 100)),
        );
        let right = claude_activity(
            2,
            "u-ac-r",
            "usage",
            Some(claude_usage(230, 30, Some(40), 100)),
        );
        assert!(
            refuses(&raw, wrong),
            "judge must refuse persisted context_used 230 (the accounting input)"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[right]),
            Ok(()),
            "judge must accept the hand sample 40"
        );
    }

    /// CTXUSE-R-101 / R-107: absent cache_read is not zero. Persisted 5 (2+3+0) must be refused.
    #[test]
    fn ctxuse_r101_judge_refuses_zero_filled_missing_cache_read() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-z-init","session_id":"sess-z"}),
            json!({
                "type":"assistant","uuid":"u-z-a","session_id":"sess-z","parent_tool_use_id":null,
                "message":{"id":"msg-z","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-z-r","session_id":"sess-z","is_error":false,
                "usage":{"input_tokens":9,"output_tokens":1},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let wrong = claude_activity(2, "u-z-r", "usage", Some(claude_usage(9, 1, Some(5), 100)));
        let right = claude_activity(2, "u-z-r", "usage", Some(claude_usage(9, 1, None, 100)));
        assert!(
            refuses(&raw, wrong),
            "judge must refuse zero-filled context_used 5 when cache_read is absent"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[right]),
            Ok(()),
            "judge must accept context_used null when cache_read is absent"
        );
    }

    /// CTXUSE-R-101 / R-107: a missing parent_tool_use_id key is not a main-loop sample.
    /// Persisted 40 (2+3+35) must be refused.
    #[test]
    fn ctxuse_r101_judge_refuses_missing_parent_key() {
        let raw = claude_lines(&[
            json!({"type":"system","subtype":"init","uuid":"u-p-init","session_id":"sess-p"}),
            json!({
                "type":"assistant","uuid":"u-p-a","session_id":"sess-p",
                "message":{"id":"msg-p","model":"claude-opus-5-5","content":[{"type":"text","text":"a"}],
                    "usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":35,"output_tokens":1}}
            }),
            json!({
                "type":"result","subtype":"success","uuid":"u-p-r","session_id":"sess-p","is_error":false,
                "usage":{"input_tokens":9,"output_tokens":1},
                "modelUsage":{"claude-opus-5-5":{"canonicalModel":"claude-opus-5-5","contextWindow":100}}
            }),
        ]);
        let wrong = claude_activity(2, "u-p-r", "usage", Some(claude_usage(9, 1, Some(40), 100)));
        let right = claude_activity(2, "u-p-r", "usage", Some(claude_usage(9, 1, None, 100)));
        assert!(
            refuses(&raw, wrong),
            "judge must refuse persisted 40 when parent_tool_use_id is absent"
        );
        assert_eq!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[right]),
            Ok(()),
            "judge must accept context_used null when parent_tool_use_id is absent"
        );
    }

    /// Hand-built persisted Claude usage matching the R-201 matrix accounting values
    /// (input=241, output=17, total=null, cost=0.625, limit=100).
    fn r201_usage(context_used: Option<u64>) -> Value {
        json!({
            "input_tokens": 241,
            "output_tokens": 17,
            "total_tokens": null,
            "cost_usd": 0.625,
            "context_used": context_used,
            "context_limit": 100,
        })
    }

    fn r201_init(sid: &str) -> Value {
        json!({"type":"system","subtype":"init","uuid":"start","session_id":sid,"model":"init-model"})
    }

    fn r201_compact() -> Value {
        json!({"type":"system","subtype":"compact_boundary","uuid":"boundary","session_id":"s"})
    }

    fn r201_assistant(uuid: &str, id: &str, sid: &str, cache_read: u64) -> Value {
        json!({
            "type":"assistant","uuid":uuid,"parent_tool_use_id":null,"session_id":sid,
            "message":{
                "id":id,"model":"claude-opus-5-5","content":[{"type":"text","text":"m"}],
                "usage":{
                    "input_tokens":7,
                    "cache_creation_input_tokens":11,
                    "cache_read_input_tokens":cache_read,
                    "output_tokens":2
                }
            }
        })
    }

    fn r201_result(sid: Option<&str>) -> Value {
        let mut v = json!({
            "type":"result","subtype":"success","is_error":false,"uuid":"end",
            "usage":{"input_tokens":241,"output_tokens":17},
            "total_cost_usd":0.625,
            "modelUsage":{"claude-opus-5-5":{"contextWindow":100}}
        });
        if let Some(sid) = sid {
            v["session_id"] = json!(sid);
        }
        v
    }

    fn r201_parts(
        boundary: Option<u64>,
        result_offset: u64,
        context_used: Option<u64>,
    ) -> Vec<Part> {
        let mut parts = Vec::new();
        if let Some(at) = boundary {
            parts.push(claude_activity(
                at,
                "boundary",
                "compaction_completed",
                None,
            ));
        }
        parts.push(claude_activity(
            result_offset,
            "end",
            "usage",
            Some(r201_usage(context_used)),
        ));
        parts
    }

    fn assert_r201_pair(
        label: &str,
        frames: &[Value],
        boundary: Option<u64>,
        expected: Option<u64>,
        wrong: Option<u64>,
    ) {
        let raw = claude_lines(frames);
        let at = (frames.len() - 1) as u64;
        let good = raw_usage_holds(
            "claude-stream-json-v1",
            raw.as_bytes(),
            &r201_parts(boundary, at, expected),
        );
        assert_eq!(
            good,
            Ok(()),
            "{label}: judge must accept hand-derived context_used={expected:?}"
        );
        let bad = raw_usage_holds(
            "claude-stream-json-v1",
            raw.as_bytes(),
            &r201_parts(boundary, at, wrong),
        );
        assert!(
            bad.as_ref()
                .is_err_and(|err| err.contains("raw_usage_mismatch")),
            "{label}: judge must refuse wrong context_used={wrong:?} with raw_usage_mismatch, got {bad:?}"
        );
    }

    /// CTXUSE-R-201 table (hand derivations):
    /// - Normal call X: 7 + 11 + 23 = 41 (limit 100); result accounting input 241 refused,
    ///   dropped cache_creation (7 + 23 = 30) refused.
    /// - Over-window O: 7 + 11 + 157 = 175 (limit 100); capped 100 refused.
    /// - Replayed complete X after compact_boundary: unknown (None); replayed 41 refused.
    /// - Init/assistant session conflict (init="s", X="t", result absent or "t"; two inits "s"/"t"):
    ///   unknown (None); 41 refused.
    /// - Missing cache_read on X (7 + 11): unknown (None); zero-filled 18 refused.
    #[test]
    fn ctxuse_r201_judge_table_refuses_accounting_cacheless_cap_replay_and_conflict() {
        let init = r201_init("s");
        let cb = r201_compact();
        let x1 = r201_assistant("a1", "X", "s", 23); // 7 + 11 + 23 = 41
        let x2 = r201_assistant("a2", "X", "s", 23);
        let over = r201_assistant("ao", "O", "s", 157); // 7 + 11 + 157 = 175
        let end_s = r201_result(Some("s"));
        let end_none = r201_result(None);
        let end_t = r201_result(Some("t"));

        assert_r201_pair(
            "r201_accounting_241",
            &[init.clone(), x1.clone(), end_s.clone()],
            None,
            Some(41),
            Some(241),
        );
        assert_r201_pair(
            "r201_missing_cache_write_30",
            &[init.clone(), x1.clone(), end_s.clone()],
            None,
            Some(41),
            Some(30),
        );
        assert_r201_pair(
            "r201_capped_100",
            &[init.clone(), over, end_s.clone()],
            None,
            Some(175),
            Some(100),
        );
        assert_r201_pair(
            "r201_replayed_old_41",
            &[init.clone(), x1.clone(), cb, x2, end_s.clone()],
            Some(2),
            None,
            Some(41),
        );
        assert_r201_pair(
            "r201_init_assistant_conflict_no_result_sid",
            &[init.clone(), r201_assistant("af", "X", "t", 23), end_none],
            None,
            None,
            Some(41),
        );
        assert_r201_pair(
            "r201_init_assistant_conflict_result_matches_foreign",
            &[init.clone(), r201_assistant("af2", "X", "t", 23), end_t],
            None,
            None,
            Some(41),
        );
        let mut init_t = r201_init("t");
        init_t["uuid"] = json!("start-2");
        assert_r201_pair(
            "r201_two_conflicting_inits",
            &[init.clone(), init_t, x1.clone(), end_s.clone()],
            None,
            None,
            Some(41),
        );
        let mut no_read = x1;
        no_read["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("cache_read_input_tokens");
        assert_r201_pair(
            "r201_missing_cache_read_18",
            &[init, no_read, end_s],
            None,
            None,
            Some(18),
        );
    }

    /// Amendment 5 E1 (R-200, R-201):
    /// Case 1: incomplete X (missing input_tokens, or missing entire usage) -> compaction -> X' (7+11+23=41).
    /// Hand derivation: X is a main-loop block (parent_tool_use_id=null) and registers ("s", "X") at first
    /// appearance before usage is inspected. Compaction clears current only and retains seen keys.
    /// Post-boundary X' carries already-seen ("s", "X") and cannot become the current sample -> unknown (None);
    /// persisted 41 must be refused.
    #[test]
    fn ctxuse_r201_e1_incomplete_x_compaction_x_replay_is_unknown() {
        let init = r201_init("s");
        let cb = r201_compact();
        let x_full = r201_assistant("a2", "X", "s", 23); // 7 + 11 + 23 = 41
        let end_s = r201_result(Some("s"));

        let mut x_no_input = r201_assistant("a1", "X", "s", 23);
        x_no_input["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("input_tokens");
        assert_r201_pair(
            "e1_incomplete_x_no_input_then_compact_then_x",
            &[
                init.clone(),
                x_no_input,
                cb.clone(),
                x_full.clone(),
                end_s.clone(),
            ],
            Some(2),
            None,
            Some(41),
        );

        let mut x_no_usage = r201_assistant("a1u", "X", "s", 23);
        x_no_usage["message"]
            .as_object_mut()
            .expect("message obj")
            .remove("usage");
        assert_r201_pair(
            "e1_incomplete_x_no_usage_then_compact_then_x",
            &[init, x_no_usage, cb, x_full, end_s],
            Some(2),
            None,
            Some(41),
        );
    }

    /// Amendment 5 E1 (R-200, R-201):
    /// Case 2: incomplete X (missing input_tokens) -> compaction -> Y (7+11+55=73) -> X' (7+11+23=41).
    /// Hand derivation: ("s", "X") is registered before compaction. Post-boundary Y registers ("s", "Y")
    /// with 7 + 11 + 55 = 73. Subsequent X' has already-seen ("s", "X") and does not overwrite Y -> 73;
    /// persisted 41 must be refused.
    #[test]
    fn ctxuse_r201_e1_incomplete_x_compaction_y_then_x_replay_is_73() {
        let init = r201_init("s");
        let cb = r201_compact();
        let mut x_no_input = r201_assistant("a1", "X", "s", 23);
        x_no_input["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("input_tokens");
        let y = r201_assistant("b1", "Y", "s", 55); // 7 + 11 + 55 = 73
        let x_replay = r201_assistant("a2", "X", "s", 23); // 7 + 11 + 23 = 41
        let end_s = r201_result(Some("s"));

        assert_r201_pair(
            "e1_incomplete_x_compact_y_x_replay",
            &[init, x_no_input, cb, y, x_replay, end_s],
            Some(2),
            Some(73),
            Some(41),
        );
    }

    /// Amendment 5 E1 (R-203, R-201):
    /// Case 3: foreign-session X ("t", 7+11+55=73) -> own-session X ("s", 7+11+23=41), both without
    /// and across a compaction boundary.
    /// Hand derivation: foreign X registers under ("t", "X"), never ("s", "X"). Own X is the first
    /// appearance of ("s", "X") in established session "s" with 7 + 11 + 23 = 41 -> 41;
    /// persisted unknown (None) and foreign 73 must be refused.
    #[test]
    fn ctxuse_r201_e1_foreign_session_x_then_own_x_is_41() {
        let init = r201_init("s");
        let cb = r201_compact();
        let x_foreign = r201_assistant("af", "X", "t", 55); // 7 + 11 + 55 = 73 in foreign session "t"
        let x_own = r201_assistant("ao", "X", "s", 23); // 7 + 11 + 23 = 41 in own session "s"
        let end_s = r201_result(Some("s"));

        assert_r201_pair(
            "e1_foreign_x_then_own_x_refuses_none",
            &[
                init.clone(),
                x_foreign.clone(),
                x_own.clone(),
                end_s.clone(),
            ],
            None,
            Some(41),
            None,
        );
        assert_r201_pair(
            "e1_foreign_x_then_own_x_refuses_foreign_73",
            &[
                init.clone(),
                x_foreign.clone(),
                x_own.clone(),
                end_s.clone(),
            ],
            None,
            Some(41),
            Some(73),
        );
        assert_r201_pair(
            "e1_foreign_x_compact_own_x",
            &[init, x_foreign, cb, x_own, end_s],
            Some(2),
            Some(41),
            None,
        );
    }

    /// Amendment 5 E1 (R-205, R-201):
    /// Case 4: known Y (7+11+46=64) then a newer main-loop message X missing a cache field (or
    /// overflowing u64, or lacking message.id, or conflicting session "q").
    /// Hand derivation: the newest main-loop call decides; when its first block lacks a required field,
    /// overflows, has no message id, or conflicts on session, current context becomes unknown (None),
    /// and older 64 never stands in for it -> unknown (None); persisted 64 must be refused.
    #[test]
    fn ctxuse_r201_e1_64_then_new_message_missing_cache_overflow_noid_or_foreign_is_unknown() {
        let init = r201_init("s");
        let y64 = r201_assistant("y0", "Y", "s", 46); // 7 + 11 + 46 = 64
        let end_s = r201_result(Some("s"));

        let mut x_no_cache_read = r201_assistant("x0", "X", "s", 13);
        x_no_cache_read["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("cache_read_input_tokens");
        assert_r201_pair(
            "e1_64_then_missing_cache_read",
            &[init.clone(), y64.clone(), x_no_cache_read, end_s.clone()],
            None,
            None,
            Some(64),
        );

        let x_overflow = r201_assistant("xo", "X", "s", u64::MAX);
        assert_r201_pair(
            "e1_64_then_overflow",
            &[init.clone(), y64.clone(), x_overflow, end_s.clone()],
            None,
            None,
            Some(64),
        );

        let mut x_no_id = r201_assistant("xn", "X", "s", 13);
        x_no_id["message"]
            .as_object_mut()
            .expect("message obj")
            .remove("id");
        assert_r201_pair(
            "e1_64_then_missing_message_id",
            &[init.clone(), y64.clone(), x_no_id, end_s.clone()],
            None,
            None,
            Some(64),
        );

        let x_foreign = r201_assistant("xq", "X", "q", 13); // 7 + 11 + 13 = 31 in foreign session "q"
        assert_r201_pair(
            "e1_64_then_foreign_session_conflict",
            &[init, y64, x_foreign, end_s],
            None,
            None,
            Some(64),
        );
    }

    /// Amendment 5 E1 (R-205, R-201):
    /// Case 5: first block of X missing input_tokens (or cache_read_input_tokens), then a complete
    /// second block of the same message X (7+11+23=41).
    /// Hand derivation: ("s", "X") is registered at its first block before usage is inspected;
    /// first appearance decides and a later block of the same message never repairs it -> unknown (None);
    /// persisted 41 must be refused.
    #[test]
    fn ctxuse_r201_e1_first_block_missing_input_then_complete_block_is_unknown() {
        let init = r201_init("s");
        let x_complete = r201_assistant("a2", "X", "s", 23); // 7 + 11 + 23 = 41
        let end_s = r201_result(Some("s"));

        let mut x_no_input = r201_assistant("a1", "X", "s", 23);
        x_no_input["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("input_tokens");
        assert_r201_pair(
            "e1_first_missing_input_then_complete",
            &[init.clone(), x_no_input, x_complete.clone(), end_s.clone()],
            None,
            None,
            Some(41),
        );

        let mut x_no_read = r201_assistant("a1r", "X", "s", 23);
        x_no_read["message"]["usage"]
            .as_object_mut()
            .expect("usage obj")
            .remove("cache_read_input_tokens");
        assert_r201_pair(
            "e1_first_missing_cache_read_then_complete",
            &[init, x_no_read, x_complete, end_s],
            None,
            None,
            Some(41),
        );
    }

    /// Amendment 9 J9 retargets Amendment 5 E2. A non-string session_id is outside G: recorded
    /// init and assistant session ids are strings (`success/stdout.jsonl:1` and `:2`). The judge
    /// returns non-conformant for every value, including the old unknown hand.
    #[test]
    fn ctxuse_r201_malformed_session_id_type_is_unknown() {
        let x = r201_assistant("a1", "X", "s", 13); // 7 + 11 + 13 = 31
        let end_s = r201_result(Some("s"));

        let mut bad_init = r201_init("s");
        bad_init["session_id"] = json!(123);
        let mut bad_asst = x.clone();
        bad_asst["session_id"] = Value::Null;
        let rows = [
            (
                "e2_malformed_init_session_id",
                vec![bad_init, x, end_s.clone()],
                "system/init",
                1u64,
            ),
            (
                "e2_illtyped_assistant_session_id",
                vec![r201_init("s"), bad_asst, end_s.clone()],
                "assistant",
                2u64,
            ),
        ];
        for (label, frames, kind, line) in rows {
            let raw = claude_lines(&frames);
            let at = (frames.len() - 1) as u64;
            let needle = format!("non-conformant {kind}, {line}");
            for used in [None, Some(31)] {
                let got = raw_usage_holds(
                    "claude-stream-json-v1",
                    raw.as_bytes(),
                    &r201_parts(None, at, used),
                );
                assert!(
                    got.as_ref().is_err_and(|err| err.contains(&needle)),
                    "{label}: value {used:?} must be {needle}, got {got:?}"
                );
            }
        }
    }

    /// Amendment 5 E3: a missing judge input is a refusal, never a pass-through.
    #[test]
    fn ctxuse_e3_judge_refuses_missing_inputs() {
        let usage_part = claude_activity(0, "end", "usage", Some(r201_usage(Some(41))));
        assert!(
            raw_usage_holds(
                "claude-stream-json-v1",
                b"",
                std::slice::from_ref(&usage_part)
            )
            .is_err(),
            "empty raw input must be refused"
        );
        assert!(
            raw_usage_holds("unknown-family", b"{}\n", std::slice::from_ref(&usage_part)).is_err(),
            "unknown family must be refused"
        );
        let no_offset = Part::of(
            1,
            "public.activity",
            &json!({
                "native_stream": "claude",
                "native_item_id": "end",
                "activity": "usage",
                "usage": r201_usage(Some(41)),
            }),
            String::new(),
        );
        let raw = claude_lines(&[
            r201_init("s"),
            r201_assistant("a1", "X", "s", 23),
            r201_result(Some("s")),
        ]);
        assert!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[no_offset]).is_err(),
            "missing received_offset must be refused"
        );
        let no_usage_payload = claude_activity(2, "end", "usage", None);
        assert!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[no_usage_payload]).is_err(),
            "missing persisted usage payload on result must be refused"
        );
        let oob_part = claude_activity(99, "end", "usage", Some(r201_usage(Some(41))));
        assert!(
            raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &[oob_part]).is_err(),
            "out-of-bounds offset must be refused"
        );
    }

    /// Amendment 5 E3 source-text pin: the independent Claude context judge module imports
    /// nothing from hoh_agents (neither public_stream nor compat), uses no reviewed_keys table,
    /// and contains no ok()/is_none_or pass-through; judge.rs and native.rs likewise import
    /// nothing from hoh_agents::public_stream and native.rs Log::new uses no reviewed_keys.
    #[test]
    fn ctxuse_e3_judge_module_imports_no_hoh_agents_public_stream_or_compat() {
        let judge_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/public_streams_live/judge");
        let claude_ctx_path = judge_dir.join("claude_context.rs");
        let claude_ctx_src = std::fs::read_to_string(&claude_ctx_path).unwrap_or_else(|e| {
            panic!(
                "missing independent Claude context judge module {}: {e}",
                claude_ctx_path.display()
            )
        });
        let code_lines = |src: &str| -> String {
            src.lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let claude_code = code_lines(&claude_ctx_src);
        for forbidden in [
            "hoh_agents",
            "public_stream",
            "compat",
            "reviewed_keys",
            ".ok()",
            "is_none_or",
        ] {
            assert!(
                !claude_code.contains(forbidden),
                "claude_context.rs must not reference `{forbidden}`"
            );
        }

        let judge_rs = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/public_streams_live/judge.rs"),
        )
        .expect("read judge.rs");
        let judge_code = code_lines(&judge_rs);
        for forbidden in [
            "hoh_agents::public_stream",
            "hoh_agents::compat",
            "reviewed_keys",
        ] {
            assert!(
                !judge_code.contains(forbidden),
                "judge.rs must not reference `{forbidden}`"
            );
        }

        let native_rs =
            std::fs::read_to_string(judge_dir.join("native.rs")).expect("read judge/native.rs");
        let prod_section = native_rs
            .split("#[cfg(test)]")
            .next()
            .expect("native.rs production section");
        let native_code = code_lines(prod_section);
        for forbidden in [
            "hoh_agents::public_stream",
            "reviewed_keys(\"claude-stream-json-v1\")",
            "claude_keys",
            "claude_pick",
            "claude_sum",
            "claude_conflict",
        ] {
            assert!(
                !native_code.contains(forbidden),
                "judge/native.rs must not reference `{forbidden}`"
            );
        }
    }

    fn j8_held_log(lines: &[Value]) -> Log {
        let raw = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        Log::new(Family::CodexHeld, raw.as_bytes())
    }

    fn j8_clean(n: u64) -> BTreeMap<u64, Guard> {
        (0..n).map(|offset| (offset, Guard::Clean)).collect()
    }

    fn j8_started(id: &str, ty: &str, marker: &str) -> Value {
        json!({
            "method": "item/started",
            "params": {
                "threadId": "t",
                "turnId": "r",
                "item": {
                    "id": id,
                    "type": ty,
                    "phase": "final_answer",
                    "marker": marker
                }
            }
        })
    }

    fn j8_completed(id: &str) -> Value {
        json!({
            "method": "item/completed",
            "params": {
                "threadId": "t",
                "turnId": "r",
                "item": { "id": id, "type": "agentMessage", "phase": "final_answer" }
            }
        })
    }

    /// Amendment 8 J8 hand positions (docs/m4-native-public-streams.md, after an id's own
    /// item/completed). Offset 0 opens agentMessage `m`, offset 1 completes it, offset 2 starts
    /// the same id again with a different marker so it is not an exact duplicate.
    /// Hand: the only `item/started/agentMessage` reuse is offset 2.
    #[test]
    fn ctxuse_j8_reuse_position_after_completed_is_offset_2() {
        let frames = [
            j8_started("m", "agentMessage", "a"),
            j8_completed("m"),
            j8_started("m", "agentMessage", "b"),
        ];
        let log = j8_held_log(&frames);
        assert_eq!(
            log.reused_offsets("item/started/agentMessage", &j8_clean(3)),
            vec![2],
            "hand reuse position of the later item/started is 2"
        );
    }

    /// Amendment 8 J8: an exact repeat of item/started before completion is dropped, not diagnosed.
    /// Hand: reuse count of `item/started/agentMessage` is 0.
    #[test]
    fn ctxuse_j8_identical_item_started_before_complete_is_not_reuse() {
        let started = j8_started("m", "agentMessage", "same");
        let log = j8_held_log(&[started.clone(), started]);
        let got = log.reused_offsets("item/started/agentMessage", &j8_clean(2));
        assert!(
            got.is_empty(),
            "hand reuse count of an identical item/started is 0, got {got:?}"
        );
    }

    /// Amendment 8 J8: item/started commandExecution, then item/started agentMessage on the same id.
    /// Hand: offset 1 is a reuse of kind `item/started/agentMessage`.
    #[test]
    fn ctxuse_j8_command_then_agent_message_reuses_offset_1() {
        let frames = [
            j8_started("m", "commandExecution", "tool"),
            j8_started("m", "agentMessage", "msg"),
        ];
        let log = j8_held_log(&frames);
        assert_eq!(
            log.reused_offsets("item/started/agentMessage", &j8_clean(2)),
            vec![1],
            "hand reuse position of the agentMessage start is 1"
        );
    }

    /// CTXUSE-R-406 / Amendment 9 J10. Reuse positions are the reviewer's hand from extra.log:
    /// A starts at 0 and completes at 2, 1 is B's first frame, 3 and 5 repeat A's start and
    /// complete, 4 and 6 are different reasoning starts on the completed id A, 7 is C's first
    /// frame. Hand reuse of `item/started/reasoning` is [4, 6]: first 4, last 6, count 2.
    /// A claimed gap at 7 is not a reuse. docs/m4-native-public-streams.md (DC-S2BP-REUSE):
    /// once an id's own item/completed has been processed, a later non-verbatim frame with that
    /// id is reuse; an exact duplicate of an already-processed item/started or item/completed
    /// is a repeat, not a gap.
    #[test]
    fn ctxuse_r406_j10_reuse_compares_first_last_count_and_gap_set() {
        use super::super::{parts_locate_frames_by, seq_follows_raw_order_by};
        let started = json!({
            "method": "item/started",
            "params": {
                "threadId": "t",
                "turnId": "r",
                "item": {"id": "A", "type": "agentMessage", "phase": "final_answer", "text": ""}
            }
        });
        let done = json!({
            "method": "item/completed",
            "params": {
                "threadId": "t",
                "turnId": "r",
                "item": {"id": "A", "type": "agentMessage", "phase": "final_answer", "text": "done"}
            }
        });
        let reason = |id: &str, text: &str| {
            json!({
                "method": "item/started",
                "params": {
                    "threadId": "t",
                    "turnId": "r",
                    "item": {"id": id, "type": "reasoning", "summary": [text], "content": []}
                }
            })
        };
        let frames = [
            started.clone(),
            reason("B", "new"),
            done.clone(),
            started,
            reason("A", "one"),
            done,
            reason("A", "two"),
            reason("C", "new"),
        ];
        let raw = frames
            .iter()
            .map(|frame| format!("{frame}\n"))
            .collect::<String>();
        let granted = ["codex-app-server-v2"];
        let block = "D/public/codex-app-server/diagnostic/final_answer_item_id_reused/item/started/reasoning";
        let diag = |seq: u64, offset: u64, suffix: &str| {
            Part::of(
                seq,
                "public.diagnostic",
                &json!({
                    "attempt_id": "D",
                    "native_stream": "codex-app-server",
                    "block_id": block,
                    "native_item_id": format!(
                        "diagnostic/final_answer_item_id_reused/item/started/reasoning/{suffix}"
                    ),
                    "received_offset": offset,
                    "activity": "final_answer_item_id_reused",
                }),
                String::new(),
            )
        };
        let gap = |offset: u64| {
            Part::of(
                2,
                "public.gap",
                &json!({
                    "attempt_id": "D",
                    "native_stream": "codex-app-server",
                    "received_offset": offset,
                    "activity": "final_answer_item_id_reused",
                    "native_item_id": format!("gap/{offset}/final_answer_item_id_reused"),
                }),
                String::new(),
            )
        };
        let mut bad = Vec::new();
        struct ReuseRow {
            tag: &'static str,
            first: u64,
            last: u64,
            suffix: &'static str,
            extra: Option<u64>,
            accept: bool,
        }
        let rows = [
            ReuseRow {
                tag: "good",
                first: 4,
                last: 6,
                suffix: "summary/2",
                extra: None,
                accept: true,
            },
            ReuseRow {
                tag: "wrong_count",
                first: 4,
                last: 6,
                suffix: "summary/3",
                extra: None,
                accept: false,
            },
            ReuseRow {
                tag: "wrong_last",
                first: 4,
                last: 4,
                suffix: "summary/2",
                extra: None,
                accept: false,
            },
            ReuseRow {
                tag: "wrong_first",
                first: 1,
                last: 6,
                suffix: "summary/2",
                extra: None,
                accept: false,
            },
            ReuseRow {
                tag: "spurious_gap",
                first: 4,
                last: 7,
                suffix: "summary/3",
                extra: Some(7),
                accept: false,
            },
            // first/last/count are the hand triple, plus a gap that is not a reuse.
            ReuseRow {
                tag: "gap_beside_hand",
                first: 4,
                last: 6,
                suffix: "summary/2",
                extra: Some(7),
                accept: false,
            },
        ];
        for ReuseRow {
            tag,
            first,
            last,
            suffix,
            extra,
            accept,
        } in rows
        {
            let mut parts = vec![diag(1, first, "first")];
            if let Some(offset) = extra {
                parts.push(gap(offset));
            }
            parts.push(diag(3, last, suffix));
            let identity = parts_locate_frames_by(&parts, &granted, |_| raw.as_bytes());
            let order = seq_follows_raw_order_by(&parts, &granted, |_| raw.as_bytes());
            let got = identity.is_ok() && order.is_ok();
            if got != accept {
                bad.push(format!(
                    "{tag} first={first} last={last} gap={extra:?} want={accept} identity={identity:?} order={order:?}"
                ));
            }
        }
        assert!(
            bad.is_empty(),
            "reuse decisions (extra.log [4, 6]):\n{}",
            bad.join("\n")
        );
    }
}
