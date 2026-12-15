//! BR-6. Plan from the pipe's digests, then verify and publish one entry at a
//! time. Both the stdout task and the offline suite drive the same stepper.
use super::{PublicKind, PublicPart, redact_with};
use crate::frame::{Member, READ_CHUNK, Unit};
use crate::process::RawCopy;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(super) const PART: usize = 262_144; // also the decoded line limit, LF included
const PLAN_CAP: usize = 4096;
const MISMATCH: &str = "native_tool_output_mismatch";
const UNFINISHED: &str = "native_tool_output_unfinished";
const WITHHELD: &str = "native_tool_output_line_withheld";

pub(crate) struct Granted {
    pub member: Member,
    pub frame_start: u64,
    pub copy: Arc<dyn RawCopy + Send + Sync>,
}

pub(crate) struct RereadJob {
    pub source: Granted,
    pub template: PublicPart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Body,
    Withheld,
}

struct Entry {
    kind: Kind,
    len: u64,
    sha256: [u8; 32],
}

#[derive(Default)]
struct Hash {
    len: u64,
    hash: Sha256,
}

impl Hash {
    fn add(&mut self, bytes: &[u8]) {
        self.len += bytes.len() as u64;
        self.hash.update(bytes);
    }

    fn matches(self, len: u64, sha256: [u8; 32]) -> bool {
        self.len == len && self.hash.finalize()[..] == sha256
    }
}

/// One raw range, two sequential passes. A step reads at most one chunk.
/// The decoder may carry an incomplete escape over a read boundary.
struct Input {
    raw: Vec<u8>,
    next: u64,
    pos: usize,
    unit: Unit,
}

impl Input {
    fn new(member: &Member) -> Self {
        Self {
            raw: Vec::with_capacity(READ_CHUNK),
            next: member.raw.start,
            pos: 0,
            unit: Unit::default(),
        }
    }

    fn fill(&mut self, source: &Granted, first_pass: bool) -> Result<(), ()> {
        let member = &source.member;
        let n = (member.raw.end - self.next).min(READ_CHUNK as u64) as usize;
        self.raw.resize(n, 0);
        self.pos = 0;
        let offset = source.frame_start.checked_add(self.next).ok_or(())?;
        if source.copy.read_at(offset, &mut self.raw).map_err(|_| ())? != n {
            return Err(());
        }
        // C1's raw prefix starts at the member and fits in the first read.
        if first_pass && self.next == member.raw.start {
            let size = member
                .prefix
                .end
                .checked_sub(member.prefix.start)
                .ok_or(())?;
            let prefix = self
                .raw
                .get(..usize::try_from(size).map_err(|_| ())?)
                .ok_or(())?;
            if member.prefix.start != member.raw.start
                || Sha256::digest(prefix)[..] != member.prefix_sha256
            {
                return Err(());
            }
        }
        self.next += n as u64;
        Ok(())
    }

    fn next_unit(&mut self) -> Result<Option<([u8; 4], u8)>, ()> {
        while let Some(&b) = self.raw.get(self.pos) {
            self.pos += 1;
            if let Some(decoded) = self.unit.push(b)? {
                self.unit.clear();
                return Ok(Some(decoded));
            }
        }
        Ok(None)
    }

    fn exhausted(&self, member: &Member) -> bool {
        self.next == member.raw.end && self.pos == self.raw.len() && self.unit.is_empty()
    }
}

/// The same allocations serve both passes. No line is split across bodies.
struct Buffers {
    input: Input,
    bytes: Vec<u8>,
    entries: Vec<Entry>,
}

impl Buffers {
    fn capacity(&self) -> usize {
        self.input.raw.capacity()
            + self.bytes.capacity()
            + self.entries.capacity() * size_of::<Entry>()
    }
}

#[derive(Default)]
struct Plan {
    whole: Hash,
    open: Hash,
    long: bool,
}

impl Plan {
    fn close(&mut self, buffers: &mut Buffers, kind: Kind) -> Result<(), ()> {
        if self.open.len == 0 {
            return Ok(());
        }
        if buffers.entries.len() >= PLAN_CAP {
            return Err(());
        }
        let Hash { len, hash } = std::mem::take(&mut self.open);
        buffers.entries.push(Entry {
            kind,
            len,
            sha256: hash.finalize().into(),
        });
        Ok(())
    }

    fn finish_line(&mut self, buffers: &mut Buffers) -> Result<(), ()> {
        self.whole.add(&buffers.bytes);
        if !self.long && self.open.len + buffers.bytes.len() as u64 > PART as u64 {
            self.close(buffers, Kind::Body)?;
        }
        self.open.add(&buffers.bytes);
        buffers.bytes.clear();
        if self.long {
            self.close(buffers, Kind::Withheld)?;
            self.long = false;
        }
        Ok(())
    }

    /// When a line first exceeds the cap, close the preceding body. Hash
    /// this line in bounded pieces through its LF, as one withheld entry.
    fn step(&mut self, source: &Granted, buffers: &mut Buffers) -> Result<bool, ()> {
        let member = &source.member;
        if buffers.input.next == member.raw.start {
            let end = source.frame_start.checked_add(member.raw.end).ok_or(())?;
            if member.raw.is_empty() || source.copy.len().map_err(|_| ())? < end {
                return Err(());
            }
        }
        buffers.input.fill(source, true)?;
        while let Some((bytes, len)) = buffers.input.next_unit()? {
            for &b in &bytes[..len as usize] {
                if buffers.bytes.len() == PART {
                    if !self.long {
                        self.close(buffers, Kind::Body)?;
                        self.long = true;
                    }
                    self.whole.add(&buffers.bytes);
                    self.open.add(&buffers.bytes);
                    buffers.bytes.clear();
                }
                buffers.bytes.push(b);
                if b == b'\n' {
                    self.finish_line(buffers)?;
                }
            }
        }
        if buffers.input.next < member.raw.end {
            return Ok(false);
        }
        if !buffers.input.exhausted(member) {
            return Err(());
        }
        if !buffers.bytes.is_empty() {
            self.finish_line(buffers)?;
        }
        self.close(buffers, Kind::Body)?;
        if !std::mem::take(&mut self.whole).matches(member.length, member.sha256) {
            return Err(());
        }
        buffers.input.next = member.raw.start;
        Ok(true)
    }
}

fn clean_capacity(n: usize) -> usize {
    (n / 7) * 11 + 10
}

struct Emit {
    index: usize,
    hash: Hash,
    whole: bool,
}

impl Emit {
    /// Consume exactly the planned number of decoded bytes. A changed copy
    /// can neither choose a boundary nor change text after verification.
    fn step(
        &mut self,
        source: &Granted,
        buffers: &mut Buffers,
        template: &PublicPart,
    ) -> Result<Option<PublicPart>, ()> {
        let entry = &buffers.entries[self.index];
        let input = &mut buffers.input;
        if input.pos == input.raw.len() {
            if input.next == source.member.raw.end {
                return Err(());
            }
            input.fill(source, false)?;
        }
        while let Some((decoded, len)) = input.next_unit()? {
            let bytes = &decoded[..len as usize];
            if self.hash.len + (buffers.bytes.len() + bytes.len()) as u64 > entry.len {
                return Err(());
            }
            if buffers.bytes.len() + bytes.len() > PART {
                if entry.kind != Kind::Withheld {
                    return Err(());
                }
                self.hash.add(&buffers.bytes);
                buffers.bytes.clear();
            }
            buffers.bytes.extend_from_slice(bytes);
            if self.hash.len + (buffers.bytes.len() as u64) < entry.len {
                continue;
            }
            self.hash.add(&buffers.bytes);
            self.index += 1;
            let last = self.index == buffers.entries.len();
            if !std::mem::take(&mut self.hash).matches(entry.len, entry.sha256)
                || (last && !input.exhausted(&source.member))
            {
                return Err(());
            }
            let mut part = template.clone();
            match entry.kind {
                Kind::Withheld => gap(&mut part, WITHHELD, entry.len),
                Kind::Body => {
                    let text = std::str::from_utf8(&buffers.bytes).map_err(|_| ())?;
                    part.text = String::with_capacity(clean_capacity(text.len()));
                    redact_with(text, &mut part.text, &mut |_| part.redacted = true);
                    part.complete = self.whole && last;
                }
            }
            buffers.bytes.clear();
            return Ok(Some(part));
        }
        Ok(None)
    }
}

fn gap(part: &mut PublicPart, reason: &str, len: u64) {
    part.kind = PublicKind::Gap;
    part.activity = Some(reason.into());
    part.withheld_bytes = Some(len);
}

/// Only a started send consumes an ordinal. Interrupted bodies are counted
/// by their tickets, while a started gap remains an end fact even on abandon.
struct SendSeq {
    ord: u64,
    public_offset: u64,
    named: u64,
    end_sent: bool,
}

pub(crate) struct Offer {
    pub part: PublicPart,
    decoded: u64,
}

/// Continue with a send, or yield after a chunk without a publishable entry.
/// Break only when the last required send has been accounted for.
pub(crate) type Step = std::ops::ControlFlow<(), Option<Offer>>;

enum Phase {
    Planning(Plan),
    Emitting(Emit),
    End,
    Done,
}

pub(crate) struct Job {
    job: RereadJob,
    buffers: Buffers,
    phase: Phase,
    seq: SendSeq,
    pub peak: usize,
}

impl RereadJob {
    /// The frame's own batch was abandoned before this job could begin.
    /// No ordinal or byte has been consumed. Keep both end facts without
    /// allocating either pass's buffers.
    pub(crate) fn abandon_unstarted(self) -> Vec<PublicPart> {
        let mut end = self.template;
        let mut unfinished = end.clone();
        gap(&mut unfinished, UNFINISHED, self.source.member.length);
        unfinished.part = 1;
        end.part = 2;
        vec![unfinished, end]
    }

    pub(crate) fn begin(self) -> Job {
        let buffers = Buffers {
            input: Input::new(&self.source.member),
            bytes: Vec::with_capacity(PART),
            entries: Vec::with_capacity(PLAN_CAP),
        };
        Job {
            job: self,
            peak: buffers.capacity(),
            buffers,
            phase: Phase::Planning(Plan::default()),
            seq: SendSeq {
                ord: 1,
                public_offset: 0,
                named: 0,
                end_sent: false,
            },
        }
    }
}

impl Job {
    pub(crate) fn unnamed(&self) -> u64 {
        self.job.source.member.length - self.seq.named
    }

    fn offer(&mut self, mut part: PublicPart, decoded: u64) -> Step {
        self.peak = self
            .peak
            .max(self.buffers.capacity() + part.text.capacity());
        part.part = self.seq.ord;
        part.first_offset = self.seq.public_offset;
        Step::Continue(Some(Offer { part, decoded }))
    }

    pub(crate) fn step(&mut self) -> Step {
        match &mut self.phase {
            Phase::Planning(plan) => match plan.step(&self.job.source, &mut self.buffers) {
                Ok(done) => {
                    if done {
                        self.phase = Phase::Emitting(Emit {
                            index: 0,
                            hash: Hash::default(),
                            whole: self.buffers.entries.iter().all(|e| e.kind == Kind::Body),
                        });
                    }
                    Step::Continue(None)
                }
                Err(()) => self.terminal(MISMATCH),
            },
            Phase::Emitting(emit) => {
                if emit.index == self.buffers.entries.len() {
                    return self.end();
                }
                let len = self.buffers.entries[emit.index].len;
                match emit.step(&self.job.source, &mut self.buffers, &self.job.template) {
                    Ok(Some(part)) => self.offer(part, len),
                    Ok(None) => Step::Continue(None),
                    Err(()) => self.terminal(MISMATCH),
                }
            }
            Phase::End => self.end(),
            Phase::Done => Step::Break(()),
        }
    }

    fn terminal(&mut self, why: &str) -> Step {
        let mut part = self.job.template.clone();
        gap(&mut part, why, self.unnamed());
        self.phase = Phase::End;
        self.offer(part, self.unnamed())
    }

    fn end(&mut self) -> Step {
        if self.seq.end_sent {
            self.phase = Phase::Done;
            Step::Break(())
        } else {
            self.offer(self.job.template.clone(), 0)
        }
    }

    /// Nonblocking tail on abandon. A started empty end already has a
    /// ticket; it must not be offered a second time.
    pub(crate) fn abandon(&mut self) -> Vec<PublicPart> {
        let mut out = Vec::new();
        if self.unnamed() == 0 && matches!(self.phase, Phase::Emitting(_)) {
            // The final entry was Sent, so abandon owes nothing (BR-6.8).
            return out;
        }
        if self.unnamed() > 0
            && let Step::Continue(Some(offer)) = self.terminal(UNFINISHED)
        {
            out.push(offer.sent(self));
        }
        if !matches!(self.phase, Phase::Done)
            && let Step::Continue(Some(offer)) = self.end()
        {
            out.push(offer.sent(self));
        }
        out
    }
}

/// The receipt stays local while ownership of the text moves to the sender.
pub(crate) struct Receipt {
    decoded: u64,
    body: Option<u64>,
}

impl Offer {
    pub(crate) fn split(self) -> (PublicPart, Receipt) {
        let body = (self.part.kind == PublicKind::ToolEnd).then_some(self.part.text.len() as u64);
        (
            self.part,
            Receipt {
                decoded: self.decoded,
                body,
            },
        )
    }

    pub(crate) fn sent(self, job: &mut Job) -> PublicPart {
        let (part, receipt) = self.split();
        receipt.finish(job, true);
        part
    }
}

impl Receipt {
    pub(crate) fn finish(self, job: &mut Job, sent: bool) {
        job.seq.ord += 1;
        if sent || self.body.is_none() {
            job.seq.named += self.decoded;
        }
        if !sent && self.body.is_none() {
            // Its ticket names the gap but the send did not complete.
            job.phase = Phase::End;
        }
        if let Some(bytes) = self.body {
            if sent {
                job.seq.end_sent = true;
                job.seq.public_offset += bytes;
            }
            if self.decoded == 0 {
                // An interrupted empty end also has its ticket.
                job.phase = Phase::Done;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{MemoryRawCopy, toolstream_c2a::v2};
    use crate::public_stream::{Mode, gap};
    use std::collections::BTreeSet;

    fn start(decoded: &str) -> Job {
        let quoted = serde_json::to_string(decoded).unwrap();
        let raw = &quoted.as_bytes()[1..quoted.len() - 1];
        let prefix = &raw[..raw.len().min(4096)];
        let source = Granted {
            frame_start: 0,
            member: Member {
                raw: 0..raw.len() as u64,
                prefix: 0..prefix.len() as u64,
                prefix_sha256: Sha256::digest(prefix).into(),
                sha256: Sha256::digest(decoded.as_bytes()).into(),
                length: decoded.len() as u64,
            },
            copy: Arc::new(MemoryRawCopy::new(raw)),
        };
        let mut template = gap(Mode::CodexAppServer, 9, "test");
        template.kind = PublicKind::ToolEnd;
        template.activity = None;
        template.native_item_id = "item/completed/X".into();
        template.block_key = "tool/X".into();
        template.stream = "output".into();
        RereadJob { source, template }.begin()
    }

    fn plan(job: &mut Job) {
        while matches!(job.phase, Phase::Planning(_)) {
            assert!(
                matches!(job.step(), Step::Continue(None)),
                "pass one must publish nothing"
            );
        }
    }

    fn next(job: &mut Job) -> Option<Offer> {
        loop {
            match job.step() {
                Step::Continue(None) => (),
                Step::Continue(Some(offer)) => return Some(offer),
                Step::Break(()) => return None,
            }
        }
    }

    // C16 New-interface, a budget (no behavioural red partner).
    #[test]
    fn test_027_06_reread_peak_is_bounded() {
        assert!(size_of::<Job>() < 1024);
        {
            // The production bound makes overflow unreachable. Pin the actual
            // cap too, without constructing a member larger than the pipe limit.
            let mut job = start("a");
            let mut plan = Plan::default();
            for _ in 0..4096 {
                plan.open.add(b"a");
                plan.close(&mut job.buffers, Kind::Body).unwrap();
            }
            plan.open.add(b"a");
            assert!(plan.close(&mut job.buffers, Kind::Body).is_err());
        }
        const SIZE: usize = 40 << 20;
        let patterns = [
            "a".repeat(63) + "\n",
            "a".repeat(128 << 10) + "\n",
            "\n".to_owned() + &"a".repeat(300 << 10) + "\n",
            "secret\n".repeat(37_449),
        ];
        for pattern in patterns {
            let mut text = pattern.repeat(SIZE.div_ceil(pattern.len()));
            text.truncate(SIZE);
            let mut job = start(&text);
            plan(&mut job);
            let n = job.buffers.entries.len();
            assert!(n > 0 && n <= 2 * SIZE.div_ceil(262_144) + 1);
            assert_eq!(job.buffers.entries.capacity(), 4096);
            // The total alone allows an oversized line buffer when there
            // is little text to redact. Check the two passes separately.
            assert_eq!(job.buffers.input.raw.capacity(), 65_536);
            assert_eq!(job.buffers.bytes.capacity(), 262_144);
            let mut total = 0;
            let mut emitted = 0;
            while let Some(offer) = next(&mut job) {
                assert_eq!(job.buffers.input.raw.capacity(), 65_536);
                assert_eq!(job.buffers.bytes.capacity(), 262_144);
                let len = offer.decoded as usize;
                total += len;
                emitted += 1;
                let p = offer.sent(&mut job);
                if len > 262_144 {
                    assert_eq!(p.kind, PublicKind::Gap);
                    assert_eq!(p.activity.as_deref(), Some(WITHHELD));
                    assert_eq!(p.withheld_bytes, Some(len as u64));
                } else {
                    assert_eq!(p.kind, PublicKind::ToolEnd);
                    assert_ne!(len, 0);
                    assert_eq!(p.text.capacity(), len / 7 * 11 + 10);
                    if pattern.starts_with("secret") && len == 262_143 {
                        assert_eq!(p.text.len(), 411_939);
                        assert!(p.redacted);
                    }
                }
            }
            assert_eq!(emitted, n);
            assert_eq!(total, SIZE);
            assert_eq!(job.unnamed(), 0);
            assert!(job.peak >= job.buffers.capacity() && job.peak <= 936_237);
        }
    }

    // C18 New-interface, partner E3. Interrupt before polling send, after
    // its ticket exists, or fail verification. Keep the two byte units apart.
    #[tokio::test]
    async fn test_011_05_reread_send_sequence_counts_are_exact() {
        let line = "q".repeat(PART + 1) + "\n";
        // BR-6.8: after the last entry has been Sent, abandon adds
        // nothing. A started but interrupted gap still needs the empty
        // end when no body was Sent. On success that end is mandatory.
        for how in ["sent", "interrupted", "success"] {
            let mut job = start(&line);
            let (part, receipt) = next(&mut job).unwrap().split();
            assert_eq!(part.withheld_bytes, Some(line.len() as u64));
            receipt.finish(&mut job, how != "interrupted");
            assert_eq!(job.unnamed(), 0);
            if how == "sent" {
                assert!(job.abandon().is_empty(), "already sent the last entry");
                continue;
            }
            let end = if how == "success" {
                next(&mut job).unwrap().sent(&mut job)
            } else {
                let tail = job.abandon();
                assert_eq!(tail.len(), 1);
                tail.into_iter().next().unwrap()
            };
            assert_eq!(end.part, 2);
            assert!(end.is_body() && end.text.is_empty() && !end.complete);
            assert!(next(&mut job).is_none());
        }
        let text = format!("secret\n{line}ab\n{line}xyz");
        let lens = [7, PART + 2, 3, PART + 2, 3];
        for k in 0..lens.len() {
            for fault in ["before", "inside", "mismatch"] {
                let mut job = start(&text);
                plan(&mut job);
                let mut seen = Vec::new();
                let mut sent = 0;
                for &len in &lens[..k] {
                    let p = next(&mut job).unwrap().sent(&mut job);
                    if p.kind == PublicKind::ToolEnd {
                        sent += len;
                    }
                    seen.push(p);
                }
                let mut hole = None;
                if fault == "mismatch" {
                    job.buffers.entries[k].sha256[0] ^= 1;
                    while let Some(offer) = next(&mut job) {
                        seen.push(offer.sent(&mut job));
                    }
                } else {
                    let offer = next(&mut job).unwrap();
                    if fault == "inside" {
                        let (publisher, mut receiver) = v2();
                        let mut full = gap(Mode::CodexAppServer, 0, "full");
                        full.text = "x".repeat(1 << 20);
                        publisher.send(full).await.unwrap();
                        // Settle the filler while retaining its byte permit.
                        let _held = receiver.try_recv().unwrap();
                        receiver.loss.settled();
                        let (p, receipt) = offer.split();
                        if p.is_body() {
                            hole = Some(p.part);
                        }
                        let bytes = p.text.len();
                        assert!(crate::adapter::at_once(publisher.send(p)).is_none());
                        receipt.finish(&mut job, false);
                        let loss = publisher.loss();
                        assert_eq!(
                            (loss.summary().unrecorded, loss.summary().bytes),
                            (1, bytes as u64)
                        );
                        seen.extend(
                            loss.unsettled_facts()
                                .into_iter()
                                .filter(|p| p.block_key == "tool/X"),
                        );
                    }
                    seen.extend(job.abandon());
                }
                let mut ords = BTreeSet::new();
                let mut public = 0;
                let mut withheld = 0;
                for (i, p) in seen.iter().enumerate() {
                    let ord = i as u64 + 1;
                    assert_eq!(p.part, ord + u64::from(hole.is_some_and(|h| h <= ord)));
                    assert!(ords.insert(p.part));
                    assert_eq!(p.first_offset, public);
                    public += p.text.len() as u64;
                    withheld += p.withheld_bytes.unwrap_or(0);
                    assert!(!p.complete);
                }
                assert_eq!(sent as u64 + withheld, text.len() as u64, "{k} {fault}");
                assert_eq!(
                    seen.iter()
                        .filter(|p| p.is_body() && p.text.is_empty())
                        .count(),
                    usize::from(sent == 0)
                );
                let named = lens[..k].iter().sum::<usize>()
                    + if fault == "inside" && k % 2 == 1 {
                        lens[k]
                    } else {
                        0
                    };
                let reason = if fault == "mismatch" {
                    MISMATCH
                } else {
                    UNFINISHED
                };
                let terminals: Vec<_> = seen
                    .iter()
                    .filter(|p| p.activity.as_deref() == Some(reason))
                    .collect();
                assert_eq!(terminals.len(), 1);
                assert_eq!(
                    terminals[0].withheld_bytes,
                    Some((text.len() - named) as u64)
                );
            }
        }
    }
}
