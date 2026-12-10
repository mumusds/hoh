use super::*;
use crate::block_action::{Anchor, BlockKind, MAX_UNRECOVERABLE_TOMBSTONES};
use std::collections::VecDeque;

const MIB: usize = 1024 * 1024;
const KIB: usize = 1024;

/// Deterministic splitmix64 PRNG for zero-dependency property testing.
#[derive(Debug)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}

/// A fake body: literal text, `unit` repeated and cut at a code point boundary to `len` bytes, or
/// raw bytes that need not be UTF-8.
#[derive(Debug, Clone)]
enum Text {
    Literal(String),
    Pattern { unit: String, len: usize },
    Raw(Vec<u8>),
}

impl Text {
    fn pattern(unit: &str, target: usize) -> Self {
        let mut len = target;
        while !unit.is_char_boundary(len % unit.len()) {
            len -= 1;
        }
        Text::Pattern {
            unit: unit.to_owned(),
            len,
        }
    }

    fn len(&self) -> usize {
        match self {
            Text::Literal(text) => text.len(),
            Text::Pattern { len, .. } => *len,
            Text::Raw(bytes) => bytes.len(),
        }
    }

    /// Bytes `[offset, offset + len)`, cut at the end of the text.
    fn bytes(&self, offset: usize, len: usize) -> Vec<u8> {
        let end = (offset + len).min(self.len());
        if offset >= end {
            return Vec::new();
        }
        match self {
            Text::Literal(text) => text.as_bytes()[offset..end].to_vec(),
            Text::Raw(bytes) => bytes[offset..end].to_vec(),
            Text::Pattern { unit, .. } => {
                let unit = unit.as_bytes();
                let mut out = Vec::with_capacity(end - offset);
                let mut pos = offset;
                while pos < end {
                    let i = pos % unit.len();
                    let take = (unit.len() - i).min(end - pos);
                    out.extend_from_slice(&unit[i..i + take]);
                    pos += take;
                }
                out
            }
        }
    }

    fn full(&self) -> String {
        String::from_utf8(self.bytes(0, self.len())).expect("fake texts are UTF-8")
    }
}

/// What the fake does with one started request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behavior {
    /// The requested bytes after `n` polls that return nothing.
    Exact { delay: u32 },
    /// A failed page of this kind.
    Fail(ReaderErrorKind),
    /// Only the first `n` requested bytes.
    Short(usize),
    /// The requested bytes followed by `n` more.
    Extra(usize),
}

#[derive(Debug)]
struct Pending {
    request: PageRequest,
    behavior: Behavior,
    polls_left: u32,
}

/// Deterministic, non-blocking fake reader. Behaviours come from per-`(block_id, offset)` queues,
/// else from a seeded generator in property mode, else exact and immediate.
#[derive(Debug, Default)]
struct FakeReader {
    texts: BTreeMap<(String, u64), Text>,
    rules: BTreeMap<(String, usize), VecDeque<Behavior>>,
    pending: BTreeMap<RequestId, Pending>,
    started: Vec<PageRequest>,
    random: Option<Rng>,
    /// Every answer given, in order: the request id and the page length or the error.
    answers: Vec<(RequestId, Result<usize, ReaderError>)>,
    /// Polls of an id that was never started or is already answered.
    stray_polls: usize,
}

impl FakeReader {
    fn text(&mut self, block_id: &str, seq: u64, text: Text) {
        self.texts.insert((block_id.to_owned(), seq), text);
    }

    fn rule(&mut self, block_id: &str, offset: usize, behavior: Behavior) {
        self.rules
            .entry((block_id.to_owned(), offset))
            .or_default()
            .push_back(behavior);
    }

    fn full(&self, block_id: &str, seq: u64) -> String {
        self.text_of(block_id, seq).full()
    }

    fn text_of(&self, block_id: &str, seq: u64) -> &Text {
        self.texts
            .get(&(block_id.to_owned(), seq))
            .expect("fake text registered")
    }

    /// `(block_id, offset, len)` of every started request, in order.
    fn started_ranges(&self) -> Vec<(String, usize, usize)> {
        self.started
            .iter()
            .map(|r| (r.block_id.clone(), r.offset, r.len))
            .collect()
    }

    fn random_behavior(rng: &mut Rng, len: usize) -> Behavior {
        match rng.usize(100) {
            0..=2 => Behavior::Fail(READER_ERROR_KINDS[rng.usize(READER_ERROR_KINDS.len())]),
            3..=4 if len >= 2 => Behavior::Short(len / 2),
            5..=6 => Behavior::Extra(1),
            7 => Behavior::Extra(MAX_PAGE_BYTES),
            8..=9 => Behavior::Exact { delay: 15 },
            10..=19 => Behavior::Exact { delay: 3 },
            _ => Behavior::Exact {
                delay: rng.usize(3) as u32,
            },
        }
    }
}

impl PageReader for FakeReader {
    fn start(&mut self, request: &PageRequest) {
        self.started.push(request.clone());
        let ruled = self
            .rules
            .get_mut(&(request.block_id.clone(), request.offset))
            .and_then(VecDeque::pop_front);
        let behavior = match (ruled, self.random.as_mut()) {
            (Some(b), _) => b,
            (None, Some(rng)) => Self::random_behavior(rng, request.len),
            (None, None) => Behavior::Exact { delay: 0 },
        };
        let polls_left = match behavior {
            Behavior::Exact { delay } => delay,
            _ => 0,
        };
        let previous = self.pending.insert(
            request.id,
            Pending {
                request: request.clone(),
                behavior,
                polls_left,
            },
        );
        assert!(previous.is_none(), "request ids are unique");
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        let Some(pending) = self.pending.get_mut(&id) else {
            self.stray_polls += 1;
            return None;
        };
        if pending.polls_left > 0 {
            pending.polls_left -= 1;
            return None;
        }
        let Pending {
            request, behavior, ..
        } = self.pending.remove(&id)?;
        let answer = match self.texts.get(&(request.block_id.clone(), request.seq)) {
            None => Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: "no such fake text".to_owned(),
            }),
            Some(text) => match behavior {
                Behavior::Exact { .. } => Ok(text.bytes(request.offset, request.len)),
                Behavior::Fail(kind) => Err(fake_failure(kind)),
                Behavior::Short(n) => Ok(text.bytes(request.offset, n)),
                Behavior::Extra(n) => {
                    let mut page = text.bytes(request.offset, request.len);
                    page.extend(std::iter::repeat_n(b'x', n));
                    Ok(page)
                }
            },
        };
        self.answers
            .push((id, answer.as_ref().map(Vec::len).map_err(Clone::clone)));
        Some(answer)
    }
}

/// Every reader error kind, each the fake's failure in turn.
const READER_ERROR_KINDS: [ReaderErrorKind; 12] = [
    ReaderErrorKind::Forbidden,
    ReaderErrorKind::NotFound,
    ReaderErrorKind::Invalid,
    ReaderErrorKind::RangeInvalid,
    ReaderErrorKind::Unreadable,
    ReaderErrorKind::DbBusy,
    ReaderErrorKind::DbFull,
    ReaderErrorKind::NotText,
    ReaderErrorKind::BindingMismatch,
    ReaderErrorKind::UnexpectedResponse,
    ReaderErrorKind::Timeout,
    ReaderErrorKind::Transport,
];

fn fake_failure(kind: ReaderErrorKind) -> ReaderError {
    ReaderError {
        kind,
        detail: "fake failure".to_owned(),
    }
}

fn desc(id: &str, run: Option<&str>, seq: u64) -> BlockDescriptor {
    BlockDescriptor {
        block_id: id.to_owned(),
        kind: BlockKind::Tool,
        run_id: run.map(str::to_owned),
        seq,
    }
}

/// Registers `text` with the fake and caches the descriptor.
fn add(list: &mut BlockList<FakeReader>, id: &str, seq: u64, text: Text) -> UpsertOutcome {
    let len = text.len();
    list.reader_mut().text(id, seq, text);
    list.upsert(desc(id, Some("R1"), seq), len)
}

/// Polls until no request is outstanding, collecting every event.
fn drain(list: &mut BlockList<FakeReader>) -> Vec<LoadEvent> {
    let mut events = Vec::new();
    for _ in 0..10_000 {
        if list.in_flight().is_empty() {
            return events;
        }
        events.extend(list.poll());
    }
    panic!("requests still outstanding after 10000 polls");
}

fn select(list: &mut BlockList<FakeReader>, id: &str) {
    list.apply(BlockAction::Select(id.to_owned()))
        .expect("a UI action");
}

fn loaded(id: &str, seq: u64) -> LoadEvent {
    LoadEvent::Loaded {
        block_id: id.to_owned(),
        seq,
        notices: Vec::new(),
    }
}

fn started(request: RequestId, evicted: &[&str]) -> BodyRequest {
    BodyRequest::Started {
        request,
        evicted: evicted.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn descriptor_bound_keeps_1000_and_drops_the_farthest_from_the_anchor_at_1001() {
    assert_eq!(MAX_CACHED_DESCRIPTORS, 1000);
    let mut list = BlockList::new(FakeReader::default());
    for i in 0..1000u64 {
        let outcome = add(
            &mut list,
            &format!("d-{i:04}"),
            i + 1,
            Text::Literal("正文".to_owned()),
        );
        assert_eq!(outcome, UpsertOutcome::Inserted { evicted: None });
    }
    assert_eq!(list.descriptor_count(), 1000);
    select(&mut list, "d-0999");
    list.set_viewport((990..1000).map(|i| format!("d-{i:04}")));

    // Limit + 1 at the tail: the farthest from the anchor (the oldest) is dropped.
    let outcome = add(&mut list, "d-1000", 1001, Text::Literal("新".to_owned()));
    assert_eq!(
        outcome,
        UpsertOutcome::Inserted {
            evicted: Some("d-0000".to_owned())
        }
    );
    assert_eq!(list.descriptor_count(), 1000);
    assert_eq!(list.state().descriptors().len(), 1000);
    assert_eq!(list.state().descriptor("d-0000"), None);

    // A prepend older than everything is itself the farthest: not cached.
    let outcome = add(&mut list, "old", 0, Text::Literal("旧".to_owned()));
    assert_eq!(outcome, UpsertOutcome::NotCached);
    assert_eq!(list.descriptor_count(), 1000);
    assert_eq!(list.state().descriptor("old"), None);

    // No fact is lost: near the new anchor the dropped descriptor comes back, and the farthest
    // non-viewport descriptor goes instead.
    select(&mut list, "d-0001");
    list.set_viewport((1..11).map(|i| format!("d-{i:04}")));
    let outcome = add(&mut list, "d-0000", 1, Text::Literal("正文".to_owned()));
    assert_eq!(
        outcome,
        UpsertOutcome::Inserted {
            evicted: Some("d-1000".to_owned())
        }
    );
    assert_eq!(list.descriptor_count(), 1000);
    for i in 1..11 {
        assert!(list.state().descriptor(&format!("d-{i:04}")).is_some());
    }
    assert_eq!(
        list.state().anchor(),
        Some(&Anchor {
            block_id: "d-0001".to_owned(),
            grapheme_offset: 0,
        })
    );
}

#[test]
fn body_bound_holds_exactly_4_mib_and_refuses_one_byte_more() {
    assert_eq!(MAX_CACHED_BODY_BYTES, 4_194_304);
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "a", 1, Text::pattern("中文ab", 4 * MIB));
    add(&mut list, "b", 2, Text::pattern("ab", 4 * MIB + 1));
    add(&mut list, "c", 3, Text::Literal("x".to_owned()));
    assert_eq!(list.body_len("a"), Some(4_194_304));
    assert_eq!(list.body_len("b"), Some(4_194_305));
    select(&mut list, "a");

    // At the limit: one 4 MiB body, reserved before the first page and loaded whole.
    assert_eq!(list.request_body("a"), started(1, &[]));
    assert_eq!(list.body_bytes(), 4_194_304);
    assert_eq!(drain(&mut list), vec![loaded("a", 1)]);
    assert_eq!(list.body_bytes(), 4_194_304);
    assert_eq!(list.reader().started.len(), 16);
    assert!(list.state().loaded_body("a") == Some(list.reader().full("a", 1).as_str()));

    // Limit + 1: a body one byte too long, and one more byte next to the full cache.
    assert_eq!(
        list.request_body("b"),
        BodyRequest::Refused(Refusal::BodyTooLarge {
            body_len: 4_194_305
        })
    );
    assert_eq!(
        list.request_body("c"),
        BodyRequest::Refused(Refusal::NoRoom {
            needed: 1,
            available: 0
        })
    );
    assert_eq!(list.body_bytes(), 4_194_304);
    assert_eq!(list.body_load("a"), Some(BodyLoad::Loaded));
    assert_eq!(list.reader().started.len(), 16, "refusals start nothing");
    assert!(list.in_flight().is_empty());
}

#[test]
fn in_flight_bound_allows_two_and_refuses_a_third_without_queueing() {
    assert_eq!(MAX_IN_FLIGHT_PAGES, 2);
    let mut list = BlockList::new(FakeReader::default());
    for (id, seq) in [("p", 1), ("q", 2), ("r", 3)] {
        add(&mut list, id, seq, Text::Literal(format!("{id}正文")));
    }
    list.reader_mut().rule("p", 0, Behavior::Exact { delay: 2 });
    list.reader_mut().rule("q", 0, Behavior::Exact { delay: 2 });

    assert_eq!(list.request_body("p"), started(1, &[]));
    assert_eq!(list.request_body("q"), started(2, &[]));
    assert_eq!(list.in_flight().len(), 2);
    assert_eq!(
        list.request_body("r"),
        BodyRequest::Refused(Refusal::InFlightLimit)
    );
    assert_eq!(list.request_body("p"), BodyRequest::Loading { request: 1 });
    assert_eq!(list.reader().started.len(), 2);
    let ids: Vec<RequestId> = list.in_flight().iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![1, 2]);

    assert_eq!(list.poll(), vec![]);
    assert_eq!(list.poll(), vec![]);
    assert_eq!(list.poll(), vec![loaded("p", 1), loaded("q", 2)]);
    assert!(list.in_flight().is_empty());

    // Nothing was queued: the third body starts only when asked again.
    assert_eq!(list.reader().started.len(), 2);
    assert_eq!(list.request_body("r"), started(3, &[]));
    assert_eq!(list.poll(), vec![loaded("r", 3)]);
    assert_eq!(list.state().loaded_body("r"), Some("r正文"));
}

#[test]
fn page_bound_requests_at_most_256_kib_and_rejects_longer_pages() {
    assert_eq!(MAX_PAGE_BYTES, 262_144);
    let mut list = BlockList::new(FakeReader::default());
    let mut big = "a".repeat(262_144);
    big.push('b');
    add(&mut list, "x", 1, Text::Literal(big.clone()));
    add(&mut list, "y", 2, Text::Literal("c".repeat(262_144)));
    add(&mut list, "z", 3, Text::Literal("d".repeat(1000)));

    // At the limit and one byte past it: two pages, 262144 then 1.
    assert_eq!(list.request_body("x"), started(1, &[]));
    assert_eq!(drain(&mut list), vec![loaded("x", 1)]);
    assert_eq!(
        list.reader().started_ranges(),
        vec![("x".to_owned(), 0, 262_144), ("x".to_owned(), 262_144, 1)]
    );
    assert!(list.state().loaded_body("x") == Some(big.as_str()));

    // A fake page of 262145 bytes is rejected; nothing of it is kept.
    let before = list.body_bytes();
    list.reader_mut().rule("y", 0, Behavior::Extra(1));
    assert_eq!(list.request_body("y"), started(3, &[]));
    let failed = LoadError::PageTooLarge { got: 262_145 };
    assert_eq!(
        drain(&mut list),
        vec![LoadEvent::Failed {
            block_id: "y".to_owned(),
            seq: 2,
            error: failed.clone(),
        }]
    );
    assert_eq!(list.body_load("y"), Some(BodyLoad::Failed(failed)));
    assert_eq!(list.state().body("y"), Some(&BlockBody::NotLoaded));
    assert_eq!(list.body_bytes(), before);

    // Longer than requested but within a page is rejected too.
    list.reader_mut().rule("z", 0, Behavior::Extra(1));
    assert_eq!(list.request_body("z"), started(4, &[]));
    assert_eq!(
        drain(&mut list),
        vec![LoadEvent::Failed {
            block_id: "z".to_owned(),
            seq: 3,
            error: LoadError::PageLongerThanRequested {
                got: 1001,
                requested: 1000
            },
        }]
    );
    assert_eq!(list.state().body("z"), Some(&BlockBody::NotLoaded));
    assert_eq!(list.body_bytes(), before);
}

#[test]
fn short_and_failing_pages_load_nothing_and_a_retry_loads_the_exact_text() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "s", 1, Text::pattern("文e\u{301}😀a", 300_000));
    let len = list.body_len("s").expect("cached");
    list.reader_mut().rule("s", 0, Behavior::Short(1000));
    list.reader_mut()
        .rule("s", 262_144, Behavior::Fail(ReaderErrorKind::Unreadable));

    // Short first page.
    assert_eq!(list.request_body("s"), started(1, &[]));
    assert_eq!(list.body_bytes(), len);
    assert_eq!(
        drain(&mut list),
        vec![LoadEvent::Failed {
            block_id: "s".to_owned(),
            seq: 1,
            error: LoadError::ShortPage {
                got: 1000,
                requested: 262_144
            },
        }]
    );
    assert_eq!(list.state().body("s"), Some(&BlockBody::NotLoaded));
    assert_eq!(list.body_bytes(), 0);

    // The first page arrives, the second fails: the first page's text is dropped too.
    assert_eq!(list.request_body("s"), started(2, &[]));
    assert_eq!(list.poll(), vec![]);
    assert!(matches!(
        list.body_load("s"),
        Some(BodyLoad::Loading {
            received: 262_144,
            ..
        })
    ));
    let failed = LoadError::Reader(ReaderError {
        kind: ReaderErrorKind::Unreadable,
        detail: "fake failure".to_owned(),
    });
    assert_eq!(
        list.poll(),
        vec![LoadEvent::Failed {
            block_id: "s".to_owned(),
            seq: 1,
            error: failed.clone(),
        }]
    );
    assert_eq!(list.body_load("s"), Some(BodyLoad::Failed(failed)));
    assert_eq!(list.state().body("s"), Some(&BlockBody::NotLoaded));
    assert_eq!(list.body_bytes(), 0);

    // A retry loads the exact text.
    assert_eq!(list.request_body("s"), started(4, &[]));
    assert_eq!(drain(&mut list), vec![loaded("s", 1)]);
    assert!(list.state().loaded_body("s") == Some(list.reader().full("s", 1).as_str()));
    assert_eq!(list.body_bytes(), len);
}

#[test]
fn every_reader_error_kind_reaches_the_failed_load_unchanged() {
    for kind in READER_ERROR_KINDS {
        // On the first page and on the second page of a two-page body.
        for offset in [0, 262_144] {
            let mut list = BlockList::new(FakeReader::default());
            add(&mut list, "k", 1, Text::pattern("文本", 262_150));
            let len = list.body_len("k").expect("cached");
            list.reader_mut().rule("k", offset, Behavior::Fail(kind));
            assert_eq!(list.request_body("k"), started(1, &[]));
            assert_eq!(list.body_bytes(), len);
            let error = LoadError::Reader(ReaderError {
                kind,
                detail: "fake failure".to_owned(),
            });
            assert_eq!(
                drain(&mut list),
                vec![LoadEvent::Failed {
                    block_id: "k".to_owned(),
                    seq: 1,
                    error: error.clone(),
                }],
                "{kind:?} at {offset}"
            );
            assert_eq!(list.body_load("k"), Some(BodyLoad::Failed(error)));
            assert_eq!(list.state().body("k"), Some(&BlockBody::NotLoaded));
            assert_eq!(list.body_bytes(), 0, "{kind:?} at {offset}");
            assert!(list.in_flight().is_empty());
        }
    }
}

#[test]
fn in_flight_is_in_load_start_order_and_a_next_page_keeps_its_slot() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "a", 1, Text::Literal("a".repeat(262_145)));
    add(&mut list, "b", 2, Text::Literal("b".to_owned()));
    list.reader_mut().rule("b", 0, Behavior::Exact { delay: 1 });
    assert_eq!(list.request_body("a"), started(1, &[]));
    assert_eq!(list.request_body("b"), started(2, &[]));

    // a's first page is answered; its next page, request 3, takes slot 0 ahead of request 2.
    assert_eq!(list.poll(), vec![]);
    let slots: Vec<(RequestId, &str, usize)> = list
        .in_flight()
        .iter()
        .map(|r| (r.id, r.block_id.as_str(), r.offset))
        .collect();
    assert_eq!(slots, vec![(3, "a", 262_144), (2, "b", 0)]);
    assert_eq!(list.poll(), vec![loaded("a", 1), loaded("b", 2)]);
    assert!(list.in_flight().is_empty());
}

#[test]
fn utf8_decoder_carries_at_most_3_bytes_at_every_split_of_1_to_4_byte_characters() {
    assert_eq!(MAX_UTF8_CARRY_BYTES, 3);
    // (text, carry after the first page for each split position 0..=len)
    let cases: [(&str, &[usize]); 4] = [
        ("xay", &[0, 0, 0, 0]),
        ("x\u{e9}y", &[0, 0, 1, 0, 0]),
        ("x中y", &[0, 0, 1, 2, 0, 0]),
        // U+1F600 split 1+3, 2+2 and 3+1.
        ("x\u{1F600}y", &[0, 0, 1, 2, 3, 0, 0]),
    ];
    for (text, carries) in cases {
        assert_eq!(carries.len(), text.len() + 1);
        for (split, expected_carry) in carries.iter().enumerate() {
            let bytes = text.as_bytes();
            let mut decoder = Utf8PageDecoder::new();
            let mut out = String::new();
            decoder.push(&bytes[..split], &mut out).expect("valid");
            assert_eq!(decoder.carry_len(), *expected_carry, "{text:?} at {split}");
            assert_eq!(
                out.len() + decoder.carry_len(),
                split,
                "{text:?} at {split}"
            );
            decoder.push(&bytes[split..], &mut out).expect("valid");
            assert_eq!(decoder.finish(), Ok(()));
            assert_eq!(out, text, "{text:?} at {split}");
            assert!(!out.contains('\u{FFFD}'));
        }
    }

    // One byte per page through a 4-byte emoji: the carry grows 1, 2, 3 and empties.
    let mut decoder = Utf8PageDecoder::new();
    let mut out = String::new();
    let mut carries = Vec::new();
    for byte in "\u{1F600}".as_bytes() {
        decoder.push(&[*byte], &mut out).expect("valid");
        carries.push(decoder.carry_len());
    }
    assert_eq!(carries, vec![1, 2, 3, 0]);
    assert_eq!(out, "\u{1F600}");

    // Three pages 1 + 1 + 2 through the same emoji.
    let mut decoder = Utf8PageDecoder::new();
    let mut out = String::new();
    for page in [&[0xF0u8][..], &[0x9F], &[0x98, 0x80]] {
        decoder.push(page, &mut out).expect("valid");
    }
    assert_eq!(out, "\u{1F600}");

    // Not UTF-8, and text ending inside a code point.
    let mut out = String::new();
    assert_eq!(
        Utf8PageDecoder::new().push(&[b'a', 0xFF], &mut out),
        Err(Utf8PageError::Invalid { offset: 1 })
    );
    let mut decoder = Utf8PageDecoder::new();
    let mut out = String::new();
    decoder.push(b"a", &mut out).expect("valid");
    decoder.push(&[0xF0], &mut out).expect("a prefix");
    assert_eq!(
        decoder.push(&[0x41], &mut out),
        Err(Utf8PageError::Invalid { offset: 1 })
    );
    let mut decoder = Utf8PageDecoder::new();
    let mut out = String::new();
    decoder
        .push(&[b'a', b'b', 0xE4, 0xB8], &mut out)
        .expect("a prefix");
    assert_eq!(decoder.carry_len(), 2);
    assert_eq!(
        decoder.finish(),
        Err(Utf8PageError::Truncated { offset: 2 })
    );
}

#[test]
fn page_edges_cutting_an_emoji_load_the_exact_text_through_the_list() {
    // The edge at 262144 falls after k bytes of U+1F600 (k = 0 and 4: on a boundary).
    for (k, expected_carry) in [(0usize, 0usize), (1, 1), (2, 2), (3, 3), (4, 0)] {
        let mut text = "a".repeat(262_144 - k);
        text.push('\u{1F600}');
        text.push('尾');
        let mut list = BlockList::new(FakeReader::default());
        add(&mut list, "e", 1, Text::Literal(text.clone()));
        assert_eq!(list.request_body("e"), started(1, &[]));
        assert_eq!(list.poll(), vec![]);
        assert_eq!(
            list.body_load("e"),
            Some(BodyLoad::Loading {
                received: 262_144,
                carry: expected_carry,
            }),
            "k = {k}"
        );
        assert_eq!(list.poll(), vec![loaded("e", 1)], "k = {k}");
        assert!(
            list.state().loaded_body("e") == Some(text.as_str()),
            "k = {k}"
        );
    }
}

#[test]
fn eviction_order_is_off_viewport_farthest_first_then_viewport_and_never_the_anchor() {
    const UNIT: &str = "中e\u{301}ab"; // 8 bytes, so 512 KiB and 4 MiB are whole units
    let mut list = BlockList::new(FakeReader::default());
    for i in 0..10u64 {
        let len = if i == 5 { 4 * MIB } else { 512 * KIB };
        add(
            &mut list,
            &format!("e{i}"),
            10 * (i + 1),
            Text::pattern(UNIT, len),
        );
    }
    assert_eq!(list.body_len("e0"), Some(524_288));
    assert_eq!(list.body_len("e5"), Some(4_194_304));
    for id in ["e0", "e1", "e2", "e3", "e4", "e6", "e7", "e8"] {
        assert!(
            matches!(list.request_body(id), BodyRequest::Started { evicted, .. } if evicted.is_empty())
        );
        drain(&mut list);
    }
    assert_eq!(list.body_bytes(), 4_194_304);

    // Positions e0..e9 = 0..9. Anchor e5 (offset 7, body not loaded), viewport e4 e5 e6 e8:
    // distances e0:5 e1:4 e2:3 e3:2 e4:1 e6:1 e7:2 e8:3 e9:4.
    select(&mut list, "e5");
    list.apply(BlockAction::SetGraphemeOffset(7)).expect("UI");
    list.set_viewport(["e4", "e5", "e6", "e8"]);
    let anchor = Some(Anchor {
        block_id: "e5".to_owned(),
        grapheme_offset: 7,
    });

    // Off-screen e9 (distance 4, later than e1) may evict only the farther e0 (distance 5).
    // Requests 1..=16 were the eight two-page bodies.
    assert_eq!(list.request_body("e9"), started(17, &["e0"]));
    assert_eq!(drain(&mut list), vec![loaded("e9", 100)]);
    assert_eq!(list.state().body("e0"), Some(&BlockBody::Evicted));
    assert_eq!(list.body_load("e0"), Some(BodyLoad::Idle));

    // The anchor's 4 MiB body evicts everything, in order: off-screen e9 (4, later) e1 (4) e2 (3)
    // e7 (2, later) e3 (2), then viewport e8 (3) e6 (1, later) e4 (1).
    let order = ["e9", "e1", "e2", "e7", "e3", "e8", "e6", "e4"];
    assert_eq!(list.request_body("e5"), started(19, &order));
    for id in order {
        assert_eq!(list.state().body(id), Some(&BlockBody::Evicted), "{id}");
        assert_eq!(list.body_load(id), Some(BodyLoad::Idle), "{id}");
    }
    assert_eq!(list.state().anchor().cloned(), anchor);
    assert_eq!(drain(&mut list), vec![loaded("e5", 60)]);
    assert!(list.state().loaded_body("e5") == Some(list.reader().full("e5", 60).as_str()));
    assert_eq!(list.body_bytes(), 4_194_304);

    // The anchor's body comes last: it is never evicted for another block.
    assert_eq!(
        list.request_body("e4"),
        BodyRequest::Refused(Refusal::NoRoom {
            needed: 524_288,
            available: 0
        })
    );
    assert_eq!(list.body_load("e5"), Some(BodyLoad::Loaded));
    assert_eq!(list.state().anchor().cloned(), anchor);
}

#[test]
fn an_evicted_body_is_fetched_again_on_return_and_the_anchor_is_kept() {
    const UNIT: &str = "文a\u{1F600}"; // 8 bytes
    let mut list = BlockList::new(FakeReader::default());
    for (i, id) in ["f0", "f1", "f2", "f3"].iter().enumerate() {
        add(&mut list, id, i as u64 + 1, Text::pattern(UNIT, 2 * MIB));
    }
    select(&mut list, "f0");
    list.apply(BlockAction::SetGraphemeOffset(3)).expect("UI");
    list.set_viewport(["f0", "f1"]);
    for id in ["f0", "f1"] {
        list.request_body(id);
        drain(&mut list);
    }
    assert_eq!(list.body_bytes(), 4_194_304);

    // The wheel moves the viewport away from the selected f0: f2 evicts the off-screen f1, but
    // never the anchor's body, so f3 is refused.
    list.set_viewport(["f2", "f3"]);
    assert_eq!(list.request_body("f2"), started(17, &["f1"]));
    drain(&mut list);
    assert_eq!(
        list.request_body("f3"),
        BodyRequest::Refused(Refusal::NoRoom {
            needed: 2_097_152,
            available: 0
        })
    );
    assert_eq!(list.state().body("f1"), Some(&BlockBody::Evicted));
    assert_eq!(list.body_load("f1"), Some(BodyLoad::Idle));
    assert_eq!(list.body_load("f0"), Some(BodyLoad::Loaded));
    let anchor = Some(Anchor {
        block_id: "f0".to_owned(),
        grapheme_offset: 3,
    });
    assert_eq!(list.state().anchor().cloned(), anchor);

    // Back on f0 f1: f1 is fetched again from offset 0 (f2 is now off-screen and goes).
    list.set_viewport(["f0", "f1"]);
    let before = list.reader().started.len();
    assert_eq!(list.request_body("f1"), started(25, &["f2"]));
    assert_eq!(drain(&mut list), vec![loaded("f1", 2)]);
    let refetched: Vec<(String, usize, usize)> = list.reader().started_ranges()[before..].to_vec();
    assert_eq!(refetched.len(), 8);
    assert_eq!(refetched[0], ("f1".to_owned(), 0, 262_144));
    assert!(list.state().loaded_body("f1") == Some(list.reader().full("f1", 2).as_str()));
    assert_eq!(list.state().anchor().cloned(), anchor);
}

#[test]
fn a_stale_answer_keeps_its_slot_until_it_arrives_and_is_discarded() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "v", 1, Text::Literal("旧版本".to_owned()));
    add(&mut list, "w", 2, Text::Literal("别的块".to_owned()));
    list.reader_mut().rule("v", 0, Behavior::Exact { delay: 1 });
    list.reader_mut().rule("w", 0, Behavior::Exact { delay: 1 });
    assert_eq!(list.request_body("v"), started(1, &[]));
    assert_eq!(list.request_body("w"), started(2, &[]));

    // A newer version of v and the reclaim of w while their pages are in flight: both
    // reservations are released at once, both slots stay taken, nothing is cancelled.
    assert_eq!(
        add(
            &mut list,
            "v",
            3,
            Text::Literal("新版本e\u{301}".to_owned())
        ),
        UpsertOutcome::Updated
    );
    list.apply(BlockAction::MarkUnrecoverable("w".to_owned()))
        .expect("a UI action");
    assert_eq!(list.body_bytes(), 0);
    assert_eq!(list.in_flight().len(), 2);
    assert_eq!(
        list.request_body("v"),
        BodyRequest::Refused(Refusal::InFlightLimit)
    );
    assert_eq!(list.poll(), vec![]);
    assert_eq!(
        list.poll(),
        vec![
            LoadEvent::Discarded {
                block_id: "v".to_owned(),
                seq: 1,
                request: 1
            },
            LoadEvent::Discarded {
                block_id: "w".to_owned(),
                seq: 2,
                request: 2
            },
        ]
    );
    assert_eq!(list.state().body("v"), Some(&BlockBody::NotLoaded));
    assert_eq!(list.descriptor_count(), 1);
    assert_eq!(list.request_body("v"), started(3, &[]));
    assert_eq!(list.poll(), vec![loaded("v", 3)]);
    assert_eq!(list.state().loaded_body("v"), Some("新版本e\u{301}"));

    // A repeated or older event is ignored and keeps the loaded body.
    assert_eq!(
        add(
            &mut list,
            "v",
            3,
            Text::Literal("新版本e\u{301}".to_owned())
        ),
        UpsertOutcome::Ignored
    );
    assert_eq!(
        list.upsert(desc("v", Some("R1"), 1), 9),
        UpsertOutcome::Ignored
    );
    assert_eq!(list.body_load("v"), Some(BodyLoad::Loaded));
    assert_eq!(list.body_bytes(), "新版本e\u{301}".len());
}

fn request(id: RequestId, block_id: &str, seq: u64, offset: usize, len: usize) -> PageRequest {
    PageRequest {
        id,
        block_id: block_id.to_owned(),
        seq,
        offset,
        len,
    }
}

#[test]
fn an_old_version_answer_after_the_new_load_started_is_discarded_and_keeps_the_new_load() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "v", 1, Text::Literal("旧版本".to_owned()));
    // The old page answers on the second poll, the new version's first page on the third.
    list.reader_mut().rule("v", 0, Behavior::Exact { delay: 1 });
    list.reader_mut().rule("v", 0, Behavior::Exact { delay: 2 });
    assert_eq!(list.request_body("v"), started(1, &[]));
    assert_eq!(list.body_bytes(), 9);

    // 262142 + 4 + 3 = 262149 bytes; the page edge at 262144 cuts the emoji after 2 bytes.
    let mut new_text = "a".repeat(262_142);
    new_text.push_str("\u{1F600}尾");
    assert_eq!(
        add(&mut list, "v", 2, Text::Literal(new_text.clone())),
        UpsertOutcome::Updated
    );
    assert_eq!(list.body_bytes(), 0);
    assert_eq!(list.request_body("v"), started(2, &[]));
    assert_eq!(
        list.in_flight(),
        &[request(1, "v", 1, 0, 9), request(2, "v", 2, 0, 262_144)]
    );
    assert_eq!(list.body_bytes(), 262_149);
    assert_eq!(list.poll(), vec![]);

    // The old answer arrives first: dropped, and the new load keeps its request, state and
    // whole reservation.
    assert_eq!(
        list.poll(),
        vec![LoadEvent::Discarded {
            block_id: "v".to_owned(),
            seq: 1,
            request: 1,
        }]
    );
    assert_eq!(list.in_flight(), &[request(2, "v", 2, 0, 262_144)]);
    assert_eq!(
        list.body_load("v"),
        Some(BodyLoad::Loading {
            received: 0,
            carry: 0
        })
    );
    assert_eq!(list.body_bytes(), 262_149);
    assert_eq!(list.request_body("v"), BodyRequest::Loading { request: 2 });
    assert_eq!(list.state().body("v"), Some(&BlockBody::NotLoaded));

    // The new body then completes byte-exact across the cut emoji.
    assert_eq!(list.poll(), vec![]);
    assert_eq!(list.in_flight(), &[request(3, "v", 2, 262_144, 5)]);
    assert_eq!(
        list.body_load("v"),
        Some(BodyLoad::Loading {
            received: 262_144,
            carry: 2
        })
    );
    assert_eq!(list.body_bytes(), 262_149);
    assert_eq!(list.poll(), vec![loaded("v", 2)]);
    assert!(list.state().loaded_body("v") == Some(new_text.as_str()));
    assert_eq!(list.body_load("v"), Some(BodyLoad::Loaded));
    assert_eq!(list.body_bytes(), 262_149);
    assert!(list.in_flight().is_empty());
}

#[test]
fn a_reload_after_the_descriptor_drop_matches_answers_by_request_id_not_by_range() {
    let mut list = BlockList::new(FakeReader::default());
    for i in 0..1000u64 {
        add(
            &mut list,
            &format!("d-{i:04}"),
            i + 1,
            Text::Literal("正文".to_owned()),
        );
    }
    list.reader_mut()
        .rule("d-0000", 0, Behavior::Exact { delay: 1 });
    list.reader_mut()
        .rule("d-0000", 0, Behavior::Exact { delay: 2 });
    assert_eq!(list.request_body("d-0000"), started(1, &[]));
    assert_eq!(list.body_bytes(), 6);

    // At the bound the loading d-0000 is the farthest from the anchor: its descriptor goes,
    // its reservation is released and its request keeps the slot.
    select(&mut list, "d-0999");
    list.set_viewport((990..1000).map(|i| format!("d-{i:04}")));
    assert_eq!(
        add(&mut list, "d-1000", 1001, Text::Literal("新".to_owned())),
        UpsertOutcome::Inserted {
            evicted: Some("d-0000".to_owned())
        }
    );
    assert_eq!(list.body_load("d-0000"), None);
    assert_eq!(list.body_bytes(), 0);
    assert_eq!(list.in_flight(), &[request(1, "d-0000", 1, 0, 6)]);

    // Back near the anchor, the same version comes back and is requested again: the same
    // (block_id, seq, offset, len) is outstanding under two request ids.
    select(&mut list, "d-0001");
    list.set_viewport((1..11).map(|i| format!("d-{i:04}")));
    assert_eq!(
        add(&mut list, "d-0000", 1, Text::Literal("正文".to_owned())),
        UpsertOutcome::Inserted {
            evicted: Some("d-1000".to_owned())
        }
    );
    assert_eq!(list.request_body("d-0000"), started(2, &[]));
    assert_eq!(
        list.in_flight(),
        &[request(1, "d-0000", 1, 0, 6), request(2, "d-0000", 1, 0, 6)]
    );
    assert_eq!(list.body_bytes(), 6);
    assert_eq!(list.poll(), vec![]);

    // Request 1's answer has the right bytes but is not the request the load waits on.
    assert_eq!(
        list.poll(),
        vec![LoadEvent::Discarded {
            block_id: "d-0000".to_owned(),
            seq: 1,
            request: 1,
        }]
    );
    assert_eq!(list.in_flight(), &[request(2, "d-0000", 1, 0, 6)]);
    assert_eq!(
        list.body_load("d-0000"),
        Some(BodyLoad::Loading {
            received: 0,
            carry: 0
        })
    );
    assert_eq!(list.body_bytes(), 6);
    assert_eq!(list.state().body("d-0000"), Some(&BlockBody::NotLoaded));
    assert_eq!(
        list.request_body("d-0000"),
        BodyRequest::Loading { request: 2 }
    );

    assert_eq!(list.poll(), vec![loaded("d-0000", 1)]);
    assert_eq!(list.state().loaded_body("d-0000"), Some("正文"));
    assert_eq!(list.body_bytes(), 6);
    assert!(list.in_flight().is_empty());
}

#[test]
fn invalid_or_truncated_utf8_from_the_reader_fails_the_load_and_frees_slot_and_reservation() {
    let a = |n: usize| vec![b'a'; n];
    let cat = |parts: &[&[u8]]| parts.concat();
    // (body, carry after a first full page if the body has two pages, error)
    let cases: Vec<(Vec<u8>, Option<usize>, LoadError)> = vec![
        (
            b"ok\xFFzz".to_vec(),
            None,
            LoadError::InvalidUtf8 { offset: 2 },
        ),
        (
            cat(&[&a(262_144), &[0xFF, b'b']]),
            Some(0),
            LoadError::InvalidUtf8 { offset: 262_144 },
        ),
        // A 3-byte lead at the end of page 1 followed by ASCII on page 2.
        (
            cat(&[&a(262_143), &[0xE4], b"AB"]),
            Some(1),
            LoadError::InvalidUtf8 { offset: 262_143 },
        ),
        (
            b"ab\xE4\xB8".to_vec(),
            None,
            LoadError::TruncatedUtf8 { offset: 2 },
        ),
        // The body ends after 3 of the emoji's 4 bytes, across the page edge.
        (
            cat(&[&a(262_143), &[0xF0], &[0x9F, 0x98]]),
            Some(1),
            LoadError::TruncatedUtf8 { offset: 262_143 },
        ),
    ];
    for (body, carry, error) in cases {
        let len = body.len();
        let mut list = BlockList::new(FakeReader::default());
        add(&mut list, "u", 1, Text::Raw(body));
        add(&mut list, "ok", 2, Text::Literal("好".to_owned()));
        assert_eq!(list.request_body("u"), started(1, &[]));
        assert_eq!(list.body_bytes(), len, "{error:?}");
        if let Some(carry) = carry {
            assert_eq!(list.poll(), vec![]);
            assert_eq!(
                list.body_load("u"),
                Some(BodyLoad::Loading {
                    received: 262_144,
                    carry
                }),
                "{error:?}"
            );
        }
        assert_eq!(
            list.poll(),
            vec![LoadEvent::Failed {
                block_id: "u".to_owned(),
                seq: 1,
                error: error.clone(),
            }]
        );
        assert_eq!(list.body_load("u"), Some(BodyLoad::Failed(error.clone())));
        assert_eq!(list.state().body("u"), Some(&BlockBody::NotLoaded));
        assert_eq!(list.state().loaded_body("u"), None);
        assert_eq!(list.body_bytes(), 0, "{error:?}");
        assert!(list.in_flight().is_empty(), "{error:?}");

        // Both slots and the whole bound are free again.
        let next = if carry.is_some() { 3 } else { 2 };
        assert_eq!(list.request_body("ok"), started(next, &[]));
        assert_eq!(list.poll(), vec![loaded("ok", 2)]);
        assert_eq!(list.body_bytes(), 3);
    }
}

#[test]
fn loading_a_shorter_body_reports_the_anchor_clamp_and_apply_refuses_cache_actions() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "c", 1, Text::Literal("短e\u{301}文".to_owned()));
    select(&mut list, "c");
    list.apply(BlockAction::SetGraphemeOffset(50)).expect("UI");
    list.request_body("c");
    assert_eq!(
        list.poll(),
        vec![LoadEvent::Loaded {
            block_id: "c".to_owned(),
            seq: 1,
            notices: vec![Notice::AnchorClamped {
                block_id: "c".to_owned(),
                requested: 50,
                clamped: 2,
            }],
        }]
    );

    for owned in [
        BlockAction::UpsertBlock {
            descriptor: desc("c", Some("R1"), 9),
            body: BlockBody::Loaded("x".to_owned()),
        },
        BlockAction::LoadBody {
            block_id: "c".to_owned(),
            seq: 1,
            text: "x".to_owned(),
        },
        BlockAction::EvictBody("c".to_owned()),
        BlockAction::EvictDescriptor("c".to_owned()),
    ] {
        assert_eq!(list.apply(owned), Err(CacheOwnedAction));
    }
    assert_eq!(list.state().loaded_body("c"), Some("短e\u{301}文"));

    // An empty body loads without a page request.
    add(&mut list, "empty", 2, Text::Literal(String::new()));
    let before = list.reader().started.len();
    assert_eq!(
        list.request_body("empty"),
        BodyRequest::Loaded {
            notices: Vec::new()
        }
    );
    assert_eq!(list.reader().started.len(), before);
    assert_eq!(list.state().loaded_body("empty"), Some(""));
    assert_eq!(
        list.request_body("missing"),
        BodyRequest::Refused(Refusal::UnknownBlock)
    );
}

#[test]
fn an_empty_new_version_reports_the_anchor_clamp_from_request_body() {
    let mut list = BlockList::new(FakeReader::default());
    add(&mut list, "c", 1, Text::Literal("abcdef".to_owned()));
    select(&mut list, "c");
    assert_eq!(list.request_body("c"), started(1, &[]));
    assert_eq!(list.poll(), vec![loaded("c", 1)]);
    list.apply(BlockAction::SetGraphemeOffset(5)).expect("UI");
    let at = |offset| {
        Some(Anchor {
            block_id: "c".to_owned(),
            grapheme_offset: offset,
        })
    };
    assert_eq!(list.state().anchor().cloned(), at(5));

    // The new version's body is empty: the upsert keeps the offset, and the load that
    // request_body completes at once clamps it to 0 and says so.
    assert_eq!(
        add(&mut list, "c", 2, Text::Literal(String::new())),
        UpsertOutcome::Updated
    );
    assert_eq!(list.state().anchor().cloned(), at(5));
    assert_eq!(
        list.request_body("c"),
        BodyRequest::Loaded {
            notices: vec![Notice::AnchorClamped {
                block_id: "c".to_owned(),
                requested: 5,
                clamped: 0,
            }],
        }
    );
    assert_eq!(list.state().anchor().cloned(), at(0));
    assert_eq!(list.state().loaded_body("c"), Some(""));
    assert_eq!(list.body_load("c"), Some(BodyLoad::Loaded));
    assert_eq!(list.body_bytes(), 0);
    assert_eq!(
        list.reader().started.len(),
        1,
        "an empty body needs no page"
    );
    assert!(list.in_flight().is_empty());
    assert_eq!(list.poll(), vec![]);

    // Asked again, the body is already loaded: nothing new to report.
    assert_eq!(
        list.request_body("c"),
        BodyRequest::Loaded {
            notices: Vec::new()
        }
    );
}

/// Checks every bound and the state/cache agreement; panics on the first violation.
fn assert_cache_invariants(list: &BlockList<FakeReader>) {
    let state = list.state();
    assert!(list.descriptor_count() <= MAX_CACHED_DESCRIPTORS);
    assert_eq!(list.descriptor_count(), state.descriptors().len());
    assert!(list.body_bytes() <= MAX_CACHED_BODY_BYTES);
    assert!(list.in_flight().len() <= MAX_IN_FLIGHT_PAGES);
    for request in list.in_flight() {
        assert!((1..=MAX_PAGE_BYTES).contains(&request.len));
    }
    let mut loaded_bytes = 0usize;
    for d in state.descriptors() {
        let load = list
            .body_load(&d.block_id)
            .expect("every descriptor is cached");
        let body = state
            .body(&d.block_id)
            .expect("every descriptor has a body");
        assert_eq!(load == BodyLoad::Loaded, body.is_loaded(), "{}", d.block_id);
        if let Some(text) = body.as_loaded() {
            assert_eq!(Some(text.len()), list.body_len(&d.block_id));
            loaded_bytes += text.len();
        }
        if let BodyLoad::Loading { received, carry } = load {
            assert!(received < list.body_len(&d.block_id).unwrap_or(0));
            assert!(carry <= MAX_UTF8_CARRY_BYTES);
        }
    }
    assert!(loaded_bytes <= list.body_bytes());
    for id in list.viewport() {
        assert!(state.descriptor(id).is_some());
    }
}

fn assert_loaded_bodies_equal_the_fake(list: &BlockList<FakeReader>) {
    for d in list.state().descriptors() {
        if let Some(text) = list.state().loaded_body(&d.block_id) {
            assert!(
                text == list.reader().full(&d.block_id, d.seq),
                "{} differs from the fake text",
                d.block_id
            );
        }
    }
}

/// Expected body lifecycle of a cached block in [`Model`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Life {
    Idle,
    Loading { request: RequestId, received: usize },
    Loaded,
    Failed(LoadError),
}

#[derive(Debug, Clone)]
struct ModelBlock {
    descriptor: BlockDescriptor,
    len: usize,
    life: Life,
}

/// Reference model for the property test, computed only from the test's own inputs (the
/// descriptors it upserts, the viewport it sets, the bodies it requests, the blocks it reclaims)
/// and the fake's answers, never from the list's accounting. Where the list chooses (the
/// descriptor dropped at the bound, the bodies evicted for room) the model takes the list's
/// choice but checks it against every rule it can decide on its own.
#[derive(Debug)]
struct Model {
    blocks: BTreeMap<String, ModelBlock>,
    viewport: BTreeSet<String>,
    /// Outstanding requests by id.
    in_flight: BTreeMap<RequestId, PageRequest>,
    next_request: RequestId,
    /// Descriptors dropped at the bound or not cached; they may come back.
    dropped: Vec<(BlockDescriptor, usize)>,
    /// Reclaimed descriptors; a replay of the same version is ignored.
    reclaimed: Vec<(BlockDescriptor, usize)>,
}

impl Model {
    fn new() -> Self {
        Self {
            blocks: BTreeMap::new(),
            viewport: BTreeSet::new(),
            in_flight: BTreeMap::new(),
            next_request: 1,
            dropped: Vec::new(),
            reclaimed: Vec::new(),
        }
    }

    /// Loaded bodies plus the whole length of every body being loaded.
    fn reservation(&self) -> usize {
        self.blocks
            .values()
            .filter(|b| matches!(b.life, Life::Loading { .. } | Life::Loaded))
            .map(|b| b.len)
            .sum()
    }

    /// Eviction class: 0 off-screen, 1 viewport, 2 anchor.
    fn class(&self, block_id: &str, anchor: Option<&Anchor>) -> u8 {
        if anchor.is_some_and(|a| a.block_id == block_id) {
            2
        } else if self.viewport.contains(block_id) {
            1
        } else {
            0
        }
    }

    fn upsert(
        &mut self,
        descriptor: &BlockDescriptor,
        len: usize,
        actual: &UpsertOutcome,
        anchor: Option<&Anchor>,
    ) {
        let id = descriptor.block_id.as_str();
        let seq = descriptor.seq;
        if self
            .reclaimed
            .iter()
            .any(|(d, _)| d.block_id == id && seq <= d.seq)
        {
            assert_eq!(*actual, UpsertOutcome::Ignored, "replay of reclaimed {id}");
            return;
        }
        if let Some(block) = self.blocks.get_mut(id) {
            if seq <= block.descriptor.seq {
                assert_eq!(*actual, UpsertOutcome::Ignored, "{id} at {seq}");
            } else {
                assert_eq!(*actual, UpsertOutcome::Updated, "{id} at {seq}");
                *block = ModelBlock {
                    descriptor: descriptor.clone(),
                    len,
                    life: Life::Idle,
                };
            }
            return;
        }
        // A newer version of a reclaimed block clears its tombstone.
        self.reclaimed.retain(|(d, _)| d.block_id != id);
        self.dropped.retain(|(d, _)| d.block_id != id);
        let fresh = ModelBlock {
            descriptor: descriptor.clone(),
            len,
            life: Life::Idle,
        };
        if self.blocks.len() < MAX_CACHED_DESCRIPTORS {
            assert_eq!(*actual, UpsertOutcome::Inserted { evicted: None }, "{id}");
            self.blocks.insert(id.to_owned(), fresh);
            return;
        }
        match actual {
            UpsertOutcome::Inserted {
                evicted: Some(victim),
            } => {
                assert_ne!(victim, id);
                assert!(
                    self.class(victim, anchor) == 0,
                    "{victim} is the anchor or in the viewport"
                );
                let gone = self.blocks.remove(victim).expect("the victim was cached");
                self.dropped.push((gone.descriptor, gone.len));
                self.blocks.insert(id.to_owned(), fresh);
            }
            UpsertOutcome::NotCached => self.dropped.push((descriptor.clone(), len)),
            other => panic!("{id} at the bound: {other:?}"),
        }
    }

    fn request_body(&mut self, id: &str, actual: &BodyRequest, anchor: Option<&Anchor>) {
        let block = self
            .blocks
            .get(id)
            .expect("requests pick cached blocks")
            .clone();
        match block.life {
            Life::Loaded => {
                assert_eq!(
                    *actual,
                    BodyRequest::Loaded {
                        notices: Vec::new()
                    },
                    "{id}"
                );
                return;
            }
            Life::Loading { request, .. } => {
                assert_eq!(*actual, BodyRequest::Loading { request }, "{id}");
                return;
            }
            Life::Idle | Life::Failed(_) => {}
        }
        if block.len > MAX_CACHED_BODY_BYTES {
            assert_eq!(
                *actual,
                BodyRequest::Refused(Refusal::BodyTooLarge {
                    body_len: block.len
                })
            );
            return;
        }
        if block.len == 0 {
            let notices = match anchor {
                Some(a) if a.block_id == id && a.grapheme_offset > 0 => {
                    vec![Notice::AnchorClamped {
                        block_id: id.to_owned(),
                        requested: a.grapheme_offset,
                        clamped: 0,
                    }]
                }
                _ => Vec::new(),
            };
            assert_eq!(*actual, BodyRequest::Loaded { notices }, "{id}");
            self.blocks.get_mut(id).expect("cached").life = Life::Loaded;
            return;
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_PAGES {
            assert_eq!(
                *actual,
                BodyRequest::Refused(Refusal::InFlightLimit),
                "{id}"
            );
            return;
        }
        let free = MAX_CACHED_BODY_BYTES - self.reservation();
        let own = self.class(id, anchor);
        let loaded_bytes = |accept: &dyn Fn(u8) -> bool| -> usize {
            self.blocks
                .iter()
                .filter(|(b, m)| {
                    b.as_str() != id && m.life == Life::Loaded && accept(self.class(b, anchor))
                })
                .map(|(_, m)| m.len)
                .sum()
        };
        // Bodies of an earlier class can always be evicted, of a later class never.
        let surely = free + loaded_bytes(&|c| c < own);
        let at_most = free + loaded_bytes(&|c| c <= own);
        match actual {
            BodyRequest::Started { request, evicted } => {
                assert_eq!(*request, self.next_request, "{id}");
                assert!(at_most >= block.len, "{id} started without room");
                let mut freed = free;
                for victim in evicted {
                    assert!(freed < block.len, "{id} evicted {victim} after it fit");
                    assert_ne!(victim, id);
                    assert!(self.class(victim, anchor) <= own, "{victim} outranks {id}");
                    let v = self.blocks.get_mut(victim).expect("the victim is cached");
                    assert_eq!(v.life, Life::Loaded, "{victim} was not loaded");
                    v.life = Life::Idle;
                    freed += v.len;
                }
                assert!(freed >= block.len, "{id} started without room");
                self.blocks.get_mut(id).expect("cached").life = Life::Loading {
                    request: *request,
                    received: 0,
                };
                self.in_flight.insert(
                    *request,
                    PageRequest {
                        id: *request,
                        block_id: id.to_owned(),
                        seq: block.descriptor.seq,
                        offset: 0,
                        len: block.len.min(MAX_PAGE_BYTES),
                    },
                );
                self.next_request += 1;
            }
            BodyRequest::Refused(Refusal::NoRoom { needed, available }) => {
                assert_eq!(*needed, block.len);
                assert!(surely < block.len, "{id} refused although it fits");
                assert!((surely..=at_most).contains(available), "{id}: {available}");
                assert!(*available < block.len);
            }
            other => panic!("{id}: {other:?}, expected Started or NoRoom"),
        }
    }

    /// The events the fake's `answers` must produce, in order; applies them.
    fn poll(
        &mut self,
        answers: Vec<(RequestId, Result<usize, ReaderError>)>,
        totals: &mut BTreeMap<&str, usize>,
    ) -> Vec<LoadEvent> {
        let mut events = Vec::new();
        for (id, answer) in answers {
            let request = self
                .in_flight
                .remove(&id)
                .unwrap_or_else(|| panic!("answer for {id}, which is not outstanding"));
            let current = self.blocks.get_mut(&request.block_id).filter(|b| {
                b.descriptor.seq == request.seq
                    && matches!(b.life, Life::Loading { request: r, .. } if r == id)
            });
            let Some(block) = current else {
                if let Some(b) = self.blocks.get(&request.block_id)
                    && matches!(b.life, Life::Loading { .. })
                {
                    // Another load of the same block is waiting on its own request.
                    *totals.entry("discarded_overlap").or_default() += 1;
                    if b.descriptor.seq == request.seq {
                        *totals.entry("discarded_same_version").or_default() += 1;
                    }
                }
                events.push(LoadEvent::Discarded {
                    block_id: request.block_id,
                    seq: request.seq,
                    request: id,
                });
                continue;
            };
            let Life::Loading { received, .. } = block.life else {
                unreachable!("filtered above");
            };
            let requested = request.len;
            let outcome = match answer {
                Err(error) => Err(LoadError::Reader(error)),
                Ok(got) if got > MAX_PAGE_BYTES => Err(LoadError::PageTooLarge { got }),
                Ok(got) if got > requested => {
                    Err(LoadError::PageLongerThanRequested { got, requested })
                }
                Ok(got) if got < requested => Err(LoadError::ShortPage { got, requested }),
                Ok(got) => Ok(received + got),
            };
            match outcome {
                Err(error) => {
                    block.life = Life::Failed(error.clone());
                    events.push(LoadEvent::Failed {
                        block_id: request.block_id,
                        seq: request.seq,
                        error,
                    });
                }
                Ok(total) if total == block.len => {
                    block.life = Life::Loaded;
                    events.push(loaded(&request.block_id, request.seq));
                }
                Ok(total) => {
                    let next = PageRequest {
                        id: self.next_request,
                        block_id: request.block_id,
                        seq: request.seq,
                        offset: total,
                        len: (block.len - total).min(MAX_PAGE_BYTES),
                    };
                    block.life = Life::Loading {
                        request: next.id,
                        received: total,
                    };
                    self.next_request += 1;
                    self.in_flight.insert(next.id, next);
                }
            }
        }
        events
    }

    fn reclaim(&mut self, id: &str) {
        let gone = self.blocks.remove(id).expect("reclaims pick cached blocks");
        self.viewport.remove(id);
        self.reclaimed.push((gone.descriptor, gone.len));
        assert!(
            self.reclaimed.len() <= MAX_UNRECOVERABLE_TOMBSTONES,
            "the model never forgets a tombstone"
        );
    }

    fn set_viewport(&mut self, ids: &[String]) {
        self.viewport = ids
            .iter()
            .filter(|id| self.blocks.contains_key(*id))
            .cloned()
            .collect();
    }
}

/// Bytes of an incomplete code point a decoder holds after `text[..at]`.
fn carry_at(text: &Text, at: usize) -> usize {
    if at == 0 || at >= text.len() {
        return 0;
    }
    let start = at.saturating_sub(MAX_UTF8_CARRY_BYTES);
    let window = text.bytes(start, at + 1 - start);
    let continuation = |b: &u8| b & 0xC0 == 0x80;
    let (next, before) = window.split_last().expect("at < len");
    if !continuation(next) {
        return 0;
    }
    before.iter().rev().take_while(|b| continuation(b)).count() + 1
}

/// Compares the list with the model: descriptors, per-block lifecycle, outstanding requests
/// by id (in the list and at the reader), the exact reservation and the viewport.
fn assert_matches_model(list: &BlockList<FakeReader>, model: &Model) {
    let state = list.state();
    let seqs: BTreeMap<&str, u64> = state
        .descriptors()
        .iter()
        .map(|d| (d.block_id.as_str(), d.seq))
        .collect();
    let expected: BTreeMap<&str, u64> = model
        .blocks
        .iter()
        .map(|(id, b)| (id.as_str(), b.descriptor.seq))
        .collect();
    assert_eq!(seqs, expected, "cached descriptors");
    assert_eq!(list.descriptor_count(), model.blocks.len());
    for (id, block) in &model.blocks {
        assert_eq!(list.body_len(id), Some(block.len), "{id}");
        let load = match &block.life {
            Life::Idle => BodyLoad::Idle,
            Life::Loading { received, .. } => BodyLoad::Loading {
                received: *received,
                carry: carry_at(list.reader().text_of(id, block.descriptor.seq), *received),
            },
            Life::Loaded => BodyLoad::Loaded,
            Life::Failed(error) => BodyLoad::Failed(error.clone()),
        };
        assert_eq!(list.body_load(id), Some(load), "{id}");
        if block.life == Life::Loaded {
            assert_eq!(state.loaded_body(id).map(str::len), Some(block.len), "{id}");
        } else {
            assert_eq!(state.loaded_body(id), None, "{id}");
        }
    }
    let in_flight: BTreeMap<RequestId, PageRequest> =
        list.in_flight().iter().map(|r| (r.id, r.clone())).collect();
    assert_eq!(
        in_flight.len(),
        list.in_flight().len(),
        "request ids repeat"
    );
    assert_eq!(in_flight, model.in_flight, "outstanding requests");
    assert!(
        list.reader().pending.keys().eq(model.in_flight.keys()),
        "the reader holds exactly the outstanding requests"
    );
    assert_eq!(
        list.body_bytes(),
        model.reservation(),
        "reserved body bytes"
    );
    assert!(model.reservation() <= MAX_CACHED_BODY_BYTES);
    assert_eq!(list.viewport(), &model.viewport);
}

/// Requests `id`'s body, checks the outcome against the model and applies it; true if the load
/// clamped the anchor (an empty body).
fn property_request(
    list: &mut BlockList<FakeReader>,
    model: &mut Model,
    id: &str,
    totals: &mut BTreeMap<&str, usize>,
) -> bool {
    let bytes_before = list.body_bytes();
    let anchor = list.state().anchor().cloned();
    let outcome = list.request_body(id);
    let mut clamped = false;
    match &outcome {
        BodyRequest::Started { evicted, .. } => {
            *totals.entry("started").or_default() += 1;
            *totals.entry("body_evictions").or_default() += evicted.len();
        }
        BodyRequest::Refused(refusal) => {
            assert_eq!(list.body_bytes(), bytes_before, "a refusal evicts nothing");
            let key = match refusal {
                Refusal::InFlightLimit => "refused_in_flight",
                Refusal::NoRoom { .. } => "refused_no_room",
                Refusal::BodyTooLarge { .. } => "refused_too_large",
                Refusal::UnknownBlock => panic!("{id} is cached"),
            };
            *totals.entry(key).or_default() += 1;
        }
        BodyRequest::Loaded { notices } => clamped = !notices.is_empty(),
        BodyRequest::Loading { .. } => {}
    }
    model.request_body(id, &outcome, anchor.as_ref());
    clamped
}

/// Polls once and checks the events against the model's for the same answers.
fn property_poll(
    list: &mut BlockList<FakeReader>,
    model: &mut Model,
    totals: &mut BTreeMap<&str, usize>,
) -> Vec<LoadEvent> {
    let events = list.poll();
    let answers = std::mem::take(&mut list.reader_mut().answers);
    let expected = model.poll(answers, totals);
    // The model does not count graphemes: Loaded notices are checked by the caller.
    let observed: Vec<LoadEvent> = events
        .iter()
        .map(|e| match e {
            LoadEvent::Loaded { block_id, seq, .. } => loaded(block_id, *seq),
            other => other.clone(),
        })
        .collect();
    assert_eq!(observed, expected, "events differ from the model");
    events
}

#[test]
fn property_bounds_hold_and_every_loaded_body_equals_the_fake_text() {
    const UNITS: [&str; 5] = [
        "a中e\u{301}",
        "\u{1F600}文b",
        "xyz\u{e9}",
        "中文终端\u{1F44D}\u{1F3FD}",
        "ab",
    ];
    let runs = [Some("R1"), Some("R2"), None];
    let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in 1..=4u64 {
        let mut rng = Rng(seed);
        let reader = FakeReader {
            random: Some(Rng(seed ^ 0x5EED)),
            ..FakeReader::default()
        };
        let mut list = BlockList::new(reader);
        let mut model = Model::new();
        // The block last updated or re-added; requests favour it so new and old loads overlap.
        let mut hot: Option<String> = None;
        let mut next_id = 0u64;
        // Seeds 3 and 4 start near the descriptor bound, so descriptors (loading ones too) are
        // dropped and come back for the whole run.
        if seed >= 3 {
            for i in 0..990 {
                let id = format!("p{i}");
                let text = Text::pattern(UNITS[rng.usize(UNITS.len())], rng.usize(64));
                let len = text.len();
                let seq = 1 + rng.next_u64() % 100_000;
                list.reader_mut().text(&id, seq, text);
                let d = desc(&id, runs[rng.usize(runs.len())], seq);
                let outcome = list.upsert(d.clone(), len);
                model.upsert(&d, len, &outcome, None);
            }
            assert_matches_model(&list, &model);
        }
        for step in 0..4000usize {
            let ids: Vec<String> = list
                .state()
                .descriptors()
                .iter()
                .map(|d| d.block_id.clone())
                .collect();
            let pick = |rng: &mut Rng| ids.get(rng.usize(ids.len())).cloned();
            let anchor_before = list.state().anchor().cloned();
            let mut cache_only = true;
            let mut clamped = false;
            match rng.usize(100) {
                0..=35 => {
                    next_id += 1;
                    let id = format!("b{next_id}");
                    let target = match rng.usize(100) {
                        0..=44 => rng.usize(64),
                        45..=74 => 1 + rng.usize(20 * KIB),
                        75..=95 => 200 * KIB + rng.usize(500 * KIB),
                        96..=97 => MIB + rng.usize(3 * MIB),
                        _ => 4 * MIB - 8 + rng.usize(16),
                    };
                    let text = Text::pattern(UNITS[rng.usize(UNITS.len())], target);
                    let len = text.len();
                    let seq = 1 + rng.next_u64() % 100_000;
                    list.reader_mut().text(&id, seq, text);
                    let run = runs[rng.usize(runs.len())];
                    let d = desc(&id, run, seq);
                    let outcome = list.upsert(d.clone(), len);
                    match &outcome {
                        UpsertOutcome::Inserted { evicted: Some(_) } => {
                            *totals.entry("descriptor_drops").or_default() += 1;
                        }
                        UpsertOutcome::NotCached => *totals.entry("not_cached").or_default() += 1,
                        UpsertOutcome::Inserted { evicted: None } => {}
                        other => panic!("fresh id {id}: {other:?}"),
                    }
                    model.upsert(&d, len, &outcome, anchor_before.as_ref());
                }
                36..=39 => {
                    if !model.reclaimed.is_empty() && rng.usize(4) == 0 {
                        // A replay of a reclaimed version stays out.
                        let (d, len) = model.reclaimed[rng.usize(model.reclaimed.len())].clone();
                        let outcome = list.upsert(d.clone(), len);
                        assert_eq!(outcome, UpsertOutcome::Ignored);
                        model.upsert(&d, len, &outcome, anchor_before.as_ref());
                        *totals.entry("replayed_reclaimed").or_default() += 1;
                    } else if !model.dropped.is_empty() {
                        // A dropped descriptor comes back at the same version, preferably while
                        // its old request is still outstanding.
                        let stale: Vec<usize> = (0..model.dropped.len())
                            .filter(|&i| {
                                let d = &model.dropped[i].0;
                                model
                                    .in_flight
                                    .values()
                                    .any(|r| r.block_id == d.block_id && r.seq == d.seq)
                            })
                            .collect();
                        let i = if stale.is_empty() {
                            rng.usize(model.dropped.len())
                        } else {
                            stale[rng.usize(stale.len())]
                        };
                        let (d, len) = model.dropped[i].clone();
                        let outcome = list.upsert(d.clone(), len);
                        model.upsert(&d, len, &outcome, anchor_before.as_ref());
                        if matches!(outcome, UpsertOutcome::Inserted { .. }) {
                            *totals.entry("readded").or_default() += 1;
                            hot = Some(d.block_id.clone());
                            if !stale.is_empty() || rng.usize(2) == 0 {
                                clamped |= property_request(
                                    &mut list,
                                    &mut model,
                                    &d.block_id,
                                    &mut totals,
                                );
                            }
                        }
                    }
                }
                40..=43 => {
                    let loading: Vec<String> = model
                        .blocks
                        .iter()
                        .filter(|(_, b)| matches!(b.life, Life::Loading { .. }))
                        .map(|(id, _)| id.clone())
                        .collect();
                    let target = if !loading.is_empty() && rng.usize(2) == 0 {
                        Some(loading[rng.usize(loading.len())].clone())
                    } else {
                        pick(&mut rng)
                    };
                    if let Some(id) = target {
                        let seq = list.state().descriptor(&id).map_or(0, |d| d.seq);
                        let text =
                            Text::pattern(UNITS[rng.usize(UNITS.len())], rng.usize(300 * KIB));
                        let len = text.len();
                        list.reader_mut().text(&id, seq + 1, text);
                        let run = list.state().descriptor(&id).and_then(|d| d.run_id.clone());
                        let d = desc(&id, run.as_deref(), seq + 1);
                        let outcome = list.upsert(d.clone(), len);
                        assert_eq!(outcome, UpsertOutcome::Updated);
                        model.upsert(&d, len, &outcome, anchor_before.as_ref());
                        hot = Some(id.clone());
                        if rng.usize(2) == 0 {
                            clamped |= property_request(&mut list, &mut model, &id, &mut totals);
                        }
                    }
                }
                44..=46 => {
                    if let Some(id) = pick(&mut rng) {
                        let d = list.state().descriptor(&id).cloned().expect("present");
                        let len = list.body_len(&id).expect("cached");
                        let load = list.body_load(&id);
                        let outcome = list.upsert(d.clone(), len);
                        assert_eq!(outcome, UpsertOutcome::Ignored);
                        assert_eq!(list.body_load(&id), load);
                        model.upsert(&d, len, &outcome, anchor_before.as_ref());
                    }
                }
                47..=66 => {
                    let favoured = match rng.usize(10) {
                        0..=2 => hot.clone().filter(|h| model.blocks.contains_key(h)),
                        3 => ids.first().cloned(),
                        4 => ids.last().cloned(),
                        _ => None,
                    };
                    if let Some(id) = favoured.or_else(|| pick(&mut rng)) {
                        clamped |= property_request(&mut list, &mut model, &id, &mut totals);
                    }
                }
                67..=86 => {
                    for event in property_poll(&mut list, &mut model, &mut totals) {
                        match event {
                            LoadEvent::Loaded {
                                block_id,
                                seq,
                                notices,
                            } => {
                                *totals.entry("loaded").or_default() += 1;
                                clamped |= !notices.is_empty();
                                let text = list.state().loaded_body(&block_id).expect("loaded");
                                assert!(text == list.reader().full(&block_id, seq));
                            }
                            LoadEvent::Failed {
                                block_id, error, ..
                            } => {
                                *totals.entry("failed").or_default() += 1;
                                assert!(
                                    !list
                                        .state()
                                        .body(&block_id)
                                        .is_some_and(BlockBody::is_loaded)
                                );
                                let key = match error {
                                    LoadError::Reader(_) => "failed_reader",
                                    LoadError::ShortPage { .. } => "failed_short",
                                    LoadError::PageTooLarge { .. } => "failed_too_large",
                                    LoadError::PageLongerThanRequested { .. } => "failed_longer",
                                    LoadError::InvalidUtf8 { .. }
                                    | LoadError::TruncatedUtf8 { .. } => {
                                        panic!("fake texts are UTF-8: {error:?}")
                                    }
                                };
                                *totals.entry(key).or_default() += 1;
                            }
                            LoadEvent::Discarded { .. } => {
                                *totals.entry("discarded").or_default() += 1
                            }
                        }
                    }
                }
                87..=92 => {
                    if !ids.is_empty() {
                        let start = rng.usize(ids.len());
                        let end = (start + 1 + rng.usize(6)).min(ids.len());
                        list.set_viewport(ids[start..end].iter().cloned());
                        model.set_viewport(&ids[start..end]);
                    }
                }
                93..=97 => {
                    if let Some(id) = pick(&mut rng) {
                        cache_only = false;
                        select(&mut list, &id);
                        list.apply(BlockAction::SetGraphemeOffset(rng.usize(40)))
                            .expect("UI");
                    }
                }
                _ => {
                    if let Some(id) = pick(&mut rng) {
                        cache_only = false;
                        list.apply(BlockAction::MarkUnrecoverable(id.clone()))
                            .expect("UI");
                        assert_eq!(list.body_load(&id), None);
                        model.reclaim(&id);
                    }
                }
            }
            if cache_only {
                // Cache work never moves the anchor; only a load may clamp its offset, with a notice.
                let after = list.state().anchor();
                assert_eq!(
                    after.map(|a| a.block_id.as_str()),
                    anchor_before.as_ref().map(|a| a.block_id.as_str())
                );
                if !clamped {
                    assert_eq!(after, anchor_before.as_ref());
                }
            }
            assert_cache_invariants(&list);
            assert_matches_model(&list, &model);
            if step % 250 == 0 {
                assert_loaded_bodies_equal_the_fake(&list);
            }
        }
        // Drain, still against the model.
        for _ in 0..10_000 {
            if list.in_flight().is_empty() {
                break;
            }
            property_poll(&mut list, &mut model, &mut totals);
        }
        assert!(
            list.in_flight().is_empty(),
            "requests still outstanding after 10000 polls"
        );
        assert_cache_invariants(&list);
        assert_matches_model(&list, &model);
        assert_loaded_bodies_equal_the_fake(&list);
        assert_eq!(
            list.reader().stray_polls,
            0,
            "only outstanding ids are polled"
        );
    }
    eprintln!("property coverage: {totals:?}");
    for key in [
        "descriptor_drops",
        "not_cached",
        "body_evictions",
        "refused_in_flight",
        "refused_no_room",
        "refused_too_large",
        "loaded",
        "failed_reader",
        "failed_short",
        "failed_too_large",
        "failed_longer",
        "discarded",
        "discarded_overlap",
        "discarded_same_version",
        "readded",
        "replayed_reclaimed",
    ] {
        assert!(
            totals.get(key).copied().unwrap_or(0) > 0,
            "property test never hit {key}: {totals:?}"
        );
    }
}

/// M4-T05 S5a: a block whose length is known only after another route's read (evidence, task) gets it while its body
/// is not loaded or loading; the version must match; a loading or loaded body keeps its length and its reservation.
#[test]
fn s5a_set_body_len_applies_only_to_an_unread_body_of_that_version() {
    let mut list = BlockList::new(FakeReader::default());
    assert_eq!(
        list.upsert(desc("ev", Some("R1"), 3), 0),
        UpsertOutcome::Inserted { evicted: None }
    );
    assert_eq!(list.body_len("ev"), Some(0));
    assert!(!list.set_body_len("ev", 2, 9), "another version");
    assert!(!list.set_body_len("nope", 3, 9), "an unknown block");
    assert_eq!(list.body_len("ev"), Some(0));
    let text = Text::Literal("evidence!".to_owned());
    list.reader_mut().text("ev", 3, text.clone());
    assert!(list.set_body_len("ev", 3, text.len()));
    assert_eq!(list.body_len("ev"), Some(9));
    assert_eq!(list.body_bytes(), 0, "nothing reserved before the read");
    assert_eq!(list.request_body("ev"), started(1, &[]));
    assert!(
        !list.set_body_len("ev", 3, 1),
        "a loading body keeps its length"
    );
    assert_eq!(list.body_bytes(), 9);
    assert_eq!(drain(&mut list), [loaded("ev", 3)]);
    assert_eq!(list.state().loaded_body("ev"), Some("evidence!"));
    assert!(
        !list.set_body_len("ev", 3, 1),
        "a loaded body keeps its length"
    );
    assert_eq!(list.body_len("ev"), Some(9));
}
