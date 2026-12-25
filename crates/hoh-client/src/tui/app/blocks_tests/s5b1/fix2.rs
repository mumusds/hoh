//! M4-T05 S5b fix 2: CR-060's text classification, test summary and historical binding (review findings S5B12-R-100,
//! R-101, R-102). Payloads are the producer's own rows (`ArtifactRow::json`); the evidence query is the client's own
//! `GET /v1/runs/{run_id}/evidence` (`listEvidence`) against a scripted host socket (fixture, no product host). No TEST
//! id in the original fix 2 names (NAMES ruling). CR-063 also exercises TEST-012-02 through this socket.
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use crate::tui::app::blocks::{Blocks, run_job};
use hoh_core::persistence::{ArtifactRow, TextKind};
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};

/// What a binary object starts with: readable bytes, then a NUL.
const BINARY: &[u8] = b"VISIBLE_MARKER\x00rest\n";

/// The producer's row of an object of `bytes` registered as `text_kind` (None: a row from before the field).
fn row(kind: &str, name: &str, bytes: &[u8], text_kind: Option<TextKind>) -> serde_json::Value {
    use sha2::Digest as _;
    let sha: String = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ArtifactRow {
        sha256: sha.as_str().into(),
        path: format!(".hoh/objects/sha256/{}/{sha}", &sha[..2]),
        bytes: bytes.len() as u64,
        // Never what decides: a text type on a binary row, a binary type on a text one.
        mime: if text_kind == Some(TextKind::Text) {
            "application/octet-stream".into()
        } else {
            "text/plain; charset=utf-8".into()
        },
        kind: kind.into(),
        name: name.into(),
        text_kind,
    }
    .json()
}

fn id_of(row: &serde_json::Value) -> String {
    row["artifact_id"].as_str().expect("artifact_id").to_owned()
}

fn check_payload(
    evidence: &str,
    outcome: &str,
    observations: serde_json::Value,
    artifacts: serde_json::Value,
) -> serde_json::Value {
    json!({"evidence_id": evidence, "record_id": evidence, "attempt_id": "A-rev", "check_id": "unit",
        "candidate_id": "C1", "kind": "check", "outcome": outcome, "observations": observations,
        "artifacts": artifacts})
}

#[test]
fn s5b12_fix2_r100_only_text_kind_text_is_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut seq = 5;
    let mut other = row("stdout", "stdout.log", BINARY, None);
    other["text_kind"] = json!("utf-16");
    let mut empty = row("stdout", "stdout.log", BINARY, None);
    empty["text_kind"] = json!("");
    for (what, stored) in [
        (
            "binary",
            row("stdout", "stdout.log", BINARY, Some(TextKind::Binary)),
        ),
        ("missing", row("stdout", "stdout.log", BINARY, None)),
        ("another value", other),
        ("an empty value", empty),
    ] {
        fake.put(&id_of(&stored), Ok(BINARY.to_vec()));
        let evidence = format!("E{seq}");
        event(
            &mut app,
            seq,
            "evidence.recorded",
            check_payload(&evidence, "FAIL", json!([]), json!([stored])),
        );
        blocks.push((format!("stdout {what}"), format!("entity:test:{evidence}")));
        let mut diff = stored.clone();
        diff["kind"] = json!("candidate_diff");
        diff["name"] = json!("candidate.diff");
        let candidate = format!("C{seq}");
        event(
            &mut app,
            seq + 1,
            "candidate.frozen",
            json!({"candidate_id": candidate, "diff_base": "b0",
                "diff_stats": {"files_changed": 1, "insertions": 0, "deletions": 0}, "artifacts": [diff]}),
        );
        blocks.push((format!("diff {what}"), format!("entity:diff:{candidate}")));
        seq += 2;
    }
    for (what, id) in &blocks {
        open_block(&mut app, id);
        let rows = app.blocks.rows(id, room());
        let shown = rows.join("\n");
        assert!(
            !shown.contains("VISIBLE_MARKER"),
            "{what}: its bytes are shown:\n{shown}"
        );
        assert!(
            rows.iter().any(|r| r.contains("action download")),
            "{what}: the metadata and the download action:\n{shown}"
        );
        assert_eq!(app.blocks.loaded_body(id), None, "{what}");
        // No copy of it as plain text either.
        app.key(key(KeyCode::Char('y')));
    }
    assert!(
        fake.reads.lock().expect("fake").is_empty(),
        "no byte of them is read: {:?}",
        fake.reads.lock().expect("fake")
    );
    // The one value that is text is read, whatever its MIME type says.
    let text = row("stdout", "stdout.log", OUT.as_bytes(), Some(TextKind::Text));
    fake.put(&id_of(&text), Ok(OUT.as_bytes().to_vec()));
    event(
        &mut app,
        seq,
        "evidence.recorded",
        check_payload("E-text", "PASS", json!([]), json!([text])),
    );
    open_block(&mut app, "entity:test:E-text");
    assert_eq!(app.blocks.loaded_body("entity:test:E-text"), Some(OUT));
}

#[test]
fn s5b12_fix2_r100_a_nul_in_a_body_declared_text_shows_none_of_its_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    // Small: the whole body is one read. Large: its last window has the NUL, its first has none.
    let small = row("stdout", "stdout.log", BINARY, Some(TextKind::Text));
    fake.put(&id_of(&small), Ok(BINARY.to_vec()));
    let mut big = vec![b'a'; MAX_CACHED_BODY_BYTES + 100];
    big.extend_from_slice(BINARY);
    let large = row("stdout", "stdout.log", &big, Some(TextKind::Text));
    fake.put(&id_of(&large), Ok(big));
    for (seq, evidence, stored) in [(5, "E1", small), (6, "E2", large)] {
        event(
            &mut app,
            seq,
            "evidence.recorded",
            check_payload(evidence, "PASS", json!([]), json!([stored])),
        );
    }
    open_block(&mut app, "entity:test:E2");
    assert!(
        app.blocks.loaded_body("entity:test:E2").is_some(),
        "its first window is text"
    );
    assert!(app.blocks.jump(true));
    app.poll_blocks();
    for id in ["entity:test:E1", "entity:test:E2"] {
        if id == "entity:test:E1" {
            open_block(&mut app, id);
        }
        let shown = app.blocks.rows(id, room()).join("\n");
        assert!(
            !shown.contains("VISIBLE_MARKER"),
            "{id}: raw bytes:\n{shown}"
        );
        assert!(
            shown.contains("error 422 ARTIFACT_NOT_TEXT") && shown.contains("NUL"),
            "{id}: why nothing is shown:\n{shown}"
        );
    }
}

#[test]
fn s5b12_fix2_r100_a_nul_in_an_earlier_segment_of_a_focus_block_is_refused() {
    // The part before a Focus block's frontier, read through its Run's event page: declared text, yet it has a NUL.
    let part = json!({"seq": 4, "run_id": "R", "kind": "public.tool_started", "payload": {
        "block_id": "t1", "first_offset": 0, "refs": [{"artifact_id": "artifact-sha256-x", "sha256": "x",
            "bytes": BINARY.len(), "mime": "text/plain; charset=utf-8", "text_kind": "text"}]}});
    let read = |end: u64| {
        crate::tui::app::blocks::earlier_with(
            &mut |_, _| Ok(json!({"watermark": 9, "items": [part.clone()]})),
            &mut |_, _, first, last| Ok(BINARY[first as usize..=last as usize].to_vec()),
            Some("R"),
            9,
            "t1",
            0..end,
            None,
        )
    };
    assert_eq!(
        read(14).as_deref(),
        Ok(&BINARY[..14]),
        "the page before the NUL is text"
    );
    let refused = read(BINARY.len() as u64).expect_err("a page with a NUL is not text");
    assert_eq!(refused.kind, ReaderErrorKind::NotText);
    assert!(
        refused.detail.contains("NUL byte at body offset 14"),
        "{}",
        refused.detail
    );
}

/// `n` observations `<prefix>-01..`, the last one FAIL, the others PASS.
fn observed(prefix: &str, n: usize) -> serde_json::Value {
    json!(
        (1..=n)
            .map(|i| json!({"test_id": format!("{prefix}-{i:02}"),
                "status": if i == n { "FAIL" } else { "PASS" }, "detail": "x"}))
            .collect::<Vec<_>>()
    )
}

/// The text of `id`'s own folded row.
fn folded_row(app: &App, id: &str) -> String {
    app.body_blocks(false)
        .into_iter()
        .find_map(|b| match b {
            BodyBlock::Owned { id: owner, text } if owner == id => Some(text),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{id}: a row"))
}

#[test]
fn s5b12_fix2_r101_the_test_row_counts_its_observations_and_names_the_failing_ones_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    event(
        &mut app,
        5,
        "evidence.recorded",
        check_payload("E1", "FAIL", observed("TEST-777", 21), json!([])),
    );
    let folded = folded_row(&app, "entity:test:E1");
    for want in ["FAIL 1", "PASS 20", "TEST-777-21"] {
        assert!(folded.contains(want), "{want} is missing: {folded}");
    }
    let named: Vec<&str> = folded
        .split_whitespace()
        .filter(|w| w.starts_with("TEST-777-"))
        .collect();
    assert_eq!(
        named.first(),
        Some(&"TEST-777-21"),
        "the failing one first: {folded}"
    );
    assert!(
        folded.ends_with(&format!(" +{}", 21 - named.len())),
        "and how many are not named: {folded}"
    );
    // Expanded, every observation is there, the 21st too.
    open_block(&mut app, "entity:test:E1");
    let rows = app.blocks.rows("entity:test:E1", room());
    for i in 1..=21 {
        let id = format!("TEST-777-{i:02}");
        let status = if i == 21 { "FAIL" } else { "PASS" };
        assert!(
            rows.iter().any(|r| r.contains(&format!("{id} {status}"))),
            "{id} is not reachable:\n{}",
            rows.join("\n")
        );
    }
    // Of more than four statuses the first two and the last are named, the others counted together: none is dropped.
    let statuses = [
        "PASS", "FAIL", "BLOCKED", "DEGRADED", "NOT_RUN", "SKIPPED", "NOT_RUN", "PASS", "FAIL",
        "PASS",
    ];
    let many: Vec<_> = statuses
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"test_id": format!("TEST-778-{i:02}"), "status": s}))
        .collect();
    event(
        &mut app,
        6,
        "evidence.recorded",
        check_payload("E2", "FAIL", json!(many), json!([])),
    );
    let folded = folded_row(&app, "entity:test:E2");
    assert!(
        folded.contains("FAIL 2 BLOCKED 1 其余 4 PASS 3"),
        "every observation is counted: {folded}"
    );
}

#[test]
fn s5b12_fix2_r101_the_test_row_keeps_its_width_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    for history in [false, true] {
        let (mut app, _) = workspace(dir.path());
        let long = "TEST-甲".repeat(200);
        let payload = check_payload(
            "E1",
            "FAIL",
            json!([{"test_id": long, "status": "FAIL"}, {"test_id": "TEST-1-01", "status": long},
                {"test_id": "TEST-1-02", "status": "PASS"}, {"status": "PASS"}, {"test_id": 7}]),
            json!([]),
        );
        let event = json!({"seq": 5, "project_id": "p1", "run_id": "R", "kind": "evidence.recorded",
            "payload": payload});
        if history {
            app.history_page(std::slice::from_ref(&event));
        } else {
            app.event(&event);
        }
        let folded = folded_row(&app, "entity:test:E1");
        let summary = folded
            .split_once("FAIL")
            .map(|(_, rest)| rest)
            .expect("the outcome");
        assert!(
            crate::tui::tests::expected_width(summary) <= 96,
            "history={history}: {} cells: {folded}",
            crate::tui::tests::expected_width(summary)
        );
        assert!(
            folded.contains("FAIL 1") && folded.contains("PASS 2"),
            "history={history}: {folded}"
        );
    }
}

#[test]
fn s5b12_fix2_r101_every_observation_is_reachable_inside_the_ledger() {
    let mut blocks = Blocks::new(Arc::new(Fake::default()));
    let bounds = |blocks: &Blocks, what: &str| {
        let held = blocks.held();
        assert!(
            held.ledger <= MAX_CACHED_BODY_BYTES && held.bytes <= held.ledger,
            "{what}: {held:?}"
        );
    };
    // Forty checks of 3,000 tests each: far more observation text than the ledger holds at once.
    let name = "TEST-777-crate::module::a_rather_long_test_name_of_a_real_suite";
    let mut events = Vec::new();
    for seq in 1..=40 {
        let event = json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "evidence.recorded",
            "payload": check_payload(&format!("E{seq}"), "FAIL", observed(name, 3_000), json!([]))});
        blocks.observe("p", Some("R"), seq, "evidence.recorded", &event["payload"]);
        bounds(&blocks, "observed");
        events.push(event);
    }
    for seq in [1, 20, 40, 1] {
        let id = format!("entity:test:E{seq}");
        blocks.select(&id);
        blocks.open();
        // Lines that had to leave are read again from the check's own event.
        for job in blocks.take_jobs() {
            let Job::Resolve { tag, need } = job else {
                panic!("only a read: {job:?}");
            };
            let source = Events(events.clone());
            let result = super::super::super::blocks::resolve_with(&source, &tag, &need)
                .expect("the event is read through the block's source");
            blocks.done(JobDone::Resolved { tag, result });
        }
        blocks.poll();
        bounds(&blocks, "opened");
        let shown = blocks.rows(&id, room()).join("\n");
        for i in [1, 20, 21, 1_500, 3_000] {
            assert!(
                shown.contains(&format!("{name}-{i:02} ")),
                "{id}: observation {i} is not reachable"
            );
        }
    }
}

/// A source of exact event reads only.
#[derive(Debug)]
struct Events(Vec<serde_json::Value>);

impl SegmentFetch for Events {
    fn range(&self, _: &BodySegment, _: u64, _: u64) -> Result<Vec<u8>, ReaderError> {
        Err(failure(ReaderErrorKind::NotFound, "no object"))
    }

    fn replay(
        &self,
        run_id: Option<&str>,
        seqs: &[u64],
        take: &mut dyn FnMut(&serde_json::Value) -> Result<(), ReaderError>,
    ) -> Result<(), ReaderError> {
        for seq in seqs {
            let event = self
                .0
                .iter()
                .find(|e| e["seq"].as_u64() == Some(*seq) && e["run_id"].as_str() == run_id)
                .ok_or_else(|| failure(ReaderErrorKind::NotFound, "no such event"))?;
            take(event)?;
        }
        Ok(())
    }
}

/// A host socket that answers the evidence query with `items`, or with `status` and an error body.
struct EvidenceHost {
    dir: tempfile::TempDir,
    asked: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EvidenceHost {
    fn start(items: Option<serde_json::Value>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let listener = UnixListener::bind(dir.path().join("h.sock")).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (log, ended) = (asked.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !ended.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => answer(stream, items.as_ref(), &log),
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Self {
            dir,
            asked,
            stop,
            thread: Some(thread),
        }
    }

    fn info(&self) -> crate::client::HostInfo {
        crate::client::HostInfo {
            pid: std::process::id(),
            socket: self.dir.path().join("h.sock"),
            token: "fixture".to_owned(),
        }
    }
}

impl Drop for EvidenceHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn answer(mut stream: UnixStream, items: Option<&serde_json::Value>, log: &Mutex<Vec<String>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split_whitespace().nth(1).unwrap_or_default();
    log.lock().expect("log").push(path.to_owned());
    if path == "/v1/artifacts/record" {
        let _ = write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nETag: \"{RECORD_SHA}\"\r\nContent-Range: bytes 0-5/6\r\nContent-Length: 6\r\nConnection: close\r\n\r\nRECORD"
        );
        return;
    }
    // The route's own `candidate_id` filter.
    let asked = path
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("candidate_id="));
    let items = items.and_then(serde_json::Value::as_array).map(|all| {
        let of = |i: &&serde_json::Value| asked.is_none_or(|c| i["candidate_id"] == c);
        all.iter().filter(of).collect::<Vec<_>>()
    });
    let (status, body) = match items {
        Some(items) if path.starts_with("/v1/runs/R/evidence?") => (
            "200 OK",
            json!({"items": items, "watermark": 9, "next_cursor": null}),
        ),
        _ => (
            "503 Service Unavailable",
            json!({"code": "DB_BUSY", "message": "busy", "details": {"reason": "index_rebuilding"}}),
        ),
    };
    let body = body.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The check's execution record, which its event and its evidence row both name.
fn execution() -> serde_json::Value {
    let bytes = br#"{"record":"execution"}"#;
    row("execution", "execution.json", bytes, Some(TextKind::Text))
}

/// The evidence query's row of `evidence`: the real binding.
fn item(evidence: &str, candidate: &str, kind: &str) -> serde_json::Value {
    let record = execution();
    json!({"evidence_id": evidence, "candidate_id": candidate, "candidate_state": "FROZEN", "attempt_id": "A-rev",
        "check_id": "unit", "kind": kind, "outcome": "PASS", "mode": "product",
        "created_at": "2026-12-01T00:00:00Z", "diagnostic": "current",
        "artifact": {"artifact_id": record["artifact_id"], "sha256": record["sha256"], "path": "execution.json",
            "bytes": record["bytes"], "mime": record["mime"], "text_kind": record["text_kind"]}})
}

/// Answers `blocks`' jobs through the product's own job runner at `host`; how many there were.
fn run_at(blocks: &mut Blocks, host: &EvidenceHost) -> usize {
    let jobs = blocks.take_jobs();
    let n = jobs.len();
    for job in jobs {
        let done = run_job(job, &host.info(), None, hoh_core::spawn::Direct::shared());
        blocks.done(done);
        assert_eq!(blocks.search_check(), Ok(()));
    }
    n
}

/// A check's event from before CR-060 named its candidate (and, with `kind` false, its kind).
fn historical(kind: bool) -> (Blocks, serde_json::Value) {
    let mut payload = check_payload(
        "E1",
        "PASS",
        json!([{"test_id": "TEST-901-01", "status": "PASS"}]),
        json!([
            execution(),
            row("stdout", "stdout.log", OUT.as_bytes(), Some(TextKind::Text))
        ]),
    );
    let fields = payload.as_object_mut().expect("payload");
    fields.remove("candidate_id");
    if !kind {
        fields.remove("kind");
    }
    let fake = Arc::new(Fake::default());
    fake.put(
        &id_of(&payload["artifacts"][1]),
        Ok(OUT.as_bytes().to_vec()),
    );
    let mut blocks = Blocks::new(fake);
    blocks.observe("p", Some("R"), 5, "evidence.recorded", &payload);
    (blocks, payload)
}

#[test]
fn s5b12_fix2_r102_a_historical_check_takes_its_binding_from_the_evidence_query() {
    let host = EvidenceHost::start(Some(json!([
        item("E0", "C8", "check"),
        item("E1", "C9", "check")
    ])));
    // The test block of an event that names its kind but not its candidate.
    let (mut blocks, payload) = historical(true);
    let test = "entity:test:E1";
    blocks.select(test);
    blocks.open();
    assert_eq!(run_at(&mut blocks, &host), 1, "opening it asks the binding");
    assert!(
        host.asked
            .lock()
            .expect("log")
            .iter()
            .all(|p| p.starts_with("/v1/runs/R/evidence?")),
        "listEvidence only: {:?}",
        host.asked.lock().expect("log")
    );
    blocks.poll();
    let shown = blocks.rows(test, room()).join("\n");
    assert!(
        shown.contains("candidate C9") && !shown.contains("未知"),
        "the real candidate:\n{shown}"
    );
    assert_eq!(
        blocks.loaded_body(test),
        Some(OUT),
        "its body is still its stdout.log"
    );
    // The evidence block of an event that names neither.
    let (mut blocks, _) = historical(false);
    let evidence = "event:p:5:0";
    assert!(!blocks.knows(test), "never guessed to be a check");
    blocks.select(evidence);
    blocks.open();
    assert_eq!(run_at(&mut blocks, &host), 1);
    let shown = blocks.rows(evidence, room()).join("\n");
    assert!(
        shown.contains("candidate C9") && shown.contains("kind check") && !shown.contains("未知"),
        "the real candidate and kind:\n{shown}"
    );
    // An answer for a version replaced meanwhile is not applied.
    let (mut blocks, _) = historical(true);
    blocks.select(test);
    blocks.open();
    let jobs = blocks.take_jobs();
    assert_eq!(jobs.len(), 1);
    let mut newer = payload.clone();
    newer["candidate_id"] = json!("C10");
    blocks.observe("p", Some("R"), 6, "evidence.recorded", &newer);
    for job in jobs {
        blocks.done(run_job(
            job,
            &host.info(),
            None,
            hoh_core::spawn::Direct::shared(),
        ));
    }
    let shown = blocks.rows(test, room()).join("\n");
    assert!(
        shown.contains("candidate C10") && !shown.contains("C9"),
        "the old version's answer is applied:\n{shown}"
    );
    // Nor to a newer version that names no candidate either: that one asks for itself.
    let (mut blocks, payload) = historical(true);
    blocks.select(test);
    blocks.open();
    let old = blocks.take_jobs();
    assert_eq!(old.len(), 1);
    blocks.observe("p", Some("R"), 6, "evidence.recorded", &payload);
    for job in old {
        let done = run_job(job, &host.info(), None, hoh_core::spawn::Direct::shared());
        blocks.done(done);
    }
    let shown = blocks.rows(test, room()).join("\n");
    assert!(
        shown.contains("candidate 未知") && !shown.contains("C9"),
        "the old version's answer is applied:\n{shown}"
    );
    blocks.open();
    assert_eq!(run_at(&mut blocks, &host), 1, "the new version's own query");
    assert!(
        blocks
            .rows(test, room())
            .join("\n")
            .contains("candidate C9")
    );
}

#[test]
fn s5b12_fix2_r102_a_failed_evidence_query_leaves_the_binding_explicitly_unknown() {
    // The query fails, the evidence is not among its rows, its row is of another kind.
    for (what, items, code) in [
        ("503", None, "503 DB_BUSY"),
        ("no row", Some(json!([])), "404 ARTIFACT_NOT_FOUND"),
        (
            "another kind",
            Some(json!([item("E1", "C9", "attempt")])),
            "BINDING_MISMATCH",
        ),
    ] {
        let host = EvidenceHost::start(items);
        let (mut blocks, _) = historical(true);
        let test = "entity:test:E1";
        blocks.select(test);
        blocks.open();
        assert_eq!(
            run_at(&mut blocks, &host),
            1,
            "{what}: opening it asks the binding"
        );
        blocks.poll();
        let shown = blocks.rows(test, room()).join("\n");
        assert!(
            shown.contains("candidate 未知") && shown.contains(code) && !shown.contains("C9"),
            "{what}:\n{shown}"
        );
        if what == "another kind" {
            continue;
        }
        let (mut blocks, _) = historical(false);
        let evidence = "event:p:5:0";
        blocks.select(evidence);
        blocks.open();
        assert_eq!(run_at(&mut blocks, &host), 1);
        let shown = blocks.rows(evidence, room()).join("\n");
        assert!(
            shown.contains("candidate 未知") && shown.contains("kind 未知") && shown.contains(code),
            "{what}:\n{shown}"
        );
        // Asked again on the next Enter.
        blocks.open();
        assert_eq!(run_at(&mut blocks, &host), 1, "{what}: retried");
    }
}

const RECORD_SHA: &str = "1092e2e43a486c0a247743940abb3210d77c912476ac72e4c854ae4f13383125";

/// Run the production Range reader synchronously so the socket log is complete at the assertion.
#[derive(Debug)]
struct EvidenceRange(crate::client::HostInfo);

impl SegmentFetch for EvidenceRange {
    fn immediate(&self) -> bool {
        true
    }

    fn range(&self, segment: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        crate::artifact::get_range(&self.0, &segment.artifact_id, &segment.sha256, start, end)
            .map_err(|failure| failure.reader())
    }
}

#[test]
fn test_012_02_evidence_ref_text_by_registered_kind_not_mime() {
    // One failure must not hide a different misclassification in another row.
    let mut failures = Vec::new();
    for (case, kind, mime, text) in [
        (
            "octets",
            Some(json!("text")),
            "application/octet-stream",
            true,
        ),
        ("binary", Some(json!("binary")), "text/plain", false),
        ("missing", None, "text/plain", false),
        ("identity", Some(json!("text")), "text/plain", true),
        ("null", Some(json!(null)), "application/json", false),
        ("unknown", Some(json!("other")), "text/plain", false),
    ] {
        let mut entry = item("E1", "C1", "check");
        entry["artifact"] = json!({"artifact_id":"record","sha256":RECORD_SHA,
            "path":"execution.json","bytes":6,"mime":mime});
        if let Some(kind) = kind {
            entry["artifact"]["text_kind"] = kind;
        }
        let host = EvidenceHost::start(Some(json!([entry])));
        let mut blocks = Blocks::new(Arc::new(EvidenceRange(host.info())));
        blocks.observe(
            "p",
            Some("R"),
            5,
            "evidence.recorded",
            &json!({"evidence_id":"E1","artifacts":[{"artifact_id":"record","sha256":RECORD_SHA}]}),
        );
        let id = "event:p:5:0";
        blocks.select(id);
        blocks.open();
        assert_eq!(run_at(&mut blocks, &host), 1);
        blocks.poll();
        let log = host.asked.lock().expect("request log");
        assert!(log.iter().any(|p| p.starts_with("/v1/runs/R/evidence?")));
        let reads: Vec<_> = log
            .iter()
            .filter(|p| p.starts_with("/v1/artifacts/"))
            .map(String::as_str)
            .collect();
        let rows = blocks.rows(id, room());
        let has = |line: &str| rows.iter().filter(|r| r.trim() == line).count() == 1;
        let identity =
            has("artifact record") && has(&format!("sha256 {RECORD_SHA}")) && has("bytes 6");
        let body = blocks.loaded_body(id);
        let view = if text {
            reads == ["/v1/artifacts/record"] && body == Some("RECORD") && !has("action download")
        } else {
            reads.is_empty()
                && body.is_none()
                && has(&format!("media {mime}"))
                && has("action download")
                && !rows.iter().any(|r| r.contains("RECORD"))
        };
        if !identity || !view {
            failures.push(format!("{case}: expected text={text}, identity={identity}, reads={reads:?}, body={body:?}, rows={rows:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
