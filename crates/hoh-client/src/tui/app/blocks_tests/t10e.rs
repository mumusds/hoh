//! DC-T10E: one page of a large block must not walk the Run's Event history from its newest page again.
//! Self-tests, not acceptance. The dense fixture's numbers are computed in `t10e_p1_dense_fixture_counts_event_requests`.
use super::blocks::{CopySource, HostFetch, Piece, SegmentFetch, run_copy};
use crate::client::HostInfo;
use crate::connection::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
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

struct Asked {
    requests: usize,
    events: usize,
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
    let fetch = HostFetch(Connection::open(dir.path(), host));
    let mut asked = Asked {
        requests: 0,
        events: 0,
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
}
