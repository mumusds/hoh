//! CR-062 transport regressions. A component peer controls the point at which a socket closes.
use super::app::blocks::SegmentFetch;
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Instant;

pub(super) type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
const WAIT: Duration = Duration::from_secs(6);

pub(super) struct Peer {
    root: tempfile::TempDir,
    pub(super) listener: UnixListener,
    pub(super) conn: Conn,
    /// Whether `root/.hoh/host.json` names this peer (FLAKE-69 fix1b, Amendment 1 A1; DC-FLAKE69-HOST H3): the
    /// reader's look for the host again after a 503 or a closed stream then finds the same host at once, its health
    /// check answered by [`Peer::accept`], and asks it again.
    found_again: bool,
}

impl Peer {
    pub(super) fn new() -> R<Self> {
        Self::start(false)
    }

    /// A peer that is also the host `host.json` names, so that a reader's look finds it again.
    pub(super) fn found_again() -> R<Self> {
        Self::start(true)
    }

    fn start(found_again: bool) -> R<Self> {
        let root = tempfile::Builder::new().prefix("t10c-feed-").tempdir()?;
        let socket = root.path().join("stub");
        if found_again {
            std::fs::create_dir_all(root.path().join(".hoh"))?;
            std::fs::write(
                root.path().join(".hoh/host.json"),
                json!({"pid": std::process::id(), "socket": socket, "token": "fixture"})
                    .to_string(),
            )?;
        }
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let conn = Conn::new(
            root.path(),
            HostInfo {
                pid: std::process::id(),
                socket,
                token: "fixture".into(),
            },
        );
        Ok(Self {
            root,
            listener,
            conn,
            found_again,
        })
    }

    pub(super) fn accept(&self) -> R<(UnixStream, String)> {
        loop {
            let (mut socket, path) = self.take()?;
            if !(self.found_again && path == "/healthz") {
                return Ok((socket, path));
            }
            // The look for the host again: the peer is the host `host.json` names, so it answers the health check
            // and goes on waiting for the request the test asks of it.
            reply(&mut socket, 200, json!({"status": "ok"}))?;
        }
    }

    fn take(&self) -> R<(UnixStream, String)> {
        let begin = Instant::now();
        let mut socket = loop {
            match self.listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && begin.elapsed() < WAIT => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(e) => return Err(e.into()),
            }
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(WAIT))?;
        socket.set_write_timeout(Some(WAIT))?;
        let mut lines = BufReader::new(&mut socket).lines();
        let request = lines.next().ok_or("no request")??;
        for header in lines {
            if header?.is_empty() {
                break;
            }
        }
        Ok((
            socket,
            request
                .split_whitespace()
                .nth(1)
                .ok_or("no path")?
                .to_owned(),
        ))
    }
}

fn start(s: &mut UnixStream) -> R {
    s.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    )?;
    Ok(())
}

fn chunk(s: &mut UnixStream, data: &str) -> R {
    write!(s, "{:x}\r\n{data}\r\n", data.len())?;
    Ok(())
}

fn event(seq: i64, n: usize) -> String {
    let event =
        json!({"run_id":"R","seq":seq,"kind":"future.kind","payload":{"summary":"e".repeat(n)}});
    format!("id: {seq}\ndata: {event}\n\n")
}

#[test]
fn t10tx_first_reconnect_resumes_after_the_snapshot() -> R {
    let peer = Peer::found_again()?;
    let link = peer.conn.resume("R", false, 61);
    let (mut s, path) = peer.accept()?;
    assert_eq!(path, "/v1/events?run_id=R&after=61");
    start(&mut s)?;
    chunk(&mut s, &event(80, 2))?;
    drop(s);
    // No UI drain. The reader may have decoded 80, it may not acknowledge it.
    let (mut again, path) = peer.accept()?;
    assert_eq!(path, "/v1/events?run_id=R&after=61");
    start(&mut again)?;
    chunk(&mut again, &event(80, 2))?;
    chunk(&mut again, ": upto 86\n\n")?;
    let mut app =
        App::new("project".into(), history::History::load(peer.root.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    let begin = Instant::now();
    loop {
        take_events(&mut app, &link);
        if tests::screen(&app, 120, 24)
            .join("\n")
            .contains("事件 1 · #80")
            && !app.is_stale()
        {
            break;
        }
        assert!(begin.elapsed() < WAIT, "applied cursor never reached 80");
        std::thread::yield_now();
    }
    drop(again);
    let (_third, path) = peer.accept()?;
    assert_eq!(path, "/v1/events?run_id=R&after=79");
    Ok(())
}

#[test]
fn t10tx_project_timeline_link_starts_after_h() -> R {
    let peer = Peer::new()?;
    let _link = peer.conn.resume("", true, 77);
    assert_eq!(peer.accept()?.1, "/v1/events?after=77");
    Ok(())
}

/// A round that stops with events queued says so ([`Budget::waiting`]), which is what the loop skips its idle wait for;
/// the round that takes the last one does not.
#[test]
fn t10tx_a_round_that_leaves_events_queued_says_so() -> R {
    let peer = Peer::new()?;
    let link = peer.conn.resume("R", false, 10);
    let (mut s, _) = peer.accept()?;
    start(&mut s)?;
    for seq in 11..14 {
        chunk(&mut s, &event(seq, 1))?;
    }
    let begin = Instant::now();
    while link.budget.observed().0 < 4 {
        assert!(begin.elapsed() < WAIT, "the reader queued no three events");
        std::thread::yield_now();
    }
    let mut app =
        App::new("project".into(), history::History::load(peer.root.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    // The first look is before any message; each later one follows a message.
    let looks = std::cell::Cell::new(0);
    let second = || looks.replace(looks.get() + 1) == 2;
    let round = super::take_events_until(&mut app, &link, second);
    assert_eq!(link.budget.observed().0, 2);
    assert!(round.changed && round.behind);
    // A key that waits at once leaves the queue, but its round took nothing: the wait sees the key.
    assert!(!super::take_events_until(&mut app, &link, || true).behind);
    while link.budget.waiting() {
        assert!(begin.elapsed() < WAIT, "the queue was not taken");
        take_events(&mut app, &link);
    }
    assert_eq!(link.budget.observed().0, 0);
    Ok(())
}

/// A refused connection leaves its queue as it is. Its rounds are never `behind`, attached or not, or the loop would
/// spin on what it does not take (TBW-R-101).
#[test]
fn t10tx_a_refused_connection_with_a_queue_does_not_spin() -> R {
    for attached in [false, true] {
        let peer = Peer::new()?;
        let link = peer.conn.resume("R", false, 10);
        let (mut s, _) = peer.accept()?;
        start(&mut s)?;
        chunk(&mut s, &event(11, 1))?;
        let begin = Instant::now();
        while !link.budget.waiting() {
            assert!(begin.elapsed() < WAIT, "the reader queued nothing");
            std::thread::yield_now();
        }
        crate::connection::answered(&link.host(), 403);
        assert!(link.connection.refused().is_some());
        let mut app = App::new("project".into(), history::History::load(peer.root.path()))
            .with_global_root(None);
        if attached {
            app.attach("R", "RUNNING");
        }
        for _ in 0..3 {
            let round = super::take_events_until(&mut app, &link, || false);
            assert!(link.budget.waiting(), "attached {attached}");
            assert!(!round.behind, "attached {attached}");
        }
    }
    Ok(())
}

#[test]
fn t10tx_slow_consumer_bounds_queue_and_detach_wakes_it() -> R {
    for n in [1, 32768] {
        let peer = Peer::new()?;
        let link = peer.conn.resume("R", false, 10);
        let (mut s, _) = peer.accept()?;
        start(&mut s)?;
        let count = if n == 1 { 100 } else { 15 };
        let writer = std::thread::spawn(move || -> std::io::Result<usize> {
            use std::io::Read;
            for seq in 11..11 + count {
                if chunk(&mut s, &event(seq, n)).is_err() {
                    return Ok(0);
                }
            }
            s.read(&mut [0; 1])
        });
        let begin = Instant::now();
        loop {
            let (items, bytes, waiting) = link.budget.observed();
            assert!(
                items <= 64 && bytes <= 256 * 1024,
                "feed over budget: {items} messages, {bytes} bytes"
            );
            if waiting {
                break;
            }
            assert!(begin.elapsed() < WAIT, "no backpressure");
            std::thread::yield_now();
        }
        let begin = Instant::now();
        drop(link);
        assert!(begin.elapsed() < Duration::from_millis(250));
        match writer.join().map_err(|_| "writer panicked")? {
            Ok(0) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("reader remained open or sent data: {result:?}"),
        }
        assert!(begin.elapsed() < Duration::from_secs(2));
    }
    slow_page_live_burst()
}

#[test]
fn t10tx_oversized_event_keeps_following_and_stays_bounded() -> R {
    let peer = Peer::new()?;
    let link = peer.conn.resume("R", false, 10);
    let (mut s, _) = peer.accept()?;
    start(&mut s)?;
    let writer = std::thread::spawn(move || {
        for (seq, n) in [(11, 300 * 1024), (12, 2 * 1024 * 1024), (13, 3)] {
            if chunk(&mut s, &event(seq, n)).is_err() {
                break;
            }
        }
        s
    });
    assert!(matches!(link.events.recv_timeout(WAIT)?, Got::Up));
    link.budget.release(&Got::Up);
    for (seq, n) in [(11, 300 * 1024), (12, 2 * 1024 * 1024), (13, 3)] {
        if seq != 13 {
            let begin = Instant::now();
            loop {
                let (items, bytes, waiting) = link.budget.observed();
                assert!(items <= 1, "oversize must be alone, got {items}");
                if waiting {
                    assert!(bytes >= n);
                    break;
                }
                assert!(begin.elapsed() < WAIT, "oversized event stopped the reader");
                std::thread::yield_now();
            }
        }
        let got = link.events.recv_timeout(WAIT)?;
        let Got::Event(value) = &got else {
            return Err("frame lost".into());
        };
        assert_eq!(value["seq"], seq);
        assert_eq!(value["payload"]["summary"].as_str().map(str::len), Some(n));
        link.budget.release(&got);
    }
    drop(link);
    drop(writer.join().map_err(|_| "writer panicked")?);
    Ok(())
}

pub(super) fn reply(s: &mut UnixStream, status: u16, v: Value) -> R {
    let data = v.to_string();
    write!(
        s,
        "HTTP/1.1 {status} test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    )?;
    Ok(())
}

#[test]
fn t10tx_body_reads_have_two_slots_and_no_sparse_sse_sweep() -> R {
    let peer = Peer::new()?;
    let paths = [
        "/v1/runs/R/events?order=desc",
        "/v1/timeline?level=agent",
        "/v1/runs/R/inputs?limit=100",
        "/v1/runs/R/issues?limit=100",
        "/v1/artifacts/body",
    ];
    let mut workers = Vec::new();
    let barrier = Arc::new(std::sync::Barrier::new(paths.len() + 1));
    for path in paths {
        let host = peer.conn.host();
        let ready = barrier.clone();
        workers.push(std::thread::spawn(move || {
            ready.wait();
            if path.starts_with("/v1/artifacts") {
                crate::client::exchange(&host, "GET", path, &[("Range", "bytes=0-1")])
                    .map(|r| r.status)
            } else {
                crate::client::call(&host, "GET", path, None).map(|r| r.status)
            }
        }));
    }
    barrier.wait();
    let mut requests = vec![peer.accept()?, peer.accept()?];
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        matches!(peer.listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock),
        "third concurrent HTTP page reached the host"
    );
    for i in 0..paths.len() {
        reply(&mut requests[i].0, 200, json!({}))?;
        if i + 2 < paths.len() {
            requests.push(peer.accept()?);
        }
    }
    for path in paths {
        assert!(requests.iter().any(|(_, seen)| seen == path));
    }
    for w in workers {
        assert_eq!(w.join().map_err(|_| "reader panicked")??, 200);
    }
    let fetch = block_fetch(&peer.conn);
    let read = std::thread::spawn(move || {
        let mut got = Vec::new();
        fetch
            .replay(Some("R"), &[2, 9002], &mut |e| {
                got.push(e["seq"].clone());
                Ok(())
            })
            .map(|_| got)
    });
    for seq in [2, 9002] {
        let (mut s, path) = peer.accept()?;
        assert!(
            path.starts_with("/v1/runs/R/events?"),
            "a sparse reread opened {path}"
        );
        assert!(
            path.contains(&format!("after_seq={}", seq - 1))
                && path.contains(&format!("before_seq={}", seq + 1))
        );
        reply(
            &mut s,
            200,
            json!({"items":[{"seq":seq,"run_id":"R"}],"watermark":seq,"next_cursor":null}),
        )?;
    }
    assert_eq!(
        read.join()
            .map_err(|_| "reread panicked")?
            .expect("exact pages"),
        [json!(2), json!(9002)]
    );
    Ok(())
}

#[test]
fn t10tx_403_410_and_old_generation_reads_share_one_gate() -> R {
    let peer = Peer::new()?;
    let conn = &peer.conn;
    let c = conn.connection.clone();
    let answer = std::thread::spawn(move || {
        crate::client::call(&c.host(), "GET", "/v1/runs/R/inputs?limit=1", None)
    });
    let (mut late, _) = peer.accept()?;
    let c = conn.connection.clone();
    let forbidden = std::thread::spawn(move || {
        crate::client::call(&c.host(), "GET", "/v1/runs/R/events?limit=1", None)
    });
    let (mut early, _) = peer.accept()?;
    reply(&mut early, 403, json!({"code":"FORBIDDEN"}))?;
    assert_eq!(forbidden.join().map_err(|_| "403 panic")??.status, 403);
    reply(
        &mut late,
        200,
        json!({"items":[],"watermark":8,"next_cursor":null}),
    )?;
    let late = answer.join().map_err(|_| "late response panic")?;
    assert!(
        late.is_err(),
        "a success from before the refusal escaped the gate"
    );
    for path in [
        "/v1/timeline",
        "/v1/runs/R/events",
        "/v1/runs/R/inputs",
        "/v1/runs/R/issues",
        "/v1/artifacts/x",
    ] {
        assert!(crate::client::call(&conn.host(), "GET", path, None).is_err());
    }
    assert!(peer.listener.accept().is_err());
    for status in [503, 410] {
        let peer = Peer::found_again()?;
        let mut app =
            App::new("p".into(), history::History::load(peer.root.path())).with_global_root(None);
        app.attach("R", "RUNNING");
        tests::typed(&mut app, "草稿");
        let conn = Conn {
            note: Default::default(),
            connection: peer.conn.connection.clone(),
        };
        let run = json!({"run_id":"R","watermark":93,"projection":{"mode":"AUTO"}});
        let worker = std::thread::spawn(move || {
            for i in 0..4 {
                let (mut s, req) = peer.accept().map_err(|e| e.to_string())?;
                if req.starts_with("/v1/events?") {
                    return Err(format!("premature SSE: {req}"));
                }
                if req == "/v1/runs/R" {
                    assert_eq!(status, 410);
                    return Ok(());
                }
                assert!(
                    req.starts_with("/v1/runs/R/events?") && req.contains("watermark=93"),
                    "{req}"
                );
                reply(&mut s,status,json!({"code":if status==410{"CURSOR_EXPIRED"}else{"DB_BUSY"},"snapshot_watermark":94,"details":{"reason":"index_rebuilding"}})).map_err(|e|e.to_string())?;
                if status == 503 && i == 1 {
                    return Ok(());
                }
            }
            Err("did not retry according to status".to_owned())
        });
        // The initial window read and any retry use the same product entry as attach.
        let link = conn.bootstrap(&run, false);
        let start = Instant::now();
        while !worker.is_finished() && start.elapsed() < WAIT {
            take_events(&mut app, &link);
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.join().map_err(|_| "test peer panicked")??;
        take_events(&mut app, &link);
        assert!(app.is_stale());
        assert_eq!(app.editor_text(), "草稿");
    }
    history_generation_races()
}

// Keep an E request open across the live-stream and generation barriers.
// Reaching the peer before it replies also proves the UI did not wait on E.
fn older_in_flight(peer: &Peer) -> R<(App, UnixStream)> {
    let mut app =
        App::new("p".into(), history::History::load(peer.root.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    app.install_window(feed::Window {
        snapshot: json!({"run_id":"R","watermark":10,"projection":{"mode":"AUTO"}}),
        events: vec![
            json!({"seq":10,"run_id":"R","kind":"future.kind","payload":{"summary":"held-tail"}}),
        ],
        bindings: vec![],
        inputs: None,
        mode: None,
        older: true,
    });
    tests::typed(&mut app, "草稿");
    app.key(tests::key(KeyCode::PageUp));
    pages::poll(&mut app, &peer.conn);
    let (s, path) = peer.accept()?;
    assert!(
        path.starts_with("/v1/runs/R/events?")
            && path.contains("watermark=10")
            && path.contains("order=desc&before_seq=10"),
        "{path}"
    );
    Ok((app, s))
}

fn release_older(s: &mut UnixStream) -> R {
    reply(
        s,
        200,
        json!({"watermark":10,"next_cursor":null,"items":[
            {"seq":7,"run_id":"R","kind":"future.kind","payload":{"summary":"old-seven"}}
        ]}),
    )
}

fn poll_to_page(peer: &Peer, app: &mut App) {
    let start = Instant::now();
    while !pages::poll(app, &peer.conn) {
        assert!(start.elapsed() < WAIT, "no completion for E");
        std::thread::yield_now();
    }
}

fn slow_page_live_burst() -> R {
    let peer = Peer::new()?;
    let link = peer.conn.resume("R", false, 10);
    let (mut s, _) = peer.accept()?;
    start(&mut s)?;
    let (mut app, mut slow) = older_in_flight(&peer)?;
    for seq in 11..=100 {
        chunk(&mut s, &event(seq, 1))?;
    }
    chunk(&mut s, ": upto 100\n\n")?;
    let begin = Instant::now();
    while !link.budget.observed().2 {
        assert!(begin.elapsed() < WAIT, "no backpressure with E held");
        std::thread::yield_now();
    }
    assert_eq!(link.budget.observed().0, 64);
    // Drain while E is still outstanding, then merge the pinned older page.
    while !app.notices().iter().any(|s| s.starts_with("#100 ")) {
        take_events(&mut app, &link);
        assert!(begin.elapsed() < WAIT, "UI blocked on E");
        std::thread::yield_now();
    }
    release_older(&mut slow)?;
    poll_to_page(&peer, &mut app);
    let seqs = app
        .notices()
        .iter()
        .filter_map(|line| {
            line.strip_prefix('#')?
                .split_whitespace()
                .next()?
                .parse::<i64>()
                .ok()
        })
        .collect::<Vec<_>>();
    assert_eq!(seqs, std::iter::once(7).chain(10..=100).collect::<Vec<_>>());
    assert_eq!(app.editor_text(), "草稿");
    Ok(())
}

fn history_generation_races() -> R {
    // The stream's reopen after a close looks for the host first (DC-FLAKE69-HOST H2): the peer is the host found.
    let peer = Peer::found_again()?;
    let link = peer.conn.resume("R", false, 10);
    let (mut s, _) = peer.accept()?;
    start(&mut s)?;
    let (mut app, mut slow) = older_in_flight(&peer)?;
    drop(s);
    let (mut again, path) = peer.accept()?;
    assert_eq!(path, "/v1/events?run_id=R&after=10");
    start(&mut again)?;
    chunk(&mut again, &event(11, 1))?;
    chunk(&mut again, ": upto 11\n\n")?;
    let begin = Instant::now();
    while !app.notices().iter().any(|s| s.starts_with("#11 ")) {
        take_events(&mut app, &link);
        assert!(begin.elapsed() < WAIT);
        std::thread::yield_now();
    }
    release_older(&mut slow)?;
    poll_to_page(&peer, &mut app);
    for seq in [7, 10, 11] {
        assert_eq!(
            app.notices()
                .iter()
                .filter(|s| s.starts_with(&format!("#{seq} ")))
                .count(),
            1
        );
    }
    for status in [410, 503] {
        let peer = Peer::new()?;
        let (mut app, mut old) = older_in_flight(&peer)?;
        reply(
            &mut old,
            status,
            json!({"code":if status==410 {"CURSOR_EXPIRED"} else {"DB_BUSY"},"snapshot_watermark":12}),
        )?;
        poll_to_page(&peer, &mut app);
        assert_eq!(app.editor_text(), "草稿");
        assert!(app.notices().iter().any(|s| s.contains("held-tail")));
        if status == 410 {
            assert_eq!(peer.accept()?.1, "/v1/runs/R");
        } else {
            assert!(app.notices().iter().any(|s| s.contains("暂不可用")));
            assert!(
                matches!(peer.listener.accept(), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
            );
        }
    }
    // A new snapshot replaces the receiver, even on the same Run.
    let peer = Peer::new()?;
    let (mut app, mut late) = older_in_flight(&peer)?;
    app.install_window(feed::Window {
        snapshot: json!({"run_id":"R","watermark":700,"projection":{"mode":"AUTO"}}),
        events: vec![
            json!({"run_id":"R","seq":700,"kind":"future.kind","payload":{"summary":"new-tail"}}),
        ],
        bindings: vec![],
        mode: None,
        inputs: None,
        older: true,
    });
    release_older(&mut late)?;
    app.key(tests::key(KeyCode::PageUp));
    pages::poll(&mut app, &peer.conn);
    let (mut now, path) = peer.accept()?;
    assert!(path.contains("watermark=700") && path.contains("before_seq=700"));
    reply(
        &mut now,
        200,
        json!({"items":[],"next_cursor":null,"watermark":700}),
    )?;
    poll_to_page(&peer, &mut app);
    let rows = app.notices().join("\n");
    assert!(
        rows.contains("new-tail") && !rows.contains("old-seven") && !rows.contains("held-tail")
    );
    Ok(())
}
