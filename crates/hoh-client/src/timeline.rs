//! Pure fold of Timeline pages into one projection (REQ-013, AC-013-04; CR-028 §1).
//!
//! The fold reads [`TimelinePage`] values only: it opens no database, speaks no HTTP and writes no terminal. Whatever
//! way the pages reached the client (one full read, a snapshot at H0 plus the increments to H, or the backfill of
//! `(last, H]` after a reconnect), the same blocks give the same projection: the blocks in project `seq` order, each
//! one's refs and identity as the host resolved them at H, and one diagnostic per unknown kind.
//!
//! What the fold never does: order by a time ([`Delivered::at`] is carried, never read), merge roles by agent name
//! ([`Delivered::agent`] is carried, never read: a block's role is the host's), or derive state from a block's summary
//! (the summary is display text, model output included; a diagnostic is a block whose kind hoh-core's registry does not
//! know, see [`is_diagnostic`]). A seq is folded once: the same block again changes nothing, the same seq with another
//! block is a [`FoldError::Conflict`] the caller resynchronises from with a new snapshot. Both entries validate their
//! whole input through one validation before any of it is folded; on an error nothing changes.
//!
//! A snapshot is validated whole and then *replaces* what was folded before: [`TimelineFold::from_snapshot`] returns a
//! new fold whose pages share one watermark, so an H1 state is never merged into an H2 one.

use hoh_core::kinds::EventKind;
use hoh_core::persistence::{BlockDescriptor, TimelinePage};
use std::collections::BTreeMap;

/// The display text the host writes as the summary of a block whose kind it does not know (CR-028 §2, last row). Display
/// only: whether a block is a diagnostic is never read from its summary.
pub const UNKNOWN_EVENT_MARKER: &str = "UI_UNKNOWN_EVENT";

/// One delivered block with what its transport carried besides the descriptor: the event's time and the agent name
/// the team gives the block's role. The fold keeps both unread (see the module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivered {
    pub block: BlockDescriptor,
    pub at: Option<String>,
    pub agent: Option<String>,
}

impl Delivered {
    /// A page's block as a page delivers it: with no event time or agent name.
    pub fn bare(block: BlockDescriptor) -> Self {
        Self {
            block,
            at: None,
            agent: None,
        }
    }
}

/// Why a delivery was refused whole: nothing of it was folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoldError {
    /// The same seq came again with another block: against a block folded already, or within the one input (one page,
    /// or the pages of one snapshot). `folded` is the block that came first.
    Conflict {
        seq: i64,
        folded: Box<BlockDescriptor>,
        redelivered: Box<BlockDescriptor>,
    },
    /// A block lies beyond the watermark of the page that carried it.
    BeyondWatermark { seq: i64, watermark: i64 },
    /// The pages of one snapshot do not share one watermark.
    MixedWatermarks { first: i64, other: i64 },
    /// A page's watermark is below zero (OpenAPI `TimelinePage.watermark`, `minimum: 0`).
    NegativeWatermark { watermark: i64 },
    /// A block's seq is below zero (OpenAPI `BlockDescriptor.seq`, `minimum: 0`).
    NegativeSeq { seq: i64 },
}

impl std::fmt::Display for FoldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { seq, .. } => write!(f, "seq {seq} came again with another block"),
            Self::BeyondWatermark { seq, watermark } => {
                write!(
                    f,
                    "block {seq} lies beyond its page's watermark {watermark}"
                )
            }
            Self::MixedWatermarks { first, other } => write!(
                f,
                "a snapshot's pages share one watermark: {first} and {other} were delivered together"
            ),
            Self::NegativeWatermark { watermark } => {
                write!(f, "watermark {watermark} is below zero")
            }
            Self::NegativeSeq { seq } => write!(f, "seq {seq} is below zero"),
        }
    }
}

impl std::error::Error for FoldError {}

/// A subset of the folded blocks by the identity the host resolved on each block; a field left unset matches
/// anything, a set one matches exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockFilter {
    pub run_id: Option<String>,
    pub iteration_id: Option<String>,
    pub role: Option<String>,
    pub role_epoch: Option<i64>,
    pub attempt_id: Option<String>,
    pub session_id: Option<String>,
    pub kind: Option<String>,
}

impl BlockFilter {
    /// Whether `block`, as folded, is in this subset.
    pub fn matches(&self, block: &BlockDescriptor) -> bool {
        self.run_id
            .as_ref()
            .is_none_or(|v| block.run_id.as_ref() == Some(v))
            && self
                .iteration_id
                .as_ref()
                .is_none_or(|v| block.iteration_id.as_ref() == Some(v))
            && self
                .role
                .as_ref()
                .is_none_or(|v| block.role.as_ref() == Some(v))
            && self.role_epoch.is_none_or(|v| block.role_epoch == Some(v))
            && self
                .attempt_id
                .as_ref()
                .is_none_or(|v| block.attempt_id.as_ref() == Some(v))
            && self
                .session_id
                .as_ref()
                .is_none_or(|v| block.session_id.as_ref() == Some(v))
            && self.kind.as_ref().is_none_or(|v| block.kind == *v)
    }
}

/// Whether `block` is a diagnostic block: its authoritative kind is unknown to hoh-core's kind registry, the predicate
/// the host writes `UI_UNKNOWN_EVENT` by (`EventKind::is_unknown`). The summary is never read: model text relayed as the
/// summary of a known kind makes no diagnostic.
pub fn is_diagnostic(block: &BlockDescriptor) -> bool {
    EventKind::from_wire(&block.kind).is_unknown()
}

/// The blocks folded so far, keyed by project `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimelineFold {
    edges: crate::focus::Edges,
    blocks: BTreeMap<i64, BlockDescriptor>,
    /// The highest watermark of the pages folded so far.
    watermark: i64,
}

impl TimelineFold {
    pub(crate) fn seek(&self, older: bool) -> Option<crate::focus::Seek> {
        self.edges.get(older)
    }

    /// An empty fold.
    pub fn new() -> Self {
        Self::default()
    }

    /// A complete snapshot read at one H: the pages share one watermark, and all of them together pass the one
    /// validation of both entries (`validate`) before any block is folded. The result is a new fold for the caller to
    /// put in the old one's place: a snapshot replaces, it never merges into an older state.
    pub fn from_snapshot(pages: &[TimelinePage]) -> Result<Self, FoldError> {
        let mut fold = Self::new();
        if let Some(first) = pages.first()
            && let Some(other) = pages
                .iter()
                .map(|page| page.watermark)
                .find(|watermark| *watermark != first.watermark)
        {
            return Err(FoldError::MixedWatermarks {
                first: first.watermark,
                other,
            });
        }
        fold.validate(
            pages.iter().map(|page| page.watermark),
            pages
                .iter()
                .flat_map(|page| page.items.iter().map(move |block| (page.watermark, block))),
        )?;
        fold.watermark = pages.first().map_or(0, |page| page.watermark);
        for page in pages {
            fold.apply(page.items.iter().cloned().map(Delivered::bare));
        }
        Ok(fold)
    }

    /// Fold the blocks of one delivery at `watermark`, all of them passing the one validation of both entries
    /// (`validate`) before any is folded. A seq folded already, with the same block, is left as it was. Returns how many
    /// seqs were new. The fold's watermark only ever rises: an older page arriving after a newer one leaves it there.
    pub fn absorb_deliveries(
        &mut self,
        watermark: i64,
        deliveries: &[Delivered],
    ) -> Result<usize, FoldError> {
        self.validate(
            [watermark],
            deliveries
                .iter()
                .map(|delivery| (watermark, &delivery.block)),
        )?;
        let added = self.apply(deliveries.iter().cloned());
        self.watermark = self.watermark.max(watermark);
        Ok(added)
    }

    /// [`Self::absorb_deliveries`] for a page as a page arrives, without event times or agent names.
    pub fn absorb_page(&mut self, page: &TimelinePage) -> Result<usize, FoldError> {
        let deliveries: Vec<Delivered> = page.items.iter().cloned().map(Delivered::bare).collect();
        self.absorb_deliveries(page.watermark, &deliveries)
    }

    /// The blocks in project `seq` order.
    pub fn blocks(&self) -> impl Iterator<Item = &BlockDescriptor> {
        self.blocks.values()
    }

    /// The block folded for `seq`, if any.
    pub fn get(&self, seq: i64) -> Option<&BlockDescriptor> {
        self.blocks.get(&seq)
    }

    /// How many seqs are folded.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether no seq is folded.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The last seq the client applied: what the UI shows beside "reconnecting / data may be stale" (CR-028 §1).
    pub fn last_applied_seq(&self) -> Option<i64> {
        self.blocks.keys().next_back().copied()
    }

    /// The highest watermark of the pages folded so far.
    pub fn watermark(&self) -> i64 {
        self.watermark
    }

    /// The diagnostic blocks in `seq` order: one per unknown kind.
    pub fn diagnostics(&self) -> Vec<&BlockDescriptor> {
        self.blocks
            .values()
            .filter(|block| is_diagnostic(block))
            .collect()
    }

    /// The blocks in `seq` order that are in `filter`: a view of the same truth, never a change of it.
    pub fn view(&self, filter: &BlockFilter) -> Vec<&BlockDescriptor> {
        self.blocks
            .values()
            .filter(|block| filter.matches(block))
            .collect()
    }

    /// The one validation of both entries (D-S1-2), of a whole input before any change: every watermark and seq at
    /// least zero (OpenAPI `minimum: 0`), every block within the watermark of the page that carried it, no block
    /// conflicting with one folded already, and no two blocks of the input (one page, or across a snapshot's pages)
    /// with one seq and different content. The same block repeated is no conflict: it is folded once.
    fn validate<'a>(
        &self,
        watermarks: impl IntoIterator<Item = i64>,
        blocks: impl IntoIterator<Item = (i64, &'a BlockDescriptor)>,
    ) -> Result<(), FoldError> {
        if let Some(watermark) = watermarks.into_iter().find(|watermark| *watermark < 0) {
            return Err(FoldError::NegativeWatermark { watermark });
        }
        let mut input: BTreeMap<i64, &BlockDescriptor> = BTreeMap::new();
        for (watermark, block) in blocks {
            if block.seq < 0 {
                return Err(FoldError::NegativeSeq { seq: block.seq });
            }
            if block.seq > watermark {
                return Err(FoldError::BeyondWatermark {
                    seq: block.seq,
                    watermark,
                });
            }
            let first = self
                .blocks
                .get(&block.seq)
                .or_else(|| input.get(&block.seq).copied());
            match first {
                Some(first) if first != block => {
                    return Err(FoldError::Conflict {
                        seq: block.seq,
                        folded: Box::new(first.clone()),
                        redelivered: Box::new(block.clone()),
                    });
                }
                Some(_) => {}
                None => {
                    input.insert(block.seq, block);
                }
            }
        }
        Ok(())
    }

    /// Apply deliveries already validated: each seq once.
    fn apply(&mut self, deliveries: impl Iterator<Item = Delivered>) -> usize {
        let mut added = 0;
        for delivery in deliveries {
            if self
                .blocks
                .insert(delivery.block.seq, delivery.block)
                .is_none()
            {
                added += 1;
            }
        }
        added
    }
}

/// The trace-label priority shared with the host (REQ-013 AC-013-03): stale, then orphan, then broken, then current.
/// The fold does not call this and does not order blocks by time.
pub fn trace_label(facts: hoh_core::trace::ChainFacts) -> hoh_core::trace::TraceLabel {
    hoh_core::trace::label(facts)
}

#[cfg(test)]
mod tests;

pub mod detail;

/// The user's bounds, independent of the current page. Both sequence
/// endpoints are exclusive. The watermark is inclusive.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TimelineRange {
    pub after_seq: Option<i64>,
    pub before_seq: Option<i64>,
    pub watermark: Option<i64>,
}

/// Read-only selection for the three-level Timeline. Project is deliberately not Run-filtered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineQuery {
    pub(crate) seek: Option<crate::focus::Seek>,
    /// The window reader supplies a tighter exclusive bound from the first
    /// reversal onward, including continuation cursors in that direction.
    turned: bool,
    pub range: TimelineRange,
    pub level: hoh_core::kinds::Layer,
    pub run_id: Option<String>,
    pub iteration_id: Option<String>,
    pub attempt_id: Option<String>,
}

impl Default for TimelineQuery {
    fn default() -> Self {
        Self {
            seek: None,
            turned: false,
            range: TimelineRange::default(),
            level: hoh_core::kinds::Layer::Project,
            run_id: None,
            iteration_id: None,
            attempt_id: None,
        }
    }
}

impl TimelineQuery {
    pub(crate) fn set_seek(&mut self, next: Option<crate::focus::Seek>) {
        // An empty, sparse continuation can return to the initial window
        // without changing direction. Only an actual turn has a seq edge.
        self.turned = self
            .seek
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(old, new)| self.turned || old.older != new.older);
        self.seek = next;
    }

    pub fn path(&self, watermark: Option<i64>, cursor: Option<&str>) -> String {
        use crate::client::encode;
        use hoh_core::kinds::Layer;
        let mut path = format!("/v1/timeline?level={}&limit=100", self.level.as_str());
        if self.level != Layer::Project {
            if let Some(run) = &self.run_id {
                path.push_str(&format!("&run_id={}", encode(run)));
            }
            match self.level {
                Layer::Iteration => {
                    if let Some(id) = &self.iteration_id {
                        path.push_str(&format!("&iteration_id={}", encode(id)));
                    }
                }
                Layer::Agent => {
                    if let Some(id) = &self.attempt_id {
                        path.push_str(&format!("&attempt_id={}", encode(id)));
                    }
                }
                Layer::Project => {}
            }
        }
        // The host rejects duplicate parameters. On reversal the seek
        // boundary is inside the user's range, so it alone gives that side.
        let edge = self.seek.as_ref().filter(|_| self.turned);
        if let Some(n) = self.range.after_seq
            && edge.is_none_or(|e| e.older)
        {
            path.push_str(&format!("&after_seq={n}"));
        }
        if let Some(n) = self.range.before_seq
            && edge.is_none_or(|e| !e.older)
        {
            path.push_str(&format!("&before_seq={n}"));
        }
        if let Some(h) = self.range.watermark.or(watermark) {
            path.push_str(&format!("&watermark={h}"));
        }
        if let Some(cursor) = cursor {
            path.push_str(&format!("&cursor={}", encode(cursor)));
        }
        path
    }
}

/// The T02 S4 worker calls this; no new reader, thread or POST is created here.
pub fn load_timeline(
    host: &crate::client::HostInfo,
    query: &TimelineQuery,
) -> Result<TimelineFold, crate::focus::FocusError> {
    let page = crate::focus::read_window(host, query.range.watermark, query.seek.as_ref(), |h| {
        query.path(h, None)
    })?;
    let mut fold = TimelineFold::from_snapshot(std::slice::from_ref(&page)).map_err(|error| {
        crate::focus::FocusError {
            status: None,
            code: "FOLD_CONFLICT".into(),
            message: error.to_string(),
            snapshot_watermark: None,
        }
    })?;
    crate::client::saw(host, crate::client::listed(&page.items));
    fold.edges = crate::focus::Edges::from_page(&page, query.seek.as_ref());
    Ok(fold)
}
