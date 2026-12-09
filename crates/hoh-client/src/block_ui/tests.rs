//! Unit tests for block error UI views, candidate-bound evidence resolution, and observed block
//! anchor invariance (M4-T05 S4; App editor preservation is required in S5; self-test, not acceptance).
//!
//! TUI action wiring and the block route into T02's 403 handling remain in S5, so no test here
//! is named `test_012_03*`.

use super::{
    EvidenceRef, block_error_view, block_ui_view, evidence_identity_view, list_evidence,
    resolve_evidence_for_candidate,
};
use crate::artifact::failure_status;
use crate::block_action::{BlockAction, BlockDescriptor, BlockKind};
use crate::block_cache::{
    BlockList, LoadError, PageReader, PageRequest, ReaderError, ReaderErrorKind, RequestId,
};
use crate::client::HostInfo;
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

struct StubReader {
    answers: BTreeMap<RequestId, Result<Vec<u8>, ReaderError>>,
    next: Option<Result<Vec<u8>, ReaderError>>,
}

impl StubReader {
    fn failing(kind: ReaderErrorKind, detail: &str) -> Self {
        Self {
            answers: BTreeMap::new(),
            next: Some(Err(ReaderError {
                kind,
                detail: detail.to_owned(),
            })),
        }
    }
}

impl PageReader for StubReader {
    fn start(&mut self, request: &PageRequest) {
        if let Some(answer) = self.next.clone() {
            self.answers.insert(request.id, answer);
        }
    }

    fn poll(&mut self, id: RequestId) -> Option<Result<Vec<u8>, ReaderError>> {
        self.answers.remove(&id)
    }
}

fn serve_once(response: &'static [u8]) -> R<(tempfile::TempDir, HostInfo, Arc<Mutex<String>>)> {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4-stub-")
        .tempdir()?;
    let sock = dir.path().join("host.sock");
    let listener = UnixListener::bind(&sock)?;
    let seen_req = Arc::new(Mutex::new(String::new()));
    let seen_clone = Arc::clone(&seen_req);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            if let Ok(n) = stream.read(&mut buf)
                && let Ok(mut guard) = seen_clone.lock()
            {
                *guard = String::from_utf8_lossy(&buf[..n]).into_owned();
            }
            let _ = stream.write_all(response);
        }
    });
    let host = HostInfo {
        pid: std::process::id(),
        socket: sock,
        token: "s4-stub-token".to_owned(),
    };
    Ok((dir, host, seen_req))
}

#[test]
fn s4_failure_status_preserves_reason_for_unreadable_and_not_found() {
    let perm_body = br#"{"code":"ARTIFACT_UNREADABLE","message":"ARTIFACT_UNREADABLE","retryable":false,"current_revision":null,"details":{"reason":"permission","artifact_id":"art-1"}}"#;
    let perm = failure_status(503, perm_body, false);
    assert_eq!(perm.status, Some(503));
    assert_eq!(perm.code, "ARTIFACT_UNREADABLE");
    assert_eq!(perm.reason.as_deref(), Some("permission"));
    assert_eq!(perm.kind, ReaderErrorKind::Unreadable);
    assert!(
        perm.detail.contains("permission"),
        "detail missing reason: {}",
        perm.detail
    );

    let missing_body = br#"{"code":"ARTIFACT_NOT_FOUND","message":"ARTIFACT_NOT_FOUND","retryable":false,"current_revision":null,"details":{"reason":"missing_file","artifact_id":"art-2"}}"#;
    let missing = failure_status(404, missing_body, false);
    assert_eq!(missing.reason.as_deref(), Some("missing_file"));
    assert!(missing.detail.contains("missing_file"));

    let busy_body = br#"{"code":"DB_BUSY","message":"the database stayed locked","retryable":true,"current_revision":null,"details":{"reason":"index_rebuilding"}}"#;
    let busy = failure_status(503, busy_body, false);
    assert_eq!(busy.kind, ReaderErrorKind::DbBusy);
    assert_eq!(busy.reason.as_deref(), Some("index_rebuilding"));
    assert!(busy.detail.contains("DB_BUSY"));
}

#[test]
fn s4_block_error_view_shows_404_409_503_permission_and_db_busy_without_pass_or_controls() -> R {
    let cases = [
        (
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND (missing_file)",
            "404 ARTIFACT_NOT_FOUND",
            "missing_file",
            true,
        ),
        (
            ReaderErrorKind::Invalid,
            "HTTP 409 ARTIFACT_INVALID (size_or_hash)",
            "409 ARTIFACT_INVALID",
            "size_or_hash",
            true,
        ),
        (
            ReaderErrorKind::Unreadable,
            "HTTP 503 ARTIFACT_UNREADABLE (permission)",
            "503 ARTIFACT_UNREADABLE",
            "permission",
            true,
        ),
        (
            ReaderErrorKind::DbBusy,
            "HTTP 503 DB_BUSY",
            "503 DB_BUSY",
            "DB_BUSY",
            true,
        ),
    ];

    for (kind, detail, expect_code, expect_reason, expect_retry) in cases {
        let mut list = BlockList::new(StubReader::failing(kind, detail));
        list.upsert(
            BlockDescriptor {
                block_id: "ev-blk-1".to_owned(),
                kind: BlockKind::Evidence,
                run_id: Some("run-1".to_owned()),
                seq: 1,
            },
            64,
        );
        list.apply(BlockAction::Select("ev-blk-1".to_owned()))
            .expect("select");
        list.request_body("ev-blk-1");
        let events = list.poll();
        assert_eq!(events.len(), 1);
        assert!(
            list.state().loaded_body("ev-blk-1").is_none(),
            "failed load must never leave an empty loaded body"
        );

        let view = block_ui_view(&list, "ev-blk-1", Some("cand-c1"));
        let captured = capture_pty(view.as_bytes())?;
        assert_no_leaked_controls(&captured);
        let text = String::from_utf8_lossy(&captured);
        assert!(text.contains("status error"), "{text}");
        assert!(text.contains(expect_code), "missing {expect_code}: {text}");
        assert!(
            text.contains(expect_reason),
            "missing {expect_reason}: {text}"
        );
        assert!(!text.contains("PASS"), "must never emit PASS: {text}");
        assert!(!text.contains("status loaded"), "no empty success: {text}");
        assert!(text.contains("return"), "must offer return: {text}");
        if expect_retry {
            assert!(text.contains("retry"), "must offer retry: {text}");
        }
    }

    // Control injection inside block_id/detail must be stripped cleanly.
    let hostile = block_error_view(
        "blk\x1b]52;c;ZGF0YQ==\x07\x1bP1$r\x1b\\",
        Some("cand\x00\x7f\u{009d}1"),
        &LoadError::Reader(ReaderError {
            kind: ReaderErrorKind::Unreadable,
            detail: "HTTP 503 ARTIFACT_UNREADABLE (permission)\x1b]999;x\x07".to_owned(),
        }),
    );
    let captured = capture_pty(hostile.as_bytes())?;
    assert_no_leaked_controls(&captured);
    let text = String::from_utf8_lossy(&captured);
    assert!(text.contains("503 ARTIFACT_UNREADABLE"), "{text}");
    assert!(text.contains("permission"), "{text}");
    assert!(!text.contains('\u{1b}'));
    Ok(())
}

#[test]
fn s4_evidence_resolver_refuses_c2_swap_for_same_name_c1() -> R {
    // Even if a server ignores the candidate_id query filter and returns C2 with the exact same
    // filename/check_id as C1, the resolver MUST reject it with BindingMismatch.
    let body = concat!(
        r#"{"items":[{"evidence_id":"ev-1","candidate_id":"cand-C2","candidate_state":"FROZEN","#,
        r#""attempt_id":"att-2","check_id":"unit","kind":"test","outcome":"PASS","mode":"product","#,
        r#""created_at":"2026-11-29T00:00:00Z","artifact":{"artifact_id":"art-c2","#,
        r#""sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","#,
        r#""path":".hoh/objects/sha256/bb/bbbb","bytes":12,"mime":"text/plain"},"#,
        r#""diagnostic":"current"}],"next_cursor":null,"watermark":5}"#
    );
    let response = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (_dir, host, seen_req) = serve_once(response)?;
    let expected = EvidenceRef {
        run_id: "run-1".to_owned(),
        evidence_id: "ev-1".to_owned(),
        candidate_id: "cand-C1".to_owned(),
        name: "report.txt".to_owned(),
        artifact_id: "art-c1".to_owned(),
        sha256: "a".repeat(64),
        text: true,
    };

    let err = resolve_evidence_for_candidate(&host, &expected)
        .expect_err("must never swap C1 for same-named C2");
    assert_eq!(err.kind, ReaderErrorKind::BindingMismatch, "{err:?}");

    let req = seen_req.lock().expect("req").clone();
    assert!(
        req.contains("candidate_id=cand-C1"),
        "request must query by candidate_id=cand-C1, got: {req}"
    );

    // Also verify list_evidence maps 503 DB_BUSY cleanly.
    let busy_body = br#"{"code":"DB_BUSY","message":"index rebuilding","retryable":true,"current_revision":null,"details":{"reason":"index_rebuilding"}}"#;
    let busy_resp = Box::leak(
        format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            busy_body.len(),
            String::from_utf8_lossy(busy_body)
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (_dir2, host2, _) = serve_once(busy_resp)?;
    let busy_err = list_evidence(&host2, "run-1", Some("cand-C1"), None, 100, None)
        .expect_err("DB_BUSY expected");
    assert_eq!(busy_err.kind, ReaderErrorKind::DbBusy);
    assert_eq!(busy_err.reason.as_deref(), Some("index_rebuilding"));

    // Historical view labels candidate id and historical state without PASS.
    let stale_body = concat!(
        r#"{"items":[{"evidence_id":"ev-1","candidate_id":"cand-C1","candidate_state":"STALE","#,
        r#""attempt_id":"att-1","check_id":"unit","kind":"test","outcome":"FAIL","mode":"product","#,
        r#""created_at":"2026-11-29T00:00:00Z","artifact":{"artifact_id":"art-c1","#,
        r#""sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","#,
        r#""path":".hoh/objects/sha256/aa/aaaa","bytes":12,"mime":"text/plain"},"#,
        r#""diagnostic":"stale"}],"next_cursor":null,"watermark":5}"#
    );
    let stale_resp = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{stale_body}",
            stale_body.len()
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (_dir3, host3, _) = serve_once(stale_resp)?;
    let resolved = resolve_evidence_for_candidate(&host3, &expected)?;
    assert_eq!(resolved.item.candidate_id, "cand-C1");
    assert!(resolved.historical);
    let header = evidence_identity_view(&resolved);
    assert!(header.contains("cand-C1"), "{header}");
    assert!(header.contains("historical"), "{header}");
    assert!(header.contains("stale"), "{header}");
    assert!(!header.contains("PASS"), "{header}");
    Ok(())
}

#[test]
fn s4_block_handler_preserves_observed_anchor_on_error_retry_and_return() {
    let mut list = BlockList::new(StubReader::failing(
        ReaderErrorKind::Unreadable,
        "HTTP 503 ARTIFACT_UNREADABLE (permission)",
    ));
    list.upsert(
        BlockDescriptor {
            block_id: "blk-1".to_owned(),
            kind: BlockKind::Evidence,
            run_id: Some("run-1".to_owned()),
            seq: 1,
        },
        32,
    );
    list.apply(BlockAction::Select("blk-1".to_owned()))
        .expect("select");
    list.apply(BlockAction::SetGraphemeOffset(5))
        .expect("set offset");
    // This library handler has no editor parameter or App reference. Observe its real block
    // state; App editor text/cursor preservation requires the S5 action wiring and its mutant.
    let before = list.state().anchor().cloned();

    list.apply(BlockAction::Expand).expect("expand");
    assert_eq!(list.state().anchor().cloned(), before);
    list.request_body("blk-1");
    let _ = list.poll();
    let view = block_ui_view(&list, "blk-1", Some("cand-1"));
    assert!(view.contains("503 ARTIFACT_UNREADABLE"), "{view}");
    assert_eq!(list.state().anchor().cloned(), before);
    // Retry and return.
    list.request_body("blk-1");
    let _ = list.poll();
    assert_eq!(list.state().anchor().cloned(), before);
    list.apply(BlockAction::Return).expect("return");
    assert_eq!(list.state().anchor().cloned(), before);
}

// One changed binding per response: neither of the other guards can mask the one under test.
fn isolated_evidence_binding(candidate: &str, artifact: &str, sha: &str) -> R {
    let body = serde_json::json!({
        "items": [{"evidence_id":"ev-1", "candidate_id":candidate, "candidate_state":"FROZEN",
            "attempt_id":"att-1", "check_id":"unit", "kind":"test", "outcome":"PASS", "mode":"product",
            "created_at":"2026-11-29T00:00:00Z", "artifact":{"artifact_id":artifact, "sha256":sha,
            "path":"report.txt", "bytes":12, "mime":"text/plain"}, "diagnostic":"current"}],
        "next_cursor":null, "watermark":5
    }).to_string();
    let response = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (_dir, host, _) = serve_once(response)?;
    let expected = EvidenceRef {
        run_id: "run-1".into(),
        evidence_id: "ev-1".into(),
        candidate_id: "cand-C1".into(),
        name: "report.txt".into(),
        artifact_id: "art-c1".into(),
        sha256: "a".repeat(64),
        text: true,
    };
    let result = resolve_evidence_for_candidate(&host, &expected);
    if candidate == "cand-C1" && artifact == "art-c1" && sha == "a".repeat(64) {
        let resolved = result?;
        assert_eq!(resolved.item.candidate_id, expected.candidate_id);
        assert_eq!(resolved.segment.artifact_id, expected.artifact_id);
        assert_eq!(resolved.segment.sha256, expected.sha256);
    } else {
        let err = result.expect_err("only the changed binding must be rejected");
        assert_eq!(err.kind, ReaderErrorKind::BindingMismatch, "{err:?}");
    }
    Ok(())
}

#[test]
fn s4fix1_r200_candidate_guard_with_identical_artifact_and_hash() -> R {
    isolated_evidence_binding("cand-C1", "art-c1", &"a".repeat(64))?;
    isolated_evidence_binding("cand-C2", "art-c1", &"a".repeat(64))
}

#[test]
fn s4fix1_r201_artifact_guard_with_identical_candidate_and_hash() -> R {
    isolated_evidence_binding("cand-C1", "art-c1", &"a".repeat(64))?;
    isolated_evidence_binding("cand-C1", "wrong-artifact", &"a".repeat(64))
}

#[test]
fn s4fix1_r201_sha256_guard_with_identical_candidate_and_artifact() -> R {
    isolated_evidence_binding("cand-C1", "art-c1", &"a".repeat(64))?;
    isolated_evidence_binding("cand-C1", "art-c1", &"b".repeat(64))
}

#[test]
fn s4fix1_202_db_busy_without_details_shows_exact_host_message() {
    // Exact store_error(PersistError::Busy) response shape (hoh-app/src/host/http.rs).
    let body = br#"{"code":"DB_BUSY","message":"the database stayed locked for the busy timeout; nothing was written","retryable":true,"current_revision":null}"#;
    let error = failure_status(503, body, false);
    assert_eq!(error.kind, ReaderErrorKind::DbBusy);
    let view = block_error_view("block-1", None, &LoadError::Reader(error.reader()));
    assert!(view.contains("503 DB_BUSY"), "{view}");
    assert!(
        view.contains("the database stayed locked for the busy timeout; nothing was written"),
        "{view}"
    );
    assert!(view.contains("retry return"), "{view}");
    assert!(!view.contains("PASS"), "{view}");

    let unsafe_message = br#"{"code":"DB_BUSY","message":"busy\u001b]52;bad\u0007\u0090hidden\nline","retryable":true,"current_revision":null}"#;
    let error = failure_status(503, unsafe_message, false);
    let view = block_error_view("block-1", None, &LoadError::Reader(error.reader()));
    assert!(view.contains("busy"), "{view}");
    assert_no_leaked_controls(view.as_bytes());
    // `assert_no_leaked_controls` lets LF through by design (one per view line), so the injected
    // `\nline` must be caught here: the detail stays one line and the view keeps its five lines
    // (M4T05S4-401).
    assert!(!view.contains("\nline"), "{view}");
    assert_eq!(view.lines().count(), 5, "{view}");
}
