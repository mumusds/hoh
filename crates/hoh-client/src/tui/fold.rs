//! Pure fold of committed run events into one projection (AC-010-04, ADR-041).
//!
//! The function reads values only. It does not open SQLite, speak HTTP, or write a terminal.
//! A seq already folded is left as the first write (at-least-once delivery of the same event).

use serde_json::Value;
use std::collections::BTreeMap;

/// One committed seq after folding. Unknown kinds keep the seq and the code `UI_UNKNOWN_EVENT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeqView {
    pub kind: String,
    pub code: Option<&'static str>,
    /// Visible text. Control bytes are tokens, never a raw ESC.
    pub text: String,
    pub(super) summary_truncated: bool,
    pub mode_to: Option<String>,
    pub pending_to: Option<String>,
    pub input_id: Option<String>,
    pub input_state: Option<String>,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub boundary: Option<String>,
    pub reason: Option<String>,
    /// Public blocks keep `payload.block_id`. Every other kind is `event:<project_id>:<seq>:0`.
    pub block_id: String,
    /// What C2 reads of this event, when it is a decision event or one of its effects (CR-051).
    pub decision: Option<super::decisions::DecisionFact>,
}

/// Maximum number of input-state descriptions retained in the client projection cache (CTO Q6, M4T02S3-102).
/// When exceeded, the oldest entries (by committed `last_seq`) are evicted so newest inputs are never dropped.
pub const MAX_INPUT_CACHE: usize = 1000;

/// One input accumulated across its events, in seq order.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InputView {
    pub path: Vec<String>,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub boundary: Option<String>,
    pub reason: Option<String>,
    /// Greatest committed event seq reflected in this input's view (ordering and oldest-first cache eviction).
    pub last_seq: i64,
}

impl InputView {
    /// Derive an [`InputView`] from one server-reconstructed [`InputStateItem`] at watermark H
    /// (CR-028 C3 / Q6). The path follows M3's linear input state machine; subsequent SSE events
    /// with `seq > H` fold incrementally onto this view.
    pub fn from_page_item(item: &hoh_core::persistence::InputStateItem) -> Self {
        let path = match item.state.as_str() {
            "QUEUED" => vec!["QUEUED".to_owned()],
            "DELIVERED" => vec!["QUEUED".to_owned(), "DELIVERED".to_owned()],
            "APPLIED" => vec![
                "QUEUED".to_owned(),
                "DELIVERED".to_owned(),
                "APPLIED".to_owned(),
            ],
            "REJECTED" => vec!["QUEUED".to_owned(), "REJECTED".to_owned()],
            other if !other.is_empty() => vec![other.to_owned()],
            _ => Vec::new(),
        };
        Self {
            path,
            role: item.role.clone(),
            role_epoch: item.role_epoch,
            boundary: item.boundary.clone(),
            reason: item.rejection_reason.clone(),
            last_seq: item.last_seq.max(item.accept_seq),
        }
    }

    /// [`Self::line_in`] with the auto icons, as the fold tests read it.
    #[cfg(test)]
    pub fn line(&self, id: &str) -> String {
        self.line_in(id, super::icons::IconSet::Auto)
    }

    /// `输入 {id} {QUEUED→…} role=… epoch=… boundary=…` and ` reason=` when one was recorded; the transitions
    /// joined by the `icons` arrow.
    pub fn line_in(&self, id: &str, icons: super::icons::IconSet) -> String {
        let path = if self.path.is_empty() {
            "无".to_owned()
        } else {
            self.path.join(super::icons::Icon::Arrow.glyph(icons))
        };
        let epoch = self
            .role_epoch
            .map(|epoch| epoch.to_string())
            .unwrap_or_else(|| "无".to_owned());
        let mut line = format!(
            "输入 {id} {path} role={} epoch={epoch} boundary={}",
            self.role.as_deref().unwrap_or("无"),
            self.boundary.as_deref().unwrap_or("无"),
        );
        if let Some(reason) = &self.reason {
            line.push_str(" reason=");
            line.push_str(reason);
        }
        line
    }
}

/// Received facts for one input. A page covers only this ID through its own H; unrelated
/// refreshes cannot advance that coverage. Eviction drops this ID’s base and deltas together.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct InputFacts {
    base: Option<(i64, hoh_core::persistence::InputStateItem)>,
    delta: Option<InputDelta>,
}

/// One sufficient statistic per ID. Reservation/release cycles can be
/// arbitrarily long. For each metadata field we need only its last write.
/// Transition order is by seq, independent of arrival order. Each state in
/// the linear input state machine is entered at most once.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct InputDelta {
    latest: i64,
    transitions: BTreeMap<i64, String>,
    role: Option<(i64, String)>,
    epoch: Option<(i64, i64)>,
    boundary: Option<(i64, String)>,
    reason: Option<(i64, String)>,
}

fn remember<T: Clone>(slot: &mut Option<(i64, T)>, seq: i64, value: Option<&T>) {
    if let Some(value) = value
        && slot.as_ref().is_none_or(|(old, _)| *old < seq)
    {
        *slot = Some((seq, value.clone()));
    }
}

impl InputDelta {
    fn push(&mut self, seq: i64, fact: &SeqView) {
        self.latest = self.latest.max(seq);
        if let Some(state) = &fact.input_state
            && !self.transitions.values().any(|s| s == state)
        {
            self.transitions.insert(seq, state.clone());
        }
        remember(&mut self.role, seq, fact.role.as_ref());
        remember(&mut self.epoch, seq, fact.role_epoch.as_ref());
        remember(&mut self.boundary, seq, fact.boundary.as_ref());
        if fact.kind == "input.rejected" {
            remember(&mut self.reason, seq, fact.reason.as_ref());
        }
    }

    fn cover(&mut self, h: i64) {
        self.transitions.retain(|seq, _| *seq > h);
        self.role.take_if(|(seq, _)| *seq <= h);
        self.epoch.take_if(|(seq, _)| *seq <= h);
        self.boundary.take_if(|(seq, _)| *seq <= h);
        self.reason.take_if(|(seq, _)| *seq <= h);
    }
}

impl InputFacts {
    fn view(&self, cached_base: Option<&InputView>) -> InputView {
        let mut input = cached_base.cloned().unwrap_or_default();
        if let Some(d) = &self.delta {
            input.last_seq = input.last_seq.max(d.latest);
            for state in d.transitions.values() {
                if input.path.last() != Some(state) {
                    input.path.push(state.clone());
                }
            }
            if let Some((_, role)) = &d.role {
                input.role = Some(role.clone());
            }
            if let Some((_, epoch)) = d.epoch {
                input.role_epoch = Some(epoch);
            }
            if let Some((_, boundary)) = &d.boundary {
                input.boundary = Some(boundary.clone());
            }
            if let Some((_, reason)) = &d.reason {
                input.reason = Some(reason.clone());
            }
        }
        input
    }
}

/// The projection of every seq folded so far. Pending mode does not replace the applied mode.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Projection {
    pub applied_mode: Option<String>,
    pub pending_mode: Option<String>,
    pub seqs: BTreeMap<i64, SeqView>,
    pub inputs: BTreeMap<String, InputView>,
    /// Order on admission so a frame can seek directly to its input band.
    input_order: Vec<(i64, String)>,
    pub seed_watermark: Option<i64>,
    /// One independently covered base per resident ID (ADR-041 d27).
    input_facts: BTreeMap<String, InputFacts>,
    /// Materialized bases for visible inputs only (at most MAX_INPUT_CACHE). Reused across SSE
    /// folds; a covering page invalidates its cached base before the next fold.
    pub seeded_inputs: BTreeMap<String, InputView>,
    /// Admission evictions and rejected older inputs, surfaced in the history footer.
    pub evicted_inputs: usize,
    #[cfg(test)]
    input_capacity: Option<usize>,
}

#[cfg(any(test, debug_assertions))]
impl Projection {
    #[cfg(debug_assertions)]
    pub(super) fn input_index_counts(&self) -> [usize; 3] {
        [
            self.input_order.len(),
            self.input_order.capacity(),
            self.input_order.iter().map(|(_, id)| id.capacity()).sum(),
        ]
    }

    pub(super) fn input_counts(&self) -> [usize; 3] {
        [
            self.input_facts.len(),
            self.input_facts
                .values()
                .filter(|f| f.base.is_some())
                .count(),
            self.input_facts
                .values()
                .filter(|f| f.delta.is_some())
                .count(),
        ]
    }
}

#[cfg(test)]
impl Projection {
    pub(super) fn input_stats(&self, id: &str) -> (usize, usize, Option<i64>, Option<&str>) {
        let facts = &self.input_facts[id];
        (
            self.input_facts.len(),
            usize::from(facts.delta.is_some()),
            facts.base.as_ref().map(|(h, _)| *h),
            facts
                .base
                .as_ref()
                .and_then(|(_, b)| b.rejection_source.as_ref().map(|s| s.event_id.as_str())),
        )
    }
}

impl Projection {
    /// Exercise the same store with small caps in model tests; production always uses 1000.
    #[cfg(test)]
    pub(super) fn set_input_capacity_for_test(&mut self, capacity: usize) {
        assert!((1..=MAX_INPUT_CACHE).contains(&capacity));
        self.input_capacity = Some(capacity);
        self.recompute();
    }

    /// Merge an input page into the received facts (DC-M4T02S3a). Covered IDs take the page's
    /// base at H and retain deltas above H; omitted IDs keep their own base and all deltas.
    /// Rank only after folding, so a recent delta protects its input's historical base too.
    pub fn seed_inputs(&mut self, watermark: i64, items: &[hoh_core::persistence::InputStateItem]) {
        self.seed_watermark = Some(watermark);
        self.merge_input_page(watermark, items);
    }

    pub(super) fn merge_input_page(
        &mut self,
        watermark: i64,
        items: &[hoh_core::persistence::InputStateItem],
    ) {
        for item in items {
            if !self.admit(&item.input_id, item.last_seq.max(item.accept_seq)) {
                continue;
            }
            let facts = self.input_facts.entry(item.input_id.clone()).or_default();
            if facts.base.as_ref().is_none_or(|(h, _)| watermark >= *h) {
                facts.base = Some((watermark, item.clone()));
                facts.delta.take_if(|d| d.latest <= watermark);
                if let Some(d) = &mut facts.delta {
                    d.cover(watermark);
                }
                self.seeded_inputs
                    .insert(item.input_id.clone(), InputView::from_page_item(item));
                self.update_input(&item.input_id);
            }
        }
    }

    /// Seed the first input-history page for `requested_watermark` (CTO Q6). Ignores pages whose
    /// `page.watermark != requested_watermark` without touching existing state.
    pub fn seed_inputs_page(
        &mut self,
        requested_watermark: i64,
        page: &hoh_core::persistence::InputsPage,
    ) -> bool {
        if page.watermark != requested_watermark {
            return false;
        }
        self.seed_inputs(requested_watermark, &page.items);
        true
    }

    /// Append a follow-up input-history page loaded on scroll for `requested_watermark` (CTO Q6).
    /// Ignores pages whose `page.watermark != requested_watermark` or that do not match the active
    /// `seed_watermark`. Keeps the cache `<= MAX_INPUT_CACHE` by evicting the oldest entries.
    pub fn append_inputs_page(
        &mut self,
        requested_watermark: i64,
        page: &hoh_core::persistence::InputsPage,
    ) -> bool {
        if page.watermark != requested_watermark || self.seed_watermark != Some(requested_watermark)
        {
            return false;
        }
        self.merge_input_page(requested_watermark, &page.items);
        true
    }

    /// Fold `events` into this projection. A seq already present is unchanged.
    #[cfg(test)]
    pub fn absorb_all(&mut self, events: &[Value]) {
        let mut changed = false;
        for event in events {
            let Some(seq) = event["seq"].as_i64() else {
                continue;
            };
            if self.seqs.contains_key(&seq) {
                continue;
            }
            let view = view_of(event);
            self.remember_input(seq, &view);
            self.seqs.insert(seq, view);
            changed = true;
        }
        if changed {
            self.recompute();
        }
    }

    fn remember_input(&mut self, seq: i64, fact: &SeqView) {
        if let Some(id) = &fact.input_id {
            if !self.admit(id, seq) {
                return;
            }
            let facts = self.input_facts.entry(id.clone()).or_default();
            if facts.base.as_ref().is_none_or(|(h, _)| seq > *h) {
                facts.delta.get_or_insert_default().push(seq, fact);
                self.update_input(id);
            }
        }
    }

    #[cfg(test)]
    fn recompute(&mut self) {
        self.applied_mode = None;
        self.pending_mode = None;
        for fact in self.seqs.values() {
            if let Some(mode) = &fact.mode_to {
                self.applied_mode = Some(mode.clone());
                if self.pending_mode.as_ref() == Some(mode) {
                    self.pending_mode = None;
                }
            }
            if let Some(pending) = &fact.pending_to {
                self.pending_mode = Some(pending.clone());
            }
        }
    }

    // Rank before allocation. An old page cannot displace a newer live input, and
    // an evicted id has no tombstone or retained state outside these three maps.
    fn admit(&mut self, id: &str, seq: i64) -> bool {
        #[cfg(test)]
        let cap = self.input_capacity.unwrap_or(MAX_INPUT_CACHE);
        #[cfg(not(test))]
        let cap = MAX_INPUT_CACHE;
        if self.inputs.len() < cap || self.inputs.contains_key(id) {
            return true;
        }
        let Some((first, old)) = self.input_order.first() else {
            return false;
        };
        self.evicted_inputs = self.evicted_inputs.saturating_add(1);
        if (seq, id) <= (*first, old.as_str()) {
            return false;
        }
        let (_, old) = self.input_order.remove(0);
        self.inputs.remove(&old);
        self.seeded_inputs.remove(&old);
        self.input_facts.remove(&old);
        true
    }

    fn update_input(&mut self, id: &str) {
        let view = self.input_facts[id].view(self.seeded_inputs.get(id));
        if let Some(old) = self.inputs.get(id) {
            let at = self
                .input_order
                .partition_point(|(s, key)| (*s, key.as_str()) < (old.last_seq, id));
            self.input_order.remove(at);
        }
        let at = self
            .input_order
            .partition_point(|(s, key)| (*s, key.as_str()) < (view.last_seq, id));
        self.input_order.insert(at, (view.last_seq, id.to_owned()));
        self.inputs.insert(id.to_owned(), view);
    }

    pub(super) fn input_at(&self, i: usize) -> Option<&str> {
        self.input_order.get(i).map(|(_, id)| id.as_str())
    }
    pub(super) fn needs_base(&self, id: &str) -> bool {
        self.input_facts.get(id).is_some_and(|f| {
            f.base.is_none()
                && f.delta
                    .as_ref()
                    .and_then(|d| d.transitions.values().next())
                    .map(String::as_str)
                    != Some("QUEUED")
        })
    }

    pub(super) fn missing_base(&self) -> Option<&str> {
        self.inputs
            .keys()
            .find(|id| self.needs_base(id))
            .map(String::as_str)
    }

    /// The history reader inserts only the event projection. Only live admission
    /// advances the per-input state and the applied/pending mode.
    pub(super) fn insert_view(&mut self, seq: i64, view: SeqView, live: bool) {
        if live {
            self.remember_input(seq, &view);
            if let Some(mode) = &view.mode_to {
                self.applied_mode = Some(mode.clone());
                self.pending_mode = None;
            }
            if let Some(mode) = &view.pending_to {
                self.pending_mode = Some(mode.clone());
            }
        }
        self.seqs.insert(seq, view);
    }
}

/// Fold `events` from an empty projection.
#[cfg(test)]
pub fn fold_events(events: &[Value]) -> Projection {
    let mut folded = Projection::default();
    folded.absorb_all(events);
    folded
}

/// One public event body stays in the payload only up to this size (CR-028). A longer body is an
/// object; this fold shows a block reference and does not read it (that read is M4-T05).
const INLINE_BYTES: usize = 16 * 1024;

pub(super) fn view_of(event: &Value) -> SeqView {
    let kind = event["kind"].as_str().unwrap_or("").to_owned();
    let payload = &event["payload"];
    let (text, summary_truncated) = shown_text(&kind, payload);
    let known = !hoh_core::kinds::EventKind::from_wire(&kind).is_unknown();
    // Reservation and release are routing activity. They are not QUEUED, DELIVERED,
    // APPLIED or REJECTED, even when the payload carries `to` or a release reason.
    let input_state = if matches!(kind.as_str(), "input.reserved" | "input.released") {
        None
    } else if kind.starts_with("input.") {
        payload["to"].as_str().map(str::to_owned).or_else(|| {
            Some(
                match kind.as_str() {
                    "input.queued" => "QUEUED",
                    "input.delivered" => "DELIVERED",
                    "input.applied" => "APPLIED",
                    "input.rejected" => "REJECTED",
                    _ => return None,
                }
                .to_owned(),
            )
        })
    } else {
        None
    };
    SeqView {
        code: if known {
            None
        } else {
            Some("UI_UNKNOWN_EVENT")
        },
        mode_to: (kind == "run.mode_changed")
            .then(|| payload["to"].as_str().map(str::to_owned))
            .flatten(),
        pending_to: (kind == "run.mode_change_pending")
            .then(|| payload["to"].as_str().map(str::to_owned))
            .flatten(),
        input_id: payload["input_id"].as_str().map(str::to_owned),
        input_state,
        role: payload["target_role"]
            .as_str()
            .or_else(|| payload["role"].as_str())
            .map(str::to_owned),
        role_epoch: payload["role_epoch"].as_i64(),
        boundary: payload["boundary"].as_str().map(str::to_owned),
        reason: if kind == "input.rejected" {
            payload["reason"].as_str().map(str::to_owned)
        } else {
            None
        },
        block_id: block_identity(event, &kind),
        decision: super::decisions::fact_of(
            &kind,
            event["event_id"].as_str().unwrap_or_default(),
            payload,
        ),
        kind,
        text,
        summary_truncated,
    }
}

/// Anchor identity. A public block uses its payload id (`<input_id>/public`,
/// `<attempt_id>/public/...`). Anything else is `event:<project_id>:<seq>:0` from the SSE event.
fn block_identity(event: &Value, kind: &str) -> String {
    let seq = event["seq"].as_i64().unwrap_or(0);
    if kind.starts_with("public.")
        && let Some(id) = event["payload"]["block_id"]
            .as_str()
            .filter(|id| !id.is_empty())
    {
        return id.to_owned();
    }
    let project = event["project_id"].as_str().unwrap_or("");
    format!("event:{project}:{seq}:0")
}

/// What the Workspace may show. `public.message` uses `text` when that field is present and at
/// most [`INLINE_BYTES`]; otherwise the line names `block_id` and leaves the body for a later read.
/// Any other kind prefers `summary`, then a short `text`/`message`/`body`.
fn shown_text(kind: &str, payload: &Value) -> (String, bool) {
    if kind == "public.message" {
        return (message_line(payload), false);
    }
    if let Some(summary) = payload["summary"].as_str() {
        // E and SSE admit one oversize event. Reserve room for the row
        // heading and bound even the escaped form of a hostile summary.
        const LIMIT: usize = crate::block_action::MAX_CACHED_BODY_BYTES - 1024;
        if summary.len() <= LIMIT {
            let mut text = visible_until(summary, LIMIT);
            if text.len() <= LIMIT {
                text.shrink_to_fit();
                return (text, false);
            }
        }
        let mut prefix = visible(&summary[..summary.floor_char_boundary(512)]);
        prefix.push_str("…[摘要过长，仅显示前段]");
        return (prefix, true);
    }
    if let Some(text) = payload_body(payload)
        && text.len() <= INLINE_BYTES
    {
        return (visible(text), false);
    }
    (
        block_reference(payload).unwrap_or_else(|| kind.to_owned()),
        false,
    )
}

fn message_line(payload: &Value) -> String {
    match payload["text"].as_str() {
        Some(text) if text.len() <= INLINE_BYTES => visible(text),
        _ => block_reference(payload).unwrap_or_else(|| "块引用 无".to_owned()),
    }
}

fn payload_body(payload: &Value) -> Option<&str> {
    payload["text"]
        .as_str()
        .or_else(|| payload["message"].as_str())
        .or_else(|| payload["body"].as_str())
}

fn block_reference(payload: &Value) -> Option<String> {
    payload["block_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(|id| format!("块引用 {}", visible(id)))
}

/// ESC, OSC (`ESC ]`) and other C0/DEL as visible tokens. The result holds no raw ESC.
pub fn visible(text: &str) -> String {
    visible_until(text, usize::MAX)
}

/// Stop after the first token that takes the escaped string over the limit.
fn visible_until(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&']') {
                chars.next();
                out.push_str("<OSC>");
            } else {
                out.push_str("<ESC>");
            }
        } else if (c as u32) < 0x20 || c == '\u{7f}' {
            out.push_str(&format!("<C0:{:02X}>", u32::from(c)));
        } else {
            out.push(c);
        }
        if out.len() > limit {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(seq: i64, kind: &str, payload: Value) -> Value {
        json!({"seq": seq, "kind": kind, "payload": payload})
    }

    fn fixture() -> Vec<Value> {
        let mut events = vec![
            ev(1, "public.message", json!({"text": "hello"})),
            ev(
                2,
                "run.mode_changed",
                json!({"from": "AUTO", "to": "BUILD"}),
            ),
            ev(
                3,
                "run.mode_change_pending",
                json!({"from": "BUILD", "to": "PLAN"}),
            ),
            ev(
                4,
                "input.queued",
                json!({"input_id": "in-a", "to": "QUEUED", "target_role": "commander", "role_epoch": 3}),
            ),
            ev(
                5,
                "input.delivered",
                json!({"input_id": "in-a", "to": "DELIVERED", "boundary": "turn"}),
            ),
            ev(
                6,
                "input.applied",
                json!({"input_id": "in-a", "to": "APPLIED"}),
            ),
            ev(
                7,
                "input.queued",
                json!({"input_id": "in-b", "to": "QUEUED", "target_role": "commander", "role_epoch": 3}),
            ),
            ev(
                8,
                "input.rejected",
                json!({"input_id": "in-b", "to": "REJECTED", "reason": "refused", "role": "commander", "role_epoch": 4, "boundary": "next_attempt"}),
            ),
            ev(
                9,
                "public.message",
                json!({"text": "\u{1b}[31mred\u{1b}]0;title\u{7}"}),
            ),
            ev(10, "widget.frobnicate", json!({"text": "nope"})),
        ];
        for seq in 11..=20 {
            events.push(ev(seq, &format!("probe.{seq}"), json!({"n": seq})));
        }
        events
    }

    fn fold_chunks(events: &[Value], size: usize) -> Projection {
        let mut folded = Projection::default();
        for chunk in events.chunks(size) {
            folded.absorb_all(chunk);
        }
        folded
    }

    #[test]
    fn test_010_04_projection_fold_matches_across_replay_batch_and_increment() {
        let events = fixture();
        let full = fold_events(&events);
        assert_eq!(
            full.applied_mode.as_deref(),
            Some("BUILD"),
            "pending must not replace the applied mode: {full:?}"
        );
        assert_eq!(full.pending_mode.as_deref(), Some("PLAN"), "{full:?}");
        assert_eq!(full.seqs.len(), 20, "{full:?}");
        assert!(full.seqs.keys().copied().eq(1..=20));

        let by_three = fold_chunks(&events, 3);
        let mut split = Projection::default();
        split.absorb_all(&events[..8]);
        split.absorb_all(&events[8..]);
        let mut snapshot = fold_events(&events[..10]);
        snapshot.absorb_all(&events[10..]);
        let mut replay = events.clone();
        replay.push(events[4].clone());
        replay.push(events[9].clone());
        let replayed = fold_events(&replay);
        assert_eq!(full, by_three);
        assert_eq!(full, split);
        assert_eq!(full, snapshot);
        assert_eq!(full, replayed);

        let unknown = &full.seqs[&10];
        assert_eq!(unknown.kind, "widget.frobnicate");
        assert_eq!(unknown.code, Some("UI_UNKNOWN_EVENT"));
        assert_eq!(full.seqs[&11].code, Some("UI_UNKNOWN_EVENT"));
        assert_eq!(full.seqs[&2].code, None, "a known kind is not unknown");

        let shown = &full.seqs[&9].text;
        assert!(shown.contains("<ESC>"), "{shown}");
        assert!(shown.contains("<OSC>"), "{shown}");
        assert!(shown.contains("<C0:07>"), "{shown}");
        assert!(!shown.contains('\u{1b}'), "{shown}");
        let dumped = format!("{full:?}");
        assert!(!dumped.contains('\u{1b}'), "folded strings keep no raw ESC");

        let a = &full.inputs["in-a"];
        assert_eq!(a.path, ["QUEUED", "DELIVERED", "APPLIED"]);
        assert_eq!(a.role.as_deref(), Some("commander"));
        assert_eq!(a.role_epoch, Some(3));
        assert_eq!(a.boundary.as_deref(), Some("turn"));
        assert_eq!(a.reason, None);
        let b = &full.inputs["in-b"];
        assert_eq!(b.path, ["QUEUED", "REJECTED"]);
        assert_eq!(b.role.as_deref(), Some("commander"));
        assert_eq!(b.role_epoch, Some(4));
        assert_eq!(b.boundary.as_deref(), Some("next_attempt"));
        assert_eq!(b.reason.as_deref(), Some("refused"));
        assert_eq!(
            a.line("in-a"),
            "输入 in-a QUEUED→DELIVERED→APPLIED role=commander epoch=3 boundary=turn"
        );
        assert_eq!(
            b.line("in-b"),
            "输入 in-b QUEUED→REJECTED role=commander epoch=4 boundary=next_attempt reason=refused"
        );
        assert_eq!(
            full.seqs[&1].text, "hello",
            "a public message without controls is kept"
        );
    }

    /// M4A-003. Reservation and release are routing activity. A later APPLIED keeps no
    /// rejection reason; only `input.rejected` records one. Not TEST-010-02 evidence:
    /// that id belongs on the tui-pty check.
    #[test]
    fn reservation_cycle_ends_applied_without_a_rejection_reason() {
        let events = vec![
            ev(
                1,
                "input.queued",
                json!({"input_id": "I", "to": "QUEUED", "target_role": "developer", "role_epoch": 1}),
            ),
            ev(
                2,
                "input.reserved",
                json!({"input_id": "I", "attempt_id": "A1", "boundary": "next_attempt"}),
            ),
            ev(
                3,
                "input.released",
                json!({"input_id": "I", "attempt_id": "A1", "reason": "attempt_not_started"}),
            ),
            ev(
                4,
                "input.reserved",
                json!({"input_id": "I", "attempt_id": "A2", "boundary": "next_attempt"}),
            ),
            ev(
                5,
                "input.delivered",
                json!({"input_id": "I", "from": "QUEUED", "to": "DELIVERED", "boundary": "next_attempt"}),
            ),
            ev(
                6,
                "input.applied",
                json!({"input_id": "I", "from": "DELIVERED", "to": "APPLIED", "reason": null}),
            ),
        ];
        let folded = fold_events(&events);
        let input = &folded.inputs["I"];
        assert_eq!(
            input.path,
            ["QUEUED", "DELIVERED", "APPLIED"],
            "{}",
            input.line("I")
        );
        assert_eq!(input.reason, None, "{}", input.line("I"));
        assert!(
            !input
                .path
                .iter()
                .any(|state| state == "RESERVED" || state == "RELEASED"),
            "{}",
            input.line("I")
        );
        let rejected = fold_events(&[
            ev(1, "input.queued", json!({"input_id": "R", "to": "QUEUED"})),
            ev(
                2,
                "input.rejected",
                json!({"input_id": "R", "to": "REJECTED", "reason": "refused"}),
            ),
        ]);
        assert_eq!(rejected.inputs["R"].path, ["QUEUED", "REJECTED"]);
        assert_eq!(rejected.inputs["R"].reason.as_deref(), Some("refused"));
    }

    /// AC-010-04. Unknown means the kind registry has no row. A hand list would mark every
    /// registered kind outside those nine as `UI_UNKNOWN_EVENT`.
    #[test]
    fn test_010_04_registered_kinds_are_known_and_an_unregistered_kind_is_not() {
        for kind in hoh_core::kinds::ProducedEventKind::ALL {
            let folded = fold_events(&[ev(1, kind.as_str(), json!({}))]);
            assert_eq!(
                folded.seqs[&1].code,
                None,
                "{} is registered, so it is not UI_UNKNOWN_EVENT",
                kind.as_str()
            );
        }
        let unknown = fold_events(&[ev(
            2,
            "widget.frobnicate",
            json!({"summary": "公开摘要\u{1b}[31m"}),
        )]);
        let view = &unknown.seqs[&2];
        assert_eq!(view.kind, "widget.frobnicate");
        assert_eq!(view.code, Some("UI_UNKNOWN_EVENT"));
        assert_eq!(view.text, "公开摘要<ESC>[31m");
        assert!(!view.text.contains('\u{1b}'));
    }

    /// AC-010-04. `public.message` shows `text` only while it is inline (≤16 KiB). A longer body,
    /// or a payload with no `text`, is a block-reference line. Reading that body is T05.
    #[test]
    fn test_010_04_public_message_inline_text_or_block_reference() {
        const INLINE: usize = 16 * 1024;
        let exact: String = "a".repeat(INLINE);
        let over: String = "b".repeat(INLINE + 1);
        let inline = ev(
            1,
            "public.message",
            json!({"text": exact, "block_id": "in-a/public"}),
        );
        let external = ev(
            2,
            "public.message",
            json!({"text": over, "block_id": "in-b/public"}),
        );
        let missing = ev(
            3,
            "public.message",
            json!({"block_id": "attempt-1/public/text/k", "refs": [{"sha256": "abc"}]}),
        );
        let events = vec![inline, external, missing];
        let full = fold_events(&events);
        assert_eq!(full.seqs[&1].text, exact, "16 KiB of text stays inline");
        assert_eq!(full.seqs[&1].code, None);
        assert_eq!(full.seqs[&2].text, "块引用 in-b/public");
        assert!(
            !full.seqs[&2].text.contains(&"b".repeat(32)),
            "an external body is not copied into the projection: {}",
            full.seqs[&2].text
        );
        assert_eq!(full.seqs[&3].text, "块引用 attempt-1/public/text/k");
        assert_eq!(
            full.seqs[&2].code, None,
            "public.message stays a known kind"
        );
        let mut replay = events.clone();
        replay.push(events[1].clone());
        assert_eq!(
            full,
            fold_events(&replay),
            "a repeated seq stays field-equal"
        );
        let mut split = Projection::default();
        split.absorb_all(&events[..1]);
        split.absorb_all(&events[1..]);
        assert_eq!(full, split);
    }

    #[test]
    fn s3_seed_inputs_holds_page_items_and_folds_only_post_watermark_increments() {
        use hoh_core::persistence::{InputSourceRef, InputStateItem};
        let src = |seq: i64, kind: &str| InputSourceRef {
            event_seq: seq,
            event_id: format!("ev-{seq}"),
            kind: kind.to_owned(),
        };
        let items = vec![
            InputStateItem {
                input_id: "in-done".into(),
                kind: Some("REPLY".into()),
                state: "APPLIED".into(),
                accept_seq: 2,
                last_seq: 6,
                role: Some("commander".into()),
                role_epoch: Some(1),
                boundary: Some("turn".into()),
                attempt_id: Some("att-1".into()),
                rejection_reason: None,
                rejection_source: None,
                accept_source: src(2, "input.accepted"),
                state_source: src(6, "input.applied"),
                public_block_id: Some("in-done/public".into()),
            },
            InputStateItem {
                input_id: "in-live".into(),
                kind: Some("STEER".into()),
                state: "QUEUED".into(),
                accept_seq: 8,
                last_seq: 8,
                role: Some("developer".into()),
                role_epoch: Some(2),
                boundary: None,
                attempt_id: None,
                rejection_reason: None,
                rejection_source: None,
                accept_source: src(8, "input.accepted"),
                state_source: src(8, "input.accepted"),
                public_block_id: None,
            },
        ];
        let mut proj = Projection::default();
        proj.seed_inputs(10, &items);
        // Replaying events <= 10 must not duplicate states already seeded from the inputs page.
        proj.absorb_all(&[
            ev(
                2,
                "input.queued",
                json!({"input_id": "in-done", "to": "QUEUED", "target_role": "commander", "role_epoch": 1}),
            ),
            ev(
                4,
                "input.delivered",
                json!({"input_id": "in-done", "to": "DELIVERED", "boundary": "turn"}),
            ),
            ev(
                6,
                "input.applied",
                json!({"input_id": "in-done", "to": "APPLIED"}),
            ),
            ev(
                8,
                "input.queued",
                json!({"input_id": "in-live", "to": "QUEUED", "target_role": "developer", "role_epoch": 2}),
            ),
        ]);
        assert_eq!(
            proj.inputs["in-done"].line("in-done"),
            "输入 in-done QUEUED→DELIVERED→APPLIED role=commander epoch=1 boundary=turn"
        );
        assert_eq!(
            proj.inputs["in-live"].line("in-live"),
            "输入 in-live QUEUED role=developer epoch=2 boundary=无"
        );
        // Events > 10 fold incrementally onto the seeded state.
        proj.absorb_all(&[
            ev(
                11,
                "input.delivered",
                json!({"input_id": "in-live", "to": "DELIVERED", "boundary": "next_attempt"}),
            ),
            ev(
                12,
                "input.applied",
                json!({"input_id": "in-live", "to": "APPLIED"}),
            ),
        ]);
        assert_eq!(
            proj.inputs["in-live"].line("in-live"),
            "输入 in-live QUEUED→DELIVERED→APPLIED role=developer epoch=2 boundary=next_attempt"
        );
    }

    #[test]
    fn s3_m4t02s3_102_cache_stays_at_most_1000_and_never_drops_newest() {
        use hoh_core::persistence::{InputSourceRef, InputStateItem};
        let src = |seq: i64, kind: &str| InputSourceRef {
            event_seq: seq,
            event_id: format!("ev-{seq}"),
            kind: kind.to_owned(),
        };
        let items: Vec<InputStateItem> = (0..1200)
            .map(|i| {
                let seq = i as i64 + 1;
                InputStateItem {
                    input_id: format!("in-{i:04}"),
                    kind: Some("REPLY".into()),
                    state: "APPLIED".into(),
                    accept_seq: seq,
                    last_seq: seq,
                    role: Some("commander".into()),
                    role_epoch: Some(1),
                    boundary: Some("turn".into()),
                    attempt_id: None,
                    rejection_reason: None,
                    rejection_source: None,
                    accept_source: src(seq, "input.accepted"),
                    state_source: src(seq, "input.applied"),
                    public_block_id: None,
                }
            })
            .collect();
        let mut proj = Projection::default();
        proj.seed_inputs(2000, &items);
        assert_eq!(
            proj.inputs.len(),
            1000,
            "description cache must stay <= 1000, got {}",
            proj.inputs.len()
        );
        assert!(
            proj.inputs.contains_key("in-1199"),
            "newest input must never be dropped"
        );
        assert!(
            !proj.inputs.contains_key("in-0000"),
            "oldest input must be evicted when over 1000"
        );
        assert_eq!(proj.evicted_inputs, 200);
        assert_eq!(proj.seeded_inputs.len(), MAX_INPUT_CACHE);

        // Post-H SSE event for a newer input must keep cache <= 1000 and never drop the newest.
        proj.absorb_all(&[ev(
            2001,
            "input.queued",
            json!({"input_id": "in-live-newest", "to": "QUEUED", "target_role": "commander", "role_epoch": 1}),
        )]);
        assert_eq!(proj.inputs.len(), MAX_INPUT_CACHE);
        assert!(proj.inputs.contains_key("in-live-newest"));
        assert!(proj.inputs.contains_key("in-1199"));
        assert!(!proj.inputs.contains_key("in-0200"));
        assert_eq!(proj.evicted_inputs, 201);

        // Pages whose watermark differs from the requested H are ignored.
        let wrong_page = hoh_core::persistence::InputsPage {
            items: vec![InputStateItem {
                input_id: "in-bad-h".into(),
                kind: Some("REPLY".into()),
                state: "APPLIED".into(),
                accept_seq: 9999,
                last_seq: 9999,
                role: Some("commander".into()),
                role_epoch: Some(1),
                boundary: None,
                attempt_id: None,
                rejection_reason: None,
                rejection_source: None,
                accept_source: src(9999, "input.accepted"),
                state_source: src(9999, "input.applied"),
                public_block_id: None,
            }],
            next_cursor: None,
            watermark: 2001,
        };
        assert!(!proj.append_inputs_page(2000, &wrong_page));
        assert!(!proj.inputs.contains_key("in-bad-h"));
        assert!(!proj.seed_inputs_page(2000, &wrong_page));
        assert!(!proj.inputs.contains_key("in-bad-h"));
    }
}
