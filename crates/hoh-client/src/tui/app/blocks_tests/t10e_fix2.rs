//! DC-T10E Amendment 1. Self-tests, not acceptance.
//! The counting fixture uses 16-byte part text and the same part count per window as a real
//! 256 KiB page of 16 KiB or 4 KiB parts. Its export is a second `HostFetch` (a fresh index)
//! over those windows: the seq geometry of a copy, not `copy_pieces`' byte splitter.
//! `t10e_a4_copy_job_counts_requests_across_real_windows` is the `run_job` proof.

use super::blocks::earlier_index::{Index, Walk};
use super::blocks::{
    CopySource, HostFetch, Job, JobDone, Piece, SegmentFetch, Tag, earlier_with, run_job,
};
use crate::block_action::MAX_PAGE_BYTES;
use crate::block_cache::{ReaderError, ReaderErrorKind};
use crate::client::HostInfo;
use crate::connection::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The step after `parts` marks were considered, capacity 1024. The test computes this itself,
/// so a product that never doubles its step cannot hide behind a stored field (DC-T10E A1, A4).
pub(super) fn step_after(parts: u64) -> u64 {
    const CAP: u64 = 1024;
    let mut step = 1u64;
    let mut marks = 0u64;
    let mut seen = 0u64;
    while seen < parts {
        if seen.is_multiple_of(step) {
            if marks == CAP {
                marks /= 2;
                step = step.saturating_mul(2);
            }
            marks = marks.saturating_add(1);
        }
        seen = seen.saturating_add(1);
    }
    step
}

fn lock<'a, T>(mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn walk_of(index: &Mutex<Index>) -> Walk<'_> {
    Walk {
        index,
        pid: 42,
        socket: Path::new("s"),
    }
}

fn project_dir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("earlier-");
    match std::env::var_os("HOH_EARLIER_TMP") {
        Some(dir) => builder.tempdir_in(dir),
        None => builder.tempdir(),
    }
    .expect("tempdir")
}

fn padded(index: u64, len: usize) -> String {
    format!("{index:0len$}")
}

fn event_json(seq: u64, block: &str, offset: u64, text: &str, run: &str) -> String {
    json!({
        "seq": seq,
        "kind": "public.message",
        "run_id": run,
        "payload": {"block_id": block, "first_offset": offset, "text": text}
    })
    .to_string()
}

fn page_body(events: &[String], version: u64, before: u64, limit: usize) -> (String, usize) {
    let end = usize::try_from(before.saturating_sub(1).min(version)).unwrap_or(0);
    let available = events.len().min(end);
    let take = available.min(limit);
    let mut body = String::with_capacity(take.saturating_mul(180).saturating_add(64));
    body.push_str("{\"items\":[");
    for n in 0..take {
        if n > 0 {
            body.push(',');
        }
        body.push_str(&events[available - 1 - n]);
    }
    body.push_str("],\"watermark\":");
    body.push_str(&version.to_string());
    body.push_str(",\"next_cursor\":null}");
    (body, take)
}

fn monotone(parts: u64, part_len: usize, block: &str, run: &str) -> Vec<String> {
    (0..parts)
        .map(|index| {
            event_json(
                index + 1,
                block,
                index * part_len as u64,
                &padded(index, part_len),
                run,
            )
        })
        .collect()
}

fn interleaved(blocks: u64, parts: u64, part_len: usize, run: &str) -> Vec<String> {
    let version = blocks * parts;
    (1..=version)
        .map(|seq| {
            let block = (seq - 1) % blocks;
            let part = (seq - 1) / blocks;
            event_json(
                seq,
                &format!("b{block}"),
                part * part_len as u64,
                &padded(part, part_len),
                run,
            )
        })
        .collect()
}

fn expect_parts(bytes: &[u8], start_part: u64, part_len: usize) {
    assert_eq!(bytes.len() % part_len, 0, "short window");
    for (n, chunk) in bytes.chunks(part_len).enumerate() {
        assert_eq!(chunk, padded(start_part + n as u64, part_len).as_bytes());
    }
}

#[derive(Default)]
struct Capture {
    requests: usize,
    events: usize,
    bytes: usize,
    asks: Vec<(u64, u32)>,
}

fn query_value<'a>(query: &'a str, key: &str) -> &'a str {
    query
        .split('&')
        .find_map(|pair| {
            pair.split_once('=')
                .filter(|(k, _)| *k == key)
                .map(|(_, value)| value)
        })
        .unwrap_or_else(|| panic!("query {query} has no {key}"))
}

/// One process-local event host. `work` runs while it accepts; dropping the guard unblocks it.
fn with_capture(
    run: &str,
    events: Vec<String>,
    version: u64,
    work: impl FnOnce(&Path, &HostInfo, &Arc<Mutex<Capture>>),
) {
    let dir = project_dir();
    std::fs::create_dir_all(dir.path().join(".hoh/exports")).expect("exports");
    let socket = dir.path().join("earlier.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let host = HostInfo {
        pid: std::process::id(),
        socket: socket.clone(),
        token: "fixture".to_owned(),
    };
    let capture = Arc::new(Mutex::new(Capture::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let events = Arc::new(events);
    std::thread::scope(|scope| {
        let stop_flag = Arc::clone(&stop);
        let capture_srv = Arc::clone(&capture);
        let events_srv = Arc::clone(&events);
        let run_owned = run.to_owned();
        scope.spawn(move || {
            serve(
                listener,
                &events_srv,
                version,
                &run_owned,
                &capture_srv,
                &stop_flag,
            )
        });
        struct Unblock<'a> {
            stop: &'a AtomicBool,
            socket: &'a Path,
        }
        impl Drop for Unblock<'_> {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::SeqCst);
                let _ = UnixStream::connect(self.socket);
            }
        }
        let _unblock = Unblock {
            stop: &stop,
            socket: &socket,
        };
        work(dir.path(), &host, &capture);
    });
}

fn serve(
    listener: UnixListener,
    events: &[String],
    version: u64,
    run: &str,
    capture: &Mutex<Capture>,
    stop: &AtomicBool,
) {
    let prefix = format!("/v1/runs/{run}/events?");
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok((mut stream, _)) = listener.accept() else {
            break;
        };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        stream.set_nonblocking(false).expect("blocking");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write");
        let mut lines = BufReader::new(&mut stream).lines();
        let Some(Ok(request)) = lines.next() else {
            continue;
        };
        for header in lines.by_ref() {
            match header {
                Ok(line) if line.is_empty() => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let Some(path) = request.split_whitespace().nth(1) else {
            continue;
        };
        let Some(query) = path.strip_prefix(&prefix) else {
            continue;
        };
        let limit: usize = query_value(query, "limit").parse().expect("limit");
        let before: u64 = query_value(query, "before_seq").parse().expect("before");
        assert!((1..=100).contains(&limit), "limit {limit} from {path}");
        assert_eq!(query_value(query, "order"), "desc", "{path}");
        assert_eq!(
            query_value(query, "watermark"),
            version.to_string(),
            "{path}"
        );
        let (body, n) = page_body(events, version, before, limit);
        {
            let mut guard = lock(capture);
            guard.requests += 1;
            guard.events += n;
            guard.bytes += body.len();
            guard
                .asks
                .push((before, u32::try_from(limit).expect("limit fits")));
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("reply");
    }
}

fn history_page(version: u64, before: u64, limit: u32, make: impl Fn(u64) -> Value) -> Value {
    assert!((1..=100).contains(&limit), "limit {limit}");
    assert!(before >= 1 && before <= version + 1, "before {before}");
    let items: Vec<_> = (1..before).rev().take(limit as usize).map(make).collect();
    json!({"watermark": version, "items": items, "next_cursor": null})
}

fn inline_part(seq: u64, id: &str, offset: u64, text: &str) -> Value {
    json!({
        "seq": seq,
        "run_id": "r",
        "kind": "public.message",
        "payload": {"block_id": id, "first_offset": offset, "text": text}
    })
}

fn ref_part(seq: u64, id: &str) -> Value {
    json!({
        "seq": seq,
        "kind": "public.message",
        "run_id": "r",
        "payload": {
            "block_id": id,
            "first_offset": 0,
            "refs": [{"artifact_id": "x", "sha256": "s", "bytes": 1, "text_kind": "text"}]
        }
    })
}

#[test]
fn t10e_a2_four_blocks_mark_capacity_stays_within_64kib() {
    // Four versions, 1,200 one-byte parts each, one Run. The mark vectors' reserved bytes,
    // not the live mark count, stay inside one page of 1,024 marks (DC-T10E A2).
    let index = Mutex::new(Index::new());
    let names = ["A", "B", "C", "D"];
    for (k, id) in names.iter().enumerate() {
        let version = 1_200 * (k as u64 + 1);
        let bytes = earlier_with(
            &mut |before, limit| {
                Ok(history_page(version, before, limit, |seq| {
                    let block = names[((seq - 1) / 1_200) as usize];
                    let offset = (seq - 1) % 1_200;
                    inline_part(seq, block, offset, "x")
                }))
            },
            &mut |_, _, _, _| unreachable!("inline"),
            Some("r"),
            version,
            id,
            0..1,
            Some(&walk_of(&index)),
        );
        assert_eq!(bytes.expect(id), b"x");
    }
    let guard = lock(&index);
    let bytes = guard.mark_store_bytes();
    let caps = guard.mark_capacities();
    let message = format!(
        "mark store {bytes} bytes, capacities {caps:?}, bound {}",
        64 * 1024
    );
    eprintln!("A2 {message}");
    assert!(
        bytes <= 64 * 1024 && caps.iter().all(|cap| *cap <= 1024),
        "{message}"
    );
}

#[test]
fn t10e_b1_a_fifth_block_takes_the_vector_of_the_one_it_pushes_out() {
    // The bound of A2 holds while a block is replaced as well: the four vectors that were there
    // before the fifth and the sixth block are the four that are there after them.
    let mut index = Index::new();
    index.note_host(42, Path::new("s"));
    let add = |index: &mut Index, version: u64| {
        index.learn(
            Some("r"),
            version,
            &format!("b{version}"),
            version + 1,
            version,
            &[(version, 0)],
        );
    };
    for version in 1..=4 {
        add(&mut index, version);
    }
    let four = index.mark_addresses();
    assert_eq!(four.len(), 4);
    for version in 5..=6 {
        add(&mut index, version);
        assert_eq!(index.mark_addresses(), four, "block {version}");
        assert_eq!(index.mark_capacities(), [1024; 4], "block {version}");
        // Nothing of the block before is left in the vector.
        assert_eq!(index.mark_count(), 4, "block {version}");
        assert_eq!(index.known_of(&format!("b{version}")), Some(version));
    }
    assert_eq!(index.block_ids(), ["b6", "b5", "b4", "b3"]);
}

#[test]
fn t10e_b4_only_an_even_cap_of_two_or_more_is_taken() {
    // With an odd cap the mark that is due after a thinning does not lie on the new step.
    for cap in [2, 4, 6, 1024] {
        let _ = Index::with_cap(cap);
    }
    for cap in [0, 1, 3, 1023] {
        assert!(
            std::panic::catch_unwind(|| Index::with_cap(cap)).is_err(),
            "cap {cap} was taken"
        );
    }
}

#[test]
fn t10e_a3_a_failed_page_does_not_change_block_order() {
    // A, B, C, D, then E. A failed event page or Range on A must leave the same order as
    // the read that never failed (DC-T10E A3). A whole page that teaches nothing still
    // becomes the newest block; that check is after the failure asserts.
    let err = ReaderError {
        kind: ReaderErrorKind::DbBusy,
        detail: "HTTP 503 DB_BUSY".to_owned(),
    };
    let ids = ["A", "B", "C", "D", "E"];
    let mut orders = Vec::new();
    for fail in ["none", "page", "range"] {
        let index = Mutex::new(Index::new());
        let read = |version: u64, error: &str| {
            let id = ids[(version - 1) as usize];
            earlier_with(
                &mut |before, limit| {
                    if error == "page" {
                        return Err(err.clone());
                    }
                    Ok(history_page(version, before, limit, |seq| {
                        ref_part(seq, ids[(seq - 1) as usize])
                    }))
                },
                &mut |_, _, _, _| {
                    if error == "range" {
                        Err(err.clone())
                    } else {
                        Ok(vec![b'x'])
                    }
                },
                Some("r"),
                version,
                id,
                0..1,
                Some(&walk_of(&index)),
            )
        };
        for version in 1..=4 {
            assert!(read(version, "").is_ok(), "version {version}");
        }
        if fail != "none" {
            let failed = read(1, fail);
            assert!(failed.is_err(), "{fail} reached the bytes: {failed:?}");
        }
        assert!(read(5, "").is_ok(), "E");
        orders.push(lock(&index).block_ids());
    }
    eprintln!("A3 orders none/page/range = {orders:?}");
    assert_eq!(orders[0].join(","), "E,D,C,B", "control {orders:?}");
    assert_eq!(
        orders[1], orders[0],
        "a failed event page changed the order: {orders:?}"
    );
    assert_eq!(
        orders[2], orders[0],
        "a failed range changed the order: {orders:?}"
    );

    let index = Mutex::new(Index::new());
    {
        let mut guard = lock(&index);
        guard.note_host(42, Path::new("s"));
        guard.learn(Some("r"), 10, "A", 11, 5, &[(8, 0), (5, 0)]);
        guard.learn(Some("r"), 2, "B", 3, 1, &[(1, 0)]);
        assert_eq!(guard.block_ids(), vec!["B".to_owned(), "A".to_owned()]);
        assert_eq!(guard.known_of("A"), Some(5));
    }
    let marks = lock(&index).mark_count();
    walk_of(&index).remember(Some("r"), 10, "A", 3, 2, &[(2, 4)]);
    let guard = lock(&index);
    assert_eq!(
        guard.block_ids(),
        vec!["A".to_owned(), "B".to_owned()],
        "a whole page that teaches nothing becomes MRU"
    );
    assert_eq!(guard.known_of("A"), Some(5));
    assert_eq!(guard.mark_count(), marks);
}

struct Pass {
    requests: usize,
    events: usize,
    windows: usize,
    first_requests: usize,
    first_events: usize,
    max_requests: usize,
    violations: usize,
    samples: Vec<String>,
}

fn pass_line(label: &str, pass: &Pass) -> String {
    format!(
        "{label} {} req {} ev windows {} first {}/{} max {} violations {}",
        pass.requests,
        pass.events,
        pass.windows,
        pass.first_requests,
        pass.first_events,
        pass.max_requests,
        pass.violations
    )
}

fn note_window(
    pass: &mut Pass,
    index: usize,
    requests: usize,
    events: usize,
    per: u64,
    step: u64,
    skip_first: bool,
) {
    if pass.windows == 0 {
        pass.first_requests = requests;
        pass.first_events = events;
    }
    pass.requests += requests;
    pass.events += events;
    pass.windows += 1;
    if skip_first && index == 0 {
        return;
    }
    pass.max_requests = pass.max_requests.max(requests);
    let bound = per.saturating_add(step);
    if events as u64 > bound || (bound <= 100 && requests != 1) {
        pass.violations += 1;
        if pass.samples.len() < 6 {
            pass.samples.push(format!(
                "window {index}: {requests} requests, {events} events, bound {bound}"
            ));
        }
    }
}

struct CountShape {
    parts: u64,
    per: u64,
    part_len: usize,
    version: u64,
    step: u64,
    deadline: Instant,
}

fn walk_order(
    fetch: &HostFetch,
    capture: &Mutex<Capture>,
    shape: &CountShape,
    order: &[u64],
    skip_first: bool,
) -> Pass {
    let mut pass = Pass {
        requests: 0,
        events: 0,
        windows: 0,
        first_requests: 0,
        first_events: 0,
        max_requests: 0,
        violations: 0,
        samples: Vec::new(),
    };
    let window = shape.per * shape.part_len as u64;
    for (index, &w) in order.iter().enumerate() {
        assert!(
            Instant::now() < shape.deadline,
            "counting stalled at parts {} window {w}",
            shape.parts
        );
        let (before_req, before_ev) = {
            let guard = lock(capture);
            (guard.requests, guard.events)
        };
        let start = w * window;
        let got = fetch
            .earlier(Some("run"), shape.version, "b", start, start + window)
            .unwrap_or_else(|error| panic!("parts {} window {w}: {error:?}", shape.parts));
        expect_parts(&got, w * shape.per, shape.part_len);
        let (after_req, after_ev) = {
            let guard = lock(capture);
            (guard.requests, guard.events)
        };
        note_window(
            &mut pass,
            index,
            after_req - before_req,
            after_ev - before_ev,
            shape.per,
            shape.step,
            skip_first,
        );
    }
    pass
}

#[test]
fn t10e_a1_warm_window_costs_at_most_one_step() {
    // Real page shape: 16 KiB parts → 16 per 256 KiB page, 4 KiB parts → 64. The fixture keeps
    // that many parts per window and shortens each part to 16 bytes. A warm window costs its own
    // events and at most one step more; when that fits in a page it is one request. The first
    // window of a cold walk (forward, and the export's fresh index) is exempt. Backward runs on
    // the index the forward walk just filled, so every one of its windows counts.
    assert_eq!(MAX_PAGE_BYTES / (16 * 1024), 16);
    assert_eq!(MAX_PAGE_BYTES / (4 * 1024), 64);
    assert_eq!(step_after(1_280), 2);
    assert_eq!(step_after(6_400), 8);
    assert_eq!(step_after(25_600), 32);
    assert_eq!(step_after(1_640_000), 2_048);
    let deadline = Instant::now() + Duration::from_secs(700);
    let mut report = String::new();
    let mut violations = 0usize;
    for (parts, per) in [(1_280u64, 16u64), (6_400, 16), (25_600, 64)] {
        let step = step_after(parts);
        let part_len = 16usize;
        let version = parts;
        let windows = parts / per;
        let events = monotone(parts, part_len, "b", "run");
        let mut line = format!("parts={parts} per={per} step={step}");
        with_capture("run", events, version, |dir, host, capture| {
            let connection = Connection::open(dir, host.clone());
            let fetch = HostFetch::new(Arc::clone(&connection));
            let forward: Vec<u64> = (0..windows).collect();
            let backward: Vec<u64> = (0..windows).rev().collect();
            let shape = CountShape {
                parts,
                per,
                part_len,
                version,
                step,
                deadline,
            };
            let fwd = walk_order(&fetch, capture, &shape, &forward, true);
            let back = walk_order(&fetch, capture, &shape, &backward, false);
            let export_fetch = HostFetch::new(connection);
            let exp = walk_order(&export_fetch, capture, &shape, &forward, true);
            violations += fwd.violations + back.violations + exp.violations;
            line.push_str(&format!(
                " | {} | {} | {}",
                pass_line("forward", &fwd),
                pass_line("backward", &back),
                pass_line("export", &exp)
            ));
            for sample in fwd
                .samples
                .iter()
                .chain(back.samples.iter())
                .chain(exp.samples.iter())
            {
                line.push_str(" | ");
                line.push_str(sample);
            }
        });
        eprintln!("COUNT {line}");
        report.push_str(&line);
        report.push('\n');
    }
    assert_eq!(violations, 0, "warm windows over the step bound:\n{report}");
}

#[test]
fn t10e_b2_a_warm_window_costs_less_than_a_step_at_each_end() {
    // 6,400 parts, step 8. Twenty parts to a window of 256 bytes (sixteen of 12, four of 16), so
    // the windows' ends lie on no mark but now and then. What is asked beside the window's own
    // twenty events is looked at for each end by itself (DC-T10E B2).
    const PER: u64 = 20;
    const WINDOW: u64 = 256;
    let parts = 6_400u64;
    let step = step_after(parts);
    assert_eq!(step, 8);
    let mut whole = String::new();
    let mut events = Vec::new();
    for k in 0..parts {
        let text = padded(k, if k % PER < 16 { 12 } else { 16 });
        events.push(event_json(k + 1, "b", whole.len() as u64, &text, "run"));
        whole.push_str(&text);
    }
    assert_eq!(whole.len() as u64, parts / PER * WINDOW);
    with_capture("run", events, parts, |dir, host, capture| {
        let fetch = HostFetch::new(Connection::open(dir, host.clone()));
        let windows = parts / PER;
        let (mut newest, mut oldest) = (0, 0);
        for (n, w) in (0..windows).chain((0..windows).rev()).enumerate() {
            lock(capture).asks.clear();
            let start = w * WINDOW;
            let got = fetch
                .earlier(Some("run"), parts, "b", start, start + WINDOW)
                .expect("window");
            assert_eq!(
                got,
                &whole.as_bytes()[start as usize..(start + WINDOW) as usize]
            );
            if n == 0 {
                // The first read of all walks the history.
                continue;
            }
            // The window's own events are `first..=last`.
            let (first, last) = (w * PER + 1, (w + 1) * PER);
            let asks = lock(capture).asks.clone();
            let [(before, limit)] = asks[..] else {
                panic!("window {w}: {asks:?}")
            };
            let above = (before - 1).checked_sub(last).expect("newer end");
            let lowest = before.saturating_sub(u64::from(limit)).max(1);
            let below = first.checked_sub(lowest).expect("older end");
            assert!(
                above < step && below < step,
                "window {w}: {above} newer and {below} older than its own, step {step}: {asks:?}"
            );
            newest = newest.max(above);
            oldest = oldest.max(below);
        }
        // Both ends do cost something here: windows that lie on the marks would prove nothing.
        assert!(
            newest + oldest > step,
            "newer {newest}, older {oldest}, step {step}"
        );
    });
}

#[test]
fn t10e_b6_a_window_read_twice_ends_where_the_known_history_ends() {
    // 2,124 parts, of which the first read of a window in the middle learns 1025..=2124: it stops
    // inside that window's oldest part, and the oldest mark (step 2) lies one above it. The second
    // read asks for the way to the end of what is known, not for a whole page (T10E-R-350).
    let (parts, part_len, per) = (2_124u64, 256usize, 1_024u64);
    let window = MAX_PAGE_BYTES as u64;
    let events = monotone(parts, part_len, "b", "run");
    with_capture("run", events, parts, |dir, host, capture| {
        let fetch = HostFetch::new(Connection::open(dir, host.clone()));
        for turn in 0..3 {
            lock(capture).asks.clear();
            let got = fetch
                .earlier(Some("run"), parts, "b", window, 2 * window)
                .expect("window");
            expect_parts(&got, per, part_len);
            let asks = lock(capture).asks.clone();
            let &(before, limit) = asks.last().expect("asked");
            let lowest = before - u64::from(limit);
            // The window's oldest event is 1,025.
            let below = (per + 1) - lowest;
            assert!(
                turn == 0 || below < step_after(1_100),
                "read {turn}: {below} older than its own: {asks:?}"
            );
        }
    });
}

fn late_item(seq: u64) -> Value {
    match seq {
        1 => inline_part(seq, "b", 0, "ABxx"),
        2 => inline_part(seq, "b", 3, "X"),
        3 => inline_part(seq, "b", 3, "D"),
        102 => inline_part(seq, "b", 2, "CD"),
        202 => inline_part(seq, "b", 4, "E"),
        203..=206 => inline_part(seq, &seq.to_string(), 0, "F"),
        _ => inline_part(seq, "other", seq - 1, "z"),
    }
}

#[test]
fn t10e_a4_a_late_page_after_rebuild_keeps_known_and_the_bytes() {
    // The block is dropped and built again while an older page is still out. That page must
    // not move `known` and must not replace the byte (DC-T10E A4, R-202).
    let index = Mutex::new(Index::new());
    let read = |version: u64, id: &str, start: u64| {
        earlier_with(
            &mut |before, limit| Ok(history_page(version, before, limit, late_item)),
            &mut |_, _, _, _| unreachable!("inline"),
            Some("r"),
            version,
            id,
            start..start + 1,
            Some(&walk_of(&index)),
        )
    };
    assert_eq!(read(202, "b", 2).expect("first"), b"C");
    assert_eq!(lock(&index).known_of("b"), Some(3));
    let late = earlier_with(
        &mut |before, limit| {
            assert_eq!((before, limit), (3, 100), "the in-flight page");
            for version in 203..=206 {
                let id = version.to_string();
                assert_eq!(read(version, &id, 0).expect("evict"), b"F");
            }
            assert_eq!(read(202, "b", 4).expect("rebuild"), b"E");
            assert_eq!(lock(&index).known_of("b"), Some(103));
            Ok(history_page(202, before, limit, late_item))
        },
        &mut |_, _, _, _| unreachable!("inline"),
        Some("r"),
        202,
        "b",
        0..1,
        Some(&walk_of(&index)),
    );
    assert_eq!(late.expect("late"), b"A");
    let known = lock(&index).known_of("b");
    let again = read(202, "b", 2);
    eprintln!("A4 late page known={known:?} byte={again:?}");
    assert_eq!(known, Some(103));
    assert_eq!(again.expect("byte"), b"C");
}

#[test]
fn t10e_a4_an_old_hosts_late_page_does_not_steer_the_new_host() {
    let index = Mutex::new(Index::new());
    let part = |seq: u64, at: u64, text: &str| inline_part(seq, "b", at, text);
    let old = [part(2, 50, "AAAA"), part(1, 0, "YYYY")];
    let new = [part(2, 0, "BBBB"), part(1, 0, "YYYY")];
    let read = |pid: u32, events: &[Value; 2], change: bool| {
        let walk = Walk {
            index: &index,
            pid,
            socket: Path::new("s"),
        };
        earlier_with(
            &mut |before, limit| {
                if change {
                    let other = Walk {
                        index: &index,
                        pid: 2,
                        socket: Path::new("s"),
                    };
                    other.prepare(Some("r"), 2, "other", 3, 1, 0);
                }
                let items: Vec<&Value> = events
                    .iter()
                    .filter(|event| event["seq"].as_u64().expect("seq") < before)
                    .take(limit as usize)
                    .collect();
                Ok(json!({"watermark": 2, "items": items}))
            },
            &mut |_, _, _, _| unreachable!("inline"),
            Some("r"),
            2,
            "b",
            0..4,
            Some(&walk),
        )
        .expect("bytes")
    };
    assert_eq!(read(1, &old, true), b"YYYY");
    assert_eq!(read(2, &new, false), b"BBBB");
}

#[test]
fn t10e_a4_copy_job_counts_requests_across_real_windows() {
    // 1,024 parts of 1,024 bytes: four real 256 KiB windows through `run_job` (`AtHost`).
    // No thinning at exactly 1,024 marks, so the count is the same before and after the fix.
    let parts = 1024u64;
    let part_len = 1024usize;
    let version = parts;
    let end = parts * part_len as u64;
    assert_eq!(end / MAX_PAGE_BYTES as u64, 4);
    let events = monotone(parts, part_len, "b", "run");
    with_capture("run", events, version, |dir, host, capture| {
        let source = CopySource::new(
            "b",
            vec![Piece::Earlier {
                run: Some("run".to_owned()),
                version,
                end,
            }],
            end,
        );
        let tag = Tag {
            generation: 1,
            run_id: Some("run".to_owned()),
            block_id: "b".to_owned(),
            seq: version,
        };
        let done = run_job(
            Job::Copy { tag, source },
            host,
            Some(dir),
            hoh_core::spawn::Direct::shared(),
        );
        let JobDone::Copied { lines, .. } = done else {
            panic!("copy was not a copy");
        };
        let path = lines
            .iter()
            .find_map(|line| line.strip_prefix("copied to file "))
            .unwrap_or_else(|| panic!("export did not write a file: {lines:?}"));
        let copied = std::fs::read(path).expect("export file");
        assert_eq!(copied.len() as u64, end);
        expect_parts(&copied, 0, part_len);
        let guard = lock(capture);
        eprintln!(
            "A4 copy requests {} events {} bytes {}",
            guard.requests, guard.events, guard.bytes
        );
        assert_eq!(guard.requests, 20, "asks {:?}", guard.asks);
        assert_eq!(guard.events, 1_792);
    });
}

#[test]
fn t10e_b3_a_copy_job_over_a_thinned_index_counts_its_requests() {
    // 8,192 parts of 256 bytes: eight real windows of 1,024 parts through `run_job`, step 8.
    let parts = 8_192u64;
    let part_len = 256usize;
    let per = (MAX_PAGE_BYTES / part_len) as u64;
    let windows = parts / per;
    let end = parts * part_len as u64;
    assert_eq!((per, windows, step_after(parts)), (1_024, 8, 8));
    let events = monotone(parts, part_len, "b", "run");
    with_capture("run", events, parts, |dir, host, capture| {
        let source = CopySource::new(
            "b",
            vec![Piece::Earlier {
                run: Some("run".to_owned()),
                version: parts,
                end,
            }],
            end,
        );
        let tag = Tag {
            generation: 1,
            run_id: Some("run".to_owned()),
            block_id: "b".to_owned(),
            seq: parts,
        };
        let done = run_job(
            Job::Copy { tag, source },
            host,
            Some(dir),
            hoh_core::spawn::Direct::shared(),
        );
        let JobDone::Copied { lines, .. } = done else {
            panic!("copy was not a copy");
        };
        let path = lines
            .iter()
            .find_map(|line| line.strip_prefix("copied to file "))
            .unwrap_or_else(|| panic!("export did not write a file: {lines:?}"));
        let copied = std::fs::read(path).expect("export file");
        assert_eq!(copied.len() as u64, end);
        expect_parts(&copied, 0, part_len);
        let guard = lock(capture);
        eprintln!(
            "B3 copy requests {} events {}",
            guard.requests, guard.events
        );
        // The first window walks the whole history; each later one asks its own events only, and
        // here seven of them above it (its next mark) and one below. Nothing lies above the last.
        let cold = parts.div_ceil(100);
        let warm = per.div_ceil(100);
        assert_eq!(
            guard.requests as u64,
            cold + (windows - 1) * warm,
            "asks {:?}",
            guard.asks
        );
        assert_eq!(
            guard.events as u64,
            parts + (windows - 1) * (per + 1) + (windows - 2) * 7
        );
    });
}

#[test]
fn t10e_a4_small_limit_and_reply_bytes() {
    // Four parts of 10 bytes. The second look at a part the index already holds asks for one
    // event, not a full page. Reply bytes are the bodies of those asks (DC-T10E A4, R-204).
    let parts = 4u64;
    let part_len = 10usize;
    let events = monotone(parts, part_len, "b", "run");
    let expected = [(5u64, 100u32), (5, 1), (2, 1), (3, 1), (2, 1)];
    with_capture("run", events.clone(), parts, |dir, host, capture| {
        let fetch = HostFetch::new(Connection::open(dir, host.clone()));
        for index in [3u64, 3, 0, 1, 0] {
            let start = index * part_len as u64;
            let got = fetch
                .earlier(Some("run"), parts, "b", start, start + part_len as u64)
                .expect("part");
            assert_eq!(got, padded(index, part_len).as_bytes());
        }
        let guard = lock(capture);
        let bytes: usize = expected
            .iter()
            .map(|(before, limit)| page_body(&events, parts, *before, *limit as usize).0.len())
            .sum();
        eprintln!("A4 small limit asks {:?} bytes {}", guard.asks, guard.bytes);
        assert_eq!(guard.asks, expected);
        assert_eq!(guard.events, 8);
        assert_eq!(guard.bytes, bytes);
    });
}

#[test]
fn t10e_a4_four_blocks_in_turn_stay_warm() {
    // Four blocks, 320 parts of 16 bytes, 20 windows of 16 parts. One index holds all four,
    // so the turn is cheaper than four cold walks (DC-T10E A4). `BLOCKS = 1` makes them equal.
    let blocks = 4u64;
    let parts = 320u64;
    let part_len = 16usize;
    let per = 16u64;
    let version = blocks * parts;
    let windows = parts / per;
    let events = interleaved(blocks, parts, part_len, "run");
    let mut unindexed = 0usize;
    for w in 0..windows {
        for block in 0..blocks {
            let start = w * per * part_len as u64;
            let mut requests = 0usize;
            let id = format!("b{block}");
            let bytes = earlier_with(
                &mut |before, limit| {
                    requests += 1;
                    let (body, _) = page_body(&events, version, before, limit as usize);
                    Ok(serde_json::from_str(&body).expect("page"))
                },
                &mut |_, _, _, _| unreachable!("inline"),
                Some("run"),
                version,
                &id,
                start..start + per * part_len as u64,
                None,
            )
            .expect("unindexed");
            expect_parts(&bytes, w * per, part_len);
            unindexed += requests;
        }
    }
    with_capture("run", events, version, |dir, host, capture| {
        let fetch = HostFetch::new(Connection::open(dir, host.clone()));
        for w in 0..windows {
            for block in 0..blocks {
                let start = w * per * part_len as u64;
                let id = format!("b{block}");
                let got = fetch
                    .earlier(
                        Some("run"),
                        version,
                        &id,
                        start,
                        start + per * part_len as u64,
                    )
                    .expect("window");
                expect_parts(&got, w * per, part_len);
            }
        }
        let indexed = lock(capture).requests;
        eprintln!("A4 four blocks indexed {indexed} unindexed {unindexed}");
        assert!(
            indexed < unindexed,
            "indexed {indexed} is not cheaper than the cold walks {unindexed}"
        );
    });
}
