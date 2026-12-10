//! M4-T05 S4 integration and PTY tests for the T05-owned parts of AC-012-03 (REQ-012).
//!
//! Deliberately NOT named `test_012_03*`: S5 must drive the actual TUI block actions, observe the
//! App editor, and connect block 403 errors to M4-T02 S4's connection stale/reconnect handling.
//! Every test here uses an `s4_*` helper name.
//!
//! Self-test against real host routes. Most PTYs transport library-rendered strings; only the
//! osc52 configuration test invokes the client. See docs/m4-t05-s4.md. Not acceptance.
#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_client::HostInfo;
use hoh_client::artifact::{ArtifactPageReader, BodySegment};
use hoh_client::block_action::{BlockAction, BlockDescriptor, BlockKind};
use hoh_client::block_cache::{BlockList, LoadError, LoadEvent, ReaderErrorKind};
use hoh_client::block_export::{ExportError, export_segments, export_status_view, exports_usage};
use hoh_client::block_ui::{
    EvidenceRef, block_error_view, block_ui_view, evidence_identity_view, list_evidence,
    resolve_evidence_for_candidate,
};
use hoh_core::persistence::{
    AcceptanceRow, ArtifactRow, Freeze, Frozen, Recording, RecordingSource,
};
use hoh_core::spawn::Direct;
use hoh_core::verification::{FileRef, Manifest, NamedRef, Outcome, Record, Runner, Status};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROBE_ENV: &str = "HOH_CLIENT_S4_PROBE";
const OSC52_ENV: &str = "HOH_CLIENT_S4_OSC52_PROJECT";

#[test]
#[ignore = "helper process of the WAL self-test of the hosts these tests start"]
fn s4_probe_helper() {
    if std::env::var_os(PROBE_ENV).is_some() {
        std::process::exit(hoh_core::persistence::selftest::probe_main());
    }
}

#[test]
#[ignore = "helper process that runs hoh_client::run inside a real PTY for osc52 refusal"]
fn s4_osc52_pty_helper() {
    if let Some(project) = std::env::var_os(OSC52_ENV) {
        let args = vec![std::ffi::OsString::from("--project"), project];
        let code = hoh_client::run(&args);
        std::process::exit(i32::from(code));
    }
}

struct RestoreMode {
    path: PathBuf,
    mode: u32,
}

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

/// Serves `503 DB_BUSY` on the first artifact Range request, then `206 Partial Content` on retry.
fn start_db_busy_then_ok_stub(body: &'static [u8]) -> R<(tempfile::TempDir, HostInfo, String)> {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4-busy-stub-")
        .tempdir()?;
    let sock = dir.path().join("host.sock");
    let listener = UnixListener::bind(&sock)?;
    let sha = sha256_hex(body);
    let sha_thread = sha.clone();
    std::thread::spawn(move || {
        for attempt in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            if attempt == 0 {
                let err_body = br#"{"code":"DB_BUSY","message":"the database stayed locked for the busy timeout; nothing was written","retryable":true,"current_revision":null}"#;
                let head = format!(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    err_body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(err_body);
            } else {
                let end = body.len() - 1;
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nETag: \"{sha_thread}\"\r\nContent-Range: bytes 0-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        }
    });
    let host = HostInfo {
        pid: std::process::id(),
        socket: sock,
        token: "s4-busy-stub".to_owned(),
    };
    Ok((dir, host, sha))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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

fn assert_no_osc_or_dcs(bytes: &[u8]) {
    assert!(
        !bytes.windows(2).any(|w| w == b"\x1b]"),
        "7-bit OSC sequence found in PTY stream"
    );
    assert!(
        !bytes.windows(2).any(|w| w == b"\x1bP"),
        "7-bit DCS sequence found in PTY stream"
    );
    assert!(!bytes.contains(&0x1B), "ESC byte found in PTY stream");
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                assert!(
                    !valid.contains('\u{009D}'),
                    "8-bit OSC (U+009D) found in PTY stream"
                );
                assert!(
                    !valid.contains('\u{0090}'),
                    "8-bit DCS (U+0090) found in PTY stream"
                );
                break;
            }
            Err(err) => {
                if let Ok(valid) = std::str::from_utf8(&rest[..err.valid_up_to()]) {
                    assert!(
                        !valid.contains('\u{009D}'),
                        "8-bit OSC (U+009D) found in PTY stream"
                    );
                    assert!(
                        !valid.contains('\u{0090}'),
                        "8-bit DCS (U+0090) found in PTY stream"
                    );
                }
                let bad_len = err.error_len().unwrap_or(rest.len() - err.valid_up_to());
                let bad = &rest[err.valid_up_to()..err.valid_up_to() + bad_len];
                assert!(
                    !bad.contains(&0x9D),
                    "raw 8-bit OSC (0x9D) found in PTY stream"
                );
                assert!(
                    !bad.contains(&0x90),
                    "raw 8-bit DCS (0x90) found in PTY stream"
                );
                rest = &rest[err.valid_up_to() + bad_len..];
            }
        }
    }
}

fn runtime() -> R<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

async fn start_when_free(
    config: hoh_app::host::HostConfig,
) -> Result<hoh_app::host::Host, hoh_app::host::StartError> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match hoh_app::host::Host::start(config.clone()).await {
            Err(err) if err.exit_code == 69 && Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

fn host_config(project: &Path, busy_timeout: Duration) -> R<hoh_app::host::HostConfig> {
    let mut config = hoh_app::host::HostConfig::new(project);
    config.port = 0;
    config.store.busy_timeout = busy_timeout;
    config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
        program: std::env::current_exe()?,
        args: [
            "s4_probe_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(std::ffi::OsString::from)
        .to_vec(),
        env: vec![(PROBE_ENV.into(), "1".into())],
        answer_timeout: Duration::from_secs(10),
    });
    Ok(config)
}

fn init_git_project(dir: &Path) -> R {
    let run = |args: &[&str]| -> R {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
        if !out.status.success() {
            return Err(format!(
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        Ok(())
    };
    run(&["init", "-q"])?;
    run(&["config", "user.email", "s4@example.invalid"])?;
    run(&["config", "user.name", "S4 Test"])?;
    std::fs::write(dir.join("fixture.txt"), "s4 fixture\n")?;
    run(&["add", "fixture.txt"])?;
    run(&["commit", "-q", "-m", "init"])?;
    Ok(())
}

fn git_status_porcelain(dir: &Path) -> R<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain=v1", "--untracked-files=all"])
        .output()?;
    assert!(out.status.success());
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn seed_sql(db: &Path, sql: &str) -> R {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sqlite3, sys\n\
             conn = sqlite3.connect(sys.argv[1], timeout=10.0)\n\
             conn.executescript(sys.argv[2])\n\
             conn.commit()\n\
             conn.close()\n",
        ])
        .arg(db)
        .arg(sql)
        .output()?;
    if !out.status.success() {
        return Err(format!("seed_sql failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(())
}

/// One started host with its project directory.
///
/// Field order is drop order (M4T05S4-110): on a panic the host stops first, then its runtime
/// ends, and only then is the project directory removed, so the directory is never deleted from
/// under a running host (which would unlink its database while it still writes).
struct Running {
    host: hoh_app::host::Host,
    runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
}

impl Running {
    fn start(busy_timeout: Duration, git: bool) -> R<Self> {
        let dir = tempfile::Builder::new().prefix("m4t05-s4-").tempdir()?;
        if git {
            init_git_project(dir.path())?;
        }
        let runtime = runtime()?;
        let host = runtime.block_on(start_when_free(host_config(dir.path(), busy_timeout)?))?;
        Ok(Self { host, runtime, dir })
    }

    fn info(&self) -> HostInfo {
        HostInfo {
            pid: std::process::id(),
            socket: self.host.socket.clone(),
            token: self.host.token.clone(),
        }
    }

    fn register(&self, bytes: &[u8]) -> R<(String, String, PathBuf)> {
        let project = self.dir.path();
        let sha = hoh_core::objects::put(project, bytes).map_err(std::io::Error::other)?;
        let rel = hoh_core::objects::relative_path(&sha);
        let id = format!("{sha}:{rel}");
        self.runtime.block_on(
            self.host
                .store()
                .debug_register_artifacts(vec![ArtifactRow {
                    text_kind: sha.clone().text_classification().map(Into::into),
                    sha256: sha.clone(),
                    path: rel.clone(),
                    bytes: bytes.len() as u64,
                    mime: "text/plain".into(),
                    kind: "fixture".into(),
                    name: "object".into(),
                }]),
        )?;
        Ok((id, sha.to_string(), project.join(rel)))
    }

    // `self` by value: the host is consumed by `shutdown`, and what remains of `self` (the
    // runtime, then the directory) drops in field order at the end of this call.
    fn shutdown(self) {
        assert!(self.runtime.block_on(self.host.shutdown()));
    }
}

fn poll_until_event(list: &mut BlockList<ArtifactPageReader>) -> LoadEvent {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let events = list.poll();
        if let Some(first) = events.into_iter().next() {
            return first;
        }
        assert!(Instant::now() < end, "block load did not settle in time");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn s4_block_ui_shows_real_host_404_409_503_permission_and_db_busy_with_retry_and_return() -> R {
    let running = Running::start(Duration::from_millis(200), false)?;
    let host = running.info();

    let (id_404, sha_404, path_404) = running.register(b"missing body text")?;
    let (id_409, sha_409, path_409) = running.register(b"original valid body")?;
    let (id_perm, sha_perm, path_perm) = running.register(b"permission guarded text")?;

    // Corrupt / remove objects on disk to trigger real host error codes.
    std::fs::remove_file(&path_404)?;
    std::fs::write(&path_409, b"TAMPERED_EVIL_BYTES")?;

    let mut list = BlockList::new(ArtifactPageReader::new(host.clone()));
    for (seq, (block_id, art_id, sha, len)) in [
        ("ev-404", id_404, sha_404, b"missing body text".len()),
        ("ev-409", id_409, sha_409, b"original valid body".len()),
        (
            "ev-perm",
            id_perm,
            sha_perm,
            b"permission guarded text".len(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let seq = (seq + 1) as u64;
        list.upsert(
            BlockDescriptor {
                block_id: block_id.to_owned(),
                kind: BlockKind::Evidence,
                run_id: Some("run-s4".to_owned()),
                seq,
            },
            len,
        );
        list.reader_mut().bind(
            block_id,
            seq,
            vec![BodySegment {
                artifact_id: art_id,
                sha256: sha,
                first_offset: 0,
                len: len as u64,
                text: true,
            }],
        );
    }

    // Observe the real BlockList anchor. This library path has no App/editor access (S5).
    list.apply(BlockAction::Select("ev-404".to_owned()))
        .expect("select");
    list.apply(BlockAction::SetGraphemeOffset(3))
        .expect("set offset");
    let anchor_before = list.state().anchor().cloned();

    // 1. 404 ARTIFACT_NOT_FOUND
    list.apply(BlockAction::Expand).expect("expand");
    list.request_body("ev-404");
    match poll_until_event(&mut list) {
        LoadEvent::Failed {
            error: LoadError::Reader(err),
            ..
        } => {
            assert_eq!(err.kind, ReaderErrorKind::NotFound, "{err:?}");
            assert!(err.detail.contains("missing_file"), "{err:?}");
        }
        other => panic!("expected 404 Failed, got {other:?}"),
    }
    assert!(list.state().loaded_body("ev-404").is_none());
    let view_404 = capture_pty(block_ui_view(&list, "ev-404", Some("cand-1")).as_bytes())?;
    assert_no_leaked_controls(&view_404);
    let text_404 = String::from_utf8_lossy(&view_404);
    assert!(text_404.contains("404 ARTIFACT_NOT_FOUND"), "{text_404}");
    assert!(text_404.contains("missing_file"), "{text_404}");
    assert!(!text_404.contains("PASS"), "{text_404}");
    assert!(text_404.contains("retry"), "{text_404}");
    assert!(text_404.contains("return"), "{text_404}");
    list.apply(BlockAction::Return).expect("return");
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    // 2. 409 ARTIFACT_INVALID
    list.request_body("ev-409");
    match poll_until_event(&mut list) {
        LoadEvent::Failed {
            error: LoadError::Reader(err),
            ..
        } => {
            assert_eq!(err.kind, ReaderErrorKind::Invalid, "{err:?}");
        }
        other => panic!("expected 409 Failed, got {other:?}"),
    }
    assert!(list.state().loaded_body("ev-409").is_none());
    let view_409 = capture_pty(block_ui_view(&list, "ev-409", Some("cand-1")).as_bytes())?;
    assert_no_leaked_controls(&view_409);
    let text_409 = String::from_utf8_lossy(&view_409);
    assert!(text_409.contains("409 ARTIFACT_INVALID"), "{text_409}");
    assert!(!text_409.contains("TAMPERED_EVIL_BYTES"), "{text_409}");
    assert!(!text_409.contains("PASS"), "{text_409}");
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    // 3. 503 ARTIFACT_UNREADABLE (permission, from chmod 0o000), then restore + retry succeeds.
    {
        let _restore = RestoreMode {
            path: path_perm.clone(),
            mode: 0o644,
        };
        std::fs::set_permissions(&path_perm, std::fs::Permissions::from_mode(0o000))?;
        list.request_body("ev-perm");
        match poll_until_event(&mut list) {
            LoadEvent::Failed {
                error: LoadError::Reader(err),
                ..
            } => {
                assert_eq!(err.kind, ReaderErrorKind::Unreadable, "{err:?}");
                assert!(err.detail.contains("permission"), "{err:?}");
            }
            other => panic!("expected 503 permission Failed, got {other:?}"),
        }
        assert!(list.state().loaded_body("ev-perm").is_none());
        let view_perm = capture_pty(block_ui_view(&list, "ev-perm", Some("cand-1")).as_bytes())?;
        assert_no_leaked_controls(&view_perm);
        let text_perm = String::from_utf8_lossy(&view_perm);
        assert!(text_perm.contains("503 ARTIFACT_UNREADABLE"), "{text_perm}");
        assert!(text_perm.contains("permission"), "{text_perm}");
        assert!(!text_perm.contains("403"), "{text_perm}");
        assert!(!text_perm.contains("PASS"), "{text_perm}");
        assert!(text_perm.contains("retry"), "{text_perm}");
    }
    // Retry succeeds after permissions are restored.
    list.request_body("ev-perm");
    match poll_until_event(&mut list) {
        LoadEvent::Loaded { block_id, .. } => assert_eq!(block_id, "ev-perm"),
        other => panic!("expected Loaded after retry, got {other:?}"),
    }
    assert_eq!(
        list.state().loaded_body("ev-perm"),
        Some("permission guarded text")
    );
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    // 4a. 503 DB_BUSY from the real host's evidence route while index_ready=0, then retry succeeds.
    let db = running.dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        "INSERT OR IGNORE INTO projects(project_id, repo_path, created_at) \
         VALUES ('p-busy', '/repo', '2026-11-29T00:00:00Z');\n\
         INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) \
         VALUES ('R-busy', 'p-busy', 'RUNNING', 'AUTO', 1, '2026-11-29T00:00:00Z');\n\
         UPDATE ui_index_generations SET active = 0, index_ready = 0;",
    )?;
    let busy_ev = list_evidence(&host, "R-busy", None, None, 100, None)
        .expect_err("real host must return 503 DB_BUSY when index_ready=0");
    assert_eq!(busy_ev.status, Some(503), "{busy_ev:?}");
    assert_eq!(busy_ev.code, "DB_BUSY");
    assert_eq!(busy_ev.kind, ReaderErrorKind::DbBusy);
    assert_eq!(busy_ev.reason.as_deref(), Some("index_rebuilding"));
    let busy_ev_view = capture_pty(
        block_error_view(
            "ev-busy-real",
            Some("cand-1"),
            &LoadError::Reader(hoh_client::block_cache::ReaderError {
                kind: busy_ev.kind,
                detail: busy_ev.detail.clone(),
            }),
        )
        .as_bytes(),
    )?;
    assert_no_leaked_controls(&busy_ev_view);
    let busy_ev_text = String::from_utf8_lossy(&busy_ev_view);
    assert!(busy_ev_text.contains("503 DB_BUSY"), "{busy_ev_text}");
    assert!(busy_ev_text.contains("index_rebuilding"), "{busy_ev_text}");
    assert!(!busy_ev_text.contains("PASS"), "{busy_ev_text}");
    assert!(busy_ev_text.contains("retry"), "{busy_ev_text}");
    // Restore index_ready -> retry succeeds against the real host.
    seed_sql(
        &db,
        "UPDATE ui_index_generations SET index_ready = 1, active = 1 \
         WHERE generation = (SELECT MAX(generation) FROM ui_index_generations);",
    )?;
    let ok_ev = list_evidence(&host, "R-busy", None, None, 100, None)?;
    assert!(ok_ev.items.is_empty());

    // 4b. 503 DB_BUSY on the artifact Range route through BlockList<ArtifactPageReader>, then retry succeeds.
    let (_stub_dir, stub_host, stub_sha) = start_db_busy_then_ok_stub(b"db busy guarded text")?;
    let mut busy_list = BlockList::new(ArtifactPageReader::new(stub_host));
    busy_list.upsert(
        BlockDescriptor {
            block_id: "ev-busy".into(),
            kind: BlockKind::Evidence,
            run_id: Some("run-s4".into()),
            seq: 1,
        },
        b"db busy guarded text".len(),
    );
    busy_list.reader_mut().bind(
        "ev-busy",
        1,
        vec![BodySegment {
            artifact_id: "art-busy".into(),
            sha256: stub_sha,
            first_offset: 0,
            len: b"db busy guarded text".len() as u64,
            text: true,
        }],
    );
    busy_list
        .apply(BlockAction::Select("ev-busy".into()))
        .expect("select");
    busy_list
        .apply(BlockAction::SetGraphemeOffset(4))
        .expect("offset");
    let busy_anchor_before = busy_list.state().anchor().cloned();

    busy_list.request_body("ev-busy");
    match poll_until_event(&mut busy_list) {
        LoadEvent::Failed {
            error: LoadError::Reader(err),
            ..
        } => {
            assert_eq!(err.kind, ReaderErrorKind::DbBusy, "{err:?}");
        }
        other => panic!("expected 503 DB_BUSY Failed, got {other:?}"),
    }
    assert!(busy_list.state().loaded_body("ev-busy").is_none());
    let view_busy = capture_pty(block_ui_view(&busy_list, "ev-busy", Some("cand-1")).as_bytes())?;
    assert_no_leaked_controls(&view_busy);
    let text_busy = String::from_utf8_lossy(&view_busy);
    assert!(text_busy.contains("503 DB_BUSY"), "{text_busy}");
    assert!(!text_busy.contains("PASS"), "{text_busy}");
    assert!(text_busy.contains("retry"), "{text_busy}");
    assert_eq!(busy_list.state().anchor().cloned(), busy_anchor_before);

    busy_list.request_body("ev-busy");
    match poll_until_event(&mut busy_list) {
        LoadEvent::Loaded { block_id, .. } => assert_eq!(block_id, "ev-busy"),
        other => panic!("expected Loaded after DB_BUSY retry, got {other:?}"),
    }
    assert_eq!(
        busy_list.state().loaded_body("ev-busy"),
        Some("db busy guarded text")
    );
    assert_eq!(busy_list.state().anchor().cloned(), busy_anchor_before);
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    running.shutdown();
    Ok(())
}

fn put_artifact(project: &Path, bytes: &[u8], kind: &str, name: &str) -> R<ArtifactRow> {
    let sha = hoh_core::objects::put(project, bytes).map_err(std::io::Error::other)?;
    let path = hoh_core::objects::relative_path(&sha);
    Ok(ArtifactRow {
        text_kind: sha.text_classification().map(Into::into),
        sha256: sha,
        path,
        bytes: bytes.len() as u64,
        mime: "text/plain".into(),
        kind: kind.into(),
        name: name.into(),
    })
}

fn freeze_and_record_evidence(
    running: &Running,
    run_id: &str,
    commit_char: char,
    record_id: &str,
    producer: &str,
    report_bytes: &[u8],
) -> R<(String, String, String, PathBuf)> {
    let project = running.dir.path();
    let spec_obj = put_artifact(project, b"{\"spec\":1}\n", "spec", "docs/spec/index.json")?;
    let env_obj = put_artifact(
        project,
        b"{\"os\":\"linux\"}\n",
        "environment",
        "environment.json",
    )?;
    let plan_obj = put_artifact(
        project,
        b"{\"checks\":{}}\n",
        "test_plan",
        "tests/check-plan.json",
    )?;
    let src_obj = put_artifact(
        project,
        format!("pub fn v() -> char {{ '{commit_char}' }}\n").as_bytes(),
        "source",
        "src/lib.rs",
    )?;
    let cand_export = put_artifact(
        project,
        format!("{{\"commit\":\"{commit_char}\"}}\n").as_bytes(),
        "candidate",
        "candidate.json",
    )?;
    let fref = |o: &ArtifactRow, p: &str| FileRef {
        path: p.to_owned(),
        sha256: o.sha256.to_string(),
    };
    let sealed = Manifest {
        git_commit: commit_char.to_string().repeat(40),
        git_tree: commit_char.to_string().repeat(40),
        spec: fref(&spec_obj, "docs/spec/index.json"),
        environment: fref(&env_obj, "environment.json"),
        test_plan: fref(&plan_obj, "tests/check-plan.json"),
        source_files: vec![fref(&src_obj, "src/lib.rs")],
    }
    .seal();
    let candidate_id = sealed.candidate_id.clone();
    let frozen = running
        .runtime
        .block_on(running.host.store().freeze_candidate(Freeze {
            diff: Default::default(),
            run_id: run_id.to_owned(),
            sealed,
            export: cand_export.clone(),
            inputs: vec![spec_obj.clone(), env_obj.clone(), plan_obj.clone()],
        }))?;
    assert!(matches!(frozen, Frozen::New { .. }), "{frozen:?}");

    // Same filename `report.txt` for both C1 and C2!
    let report_obj = put_artifact(project, report_bytes, "execution", "report.txt")?;
    let stdout_obj = put_artifact(project, b"stdout\n", "stdout", "stdout.log")?;
    let stderr_obj = put_artifact(project, b"stderr\n", "stderr", "stderr.log")?;
    let art_obj = put_artifact(
        project,
        b"{\"status\":\"PASS\"}\n",
        "artifact",
        "test-results.jsonl",
    )?;
    let dir = format!(".hoh/evidence/{candidate_id}/unit/{record_id}");
    let rec = Recording {
        record: Record {
            schema_version: "1.1".into(),
            record_type: "command_execution".into(),
            started: true,
            record_id: record_id.to_owned(),
            check_id: "unit".into(),
            candidate_id: candidate_id.clone(),
            spec_sha256: spec_obj.sha256.to_string(),
            mode: "product".into(),
            command: vec!["bash".into(), "qa.sh".into()],
            cwd: ".".into(),
            started_at: "2026-11-29T10:00:00Z".into(),
            finished_at: "2026-11-29T10:00:05Z".into(),
            duration_seconds: 5.0,
            exit_code: 0,
            timed_out: false,
            stdout: FileRef {
                path: format!("{dir}/stdout.log"),
                sha256: stdout_obj.sha256.to_string(),
            },
            stderr: FileRef {
                path: format!("{dir}/stderr.log"),
                sha256: stderr_obj.sha256.to_string(),
            },
            candidate_manifest: FileRef {
                path: cand_export.path.clone(),
                sha256: cand_export.sha256.to_string(),
            },
            source_unchanged: true,
            environment_sha256: env_obj.sha256.to_string(),
            test_plan_sha256: plan_obj.sha256.to_string(),
            artifacts: vec![NamedRef {
                name: "test-results.jsonl".into(),
                path: format!("{dir}/artifacts/test-results.jsonl"),
                sha256: art_obj.sha256.to_string(),
            }],
            missing_artifacts: Vec::new(),
            producer_attempt_id: producer.to_owned(),
            runner: Runner {
                tool: "hoh".into(),
                euid: 1000,
                boot_id: None,
            },
        },
        record_object: report_obj.clone(),
        objects: vec![stdout_obj, stderr_obj, art_obj],
        outcome: Outcome {
            status: Status::Pass,
            reason: None,
        },
        reasons: Vec::new(),
        tree_before: json!({"head": commit_char.to_string(), "tree": commit_char.to_string()}),
        tree_after: json!({"head": commit_char.to_string(), "tree": commit_char.to_string()}),
        clock: json!({"wall_finished_at": "2026-11-29T10:00:05Z", "monotonic_seconds": 5.0}),
        observations: vec![json!({"test_id": "TEST-001-01", "status": "PASS"})],
        rows: vec![AcceptanceRow {
            ac_id: "AC-001-01".into(),
            spec_id: "s1".into(),
            status: "PASS",
            reason: "fixture".into(),
            failing: Vec::new(),
        }],
        integrity: Vec::new(),
        source: RecordingSource::Run,
    };
    running
        .runtime
        .block_on(running.host.store().record_evidence(rec))?;
    let artifact_id = format!("{}:{}", report_obj.sha256, report_obj.path);
    let disk_path = project.join(&report_obj.path);
    Ok((
        candidate_id,
        artifact_id,
        report_obj.sha256.to_string(),
        disk_path,
    ))
}

#[test]
fn s4_same_name_c1_is_never_swapped_for_c2_on_real_host() -> R {
    let running = Running::start(Duration::from_millis(500), false)?;
    let db = running.dir.path().join(".hoh/state.db");
    let spec_sha = sha256_hex(b"{\"spec\":1}\n");
    // Seed run, spec, AC, QA task, and attempt so freeze_candidate & record_evidence run through
    // the real production Store APIs.
    seed_sql(
        &db,
        &format!(
            "INSERT OR IGNORE INTO projects(project_id, repo_path, created_at) \
             VALUES ('p1', '/repo', '2026-11-29T00:00:00Z');\n\
             INSERT INTO specs(spec_id, project_id, sha256, revision) \
             VALUES ('s1', 'p1', '{spec_sha}', 1);\n\
             INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) \
             VALUES ('R-s4', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-29T00:00:00Z');\n\
             INSERT INTO requirements(requirement_id, spec_id, title, required_release) \
             VALUES ('REQ-001', 's1', 'one', 1);\n\
             INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) \
             VALUES ('AC-001-01', 'REQ-001', 's1', 'body', 'unit');\n\
             INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) \
             VALUES ('Q-s4', 'R-s4', 's1', 'RUNNING', 'qa', 1);\n\
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) \
             VALUES ('Q-s4/att-1', 'Q-s4', 'RUNNING', 1, 1, 1);"
        ),
    )?;

    let c1_bytes = b"C1_HISTORICAL_REPORT_ALPHA";
    let c2_bytes = b"C2_CURRENT_REPORT_BETA_NEW";
    let (c1_id, c1_art_id, c1_sha, c1_path) =
        freeze_and_record_evidence(&running, "R-s4", 'a', "ev-c1", "Q-s4/att-1", c1_bytes)?;
    let (c2_id, c2_art_id, c2_sha, _c2_path) =
        freeze_and_record_evidence(&running, "R-s4", 'b', "ev-c2", "Q-s4/att-1", c2_bytes)?;
    assert_ne!(c1_id, c2_id);

    let host = running.info();
    let c1_ref = EvidenceRef {
        run_id: "R-s4".into(),
        evidence_id: "ev-c1".into(),
        candidate_id: c1_id.clone(),
        name: "report.txt".into(),
        artifact_id: c1_art_id,
        sha256: c1_sha,
        text: true,
    };
    let c2_ref = EvidenceRef {
        run_id: "R-s4".into(),
        evidence_id: "ev-c2".into(),
        candidate_id: c2_id.clone(),
        name: "report.txt".into(),
        artifact_id: c2_art_id,
        sha256: c2_sha,
        text: true,
    };

    // Resolve C1 and C2 via real GET /v1/runs/R-s4/evidence?candidate_id=...
    let resolved_c1 = resolve_evidence_for_candidate(&host, &c1_ref)?;
    assert_eq!(resolved_c1.item.candidate_id, c1_id);
    assert!(resolved_c1.historical, "superseded C1 must be historical");
    let hdr_c1 = evidence_identity_view(&resolved_c1);
    assert!(hdr_c1.contains(&c1_id), "{hdr_c1}");
    assert!(hdr_c1.contains("historical"), "{hdr_c1}");
    assert!(!hdr_c1.contains("PASS"), "{hdr_c1}");

    let resolved_c2 = resolve_evidence_for_candidate(&host, &c2_ref)?;
    assert_eq!(resolved_c2.item.candidate_id, c2_id);
    assert!(!resolved_c2.historical, "latest C2 is current");

    // Load both through BlockList<ArtifactPageReader>: C1 gets C1's bytes, NEVER C2's!
    let mut list = BlockList::new(ArtifactPageReader::new(host.clone()));
    list.upsert(
        BlockDescriptor {
            block_id: "blk-c1".into(),
            kind: BlockKind::Evidence,
            run_id: Some("R-s4".into()),
            seq: 1,
        },
        c1_bytes.len(),
    );
    list.reader_mut()
        .bind("blk-c1", 1, vec![resolved_c1.segment.clone()]);
    list.request_body("blk-c1");
    assert!(matches!(
        poll_until_event(&mut list),
        LoadEvent::Loaded { .. }
    ));
    assert_eq!(
        list.state().loaded_body("blk-c1"),
        Some(std::str::from_utf8(c1_bytes)?)
    );

    list.upsert(
        BlockDescriptor {
            block_id: "blk-c2".into(),
            kind: BlockKind::Evidence,
            run_id: Some("R-s4".into()),
            seq: 2,
        },
        c2_bytes.len(),
    );
    list.reader_mut()
        .bind("blk-c2", 2, vec![resolved_c2.segment.clone()]);
    list.request_body("blk-c2");
    assert!(matches!(
        poll_until_event(&mut list),
        LoadEvent::Loaded { .. }
    ));
    assert_eq!(
        list.state().loaded_body("blk-c2"),
        Some(std::str::from_utf8(c2_bytes)?)
    );

    // Delete C1's object file on disk while same-named C2 is still healthy:
    // re-opening C1 MUST show 404 ARTIFACT_NOT_FOUND for C1 and NEVER swap in C2!
    std::fs::remove_file(&c1_path)?;
    list.upsert(
        BlockDescriptor {
            block_id: "blk-c1-missing".into(),
            kind: BlockKind::Evidence,
            run_id: Some("R-s4".into()),
            seq: 3,
        },
        c1_bytes.len(),
    );
    let re_c1 = resolve_evidence_for_candidate(&host, &c1_ref)?;
    assert_eq!(re_c1.item.candidate_id, c1_id);
    list.reader_mut()
        .bind("blk-c1-missing", 3, vec![re_c1.segment]);
    list.request_body("blk-c1-missing");
    match poll_until_event(&mut list) {
        LoadEvent::Failed {
            error: LoadError::Reader(err),
            ..
        } => {
            assert_eq!(err.kind, ReaderErrorKind::NotFound, "{err:?}");
        }
        other => panic!("C1 with missing object must fail 404, never swap C2: {other:?}"),
    }
    assert!(list.state().loaded_body("blk-c1-missing").is_none());
    let view = block_ui_view(&list, "blk-c1-missing", Some(&c1_id));
    assert!(view.contains("404 ARTIFACT_NOT_FOUND"), "{view}");
    assert!(view.contains(&c1_id), "{view}");
    assert!(!view.contains("C2_CURRENT_REPORT_BETA_NEW"), "{view}");
    assert!(!view.contains("PASS"), "{view}");

    running.shutdown();
    Ok(())
}

#[test]
fn s4_export_65kib_over_real_host_unwritable_dir_and_removed_ignore_rule() -> R {
    let running = Running::start(Duration::from_millis(500), true)?;
    let project = running.dir.path();
    let host = running.info();

    // Build a 65 KiB UTF-8 public text split into 2 sealed segments (33 KiB + 32 KiB).
    let prefix = "S4_PUBLIC_65KIB_中文头_";
    let suffix = "_S4_PUBLIC_65KIB_中文尾\n";
    let total = 65 * 1024;
    let mut full = String::with_capacity(total);
    full.push_str(prefix);
    let body_need = total - prefix.len() - suffix.len();
    let line = "streamed public block line 0123456789abcdef\n";
    while full.len() + line.len() <= prefix.len() + body_need {
        full.push_str(line);
    }
    while full.len() < prefix.len() + body_need {
        full.push('k');
    }
    full.push_str(suffix);
    assert_eq!(full.len(), total);

    // Split inside a multi-byte character boundary? Split at a valid byte index; export_segments
    // uses Utf8PageDecoder so even mid-codepoint splits decode cleanly!
    let split = 33 * 1024;
    let part1 = &full.as_bytes()[..split];
    let part2 = &full.as_bytes()[split..];
    let (id1, sha1, _) = running.register(part1)?;
    let (id2, sha2, _) = running.register(part2)?;
    let segments = vec![
        BodySegment {
            artifact_id: id1,
            sha256: sha1,
            first_offset: 0,
            len: part1.len() as u64,
            text: true,
        },
        BodySegment {
            artifact_id: id2,
            sha256: sha2,
            first_offset: part1.len() as u64,
            len: part2.len() as u64,
            text: true,
        },
    ];

    // Observe the actual block anchor; App draft/cursor proof requires S5 action wiring.
    let mut list = BlockList::new(ArtifactPageReader::new(host.clone()));
    list.upsert(
        BlockDescriptor {
            block_id: "pub-65k".into(),
            kind: BlockKind::Message,
            run_id: Some("run-s4".into()),
            seq: 1,
        },
        total,
    );
    list.apply(BlockAction::Select("pub-65k".into()))
        .expect("select");
    list.apply(BlockAction::SetGraphemeOffset(12))
        .expect("set offset");
    let anchor_before = list.state().anchor().cloned();

    // 1. Successful 65 KiB streamed export from real host segments -> `.hoh/exports/<sha256>.txt`.
    let expected_sha = sha256_hex(full.as_bytes());
    let receipt = export_segments(project, &host, Direct::shared(), "file", &segments)?;
    assert_eq!(receipt.sha256, expected_sha);
    assert_eq!(receipt.bytes, total as u64);
    assert_eq!(
        receipt.path,
        project
            .join(".hoh/exports")
            .join(format!("{expected_sha}.txt"))
    );
    assert_eq!(std::fs::read(&receipt.path)?, full.as_bytes());
    assert_eq!(exports_usage(project)?.file_count, 1);
    assert!(git_status_porcelain(project)?.is_empty());
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    // 2. Unwritable exports directory fails with no success message. The 0o500 mode does not bind
    //    root (M4T05S4-110, LOW7-R-106): under euid 0 this clause is skipped with that reason.
    let exports_dir = project.join(".hoh/exports");
    let exports_dir_skipped_as_root = rustix::process::geteuid().is_root();
    if exports_dir_skipped_as_root {
        eprintln!("skipped (M4T05S4-110: a 0o500 exports directory still admits root): euid is 0");
    } else {
        let _restore = RestoreMode {
            path: exports_dir.clone(),
            mode: 0o700,
        };
        std::fs::set_permissions(&exports_dir, std::fs::Permissions::from_mode(0o500))?;
        let ro_res = export_segments(project, &host, Direct::shared(), "file", &segments);
        assert!(matches!(ro_res, Err(ExportError::Io { .. })), "{ro_res:?}");
        let view = export_status_view(&ro_res);
        assert!(view.contains("status error"), "{view}");
        assert!(view.contains(&exports_dir.display().to_string()), "{view}");
        assert!(view.contains("Permission denied"), "{view}");
        assert!(!view.contains("copied to file"), "{view}");
        assert!(!view.contains("PASS"), "{view}");
    }
    let _ = exports_dir_skipped_as_root;
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    // 3. Remove the exports ignore rule -> export is refused and leaves no untracked file.
    std::fs::remove_file(&receipt.path)?;
    std::fs::remove_dir(&exports_dir)?;
    std::fs::write(
        project.join(".hoh/.gitignore"),
        "*\n!exports\n!exports/**\n",
    )?;
    let ign_res = export_segments(project, &host, Direct::shared(), "file", &segments);
    assert!(
        matches!(ign_res, Err(ExportError::IgnoreRuleMissing { .. })),
        "{ign_res:?}"
    );
    assert_eq!(std::fs::read_dir(&exports_dir)?.count(), 0);
    let status = git_status_porcelain(project)?;
    assert!(!status.contains(".hoh/exports"), "{status}");
    assert_eq!(list.state().anchor().cloned(), anchor_before);

    running.shutdown();
    Ok(())
}

/// A child this test started: waited for with a bound, and stopped by its own handle when the
/// test fails or the bound passes (never by name; M4T05S4-110).
struct ChildOnLeash {
    child: std::process::Child,
    bound: Duration,
}

impl ChildOnLeash {
    /// The child's exit status once it has exited, or an error naming the bound and the pid.
    fn wait_within(&mut self) -> R<std::process::ExitStatus> {
        let end = Instant::now() + self.bound;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= end {
                return Err(format!(
                    "child pid {} did not exit within {:?}",
                    self.child.id(),
                    self.bound
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for ChildOnLeash {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let pid = self.child.id();
            let _ = self.child.kill();
            let _ = self.child.wait();
            eprintln!("stopped child pid {pid} on drop");
        }
    }
}

#[test]
fn s4_hoh_pty_refuses_osc52_config_with_zero_osc_or_dcs() -> R {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4-osc-pty-")
        .tempdir()?;
    std::fs::create_dir_all(dir.path().join(".hoh"))?;
    std::fs::write(
        dir.path().join(".hoh/config.toml"),
        "config_version = \"1.0\"\n\n[ui]\nclipboard = \"osc52\"\n",
    )?;

    // Config loader refuses osc52 as an invalid value of ui.clipboard (not unknown key).
    let cfg_err = hoh_core::config::load(dir.path()).expect_err("osc52 must be refused");
    assert_eq!(cfg_err.key.as_deref(), Some("ui.clipboard"), "{cfg_err}");
    assert!(
        !cfg_err.message.contains("unknown key"),
        "must not be unknown key: {cfg_err}"
    );
    assert!(cfg_err.message.contains("osc52"), "{cfg_err}");

    // Run real hoh_client::run in a real PTY: exit code 78, zero OSC/DCS bytes!
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave_in = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )?;
    let mut termios = tcgetattr(&slave_in)?;
    termios.make_raw();
    tcsetattr(&slave_in, OptionalActions::Now, &termios)?;
    let slave_out = slave_in.try_clone()?;
    let slave_err = slave_in.try_clone()?;

    let child = Command::new(std::env::current_exe()?)
        .args([
            "s4_osc52_pty_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(OSC52_ENV, dir.path())
        .stdin(Stdio::from(std::fs::File::from(slave_in)))
        .stdout(Stdio::from(std::fs::File::from(slave_out)))
        .stderr(Stdio::from(std::fs::File::from(slave_err)))
        .spawn()?;
    let mut child = ChildOnLeash {
        child,
        bound: Duration::from_secs(60),
    };

    let mut master = std::fs::File::from(master);
    let mut captured = Vec::new();
    let mut buf = [0u8; 4096];
    let reader = std::thread::spawn(move || {
        loop {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => captured.extend_from_slice(&buf[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        captured
    });

    let status = child.wait_within()?;
    let captured = reader.join().expect("pty reader");
    assert_eq!(
        status.code(),
        Some(78),
        "osc52 config must exit 78, output: {}",
        String::from_utf8_lossy(&captured)
    );
    assert_no_osc_or_dcs(&captured);
    let text = String::from_utf8_lossy(&captured);
    assert!(text.contains("ui.clipboard"), "{text}");
    assert!(text.contains("osc52"), "{text}");
    Ok(())
}
