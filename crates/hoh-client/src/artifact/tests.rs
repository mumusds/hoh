//! AC-012-02 unit coverage that is not the integration row: transport errors, the binary PTY
//! view, Content-Range negatives and per-segment checks (REQ-012).
//! `test_012_02_range_assembly_search_cursor_and_binary_pty` lives in
//! `crates/hoh-client/tests/artifact_012.rs` because TEST-012-02 is bound to
//! check_id=integration. Self-test, not acceptance.

use super::{
    BinaryDownload, binary_download_view, get_range, io_failure_kind, search_all, search_page,
};
use crate::block_cache::ReaderErrorKind;
use crate::client::HostInfo;
use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(debug_assertions)]
use super::{ArtifactPageReader, BodySegment};
#[cfg(debug_assertions)]
use crate::block_action::{BlockDescriptor, BlockKind};
#[cfg(debug_assertions)]
use crate::block_cache::{BlockList, LoadEvent, PageReader};
#[cfg(debug_assertions)]
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MARKER: &[u8] = b"\x1b]9999;HOH_M4T05_B_MARKER\x07";

fn occurrences(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return Vec::new();
    }
    hay.windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(index, _)| index)
        .collect()
}

#[cfg(debug_assertions)]
fn binary_fixture() -> Vec<u8> {
    let mut body = b"prefix".to_vec();
    body.push(0);
    body.push(0xFF);
    body.extend_from_slice(MARKER);
    body.extend_from_slice(&[0x80, 0xBF]);
    body.extend_from_slice(b"suffix");
    body
}

fn capture_pty(payload: &[u8]) -> R<Vec<u8>> {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut termios = tcgetattr(&slave)?;
    termios.make_raw();
    tcsetattr(&slave, OptionalActions::Now, &termios)?;
    let mut slave = std::fs::File::from(slave);
    slave.write_all(payload)?;
    slave.flush()?;
    drop(slave);
    let mut master = std::fs::File::from(master);
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    Ok(out)
}

#[cfg(debug_assertions)]
fn runtime() -> R<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

#[cfg(debug_assertions)]
struct Running {
    dir: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    host: hoh_app::host::Host,
}

#[cfg(debug_assertions)]
impl Running {
    fn start() -> R<Self> {
        let dir = tempfile::Builder::new().prefix("m4t05-s3-").tempdir()?;
        let runtime = runtime()?;
        let host = runtime.block_on(crate::client::tests::start_when_free(
            crate::client::tests::config(dir.path())?,
        ))?;
        Ok(Self { dir, runtime, host })
    }

    fn info(&self) -> HostInfo {
        HostInfo {
            pid: std::process::id(),
            socket: self.host.socket.clone(),
            token: self.host.token.clone(),
        }
    }

    fn register(&self, bytes: &[u8]) -> R<(String, String)> {
        let project = self.dir.path();
        let sha = hoh_core::objects::put(project, bytes).map_err(std::io::Error::other)?;
        let path = hoh_core::objects::relative_path(&sha);
        let id = format!("{sha}:{path}");
        self.runtime
            .block_on(self.host.store().debug_register_artifacts(vec![
                hoh_core::persistence::ArtifactRow {
                    sha256: sha.clone(),
                    path,
                    bytes: bytes.len() as u64,
                    mime: "application/octet-stream".into(),
                    kind: "fixture".into(),
                    name: "object".into(),
                },
            ]))?;
        Ok((id, sha.to_string()))
    }

    fn shutdown(self) {
        assert!(self.runtime.block_on(self.host.shutdown()));
    }
}

#[cfg(debug_assertions)]
fn descriptor(id: &str, seq: u64) -> BlockDescriptor {
    BlockDescriptor {
        block_id: id.to_owned(),
        kind: BlockKind::Evidence,
        run_id: Some("run-s3".to_owned()),
        seq,
    }
}

#[cfg(debug_assertions)]
fn wait_events(list: &mut BlockList<ArtifactPageReader>) -> Vec<LoadEvent> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let events = list.poll();
        if !events.is_empty() {
            return events;
        }
        assert!(Instant::now() < end, "the page reader did not answer");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn io_reset_is_transport_and_a_timeout_is_not() {
    assert_eq!(
        io_failure_kind(&std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset"
        )),
        ReaderErrorKind::Transport
    );
    assert_eq!(
        io_failure_kind(&std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "refused"
        )),
        ReaderErrorKind::Transport
    );
    assert_eq!(
        io_failure_kind(&std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "early eof"
        )),
        ReaderErrorKind::Transport
    );
    assert_eq!(
        io_failure_kind(&std::io::Error::new(std::io::ErrorKind::TimedOut, "slow")),
        ReaderErrorKind::Timeout
    );
    assert_ne!(
        io_failure_kind(&std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset"
        )),
        ReaderErrorKind::Unreadable
    );
}

#[test]
fn a_closed_socket_and_a_missing_socket_are_transport() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s3-transport-")
        .tempdir()?;
    let missing = HostInfo {
        pid: 1,
        socket: dir.path().join("missing.sock"),
        token: "token".to_owned(),
    };
    let missed = get_range(&missing, "absent", &"ab".repeat(32), 0, 0).expect_err("missing socket");
    assert_eq!(missed.kind, ReaderErrorKind::Transport);
    assert_ne!(missed.kind, ReaderErrorKind::Unreadable);
    assert_ne!(missed.kind, ReaderErrorKind::Timeout);

    let path = dir.path().join("closed.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    let server = std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            drop(stream);
        }
    });
    let host = HostInfo {
        pid: 1,
        socket: path,
        token: "token".to_owned(),
    };
    let closed = get_range(&host, "absent", &"ab".repeat(32), 0, 0).expect_err("closed socket");
    assert_eq!(closed.kind, ReaderErrorKind::Transport, "{closed:?}");
    assert_ne!(closed.kind, ReaderErrorKind::Timeout);
    assert_ne!(closed.kind, ReaderErrorKind::Unreadable);
    let _ = server.join();
    Ok(())
}

/// LF (0x0A) is the only C0 byte the view emits on purpose: each metadata field is one line.
/// The view does not emit CR, ESC, BEL, NUL, DEL or any C1 byte. Raw mode does not translate
/// LF, so any other control byte in the capture is a leak from a field (M5a BEL, M5c NUL).
fn assert_no_leaked_controls(captured: &[u8]) {
    for (index, byte) in captured.iter().copied().enumerate() {
        let c0 = byte <= 0x1F && byte != b'\n';
        let del = byte == 0x7F;
        let c1 = (0x80..=0x9F).contains(&byte);
        assert!(
            !c0 && !del && !c1,
            "captured byte {byte:#04x} at {index} is a C0 (other than LF), DEL or C1 control"
        );
    }
}

#[test]
fn binary_download_view_keeps_control_bytes_out_of_a_pty() -> R {
    let sha = "ab".repeat(32);
    let meta = BinaryDownload {
        artifact_id: format!("id-\0{}\x7f", String::from_utf8_lossy(MARKER)),
        sha256: sha.clone(),
        bytes: 42,
        media_type: "application/octet-stream\u{009b}".to_owned(),
    };
    let view = binary_download_view(&meta);
    assert!(view.contains("action download"));
    assert!(view.contains("bytes 42\n"));
    assert!(!view.as_bytes().contains(&0x1b));
    assert_eq!(occurrences(view.as_bytes(), MARKER).len(), 0);
    let captured = capture_pty(view.as_bytes())?;
    assert_eq!(occurrences(&captured, MARKER).len(), 0);
    assert_no_leaked_controls(&captured);
    let text = String::from_utf8_lossy(&captured);
    assert!(
        text.contains("artifact id-]9999;HOH_M4T05_B_MARKER\n"),
        "{text}"
    );
    assert!(text.contains(&format!("sha256 {sha}\n")), "{text}");
    assert!(text.contains("bytes 42\n"), "{text}");
    assert!(
        text.contains("media application/octet-stream\n"),
        "media type missing from PTY capture: {text}"
    );
    assert!(text.contains("action download\n"), "{text}");
    let raw = capture_pty(MARKER)?;
    assert_eq!(
        occurrences(&raw, MARKER).len(),
        1,
        "the pty capture must see a raw marker"
    );
    Ok(())
}

/// One scripted HTTP/1.1 answer on a Unix socket. `Content-Length` is the body length, so the
/// client does not wait out its read timeout. Drop sets a flag and joins; it does not connect,
/// so it cannot consume a scripted response.
struct ScriptedHost {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScriptedHost {
    fn start(responses: Vec<Vec<u8>>) -> R<Self> {
        let dir = tempfile::Builder::new()
            .prefix("m4t05-s3fix1-stub-")
            .tempdir()?;
        let path = dir.path().join("api.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut left = std::collections::VecDeque::from(responses);
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        loop {
                            match stream.read(&mut tmp) {
                                Ok(0) => break,
                                Ok(n) => {
                                    buf.extend_from_slice(&tmp[..n]);
                                    if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        if let Some(response) = left.pop_front() {
                            let _ = stream.write_all(&response);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            _dir: dir,
            path,
            stop,
            thread: Some(thread),
        })
    }

    fn host(&self) -> HostInfo {
        HostInfo {
            pid: 1,
            socket: self.path.clone(),
            token: "token".to_owned(),
        }
    }
}

impl Drop for ScriptedHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn http_response(status: u16, reason: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn sha64() -> String {
    "ab".repeat(32)
}

fn range_206(sha: &str, content_range: Option<&str>, body: &[u8]) -> Vec<u8> {
    let etag = format!("\"{sha}\"");
    let mut headers = vec![("ETag", etag.as_str())];
    if let Some(content_range) = content_range {
        headers.push(("Content-Range", content_range));
    }
    http_response(206, "Partial Content", &headers, body)
}

/// `bytes 0-3/3` matches the asked range and the body length, but end is not before the total.
/// The header total is part of the range: a 3-byte object ends at index 2.
#[test]
fn content_range_end_must_be_before_total_length() -> R {
    let sha = sha64();
    let stub = ScriptedHost::start(vec![range_206(&sha, Some("bytes 0-3/3"), b"abcd")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3)
        .expect_err("Content-Range end is not before the total length");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("not before total length"), "{err:?}");
    Ok(())
}

#[test]
fn content_range_rejects_a_mismatched_start() -> R {
    let sha = sha64();
    // Asked 0-3 (4 bytes). The header starts at 1 and its total is still valid, so only the
    // start/end check refuses it (M3).
    let stub = ScriptedHost::start(vec![range_206(&sha, Some("bytes 1-4/100"), b"abcd")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3).expect_err("mismatched start");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("Content-Range"), "{err:?}");
    Ok(())
}

#[test]
fn content_range_rejects_a_mismatched_end() -> R {
    let sha = sha64();
    let stub = ScriptedHost::start(vec![range_206(&sha, Some("bytes 0-5/100"), b"abcd")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3).expect_err("mismatched end");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("Content-Range"), "{err:?}");
    Ok(())
}

#[test]
fn content_range_rejects_a_missing_header() -> R {
    let sha = sha64();
    let stub = ScriptedHost::start(vec![range_206(&sha, None, b"abcd")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3).expect_err("missing Content-Range");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("without Content-Range"), "{err:?}");
    Ok(())
}

#[test]
fn content_range_rejects_a_short_body() -> R {
    let sha = sha64();
    let stub = ScriptedHost::start(vec![range_206(&sha, Some("bytes 0-3/100"), b"ab")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3).expect_err("short body");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("206 body is"), "{err:?}");
    Ok(())
}

#[test]
fn content_range_rejects_a_non_206() -> R {
    let sha = sha64();
    let stub = ScriptedHost::start(vec![http_response(200, "OK", &[], b"abcd")])?;
    let err = get_range(&stub.host(), "obj", &sha, 0, 3).expect_err("status 200");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("HTTP 200"), "{err:?}");
    Ok(())
}

#[test]
fn search_all_rejects_a_one_step_repeated_cursor() -> R {
    let page = |offset: u64| {
        let json = format!(
            r#"{{"items":[{{"byte_offset":{offset},"length":1,"context":"a"}}],"next_cursor":"same"}}"#
        );
        http_response(200, "OK", &[], json.as_bytes())
    };
    let stub = ScriptedHost::start(vec![page(1), page(2)])?;
    let err = search_all(&stub.host(), "obj", "q", 1).expect_err("repeated cursor");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("cursor"), "{err:?}");
    Ok(())
}

fn search_items(offsets: &[u64], cursor: Option<&str>) -> Vec<u8> {
    let items = offsets
        .iter()
        .map(|offset| format!(r#"{{"byte_offset":{offset},"length":1,"context":"a"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let next = match cursor {
        Some(cursor) => format!("\"{cursor}\""),
        None => "null".to_owned(),
    };
    let json = format!(r#"{{"items":[{items}],"next_cursor":{next}}}"#);
    http_response(200, "OK", &[], json.as_bytes())
}

/// Offsets increase inside one page. A later page may still go backwards.
#[test]
fn search_all_requires_offsets_to_increase_across_pages() -> R {
    let stub = ScriptedHost::start(vec![
        search_items(&[50], Some("c1")),
        search_items(&[40], None),
    ])?;
    let err = search_all(&stub.host(), "obj", "q", 1).expect_err("offset went backwards");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(
        err.detail.contains("increase") || err.detail.contains("offset"),
        "{err:?}"
    );
    Ok(())
}

/// A → B → A is not a one-step self loop. Three scripted pages only: a fourth request would be
/// a transport error, which must not be what catches the cycle.
#[test]
fn search_all_rejects_a_cursor_seen_two_pages_ago() -> R {
    let stub = ScriptedHost::start(vec![
        search_items(&[1], Some("c1")),
        search_items(&[2], Some("c2")),
        search_items(&[3], Some("c1")),
    ])?;
    let err = search_all(&stub.host(), "obj", "q", 1).expect_err("cursor cycled");
    assert_ne!(err.kind, ReaderErrorKind::Transport, "{err:?}");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("cursor"), "{err:?}");
    Ok(())
}

/// OpenAPI `ArtifactSearchPage.items` maxItems is 100.
#[test]
fn search_page_rejects_more_than_100_items() -> R {
    let offsets: Vec<u64> = (0..101).collect();
    let stub = ScriptedHost::start(vec![search_items(&offsets, None)])?;
    let err = search_page(&stub.host(), "obj", "q", 100, None).expect_err("101 items");
    assert_eq!(err.kind, ReaderErrorKind::UnexpectedResponse, "{err:?}");
    assert!(err.detail.contains("100"), "{err:?}");
    Ok(())
}

#[cfg(debug_assertions)]
#[test]
fn a_page_across_segments_checks_each_etag_and_refuses_binary_from_classification() -> R {
    let running = Running::start()?;
    let host = running.info();
    let left = b"abcdefgh";
    let right = b"ijklmnop";
    let (left_id, left_sha) = running.register(left)?;
    let (right_id, right_sha) = running.register(right)?;
    let binary = binary_fixture();
    let (binary_id, binary_sha) = running.register(&binary)?;

    let mut reader = ArtifactPageReader::new(host.clone());
    reader.bind(
        "block",
        1,
        vec![
            BodySegment {
                artifact_id: left_id.clone(),
                sha256: left_sha.clone(),
                first_offset: 0,
                len: left.len() as u64,
                text: true,
            },
            BodySegment {
                artifact_id: right_id,
                sha256: right_sha.clone(),
                first_offset: left.len() as u64,
                len: right.len() as u64,
                text: true,
            },
        ],
    );
    let mut list = BlockList::new(reader);
    assert!(matches!(
        list.upsert(descriptor("block", 1), left.len() + right.len()),
        crate::block_cache::UpsertOutcome::Inserted { .. }
    ));
    list.request_body("block");
    let events = wait_events(&mut list);
    match &events[..] {
        [LoadEvent::Loaded { block_id, .. }] => assert_eq!(block_id, "block"),
        other => panic!("expected one loaded body, got {other:?}"),
    }
    assert_eq!(
        list.state().body("block").and_then(|body| body.as_loaded()),
        Some("abcdefghijklmnop")
    );

    let mut mismatch = ArtifactPageReader::new(host.clone());
    mismatch.bind(
        "bad",
        1,
        vec![BodySegment {
            artifact_id: left_id,
            sha256: "0".repeat(64),
            first_offset: 0,
            len: left.len() as u64,
            text: true,
        }],
    );
    mismatch.start(&crate::block_cache::PageRequest {
        id: 1,
        block_id: "bad".to_owned(),
        seq: 1,
        offset: 0,
        len: left.len(),
    });
    let end = Instant::now() + Duration::from_secs(10);
    let answer = loop {
        if let Some(answer) = mismatch.poll(1) {
            break answer;
        }
        assert!(Instant::now() < end, "etag check did not answer");
        std::thread::sleep(Duration::from_millis(10));
    };
    match answer {
        Err(err) => assert_eq!(err.kind, ReaderErrorKind::BindingMismatch, "{err:?}"),
        Ok(bytes) => panic!("a wrong etag returned bytes {bytes:?}"),
    }

    let mut binary_reader = ArtifactPageReader::new(host.clone());
    binary_reader.bind(
        "bin",
        2,
        vec![
            BodySegment {
                artifact_id: "text-side".to_owned(),
                sha256: left_sha,
                first_offset: 0,
                len: 4,
                text: true,
            },
            BodySegment {
                artifact_id: binary_id.clone(),
                sha256: binary_sha.clone(),
                first_offset: 4,
                len: binary.len() as u64,
                text: false,
            },
        ],
    );
    binary_reader.start(&crate::block_cache::PageRequest {
        id: 7,
        block_id: "bin".to_owned(),
        seq: 2,
        offset: 2,
        len: 4,
    });
    let end = Instant::now() + Duration::from_secs(10);
    let answer = loop {
        if let Some(answer) = binary_reader.poll(7) {
            break answer;
        }
        assert!(Instant::now() < end, "binary classification did not answer");
        std::thread::sleep(Duration::from_millis(10));
    };
    match answer {
        Err(err) => {
            assert_eq!(err.kind, ReaderErrorKind::NotText, "{err:?}");
            assert!(
                !err.detail
                    .as_bytes()
                    .windows(MARKER.len())
                    .any(|w| w == MARKER)
            );
            assert!(err.detail.contains("no 422") || err.detail.contains("classification"));
        }
        Ok(bytes) => panic!("binary bytes were returned: {bytes:?}"),
    }

    let served = get_range(&host, &binary_id, &binary_sha, 0, binary.len() as u64 - 1)?;
    assert_eq!(served, binary);
    let search = search_page(&host, &binary_id, "prefix", 1, None).expect_err("422");
    assert_eq!(
        (search.status, search.code.as_str()),
        (Some(422), "ARTIFACT_NOT_TEXT")
    );
    running.shutdown();
    Ok(())
}
