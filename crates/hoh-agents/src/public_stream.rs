//! Native public-field normalization. Sources are pinned in docs/m4-native-public-streams.md. What a product channel may
//! publish is decided once, at the compat boundary ([`crate::compat::admission`], docs/adr/ADR-043.md decision 1): a
//! normaliser maps native frames only while its channel's authorization is granted for its own transport; otherwise
//! every frame becomes the aggregated `public_stream_unsupported` diagnostic. No version string is compared here.
//! A mapping normaliser checks every frame against its family's reviewed keys before projection (decisions 2 and 4): a
//! shape outside the review is diagnosed and its blocks get a gap, never a complete part.
use crate::compat::Transport;
use crate::compat::admission::{Admission, Authorization};
use crate::compat::public::keys;
use hoh_core::kinds::ProducedEventKind;
use hoh_core::public_output::{NativeHit, PublicKind, PublicPart, PublicUsage, Row};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Claude,
    CodexAppServer,
    CodexExec,
    Pi,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::CodexAppServer => "codex-app-server",
            Self::CodexExec => "codex-exec",
            Self::Pi => "pi",
        }
    }
    /// The native transport of the mode.
    pub fn transport(self) -> Transport {
        match self {
            Self::Claude => Transport::StreamJson,
            Self::CodexAppServer => Transport::AppServer,
            Self::CodexExec => Transport::Exec,
            Self::Pi => Transport::Rpc,
        }
    }
}

/// The activity of the diagnostic a normaliser whose channel is not admitted gives for every native frame.
pub const UNSUPPORTED: &str = "public_stream_unsupported";
/// The activity of the diagnostic, and the reason of the gaps, of a frame its family's reviewed keys report (a key
/// outside the reviewed set, another type, an unreviewed variant, a missing required member: docs/adr/ADR-043.md
/// decision 4): nothing of the frame is projected.
pub const UNREVIEWED: &str = "unreviewed_native_shape";
/// The reason of the gap of a tool end whose output is unavailable: a Pi tool end whose full output could not be saved
/// (`result.details.fullOutputError`), an App Server command completed without its `aggregatedOutput` (absent or null):
/// its visible text is no complete result (docs/adr/ADR-043.md decision 4).
pub const OUTPUT_UNAVAILABLE: &str = "native_tool_output_unavailable";
/// Maximum time and raw byte size for coalescing consecutive streaming text deltas (CR-028 §2.2).
pub const COALESCE_WINDOW: Duration = Duration::from_millis(50);
// Wake with room for Tokio's timer granularity and executor delay (ADR-042 W2).
const COALESCE_TIMER: Duration = Duration::from_millis(40);
pub const COALESCE_BYTES: usize = 16 << 10;
/// The trailing bytes of an unterminated line that are never published before the line ends (M4T09R-400): a byte is
/// published early only once this many keyword-free bytes follow it on its line.
pub const WITHHELD_WINDOW: usize = 16 << 10;

/// One streamed block (DC-M4T09b): nothing after the block's last newline is published until the newline arrives or
/// the block ends, except that an unterminated line holding [`COALESCE_BYTES`] more than [`WITHHELD_WINDOW`] publishes
/// its bytes older than the window (M4T09R-400). Every keyword check sees the whole withheld window, so a byte is
/// published unredacted before its line ends only if no keyword ends within the window after it. Only the
/// unterminated tail (under the cap plus the window plus one push) and the received length and digest (for the final
/// snapshot's prefix check) are kept, never the block's whole text (M4T09R-302).
#[derive(Default)]
struct TextStreamState {
    tail: String,
    /// The current line's start was published before its end.
    line_published: bool,
    /// The current line was redacted before its end: its remaining bytes are suppressed up to its newline.
    line_redacted: bool,
    received_len: usize,
    received_digest: sha2::Sha256,
    pub_offset: u64,
}
impl std::fmt::Debug for TextStreamState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextStreamState")
            .field("tail_len", &self.tail.len())
            .field("line_published", &self.line_published)
            .field("line_redacted", &self.line_redacted)
            .field("received_len", &self.received_len)
            .field("pub_offset", &self.pub_offset)
            .finish()
    }
}
impl TextStreamState {
    fn received(&mut self, raw: &str) {
        use sha2::Digest as _;
        self.received_len += raw.len();
        self.received_digest.update(raw.as_bytes());
    }
    /// The part of `text` after what this block already received, if `text` extends it; else `None`.
    fn after_received<'a>(&self, text: &'a str) -> Option<&'a str> {
        use sha2::Digest as _;
        let n = self.received_len;
        (text.len() >= n
            && text.is_char_boundary(n)
            && sha2::Sha256::digest(&text.as_bytes()[..n])
                == self.received_digest.clone().finalize())
        .then(|| &text[n..])
    }
    /// Takes raw text of this block and returns what may be published now, redacted, and the byte ranges of its introduced
    /// `[redacted]` markers. The bytes a marker stands for are suppressed, also when they arrive later; a
    /// redacted line's newline is published unaltered. `end`: no more text follows, so the unterminated tail is
    /// published too.
    fn push(&mut self, raw: &str, end: bool) -> (String, Vec<Range<usize>>) {
        let mut out = String::new();
        let mut markers = Vec::new();
        self.tail.push_str(raw);
        if let Some(last) = self.tail.rfind('\n') {
            let rest = self.tail.split_off(last + 1);
            let lines = std::mem::replace(&mut self.tail, rest);
            let first = lines.find('\n').map_or(lines.len(), |i| i + 1);
            let (head, others) = lines.split_at(first);
            if self.line_redacted {
                out.push('\n');
            } else if self.line_published {
                // The rest of a line whose start was published early: what was published cannot be recalled.
                if line_contains_secret(head) {
                    push_marker(&mut out, &mut markers);
                    out.push('\n');
                } else {
                    out.push_str(head);
                }
            } else {
                // The batch path's function on the whole line: identical output for an identical line.
                redact_into(head, &mut out, &mut markers);
            }
            self.line_published = false;
            self.line_redacted = false;
            redact_into(others, &mut out, &mut markers);
        }
        if self.line_redacted {
            self.tail.clear();
        } else if end {
            let tail = std::mem::take(&mut self.tail);
            if self.line_published {
                if line_contains_secret(&tail) {
                    push_marker(&mut out, &mut markers);
                } else {
                    out.push_str(&tail);
                }
            } else {
                redact_into(&tail, &mut out, &mut markers);
            }
        } else if self.tail.len() >= COALESCE_BYTES + WITHHELD_WINDOW {
            if line_contains_secret(&self.tail) {
                push_marker(&mut out, &mut markers);
                self.line_redacted = true;
                self.tail.clear();
            } else {
                let mut cut = self.tail.len() - WITHHELD_WINDOW;
                while !self.tail.is_char_boundary(cut) {
                    cut -= 1;
                }
                let window = self.tail.split_off(cut);
                out.push_str(&std::mem::replace(&mut self.tail, window));
                self.line_published = true;
            }
        }
        if end {
            self.line_published = false;
            self.line_redacted = false;
            self.tail.clear();
        }
        (out, markers)
    }
    fn holds_text(&self) -> bool {
        !self.tail.is_empty()
    }
}

struct StreamMeta {
    id: String,
    block: String,
    offset: u64,
    part: u64,
    model: Option<String>,
}

#[derive(Debug)]
struct CoalescedText {
    native_item_id: String,
    block_key: String,
    received_offset: u64,
    part: u64,
    model: Option<String>,
    raw_text: String,
    started_at: Instant,
    opened_ns: u64,
    last_delta_bytes: usize,
}

/// One nonempty take of a live reader. Offsets are raw UTF-8 bytes within the native
/// block, half open. Hash the key too: an agent controls its contents and length.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MergeWindow {
    pub stream: &'static str,
    pub item_sha256: String,
    pub ordinal: u64,
    pub first: usize,
    pub last: usize,
    pub opened_ns: u64,
    pub closed_ns: u64,
    pub bytes: usize,
    pub last_delta_bytes: usize,
    pub reason: &'static str,
    pub discarded: bool,
}

/// Synchronous, on the sole stdout reader, before publication can wait for storage.
/// No body or public part crosses this boundary.
pub trait WindowSink: std::fmt::Debug + Send + Sync {
    fn record(&self, window: MergeWindow);
}

fn monotonic_ns() -> u64 {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

#[derive(Debug, Default)]
struct UnmappedSummary {
    last_offset: u64,
    count: u64,
    emitted: u64,
}

/// A normalised part keeps redaction provenance until its final segment boundaries are known. No public
/// contract carries these internal ranges; sealing the part discards them after computing each segment's flag.
struct RedactedPart {
    public: PublicPart,
    markers: Vec<Range<usize>>,
}
impl std::ops::Deref for RedactedPart {
    type Target = PublicPart;
    fn deref(&self) -> &Self::Target {
        &self.public
    }
}
impl std::ops::DerefMut for RedactedPart {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.public
    }
}
/// A part already sealed has lost where its markers were: a redacted one is taken as marked throughout, so every segment
/// later cut from it keeps the flag; a clean one has none (LOW10-R-103).
impl From<PublicPart> for RedactedPart {
    fn from(public: PublicPart) -> Self {
        let mut markers = Vec::new();
        if public.redacted {
            markers.push(0..public.text.len());
        }
        Self { public, markers }
    }
}

/// Reader proposals are independent of turn routing (R-402). A full table
/// preserves every prior start until that item's own completion arrives.
#[derive(Debug, Default)]
struct Starts {
    open: BTreeMap<String, u64>,
    refused: u64,
}

impl Starts {
    fn record(&mut self, id: &str, seq: u64) {
        if id.len() > 256 || self.open.contains_key(id) {
            return;
        }
        if self.open.len() == 64 {
            self.refused += 1;
        } else {
            self.open.insert(id.to_owned(), seq);
        }
    }
}

/// The context window one main-loop Claude call used, measured on its message's first block (DC-CTXUSE C3).
#[derive(Debug)]
struct ClaudeContextSample {
    model: Option<String>,
    context_used: u64,
}

/// The newest main-loop Claude message since the last compaction boundary (DC-CTXUSE E1). It is the newest one whether
/// or not it could be measured: a message without a `sample` makes the context unknown, and no older one replaces it.
#[derive(Debug)]
struct ClaudeNewest {
    session: Option<String>,
    /// `None`: no message id, a block the reviewed keys refuse, a field absent, a sum that does not fit, or a later
    /// block of another session's message.
    sample: Option<ClaudeContextSample>,
}

#[derive(Debug)]
pub struct Normalizer {
    starts: Option<Starts>,
    mode: Mode,
    /// Why this normaliser publishes only the unsupported diagnostic (its channel's authorization, docs/adr/ADR-043.md
    /// decision 5), `None` while it maps.
    unsupported: Option<String>,
    streams: BTreeMap<String, TextStreamState>,
    pi_message: Option<String>,
    claude_newest: Option<ClaudeNewest>,
    /// The sessions each main-loop message id appeared in (`None`: a block that named none), whatever its blocks held.
    /// A compaction boundary clears nothing here (CTXUSE-R-100, R-200, R-203).
    claude_seen: BTreeMap<String, BTreeSet<Option<String>>>,
    /// Session from the first Claude `system/init`, a frame that publishes nothing but its unmapped diagnostic.
    claude_init_session: Option<String>,
    /// Session of the first main-loop block that names one: the established session while no init named one.
    claude_first_session: Option<String>,
    /// No session is established: two init frames named different ones (CTXUSE-R-104), or the reviewed keys refused an
    /// init (CTXUSE-R-204).
    claude_session_unknown: bool,
    received: Option<u64>,
    native_seen: BTreeSet<String>,
    coalescing: bool,
    pending_text: Option<CoalescedText>,
    pub(crate) windows: Option<Arc<dyn WindowSink>>,
    ordinal: u64,
    frame_entry_ns: u64,
    unmapped: BTreeMap<(String, String), UnmappedSummary>,
    /// The reviewed keys of the channel's family, checked against every frame before projection (docs/adr/ADR-043.md
    /// decisions 2 and 4); `None` only for the unguarded in-crate reference ([`gap`]).
    keys: Option<Arc<keys::Table>>,
    /// Blocks, or Pi message prefixes, a frame outside the review touched: nothing more of them is published and they
    /// never complete; what they published before stays, a gap marks the rest. Each with its gap's reason (the why of a
    /// completion it withholds, DC-S2BP-ONE-VERDICT).
    tainted: BTreeMap<String, &'static str>,
    /// Whether the channel's family holds final answers until their item/completed (CR-054: codex-app-server-v2).
    hold: bool,
    /// Under [`Self::hold`], what is known of each item by its id (fixed size: no text, CR-054 section 3.3): an
    /// agentMessage's class, an open item of another type, or terminal once the id's item/completed was processed. It
    /// alone decides what a frame naming the id may publish (DC-S2BP-REUSE); [`Self::native_seen`] decides nothing then.
    held: BTreeMap<String, hold::Hold>,
    /// Under [`Self::hold`], the digests of the item frames processed (DC-S2BP-REUSE-DUP: an identical one later is a
    /// duplicate, not a reuse).
    processed: hold::Processed,
    /// DC-S2BP-ONE-VERDICT: the verdict on the frame being fed when it is an agentMessage completion this normaliser
    /// judges ([`Self::judges`]), taken by [`Self::judge_at`].
    verdict: Option<hold::Verdict>,
}
/// Whether `block` is `key` or lies under it (`key/…`).
fn under(block: &str, key: &str) -> bool {
    block == key
        || block
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('/'))
}
impl Normalizer {
    /// The unguarded mapping of `mode` (no reviewed keys): only builds parts that map no frame ([`gap`]).
    pub(crate) fn reference(mode: Mode) -> Self {
        Self::with(mode, None, None)
    }
    /// The offline suite's normaliser core (docs/adr/ADR-043.md decision 2): the reviewed mapping of `mode` behind the
    /// runtime guard of `keys`, the same core a granted channel runs. It is no production authorization: product
    /// channels build theirs with [`Normalizer::admitted`].
    pub(crate) fn reference_guarded(mode: Mode, keys: Arc<keys::Table>, hold: bool) -> Self {
        let mut n = Self::with(mode, None, Some(keys));
        n.hold = hold && mode == Mode::CodexAppServer;
        n
    }
    /// The reviewed family's mapping shared by admission and the offline suite.
    pub(crate) fn for_family(
        mode: Mode,
        keys: Arc<keys::Table>,
        family: &crate::compat::public::Family,
        coalescing: bool,
    ) -> Self {
        let mut n = Self::reference_guarded(mode, keys, family.final_answer_hold.is_some());
        n.coalescing = coalescing;
        if mode == Mode::CodexAppServer && family.reduced_output_reread {
            n.starts = Some(Starts::default());
        }
        n
    }

    pub(crate) fn rereads(&self) -> bool {
        self.judges() && self.starts.is_some()
    }

    pub(crate) fn start_seq(&self, id: &str) -> Option<u64> {
        self.starts.as_ref()?.open.get(id).copied()
    }

    pub(crate) fn starts_refused(&self) -> u64 {
        self.starts.as_ref().map_or(0, |starts| starts.refused)
    }

    /// A product normaliser of a channel's `authorization`: maps frames only while it is granted (its mode is the
    /// authorization's transport), each behind the guard of the granted family's reviewed keys; otherwise, or when
    /// those keys cannot be read, every frame is the aggregated unsupported diagnostic.
    pub fn admitted(authorization: &Authorization) -> Self {
        Self::authorized(authorization, false)
    }

    fn authorized(authorization: &Authorization, coalescing: bool) -> Self {
        let mode = crate::compat::public::mode_of(authorization.transport());
        match authorization.granted() {
            Some(grant) => {
                match crate::compat::public::reviewed_keys(&grant.family_id).and_then(|keys| {
                    let family = crate::compat::public::table()?
                        .family(&grant.family_id)
                        .ok_or_else(|| format!("this build has no family {}", grant.family_id))?;
                    Ok(Self::for_family(mode, keys, family, coalescing))
                }) {
                    Ok(n) => n,
                    Err(why) => Self::with(
                        mode,
                        Some(format!(
                            "公开流 unsupported：族 {}；原因：{why}",
                            grant.family_id
                        )),
                        None,
                    ),
                }
            }
            None => Self::with(
                mode,
                Some(
                    authorization
                        .unverified()
                        .map_or_else(|| UNSUPPORTED.to_owned(), |unverified| unverified.text()),
                ),
                None,
            ),
        }
    }
    /// [`Normalizer::admitted`], coalescing streamed text (CR-028 §2.2).
    pub fn admitted_coalescing(authorization: &Authorization) -> Self {
        Self::authorized(authorization, true)
    }
    fn with(mode: Mode, unsupported: Option<String>, keys: Option<Arc<keys::Table>>) -> Self {
        Self {
            mode,
            unsupported,
            starts: None,
            streams: BTreeMap::new(),
            pi_message: None,
            claude_newest: None,
            claude_seen: BTreeMap::new(),
            claude_init_session: None,
            claude_first_session: None,
            claude_session_unknown: false,
            received: None,
            native_seen: BTreeSet::new(),
            coalescing: false,
            pending_text: None,
            windows: None,
            ordinal: 0,
            frame_entry_ns: 0,
            unmapped: BTreeMap::new(),
            keys,
            tainted: BTreeMap::new(),
            hold: false,
            held: BTreeMap::new(),
            processed: hold::Processed::new(),
            verdict: None,
        }
    }
    fn is_tainted(&self, block: &str) -> bool {
        self.taint_of(block).is_some()
    }
    /// The reason of the taint `block` lies under, if any.
    fn taint_of(&self, block: &str) -> Option<&'static str> {
        self.tainted
            .iter()
            .find(|(key, _)| under(block, key))
            .map(|(_, reason)| *reason)
    }
    /// DC-S2BP-ONE-VERDICT: whether this normaliser judges codex App Server agentMessage completions (a mapping App
    /// Server channel behind its reviewed keys), so that a turn's final text follows its verdict.
    pub fn judges(&self) -> bool {
        self.mode == Mode::CodexAppServer && self.unsupported.is_none() && self.keys.is_some()
    }
    /// The verdict on a frame this normaliser judges but was not fed (the reader could not read it as a frame:
    /// `reason`): it published nothing of it. `None` when it judges nothing.
    pub fn unread(&self, reason: &'static str) -> Option<hold::Verdict> {
        self.judges().then_some(hold::Verdict::Withheld(reason))
    }
    /// Records what the frame being fed decided of its judged completion (nothing for any other frame).
    fn decide(&mut self, verdict: hold::Verdict) {
        if self.verdict.is_some() {
            self.verdict = Some(verdict);
        }
    }
    /// A judged completion's block published nothing of it: withheld for its taint's reason.
    fn withheld_for(&mut self, block: &str) {
        let why = self.taint_of(block).unwrap_or(hold::NOT_MAPPED);
        self.decide(hold::Verdict::Withheld(why));
    }
    /// A gap on `block` at receive `offset` for `reason`, after what the block published.
    fn block_gap(&self, block: &str, offset: u64, reason: &str) -> RedactedPart {
        let mut p = self.part_already_redacted(
            format!("gap/{offset}/{reason}/{block}"),
            block.to_owned(),
            offset,
            PublicKind::Gap,
            String::new(),
            Vec::new(),
        );
        p.first_offset = self.streams.get(block).map_or(0, |s| s.pub_offset);
        p.activity = Some(reason.into());
        p
    }
    /// Taints the streamed text under `key`: its held tail and pending text are dropped unpublished, and a gap goes on
    /// each of its blocks (on `key` itself while it has none yet). Nothing for a key already tainted.
    fn taint(&mut self, key: &str, offset: u64) -> Vec<RedactedPart> {
        self.taint_for(key, offset, UNREVIEWED)
    }
    /// [`Self::taint`] with the gaps' `reason`.
    fn taint_for(&mut self, key: &str, offset: u64, reason: &'static str) -> Vec<RedactedPart> {
        if self.is_tainted(key) {
            return Vec::new();
        }
        if self
            .pending_text
            .as_ref()
            .is_some_and(|p| under(&p.block_key, key))
        {
            self.take_text("boundary", "", true);
        }
        let existing: Vec<String> = self
            .streams
            .keys()
            .filter(|b| under(b, key))
            .cloned()
            .collect();
        let fresh: Vec<String> = existing
            .iter()
            .filter(|b| !self.is_tainted(b))
            .cloned()
            .collect();
        self.tainted.insert(key.to_owned(), reason);
        if existing.is_empty() {
            return vec![self.block_gap(key, offset, reason)];
        }
        fresh
            .iter()
            .map(|block| {
                if let Some(state) = self.streams.get_mut(block) {
                    state.tail.clear();
                    state.line_published = false;
                    state.line_redacted = false;
                }
                self.block_gap(block, offset, reason)
            })
            .collect()
    }
    /// CR-054 section 3.6, the held block's registration at its message's first frame (item/started, or a first delta):
    /// one diagnostic on its block at that frame's receive `offset`, its native id naming the phase it started with and
    /// the message, no body, never complete, and no gap (M4-T11 S2-b' fix 1, review A (f): a block later published whole
    /// reads complete). It is stored as the frame is, before any end; when the answer's completion never comes the
    /// attempt's end writes the block's one gap from it (hoh-core `public::withheld`, in the end's transaction, also for
    /// a registration an aborted drain could not store: `Store::keep_unwritten_public`). A decided answer's part goes on
    /// the same block at its item/completed.
    fn register_held(&mut self, id: &str, phase: &str, offset: u64) -> RedactedPart {
        let block = format!("message/{id}");
        let mut p = self.part_already_redacted(
            format!("withheld/{offset}/{phase}/{block}"),
            block,
            offset,
            PublicKind::Diagnostic,
            String::new(),
            Vec::new(),
        );
        p.activity = Some(hold::WITHHELD.into());
        p
    }
    /// CR-054 section 3.6: every held answer whose item/completed has not come by the turn's end (turn/completed) or the
    /// stream's end ([`Self::flush`]) is never published: nothing of it is accepted afterwards (a late item/completed,
    /// a delta); its block has its registration ([`Self::register_held`]) and gets its gap at the attempt's end.
    fn withhold(&mut self) {
        for hold in self.held.values_mut() {
            if matches!(hold, hold::Hold::Held(_)) {
                *hold = hold::Hold::Done;
            }
        }
    }
    /// CR-054 section 3.4: the parts of a held answer's item/completed by its display decision: the text whole, or the
    /// notice (and for an unrecognised decision the diagnostic naming the message), never any piece of the original.
    fn publish_held(
        &mut self,
        id: &str,
        key: String,
        offset: u64,
        item: &Value,
    ) -> Vec<RedactedPart> {
        let block = format!("message/{id}");
        let mut out = Vec::new();
        self.flush_pending_text(&mut out);
        let display = hold::decision(item.get("moderation"));
        let Some((text, activity, category)) = display.notice() else {
            out.push(self.complete_text(key, block, offset, item["text"].as_str().unwrap_or("")));
            return out;
        };
        let mut notice = self.part(key, block, offset, PublicKind::Message, text);
        notice.complete = true;
        notice.activity = Some(activity.into());
        notice.name = category.map(Into::into);
        out.push(notice);
        if let hold::Display::Unrecognised(why) = display {
            let (family, revision) = self.keys.as_ref().map_or((String::new(), 0), |k| {
                (k.family.clone(), k.mapping_revision)
            });
            let named = safe_discriminant(&item["id"]).unwrap_or_else(|| "(id not shown)".into());
            let diagnostic = format!("diagnostic/{}/{named}", hold::UNRECOGNISED);
            let mut p = self.part(
                diagnostic.clone(),
                diagnostic,
                offset,
                PublicKind::Diagnostic,
                format!(
                    "公开流 {}：族 {family} rev {revision}；消息 {named}；原因：{why}；按 block 处理，原文不公开（CR-054）",
                    hold::UNRECOGNISED
                ),
            );
            p.activity = Some(hold::UNRECOGNISED.into());
            p.complete = true;
            out.push(p);
        }
        out
    }
    /// The blocks a frame would write, by the ids its mapping reads: (streamed text blocks or Pi message prefixes,
    /// other blocks), each with whether it may be named in public: every id in it a safe discriminant (T11S1E-106).
    /// Only what names a block counts; nothing is projected from it.
    fn blocks(&self, f: &Value, offset: u64) -> (NamedBlocks, NamedBlocks) {
        let mut streams = Vec::new();
        let mut others = Vec::new();
        let kind = f[if self.mode == Mode::CodexAppServer {
            "method"
        } else {
            "type"
        }]
        .as_str()
        .unwrap_or("");
        let safe = |v: &Value| safe_discriminant(v).is_some();
        match self.mode {
            Mode::Claude => {
                let (uuid, uuid_safe) = match f["uuid"].as_str() {
                    Some(uuid) => (uuid.to_owned(), safe(&f["uuid"])),
                    None => (format!("receive/{offset}"), true),
                };
                let m = &f["message"];
                for (i, c) in m["content"].as_array().into_iter().flatten().enumerate() {
                    match (kind, c["type"].as_str().unwrap_or("")) {
                        ("assistant", "text") => others.push(match m["id"].as_str() {
                            Some(id) => (
                                format!("message/{id}/{uuid}/text/{i}"),
                                safe(&m["id"]) && uuid_safe,
                            ),
                            None => (format!("message/{uuid}/{uuid}/text/{i}"), uuid_safe),
                        }),
                        ("assistant", "tool_use") => others.extend(
                            c["id"]
                                .as_str()
                                .map(|id| (format!("tool/{id}"), safe(&c["id"]))),
                        ),
                        ("user", "tool_result") => others.extend(
                            c["tool_use_id"]
                                .as_str()
                                .map(|id| (format!("tool/{id}"), safe(&c["tool_use_id"]))),
                        ),
                        _ => {}
                    }
                }
            }
            Mode::CodexAppServer | Mode::CodexExec => {
                let app = self.mode == Mode::CodexAppServer;
                let params = if app { &f["params"] } else { f };
                if kind == "item/agentMessage/delta" {
                    streams.extend(
                        params["itemId"]
                            .as_str()
                            .map(|id| (format!("message/{id}"), safe(&params["itemId"]))),
                    );
                } else if matches!(
                    kind,
                    "item/started" | "item/completed" | "item.started" | "item.completed"
                ) && let Some(id) = params["item"]["id"].as_str()
                {
                    let id_safe = safe(&params["item"]["id"]);
                    match params["item"]["type"].as_str().unwrap_or("") {
                        "agentMessage" | "agent_message" => {
                            streams.push((format!("message/{id}"), id_safe))
                        }
                        "commandExecution"
                        | "command_execution"
                        | "collabAgentToolCall"
                        | "mcpToolCall"
                        | "dynamicToolCall" => others.push((format!("tool/{id}"), id_safe)),
                        "contextCompaction" => others.push((format!("activity/{id}"), id_safe)),
                        _ => {}
                    }
                }
            }
            Mode::Pi => {
                let message = self.pi_message.clone().map_or_else(
                    || {
                        let id = &f["message"]["responseId"];
                        match id.as_str() {
                            Some(response) if kind != "message_update" => {
                                (format!("{kind}/{response}"), safe(id))
                            }
                            _ => (format!("receive/{offset}"), true),
                        }
                    },
                    |message| (message, true),
                );
                match kind {
                    "message_update" => {
                        let e = &f["assistantMessageEvent"];
                        streams.push(match (e["type"].as_str(), e["contentIndex"].as_u64()) {
                            (Some("text_delta"), Some(index)) => {
                                (format!("{}/text/{index}", message.0), message.1)
                            }
                            _ => message,
                        });
                    }
                    "message_start" | "message_end" if f["message"]["role"] == "assistant" => {
                        streams.push(message)
                    }
                    "tool_execution_start" | "tool_execution_end" => others.extend(
                        f["toolCallId"]
                            .as_str()
                            .map(|id| (format!("tool/{id}"), safe(&f["toolCallId"]))),
                    ),
                    _ => {}
                }
            }
        }
        (streams, others)
    }
    /// A frame its family's reviewed keys report (docs/adr/ADR-043.md decision 4): nothing of it is projected. Its
    /// streamed blocks are tainted; every block it names gets a gap (one at its receive offset when it names none, or
    /// names one only by an id that is no safe discriminant); one
    /// `unreviewed_native_shape` diagnostic per frame kind names the findings, never a value. Bookkeeping that is no
    /// projection still runs (a Pi assistant message names its blocks).
    fn reject(
        &mut self,
        table: &keys::Table,
        frame: &Value,
        offset: u64,
        findings: &[keys::Finding],
    ) -> Vec<RedactedPart> {
        if self.mode == Mode::Pi
            && frame["type"] == "message_start"
            && frame["message"]["role"] == "assistant"
        {
            self.pi_message = Some(format!("message/{offset}"));
        }
        if self.mode == Mode::Claude {
            self.claude_identity(frame, false);
        }
        let (streams, others) = self.blocks(frame, offset);
        let mut gaps = Vec::new();
        // A block whose id is no safe discriminant is not named in public: its gap goes to the receive offset; a
        // streamed one is tainted all the same (T11S1E-106).
        let mut unnamed = streams.is_empty() && others.is_empty();
        for (key, named) in &streams {
            let tainted = self.taint(key, offset);
            if *named {
                gaps.extend(tainted);
            } else {
                unnamed |= !tainted.is_empty();
            }
        }
        for (block, named) in &others {
            if *named {
                gaps.push(self.block_gap(block, offset, UNREVIEWED));
            } else {
                unnamed = true;
            }
        }
        if unnamed {
            gaps.push(gap(self.mode, offset, UNREVIEWED).into());
        }
        let mut out = Vec::new();
        self.flush_pending_text(&mut out);
        out.extend(self.record_unmapped(UNREVIEWED, frame, offset, &describe(table, findings)));
        out.extend(gaps);
        out
    }
    fn part(
        &self,
        id: String,
        block: String,
        offset: u64,
        kind: PublicKind,
        text: String,
    ) -> RedactedPart {
        let (text, markers) = redact(&text);
        self.part_already_redacted(id, block, offset, kind, text, markers)
    }
    fn part_already_redacted(
        &self,
        id: String,
        block: String,
        offset: u64,
        kind: PublicKind,
        text: String,
        markers: Vec<Range<usize>>,
    ) -> RedactedPart {
        RedactedPart {
            public: PublicPart {
                native_stream: self.mode.name().into(),
                native_item_id: id,
                part: 0,
                received_offset: offset,
                block_key: block,
                stream: "text".into(),
                first_offset: 0,
                kind,
                speaker: (kind == PublicKind::Message).then(|| "assistant".into()),
                name: None,
                text,
                activity: None,
                model: None,
                usage: None,
                redacted: !markers.is_empty(),
                complete: false,
                frame_kind: None,
                count: None,
                withheld_bytes: None,
                input_id: None,
            },
            markers,
        }
    }
    /// Complete non-delta text block (e.g. Claude assistant content block): never slices from another block's offset.
    fn complete_text(&self, id: String, block: String, offset: u64, text: &str) -> RedactedPart {
        let mut p = self.part(id, block, offset, PublicKind::Message, text.into());
        p.first_offset = 0;
        p.complete = true;
        p
    }
    /// Publishes what DC-M4T09b allows of `raw_chunk` (already counted as received); `end` also publishes the held
    /// tail. A chunk with nothing to publish yields no part unless it completes the block.
    fn emit_stream_chunk(
        &mut self,
        meta: StreamMeta,
        raw_chunk: &str,
        end: bool,
        complete: bool,
    ) -> Option<RedactedPart> {
        let state = self.streams.entry(meta.block.clone()).or_default();
        let (clean, markers) = state.push(raw_chunk, end);
        if clean.is_empty() && !complete {
            return None;
        }
        let first_offset = state.pub_offset;
        state.pub_offset += clean.len() as u64;
        let mut p = self.part_already_redacted(
            meta.id,
            meta.block,
            meta.offset,
            PublicKind::Message,
            clean,
            markers,
        );
        p.part = meta.part;
        p.model = meta.model;
        p.first_offset = first_offset;
        p.complete = complete;
        Some(p)
    }
    /// The only take, including a snapshot extension (already counted in received_len)
    /// and an unpublished discard. Neither redaction nor splitting changes the sample.
    fn take_text(
        &mut self,
        reason: &'static str,
        remaining: &str,
        discarded: bool,
    ) -> Option<CoalescedText> {
        use sha2::{Digest as _, Sha256};
        let mut pending = self.pending_text.take()?;
        if let Some(sink) = &self.windows {
            let closed_ns = monotonic_ns();
            let bytes = pending.raw_text.len() + remaining.len();
            if bytes != 0 {
                self.ordinal += 1;
                let last = self.streams[&pending.block_key].received_len;
                sink.record(MergeWindow {
                    stream: self.mode.name(),
                    item_sha256: crate::frame::hex(&Sha256::digest(&pending.block_key)),
                    ordinal: self.ordinal,
                    first: last - bytes,
                    last,
                    opened_ns: pending.opened_ns,
                    closed_ns,
                    bytes,
                    last_delta_bytes: if remaining.is_empty() {
                        pending.last_delta_bytes
                    } else {
                        remaining.len()
                    },
                    reason,
                    discarded,
                });
            }
        }
        pending.raw_text.push_str(remaining);
        Some(pending)
    }
    fn flush_pending_text(&mut self, out: &mut Vec<RedactedPart>) {
        self.flush_for(out, "boundary");
    }
    fn flush_for(&mut self, out: &mut Vec<RedactedPart>, reason: &'static str) {
        if let Some(pending) = self.take_text(reason, "", false) {
            out.extend(self.emit_stream_chunk(
                StreamMeta {
                    id: pending.native_item_id,
                    block: pending.block_key,
                    offset: pending.received_offset,
                    part: pending.part,
                    model: pending.model,
                },
                &pending.raw_text,
                false,
                false,
            ));
        }
    }
    /// The stream ends (process end, cancel or abandon) with blocks still open: their held tails are published,
    /// redacted as the batch path would, never complete (DC-M4T09b, M4T09R-305).
    fn flush_held_tails(&mut self, out: &mut Vec<RedactedPart>) {
        self.flush_for(out, "end");
        let open: Vec<String> = self
            .streams
            .iter()
            .filter(|(_, s)| s.holds_text())
            .map(|(k, _)| k.clone())
            .collect();
        let offset = self.received.unwrap_or(0);
        for block in open {
            let first = self.streams.get(&block).map_or(0, |s| s.pub_offset);
            out.extend(self.emit_stream_chunk(
                StreamMeta {
                    id: format!("tail/{block}/{first}"),
                    block,
                    offset,
                    part: 0,
                    model: None,
                },
                "",
                true,
                false,
            ));
        }
    }
    fn push_delta(
        &mut self,
        id: String,
        block: String,
        offset: u64,
        delta: &str,
        now: Instant,
        out: &mut Vec<RedactedPart>,
    ) {
        if self.is_tainted(&block) {
            return;
        }
        self.streams
            .entry(block.clone())
            .or_default()
            .received(delta);
        if !self.coalescing {
            out.extend(self.emit_stream_chunk(
                StreamMeta {
                    id,
                    block,
                    offset,
                    part: 0,
                    model: None,
                },
                delta,
                false,
                false,
            ));
            return;
        }
        if self
            .pending_text
            .as_ref()
            .is_some_and(|p| p.block_key != block)
        {
            self.flush_pending_text(out);
        }
        let pending = self.pending_text.get_or_insert_with(|| CoalescedText {
            native_item_id: id,
            block_key: block,
            received_offset: offset,
            part: 0,
            model: None,
            raw_text: String::new(),
            started_at: now,
            opened_ns: self.frame_entry_ns,
            last_delta_bytes: 0,
        });
        if !delta.is_empty() {
            pending.last_delta_bytes = delta.len();
        }
        pending.raw_text.push_str(delta);
        if pending.raw_text.len() >= COALESCE_BYTES {
            self.flush_for(out, "size");
        } else if now.saturating_duration_since(pending.started_at) >= COALESCE_TIMER {
            self.flush_for(out, "time");
        }
    }
    fn finish_stream_text(
        &mut self,
        meta: StreamMeta,
        final_text: &str,
        out: &mut Vec<RedactedPart>,
    ) {
        if self
            .pending_text
            .as_ref()
            .is_some_and(|p| p.block_key != meta.block)
        {
            self.flush_pending_text(out);
        }
        if self.is_tainted(&meta.block) {
            return;
        }
        // The final snapshot adds only what extends the received text; a snapshot that differs adds nothing.
        let state = self.streams.entry(meta.block.clone()).or_default();
        let remaining = state.after_received(final_text).unwrap_or("");
        state.received(remaining);
        if let Some(pending) = self.take_text("end", remaining, false) {
            let model = meta.model.or(pending.model);
            out.extend(self.emit_stream_chunk(
                StreamMeta {
                    id: pending.native_item_id,
                    block: pending.block_key,
                    offset: pending.received_offset,
                    part: meta.part,
                    model,
                },
                &pending.raw_text,
                true,
                true,
            ));
            return;
        }
        out.extend(self.emit_stream_chunk(meta, remaining, true, true));
    }
    pub fn next_flush_deadline(&self) -> Option<Instant> {
        self.pending_text
            .as_ref()
            .map(|p| p.started_at + COALESCE_TIMER)
    }
    pub fn flush_due(&mut self, now: Instant) -> Vec<PublicPart> {
        let mut out = Vec::new();
        if self
            .pending_text
            .as_ref()
            .is_some_and(|p| now.saturating_duration_since(p.started_at) >= COALESCE_TIMER)
        {
            self.flush_for(&mut out, "time");
        }
        segments(out)
    }
    pub fn flush_text(&mut self) -> Vec<PublicPart> {
        let mut out = Vec::new();
        self.flush_pending_text(&mut out);
        segments(out)
    }
    /// The stream ended: pending and held text (redacted per DC-M4T09b) and the aggregated diagnostics.
    pub fn flush(&mut self) -> Vec<PublicPart> {
        let mut out = Vec::new();
        self.flush_held_tails(&mut out);
        self.withhold();
        let keys: Vec<(String, String)> = self
            .unmapped
            .iter()
            .filter(|(_, s)| s.count > s.emitted)
            .map(|(k, _)| k.clone())
            .collect();
        for (activity, kind) in keys {
            if let Some(summary) = self.unmapped.get_mut(&(activity.clone(), kind.clone())) {
                let count = summary.count;
                let offset = summary.last_offset;
                summary.emitted = count;
                let mut p = self.part_already_redacted(
                    format!("diagnostic/{activity}/{kind}/summary/{count}"),
                    format!("diagnostic/{activity}/{kind}"),
                    offset,
                    PublicKind::Diagnostic,
                    String::new(),
                    Vec::new(),
                );
                p.activity = Some(activity);
                p.frame_kind = Some(kind);
                p.count = Some(count);
                p.complete = true;
                out.push(p);
            }
        }
        segments(out)
    }
    /// The diagnostic of an unmapped `frame` aggregated per (activity, frame kind) within this normaliser's native stream
    /// (one per native stream of the attempt; PK8-OBS-001): its first occurrence at once, with `text` (the unsupported
    /// channel's reason, else none), the running count at the stream's end ([`Self::flush`]).
    fn record_unmapped(
        &mut self,
        activity: &str,
        frame: &Value,
        offset: u64,
        text: &str,
    ) -> Vec<RedactedPart> {
        let kind = frame_kind(self.mode, frame);
        let entry = self
            .unmapped
            .entry((activity.into(), kind.clone()))
            .or_default();
        entry.count += 1;
        entry.last_offset = offset;
        if entry.count == 1 {
            entry.emitted = 1;
            let mut out = Vec::new();
            self.flush_pending_text(&mut out);
            let mut p = self.part(
                format!("diagnostic/{activity}/{kind}/first"),
                format!("diagnostic/{activity}/{kind}"),
                offset,
                PublicKind::Diagnostic,
                text.to_owned(),
            );
            p.activity = Some(activity.into());
            p.frame_kind = Some(kind);
            p.count = Some(1);
            out.push(p);
            out
        } else {
            Vec::new()
        }
    }
    pub fn feed(&mut self, frame: &Value, offset: u64) -> Vec<PublicPart> {
        self.feed_at(frame, offset, Instant::now())
    }
    /// Any overdue coalesced text goes out first, so frames that publish nothing cannot starve the 50 ms flush
    /// (M4T09R-202).
    pub fn feed_at(&mut self, frame: &Value, offset: u64, now: Instant) -> Vec<PublicPart> {
        self.judge_at(frame, offset, now).0
    }
    /// [`Self::feed_at`] with this normaliser's verdict on the frame when it is a codex App Server agentMessage
    /// completion it judges ([`Self::judges`], DC-S2BP-ONE-VERDICT); `None` for every other frame. The verdict is the
    /// normaliser's alone: what it published of the item, never whether the parts were delivered.
    pub fn judge_at(
        &mut self,
        frame: &Value,
        offset: u64,
        now: Instant,
    ) -> (Vec<PublicPart>, Option<hold::Verdict>) {
        let (parts, verdict, _) = self.judge_with(frame, offset, Some(now), None);
        (parts, verdict)
    }

    pub(crate) fn judge_with(
        &mut self,
        frame: &Value,
        offset: u64,
        now: Option<Instant>,
        grant: Option<reread::Granted>,
    ) -> Judgment {
        // Bracket the scheduling clock as well as validation and due-before-feed.
        if self.windows.is_some() {
            self.frame_entry_ns = monotonic_ns();
        }
        let now = now.unwrap_or_else(Instant::now);
        let mut out = self.flush_due(now);
        let mut job = None;
        out.extend(segments(
            self.feed_frame(frame, offset, now, grant, &mut job),
        ));
        (out, self.verdict.take(), job)
    }

    fn feed_frame(
        &mut self,
        frame: &Value,
        offset: u64,
        now: Instant,
        grant: Option<reread::Granted>,
        job: &mut Option<reread::RereadJob>,
    ) -> Vec<RedactedPart> {
        // DC-S2BP-ONE-VERDICT: a judged agentMessage completion has published nothing until a path below decides it.
        self.verdict = (self.judges()
            && frame["method"] == "item/completed"
            && frame["params"]["item"]["type"] == "agentMessage")
            .then_some(hold::Verdict::Withheld(hold::NOT_MAPPED));
        if self.received.is_some_and(|last| offset <= last) {
            return Vec::new();
        }
        self.received = Some(offset);
        // Even a completion rejected by reuse or the reviewed-key guard consumes the start.
        if let Some(starts) = &mut self.starts
            && frame["method"] == "item/completed"
            && let Some(id) = frame["params"]["item"]["id"].as_str()
        {
            starts.open.remove(id);
        }
        let native_key = match self.mode {
            Mode::Claude => frame["uuid"].as_str().map(str::to_owned),
            Mode::CodexAppServer => frame["params"]["item"]["id"]
                .as_str()
                .map(|id| format!("{}/{id}", frame["method"].as_str().unwrap_or(""))),
            Mode::CodexExec => frame["item"]["id"]
                .as_str()
                .map(|id| format!("{}/{id}", frame["type"].as_str().unwrap_or(""))),
            Mode::Pi => {
                if frame["type"] == "message_update" {
                    None
                } else {
                    frame["message"]["responseId"]
                        .as_str()
                        .or(frame["toolCallId"].as_str())
                        .map(|id| format!("{}/{id}", frame["type"].as_str().unwrap_or("")))
                }
            }
        };
        // DC-S2BP-REUSE: under the hold the id's state alone decides what an item frame publishes ([`hold::reuse`]);
        // the (method, id) dedup never does (a final answer reusing a completed commentary's id was dropped as its
        // duplicate at item/started and streamed its deltas under the commentary's class, S2BP-R-300).
        if !self.hold && native_key.is_some_and(|key| !self.native_seen.insert(key)) {
            self.decide(hold::Verdict::Repeated);
            return Vec::new();
        }
        if let Some(why) = self.unsupported.clone() {
            return self.record_unmapped(UNSUPPORTED, frame, offset, &why);
        }
        if self.hold {
            match hold::reuse(&mut self.held, &mut self.processed, frame) {
                hold::Reuse::Reused => {
                    self.decide(hold::Verdict::Withheld(hold::ID_REUSED));
                    return self.id_reused(frame, offset);
                }
                hold::Reuse::Repeated => {
                    self.decide(hold::Verdict::Repeated);
                    return Vec::new();
                }
                hold::Reuse::Mapped => {}
            }
        }
        // Reuse above always consumes the delivered marker. Only the guard
        // and command mapping may see the empty string. A different finding
        // must still diagnose the original, including its marker.
        let out = if let Some(source) = grant {
            let mut substituted = frame.clone();
            substituted["params"]["item"]["aggregatedOutput"] = Value::String(String::new());
            if self
                .keys
                .as_ref()
                .is_some_and(|table| table.check(&substituted).is_empty())
            {
                self.feed_mapped(&substituted, offset, now, Some((source, job)))
            } else {
                self.feed_mapped(frame, offset, now, None)
            }
        } else {
            self.feed_mapped(frame, offset, now, None)
        };
        if self.hold {
            if frame["method"] == "item/completed"
                && let Some(id) = frame["params"]["item"]["id"].as_str()
            {
                // Its own completion processed (published, decided, refused by the guard or unmapped): terminal.
                self.held.insert(id.to_owned(), hold::Hold::Completed);
            }
            if frame["method"] == "turn/completed" {
                self.withhold();
            }
        }
        out
    }
    /// A frame DC-S2BP-REUSE refuses: nothing of it is published; it is counted in the [`hold::ID_REUSED`] diagnostic
    /// (per frame kind) and each block it would write is tainted with that gap (once; a block whose id is no safe
    /// discriminant is not named: its gap goes to the receive offset, as [`Self::reject`]'s).
    fn id_reused(&mut self, f: &Value, offset: u64) -> Vec<RedactedPart> {
        let mut out = self.record_unmapped(hold::ID_REUSED, f, offset, hold::ID_REUSED_TEXT);
        let (streams, others) = self.blocks(f, offset);
        let mut unnamed = false;
        for (block, named) in streams.into_iter().chain(others) {
            let gaps = self.taint_for(&block, offset, hold::ID_REUSED);
            if named {
                out.extend(gaps);
            } else {
                unnamed |= !gaps.is_empty();
            }
        }
        if unnamed {
            out.push(gap(self.mode, offset, hold::ID_REUSED).into());
        }
        out
    }
    /// A frame of a mapping channel: the guard of its reviewed keys, then the mode's mapping.
    fn feed_mapped(
        &mut self,
        frame: &Value,
        offset: u64,
        now: Instant,
        reread: Option<JobSlot<'_>>,
    ) -> Vec<RedactedPart> {
        if let Some(table) = self.keys.clone() {
            let findings = table.check(frame);
            if findings
                .iter()
                .any(|f| !matches!(f, keys::Finding::Frame { .. }))
            {
                self.decide(hold::Verdict::Withheld(UNREVIEWED));
                return self.reject(&table, frame, offset, &findings);
            }
            if !findings.is_empty() {
                // A frame its family neither reviews nor reviews as never projected: never projected.
                return self.record_unmapped("private_or_unmapped_native_frame", frame, offset, "");
            }
        }
        let mut handled = false;
        let mut parts = match self.mode {
            Mode::Claude => self.claude(frame, offset, &mut handled),
            Mode::CodexAppServer => self.codex(frame, offset, true, now, &mut handled, reread),
            Mode::CodexExec => self.codex(frame, offset, false, now, &mut handled, None),
            Mode::Pi => self.pi(frame, offset, now, &mut handled),
        };
        let error = match self.mode {
            Mode::Claude if frame["type"] == "result" && frame["is_error"] == true => {
                frame["errors"].as_array().map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            }
            Mode::CodexExec if frame["type"] == "turn.failed" => {
                frame["error"]["message"].as_str().map(str::to_owned)
            }
            Mode::CodexExec if frame["type"] == "error" => {
                frame["message"].as_str().map(str::to_owned)
            }
            Mode::Pi if frame["type"] == "response" && frame["success"] == false => {
                frame["error"].as_str().map(str::to_owned)
            }
            Mode::Pi if frame["type"] == "message_end" => {
                frame["message"]["errorMessage"].as_str().map(str::to_owned)
            }
            // DC-LIVESHAPE Amendment 4 D2: Claude's message for a failed request is the turn's error, never its speech:
            // the text of its text blocks, one error diagnostic at its frame, redacted as every error diagnostic is.
            Mode::Claude if frame["type"] == "assistant" && claude_api_error(frame) => {
                frame["message"]["content"].as_array().map(|blocks| {
                    blocks
                        .iter()
                        .filter(|block| block["type"] == "text")
                        .filter_map(|block| block["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            }
            _ => None,
        };
        if let Some(error) = error.filter(|text| !text.is_empty()) {
            handled = true;
            self.flush_pending_text(&mut parts);
            let mut part = self.part(
                format!("error/{offset}"),
                format!("error/{offset}"),
                offset,
                PublicKind::Diagnostic,
                error,
            );
            part.activity = Some("error".into());
            part.complete = true;
            parts.push(part);
        }
        if !handled && parts.is_empty() {
            self.record_unmapped("private_or_unmapped_native_frame", frame, offset, "")
        } else {
            parts
        }
    }
    /// DC-CTXUSE E1, identity before measurement: what a frame says of the native session and of its message, read
    /// before any of its usage and whatever the reviewed keys decided of it (`reviewed`). A refused frame publishes
    /// nothing, but the init, the boundary or the message it carries still happened. Publishes nothing itself.
    fn claude_identity(&mut self, f: &Value, reviewed: bool) {
        match (f["type"].as_str(), f["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                self.claude_session_unknown |= !reviewed;
                if let Some(session) = claude_init_session_of(f).filter(|_| reviewed) {
                    let first = self
                        .claude_init_session
                        .get_or_insert_with(|| session.clone());
                    self.claude_session_unknown |= *first != session;
                }
            }
            // The current message only: the messages already seen and the sessions stay.
            (Some("system"), Some("compact_boundary")) => self.claude_newest = None,
            (Some("assistant"), _) if claude_main_loop(f) && !claude_api_error(f) => {
                self.claude_message(f, reviewed)
            }
            _ => {}
        }
    }
    /// A main-loop block registers its message under its own session. At the message's first appearance it becomes the
    /// newest one, measured or not; a later block changes nothing, except that any block of another session than the
    /// established one leaves the context unknown.
    fn claude_message(&mut self, f: &Value, reviewed: bool) {
        let m = &f["message"];
        let session = claude_session_of(f).map(str::to_owned);
        if self.claude_first_session.is_none() {
            self.claude_first_session.clone_from(&session);
        }
        let id = m["id"].as_str().filter(|id| !id.is_empty());
        let first = id.is_none_or(|id| {
            let seen = self.claude_seen.entry(id.to_owned()).or_default();
            // A block that names no session may be of any.
            let again = match session {
                Some(_) => seen.contains(&session) || seen.contains(&None),
                None => !seen.is_empty(),
            };
            seen.insert(session.clone());
            !again
        });
        if first || claude_sessions_conflict(&[self.claude_session(), session.as_deref()]) {
            let context_used =
                claude_context_sum(&m["usage"]).filter(|_| first && reviewed && id.is_some());
            self.claude_newest = Some(ClaudeNewest {
                session,
                sample: context_used.map(|context_used| ClaudeContextSample {
                    model: m["model"].as_str().map(str::to_owned),
                    context_used,
                }),
            });
        }
    }
    /// The established native session: the init's, else the first main-loop block's.
    fn claude_session(&self) -> Option<&str> {
        self.claude_init_session
            .as_deref()
            .or(self.claude_first_session.as_deref())
    }
    /// The current sample at a `result` of `session`: the newest message's own, when no two of the established session,
    /// the message's and the result's differ.
    fn claude_current(&self, session: Option<&str>) -> Option<&ClaudeContextSample> {
        let newest = self.claude_newest.as_ref()?;
        let sides = [self.claude_session(), newest.session.as_deref(), session];
        if self.claude_session_unknown || claude_sessions_conflict(&sides) {
            return None;
        }
        newest.sample.as_ref()
    }
    fn claude(&mut self, f: &Value, offset: u64, handled: &mut bool) -> Vec<RedactedPart> {
        let kind = f["type"].as_str().unwrap_or("");
        let id = f["uuid"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("receive/{offset}"));
        let mut out = Vec::new();
        self.claude_identity(f, true);
        // An API-error message publishes no part of its own: `feed_mapped` shows its text as the error (D2).
        if matches!(kind, "assistant" | "user") && !(kind == "assistant" && claude_api_error(f)) {
            let m = &f["message"];
            if let Some(parts) = m["content"].as_array() {
                for (i, c) in parts.iter().enumerate() {
                    let mut p = match (kind, c["type"].as_str().unwrap_or("")) {
                        ("assistant", "text") => {
                            self.flush_pending_text(&mut out);
                            self.complete_text(
                                id.clone(),
                                format!(
                                    "message/{}/{id}/text/{i}",
                                    m["id"].as_str().unwrap_or(&id)
                                ),
                                offset,
                                c["text"].as_str().unwrap_or(""),
                            )
                        }
                        ("assistant", "tool_use") => {
                            let Some(call) = c["id"].as_str() else {
                                continue;
                            };
                            self.flush_pending_text(&mut out);
                            let mut p = self.part(
                                id.clone(),
                                format!("tool/{call}"),
                                offset,
                                PublicKind::ToolStart,
                                public_arguments(&c["input"]),
                            );
                            p.name = public_name(&c["name"]);
                            p.stream = "input".into();
                            p
                        }
                        ("user", "text") => {
                            let Some(input_id) = safe_discriminant(&f["input_id"])
                                .or_else(|| safe_discriminant(&m["input_id"]))
                            else {
                                continue;
                            };
                            self.flush_pending_text(&mut out);
                            let mut p = self.complete_text(
                                id.clone(),
                                format!("input/{input_id}"),
                                offset,
                                c["text"].as_str().unwrap_or(""),
                            );
                            p.speaker = Some("user".into());
                            p.input_id = Some(input_id);
                            p
                        }
                        ("user", "tool_result") => {
                            let Some(call) = c["tool_use_id"].as_str() else {
                                continue;
                            };
                            self.flush_pending_text(&mut out);
                            let mut p = self.part(
                                id.clone(),
                                format!("tool/{call}"),
                                offset,
                                PublicKind::ToolEnd,
                                public_text(&c["content"]),
                            );
                            p.stream = "output".into();
                            p.complete = true;
                            if c["is_error"] == true {
                                p.activity = Some("tool_error".into());
                            }
                            p
                        }
                        _ => continue,
                    };
                    p.part = i as u64;
                    p.model = public_name(&m["model"]);
                    *handled = true;
                    out.push(p);
                }
            }
        } else if kind == "result" {
            self.flush_pending_text(&mut out);
            let mut p = self.part(id.clone(), id, offset, PublicKind::Activity, String::new());
            p.activity = Some("usage".into());
            let sample = self.claude_current(claude_session_of(f));
            p.usage = Some(usage(&f["usage"], false));
            if let Some(u) = p.usage.as_mut() {
                u.cost_usd = f["total_cost_usd"]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0);
                u.context_used = sample.map(|s| s.context_used);
            }
            if let Some(models) = f["modelUsage"].as_object()
                && models.len() == 1
                && let Some((model, values)) = models.iter().next()
            {
                p.model = public_name(&values["canonicalModel"])
                    .or_else(|| public_name(&Value::String(model.clone())));
                let sample_model = sample.and_then(|s| s.model.as_deref());
                let model_matches = match sample_model {
                    None => true,
                    Some(sm) => {
                        sm == model.as_str() || values["canonicalModel"].as_str() == Some(sm)
                    }
                };
                if model_matches && let Some(u) = p.usage.as_mut() {
                    u.context_limit = values["contextWindow"].as_u64();
                }
            }
            p.complete = true;
            *handled = true;
            out.push(p);
        } else if kind == "system" && f["subtype"] == "compact_boundary" {
            self.flush_pending_text(&mut out);
            let mut p = self.part(id.clone(), id, offset, PublicKind::Activity, String::new());
            p.activity = Some("compaction_completed".into());
            *handled = true;
            out.push(p);
        }
        out
    }
    fn codex(
        &mut self,
        f: &Value,
        offset: u64,
        app: bool,
        now: Instant,
        handled: &mut bool,
        reread: Option<JobSlot<'_>>,
    ) -> Vec<RedactedPart> {
        let method = f[if app { "method" } else { "type" }]
            .as_str()
            .unwrap_or("");
        let params = if app { &f["params"] } else { f };
        let item = &params["item"];
        let mut out = Vec::new();
        if matches!(
            method,
            "item/started" | "item/completed" | "item.started" | "item.completed"
        ) {
            let Some(id) = item["id"].as_str() else {
                return out;
            };
            let done = matches!(method, "item/completed" | "item.completed");
            let key = format!("{method}/{id}");
            let kind = item["type"].as_str().unwrap_or("");
            // Under the hold an id another item reuses never reaches here: [`hold::reuse`] decided it (DC-S2BP-REUSE).
            match kind {
                "agentMessage" if app && self.hold && !done => {
                    // CR-054 section 3.1: the first frame decides whether the message streams or is held; item/started
                    // itself stays unpublished (its diagnostic, as codex-app-server-v1's).
                    if !self.held.contains_key(id) {
                        let class = hold::class_of(item);
                        self.held.insert(id.to_owned(), class);
                        if let hold::Hold::Held(phase) = class {
                            out.push(self.register_held(id, phase, offset));
                        }
                    }
                }
                "agentMessage" if app && self.hold => {
                    *handled = true;
                    let block = format!("message/{id}");
                    match self
                        .held
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| hold::class_of(item))
                    {
                        // Withheld at the turn's or the stream's end: nothing.
                        hold::Hold::Done => self.decide(hold::Verdict::Withheld(hold::WITHHELD)),
                        // Never here ([`hold::reuse`]): another type's or terminal: nothing.
                        hold::Hold::Other | hold::Hold::Completed => {
                            self.decide(hold::Verdict::Withheld(hold::ID_REUSED));
                        }
                        hold::Hold::Held(_) => {
                            self.held.insert(id.to_owned(), hold::Hold::Done);
                            if !self.is_tainted(&block) {
                                self.decide(hold::Verdict::Decided);
                                out.extend(self.publish_held(id, key, offset, item));
                            } else {
                                self.withheld_for(&block);
                            }
                        }
                        hold::Hold::Streamed => {
                            if self.is_tainted(&block) {
                                self.withheld_for(&block);
                            } else {
                                self.decide(hold::Verdict::Decided);
                            }
                            if hold::decision(item.get("moderation")) == hold::Display::Full {
                                self.finish_stream_text(
                                    StreamMeta {
                                        id: key,
                                        block,
                                        offset,
                                        part: 0,
                                        model: None,
                                    },
                                    item["text"].as_str().unwrap_or(""),
                                    &mut out,
                                );
                            } else if !self.is_tainted(&block) {
                                // CR-054 section 3.7: what streamed stays, the rest never public, never complete.
                                if self
                                    .pending_text
                                    .as_ref()
                                    .is_some_and(|p| p.block_key != block)
                                {
                                    self.flush_pending_text(&mut out);
                                }
                                out.extend(self.record_unmapped(
                                    hold::STREAMED_RESTRICTED,
                                    f,
                                    offset,
                                    hold::STREAMED_RESTRICTED_TEXT,
                                ));
                                out.extend(self.taint_for(
                                    &block,
                                    offset,
                                    hold::STREAMED_RESTRICTED,
                                ));
                            }
                        }
                    }
                }
                "agentMessage" | "agent_message" if done => {
                    *handled = true;
                    let block = format!("message/{id}");
                    if self.is_tainted(&block) {
                        self.withheld_for(&block);
                    } else {
                        self.decide(hold::Verdict::Decided);
                    }
                    self.finish_stream_text(
                        StreamMeta {
                            id: key,
                            block,
                            offset,
                            part: 0,
                            model: None,
                        },
                        item["text"].as_str().unwrap_or(""),
                        &mut out,
                    );
                }
                "userMessage" | "user_message" if done => {
                    if let Some(input_id) = safe_discriminant(&item["input_id"])
                        .or_else(|| safe_discriminant(&params["input_id"]))
                    {
                        self.flush_pending_text(&mut out);
                        let mut p = self.complete_text(
                            key,
                            format!("input/{input_id}"),
                            offset,
                            &public_text(&item["content"]),
                        );
                        p.speaker = Some("user".into());
                        p.input_id = Some(input_id);
                        *handled = true;
                        out.push(p);
                    }
                }
                "commandExecution" | "command_execution" => {
                    self.flush_pending_text(&mut out);
                    // A completion without its output (App Server's aggregatedOutput is optional and nullable; exec's
                    // is required by its reviewed keys) is no empty complete result: the end stands, incomplete, with a
                    // gap (docs/adr/ADR-043.md decision 4, T11S1E-100).
                    let output = item[if app {
                        "aggregatedOutput"
                    } else {
                        "aggregated_output"
                    }]
                    .as_str();
                    let unavailable = done && output.is_none();
                    let text = if done {
                        output.unwrap_or("")
                    } else {
                        item["command"].as_str().unwrap_or("")
                    };
                    let mut p = self.part(
                        key,
                        format!("tool/{id}"),
                        offset,
                        if done {
                            PublicKind::ToolEnd
                        } else {
                            PublicKind::ToolStart
                        },
                        text.into(),
                    );
                    if method == "item/started"
                        && kind == "commandExecution"
                        && let Some(starts) = &mut self.starts
                    {
                        starts.record(id, offset);
                    }
                    p.name = Some("command".into());
                    p.stream = if done { "output" } else { "input" }.into();
                    p.complete = done && !unavailable;
                    if done
                        && (item["status"] == "failed"
                            || item[if app { "exitCode" } else { "exit_code" }]
                                .as_i64()
                                .is_some_and(|code| code != 0))
                    {
                        p.activity = Some("tool_error".into());
                    }
                    *handled = true;
                    if let Some((source, slot)) = reread {
                        p.complete = false;
                        *slot = Some(reread::RereadJob {
                            source,
                            template: p.public,
                        });
                    } else {
                        out.push(p);
                    }
                    if unavailable {
                        out.push(self.block_gap(&format!("tool/{id}"), offset, OUTPUT_UNAVAILABLE));
                    }
                }
                "collabAgentToolCall" | "mcpToolCall" | "dynamicToolCall" => {
                    self.flush_pending_text(&mut out);
                    let body = if !done {
                        public_arguments(&item["arguments"])
                    } else if item["type"] == "mcpToolCall" {
                        public_text(&item["result"]["content"])
                    } else if item["type"] == "dynamicToolCall" {
                        item["contentItems"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter(|v| v["type"] == "inputText")
                                    .filter_map(|v| v["text"].as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let mut p = self.part(
                        key,
                        format!("tool/{id}"),
                        offset,
                        if done {
                            PublicKind::ToolEnd
                        } else {
                            PublicKind::ToolStart
                        },
                        body,
                    );
                    p.name = public_name(&item["tool"]);
                    p.stream = if done { "output" } else { "input" }.into();
                    p.complete = done;
                    if item["type"] == "collabAgentToolCall" {
                        p.activity = Some("handoff".into());
                    }
                    *handled = true;
                    out.push(p);
                }
                "contextCompaction" => {
                    self.flush_pending_text(&mut out);
                    let mut p = self.part(
                        key,
                        format!("activity/{id}"),
                        offset,
                        PublicKind::Activity,
                        String::new(),
                    );
                    p.activity = Some(
                        if done {
                            "compaction_completed"
                        } else {
                            "compacting"
                        }
                        .into(),
                    );
                    *handled = true;
                    out.push(p);
                }
                _ => {}
            }
        } else if app && method == "error" {
            self.flush_pending_text(&mut out);
            let mut p = self.part(
                format!("error/{offset}"),
                format!("error/{offset}"),
                offset,
                PublicKind::Diagnostic,
                params["error"]["message"].as_str().unwrap_or("").into(),
            );
            p.activity = Some("error".into());
            *handled = true;
            out.push(p);
        } else if app && method == "item/agentMessage/delta" {
            if let (Some(id), Some(delta)) = (params["itemId"].as_str(), params["delta"].as_str()) {
                *handled = true;
                // CR-054 sections 3.1 to 3.3: a held answer's delta is counted, never kept or published (a message
                // whose first frame is a delta is of unknown phase: held).
                if self.hold {
                    let first = !self.held.contains_key(id);
                    let class = *self
                        .held
                        .entry(id.to_owned())
                        .or_insert(hold::Hold::Held("unstarted"));
                    if class != hold::Hold::Streamed {
                        if first {
                            out.push(self.register_held(id, "unstarted", offset));
                        }
                        out.extend(self.record_unmapped(hold::HELD, f, offset, hold::HELD_TEXT));
                        return out;
                    }
                }
                self.push_delta(
                    format!("delta/{id}/{offset}"),
                    format!("message/{id}"),
                    offset,
                    delta,
                    now,
                    &mut out,
                );
            }
        } else if method == "thread/tokenUsage/updated" || method == "turn.completed" {
            self.flush_pending_text(&mut out);
            let v = if app {
                &params["tokenUsage"]["total"]
            } else {
                &f["usage"]
            };
            let mut u = usage(v, app);
            if app {
                u.context_used = params["tokenUsage"]["last"]["totalTokens"].as_u64();
                u.context_limit = params["tokenUsage"]["modelContextWindow"].as_u64();
            }
            let id = format!("usage/{offset}");
            let mut p = self.part(id.clone(), id, offset, PublicKind::Activity, String::new());
            p.activity = Some("usage".into());
            p.usage = Some(u);
            p.complete = !app;
            *handled = true;
            out.push(p);
        }
        out
    }
    fn pi(
        &mut self,
        f: &Value,
        offset: u64,
        now: Instant,
        handled: &mut bool,
    ) -> Vec<RedactedPart> {
        let kind = f["type"].as_str().unwrap_or("");
        let id = if kind == "message_update" {
            format!("receive/{offset}")
        } else {
            f["message"]["responseId"]
                .as_str()
                .map(|id| format!("{kind}/{id}"))
                .unwrap_or_else(|| format!("receive/{offset}"))
        };
        let mut out = Vec::new();
        let m = &f["message"];
        if kind == "message_start" && m["role"] == "assistant" {
            self.pi_message = Some(format!("message/{offset}"));
        }
        if kind == "message_update" && f["assistantMessageEvent"]["type"] == "text_delta" {
            let e = &f["assistantMessageEvent"];
            let block = format!(
                "{}/text/{}",
                self.pi_message.as_deref().unwrap_or(&id),
                e["contentIndex"].as_u64().unwrap_or(0)
            );
            *handled = true;
            self.push_delta(
                id,
                block,
                offset,
                e["delta"].as_str().unwrap_or(""),
                now,
                &mut out,
            );
        } else if kind == "message_end" && m["role"] == "user" {
            if let Some(input_id) =
                safe_discriminant(&m["input_id"]).or_else(|| safe_discriminant(&f["input_id"]))
            {
                self.flush_pending_text(&mut out);
                let mut p = self.complete_text(
                    id,
                    format!("input/{input_id}"),
                    offset,
                    &public_text(&m["content"]),
                );
                p.speaker = Some("user".into());
                p.input_id = Some(input_id);
                *handled = true;
                out.push(p);
            }
        } else if kind == "message_end" && m["role"] == "assistant" {
            let model = public_name(&m["model"]);
            if let Some(cs) = m["content"].as_array() {
                for (i, c) in cs.iter().enumerate() {
                    if c["type"] == "text" {
                        let block =
                            format!("{}/text/{i}", self.pi_message.as_deref().unwrap_or(&id));
                        self.finish_stream_text(
                            StreamMeta {
                                id: id.clone(),
                                block,
                                offset,
                                part: i as u64,
                                model: model.clone(),
                            },
                            c["text"].as_str().unwrap_or(""),
                            &mut out,
                        );
                    }
                }
            }
            self.flush_pending_text(&mut out);
            let mut p = self.part(
                format!("usage/{id}"),
                format!("usage/{id}"),
                offset,
                PublicKind::Activity,
                String::new(),
            );
            p.part = out.len() as u64;
            p.model = model;
            p.activity = Some("usage".into());
            let invalid_stop = matches!(m["stopReason"].as_str(), Some("aborted" | "error"));
            let context_used = if invalid_stop {
                None
            } else {
                m["usage"]["totalTokens"].as_u64().filter(|&n| n > 0)
            };
            p.usage = Some(PublicUsage {
                input_tokens: m["usage"]["input"].as_u64(),
                output_tokens: m["usage"]["output"].as_u64(),
                total_tokens: m["usage"]["totalTokens"].as_u64(),
                cost_usd: m["usage"]["cost"]["total"]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0),
                context_used,
                context_limit: None,
            });
            *handled = true;
            out.push(p);
        } else if matches!(kind, "tool_execution_start" | "tool_execution_end") {
            if let Some(call) = f["toolCallId"].as_str() {
                self.flush_pending_text(&mut out);
                let done = kind == "tool_execution_end";
                let mut p = self.part(
                    format!("{kind}/{call}"),
                    format!("tool/{call}"),
                    offset,
                    if done {
                        PublicKind::ToolEnd
                    } else {
                        PublicKind::ToolStart
                    },
                    if done {
                        public_text(&f["result"]["content"])
                    } else {
                        public_arguments(&f["args"])
                    },
                );
                p.name = public_name(&f["toolName"]);
                p.stream = if done { "output" } else { "input" }.into();
                // The full output could not be saved: the visible text is no complete result (pi bash tool's
                // BashToolDetails.fullOutputError; docs/adr/ADR-043.md decision 4).
                let unavailable = done && f["result"]["details"].get("fullOutputError").is_some();
                p.complete = done && !unavailable;
                if done && f["isError"] == true {
                    p.activity = Some("tool_error".into());
                }
                *handled = true;
                out.push(p);
                if unavailable {
                    out.push(self.block_gap(&format!("tool/{call}"), offset, OUTPUT_UNAVAILABLE));
                }
            }
        } else if matches!(
            kind,
            "compaction_start" | "compaction_end" | "auto_retry_start" | "auto_retry_end"
        ) {
            self.flush_pending_text(&mut out);
            let mut p = self.part(id.clone(), id, offset, PublicKind::Activity, String::new());
            p.activity = Some(kind.into());
            *handled = true;
            out.push(p);
        }
        out
    }
}

/// The findings of a frame outside the review, for its diagnostic: paths, keys and types only, never a value (not
/// even an unreviewed variant's tag); at most eight, then how many more. Each finding is a line of its own with its key
/// name (a depth or table finding: its path's last name) quoted, so no line forms a `name:` header the shared
/// redaction reads as a credential (T11S1F-101): only a line whose names are themselves secret-like is redacted, alone,
/// by [`redact`] when the diagnostic becomes a part. A name is the frame's to choose: `"` and `\` in it are escaped, and
/// a control character or a line or paragraph separator is `?`, so it can neither close its quotes early nor start a
/// line of its own (T11S1F-200); so is a format character, which could reorder or hide what a terminal shows of the
/// line (PK4A-OBS-001). No keyword of the redaction holds any of these characters, so what is redacted does not change.
fn describe(table: &keys::Table, findings: &[keys::Finding]) -> String {
    const SHOWN: usize = 8;
    /// General_Category Cf (format) of the Unicode Character Database 16.0.0, the locked
    /// `tests/fixtures/terminal-width/ucd/16.0.0/UnicodeData.txt` (CR-028): the bidirectional marks, embeddings,
    /// overrides and isolates, the zero-width characters, the byte order mark, the tags and the rest. Compared as
    /// numbers, so the binary holds no character constant of them.
    fn is_format(c: char) -> bool {
        matches!(
            c as u32,
            0xAD | 0x600..=0x605
                | 0x61C
                | 0x6DD
                | 0x70F
                | 0x890..=0x891
                | 0x8E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
    }
    fn shown(s: &str, cap: usize) -> String {
        let mut end = s.len().min(cap);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::with_capacity(end);
        for c in s[..end].chars() {
            match c {
                '"' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                c if c.is_control() || is_format(c) || matches!(c, '\u{2028}' | '\u{2029}') => {
                    out.push('?')
                }
                c => out.push(c),
            }
        }
        if end < s.len() {
            out.push_str("...");
        }
        out
    }
    let at = |path: &str, key: &str| format!("{}/\"{}\"", shown(path, 128), shown(key, 64));
    let last = |path: &str| {
        let path = shown(path, 128);
        match path.rsplit_once('/') {
            Some((parent, name)) => format!("{parent}/\"{name}\""),
            None => format!("\"{path}\""),
        }
    };
    let items: Vec<String> = findings
        .iter()
        .filter_map(|f| {
            Some(match f {
                keys::Finding::Frame { .. } => return None,
                keys::Finding::Unreviewed { path, key } => {
                    format!("{}: key outside the reviewed set", at(path, key))
                }
                keys::Finding::Type {
                    path,
                    key,
                    want,
                    got,
                } => format!("{}: {got}, reviewed {want}", at(path, key)),
                // The tag the frame carried is a value: only where it sits (T11S1E-105).
                keys::Finding::Variant { path, key, .. } => {
                    format!("{}: unreviewed variant", at(path, key))
                }
                keys::Finding::Missing { path, key } => {
                    format!("{}: required member missing", at(path, key))
                }
                keys::Finding::Depth { path } => {
                    format!("{}: nested deeper than reviewed", last(path))
                }
                keys::Finding::Table { path, why } => format!("{}: {why}", last(path)),
            })
        })
        .collect();
    let mut text = format!(
        "公开流 {UNREVIEWED}：族 {} rev {}；原因：",
        table.family, table.mapping_revision
    );
    for item in items.iter().take(SHOWN) {
        text.push('\n');
        text.push_str(item);
    }
    let more = items.len().saturating_sub(SHOWN);
    if more > 0 {
        text.push_str(&format!("\n+{more}"));
    }
    text
}

fn safe_discriminant(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .map(str::to_owned)
}

fn frame_kind(mode: Mode, frame: &Value) -> String {
    match mode {
        Mode::Claude => {
            let kind = safe_discriminant(&frame["type"]).unwrap_or_else(|| "unknown".into());
            if kind == "system" {
                if let Some(sub) = safe_discriminant(&frame["subtype"]) {
                    return format!("system/{sub}");
                }
            } else if matches!(kind.as_str(), "assistant" | "user")
                && let Some(first) = frame["message"]["content"]
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|c| safe_discriminant(&c["type"]))
            {
                return format!("{kind}/{first}");
            }
            kind
        }
        Mode::CodexAppServer => {
            if let Some(method) = safe_discriminant(&frame["method"]) {
                if matches!(method.as_str(), "item/started" | "item/completed")
                    && let Some(item_type) = safe_discriminant(&frame["params"]["item"]["type"])
                {
                    return format!("{method}/{item_type}");
                }
                method
            } else if !frame["id"].is_null() {
                "jsonrpc_response".into()
            } else {
                "unknown".into()
            }
        }
        Mode::CodexExec => {
            let kind = safe_discriminant(&frame["type"]).unwrap_or_else(|| "unknown".into());
            if matches!(kind.as_str(), "item.started" | "item.completed")
                && let Some(item_type) = safe_discriminant(&frame["item"]["type"])
            {
                return format!("{kind}/{item_type}");
            }
            kind
        }
        Mode::Pi => {
            let kind = safe_discriminant(&frame["type"]).unwrap_or_else(|| "unknown".into());
            if kind == "message_update"
                && let Some(ev) = safe_discriminant(&frame["assistantMessageEvent"]["type"])
            {
                return format!("message_update/{ev}");
            }
            kind
        }
    }
}
fn public_name(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
        .map(|s| redact(s).0)
}
fn public_arguments(v: &Value) -> String {
    // Only the recorded public command/path fields; nested env, headers and arbitrary prompt objects are excluded.
    ["command", "file_path", "path"]
        .into_iter()
        .filter_map(|k| v[k].as_str().map(|s| format!("{k}: {s}")))
        .collect::<Vec<_>>()
        .join("\n")
}
fn public_text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        s.into()
    } else {
        v.as_array()
            .map(|xs| {
                xs.iter()
                    .filter(|v| v["type"] == "text")
                    .filter_map(|v| v["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }
}
/// The session a Claude `system/init` frame names. The frame is reviewed for it and publishes nothing of it.
pub(crate) fn claude_init_session_of(frame: &Value) -> Option<String> {
    if frame.get("type").and_then(Value::as_str) != Some("system")
        || frame.get("subtype").and_then(Value::as_str) != Some("init")
    {
        return None;
    }
    claude_session_of(frame).map(str::to_owned)
}

/// The native session a Claude frame names. An empty one names none.
fn claude_session_of(frame: &Value) -> Option<&str> {
    frame
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|session| !session.is_empty())
}

/// Main-loop only when the key is present and JSON null. An absent key is not null (CTXUSE-R-107).
fn claude_main_loop(frame: &Value) -> bool {
    matches!(frame.get("parent_tool_use_id"), Some(Value::Null))
}

/// DC-LIVESHAPE Amendment 4 D1: Claude's own message for a request that failed (`is_api_error_message` JSON true;
/// _provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl:3, model "<synthetic>", zero usage). No model call
/// produced it, so, like a sub-agent's block, it is no main-loop block: never a usage or context sample, never a model
/// source, and the current sample stays the session's latest real main-loop message. The flag decides, never the model
/// name; a flag of any other type is no such message. Its text is no assistant speech either: `feed_mapped` publishes it
/// as one error diagnostic at its frame, with no model (D2).
fn claude_api_error(frame: &Value) -> bool {
    frame.get("is_api_error_message") == Some(&Value::Bool(true))
}

/// Checked sum of the three context fields. A missing field is unknown, never zero.
/// An explicit zero is a real zero. A sum that does not fit is unknown (CTXUSE-R-107).
fn claude_context_sum(usage: &Value) -> Option<u64> {
    let input = usage.get("input_tokens")?.as_u64()?;
    let created = usage.get("cache_creation_input_tokens")?.as_u64()?;
    let read = usage.get("cache_read_input_tokens")?.as_u64()?;
    input.checked_add(created)?.checked_add(read)
}

/// Two present session sides that differ are a conflict. A missing side neither matches all
/// nor invents a conflict (CTXUSE-R-104).
fn claude_sessions_conflict(sides: &[Option<&str>]) -> bool {
    let mut seen = None;
    for side in sides
        .iter()
        .copied()
        .flatten()
        .filter(|side| !side.is_empty())
    {
        match seen {
            None => seen = Some(side),
            Some(have) if have != side => return true,
            _ => {}
        }
    }
    false
}

fn usage(v: &Value, camel: bool) -> PublicUsage {
    PublicUsage {
        input_tokens: v[if camel { "inputTokens" } else { "input_tokens" }].as_u64(),
        output_tokens: v[if camel {
            "outputTokens"
        } else {
            "output_tokens"
        }]
        .as_u64(),
        total_tokens: v[if camel { "totalTokens" } else { "total_tokens" }].as_u64(),
        ..Default::default()
    }
}
/// A line holding any of these (ASCII case-insensitive) is redacted whole.
const SECRET_KEYWORDS: [&str; 10] = [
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

/// The shared line/part limit and redaction table for the live judge's drift test.
#[doc(hidden)]
pub const fn reread_constants() -> (usize, &'static [&'static str]) {
    (reread::PART, &SECRET_KEYWORDS)
}

fn line_contains_secret(line: &str) -> bool {
    SECRET_KEYWORDS.iter().any(|k| {
        line.as_bytes()
            .windows(k.len())
            .any(|w| w.eq_ignore_ascii_case(k.as_bytes()))
    })
}
/// The one redaction function of both the batch and the streaming path (DC-M4T09b): a line with a secret keyword is
/// replaced whole.
fn redact(text: &str) -> (String, Vec<Range<usize>>) {
    let mut clean = String::new();
    let mut markers = Vec::new();
    redact_into(text, &mut clean, &mut markers);
    (clean, markers)
}
/// Append at the current output byte offset, including when streaming joined several redacted units.
fn redact_into(text: &str, clean: &mut String, markers: &mut Vec<Range<usize>>) {
    redact_with(text, clean, &mut |range| markers.push(range));
}

fn redact_with(text: &str, clean: &mut String, on_marker: &mut dyn FnMut(Range<usize>)) {
    for line in text.split_inclusive('\n') {
        if line_contains_secret(line) {
            let start = clean.len();
            clean.push_str("[redacted]");
            on_marker(start..clean.len());
            if line.ends_with('\n') {
                clean.push('\n');
            }
        } else {
            clean.push_str(line);
        }
    }
}
fn push_marker(clean: &mut String, markers: &mut Vec<Range<usize>>) {
    let start = clean.len();
    clean.push_str("[redacted]");
    markers.push(start..clean.len());
}

pub(crate) type Judgment = (
    Vec<PublicPart>,
    Option<hold::Verdict>,
    Option<reread::RereadJob>,
);
type JobSlot<'a> = (reread::Granted, &'a mut Option<reread::RereadJob>);

pub mod hold;
#[cfg(test)]
mod hold_tests;
pub(crate) mod reread;
#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
#[derive(Debug, Clone, Default)]
pub struct Backpressure(Arc<std::sync::Mutex<Delay>>);
#[derive(Debug, Default)]
struct Delay {
    total: Duration,
    since: Option<Instant>,
    holders: usize,
    #[cfg(debug_assertions)]
    blocks: Vec<BlockSeen>,
    #[cfg(debug_assertions)]
    diagnoses: Vec<DiagnosisSeen>,
}
/// The clock around one [`Blocked`] guard: read just before and just after it was taken, and given back. Raw instants
/// for a test to work out from them what a block may have cost (AC-011-05); nothing of the product reads them.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy)]
pub struct BlockSeen {
    pub taken: (Instant, Instant),
    pub given_back: Option<(Instant, Instant)>,
}
/// The clock around the two readings that the `blocked_ms` of one diagnostic is made of: read just before and just after
/// the one it counts from, and the one it ends at. Raw instants for a test, as [`BlockSeen`]'s are.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy)]
pub struct DiagnosisSeen {
    pub start: (Instant, Instant),
    pub end: (Instant, Instant),
}
impl Backpressure {
    /// Every guard taken so far, in order.
    #[cfg(debug_assertions)]
    pub fn blocks(&self) -> Vec<BlockSeen> {
        let d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        d.blocks.clone()
    }
    /// What each blocking diagnostic was read from so far, in the order they are recorded.
    #[cfg(debug_assertions)]
    pub fn diagnoses(&self) -> Vec<DiagnosisSeen> {
        let d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        d.diagnoses.clone()
    }
    /// A blocking diagnostic was read: it counts from `start` (`None`: nothing was blocked) to now, `before` the clock
    /// just before its end was read.
    #[cfg(debug_assertions)]
    pub fn diagnosed(&self, start: Option<(Instant, Instant)>, before: Instant) {
        let end = (before, Instant::now());
        if let Some(start) = start {
            let mut d = self.0.lock().unwrap_or_else(|e| e.into_inner());
            d.diagnoses.push(DiagnosisSeen { start, end });
        }
    }
    pub fn snapshot(&self) -> (Duration, bool) {
        let d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (
            d.total + d.since.map_or(Duration::ZERO, |t| t.elapsed()),
            d.holders > 0,
        )
    }
    pub fn blocked(&self) -> Blocked {
        #[cfg(debug_assertions)]
        let before = Instant::now();
        let mut d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if d.holders == 0 {
            d.since = Some(Instant::now());
        }
        d.holders += 1;
        #[cfg(debug_assertions)]
        d.blocks.push(BlockSeen {
            taken: (before, Instant::now()),
            given_back: None,
        });
        Blocked {
            pressure: self.clone(),
            #[cfg(debug_assertions)]
            seen: d.blocks.len() - 1,
        }
    }
}
#[derive(Debug)]
pub struct Blocked {
    pressure: Backpressure,
    #[cfg(debug_assertions)]
    seen: usize,
}
impl Drop for Blocked {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        let before = Instant::now();
        let mut d = self.pressure.0.lock().unwrap_or_else(|e| e.into_inner());
        d.holders -= 1;
        if d.holders == 0
            && let Some(t) = d.since.take()
        {
            d.total += t.elapsed();
        }
        #[cfg(debug_assertions)]
        if let Some(seen) = d.blocks.get_mut(self.seen) {
            seen.given_back = Some((before, Instant::now()));
        }
    }
}
/// One attempt's bounded proof of contiguous, committed public bytes. Least recently used first.
#[derive(Debug, Default)]
struct Coverage {
    prefixes: std::collections::VecDeque<Prefix>,
    // A gap can precede the first prefix and outlive any LRU entry. Never evict
    // a gap to make room for another one: that could certify a broken block.
    gaps: BTreeSet<BrokenBlock>,
    gaps_overflowed: bool,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BrokenBlock {
    // Loss and cancellation can occur before the drain knows the attempt.
    Native(String, String),
    // A prior hit may belong to a different block than the submitted part.
    Stored(String),
}

#[derive(Debug)]
struct Prefix {
    native_stream: String,
    block_key: String,
    stream: String,
    next: u64,
    broken: bool,
}

impl Coverage {
    const MAX_ENTRIES: usize = 256;
    const MAX_KEY: usize = 512;

    fn entry(
        &mut self,
        native: &str,
        block: &str,
        stream: &str,
        create: bool,
    ) -> Option<&mut Prefix> {
        if native.len() + block.len() + stream.len() > Self::MAX_KEY {
            return None;
        }
        if let Some(at) = self
            .prefixes
            .iter()
            .position(|e| e.native_stream == native && e.block_key == block && e.stream == stream)
        {
            let entry = self.prefixes.remove(at)?;
            self.prefixes.push_back(entry);
        } else if create {
            if self.prefixes.len() == Self::MAX_ENTRIES {
                self.prefixes.pop_front();
            }
            self.prefixes.push_back(Prefix {
                native_stream: native.into(),
                block_key: block.into(),
                stream: stream.into(),
                next: 0,
                broken: false,
            });
        } else {
            return None;
        }
        self.prefixes.back_mut()
    }

    fn remember_gap(&mut self, block: BrokenBlock) {
        if self.gaps_overflowed {
            return;
        }
        if self.gaps.len() == Self::MAX_ENTRIES {
            self.gaps_overflowed = !self.gaps.contains(&block);
        } else {
            self.gaps.insert(block);
        }
    }

    fn break_block(&mut self, native: &str, block: &str) {
        // A longer block is already ineligible for every prefix.
        if native.len() + block.len() <= Self::MAX_KEY {
            self.remember_gap(BrokenBlock::Native(native.into(), block.into()));
        }
    }

    fn covers(&mut self, part: &PublicPart) -> bool {
        if self.gaps_overflowed
            || part.native_stream.len() + part.block_key.len() + part.stream.len() > Self::MAX_KEY
            || (!self.gaps.is_empty()
                && self.gaps.contains(&BrokenBlock::Native(
                    part.native_stream.clone(),
                    part.block_key.clone(),
                )))
        {
            return false;
        }
        self.entry(&part.native_stream, &part.block_key, &part.stream, false)
            .is_some_and(|e| !e.broken && e.next == part.first_offset)
    }

    fn break_key(&mut self, native: &str, block: &str, stream: &str) {
        if let Some(entry) = self.entry(native, block, stream, true) {
            entry.broken = true;
        }
    }

    fn unsettled(&mut self, item: &Queued) {
        if item.kind == PublicKind::Gap {
            self.break_block(&item.native_stream, &item.block_key);
        } else if item.fact.is_none() && item.sha256.is_some() {
            self.break_key(&item.native_stream, &item.block_key, &item.stream);
        }
    }

    fn lost(&mut self, part: &PublicPart) {
        if part.kind == PublicKind::Gap {
            self.break_block(&part.native_stream, &part.block_key);
        } else if part.is_body() {
            self.break_key(&part.native_stream, &part.block_key, &part.stream);
        }
    }

    fn committed(&mut self, attempt: &str, item: &Queued, row: &Row, prior: bool) {
        let gap = ProducedEventKind::is_public_gap(&row.kind);
        if item.kind == PublicKind::Gap {
            // A prior row can take the place of a gap, but cannot repair its block.
            self.break_block(&item.native_stream, &item.block_key);
        }
        if gap {
            // Charge a matching queued and committed gap only once. A replay
            // exposing a gap on another block must also break that stored block.
            if row.block_id.len() > Self::MAX_KEY {
                self.gaps_overflowed = true;
            } else if item.kind != PublicKind::Gap
                || row.block_id
                    != PublicPart::block_id(attempt, &item.native_stream, &item.block_key)
            {
                self.remember_gap(BrokenBlock::Stored(row.block_id.clone()));
            }
            for entry in &mut self.prefixes {
                if PublicPart::block_id(attempt, &entry.native_stream, &entry.block_key)
                    == row.block_id
                {
                    entry.broken = true;
                }
            }
        }
        if item.sha256.is_none() {
            return;
        }
        let after_gap = !self.gaps.is_empty()
            && row.block_id.len() <= Self::MAX_KEY
            && self
                .gaps
                .contains(&BrokenBlock::Stored(row.block_id.clone()));
        let Some(entry) = self.entry(&item.native_stream, &item.block_key, &item.stream, true)
        else {
            return;
        };
        entry.broken |= after_gap;
        if entry.broken {
            return;
        }
        let Some(end) = item.first_offset.checked_add(item.bytes) else {
            entry.broken = true;
            return;
        };
        if !item.matches_body(attempt, row) {
            entry.broken = true;
        } else if entry.next == item.first_offset {
            entry.next = end;
        } else if !(prior && end <= entry.next) {
            // R-400: only an identical prior occurrence wholly inside the prefix is a no-op.
            entry.broken = true;
        }
    }
}

/// Public output that was not persisted, shared by the reader's publisher and the host's drain and read at process end
/// even if the drain was aborted (M4T09R-300, M4T09R-301).
#[derive(Debug, Clone, Default)]
pub struct Loss(Arc<std::sync::Mutex<LossState>>);
#[derive(Debug, Default)]
struct LossState {
    summary: LossSummary,
    /// Parts handed to the queue and not yet settled by the drain, in queue order.
    queued: std::collections::VecDeque<Queued>,
    /// End facts lost before the drain could store them (FLAKE-25).
    lost_facts: std::collections::VecDeque<(u64, PublicPart)>,
    coverage: Coverage,
    interrupted: bool,
    next: u64,
}
#[derive(Debug)]
struct Queued {
    id: u64,
    offset: u64,
    bytes: u64,
    native_stream: String,
    native_item_id: String,
    part: u64,
    /// The persisted block within this attempt and native stream; delta and completion occurrence IDs may differ.
    block_key: String,
    // Reconciliation must be able to match a committed event after the channel released the body.
    kind: PublicKind,
    stream: String,
    first_offset: u64,
    sha256: Option<String>,
    /// The part, when its fact must survive an interrupted drain (FLAKE-25).
    fact: Option<PublicPart>,
    /// Only set for a needs-coverage write. Leave the original fact intact for FLAKE-25.
    prepared_complete: Option<bool>,
}

impl Queued {
    fn matches_body(&self, attempt: &str, row: &Row) -> bool {
        matches!(
            (self.kind, ProducedEventKind::parse(&row.kind)),
            (PublicKind::Message, Some(ProducedEventKind::PublicMessage))
                | (
                    PublicKind::ToolEnd,
                    Some(ProducedEventKind::PublicToolCompleted)
                )
        ) && row.block_id == PublicPart::block_id(attempt, &self.native_stream, &self.block_key)
            && row.stream.as_deref() == Some(&self.stream)
            && row.first_offset == Some(self.first_offset)
            && row.bytes == Some(self.bytes)
            && row.sha256 == self.sha256
    }

    // Only a covered submission can be downgraded by the writer. During
    // reconciliation a native key alone is not proof that this body committed.
    fn writer_downgraded(&self, attempt: &str, row: &Row) -> bool {
        self.prepared_complete == Some(true) && !row.complete && self.matches_body(attempt, row)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LossSummary {
    /// Lost end facts that no longer fit in the attempt's bounded handover.
    pub facts_evicted: u64,
    /// Completions downgraded for lack of proven coverage. This is not byte loss.
    pub downgraded: u64,
    /// First receive offset of any public output that was dropped or lost.
    pub first_offset: Option<u64>,
    /// Parts the drain dropped with their own gap recorded.
    pub dropped: u64,
    /// Parts lost without a gap of their own: their gap could not be written, the drain never settled them, or they
    /// could not be queued (closed queue, abandoned stream).
    pub unrecorded: u64,
    /// Body bytes of all dropped and lost parts.
    pub bytes: u64,
    /// Native frames whose parts were not published because the public queue had closed (the normaliser still judges
    /// them, DC-S2BP-ONE-VERDICT).
    pub frames_after_close: u64,
}
impl LossSummary {
    /// Whether the loss is recorded nowhere but in a process-end gap.
    pub fn needs_gap(&self) -> bool {
        self.unrecorded > 0 || self.frames_after_close > 0
    }
    fn note(&mut self, offset: u64, bytes: u64) {
        self.first_offset = Some(self.first_offset.map_or(offset, |o| o.min(offset)));
        self.bytes += bytes;
    }
}
impl LossState {
    fn keep(&mut self, id: u64, part: PublicPart) {
        if self.lost_facts.len() == 4096 {
            self.lost_facts.pop_front();
            self.summary.facts_evicted += 1;
        }
        self.lost_facts.push_back((id, part));
    }
}

impl Loss {
    fn state(&self) -> std::sync::MutexGuard<'_, LossState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn enqueue(&self, part: &PublicPart) -> Ticket<'_> {
        // Hash outside the mutex, once, while the publisher still owns the bytes.
        let sha256 = part.is_body().then(|| part.digest());
        let mut s = self.state();
        let id = s.next;
        s.next += 1;
        s.queued.push_back(Queued {
            id,
            offset: part.received_offset,
            bytes: part.text.len() as u64,
            native_stream: part.native_stream.clone(),
            native_item_id: part.native_item_id.clone(),
            part: part.part,
            block_key: part.block_key.clone(),
            kind: part.kind,
            stream: part.stream.clone(),
            first_offset: part.first_offset,
            sha256,
            fact: part.is_end_fact().then(|| part.clone()),
            prepared_complete: None,
        });
        Ticket {
            loss: self,
            id,
            armed: true,
        }
    }
    /// The drain settled the oldest queued part (persisted, or dropped and reported through [`Loss::dropped`]).
    ///
    /// Invariant (M4T09R-504): one task publishes into a channel (the stdout reader, through [`publish`] and
    /// [`try_publish`]) and one drain receives from it, so parts enter `queued` in channel order and the oldest entry is
    /// the part being settled. A second concurrent publisher could interleave enqueue and send, and would need settling
    /// by ticket id.
    pub fn settled(&self) {
        self.state().queued.pop_front();
    }

    /// Each earlier body can displace at most one LRU entry. A completion cannot use a
    /// prefix at risk of eviction before those bodies settle, even across different blocks.
    pub fn prefix_at_risk(&self, part: &PublicPart, earlier_bodies: usize) -> bool {
        let state = self.state();
        let entries = &state.coverage.prefixes;
        let at_risk = (entries.len() + earlier_bodies).saturating_sub(Coverage::MAX_ENTRIES);
        entries.iter().take(at_risk).any(|e| {
            e.native_stream == part.native_stream
                && e.block_key == part.block_key
                && e.stream == part.stream
        })
    }

    /// A missing or timed-out answer proves nothing about the interrupted writer.
    pub fn interrupted(&self) {
        self.state().interrupted = true;
    }

    /// Consume exactly one matching reply in channel order, together with its queue reservation.
    pub fn committed(&self, attempt: &str, hit: &NativeHit) {
        let mut state = self.state();
        if let Some(item) = state.queued.pop_front() {
            if let NativeHit::Fresh(row) = hit
                && item.writer_downgraded(attempt, row)
            {
                state.summary.downgraded += 1;
            }
            state.coverage.committed(
                attempt,
                &item,
                hit.row(),
                matches!(hit, NativeHit::Prior(_)),
            );
        }
    }

    /// Native keys still queued. The process-end gap asks the writer which of these committed.
    pub fn unsettled_native(&self) -> Vec<(String, String, u64)> {
        self.state()
            .queued
            .iter()
            .map(|item| {
                (
                    item.native_stream.clone(),
                    item.native_item_id.clone(),
                    item.part,
                )
            })
            .collect()
    }

    /// Drop every queued entry whose native key committed. Those parts are not lost; a body part whose committed row
    /// is a gap was dropped with its own gap recorded, and counts as dropped (C5SSE-R-353).
    pub fn settle_native(
        &self,
        attempt: &str,
        committed: &[hoh_core::public_output::CommittedPart],
    ) {
        let mut state = self.state();
        let LossState {
            queued,
            coverage,
            summary,
            ..
        } = &mut *state;
        queued.retain(|item| {
            let Some(row) = committed.iter().find(|row| {
                item.native_stream == row.native_stream
                    && item.native_item_id == row.native_item_id
                    && item.part == row.part
            }) else {
                coverage.unsettled(item);
                return true;
            };
            if item.writer_downgraded(attempt, &row.row) {
                summary.downgraded += 1;
            }
            coverage.committed(attempt, item, &row.row, true);
            if row.gap && item.kind != PublicKind::Gap {
                summary.dropped += 1;
                summary.note(item.offset, item.bytes);
            }
            false
        });
    }
    /// The drain dropped a part's body; `gap_recorded` says whether its own gap was written.
    pub fn dropped(&self, part: &PublicPart, gap_recorded: bool) {
        let mut s = self.state();
        s.coverage.lost(part);
        if gap_recorded {
            s.coverage.break_block(&part.native_stream, &part.block_key);
            s.summary.dropped += 1;
        } else {
            s.summary.unrecorded += 1;
            if part.is_end_fact() {
                let queued_id = s
                    .queued
                    .iter()
                    .find(|item| {
                        item.native_stream == part.native_stream
                            && item.native_item_id == part.native_item_id
                            && item.part == part.part
                    })
                    .map(|item| item.id);
                let id = queued_id.unwrap_or_else(|| {
                    let id = s.next;
                    s.next += 1;
                    id
                });
                s.keep(id, part.clone());
            }
        }
        s.summary.note(part.received_offset, part.text.len() as u64);
    }
    fn lost(&self, part: &PublicPart) {
        let mut s = self.state();
        s.coverage.lost(part);
        let id = s.next;
        s.next += 1;
        if part.is_end_fact() {
            s.keep(id, part.clone());
        }
        s.summary.unrecorded += 1;
        s.summary.note(part.received_offset, part.text.len() as u64);
    }
    pub(crate) fn frame_after_close(&self, offset: u64) {
        let mut s = self.state();
        s.summary.frames_after_close += 1;
        s.summary.note(offset, 0);
    }
    /// Everything lost so far; parts still queued count as lost (the drain is gone when this is read).
    pub fn summary(&self) -> LossSummary {
        let s = self.state();
        let mut summary = s.summary.clone();
        for item in &s.queued {
            summary.unrecorded += 1;
            summary.note(item.offset, item.bytes);
        }
        summary
    }
    /// End facts not stored: lost before the drain had them, or still queued (the drain is gone when this is read).
    /// The host keeps them for the attempt's end (FLAKE-25, extending CR-054 section 3.6)
    /// (`Store::keep_unwritten_public`); one the writer stored after all is stored once. A completion, empty or
    /// generated text, cannot overtake an unsettled body of its block (R-100). Keep the queue order of lost facts
    /// too: a cancelled send may have removed the completion from `queued`. Exclusion never settles either part;
    /// both remain in the end gap's count, and no body text is retained here.
    pub fn unsettled_facts(&self) -> Vec<PublicPart> {
        let mut state = self.state();
        let LossState {
            queued,
            lost_facts,
            coverage,
            interrupted,
            summary,
            ..
        } = &mut *state;
        // Use only the identities of still-queued native bodies for FLAKE-25. A later
        // handover must not treat an already-downgraded, eligible fact as a new loss.
        let mut bodies = Vec::new();
        for item in queued.iter() {
            coverage.unsettled(item);
            if item.fact.is_none() {
                bodies.push((item.id, item.native_stream.clone(), item.block_key.clone()));
            }
        }
        let mut facts = Vec::new();
        for (id, part, downgraded) in lost_facts.iter_mut().map(|(id, p)| (*id, p, false)).chain(
            queued.iter_mut().filter_map(|item| {
                Some((
                    item.id,
                    item.fact.as_mut()?,
                    item.prepared_complete == Some(false),
                ))
            }),
        ) {
            if part.complete
                && bodies.iter().any(|(n, native, block)| {
                    *n < id && *native == part.native_stream && *block == part.block_key
                })
            {
                continue;
            }
            if downgraded {
                part.complete = false;
            } else if part.needs_coverage() && (*interrupted || !coverage.covers(part)) {
                part.complete = false;
                summary.downgraded += 1;
            }
            facts.push(part.clone());
        }
        facts
    }
}
/// A part entering the queue: dropped before it is in the channel, it is counted lost.
struct Ticket<'a> {
    loss: &'a Loss,
    id: u64,
    armed: bool,
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut s = self.loss.state();
            if let Some(at) = s.queued.iter().position(|item| item.id == self.id)
                && let Some(item) = s.queued.remove(at)
            {
                if item.kind == PublicKind::Gap {
                    s.coverage.break_block(&item.native_stream, &item.block_key);
                }
                s.summary.unrecorded += 1;
                s.summary.note(item.offset, item.bytes);
                if let Some(fact) = item.fact {
                    s.keep(item.id, fact);
                }
            }
        }
    }
}
#[derive(Debug)]
pub struct Pending {
    id: u64,
    pub part: PublicPart,
    _bytes: OwnedSemaphorePermit,
}
impl Pending {
    /// Recheck the horizon on Busy and on group fallback. A downgrade is irreversible.
    pub fn prepare(&mut self, loss: &Loss) {
        if !self.part.needs_coverage() {
            return;
        }
        let mut state = loss.state();
        // Loss::queued retains reservations through settlement. It includes the entire
        // batch (even after this part), the stash, the channel and any waiting ticket.
        // Under this same lock a lost or cancelled gap already broke its block.
        let part = &mut self.part;
        if state.queued.iter().any(|q| {
            q.kind == PublicKind::Gap
                && q.native_stream == part.native_stream
                && q.block_key == part.block_key
        }) {
            state
                .coverage
                .break_block(&part.native_stream, &part.block_key);
        }
        if !state.coverage.covers(part) {
            part.complete = false;
            state.summary.downgraded += 1;
        }
        if let Some(item) = state.queued.iter_mut().find(|q| q.id == self.id) {
            item.prepared_complete = Some(part.complete);
        }
    }
}
#[derive(Debug)]
pub struct Receiver {
    inner: mpsc::Receiver<Pending>,
    pub backpressure: Backpressure,
    pub loss: Loss,
}
impl Receiver {
    pub async fn recv(&mut self) -> Option<Pending> {
        self.inner.recv().await
    }

    /// A part already queued, if one is. Empty and disconnected are both "nothing waiting": the drain does not wait.
    pub fn try_recv(&mut self) -> Option<Pending> {
        self.inner.try_recv().ok()
    }
}
#[derive(Debug, Clone)]
pub struct Publisher {
    sender: mpsc::Sender<Pending>,
    bytes: Arc<Semaphore>,
    pressure: Backpressure,
    loss: Loss,
    pub mode: Mode,
    /// The admission of the fact the turn's prepare checked, taken at its start (docs/adr/ADR-043.md decision 1).
    admission: Arc<Admission>,
    /// `admission`'s grant for `mode`'s transport.
    authorization: Authorization,
    windows: Option<Arc<dyn WindowSink>>,
}
/// The public channel of a turn that runs on `mode`, admitted by `admission` (the fact F its prepare checked): its
/// authorization is the admission's grant for `mode`'s transport, never a bare version.
pub fn channel(mode: Mode, admission: &Admission) -> (Publisher, Receiver) {
    let (sender, inner) = mpsc::channel(64);
    let pressure = Backpressure::default();
    let loss = Loss::default();
    (
        Publisher {
            sender,
            bytes: Arc::new(Semaphore::new(1 << 20)),
            pressure: pressure.clone(),
            loss: loss.clone(),
            mode,
            admission: Arc::new(admission.clone()),
            authorization: admission.grant(mode.transport()),
            windows: None,
        },
        Receiver {
            inner,
            backpressure: pressure,
            loss,
        },
    )
}
impl Publisher {
    /// The same channel for a turn on `mode`: its authorization is granted again from the start-time admission for
    /// `mode`'s own transport, never carried over from another (docs/adr/ADR-043.md decision 1: an App Server grant
    /// never admits exec; exec is admitted only by its own proof, else unsupported).
    pub fn for_mode(&self, mode: Mode) -> Self {
        let mut p = self.clone();
        p.mode = mode;
        p.authorization = self.admission.grant(mode.transport());
        p
    }
    pub fn observe_windows(&mut self, sink: Arc<dyn WindowSink>) {
        self.windows = Some(sink);
    }
    /// Only the live stdout reader uses this constructor. The replay Judge rebuilds
    /// verdicts from the authorization alone and never inherits the observer.
    pub(crate) fn live_normalizer(&self) -> Normalizer {
        let mut n = Normalizer::admitted_coalescing(self.authorization());
        n.windows = self.windows.clone();
        n
    }
    /// What this channel may publish.
    pub fn authorization(&self) -> &Authorization {
        &self.authorization
    }
    /// Whether the admission proves that a turn on `mode` drops no final-answer display decision
    /// ([`Admission::display_decision_absent`], S2BP-R-302).
    pub fn display_decision_absent(&self, mode: Mode) -> bool {
        self.admission.display_decision_absent(mode.transport())
    }
    pub fn backpressure(&self) -> Backpressure {
        self.pressure.clone()
    }
    /// Whether nobody receives any more.
    pub(crate) fn closed(&self) -> bool {
        self.sender.is_closed()
    }
    pub fn loss(&self) -> Loss {
        self.loss.clone()
    }
    pub async fn send(&self, part: PublicPart) -> Result<(), &'static str> {
        let count = u32::try_from(part.text.len().max(1)).map_err(|_| "public body too large")?;
        if count > 1 << 20 {
            return Err("public body exceeds one segment");
        }
        let mut ticket = self.loss.enqueue(&part);
        let bytes = match self.bytes.clone().try_acquire_many_owned(count) {
            Ok(p) => p,
            Err(_) => {
                let _blocked = self.pressure.blocked();
                self.bytes
                    .clone()
                    .acquire_many_owned(count)
                    .await
                    .map_err(|_| "public queue closed")?
            }
        };
        let pending = Pending {
            id: ticket.id,
            part,
            _bytes: bytes,
        };
        let sent = match self.sender.try_send(pending) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err("public queue closed"),
            Err(mpsc::error::TrySendError::Full(p)) => {
                let _blocked = self.pressure.blocked();
                self.sender.send(p).await.map_err(|_| "public queue closed")
            }
        };
        ticket.armed = sent.is_err();
        sent
    }
    /// Queues without waiting (an abandoned stream cannot wait); what does not fit is counted lost.
    fn try_send(&self, part: PublicPart) -> bool {
        let Ok(count) = u32::try_from(part.text.len().max(1)) else {
            self.loss.lost(&part);
            return false;
        };
        let Ok(bytes) = self.bytes.clone().try_acquire_many_owned(count) else {
            self.loss.lost(&part);
            return false;
        };
        let mut ticket = self.loss.enqueue(&part);
        let sent = self
            .sender
            .try_send(Pending {
                id: ticket.id,
                part,
                _bytes: bytes,
            })
            .is_ok();
        ticket.armed = !sent;
        sent
    }
}

/// Block keys, each with whether it may be named in public (every id in it a safe discriminant: T11S1E-106).
type NamedBlocks = Vec<(String, bool)>;

/// No provider object or exception text is put in a public gap.
pub(crate) fn gap(mode: Mode, offset: u64, reason: &str) -> PublicPart {
    let n = Normalizer::reference(mode);
    let mut p = n.part(
        format!("gap/{offset}/{reason}"),
        format!("gap/{offset}"),
        offset,
        PublicKind::Gap,
        String::new(),
    );
    p.activity = Some(reason.into());
    p.public
}
/// Parts larger than one segment split on UTF-8 boundaries.
fn segments(parts: Vec<RedactedPart>) -> Vec<PublicPart> {
    let mut out = Vec::new();
    for RedactedPart {
        public: part,
        markers,
    } in parts
    {
        if part.text.len() <= 1 << 20 {
            out.push(part);
            continue;
        }
        let mut offset = 0;
        let mut segment = 0;
        while offset < part.text.len() {
            let mut end = (offset + (1 << 20)).min(part.text.len());
            while !part.text.is_char_boundary(end) {
                end -= 1;
            }
            let mut split = part.clone();
            split.native_item_id = format!("{}/segment/{segment}", part.native_item_id);
            split.first_offset += offset as u64;
            split.text = part.text[offset..end].into();
            split.redacted = markers
                .iter()
                .any(|marker| marker.start < end && offset < marker.end);
            split.complete = part.complete && end == part.text.len();
            out.push(split);
            offset = end;
            segment += 1;
        }
    }
    out
}
/// Parts not yet handed to the queue when a publish ends early (closed queue, or the publish dropped on abandon) are
/// counted lost.
struct Unsent<'a> {
    loss: &'a Loss,
    parts: std::vec::IntoIter<PublicPart>,
}
impl Drop for Unsent<'_> {
    fn drop(&mut self) {
        for part in self.parts.by_ref() {
            self.loss.lost(&part);
        }
    }
}
/// Publishes in order, waiting for room. The parts are held by an [`Unsent`] from the call on, so a publish dropped
/// before it is first polled (a biased select that finds abandon latched) counts them lost too (M4T09R-501).
pub(crate) fn publish(
    sender: &Publisher,
    parts: Vec<PublicPart>,
) -> impl Future<Output = Result<(), &'static str>> + '_ {
    let mut unsent = Unsent {
        loss: &sender.loss,
        parts: segments(parts.into_iter().map(Into::into).collect()).into_iter(),
    };
    async move {
        for part in unsent.parts.by_ref() {
            sender.send(part).await?;
        }
        Ok(())
    }
}
/// Publishes without waiting; what does not fit now is counted lost.
pub(crate) fn try_publish(sender: &Publisher, parts: Vec<PublicPart>) {
    let mut unsent = Unsent {
        loss: &sender.loss,
        parts: segments(parts.into_iter().map(Into::into).collect()).into_iter(),
    };
    for part in unsent.parts.by_ref() {
        if !sender.try_send(part) {
            break;
        }
    }
}

/// Let the host's debug drain tests exercise the same pre-ticket loss as an abandoned reader.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn debug_try_publish(sender: &Publisher, part: PublicPart) {
    try_publish(sender, vec![part]);
}
