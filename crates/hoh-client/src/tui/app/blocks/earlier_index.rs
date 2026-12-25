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
    /// Newest first.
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

    /// `cap` is the mark limit. Production uses [`new`]; tests pass 2, 4 and 1024.
    pub(crate) fn with_cap(cap: usize) -> Self {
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

    /// `(before_seq, limit)` for bytes still needed below `needed`. Never newer than `natural`.
    /// Does not create a block: a failed read must leave the index unchanged.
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
        self.touch(pos);
        let block = &self.blocks[0];
        let suggested = start_seq(block, needed, version);
        let request = if suggested < natural {
            suggested
        } else {
            natural
        };
        (request, limit_for(block, request, byte_start))
    }

    /// Record one successful page. `parts` is this block only, newest seq first, `(seq, first_offset)`.
    /// `asked` is the `before_seq` the page was requested with. A page asked from below `known` teaches nothing.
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
            self.blocks.push_front(Block {
                run: run.map(str::to_owned),
                version,
                id: id.to_owned(),
                known: version.saturating_add(1),
                known_low: u64::MAX,
                marks: Vec::new(),
            });
            while self.blocks.len() > BLOCKS {
                self.blocks.pop_back();
            }
        }
        let block = &mut self.blocks[0];
        for &(seq, offset) in parts {
            if seq < block.known {
                // Every part already stored is newer. `known_low` is their minimum offset,
                // including marks thinning dropped. The last mark's own low is not that
                // minimum: the dropped part may be the only one that held it (DC-T10E D2, D6).
                let newer = block.known_low;
                block.marks.push(Mark {
                    seq,
                    low: offset.min(newer),
                });
                block.known_low = block.known_low.min(offset);
            }
        }
        if last < block.known {
            block.known = last;
        }
        thin(&mut block.marks, self.cap);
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

/// Events until the newest older mark that reaches the read's first byte, at most one page.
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
    PAGE
}

/// Drop every second mark. Keep the survivors' `low`; do not recompute it.
fn thin(marks: &mut Vec<Mark>, cap: usize) {
    while marks.len() > cap {
        let mut kept = Vec::with_capacity(marks.len().div_ceil(2));
        for (index, mark) in marks.iter().enumerate() {
            if index % 2 == 0 {
                kept.push(*mark);
            }
        }
        if kept.len() >= marks.len() {
            break;
        }
        *marks = kept;
    }
}
