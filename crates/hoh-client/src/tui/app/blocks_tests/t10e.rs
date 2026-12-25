//! DC-T10E: one page of a large block must not walk the Run's Event history from its newest page again.
//! Self-tests, not acceptance. The dense fixture's numbers are computed in `t10e_p1_dense_fixture_counts_event_requests`.
use super::blocks::earlier_index::{Index, Walk};
use super::blocks::{CopySource, HostFetch, Piece, SegmentFetch, earlier_with, run_copy};
use crate::block_cache::{ReaderError, ReaderErrorKind};
use crate::client::HostInfo;
use crate::connection::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

const PARTS: u64 = 500;
const PART: u64 = 10;
const VERSION: u64 = PARTS;
const WINDOW: u64 = 1_000;
const BODY: u64 = PARTS * PART;
const KINDS: &str = "public.message,public.tool_started,public.tool_completed";
/// Unindexed walk (main): forward 15 + backward 15 + four jumps 14 + one full export 5.
const UNINDEXED_REQUESTS: usize = 49;
/// Each of those pages is a full 100 events (every scanned span is a multiple of 100).
const UNINDEXED_EVENTS: usize = 4_900;
/// Indexed walk: the first forward window learns the block (5), each later window is one page
/// (4 + 5 + 4), and the export of the whole body still reads five pages because it starts at offset 0.
const INDEXED_REQUESTS: usize = 23;
const INDEXED_EVENTS: usize = 2_300;
/// Sum of the indexed walk's event-page bodies, from the P1 run on this fixture
/// (`.hoh-dev/self-tests/earlier/fix2/p1.log`).
const INDEXED_BYTES: usize = 275_963;

struct Asked {
    requests: usize,
    events: usize,
    /// Bytes of event-page bodies, not the block text (DC-T10E A4, R-204).
    bytes: usize,
}

fn text_of(index: u64) -> String {
    format!("{index:010}")
}

fn event(index: u64) -> Value {
    json!({
        "seq": index + 1,
        "kind": "public.message",
        "run_id": "run",
        "payload": {
            "block_id": "blk",
            "first_offset": index * PART,
            "text": text_of(index)
        }
    })
}

fn expect_window(bytes: &[u8], start: u64) {
    assert_eq!(bytes.len() as u64, WINDOW);
    for (n, chunk) in bytes.chunks(PART as usize).enumerate() {
        let index = start / PART + n as u64;
        assert_eq!(chunk, text_of(index).as_bytes(), "part {index}");
    }
}

fn query_value<'a>(query: &'a str, key: &str) -> &'a str {
    query
        .split('&')
        .find_map(|pair| {
            pair.split_once('=')
                .filter(|(k, _)| *k == key)
                .map(|(_, v)| v)
        })
        .unwrap_or_else(|| panic!("query {query} has no {key}"))
}

fn serve(listener: &UnixListener, asked: &mut Asked, finished: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !finished() {
        assert!(Instant::now() < deadline, "the reader stalled");
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(error) => panic!("accept: {error}"),
        };
        stream.set_nonblocking(false).expect("blocking");
        stream
            .set_read_timeout(Some(Duration::from_secs(6)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(6)))
            .expect("write timeout");
        reply_one(&mut stream, asked);
    }
}

fn reply_one(stream: &mut UnixStream, asked: &mut Asked) {
    let mut lines = BufReader::new(&mut *stream).lines();
    let request = lines.next().expect("request").expect("request line");
    for header in lines.by_ref() {
        if header.expect("header").is_empty() {
            break;
        }
    }
    let path = request.split_whitespace().nth(1).expect("path");
    let query = path
        .strip_prefix("/v1/runs/run/events?")
        .unwrap_or_else(|| panic!("not an event page: {path}"));
    assert_eq!(query_value(query, "order"), "desc", "{path}");
    assert_eq!(
        query_value(query, "watermark"),
        VERSION.to_string(),
        "{path}"
    );
    assert_eq!(query_value(query, "kinds"), KINDS, "{path}");
    let limit: usize = query_value(query, "limit").parse().expect("limit");
    assert!((1..=100).contains(&limit), "limit {limit}");
    let before: u64 = query_value(query, "before_seq")
        .parse()
        .expect("before_seq");
    assert!(before > 0 && before <= VERSION + 1, "before_seq {before}");
    let end = before.saturating_sub(1).min(VERSION) as usize;
    let items: Vec<Value> = (0..end)
        .rev()
        .take(limit)
        .map(|i| event(i as u64))
        .collect();
    assert!(
        items
            .iter()
            .all(|event| event["seq"].as_u64().unwrap() < before)
    );
    asked.requests += 1;
    asked.events += items.len();
    let body = json!({"items": items, "watermark": VERSION, "next_cursor": null}).to_string();
    asked.bytes += body.len();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("reply");
}

fn project_dir() -> tempfile::TempDir {
    // The parent comes from the environment when a run wants a specific directory. The source
    // names no home path (machine_path_scan). A missing variable uses the process temp directory.
    let mut builder = tempfile::Builder::new();
    builder.prefix("earlier-");
    match std::env::var_os("HOH_EARLIER_TMP") {
        Some(dir) => builder.tempdir_in(dir),
        None => builder.tempdir(),
    }
    .expect("tempdir")
}

fn listen(dir: &Path) -> (UnixListener, HostInfo) {
    let socket = dir.join("earlier.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let host = HostInfo {
        pid: std::process::id(),
        socket,
        token: "fixture".to_owned(),
    };
    (listener, host)
}

#[test]
fn t10e_p1_dense_fixture_counts_event_requests() {
    // 500 inline parts of 10 bytes, five 1000-byte windows. Forward, backward, four jumps, then
    // `run_copy` of the whole block through the same `HostFetch`. On main every window restarts at
    // version + 1, so the socket sees UNINDEXED_REQUESTS. The index makes it INDEXED_REQUESTS.
    let dir = project_dir();
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    let (listener, host) = listen(dir.path());
    let fetch = HostFetch::new(Connection::open(dir.path(), host));
    let mut asked = Asked {
        requests: 0,
        events: 0,
        bytes: 0,
    };
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let read = |start: u64| {
                let bytes = fetch
                    .earlier(Some("run"), VERSION, "blk", start, start + WINDOW)
                    .expect("window");
                expect_window(&bytes, start);
            };
            for step in 0..BODY / WINDOW {
                read(step * WINDOW);
            }
            for step in (0..BODY / WINDOW).rev() {
                read(step * WINDOW);
            }
            for start in [0, 4_000, 2_000, 0] {
                read(start);
            }
            let source = CopySource::new(
                "blk",
                vec![Piece::Earlier {
                    run: Some("run".to_owned()),
                    version: VERSION,
                    end: BODY,
                }],
                BODY,
            );
            let lines = run_copy(
                dir.path(),
                &fetch,
                hoh_core::spawn::Direct::shared(),
                &source,
            );
            let path = lines
                .iter()
                .find_map(|line| line.strip_prefix("copied to file "))
                .unwrap_or_else(|| panic!("export did not write a file: {lines:?}"));
            let copied = std::fs::read(path).expect("export");
            assert_eq!(copied.len() as u64, BODY);
            for (index, chunk) in copied.chunks(PART as usize).enumerate() {
                assert_eq!(chunk, text_of(index as u64).as_bytes());
            }
        });
        serve(&listener, &mut asked, || worker.is_finished());
        worker.join().expect("reader");
    });
    assert_eq!(
        (asked.requests, asked.events),
        (INDEXED_REQUESTS, INDEXED_EVENTS),
        "dense fixture got {} requests and {} events; an unindexed walk is {UNINDEXED_REQUESTS} requests and {UNINDEXED_EVENTS} events",
        asked.requests,
        asked.events
    );
    eprintln!(
        "P1 indexed reply bytes {} (requests {}, events {})",
        asked.bytes, asked.requests, asked.events
    );
    assert_eq!(
        asked.bytes, INDEXED_BYTES,
        "dense fixture reply bytes; an unindexed walk moves more of the same pages"
    );
}
fn bad(reason: &str) -> ReaderError {
    ReaderError {
        kind: ReaderErrorKind::UnexpectedResponse,
        detail: format!("b: {reason}"),
    }
}

struct Rng(u64);
impl Rng {
    fn pick(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as usize % n
    }
}

#[derive(Debug)]
enum Source {
    Inline(String),
    Objects(Vec<usize>),
}

#[derive(Debug)]
struct Event {
    ours: bool,
    at: usize,
    src: Source,
}

#[derive(Debug)]
struct Obj {
    data: Vec<u8>,
    fault: usize,
}

struct Case {
    events: Vec<Event>,
    objects: Vec<Obj>,
    limit: usize,
    reads: Vec<(usize, usize)>,
    wire: Vec<Value>,
    owner: Vec<Option<usize>>,
}

fn generate(seed: u64) -> Case {
    let mut r = Rng(seed.wrapping_mul(0x968fb14f83ec0241));
    let mut objects = vec![];
    let mut events = vec![];
    let mut owner = vec![None; 180];
    let mut wire = vec![];
    let count = 5 + r.pick(15);
    let mut cursor = 0;
    let mut prev = 0;
    for i in 0..count {
        let own = if i == 0 || i == count - 1 {
            0
        } else {
            r.pick(7)
        };
        let ours = own < 5;
        let at = if i == 0 {
            0
        } else {
            match r.pick(10) {
                0 | 1 => prev,
                2 => cursor + r.pick(3),
                3 => r.pick(cursor + 1),
                4 => cursor.saturating_sub(1 + r.pick(3)),
                _ => cursor,
            }
        };
        let n = if r.pick(9) == 0 { 0 } else { 1 + r.pick(7) };
        let mut payload =
            json!({"first_offset": at, "block_id": if own == 5 { "other" } else { "b" }});
        let (src, len) = if r.pick(2) == 1 {
            let txt: String = (0..n)
                .map(|j| char::from(b'A' + ((i * 3 + j) % 26) as u8))
                .collect();
            payload["text"] = json!(txt);
            (Source::Inline(txt), n)
        } else {
            let mut indices = vec![];
            let mut refs = vec![];
            let mut len = 0;
            for k in 0..(1 + r.pick(3)) {
                let size = if k == 0 { n } else { r.pick(4) };
                let index = objects.len();
                let mut data: Vec<u8> = (0..size)
                    .map(|j| b'a' + ((index * 3 + j) % 26) as u8)
                    .collect();
                let fault = if seed.is_multiple_of(3) {
                    r.pick(22)
                } else {
                    9
                };
                if fault == 3 && size > 0 {
                    data[r.pick(size)] = 0;
                }
                refs.push(json!({"artifact_id": index.to_string(), "bytes": size, "sha256": format!("d{index}"),
                    "text_kind": if fault == 0 { "binary" } else { "text" }}));
                objects.push(Obj { data, fault });
                indices.push(index);
                len += size;
            }
            payload["refs"] = Value::Array(refs);
            (Source::Objects(indices), len)
        };
        if ours {
            owner[at..].fill(Some(i));
            cursor = at + len;
            prev = at;
        }
        events.push(Event { ours, at, src });
        wire.push(json!({"seq": i + 1, "run_id": if own == 6 { "q" } else { "r" }, "kind": "public.message", "payload": payload}));
    }
    let top = cursor.max(1);
    let hi = (top.saturating_sub(1), top);
    let mut reads = vec![
        hi,
        (0, 1),
        hi,
        (0, top),
        (0, 0),
        (prev, cursor),
        (top, top + 1),
    ];
    for _ in 0..5 {
        let a = r.pick(top + 4);
        let b = r.pick(top + 4);
        reads.push((a.min(b), a.max(b)));
    }
    Case {
        events,
        objects,
        limit: 1 + r.pick(6),
        reads,
        wire,
        owner,
    }
}

impl Case {
    /// At most `limit` events, and never more than this case's own page cap (DC-T10E A4).
    fn page(&self, before: u64, limit: u32) -> Result<Value, ReaderError> {
        let end = self.events.len().min(before.saturating_sub(1) as usize);
        let mut p = json!({"watermark": self.events.len()});
        p["items"] = Value::Array(
            self.wire[..end]
                .iter()
                .rev()
                .take(self.limit.min(limit as usize))
                .cloned()
                .collect(),
        );
        Ok(p)
    }
    fn range(&self, id: &str, sha: &str, first: u64, last: u64) -> Result<Vec<u8>, ReaderError> {
        assert_eq!(format!("d{id}"), sha);
        let obj = &self.objects[id.parse::<usize>().expect("id")];
        if obj.fault == 1 {
            return Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: id.to_string(),
            });
        }
        let mut result = obj.data[first as usize..=last as usize].to_vec();
        if obj.fault == 2 {
            result.pop();
        }
        Ok(result)
    }
    fn oracle(&self, start: usize, end: usize) -> Result<Vec<u8>, ReaderError> {
        let mut result = vec![0; end - start];
        let mut groups = std::collections::BTreeMap::new();
        for j in start..end {
            let group = groups.entry(self.owner[j]).or_insert(j..j);
            group.end = j + 1;
        }
        for (id, span) in groups.into_iter().rev() {
            let event = &self.events[id.ok_or_else(|| bad("missing earlier part"))?];
            assert!(event.ours);
            match &event.src {
                Source::Inline(s) => {
                    for j in span {
                        result[j - start] = *s
                            .as_bytes()
                            .get(j - event.at)
                            .ok_or_else(|| bad("inline gap"))?;
                    }
                }
                Source::Objects(indices) => {
                    let mut pos = event.at;
                    for &index in indices {
                        let obj = &self.objects[index];
                        let segment = pos..pos + obj.data.len();
                        pos = segment.end;
                        let mut requested = segment.filter(|j| span.contains(j)).peekable();
                        if requested.peek().is_none() {
                            continue;
                        }
                        match obj.fault {
                            0 => {
                                return Err(ReaderError {
                                    kind: ReaderErrorKind::NotText,
                                    detail: "b".to_owned(),
                                });
                            }
                            1 => {
                                return Err(ReaderError {
                                    kind: ReaderErrorKind::NotFound,
                                    detail: index.to_string(),
                                });
                            }
                            2 => return Err(bad("short segment")),
                            _ => {}
                        }
                        for j in requested {
                            let b = obj.data[j + obj.data.len() - pos];
                            if b == 0 {
                                return Err(ReaderError {
                                    kind: ReaderErrorKind::NotText,
                                    detail: format!(
                                        "NUL byte at body offset {j} of segment {index} registered as text; its bytes are not shown"
                                    ),
                                });
                            }
                            result[j - start] = b;
                        }
                    }
                    if pos < span.end {
                        return Err(bad("segment gap"));
                    }
                }
            }
        }
        Ok(result)
    }
}

#[test]
fn t10e_p2_indexed_walk_matches_the_stateless_walk_and_the_oracle() {
    // 20_000 histories, 12 reads, one index across the reads, caps 2, 4 and 1024.
    for &cap in &[2usize, 4, 1024] {
        for seed in 1..=20_000 {
            let case = generate(seed);
            let version = case.events.len() as u64;
            let index = Mutex::new(Index::with_cap(cap));
            let walk = Walk {
                index: &index,
                pid: 1,
                socket: Path::new("s"),
            };
            for &(s, e) in &case.reads {
                let expected = case.oracle(s, e);
                let stateless = earlier_with(
                    &mut |before, limit| case.page(before, limit),
                    &mut |a, b, c, d| case.range(a, b, c, d),
                    Some("r"),
                    version,
                    "b",
                    s as u64..e as u64,
                    None,
                );
                assert_eq!(
                    stateless, expected,
                    "stateless cap {cap} seed {seed} {s}..{e}"
                );
                let indexed = earlier_with(
                    &mut |before, limit| case.page(before, limit),
                    &mut |a, b, c, d| case.range(a, b, c, d),
                    Some("r"),
                    version,
                    "b",
                    s as u64..e as u64,
                    Some(&walk),
                );
                assert_eq!(indexed, expected, "indexed cap {cap} seed {seed} {s}..{e}");
            }
        }
    }
}

fn inline_part(seq: u64, offset: u64, text: &str) -> Value {
    json!({
        "seq": seq,
        "run_id": "r",
        "kind": "public.message",
        "payload": {"block_id": "b", "first_offset": offset, "text": text}
    })
}

type IndexedRead = (Result<Vec<u8>, ReaderError>, Vec<(u64, u32)>);

fn read_parts(
    index: &Mutex<Index>,
    events: &[Value],
    version: u64,
    start: u64,
    end: u64,
) -> IndexedRead {
    let walk = Walk {
        index,
        pid: 1,
        socket: Path::new("s"),
    };
    let asked = Mutex::new(Vec::new());
    let bytes = earlier_with(
        &mut |before, limit| {
            asked.lock().expect("asked").push((before, limit));
            let items: Vec<_> = events
                .iter()
                .filter(|event| event["seq"].as_u64().expect("seq") < before)
                .rev()
                .take(limit as usize)
                .cloned()
                .collect();
            Ok(json!({"watermark": version, "items": items}))
        },
        &mut |_, _, _, _| unreachable!("inline"),
        Some("r"),
        version,
        "b",
        start..end,
        Some(&walk),
    );
    (bytes, asked.into_inner().expect("asked"))
}

#[test]
fn t10e_p3_one_byte_under_a_long_history_costs_less_than_a_step_the_second_time() {
    // 16_400 pages of 100 events. The byte is seq 1. The cold walk still reads every page.
    // A warm read adds at most one mark-step of events (DC-T10E A1). `step_after` is that step
    // for this many parts, and the page bound is `(1 + step)` divided by the page size, rounded up.
    const N: u64 = 1_640_000;
    let index = Mutex::new(Index::new());
    let mut pages = 0u64;
    let walk = Walk {
        index: &index,
        pid: 1,
        socket: Path::new("s"),
    };
    let once = |pages: &mut u64| {
        earlier_with(
            &mut |before, limit| {
                *pages += 1;
                let mut seq = before.saturating_sub(1).min(N);
                let mut items = Vec::new();
                while items.len() < limit as usize && seq >= 1 {
                    let text = if seq == 1 { "Y" } else { "ZZ" };
                    let offset = if seq == 1 { 0 } else { 2 };
                    items.push(inline_part(seq, offset, text));
                    seq -= 1;
                }
                Ok(json!({"watermark": N, "items": items}))
            },
            &mut |_, _, _, _| unreachable!("inline"),
            Some("r"),
            N,
            "b",
            0..1,
            Some(&walk),
        )
    };
    let first = once(&mut pages).expect("first");
    assert_eq!(first, b"Y");
    assert_eq!(pages, 16_400, "the cold walk still reads every page");
    pages = 0;
    let second = once(&mut pages).expect("second");
    assert_eq!(second, b"Y");
    let step = super::t10e_fix2::step_after(N);
    let bound = (1 + step).div_ceil(100);
    assert!(
        (1..=bound).contains(&pages),
        "a warm read of this byte stays within one step ({pages} pages, step {step}, bound {bound})"
    );
}

#[test]
fn t10e_p3_a_range_error_is_returned_once_and_teaches_nothing() {
    let index = Mutex::new(Index::new());
    let walk = Walk {
        index: &index,
        pid: 1,
        socket: Path::new("s"),
    };
    let mut pages = 0;
    let mut ranges = 0;
    let part = json!({"seq": 4, "run_id": "r", "kind": "public.message", "payload": {
        "block_id": "b", "first_offset": 0,
        "refs": [{"artifact_id": "o", "sha256": "d", "bytes": 4, "text_kind": "text"}]
    }});
    let result = earlier_with(
        &mut |before, limit| {
            pages += 1;
            assert_eq!((before, limit), (5, 100));
            Ok(json!({"watermark": 4, "items": [part.clone()]}))
        },
        &mut |_, _, _, _| {
            ranges += 1;
            Err(ReaderError {
                kind: ReaderErrorKind::NotFound,
                detail: "o".to_owned(),
            })
        },
        Some("r"),
        4,
        "b",
        0..4,
        Some(&walk),
    );
    assert_eq!(result.expect_err("range").kind, ReaderErrorKind::NotFound);
    assert_eq!((pages, ranges), (1, 1));
    assert_eq!(index.lock().expect("index").mark_count(), 0);
}

#[test]
fn t10e_p4_two_reads_advise_before_either_learns() {
    let barrier = Arc::new(Barrier::new(2));
    let index = Arc::new(Mutex::new(Index::new()));
    let part = inline_part(1, 0, "HELLO");
    let mut joins = Vec::new();
    for _ in 0..2 {
        let barrier = Arc::clone(&barrier);
        let index = Arc::clone(&index);
        let part = part.clone();
        joins.push(std::thread::spawn(move || {
            let walk = Walk {
                index: &index,
                pid: 7,
                socket: Path::new("s"),
            };
            earlier_with(
                &mut |_, _| {
                    barrier.wait();
                    Ok(json!({"watermark": 1, "items": [part.clone()]}))
                },
                &mut |_, _, _, _| unreachable!("inline"),
                Some("r"),
                1,
                "b",
                0..5,
                Some(&walk),
            )
        }));
    }
    let got: Vec<_> = joins
        .into_iter()
        .map(|j| j.join().expect("thread").expect("bytes"))
        .collect();
    assert_eq!(got, vec![b"HELLO".to_vec(), b"HELLO".to_vec()]);
    let stateless = earlier_with(
        &mut |_, _| Ok(json!({"watermark": 1, "items": [inline_part(1, 0, "HELLO")]})),
        &mut |_, _, _, _| unreachable!("inline"),
        Some("r"),
        1,
        "b",
        0..5,
        None,
    )
    .expect("stateless");
    assert_eq!(got[0], stateless);
}

#[test]
fn t10e_p6_low_is_the_min_offset() {
    // seq 20 offset 100, seq 10 offset 0 "Y". The second read still returns Y.
    let index = Mutex::new(Index::new());
    let events = vec![inline_part(10, 0, "Y"), inline_part(20, 100, "NNNN")];
    let (first, _) = read_parts(&index, &events, 20, 0, 1);
    assert_eq!(first.expect("first"), b"Y");
    let (second, _) = read_parts(&index, &events, 20, 0, 1);
    assert_eq!(second.expect("second"), b"Y");
}

#[test]
fn t10e_p6_start_is_not_one_mark_too_old() {
    let index = Mutex::new(Index::new());
    let events = vec![
        inline_part(1, 50, "Z"),
        inline_part(2, 0, "Y"),
        inline_part(3, 100, "XXXX"),
    ];
    let (first, _) = read_parts(&index, &events, 3, 0, 1);
    assert_eq!(first.expect("first"), b"Y");
    let (second, asked) = read_parts(&index, &events, 3, 0, 1);
    assert_eq!(second.expect("second"), b"Y");
    assert_eq!(asked.first().map(|a| a.0), Some(3), "{asked:?}");
}

#[test]
fn t10e_p6_limit_is_the_full_distance() {
    // Seq 10 then seq 5: the distance is 5. One less still returns the byte, so the limit is the check.
    let index = Mutex::new(Index::new());
    let events = vec![inline_part(5, 0, "Y"), inline_part(10, 10, "NNNNNNNNNN")];
    let (first, _) = read_parts(&index, &events, 10, 0, 1);
    assert_eq!(first.expect("first"), b"Y");
    let (second, asked) = read_parts(&index, &events, 10, 0, 1);
    assert_eq!(second.expect("second"), b"Y");
    assert_eq!(asked, vec![(10, 5)]);
}

#[test]
fn t10e_p6_a_page_asked_below_known_teaches_nothing() {
    let index = Mutex::new(Index::new());
    {
        let mut guard = index.lock().expect("index");
        guard.note_host(1, Path::new("s"));
        guard.learn(Some("r"), 10, "b", 3, 1, &[(2, 100), (1, 100)]);
        assert_eq!(guard.mark_count(), 0);
    }
    let events = vec![inline_part(1, 50, "Z"), inline_part(2, 0, "Y")];
    let (got, asked) = read_parts(&index, &events, 10, 0, 1);
    assert_eq!(got.expect("byte"), b"Y");
    assert_eq!(asked.first().map(|a| a.0), Some(11), "{asked:?}");
}

#[test]
fn t10e_p6_thinning_does_not_recompute_known_low() {
    let index = Mutex::new(Index::with_cap(2));
    let events = vec![
        inline_part(1, 0, "Y"),
        inline_part(2, 9, "NNNNNNNNN"),
        inline_part(3, 9, "NNNNNNNNN"),
        inline_part(4, 9, "NNNNNNNNN"),
    ];
    let (first, _) = read_parts(&index, &events, 4, 0, 1);
    assert_eq!(first.expect("first"), b"Y");
    let (second, _) = read_parts(&index, &events, 4, 0, 1);
    assert_eq!(second.expect("second"), b"Y");
}

#[test]
fn t10e_p4_a_new_host_pid_drops_the_index() {
    // Same socket, other pid, other bytes at the same offset. The stale index would skip the new part.
    use std::sync::atomic::{AtomicU8, Ordering};
    let dir = project_dir();
    std::fs::create_dir_all(dir.path().join(".hoh")).expect("hoh");
    let (listener, mut host) = listen(dir.path());
    host.pid = 11;
    host.token = "t".to_owned();
    let socket = host.socket.clone();
    let write_host = |pid: u32| {
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            json!({"pid": pid, "socket": socket.to_str().expect("socket"), "token": "t"})
                .to_string(),
        )
        .expect("host.json");
    };
    write_host(11);
    let fetch = HostFetch::new(Connection::open(dir.path(), host));
    let generation = Arc::new(AtomicU8::new(0));
    let shown = Arc::clone(&generation);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let first = fetch.earlier(Some("r"), 2, "b", 0, 4).expect("A");
            assert_eq!(first, b"YYYY");
            write_host(22);
            let found = fetch.conn.find_again().expect("again");
            assert_eq!(found.pid, 22);
            generation.store(1, Ordering::SeqCst);
            let second = fetch.earlier(Some("r"), 2, "b", 0, 4).expect("B");
            assert_eq!(second, b"BBBB");
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while !worker.is_finished() {
            assert!(Instant::now() < deadline, "reconnect stalled");
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(error) => panic!("accept: {error}"),
            };
            stream.set_nonblocking(false).expect("blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(6)))
                .expect("read");
            stream
                .set_write_timeout(Some(Duration::from_secs(6)))
                .expect("write");
            reply_host(&mut stream, shown.load(Ordering::SeqCst));
        }
        worker.join().expect("reader");
    });
}

fn reply_host(stream: &mut UnixStream, generation: u8) {
    let mut lines = BufReader::new(&mut *stream).lines();
    let request = lines.next().expect("request").expect("request line");
    for header in lines.by_ref() {
        if header.expect("header").is_empty() {
            break;
        }
    }
    let path = request.split_whitespace().nth(1).expect("path");
    if path == "/healthz" {
        let body = "{}";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("health");
        return;
    }
    let query = path
        .strip_prefix("/v1/runs/r/events?")
        .unwrap_or_else(|| panic!("not an event page: {path}"));
    assert_eq!(query_value(query, "order"), "desc");
    assert_eq!(query_value(query, "watermark"), "2");
    let limit: usize = query_value(query, "limit").parse().expect("limit");
    let before: u64 = query_value(query, "before_seq").parse().expect("before");
    let older = if generation == 0 {
        vec![inline_part(1, 0, "YYYY"), inline_part(2, 50, "AAAA")]
    } else {
        vec![inline_part(1, 0, "YYYY"), inline_part(2, 0, "BBBB")]
    };
    let items: Vec<_> = older
        .into_iter()
        .rev()
        .filter(|event| event["seq"].as_u64().expect("seq") < before)
        .take(limit)
        .collect();
    let body = json!({"items": items, "watermark": 2, "next_cursor": null}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("reply");
}
