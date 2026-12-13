//! Whitelisted public output carried from a native transport to the single persistence writer.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicKind {
    Message,
    ToolStart,
    ToolEnd,
    Activity,
    Gap,
    Diagnostic,
}
impl PublicKind {
    pub fn event_kind(self) -> &'static str {
        self.produced_kind().as_str()
    }

    pub const fn produced_kind(self) -> crate::kinds::ProducedEventKind {
        crate::kinds::ProducedEventKind::from_public_kind(self)
    }
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PublicUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub context_limit: Option<u64>,
}
/// The activity of a held final answer's registration (CR-054 section 3.6, M4-T11 S2-b' fix 1): a `public.diagnostic`
/// with no body stored at the answer's first frame on its block, and of the one `public.gap` the attempt's end writes on
/// that block when nothing complete came on it ([`PublicPart::is_withheld_registration`]).
pub const WITHHELD: &str = "final_answer_withheld";
/// No arbitrary provider object crosses this boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublicPart {
    pub native_stream: String,
    pub native_item_id: String,
    pub part: u64,
    pub received_offset: u64,
    pub block_key: String,
    pub stream: String,
    pub first_offset: u64,
    pub kind: PublicKind,
    pub speaker: Option<String>,
    pub name: Option<String>,
    pub text: String,
    pub activity: Option<String>,
    pub model: Option<String>,
    pub usage: Option<PublicUsage>,
    pub redacted: bool,
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withheld_bytes: Option<u64>,
    /// In-process return slot on the copy submitted to the writer. Never part of a native or wire fact.
    #[doc(hidden)]
    #[serde(skip)]
    pub write_receipt: Option<std::sync::Arc<std::sync::OnceLock<NativeHit>>>,
}
impl PublicPart {
    pub fn is_body(&self) -> bool {
        matches!(self.kind, PublicKind::Message | PublicKind::ToolEnd)
    }

    /// BR-9.1: whole first parts and the two generated display notices need no preceding body.
    pub fn needs_coverage(&self) -> bool {
        self.is_body()
            && self.complete
            && self.first_offset > 0
            && !matches!(
                self.activity.as_deref(),
                Some("final_answer_replaced" | "final_answer_blocked")
            )
    }

    pub fn block_id(attempt: &str, native_stream: &str, block_key: &str) -> String {
        crate::ids::child_id(attempt, &format!("public/{native_stream}/{block_key}"))
    }

    pub fn digest(&self) -> String {
        digest(&self.text)
    }

    /// Parts eligible for an interrupted drain's end handover (FLAKE-25). Every empty part is a fact, regardless of
    /// kind/activity: messages (including completion markers), tool boundaries, activities, gaps and diagnostics
    /// carry metadata or boundaries without native body text. Generated diagnostics include held registrations,
    /// frame counts and notices; nonempty native error text remains a body. The two final-answer notices contain
    /// generated text, never the withheld native body. Eligibility alone does not permit completion: a complete
    /// part, empty or not, is withheld from handover while an earlier body of its block remains queued (R-100).
    /// That completion and the unwritten body both remain in the end gap's loss count; other body text stays in
    /// the bounded public drain.
    pub fn is_end_fact(&self) -> bool {
        self.kind == PublicKind::Gap
            || (self.kind == PublicKind::Diagnostic && self.activity.as_deref() != Some("error"))
            || self.text.is_empty()
            || (self.kind == PublicKind::Message
                && self.complete
                && matches!(
                    self.activity.as_deref(),
                    Some("final_answer_replaced" | "final_answer_blocked")
                ))
    }

    /// Whether this is a held final answer's registration ([`WITHHELD`]): a diagnostic with no body, never complete.
    pub fn is_withheld_registration(&self) -> bool {
        self.kind == PublicKind::Diagnostic
            && self.activity.as_deref() == Some(WITHHELD)
            && self.text.is_empty()
            && !self.complete
    }
}
/// A public part whose body the drain could not store, recorded as a gap in its place (M4T09R-201). `part` names the
/// dropped occurrence (its text is not carried); `details` are non-secret storage facts (bytes, an error code).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublicDrop {
    pub part: PublicPart,
    pub dropped_bytes: u64,
    pub reason: String,
    pub details: serde_json::Map<String, serde_json::Value>,
}
/// Facts from the actual event, including on replay. Non-body events may lack text coordinates or a digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub seq: i64,
    pub kind: String,
    pub block_id: String,
    pub stream: Option<String>,
    pub first_offset: Option<u64>,
    /// Length of inline UTF-8 text or the sum of segment lengths (R-400).
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeHit {
    Fresh(Row),
    Prior(Row),
}

impl NativeHit {
    pub fn row(&self) -> &Row {
        match self {
            Self::Fresh(row) | Self::Prior(row) => row,
        }
    }
}

/// A native part the store already committed (end-of-stream reconciliation, DC-C5SSE): its key, and whether what
/// it committed is a gap event, i.e. its body was dropped with its own gap recorded (C5SSE-R-353).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedPart {
    pub native_stream: String,
    pub native_item_id: String,
    pub part: u64,
    pub gap: bool,
    pub row: Row,
}

/// The process-end gap of an attempt's public stream: why it ended early and what of it no gap of its own records
/// (M4T09R-301). The store builds its event, with the attempt's identity, in the attempt's end transaction
/// (DC-M4T09c).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicEndGap {
    pub reason: String,
    pub first_dropped_offset: Option<u64>,
    pub dropped_parts: u64,
    pub unrecorded_parts: u64,
    pub dropped_bytes: u64,
    pub frames_after_close: u64,
    /// Lost end facts evicted before handover, already included in the unrecorded count.
    #[serde(default)]
    pub facts_evicted: u64,
    /// Why `unrecorded_parts` is only an upper bound: the end-of-stream reconciliation of committed parts failed,
    /// passed its deadline or had no store to ask. The committed gap event carries it as `unrecorded_upper_bound`
    /// (C5SSE-R-450). `None`: the count is exact, and the event has no such field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrecorded_upper_bound: Option<String>,
}
