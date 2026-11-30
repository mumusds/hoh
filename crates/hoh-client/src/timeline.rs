//! Pure fold of Timeline pages into one projection (REQ-013, AC-013-04; CR-028 §1).
//!
//! The fold reads [`TimelinePage`] values only: it opens no database, speaks no HTTP and writes no terminal. Whatever
//! way the pages reached the client (one full read, a snapshot at H0 plus the increments to H, or the backfill of
//! `(last, H]` after a reconnect), the same blocks give the same projection: the blocks in project `seq` order, each
//! one's refs and identity as the host resolved them at H, and one diagnostic per unknown kind.
//!
//! What the fold never does: order by a time ([`Delivered::at`] is carried, never read), merge roles by agent name
//! ([`Delivered::agent`] is carried, never read: a block's role is the host's), or derive state from a block's summary
//! (the summary is display text; only the host's [`UNKNOWN_EVENT_MARKER`] makes a diagnostic). A seq is folded once:
//! the same block again changes nothing, the same seq with another block is a [`FoldError::Conflict`] the caller
//! resynchronises from with a new snapshot. Every page is validated whole before any of it is folded.
//!
//! A snapshot is validated whole and then *replaces* what was folded before: [`TimelineFold::from_snapshot`] returns a
//! new fold whose pages share one watermark, so an H1 state is never merged into an H2 one.

use hoh_core::persistence::{BlockDescriptor, TimelinePage};
use std::collections::BTreeMap;

/// The marker the host writes in the summary of a block whose kind it does not know (CR-028 §2, last row).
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
    /// The same seq came again with another block.
    Conflict {
        seq: i64,
        folded: Box<BlockDescriptor>,
        redelivered: Box<BlockDescriptor>,
    },
    /// A block lies beyond the watermark of the page that carried it.
    BeyondWatermark { seq: i64, watermark: i64 },
    /// The pages of one snapshot do not share one watermark.
    MixedWatermarks { first: i64, other: i64 },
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

/// Whether `block` is a diagnostic block: the host marked its kind unknown. A summary's words make no diagnostic.
pub fn is_diagnostic(block: &BlockDescriptor) -> bool {
    block.summary.starts_with(UNKNOWN_EVENT_MARKER)
}

/// The blocks folded so far, keyed by project `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimelineFold {
    blocks: BTreeMap<i64, BlockDescriptor>,
    /// The highest watermark of the pages folded so far.
    watermark: i64,
}

impl TimelineFold {
    /// An empty fold.
    pub fn new() -> Self {
        Self::default()
    }

    /// A complete snapshot read at one H: every page is validated whole (each block within the page's watermark, the
    /// pages sharing one watermark) before any block is folded. The result is a new fold for the caller to put in the
    /// old one's place: a snapshot replaces, it never merges into an older state.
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
        for page in pages {
            for block in &page.items {
                if block.seq > page.watermark {
                    return Err(FoldError::BeyondWatermark {
                        seq: block.seq,
                        watermark: page.watermark,
                    });
                }
            }
        }
        fold.watermark = pages.first().map_or(0, |page| page.watermark);
        for page in pages {
            fold.apply(page.items.iter().cloned().map(Delivered::bare));
        }
        Ok(fold)
    }

    /// Fold the blocks of one delivery at `watermark`, validated whole before any of them is folded: no block may lie
    /// beyond the watermark, and no block may conflict with one folded already. A seq folded already, with the same
    /// block, is left as it was. Returns how many seqs were new. The fold's watermark only ever rises.
    pub fn absorb_deliveries(
        &mut self,
        watermark: i64,
        deliveries: &[Delivered],
    ) -> Result<usize, FoldError> {
        for delivery in deliveries {
            if delivery.block.seq > watermark {
                return Err(FoldError::BeyondWatermark {
                    seq: delivery.block.seq,
                    watermark,
                });
            }
            if let Some(folded) = self.blocks.get(&delivery.block.seq)
                && *folded != delivery.block
            {
                return Err(FoldError::Conflict {
                    seq: delivery.block.seq,
                    folded: Box::new(folded.clone()),
                    redelivered: Box::new(delivery.block.clone()),
                });
            }
        }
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

#[cfg(test)]
mod tests;
