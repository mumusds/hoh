//! Where one later read of a block starts in its Run's Event pages (DC-T10E).
//! The byte and error rules stay in `earlier_with`. This index only names the
//! first seq to ask and how many events that page needs, then records the page
//! it was shown. It keeps no body bytes.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Marks of one block. Production keeps 1024; tests use a smaller cap.
const MARKS: usize = 1024;
/// Distinct blocks remembered for one host connection.
const BLOCKS: usize = 4;
/// The client's page size when no older mark ends the read.
const PAGE: u32 = 100;

#[derive(Clone, Copy, Debug)]
struct Mark {
    seq: u64,
    /// Smallest `first_offset` of this block at seq >= this seq. Never rises toward older marks.
    low: u64,
}

#[derive(Debug)]
struct Block {
    run: Option<String>,
    version: u64,
    id: String,
    /// Seq down to which every relevant event is known. Only decreases.
    known: u64,
    /// Smallest `first_offset` ever seen, including marks thinning dropped.
    known_low: u64,
    /// Parts of this block considered for a mark, in the order they were learned.
    seen: u64,
    /// A mark is kept when `seen` is a multiple of this. It doubles when the list is full.
    step: u64,
    /// Newest first. Reserved for exactly `cap` marks; thinning reuses that allocation.
    marks: Vec<Mark>,
}

/// One host connection's index. A different pid or socket drops it.
#[derive(Debug)]
pub(crate) struct Index {
    pid: u32,
    socket: PathBuf,
    ready: bool,
    cap: usize,
    blocks: VecDeque<Block>,
}

/// The lock and the host identity a walk checks around each page, never across the request.
pub(crate) struct Walk<'a> {
    pub(crate) index: &'a Mutex<Index>,
    pub(crate) pid: u32,
    pub(crate) socket: &'a Path,
}

pub(crate) fn lock(index: &Mutex<Index>) -> MutexGuard<'_, Index> {
    index
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Index {
    pub(crate) fn new() -> Self {
        Self::with_cap(MARKS)
    }

    /// `cap` is the mark limit. Production uses [`new`]; tests pass 2, 4 and 1024. It is even: only
    /// then does the mark that is due after a thinning lie on the doubled step (DC-T10E B4).
    pub(crate) fn with_cap(cap: usize) -> Self {
        assert!(cap >= 2 && cap.is_multiple_of(2), "cap {cap}");
        Self {
            pid: 0,
            socket: PathBuf::new(),
            ready: false,
            cap,
            blocks: VecDeque::new(),
        }
    }

    pub(crate) fn note_host(&mut self, pid: u32, socket: &Path) {
        if self.ready && self.pid == pid && self.socket == socket {
            return;
        }
        self.blocks.clear();
        self.pid = pid;
        self.socket = socket.to_path_buf();
        self.ready = true;
    }

    /// How many marks are stored. Test code reads this; a production build does not.
    #[cfg(test)]
    pub(crate) fn mark_count(&self) -> usize {
        self.blocks.iter().map(|block| block.marks.len()).sum()
    }

    /// `capacity * size_of::<Mark>()` over the blocks still held. The bound is the bytes the
    /// vectors really reserve, not the number of marks (DC-T10E A2).
    #[cfg(test)]
    pub(crate) fn mark_store_bytes(&self) -> usize {
        self.blocks
            .iter()
            .map(|block| block.marks.capacity() * std::mem::size_of::<Mark>())
            .sum()
    }

    /// Reserved mark slots of each block, newest first.
    #[cfg(test)]
    pub(crate) fn mark_capacities(&self) -> Vec<usize> {
        self.blocks
            .iter()
            .map(|block| block.marks.capacity())
            .collect()
    }

    /// Where each block's mark vector lies, in order of address. Five vectors that exist beside each
    /// other have five addresses (DC-T10E B1).
    #[cfg(test)]
    pub(crate) fn mark_addresses(&self) -> Vec<usize> {
        let mut all: Vec<usize> = self
            .blocks
            .iter()
            .map(|block| block.marks.as_ptr() as usize)
            .collect();
        all.sort_unstable();
        all
    }

    /// Block ids, newest first. A lookup or a failed page must not reorder these (DC-T10E A3).
    #[cfg(test)]
    pub(crate) fn block_ids(&self) -> Vec<String> {
        self.blocks.iter().map(|block| block.id.clone()).collect()
    }

    /// `known` of the block with this id, if it is still held.
    #[cfg(test)]
    pub(crate) fn known_of(&self, id: &str) -> Option<u64> {
        self.blocks
            .iter()
            .find(|block| block.id == id)
            .map(|block| block.known)
    }

    /// `(before_seq, limit)` for bytes still needed below `needed`. Never newer than `natural`.
    /// Does not create a block and does not reorder: a lookup or a failed read leaves the index
    /// unchanged (DC-T10E A3).
    pub(crate) fn advise(
        &mut self,
        run: Option<&str>,
        version: u64,
        id: &str,
        natural: u64,
        needed: u64,
        byte_start: u64,
    ) -> (u64, u32) {
        let Some(pos) = self.position(run, version, id) else {
            return (natural, PAGE);
        };
        let block = &self.blocks[pos];
        let suggested = start_seq(block, needed, version);
        let request = if suggested < natural {
            suggested
        } else {
            natural
        };
        (request, limit_for(block, request, byte_start))
    }

    /// Record one successful page. `parts` is this block only, newest seq first, `(seq, first_offset)`.
    /// `asked` is the `before_seq` the page was requested with. A page asked from below `known`
    /// teaches nothing, and the block still becomes the newest one. A page is recorded only after
    /// it came back whole (DC-T10E A3).
    pub(crate) fn learn(
        &mut self,
        run: Option<&str>,
        version: u64,
        id: &str,
        asked: u64,
        last: u64,
        parts: &[(u64, u64)],
    ) {
        if let Some(pos) = self.position(run, version, id) {
            self.touch(pos);
            if asked < self.blocks[0].known {
                return;
            }
        } else if asked < version.saturating_add(1) {
            return;
        } else {
            // A new block takes over the vector of the one it pushes out: no more than `BLOCKS`
            // vectors exist at any moment (DC-T10E B1).
            let full = self.blocks.len() >= BLOCKS;
            let old = if full { self.blocks.pop_back() } else { None };
            let mut marks = old.map_or_else(Vec::new, |block| block.marks);
            marks.clear();
            marks.reserve_exact(self.cap);
            self.blocks.push_front(Block {
                run: run.map(str::to_owned),
                version,
                id: id.to_owned(),
                known: version.saturating_add(1),
                known_low: u64::MAX,
                seen: 0,
                step: 1,
                marks,
            });
        }
        let cap = self.cap;
        let block = &mut self.blocks[0];
        for &(seq, offset) in parts {
            if seq < block.known {
                // Every part already stored is newer. `known_low` is their minimum offset,
                // including marks thinning dropped. The last mark's own low is not that
                // minimum: the dropped part may be the only one that held it (DC-T10E D2).
                let newer = block.known_low;
                if block.seen.is_multiple_of(block.step) {
                    if block.marks.len() == cap {
                        thin_in_place(&mut block.marks);
                        block.step = block.step.saturating_mul(2);
                    }
                    block.marks.push(Mark {
                        seq,
                        low: offset.min(newer),
                    });
                }
                block.known_low = block.known_low.min(offset);
                block.seen = block.seen.saturating_add(1);
            }
        }
        if last < block.known {
            block.known = last;
        }
    }

    fn position(&self, run: Option<&str>, version: u64, id: &str) -> Option<usize> {
        self.blocks.iter().position(|block| {
            block.version == version && block.id == id && block.run.as_deref() == run
        })
    }

    fn touch(&mut self, pos: usize) {
        if pos > 0
            && let Some(block) = self.blocks.remove(pos)
        {
            self.blocks.push_front(block);
        }
    }
}

impl Walk<'_> {
    pub(crate) fn prepare(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        natural: u64,
        needed: u64,
        byte_start: u64,
    ) -> (u64, u32) {
        let mut index = lock(self.index);
        index.note_host(self.pid, self.socket);
        index.advise(run, version, id, natural, needed, byte_start)
    }

    pub(crate) fn remember(
        &self,
        run: Option<&str>,
        version: u64,
        id: &str,
        asked: u64,
        last: u64,
        parts: &[(u64, u64)],
    ) {
        let mut index = lock(self.index);
        index.note_host(self.pid, self.socket);
        index.learn(run, version, id, asked, last, parts);
    }
}

/// Oldest mark whose `low` is still at or above `needed`, or `known` when every seen part is.
fn start_seq(block: &Block, needed: u64, version: u64) -> u64 {
    let mut oldest = None;
    for mark in &block.marks {
        if mark.low >= needed {
            oldest = Some(mark.seq);
        } else {
            break;
        }
    }
    if block.known_low >= needed {
        block.known
    } else {
        oldest.unwrap_or(version.saturating_add(1))
    }
}

/// Events until the newest older mark that reaches the read's first byte, at most one page. When no
/// mark does, but a part that no mark was kept for, the known history's end is that point.
fn limit_for(block: &Block, requested: u64, byte_start: u64) -> u32 {
    for mark in &block.marks {
        if mark.seq >= requested {
            continue;
        }
        if mark.low <= byte_start {
            let distance = requested - mark.seq;
            return u32::try_from(distance).unwrap_or(u32::MAX).min(PAGE);
        }
    }
    if block.known_low <= byte_start && block.known < requested {
        let distance = requested - block.known;
        return u32::try_from(distance).unwrap_or(u32::MAX).min(PAGE);
    }
    PAGE
}

/// Drop every second mark in the same allocation. Keep the survivors' `low`; do not recompute it.
/// Called only when the list is already at `cap`, and before the mark that would exceed it (DC-T10E A1, A2).
fn thin_in_place(marks: &mut Vec<Mark>) {
    let mut write = 0;
    let mut read = 0;
    while read < marks.len() {
        marks[write] = marks[read];
        write += 1;
        read += 2;
    }
    marks.truncate(write);
}
