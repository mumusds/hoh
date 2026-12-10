//! REQ-064 slice 4: production object/log lifecycle, isolated fixtures and explicit fault seams.
// The approved TEST-064-03 component uses debug-only writer/clock/fault fixtures; release measurement is separate.
#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use std::io::Write;
type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn test_064_03_log_rotation_bounds() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.log");
    let evidence = dir.path().join("attempt.stderr.log");
    std::fs::write(&evidence, b"evidence stays byte exact")?;
    let segment = 8 * 1024 * 1024;
    let mut writer = hoh_app::host::log::RotatingLog::open(&path, segment, 5)?;
    for n in 0..3u8 {
        writer.write_all(&vec![n; segment as usize])?;
    }
    // Keep the AC's exact 6 x 8 MiB + 1 bytes, but make one write cross a segment boundary.
    let mut straddling = vec![3; segment as usize];
    straddling.extend(vec![4; segment as usize / 2]);
    writer.write_all(&straddling)?;
    writer.write_all(&vec![4; segment as usize / 2])?;
    writer.write_all(&vec![5; segment as usize])?;
    writer.write_all(b"x")?;
    writer.flush()?;
    assert_eq!(
        std::fs::metadata(&path)?.len(),
        1,
        "split at the byte boundary"
    );
    assert_eq!(std::fs::read(&path)?, b"x");
    for n in 1..=4 {
        let bytes = std::fs::read(dir.path().join(format!("host.log.{n}")))?;
        assert_eq!(bytes.len() as u64, segment);
        assert!(bytes.iter().all(|b| *b == 6 - n));
    }
    assert!(!dir.path().join("host.log.5").exists());
    assert_eq!(std::fs::read(&evidence)?, b"evidence stays byte exact");
    drop(writer);
    let mut reopened = hoh_app::host::log::RotatingLog::open(&path, segment, 5)?;
    reopened.write_all(b"y")?;
    assert_eq!(std::fs::read(&path)?, b"xy");
    Ok(())
}

async fn host(
    project: &std::path::Path,
) -> Result<hoh_app::host::Host, Box<dyn std::error::Error>> {
    let config = host_config(project);
    start(config).await
}

fn host_config(project: &std::path::Path) -> hoh_app::host::HostConfig {
    let mut config = hoh_app::host::HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![hoh_core::persistence::selftest::PROBE_ARG.into()],
        env: vec![],
        answer_timeout: std::time::Duration::from_secs(10),
    });
    config
}

async fn seed_roots(
    host: &hoh_app::host::Host,
    project: &std::path::Path,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    // External-connection setup is confined to this integration test, as in tests/host.rs. The production
    // library's debug root helper consumes these identities but cannot create an unadmitted attempt.
    let script = r#"
import sqlite3,sys
c=sqlite3.connect(sys.argv[1], timeout=10)
c.execute('PRAGMA foreign_keys=ON')
c.execute("INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('gc-spec',?,?,1)", (sys.argv[2], '0'*64))
c.execute("INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('gc-run',?,'gc-spec','RUNNING','AUTO','2026-01-01T00:00:00Z')", (sys.argv[2],))
c.execute("INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('gc-task','gc-run','gc-spec','RUNNING','developer',0)")
c.execute("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('gc-session','codex','reviewer','fixture','{}')")
c.execute("INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision) VALUES('gc-attempt','gc-task','gc-session','RUNNING',1,1,0)")
c.execute("INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('gc-ended','gc-task','SETTLED',1,1,0)")
c.commit()
"#;
    let output = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(project.join(".hoh/state.db"))
        .arg(&host.project_id)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(host.store().debug_seed_object_roots().await?)
}

async fn get(
    host: &hoh_app::host::Host,
    id: &str,
    headers: &str,
) -> Result<(u16, String, Vec<u8>), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::UnixStream::connect(&host.socket).await?;
    // IDs include project-relative paths; encode slashes so the route consumes one path parameter.
    let id = id
        .replace('%', "%25")
        .replace('/', "%2F")
        .replace(':', "%3A");
    socket.write_all(format!("GET /v1/artifacts/{id} HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {}\r\nConnection: close\r\n{headers}\r\n", host.token).as_bytes()).await?;
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        socket.read_to_end(&mut bytes),
    )
    .await??;
    let split = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("HTTP headers")?;
    let head = String::from_utf8(bytes[..split].to_vec())?;
    let code = head
        .split_whitespace()
        .nth(1)
        .ok_or("HTTP status")?
        .parse()?;
    Ok((code, head, bytes[split + 4..].to_vec()))
}

#[tokio::test]
async fn test_064_03_not_found_reasons() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let (status, _, bytes) = get(&host, "unknown", "").await?;
    let body: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, 404);
    assert_eq!(body["code"], "ARTIFACT_NOT_FOUND");
    assert_eq!(body["details"]["reason"], "unknown_id");
    let missing = register(&host, dir.path(), b"missing file reason").await?;
    std::fs::remove_file(hoh_core::objects::object_path(dir.path(), &missing[..64])?)?;
    let (status, _, bytes) = get(&host, &missing, "").await?;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes)?["details"]["reason"],
        "missing_file"
    );
    let collected = register(&host, dir.path(), b"collected reason").await?;
    aged(dir.path(), &collected)?;
    host.store().collect_objects(dir.path(), GRACE).await?;
    let (status, _, bytes) = get(&host, &collected, "").await?;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes)?["details"]["reason"],
        "collected"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[test]
fn host_log_pipe_child() -> R {
    let Some(path) = std::env::var_os("HOH_S4_LOG_CHILD") else {
        return Ok(());
    };
    let log = hoh_app::host::log::StderrLog::start(&std::path::PathBuf::from(path), 1 << 20, 3)?;
    for n in 0..4u8 {
        let bytes = vec![n; 1 << 20];
        std::io::stderr().write_all(&bytes)?;
    }
    std::io::stderr().write_all(b"tail")?;
    log.finish()?;
    Ok(())
}

#[test]
fn test_064_03_log_rotation_pipe_drains() -> R {
    let dir = tempfile::tempdir()?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "host_log_pipe_child", "--nocapture"])
        .env("HOH_S4_LOG_CHILD", dir.path().join("host.log"))
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read(dir.path().join("host.log"))?, b"tail");
    assert_eq!(
        std::fs::read(dir.path().join("host.log.1"))?,
        vec![3; 1 << 20]
    );
    assert_eq!(
        std::fs::read(dir.path().join("host.log.2"))?,
        vec![2; 1 << 20]
    );
    assert!(!dir.path().join("host.log.3").exists());
    Ok(())
}

#[test]
fn test_064_03_log_rotation_reconfigured() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.log");
    {
        let mut log = hoh_app::host::log::RotatingLog::open(&path, 1024, 5)?;
        for n in 0..4 {
            log.write_all(&vec![n; 1024])?;
        }
        log.write_all(b"tail")?;
    }
    let _log = hoh_app::host::log::RotatingLog::open(&path, 512, 2)?;
    assert!(std::fs::metadata(dir.path().join("host.log.1"))?.len() <= 512);
    assert_eq!(std::fs::read(&path)?, b"tail");
    assert_eq!(std::fs::read(dir.path().join("host.log.1"))?, vec![3; 512]);
    assert!(!dir.path().join("host.log.2").exists());
    Ok(())
}

async fn register(
    host: &hoh_app::host::Host,
    root: &std::path::Path,
    bytes: &[u8],
) -> Result<String, Box<dyn std::error::Error>> {
    let sha = hoh_core::objects::put_checked(root, bytes, 0, None)?;
    let path = hoh_core::objects::relative_path(&sha);
    let id = format!("{sha}:{path}");
    host.store()
        .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
            text_kind: sha.text_classification().map(Into::into),
            sha256: sha,
            path,
            bytes: bytes.len() as u64,
            mime: "application/octet-stream".into(),
            kind: "fixture".into(),
            name: "object".into(),
        }])
        .await?;
    Ok(id)
}

#[tokio::test]
async fn artifact_ranges_etag_and_integrity() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let id = register(&host, dir.path(), b"0123456789").await?;
    let (status, head, body) = get(&host, &id, "Range: bytes=2-4\r\n").await?;
    assert_eq!(status, 206);
    assert_eq!(body, b"234");
    assert!(head.contains("accept-ranges: bytes"));
    assert!(head.contains("content-range: bytes 2-4/10"));
    assert!(head.contains(&format!("etag: \"{}\"", &id[..64])));
    for (range, expected) in [
        ("bytes=-3", b"789".as_slice()),
        ("bytes=8-", b"89"),
        ("bytes=8-99", b"89"),
    ] {
        let (status, _, body) = get(&host, &id, &format!("Range: {range}\r\n")).await?;
        assert_eq!(status, 206);
        assert_eq!(body, expected);
    }
    for range in [
        "bytes=10-",
        "bytes=4-2",
        "bytes=-0",
        "bytes=0-1,4-5",
        "items=0-1",
        "bytes=+1-2",
    ] {
        let (status, head, body) = get(&host, &id, &format!("Range: {range}\r\n")).await?;
        assert_eq!(status, 416, "{range}");
        assert!(head.contains("content-range: bytes */10"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)?["code"],
            "ARTIFACT_RANGE_INVALID"
        );
    }
    let path = hoh_core::objects::object_path(dir.path(), &id[..64])?;
    std::fs::write(&path, b"abcdefghij")?;
    let (status, _, bytes) = get(&host, &id, "").await?;
    assert_eq!(status, 409);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes)?["code"],
        "ARTIFACT_INVALID"
    );
    std::fs::remove_file(&path)?;
    let (status, _, bytes) = get(&host, &id, "").await?;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes)?["details"]["reason"],
        "missing_file"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[derive(Debug)]
struct GcClock(std::sync::atomic::AtomicU64);
impl hoh_core::delivery::Clock for GcClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}
const GC_BIRTH: u64 = 1_700_000_000;
const GRACE: std::time::Duration = std::time::Duration::from_secs(48 * 3600);
fn aged(root: &std::path::Path, id: &str) -> R {
    std::fs::File::options()
        .write(true)
        .open(hoh_core::objects::object_path(root, &id[..64])?)?
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(GC_BIRTH)),
        )?;
    Ok(())
}

#[tokio::test]
async fn test_064_03_grace_and_recheck() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    let dir = tempfile::tempdir()?;
    let clock = Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 47 * 3600)));
    let mut config = host_config(dir.path());
    config.clock = hoh_app::host::HostClock(clock.clone());
    let host = start(config).await?;
    let orphan = register(&host, dir.path(), b"unreferenced").await?;
    let raced = register(&host, dir.path(), b"referenced after scan").await?;
    aged(dir.path(), &orphan)?;
    aged(dir.path(), &raced)?;
    assert!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .collected
            .is_empty()
    );
    assert_eq!(get(&host, &orphan, "").await?.0, 200);
    clock.0.store(GC_BIRTH + 48 * 3600, Ordering::SeqCst);
    let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
    host.store().commit(hoh_core::persistence::Commit {events:vec![hoh_core::persistence::NewEvent {
        project_id:host.project_id.clone(),event_id:"gc-racing-root".into(),run_id:None,
        kind:hoh_core::kinds::ProducedEventKind::ResourcePinned,
        payload:serde_json::json!({"bundle_sha256":&raced[..64],"resource_bundle_version":"fixture"}),
        intent:hoh_core::persistence::Intent::Progress,
    }],..Default::default()}).await?;
    let report = host.store().object_gc_sweep(scan).await?;
    assert!(
        report.collected.iter().any(|sha| sha == &orphan[..64]),
        "{report:?}"
    );
    assert_eq!(get(&host, &raced, "").await?.0, 200);
    let (status, _, body) = get(&host, &orphan, "").await?;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?["details"]["reason"],
        "collected"
    );
    assert!(!hoh_core::objects::object_path(dir.path(), &orphan[..64])?.exists());
    assert!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .collected
            .is_empty()
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_every_root_protected() -> R {
    use std::sync::{Arc, atomic::AtomicU64};
    let dir = tempfile::tempdir()?;
    let mut config = host_config(dir.path());
    config.clock =
        hoh_app::host::HostClock(Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 49 * 3600))));
    let host = start(config).await?;
    let expected = seed_roots(&host, dir.path()).await?;
    assert!(
        expected.iter().any(|(name, _)| name == "frozen-diff"),
        "candidate diff has its own root fixture"
    );
    assert!(
        expected.len() > 40,
        "fixture enumerates the full root closure"
    );
    for (_, sha) in &expected {
        aged(dir.path(), sha)?;
    }
    let orphan = register(&host, dir.path(), b"fixture orphan is not a root").await?;
    aged(dir.path(), &orphan)?;
    let before = host.store().reader()?.debug_history_counts()?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert_eq!(report.collected, vec![orphan[..64].to_owned()]);
    let references = host.store().reader()?.debug_object_references()?;
    for (label, sha) in &expected {
        let (owner, identity) = root_owner(label)?;
        assert!(
            references
                .iter()
                .any(|(kind, id, hash)| kind == owner && id == &identity && hash == sha),
            "{label}: missing required resolver {owner}/{identity} for {sha}"
        );
        let (actual, _) =
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), sha)?)?;
        assert_eq!(&actual, sha, "{label}: referenced bytes changed");
    }
    for (label, kind) in [
        ("independent-report", "report.native_sessions"),
        ("independent-report", "report.rejected"),
        ("handoff-package", "handoff.delivered"),
        ("execution", "release"),
        ("independent-report", "release"),
    ] {
        let sha = &expected
            .iter()
            .find(|(name, _)| name == label)
            .ok_or("required root fixture")?
            .1;
        let identity = if kind == "release" {
            "gc-release".to_owned()
        } else {
            format!("gc-fixture-{kind}")
        };
        assert!(
            references
                .iter()
                .any(|(owner, id, hash)| owner == kind && id == &identity && hash == sha),
            "required nested owner {kind}/{identity}"
        );
    }
    assert_eq!(
        host.store().reader()?.debug_history_counts()?,
        before,
        "events/evidence/acceptance deletions = 0"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_historical_candidate_without_artifacts_does_not_stop_gc() -> R {
    use hoh_core::persistence::{Commit, Intent, NewEvent};
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let orphan = register(
        &host,
        dir.path(),
        b"historical candidate must not stop collection",
    )
    .await?;
    aged(dir.path(), &orphan)?;
    host.store().commit(Commit {
        events: vec![NewEvent {
            project_id: host.project_id.clone(), run_id: None, event_id: "historical-candidate".into(),
            kind: hoh_core::kinds::ProducedEventKind::CandidateFrozen,
            payload: serde_json::json!({"candidate_id":"old","superseded":[],"source_path":"old.json"}),
            intent: Intent::Progress,
        }], ..Default::default()
    }).await?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert_eq!(report.collected, vec![orphan[..64].to_owned()]);
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_resolver_failure_keeps() -> R {
    use std::sync::{Arc, atomic::AtomicU64};
    let dir = tempfile::tempdir()?;
    let mut config = host_config(dir.path());
    config.clock =
        hoh_app::host::HostClock(Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 49 * 3600))));
    let host = start(config).await?;
    let orphan = register(&host, dir.path(), b"uncertain reachability").await?;
    aged(dir.path(), &orphan)?;
    host.store().commit(hoh_core::persistence::Commit {events:vec![hoh_core::persistence::NewEvent {
        project_id:host.project_id.clone(),event_id:"gc-broken-root".into(),run_id:None,
        kind:hoh_core::kinds::ProducedEventKind::ContextPacked,
        payload:serde_json::json!({"manifest":&orphan[..64],"index":&orphan[..64],"inputs":[]}),
        intent:hoh_core::persistence::Intent::Progress,
    }],..Default::default()}).await?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.collected.is_empty());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.contains("context.packed")),
        "{report:?}"
    );
    assert_eq!(get(&host, &orphan, "").await?.0, 200);
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_pin_during_gc() -> R {
    use std::sync::{Arc, atomic::AtomicU64};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir()?;
    let mut config = host_config(dir.path());
    config.clock =
        hoh_app::host::HostClock(Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 49 * 3600))));
    let host = start(config).await?;
    let body = vec![b'p'; 4 * 1024 * 1024];
    let id = register(&host, dir.path(), &body).await?;
    aged(dir.path(), &id)?;
    let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
    // Reusing an old object returns a reservation, including between the initial scan and the tombstone tx.
    let reservation = hoh_core::objects::put_checked(dir.path(), &body, 0, None)?;
    let pins = hoh_core::objects::pins::Pins::for_project(dir.path())?;
    assert_eq!(pins.count(&id[..64]), 1);
    assert!(
        host.store()
            .object_gc_sweep(scan)
            .await?
            .collected
            .is_empty()
    );
    let mut socket = tokio::net::UnixStream::connect(&host.socket).await?;
    let encoded = id.replace('/', "%2F").replace(':', "%3A");
    socket.write_all(format!("GET /v1/artifacts/{encoded} HTTP/1.1\r\nHost: localhost\r\nX-HoH-Token: {}\r\nConnection: close\r\n\r\n",host.token).as_bytes()).await?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(socket.read_u8().await?);
    }
    assert!(String::from_utf8(header)?.starts_with("HTTP/1.1 200"));
    drop(reservation);
    assert_eq!(
        pins.count(&id[..64]),
        1,
        "stream holds the read pin under backpressure"
    );
    assert!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .collected
            .is_empty()
    );
    drop(socket);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while pins.count(&id[..64]) != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .collected,
        vec![id[..64].to_owned()]
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_collected_object_can_be_published_again() -> R {
    use std::sync::{Arc, atomic::AtomicU64};
    let dir = tempfile::tempdir()?;
    let mut config = host_config(dir.path());
    config.clock =
        hoh_app::host::HostClock(Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 49 * 3600))));
    let host = start(config).await?;
    let id = register(&host, dir.path(), b"publish again").await?;
    aged(dir.path(), &id)?;
    assert_eq!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .collected
            .len(),
        1
    );
    assert_eq!(get(&host, &id, "").await?.0, 404);
    assert_eq!(register(&host, dir.path(), b"publish again").await?, id);
    assert_eq!(
        get(&host, &id, "").await?.0,
        200,
        "registration of a new reserved publication clears its old tombstone"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_startup_gc() -> R {
    let dir = tempfile::tempdir()?;
    let first = host(dir.path()).await?;
    let id = register(&first, dir.path(), b"orphan from previous host").await?;
    aged(dir.path(), &id)?;
    assert!(first.shutdown().await);
    let next = host(dir.path()).await?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if next
            .store()
            .reader()?
            .artifact(&id)?
            .ok_or("registered artifact")?
            .collected
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "startup after reconcile did not schedule GC"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!hoh_core::objects::object_path(dir.path(), &id[..64])?.exists());
    assert!(next.shutdown().await);
    Ok(())
}

#[derive(Debug)]
struct KillAtGc {
    point: hoh_core::persistence::WritePoint,
    root: std::path::PathBuf,
    sha: String,
    started: std::time::Instant,
    /// Set only when this sweep's open transaction inserts `sha`'s tombstone. Cleared at the next sweep.
    armed: std::sync::atomic::AtomicBool,
}
impl hoh_core::persistence::FaultHooks for KillAtGc {
    fn before_job(&self, job: &'static str) {
        if job == "ObjectGcSweep" {
            self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    fn object_gc_tombstone(&self, sha: &str) {
        if sha == self.sha {
            self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    fn at(&self, job: &'static str, point: hoh_core::persistence::WritePoint) {
        if job == "ObjectGcSweep"
            && point == self.point
            && self.armed.load(std::sync::atomic::Ordering::SeqCst)
        {
            let record = serde_json::json!({
                "pid": std::process::id(),
                "start": std::fs::read_to_string(format!("/proc/{}/stat", std::process::id())).ok(),
                "point": format!("{point:?}"),
                "elapsed_ms": self.started.elapsed().as_millis(),
                "sha": self.sha,
                "armed": true,
            });
            // Exact child-owned marker, flushed before the real process is killed.
            if std::fs::write(self.root.join("kill-marker.json"), record.to_string()).is_ok() {
                let _ = rustix::process::kill_process(
                    rustix::process::getpid(),
                    rustix::process::Signal::KILL,
                );
            }
        }
    }
}

#[test]
fn gc_single_blocking_child() -> R {
    let Some(root) = std::env::var_os("HOH_S4_SINGLE_BLOCKING_CHILD") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let first = host(&root).await?;
        let id = register(&first, &root, b"one blocking worker orphan").await?;
        aged(&root, &id)?;
        assert!(first.shutdown().await);
        let next = host(&root).await?;
        assert!(
            next.store()
                .reader()?
                .artifact(&id)?
                .ok_or("artifact")?
                .collected
        );
        assert!(!hoh_core::objects::object_path(&root, &id[..64])?.exists());
        assert!(next.shutdown().await);
        R::Ok(())
    })
}

#[test]
fn test_064_03_gc_with_one_blocking_worker() -> R {
    let dir = tempfile::tempdir()?;
    let stdout = dir.path().join("child.stdout");
    let stderr = dir.path().join("child.stderr");
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "gc_single_blocking_child", "--nocapture"])
        .env("HOH_S4_SINGLE_BLOCKING_CHILD", dir.path())
        .stdout(std::fs::File::create(&stdout)?)
        .stderr(std::fs::File::create(&stderr)?)
        .spawn()?;
    let proc_stat = format!("/proc/{}/stat", child.id());
    let identity = std::fs::read_to_string(&proc_stat)?;
    let start = identity
        .rsplit_once(") ")
        .ok_or("process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("process start")?
        .to_owned();
    std::fs::write(
        dir.path().join("child-owner.json"),
        serde_json::json!({
            "pid": child.id(), "start_time": start, "task": "s4-single-blocking-worker"
        })
        .to_string(),
    )?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if std::time::Instant::now() >= end {
            let current = std::fs::read_to_string(&proc_stat)?;
            assert_eq!(
                current
                    .rsplit_once(") ")
                    .ok_or("process stat")?
                    .1
                    .split_whitespace()
                    .nth(19),
                Some(start.as_str()),
                "child identity changed"
            );
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(
        status.is_some_and(|s| s.success()),
        "single blocking worker GC/start/stop did not finish: {status:?}\n{}\n{}",
        std::fs::read_to_string(stdout)?,
        std::fs::read_to_string(stderr)?
    );
    Ok(())
}

#[tokio::test]
async fn gc_kill_child() -> R {
    let Some(root) = std::env::var_os("HOH_S4_GC_CHILD") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let point = if std::env::var("HOH_S4_GC_POINT")? == "before" {
        hoh_core::persistence::WritePoint::StateWritten
    } else {
        hoh_core::persistence::WritePoint::Committed
    };
    let sha = std::env::var("HOH_S4_GC_SHA")?;
    let started = std::time::Instant::now();
    let mut config = host_config(&root);
    config.store.faults = std::sync::Arc::new(KillAtGc {
        point,
        root: root.clone(),
        sha,
        started,
        armed: std::sync::atomic::AtomicBool::new(false),
    });
    let host = hoh_app::host::Host::start(config).await?;
    // Startup GC and this call are two collectors. Only the sweep that inserts this tombstone
    // is killed; if this call returns, that sweep is the startup one, which is still running.
    let collect = host.store().collect_objects(&root, GRACE).await;
    if collect.is_ok() {
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    }
    drop(host);
    Err("child should have been killed".into())
}

#[tokio::test]
async fn test_064_03_tombstone_kill_reopen() -> R {
    use std::os::unix::process::ExitStatusExt;
    for point in ["before", "after"] {
        let dir = tempfile::tempdir()?;
        let first = host(dir.path()).await?;
        let id = register(&first, dir.path(), format!("kill at {point}").as_bytes()).await?;
        aged(dir.path(), &id)?;
        assert!(first.shutdown().await);
        let spawned_at = std::time::Instant::now();
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "gc_kill_child", "--nocapture"])
            .env("HOH_S4_GC_CHILD", dir.path())
            .env("HOH_S4_GC_POINT", point)
            .env("HOH_S4_GC_SHA", &id[..64])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let pid = child.id();
        std::fs::write(dir.path().join("owned-child.json"), serde_json::json!({"pid":pid,"start":std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()}).to_string())?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                // Child handle is still live (not reaped), so this exact PID cannot have been reused.
                child.kill()?;
                child.wait()?;
                return Err("owned GC child timed out".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(
            status.signal(),
            Some(9),
            "a real host process dies by SIGKILL"
        );
        let marker: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("kill-marker.json"))?)?;
        assert_eq!(marker["pid"], pid);
        assert!(
            hoh_core::objects::object_path(dir.path(), &id[..64])?.exists(),
            "unlink has not occurred at either kill point"
        );
        let child_wait = spawned_at.elapsed();
        let mut options = host_config(dir.path()).store;
        options.clock = Some(hoh_core::persistence::StoreClock(std::sync::Arc::new(
            GcClock(std::sync::atomic::AtomicU64::new(GC_BIRTH + 49 * 3600)),
        )));
        let read_at = std::time::Instant::now();
        let store = hoh_core::persistence::Store::open(&dir.path().join(".hoh/state.db"), options)?;
        let collected = store.reader()?.artifact(&id)?.ok_or("artifact")?.collected;
        let reopen_read = read_at.elapsed();
        if std::env::var_os("HOH_S4_FLAKE_TRACE").is_some() {
            eprintln!(
                "kill-reopen iteration={point} left(collected)={collected} right(point==after)={} child_wait={child_wait:?} reopen_read={reopen_read:?} marker={marker}",
                point == "after"
            );
        }
        assert_eq!(
            collected,
            point == "after",
            "before commit rolls back; after commit retains tombstone; left(collected)={collected} right(point==\"after\")={} iteration={point} child_wait={child_wait:?} reopen_read={reopen_read:?} marker={marker}",
            point == "after"
        );
        let ended = store.writer_ended();
        drop(store);
        assert!(ended.await);
        let recovered = host(dir.path()).await?;
        recovered.store().collect_objects(dir.path(), GRACE).await?;
        assert_eq!(get(&recovered, &id, "").await?.0, 404);
        assert!(!hoh_core::objects::object_path(dir.path(), &id[..64])?.exists());
        assert!(
            recovered
                .store()
                .collect_objects(dir.path(), GRACE)
                .await?
                .collected
                .is_empty()
        );
        assert!(recovered.shutdown().await);
    }
    Ok(())
}

#[tokio::test]
async fn artifact_classification_is_registered_before_any_read() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    for (bytes, kind) in [
        (b"plain text".as_slice(), "text"),
        (b"nul\0late", "binary"),
        (b"late\xff", "binary"),
    ] {
        let id = register(&host, dir.path(), bytes).await?;
        assert_eq!(
            host.store()
                .reader()?
                .artifact(&id)?
                .ok_or("artifact")?
                .text_kind
                .as_deref(),
            Some(kind)
        );
    }
    let mut bytes = vec![b'x'; 65535];
    bytes.extend_from_slice("中文".as_bytes());
    let input = dir.path().join("input-for-file-put");
    std::fs::write(&input, &bytes)?;
    for _ in 0..2 {
        let (sha, len) = hoh_core::objects::put_file_checked(dir.path(), &input, 0, None)?;
        let path = hoh_core::objects::relative_path(&sha);
        let id = format!("{sha}:{path}");
        host.store()
            .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
                text_kind: sha.text_classification().map(Into::into),
                sha256: sha,
                path,
                bytes: len,
                mime: "application/octet-stream".into(),
                kind: "fixture".into(),
                name: "text".into(),
            }])
            .await?;
        assert_eq!(
            host.store()
                .reader()?
                .artifact(&id)?
                .ok_or("artifact")?
                .text_kind
                .as_deref(),
            Some("text")
        );
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[derive(Debug, Default)]
struct GcObserved(tokio::sync::Notify);
impl hoh_app::host::HostHooks for GcObserved {
    fn object_gc_finished(&self) {
        self.0.notify_one();
    }
}
async fn start(
    mut config: hoh_app::host::HostConfig,
) -> Result<hoh_app::host::Host, Box<dyn std::error::Error>> {
    let observed = std::sync::Arc::new(GcObserved::default());
    config.hooks = observed.clone();
    let host = hoh_app::host::Host::start(config).await?;
    tokio::time::timeout(std::time::Duration::from_secs(10), observed.0.notified()).await?;
    Ok(host)
}

#[tokio::test]
async fn test_064_03_gc_does_not_consume_command_commit_faults() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug, Default)]
    struct CommandFailure(AtomicUsize);
    impl hoh_core::persistence::FaultHooks for CommandFailure {
        fn before_commit(&self) -> Result<(), hoh_core::persistence::PersistError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(hoh_core::persistence::PersistError::Full(
                "command fault fixture".into(),
            ))
        }
    }
    let dir = tempfile::tempdir()?;
    let first = host(dir.path()).await?;
    let id = register(&first, dir.path(), b"orphan before command fault").await?;
    aged(dir.path(), &id)?;
    assert!(first.shutdown().await);
    let faults = Arc::new(CommandFailure::default());
    let mut config = host_config(dir.path());
    config.store.faults = faults.clone();
    let next = start(config).await?;
    assert_eq!(
        faults.0.load(Ordering::SeqCst),
        0,
        "background maintenance consumed the command commit fault"
    );
    assert!(
        next.store()
            .reader()?
            .artifact(&id)?
            .ok_or("artifact")?
            .collected
    );
    assert!(!hoh_core::objects::object_path(dir.path(), &id[..64])?.exists());
    assert!(matches!(
        next.store().commit(Default::default()).await,
        Err(hoh_core::persistence::PersistError::Full(_))
    ));
    assert_eq!(
        faults.0.load(Ordering::SeqCst),
        1,
        "the explicit commit still exercises the original fault hook"
    );
    assert!(next.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_hourly_gc_uses_clock() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    let dir = tempfile::tempdir()?;
    let clock = Arc::new(GcClock(AtomicU64::new(GC_BIRTH + 48 * 3600)));
    let mut config = host_config(dir.path());
    config.clock = hoh_app::host::HostClock(clock.clone());
    let host = start(config).await?;
    let id = register(&host, dir.path(), b"hourly orphan").await?;
    aged(dir.path(), &id)?;
    clock.0.store(GC_BIRTH + 49 * 3600, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !host
        .store()
        .reader()?
        .artifact(&id)?
        .ok_or("artifact")?
        .collected
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "hourly schedule did not run at next hour"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn artifact_read_permissions_and_cache_identity() -> R {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let id = register(&host, dir.path(), b"first value").await?;
    let path = hoh_core::objects::object_path(dir.path(), &id[..64])?;
    assert_eq!(get(&host, &id, "").await?.0, 200);
    let before = std::fs::metadata(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0))?;
    let (status, _, body) = get(&host, &id, "").await?;
    std::fs::set_permissions(&path, before.permissions())?;
    assert_eq!(status, 503);
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(value["code"], "ARTIFACT_UNREADABLE");
    assert_eq!(value["details"]["reason"], "permission");
    std::fs::write(&path, b"other value")?;
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_times(std::fs::FileTimes::new().set_modified(before.modified()?))?;
    let (status, _, body) = get(&host, &id, "").await?;
    assert_eq!(
        status, 409,
        "same dev/ino/size/mtime but changed ctime must invalidate cache"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?["code"],
        "ARTIFACT_INVALID"
    );
    let empty = register(&host, dir.path(), b"").await?;
    assert_eq!(get(&host, &empty, "").await?.0, 200);
    let (status, head, _) = get(&host, &empty, "Range: bytes=0-\r\n").await?;
    assert_eq!(status, 416);
    assert!(head.to_lowercase().contains("content-range: bytes */0"));
    let (status, _, _) = get(&host, &id, "Range: bytes=0-1\r\nRange: bytes=2-3\r\n").await?;
    assert_eq!(
        status, 409,
        "integrity checked before emitting any damaged bytes"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_gc_only_sealed_managed_objects_and_stale_stages() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let damaged = register(&host, dir.path(), b"sealed originally").await?;
    let damaged_path = hoh_core::objects::object_path(dir.path(), &damaged[..64])?;
    std::fs::write(&damaged_path, b"same size corrupt")?;
    aged(dir.path(), &damaged)?;
    let unknown =
        hoh_core::objects::put_checked(dir.path(), b"unregistered final object", 0, None)?;
    aged(dir.path(), &unknown)?;
    let unknown_sha = unknown.to_string();
    drop(unknown);
    let attempt = dir.path().join(".hoh/attempts/evidence.stderr.log");
    std::fs::create_dir_all(attempt.parent().ok_or("attempt parent")?)?;
    std::fs::write(&attempt, b"retained evidence")?;
    let sha = hoh_core::objects::hash_file(&attempt)?.0;
    host.store()
        .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
            text_kind: None,
            sha256: sha.into(),
            path: ".hoh/attempts/evidence.stderr.log".into(),
            bytes: 17,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "attempt".into(),
        }])
        .await?;
    let staging = dir.path().join(".hoh/objects/staging");
    std::fs::create_dir_all(&staging)?;
    let paths = [
        staging.join(".999999.1"),
        damaged_path
            .parent()
            .ok_or("shard")?
            .join(format!(".{}.999999.2", &damaged[..64])),
    ];
    for path in paths.iter().chain(std::iter::once(&attempt)) {
        std::fs::write(path, b"retained evidence")?;
        std::fs::File::options().write(true).open(path)?.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(GC_BIRTH)),
        )?;
    }
    let pins = hoh_core::objects::pins::Pins::for_project(dir.path())?;
    let held = pins.pin("staged:.hoh/objects/staging/.999999.1");
    let before = host.store().reader()?.debug_history_counts()?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.collected.is_empty(), "{report:?}");
    assert_eq!(report.removed_staged.len(), 1);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.contains("unregistered"))
    );
    assert!(report.diagnostics.iter().any(|d| d.contains("damaged")));
    assert!(paths[0].exists());
    assert!(!paths[1].exists());
    assert!(damaged_path.exists());
    assert!(hoh_core::objects::object_path(dir.path(), &unknown_sha)?.exists());
    assert_eq!(std::fs::read(&attempt)?, b"retained evidence");
    drop(held);
    assert_eq!(
        host.store()
            .collect_objects(dir.path(), GRACE)
            .await?
            .removed_staged
            .len(),
        1
    );
    assert_eq!(
        host.store().reader()?.debug_history_counts()?,
        before,
        "no events/evidence/acceptance deletions"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_observed_publication_keeps_guards() -> R {
    use hoh_core::reconcile::EffectState;
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let id = register(&host, dir.path(), b"republished attempt stdout").await?;
    aged(dir.path(), &id)?;
    host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(
        host.store()
            .reader()?
            .artifact(&id)?
            .ok_or("artifact")?
            .collected
    );
    seed_roots(&host, dir.path()).await?;
    let sha = hoh_core::objects::put_checked(dir.path(), b"republished attempt stdout", 0, None)?;
    let row = hoh_core::persistence::ArtifactRow {
        path: hoh_core::objects::relative_path(&sha),
        text_kind: sha.text_classification().map(Into::into),
        sha256: sha,
        bytes: b"republished attempt stdout".len() as u64,
        mime: "text/plain".into(),
        kind: "raw_log".into(),
        name: "stdout.log".into(),
    };
    let fresh = hoh_core::objects::put_checked(dir.path(), b"new\0raw", 0, None)?;
    let fresh_row = hoh_core::persistence::ArtifactRow {
        path: hoh_core::objects::relative_path(&fresh),
        text_kind: fresh.text_classification().map(Into::into),
        sha256: fresh,
        bytes: 7,
        mime: "application/octet-stream".into(),
        kind: "raw_log".into(),
        name: "stderr.log".into(),
    };
    let fresh_id = format!("{}:{}", fresh_row.sha256, fresh_row.path);
    let detail = serde_json::json!({"success":true,"ended_at":"2026-11-27T00:00:00Z","artifacts":[row.json(),fresh_row.json()]});
    assert!(
        host.store()
            .runner_effect_with_artifacts(
                "gc-attempt",
                &hoh_core::reconcile::work_key("gc-attempt"),
                EffectState::Started,
                EffectState::Observed,
                detail,
                vec![row, fresh_row],
            )
            .await?
    );
    assert!(
        !host
            .store()
            .reader()?
            .artifact(&id)?
            .ok_or("artifact")?
            .collected,
        "OBSERVED must publish reserved rows, not their guardless JSON copies"
    );
    assert_eq!(get(&host, &id, "").await?.0, 200);
    assert_eq!(
        host.store()
            .reader()?
            .artifact(&fresh_id)?
            .ok_or("fresh artifact")?
            .text_kind
            .as_deref(),
        Some("binary")
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_real_role_handoff_does_not_disable_gc() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let expected = seed_roots(&host, dir.path()).await?;
    assert!(
        host.store()
            .deliver_session_start("gc-handoff", "gc-session")
            .await?
    );
    let id = register(&host, dir.path(), b"orphan after real handoff").await?;
    aged(dir.path(), &id)?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert_eq!(report.collected, vec![id[..64].to_owned()]);
    let refs = host.store().reader()?.debug_object_references()?;
    for (label, sha) in expected
        .into_iter()
        .filter(|(name, _)| name.starts_with("handoff"))
    {
        assert!(
            refs.iter()
                .any(|(kind, _, hash)| kind == "handoff" && hash == &sha),
            "{label}"
        );
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_malformed_structured_roots_keep_orphans() -> R {
    for (manifest, index) in [
        (
            serde_json::json!({"format":"hoh-context/1","template":{},"entries":[{}]}),
            serde_json::json!({"items":[]}),
        ),
        (
            serde_json::json!({"format":"hoh-context/1","template":{"sha256":"a".repeat(64)},"entries":[]}),
            serde_json::json!({"items":[{}]}),
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let host = host(dir.path()).await?;
        let orphan = register(&host, dir.path(), b"reachability is unresolved").await?;
        aged(dir.path(), &orphan)?;
        let manifest = register(&host, dir.path(), manifest.to_string().as_bytes()).await?;
        let index = register(&host, dir.path(), index.to_string().as_bytes()).await?;
        host.store().commit(hoh_core::persistence::Commit {events:vec![hoh_core::persistence::NewEvent {project_id:host.project_id.clone(),run_id:None,event_id:"malformed-root".into(),intent:hoh_core::persistence::Intent::Progress,kind:hoh_core::kinds::ProducedEventKind::ContextPacked,payload:serde_json::json!({"manifest":&manifest[..64],"index":&index[..64],"inputs":[]})}],..Default::default()}).await?;
        let report = host.store().collect_objects(dir.path(), GRACE).await?;
        assert!(
            !report.diagnostics.is_empty(),
            "missing mandatory hashes must be diagnosed"
        );
        assert!(report.collected.is_empty(), "{report:?}");
        assert!(host.shutdown().await);
    }
    Ok(())
}

#[tokio::test]
async fn host_log_failure_child() -> R {
    let Some(root) = std::env::var_os("HOH_S4_LOG_FAILURE_CHILD") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let host = host(&root).await?;
    let log = hoh_app::host::log::StderrLog::start(&root.join(".hoh/host.log"), 16, 2)?;
    // Only this child's exact directory: force rotation unlink to fail after start succeeded.
    std::fs::create_dir(root.join(".hoh/host.log.1"))?;
    std::io::stderr().write_all(b"0123456789abcdefX")?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        std::io::stderr()
            .write_all(b"later diagnostic survives\n")
            .is_ok(),
        "a failed logger must keep a live stderr sink"
    );
    host.store()
        .commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: host.project_id.clone(),
                run_id: None,
                event_id: "diagnostic-after-log-failure".into(),
                intent: hoh_core::persistence::Intent::Progress,
                kind: hoh_core::kinds::ProducedEventKind::ResourcePinned,
                payload: serde_json::json!({}),
            }],
            ..Default::default()
        })
        .await?;
    assert!(
        !host
            .store()
            .collect_objects(&root, GRACE)
            .await?
            .diagnostics
            .is_empty()
    );
    assert_eq!(get(&host, "still-serving", "").await?.0, 404);
    assert!(host.shutdown().await);
    assert!(log.finish().is_err(), "failure remains observable");
    Ok(())
}

#[test]
fn test_064_03_log_failure_preserves_host() -> R {
    let dir = tempfile::tempdir()?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "host_log_failure_child", "--nocapture"])
        .env("HOH_S4_LOG_FAILURE_CHILD", dir.path())
        .output()?;
    assert!(
        output.status.success(),
        "child: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("diagnostic log failed"),
        "failure must be reported before shutdown"
    );
    Ok(())
}

fn root_owner(label: &str) -> Result<(&'static str, String), Box<dyn std::error::Error>> {
    let direct = match label {
        "report-raw" => Some(("raw_session", "gc-report")),
        "report-native" | "trace-finding" | "independent-report" => {
            Some(("independent_report", "gc-report"))
        }
        "active-raw-log" => Some(("active_attempt", "gc-attempt")),
        "effect" => Some(("effect", "gc-effect")),
        "public-segment" => Some(("public_block", "gc-block")),
        "prompt-history-parent" => Some(("prompt_history", "gc-parent")),
        "prompt-history-child" => Some(("prompt_history", "gc-child")),
        "ended-attempt-prompt" => Some(("attempt_replay", "gc-ended")),
        _ if label.starts_with("candidate-") => Some(("candidate", "gc-candidate")),
        _ if label.starts_with("execution") => Some(("evidence", "gc-evidence")),
        _ if label.starts_with("handoff-") => Some(("handoff", "gc-handoff")),
        _ if label.starts_with("release-") => Some(("release", "gc-release")),
        _ => None,
    };
    if let Some((kind, id)) = direct {
        return Ok((kind, id.into()));
    }
    let event = match label {
        "frozen-diff" => "candidate.frozen",
        "attempt-output" => "attempt.artifacts",
        "public-event-only" => "public.tool_completed",
        "resource-without-registration" => "resource.pinned",
        "resource-drift-event" => "resource.drift",
        "evidence-event" => "evidence.recorded",
        "bridge-rejection" => "bridge.rejected",
        "resource-drift" => "context.packed",
        "baseline-start-log" => "run.baseline_process",
        "baseline-ended-log" => "run.baseline_process_ended",
        "baseline-command-log" => "run.baseline_tests",
        "task-result-evidence" => "candidate_ready",
        "staffing-probe" => "team.binding_blocked",
        _ if label.starts_with("context-") => "context.packed",
        _ if label.starts_with("spec-review-") => "spec_review.reported",
        _ => return Err(format!("fixture root lacks independent expected owner: {label}").into()),
    };
    Ok((event, format!("gc-fixture-{event}")))
}

#[derive(Debug, Default)]
struct GcVerifyBarrier {
    entered: tokio::sync::Notify,
    release: (std::sync::Mutex<bool>, std::sync::Condvar),
    /// For every verification call, whether this test had already released the first one (M4T03S4-213).
    calls: std::sync::Mutex<Vec<bool>>,
}
impl hoh_core::persistence::FaultHooks for GcVerifyBarrier {
    fn object_gc_verifying(&self, _path: &str) {
        let released = self.released();
        let first = self.calls.lock().is_ok_and(|mut calls| {
            let first = calls.is_empty();
            calls.push(released);
            first
        });
        if !first {
            return;
        }
        self.entered.notify_one();
        let Ok(mut released) = self.release.0.lock() else {
            return;
        };
        while !*released {
            match self.release.1.wait(released) {
                Ok(value) => released = value,
                Err(_) => return,
            }
        }
    }
}
impl GcVerifyBarrier {
    fn release(&self) {
        if let Ok(mut value) = self.release.0.lock() {
            *value = true;
            self.release.1.notify_all();
        }
    }
    fn released(&self) -> bool {
        self.release.0.lock().is_ok_and(|value| *value)
    }
    fn calls(&self) -> Vec<bool> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }
}
#[tokio::test]
async fn test_064_03_gc_verification_does_not_hold_writer() -> R {
    let dir = tempfile::tempdir()?;
    let barrier = std::sync::Arc::new(GcVerifyBarrier::default());
    let mut config = host_config(dir.path());
    config.store.faults = barrier.clone();
    let host = std::sync::Arc::new(start(config).await?);
    let id = register(&host, dir.path(), &vec![b'x'; 4 * 1024 * 1024]).await?;
    aged(dir.path(), &id)?;
    let owner = host.clone();
    let root = dir.path().to_owned();
    let collector = tokio::spawn(async move { owner.store().collect_objects(&root, GRACE).await });
    if tokio::time::timeout(
        std::time::Duration::from_secs(5),
        barrier.entered.notified(),
    )
    .await
    .is_err()
    {
        barrier.release();
        collector.await??;
        return Err("GC verification barrier not entered".into());
    }
    // Proof by ordering, not by elapsed time (M4T03S4-213; the former 500 ms, then baseline-relative, wall-clock
    // budget depended on machine load). The verification stays parked until this test releases it, so a commit
    // that returns below returned while the verification still held its read; a writer that verifies under itself
    // can never return it. The host's own stop bound only turns that case into a failure instead of a hung test
    // binary: nothing else is queued, so a free writer passes at any machine speed.
    let committed = tokio::time::timeout(
        hoh_app::host::STOP_BOUND,
        host.store().commit(Default::default()),
    )
    .await;
    // LOW9-R-103: whether this test has called release is true by construction. The observation is that
    // the parked verification has not finished the collector when the commit returns.
    assert!(
        !collector.is_finished(),
        "the collector must still be verifying when the commit returns"
    );
    barrier.release();
    let report = collector.await??;
    let host = std::sync::Arc::try_unwrap(host).map_err(|_| "collector still holds host")?;
    assert!(host.shutdown().await);
    let served: Result<hoh_core::persistence::Committed, Box<dyn std::error::Error>> =
        match committed {
            Ok(committed) => committed.map_err(Into::into),
            Err(_) => Err(
                "the only writer did not serve a commit while an orphan's verification was parked"
                    .into(),
            ),
        };
    served?;
    assert_eq!(report.collected, vec![id[..64].to_owned()], "{report:?}");
    assert!(report.diagnostics.is_empty(), "{report:?}");
    // The round verified exactly once, in the mark phase before this test released it: nothing re-verified
    // under the writer once the sweep jobs ran. (A verification moved into a writer job parks that writer
    // before `entered`, so the commit above never returns; one added there parks it after the commit.)
    // The recorded boolean was true by construction (release is after the call); the count is the observation.
    assert_eq!(
        barrier.calls().len(),
        1,
        "the round verifies once, off the writer: {:?}",
        barrier.calls()
    );
    Ok(())
}

#[derive(Debug, Default)]
struct GcBatchCount(std::sync::atomic::AtomicUsize);
impl hoh_core::persistence::FaultHooks for GcBatchCount {
    fn before_job(&self, job: &'static str) {
        if job == "ObjectGcSweep" {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
#[tokio::test]
async fn test_064_03_gc_yields_between_bounded_batches() -> R {
    let dir = tempfile::tempdir()?;
    let counted = std::sync::Arc::new(GcBatchCount::default());
    let mut config = host_config(dir.path());
    config.store.faults = counted.clone();
    let host = start(config).await?;
    for n in 0..65u8 {
        let bytes = vec![n; 256 * 1024];
        let id = register(&host, dir.path(), &bytes).await?;
        aged(dir.path(), &id)?;
    }
    counted.0.store(0, std::sync::atomic::Ordering::SeqCst);
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert_eq!(report.collected.len(), 65, "{report:?}");
    assert!(
        counted.0.load(std::sync::atomic::Ordering::SeqCst) >= 3,
        "writer must yield between bounded deletion batches"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_handoff_publication_revives_collected_package() -> R {
    let prototype = tempfile::tempdir()?;
    let seed = host(prototype.path()).await?;
    let expected = seed_roots(&seed, prototype.path()).await?;
    let sha = &expected
        .iter()
        .find(|(label, _)| label == "handoff-package")
        .ok_or("package")?
        .1;
    let bytes = hoh_core::objects::get(prototype.path(), sha)?;
    assert!(seed.shutdown().await);
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let id = register(&host, dir.path(), &bytes).await?;
    aged(dir.path(), &id)?;
    host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(
        host.store()
            .reader()?
            .artifact(&id)?
            .ok_or("artifact")?
            .collected
    );
    seed_roots(&host, dir.path()).await?;
    assert!(
        host.store()
            .deliver_session_start("gc-handoff", "gc-session")
            .await?
    );
    assert_eq!(
        get(&host, &id, "").await?.0,
        200,
        "successful role package delivery clears its old tombstone"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_03_low_space_in_place_publication_is_not_collected() -> R {
    use hoh_core::reconcile::EffectState;
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let bytes = b"previously collected raw log";
    let old = register(&host, dir.path(), bytes).await?;
    aged(dir.path(), &old)?;
    host.store().collect_objects(dir.path(), GRACE).await?;
    assert_eq!(get(&host, &old, "").await?.0, 404);
    seed_roots(&host, dir.path()).await?;
    let logs = dir.path().join(".hoh/attempts/s4-fallback");
    std::fs::create_dir_all(&logs)?;
    std::fs::write(logs.join("stdout.log"), bytes)?;
    std::fs::write(logs.join("stderr.log"), b"new binary\0log")?;
    let (rows, failed) = hoh_app::host::product::debug_keep_logs_low_space(dir.path(), &logs);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.kind == "raw_log_in_place"));
    assert!(
        rows.iter()
            .all(|r| r.sha256.reservation().is_some() && !r.sha256.published_canonical())
    );
    let ids: Vec<_> = rows
        .iter()
        .map(|r| (r.name.clone(), format!("{}:{}", r.sha256, r.path)))
        .collect();
    let detail = serde_json::json!({"success":true,"ended_at":"2026-11-27T00:00:00Z","artifacts": rows.iter().map(|r|r.json()).collect::<Vec<_>>()});
    assert!(
        host.store()
            .runner_effect_with_artifacts(
                "gc-attempt",
                &hoh_core::reconcile::work_key("gc-attempt"),
                EffectState::Started,
                EffectState::Observed,
                detail,
                rows
            )
            .await?
    );
    let mut info = Vec::new();
    for (name, id) in &ids {
        info.push((
            name.clone(),
            host.store()
                .reader()?
                .artifact(id)?
                .ok_or("in-place artifact")?,
        ));
    }
    let stdout = ids
        .iter()
        .find(|(n, _)| n == "stdout.log")
        .ok_or("stdout")?;
    assert_eq!(
        get(&host, &stdout.1, "").await?.0,
        200,
        "the real in-place raw log is outside GC's deletion scope"
    );
    for (name, a) in info {
        assert_eq!(
            a.text_kind.as_deref(),
            Some(if name == "stdout.log" {
                "text"
            } else {
                "binary"
            }),
            "classify at publication before any read"
        );
    }
    let (_, _, body) = get(&host, &old, "").await?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?["details"]["reason"],
        "collected",
        "in-place publication cannot resurrect a missing canonical object"
    );
    assert!(!hoh_core::objects::object_path(dir.path(), &old[..64])?.exists());
    let sha = hoh_core::objects::put_checked(dir.path(), bytes, 0, None)?;
    host.store()
        .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
            path: hoh_core::objects::relative_path(&sha),
            text_kind: sha.text_classification().map(Into::into),
            sha256: sha,
            bytes: bytes.len() as u64,
            mime: "text/plain".into(),
            kind: "raw_log".into(),
            name: "stdout.log".into(),
        }])
        .await?;
    assert_eq!(get(&host, &old, "").await?.0, 200);
    assert!(host.shutdown().await);
    Ok(())
}

// M4T03S4-100: both locked report schemas allow findings without evidence.
#[tokio::test]
async fn test_064_03_optional_finding_evidence_does_not_block_gc() -> R {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let raw = register(&host, dir.path(), b"optional finding raw session").await?;
    let native = register(&host, dir.path(), b"optional finding native attempt").await?;
    let finding = register(&host, dir.path(), b"optional finding real evidence").await?;
    let reference = |id: &str| json!({"sha256":&id[..64],"path":&id[65..]});
    let mut report = json!({
        "schema_version":"1.1","role":"reviewer","session_id":"optional-findings",
        "candidate_id":format!("CAND-{}", "a".repeat(64)),"spec_sha256":"b".repeat(64),
        "status":"FAIL","scope":["fixture"],"raw_session":reference(&raw),
        "native_attempt":reference(&native),"findings":[
            {"id":"with-evidence","severity":"low","summary":"has a real ref","evidence":[reference(&finding)]},
            {"id":"without-evidence","severity":"low","summary":"schema-valid optional evidence"}
        ]
    });
    hoh_core::verification::report::conforms(&report)?;
    let independent = register(&host, dir.path(), &serde_json::to_vec(&report)?).await?;
    report["schema_version"] = json!("1.0");
    report
        .as_object_mut()
        .ok_or("report object")?
        .remove("candidate_id");
    report["git_commit"] = json!("c".repeat(40));
    report["spec_revision"] = json!(1);
    let valid = hoh_core::schema::spec_review_report().validate(&report);
    assert!(valid.is_ok(), "spec report must be schema-valid: {valid:?}");
    let spec = register(&host, dir.path(), &serde_json::to_vec(&report)?).await?;
    let orphan = register(&host, dir.path(), b"unrelated optional finding orphan").await?;
    host.store()
        .commit(hoh_core::persistence::Commit {
            events: vec![
                hoh_core::persistence::NewEvent {
                    project_id: host.project_id.clone(),
                    event_id: "optional-independent".into(),
                    run_id: None,
                    kind: hoh_core::kinds::ProducedEventKind::ReportRejected,
                    payload: json!({"report":reference(&independent)}),
                    intent: hoh_core::persistence::Intent::Progress,
                },
                hoh_core::persistence::NewEvent {
                    project_id: host.project_id.clone(),
                    event_id: "optional-spec".into(),
                    run_id: None,
                    kind: hoh_core::kinds::ProducedEventKind::SpecReviewReported,
                    payload: json!({"report":reference(&spec)}),
                    intent: hoh_core::persistence::Intent::Progress,
                },
            ],
            ..Default::default()
        })
        .await?;
    let protected = [&raw, &native, &finding, &independent, &spec];
    for id in protected.into_iter().chain([&orphan]) {
        aged(dir.path(), id)?;
    }
    let before = host.store().reader()?.debug_history_counts()?;
    let gc = host.store().collect_objects(dir.path(), GRACE).await?;
    let references = host.store().reader()?.debug_object_references()?;
    let after = host.store().reader()?.debug_history_counts()?;
    assert!(host.shutdown().await);
    assert!(gc.diagnostics.is_empty(), "{gc:?}");
    assert_eq!(gc.collected, vec![orphan[..64].to_owned()]);
    assert!(!hoh_core::objects::object_path(dir.path(), &orphan[..64])?.exists());
    for id in protected {
        assert!(
            references.iter().any(|(_, _, sha)| sha == &id[..64]),
            "missing report ref: {id}"
        );
        assert_eq!(
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), &id[..64])?)?
                .0,
            id[..64]
        );
    }
    assert_eq!(after, before, "events/evidence/acceptance deletions = 0");
    Ok(())
}
// M4T03S4-200 / Q5: acquiring a new reservation cannot cross the sweep's commit/unlink window.
#[tokio::test]
async fn test_064_03_put_waits_through_tombstone_commit_and_unlink() -> R {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    type Producer = std::thread::JoinHandle<Result<hoh_core::objects::ObjectHash, String>>;
    #[derive(Debug)]
    struct PutAtCommit {
        armed: AtomicBool,
        returned_in_sweep: AtomicBool,
        producer: Mutex<Option<Producer>>,
        root: std::path::PathBuf,
        body: Vec<u8>,
    }
    impl hoh_core::persistence::FaultHooks for PutAtCommit {
        fn at(&self, job: &'static str, point: hoh_core::persistence::WritePoint) {
            if job != "ObjectGcSweep"
                || point != hoh_core::persistence::WritePoint::Committed
                || !self.armed.swap(false, Ordering::SeqCst)
            {
                return;
            }
            // Only the first Committed point: the tombstone is durable but unlink has not run.
            // The writer-loop's second Committed point must not launch another producer.
            let root = self.root.clone();
            let body = self.body.clone();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let producer = std::thread::spawn(move || {
                let _ = started_tx.send(());
                let result = hoh_core::objects::put_checked(&root, &body, 0, None)
                    .map_err(|e| e.to_string());
                let _ = done_tx.send(result.as_ref().is_ok_and(|h| h.published_canonical()));
                result
            });
            *self.producer.lock().unwrap_or_else(|e| e.into_inner()) = Some(producer);
            // The handshake excludes an unstarted thread. A refusal is also safe; returning a canonical
            // publication while GC still owns the unlink is not. Always leave the hook and join outside it.
            if started_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok()
                && done_rx.recv_timeout(std::time::Duration::from_secs(1)) == Ok(true)
            {
                self.returned_in_sweep.store(true, Ordering::SeqCst);
            }
        }
    }
    let dir = tempfile::tempdir()?;
    let body = b"producer racing a committed GC tombstone";
    let hook = Arc::new(PutAtCommit {
        armed: AtomicBool::new(false),
        returned_in_sweep: AtomicBool::new(false),
        producer: Mutex::new(None),
        root: dir.path().to_owned(),
        body: body.to_vec(),
    });
    let mut config = host_config(dir.path());
    config.store.faults = hook.clone();
    let host = start(config).await?;
    let id = register(&host, dir.path(), body).await?;
    aged(dir.path(), &id)?;
    let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
    hook.armed.store(true, Ordering::SeqCst);
    let swept = host.store().object_gc_sweep(scan).await;
    let producer = hook
        .producer
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let published = producer
        .ok_or("in-sweep Committed hook did not start a producer")?
        .join()
        .map_err(|_| "producer panicked")?;
    let report = swept?;
    let premature = hook.returned_in_sweep.load(Ordering::SeqCst);
    assert!(host.shutdown().await);
    assert_eq!(report.collected, vec![id[..64].to_owned()]);
    assert!(
        !premature,
        "put returned a canonical object before sweep completed its unlink"
    );
    let published = published?;
    assert!(published.published_canonical());
    assert_eq!(published.as_str(), &id[..64]);
    assert_eq!(hoh_core::objects::get(dir.path(), &published)?, body);
    Ok(())
}
#[derive(Debug, Default)]
struct GcRootWork {
    refreshes: std::sync::atomic::AtomicUsize,
    artifact_rows_scanned: std::sync::atomic::AtomicUsize,
    batches: std::sync::atomic::AtomicUsize,
}
impl hoh_core::persistence::FaultHooks for GcRootWork {
    fn object_gc_refreshed(&self) {
        self.refreshes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn object_gc_artifact_scan(&self, rows: usize) {
        self.artifact_rows_scanned
            .fetch_add(rows, std::sync::atomic::Ordering::SeqCst);
    }
    fn before_job(&self, job: &'static str) {
        if job == "ObjectGcSweep" {
            self.batches
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
async fn gc_many_roots_and_batches() -> Result<(usize, usize, usize), Box<dyn std::error::Error>> {
    use std::sync::{Arc, atomic::Ordering};
    let dir = tempfile::tempdir()?;
    let work = Arc::new(GcRootWork::default());
    let mut config = host_config(dir.path());
    config.store.faults = work.clone();
    let host = start(config).await?;
    let protected = seed_roots(&host, dir.path()).await?;
    let mut orphans = Vec::new();
    for n in 0..97 {
        let id = register(
            &host,
            dir.path(),
            format!("root scan cost orphan {n}").as_bytes(),
        )
        .await?;
        aged(dir.path(), &id)?;
        orphans.push(id[..64].to_owned());
    }
    for (_, sha) in &protected {
        aged(dir.path(), sha)?;
    }
    work.refreshes.store(0, Ordering::SeqCst);
    work.artifact_rows_scanned.store(0, Ordering::SeqCst);
    work.batches.store(0, Ordering::SeqCst);
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert_eq!(
        report
            .collected
            .iter()
            .collect::<std::collections::BTreeSet<_>>(),
        orphans.iter().collect()
    );
    for (_, sha) in &protected {
        assert_eq!(
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), sha)?)?.0,
            *sha
        );
    }
    assert!(host.shutdown().await);
    assert_eq!(
        work.batches.load(Ordering::SeqCst),
        4,
        "deletion still yields every 32 candidates"
    );
    Ok((
        work.refreshes.load(Ordering::SeqCst),
        work.artifact_rows_scanned.load(Ordering::SeqCst),
        protected.len() + orphans.len(),
    ))
}

// M4T03S4-101: whole authority/document closure work belongs to the collection, not each deletion batch.
#[tokio::test]
async fn test_064_03_root_refresh_once_per_sweep() -> R {
    let (refreshes, _, _) = gc_many_roots_and_batches().await?;
    assert_eq!(
        refreshes, 1,
        "root refresh repeated for every 32 candidates"
    );
    Ok(())
}

// M4T03S4-201: count visited artifacts, including unindexed rows, rather than using a machine timing bound.
#[tokio::test]
async fn test_064_03_path_roots_scan_artifacts_once() -> R {
    let (_, scanned, artifacts) = gc_many_roots_and_batches().await?;
    assert!(
        scanned <= artifacts,
        "path roots rescanned artifacts: {scanned} visits for at most {artifacts} rows"
    );
    Ok(())
}
// M4T03S4-101/201: a reused closure must be invalidated if another writer job adds roots between batches.
#[tokio::test]
async fn test_064_03_roots_committed_between_batches_stay_protected() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    #[derive(Debug, Default)]
    struct BetweenBatches {
        armed: AtomicBool,
        commits: AtomicUsize,
        gate: GcVerifyBarrier,
    }
    impl hoh_core::persistence::FaultHooks for BetweenBatches {
        fn at(&self, job: &'static str, point: hoh_core::persistence::WritePoint) {
            if self.armed.load(Ordering::SeqCst)
                && job == "ObjectGcSweep"
                && point == hoh_core::persistence::WritePoint::Committed
                && self.commits.fetch_add(1, Ordering::SeqCst) == 1
            {
                // Writer-loop Committed, after the first batch has unlinked its 32 objects.
                self.gate.object_gc_verifying("");
            }
        }
    }
    let dir = tempfile::tempdir()?;
    let barrier = Arc::new(BetweenBatches::default());
    let mut config = host_config(dir.path());
    config.store.faults = barrier.clone();
    let host = Arc::new(start(config).await?);
    let mut objects = Vec::new();
    for n in 0..65 {
        let id = register(&host, dir.path(), format!("between batches {n}").as_bytes()).await?;
        aged(dir.path(), &id)?;
        objects.push(id);
    }
    barrier.armed.store(true, Ordering::SeqCst);
    let owner = host.clone();
    let root = dir.path().to_owned();
    let collector = tokio::spawn(async move { owner.store().collect_objects(&root, GRACE).await });
    if tokio::time::timeout(
        std::time::Duration::from_secs(10),
        barrier.gate.entered.notified(),
    )
    .await
    .is_err()
    {
        barrier.gate.release();
        collector.await??;
        return Err("first batch did not finish".into());
    }
    let remaining = objects
        .iter()
        .filter(|id| dir.path().join(&id[65..]).exists())
        .collect::<Vec<_>>();
    let refs = remaining
        .iter()
        .map(|id| serde_json::json!({"sha256":&id[..64],"path":&id[65..]}))
        .collect::<Vec<_>>();
    let committed = {
        let commit = host.store().commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: host.project_id.clone(),
                event_id: "between-batches-root".into(),
                run_id: None,
                kind: hoh_core::kinds::ProducedEventKind::AttemptArtifacts,
                payload: serde_json::json!({"items":refs}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        });
        tokio::pin!(commit);
        // Poll once to enqueue the commit while the previous sweep is still replying. The next sweep cannot
        // be submitted yet, so this command is ahead of it in the sole writer's FIFO (no sleeps/scheduling guess).
        let premature = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(commit.as_mut(), cx))
        })
        .await;
        barrier.gate.release();
        match premature {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => commit.await,
        }
    };
    let report = collector.await??;
    committed?;
    assert_eq!(remaining.len(), 33);
    assert_eq!(report.collected.len(), 32, "{report:?}");
    for id in remaining {
        assert_eq!(
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), &id[..64])?)?
                .0,
            id[..64]
        );
        assert!(
            !host
                .store()
                .reader()?
                .artifact(id)?
                .ok_or("registered root")?
                .collected
        );
    }
    let host = Arc::try_unwrap(host).map_err(|_| "collector holds host")?;
    assert!(host.shutdown().await);
    Ok(())
}

// M4T03S4-201: the map's refresh must include path registrations committed after the mark snapshot.
#[tokio::test]
async fn test_064_03_path_root_registered_after_mark_is_protected() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let body = b"path alias committed after the root map was built";
    let id = register(&host, dir.path(), body).await?;
    aged(dir.path(), &id)?;
    let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
    let alias = ".hoh/baseline-alias.log";
    std::fs::write(dir.path().join(alias), body)?;
    host.store()
        .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
            text_kind: None,
            sha256: id[..64].into(),
            path: alias.into(),
            bytes: body.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "path-alias".into(),
        }])
        .await?;
    host.store()
        .commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: host.project_id.clone(),
                event_id: "new-path-root".into(),
                run_id: None,
                kind: hoh_core::kinds::ProducedEventKind::RunBaselineTests,
                payload: serde_json::json!({"commands":[{"log":alias}]}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        })
        .await?;
    let report = host.store().object_gc_sweep(scan).await?;
    let references = host.store().reader()?.debug_object_references()?;
    let collected = host
        .store()
        .reader()?
        .artifact(&id)?
        .ok_or("registered object")?
        .collected;
    assert!(host.shutdown().await);
    assert!(report.collected.is_empty(), "{report:?}");
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert!(!collected);
    assert!(
        references
            .iter()
            .any(|(kind, owner, sha)| kind == "run.baseline_tests"
                && owner == "new-path-root"
                && sha == &id[..64])
    );
    assert_eq!(hoh_core::objects::get(dir.path(), &id[..64])?, body);
    Ok(())
}

// M4T03S4-100: optional evidence does not make a non-object finding a valid empty root set.
#[tokio::test]
async fn test_064_03_non_object_report_finding_keeps_orphans() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let raw = register(&host, dir.path(), b"malformed finding session").await?;
    let reference = |id: &str| serde_json::json!({"sha256":&id[..64],"path":&id[65..]});
    let report = serde_json::json!({
        "schema_version":"1.1","role":"reviewer","session_id":"malformed-finding",
        "candidate_id":format!("CAND-{}", "a".repeat(64)),"spec_sha256":"b".repeat(64),
        "status":"FAIL","scope":["fixture"],"raw_session":reference(&raw),
        "native_attempt":reference(&raw),"findings":[null]
    });
    assert!(hoh_core::verification::report::conforms(&report).is_err());
    let report = register(&host, dir.path(), &serde_json::to_vec(&report)?).await?;
    let orphan = register(&host, dir.path(), b"retain on malformed finding").await?;
    host.store()
        .commit(hoh_core::persistence::Commit {
            events: vec![hoh_core::persistence::NewEvent {
                project_id: host.project_id.clone(),
                event_id: "non-object-finding".into(),
                run_id: None,
                kind: hoh_core::kinds::ProducedEventKind::ReportRejected,
                payload: serde_json::json!({"report":reference(&report)}),
                intent: hoh_core::persistence::Intent::Progress,
            }],
            ..Default::default()
        })
        .await?;
    for id in [&raw, &report, &orphan] {
        aged(dir.path(), id)?;
    }
    let gc = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(host.shutdown().await);
    assert!(
        gc.collected.is_empty(),
        "malformed report must retain objects: {gc:?}"
    );
    assert!(
        gc.diagnostics.iter().any(|d| d.contains("finding")),
        "{gc:?}"
    );
    for id in [&raw, &report, &orphan] {
        assert_eq!(
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), &id[..64])?)?
                .0,
            id[..64]
        );
    }
    Ok(())
}
// M4T03S4-102/204: a legacy/deserialized registration has no text metadata; GET is still a read.
#[tokio::test]
async fn artifact_unclassified_get_survives_busy_and_full_metadata_writer() -> R {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug, Default)]
    struct MetadataFailure {
        mode: AtomicUsize,
        calls: AtomicUsize,
    }
    impl hoh_core::persistence::FaultHooks for MetadataFailure {
        fn before_commit(&self) -> Result<(), hoh_core::persistence::PersistError> {
            match self.mode.load(Ordering::SeqCst) {
                1 => {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    Err(hoh_core::persistence::PersistError::Busy(
                        "metadata busy fault".into(),
                    ))
                }
                2 => {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    Err(hoh_core::persistence::PersistError::Full(
                        "metadata disk full fault".into(),
                    ))
                }
                _ => Ok(()),
            }
        }
    }
    let dir = tempfile::tempdir()?;
    let faults = Arc::new(MetadataFailure::default());
    let mut config = host_config(dir.path());
    config.store.faults = faults.clone();
    let host = start(config).await?;
    let bytes = b"committed bytes remain readable without a metadata write";
    let sha = hoh_core::objects::put_checked(dir.path(), bytes, 0, None)?;
    let path = hoh_core::objects::relative_path(&sha);
    let id = format!("{sha}:{path}");
    host.store()
        .debug_register_artifacts(vec![hoh_core::persistence::ArtifactRow {
            // Historic digests carry neither a publication reservation nor text classification.
            text_kind: None,
            sha256: sha.to_string().into(),
            path,
            bytes: bytes.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "legacy".into(),
        }])
        .await?;
    drop(sha);
    assert_eq!(
        host.store()
            .reader()?
            .artifact(&id)?
            .ok_or("legacy row")?
            .text_kind,
        None
    );
    let mut results = Vec::new();
    for mode in [1, 2] {
        faults.mode.store(mode, Ordering::SeqCst);
        results.push(get(&host, &id, "").await?);
        assert_eq!(
            host.store()
                .reader()?
                .artifact(&id)?
                .ok_or("legacy row")?
                .text_kind,
            None
        );
    }
    faults.mode.store(0, Ordering::SeqCst);
    let retry = get(&host, &id, "").await?;
    let text = host
        .store()
        .reader()?
        .artifact(&id)?
        .ok_or("legacy row")?
        .text_kind;
    assert!(host.shutdown().await);
    assert_eq!(
        faults.calls.load(Ordering::SeqCst),
        2,
        "both writer failures were exercised"
    );
    for (status, head, body) in results.into_iter().chain([retry]) {
        assert_eq!(
            status, 200,
            "classification failure blocked GET: {head} {body:?}"
        );
        assert_eq!(body, bytes);
        assert!(
            head.to_ascii_lowercase()
                .contains(&format!("etag: \"{}\"", &id[..64]))
        );
    }
    assert_eq!(
        text.as_deref(),
        Some("text"),
        "a later successful GET records classification"
    );
    Ok(())
}

// M4T03S4-205: RFC 9110 §14.1.2 names the range unit a case-insensitive token. Only the unit's case changes;
// every other Range answer (syntax, suffix range, unknown unit, lists, whitespace, signs) stays as before.
#[tokio::test]
async fn test_064_03_artifact_range_unit_is_case_insensitive() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let id = register(&host, dir.path(), b"0123456789").await?;
    for (unit, spec, content_range, body) in [
        ("Bytes", "2-4", "bytes 2-4/10", b"234".as_slice()),
        ("BYTES", "2-4", "bytes 2-4/10", b"234"),
        ("bYtEs", "-3", "bytes 7-9/10", b"789"),
        ("bytes", "2-4", "bytes 2-4/10", b"234"),
    ] {
        let (status, head, received) =
            get(&host, &id, &format!("Range: {unit}={spec}\r\n")).await?;
        assert_eq!(status, 206, "{unit}={spec}: {head}");
        assert_eq!(received, body, "{unit}={spec}");
        assert!(
            head.contains(&format!("content-range: {content_range}")),
            "{head}"
        );
        assert!(head.contains(&format!("etag: \"{}\"", &id[..64])), "{head}");
    }
    for value in [
        "items=0-1",
        "Bytes =0-1",
        "Bytes=0-1,4-5",
        "byte=0-1",
        "bytesx=0-1",
        "Bytes=+1-2",
        "Bytes=10-",
        "Bytes=4-2",
    ] {
        let (status, head, bytes) = get(&host, &id, &format!("Range: {value}\r\n")).await?;
        assert_eq!(status, 416, "{value}: {head}");
        assert!(
            head.contains("content-range: bytes */10"),
            "{value}: {head}"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes)?["code"],
            "ARTIFACT_RANGE_INVALID",
            "{value}"
        );
    }
    assert!(host.shutdown().await);
    Ok(())
}

/// Runs `statements` against the test's own database through a second connection, as `seed_roots` does.
async fn external_sql(project: &std::path::Path, statements: &str) -> R {
    let script = format!(
        "import sqlite3,sys\nc=sqlite3.connect(sys.argv[1], timeout=10)\n{statements}\nc.commit()\n"
    );
    let output = std::process::Command::new("python3")
        .args(["-c", &script])
        .arg(project.join(".hoh/state.db"))
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

// M4T03S4-203: one unresolved root is reported once per round, whether the mark noticed it or the sweep's refresh
// of the authority tables did; B batches never print one diagnosis more than once.
#[tokio::test]
async fn test_064_03_object_diagnostics_are_reported_once_per_round() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    seed_roots(&host, dir.path()).await?;
    external_sql(
        dir.path(),
        "c.execute(\"INSERT INTO effects(effect_key,attempt_id,state,artifact_sha256) \
         VALUES('gc-invalid-effect','gc-attempt','COMMITTED','not-a-digest')\")",
    )
    .await?;
    let report = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(host.shutdown().await);
    let mut unique = report.diagnostics.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        report.diagnostics.len(),
        "a diagnostic repeats within one round: {report:?}"
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.contains("gc-invalid-effect"))
            .count(),
        1,
        "{report:?}"
    );
    assert!(report.collected.is_empty(), "{report:?}");
    Ok(())
}

// M4T03S4-208: an unregistered or damaged object is listed in full once per process; later rounds of the same host
// summarise the ones already listed and still list anything new in full.
#[tokio::test]
async fn test_064_03_repeated_object_diagnostics_are_listed_once_per_process() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let damaged = register(&host, dir.path(), b"sealed originally").await?;
    std::fs::write(
        hoh_core::objects::object_path(dir.path(), &damaged[..64])?,
        b"same size corrupt",
    )?;
    aged(dir.path(), &damaged)?;
    let unregistered = |bytes: &[u8]| {
        let sha = hoh_core::objects::put_checked(dir.path(), bytes, 0, None)?;
        aged(dir.path(), &sha)?;
        Ok::<_, Box<dyn std::error::Error>>(hoh_core::objects::relative_path(&sha))
    };
    let first_path = unregistered(b"unregistered final object")?;
    let listed = vec![
        format!("unsealed or damaged object retained: {}", &damaged[65..]),
        format!("unregistered content-addressed object retained: {first_path}"),
    ];
    let summary =
        "2 unregistered or damaged objects retained were reported earlier in this process"
            .to_owned();
    let first = host.store().collect_objects(dir.path(), GRACE).await?;
    // Directory enumeration order is the file system's; the two lines are compared as a set.
    let mut listed = listed;
    listed.sort();
    let mut first_lines = first.diagnostics.clone();
    first_lines.sort();
    assert_eq!(first_lines, listed, "{first:?}");
    let second = host.store().collect_objects(dir.path(), GRACE).await?;
    let later_path = unregistered(b"another unregistered object")?;
    let third = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(host.shutdown().await);
    assert!(
        first.collected.is_empty() && second.collected.is_empty() && third.collected.is_empty(),
        "{first:?} {second:?} {third:?}"
    );
    assert_eq!(second.diagnostics, vec![summary.clone()], "{second:?}");
    assert_eq!(
        third.diagnostics,
        vec![
            format!("unregistered content-addressed object retained: {later_path}"),
            summary
        ],
        "{third:?}"
    );
    assert!(hoh_core::objects::object_path(dir.path(), &damaged[..64])?.exists());
    assert!(dir.path().join(&first_path).exists());
    Ok(())
}

// LOW9-R-101: a mark that never delivers a report must not consume the once-per-process listing. The next
// delivered round lists the path in full (reviewer probe P208: scan, drop, then collect).
#[tokio::test]
async fn test_064_03_unreported_round_lists_the_retained_path_next() -> R {
    let dir = tempfile::tempdir()?;
    let host = host(dir.path()).await?;
    let path = {
        let sha = hoh_core::objects::put_checked(
            dir.path(),
            b"unregistered until a report is delivered",
            0,
            None,
        )?;
        aged(dir.path(), &sha)?;
        let path = hoh_core::objects::relative_path(&sha);
        drop(sha);
        path
    };
    let abandoned = host.store().object_gc_scan(dir.path(), GRACE).await?;
    drop(abandoned);
    let second = host.store().collect_objects(dir.path(), GRACE).await?;
    assert!(host.shutdown().await);
    assert!(dir.path().join(&path).exists());
    assert!(
        second.diagnostics.iter().any(|d| d.contains(&path)),
        "the unregistered object's path was never reported in this process: {second:?}"
    );
    Ok(())
}

// M4T03S4-202: a manifest-type root that lands after the mark is resolved inside the sweep (bounded per sweep), so an
// active project's round still collects instead of waiting for an idle window. A document whose file changed and no
// longer matches its digest retains everything with a diagnostic; more new documents than one sweep resolves defers
// to a fresh scan as before.
#[tokio::test]
async fn test_064_03_manifest_root_after_mark_is_resolved_in_sweep() -> R {
    for case in ["new", "touched", "corrupt", "over-bound"] {
        let dir = tempfile::tempdir()?;
        let host = host(dir.path()).await?;
        seed_roots(&host, dir.path()).await?;
        let orphan = register(&host, dir.path(), b"orphan while a manifest root lands").await?;
        aged(dir.path(), &orphan)?;
        let count = if case == "over-bound" { 65 } else { 1 };
        let mut manifests = Vec::new();
        for n in 0..count {
            // Distinct valid bodies give distinct digests; none names a real object.
            let body = format!(
                r#"{{"schema_version":"1.1","checks":[],"acceptance":[],"independent_reports":[],"note":"late manifest {n}"}}"#
            );
            manifests.push(register(&host, dir.path(), body.as_bytes()).await?);
        }
        let release_rows = || {
            let mut sql = String::new();
            for (n, id) in manifests.iter().enumerate() {
                sql.push_str(&format!(
                    "c.execute(\"INSERT INTO releases(release_id,run_id,candidate_id,profile,status,manifest_sha256,created_at) \
                     VALUES('gc-late-release-{n}','gc-run','gc-candidate','v1','INCOMPLETE','{}','2026-01-01T00:00:00Z')\")\n",
                    &id[..64]
                ));
            }
            sql
        };
        if case == "touched" || case == "corrupt" {
            external_sql(dir.path(), &release_rows()).await?;
        }
        let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
        if case == "new" || case == "over-bound" {
            external_sql(dir.path(), &release_rows()).await?;
        }
        let path = hoh_core::objects::object_path(dir.path(), &manifests[0][..64])?;
        match case {
            "touched" => std::fs::File::options()
                .write(true)
                .open(&path)?
                .set_times(std::fs::FileTimes::new().set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(GC_BIRTH),
                ))?,
            "corrupt" => std::fs::write(&path, b"{\"schema_version\":\"1.1\"}")?,
            _ => {}
        }
        let report = host.store().object_gc_sweep(scan).await?;
        let references = host.store().reader()?.debug_object_references()?;
        assert!(host.shutdown().await);
        let orphan_kept = hoh_core::objects::object_path(dir.path(), &orphan[..64])?.exists();
        match case {
            "new" | "touched" => {
                assert!(report.diagnostics.is_empty(), "{case}: {report:?}");
                assert_eq!(report.collected, vec![orphan[..64].to_owned()], "{case}");
                assert!(!orphan_kept, "{case}");
                for (n, id) in manifests.iter().enumerate() {
                    assert!(
                        hoh_core::objects::object_path(dir.path(), &id[..64])?.exists(),
                        "{case}: root {n} deleted"
                    );
                    assert!(
                        references.iter().any(|(kind, owner, sha)| kind == "release"
                            && owner == &format!("gc-late-release-{n}")
                            && sha == &id[..64]),
                        "{case}: root {n} not indexed"
                    );
                }
            }
            "corrupt" => {
                assert!(report.collected.is_empty(), "{report:?}");
                assert!(orphan_kept);
                assert!(
                    report
                        .diagnostics
                        .iter()
                        .any(|d| d.contains("digest mismatch")),
                    "{report:?}"
                );
            }
            "over-bound" => {
                assert!(report.collected.is_empty(), "{report:?}");
                assert!(orphan_kept);
                assert!(
                    report.diagnostics.iter().any(|d| d.contains("fresh scan")),
                    "{report:?}"
                );
            }
            _ => unreachable!(),
        }
    }
    // LOW9-R-100: the cases above keep a late manifest that names nothing. These name a past-grace
    // registered orphan directly and another through a nested report finding, and resolve exactly 64
    // late documents (reviewer probe P202).
    for case in ["named", "bound-64"] {
        let dir = tempfile::tempdir()?;
        let host = host(dir.path()).await?;
        seed_roots(&host, dir.path()).await?;
        let unrelated = register(&host, dir.path(), b"unrelated past-grace orphan").await?;
        aged(dir.path(), &unrelated)?;
        let direct = register(
            &host,
            dir.path(),
            format!("direct target of {case}").as_bytes(),
        )
        .await?;
        aged(dir.path(), &direct)?;
        let reference =
            |id: &str| format!(r#"{{"sha256":"{}","path":"{}"}}"#, &id[..64], &id[65..]);
        // bound-64 names only `direct`. An extra unreferenced orphan would be collected too.
        let (manifests, nested) = if case == "named" {
            let nested_target =
                register(&host, dir.path(), b"nested target of a late report").await?;
            aged(dir.path(), &nested_target)?;
            let body = format!(
                r#"{{"schema_version":"1.0","findings":[{{"evidence":[{}]}}]}}"#,
                reference(&nested_target)
            );
            let report = register(&host, dir.path(), body.as_bytes()).await?;
            aged(dir.path(), &report)?;
            let manifest = format!(
                r#"{{"schema_version":"1.1","checks":[],"acceptance":[],"independent_reports":[{{"artifact":{}}}],"release_artifact":{}}}"#,
                reference(&report),
                reference(&direct)
            );
            let manifest = register(&host, dir.path(), manifest.as_bytes()).await?;
            (vec![manifest], Some((nested_target, report)))
        } else {
            let mut manifests = Vec::new();
            for n in 0..64 {
                let extra = if n == 0 {
                    format!(r#","release_artifact":{}"#, reference(&direct))
                } else {
                    String::new()
                };
                let body = format!(
                    r#"{{"schema_version":"1.1","checks":[],"acceptance":[],"independent_reports":[],"note":"late bound {n}"{extra}}}"#
                );
                manifests.push(register(&host, dir.path(), body.as_bytes()).await?);
            }
            (manifests, None)
        };
        let scan = host.store().object_gc_scan(dir.path(), GRACE).await?;
        let mut sql = String::new();
        for (n, id) in manifests.iter().enumerate() {
            sql.push_str(&format!(
                "c.execute(\"INSERT INTO releases(release_id,run_id,candidate_id,profile,status,manifest_sha256,created_at) \
                 VALUES('gc-named-release-{n}','gc-run','gc-candidate','v1','INCOMPLETE','{}','2026-01-01T00:00:00Z')\")\n",
                &id[..64]
            ));
        }
        external_sql(dir.path(), &sql).await?;
        let report = host.store().object_gc_sweep(scan).await?;
        assert!(host.shutdown().await);
        let kept = |id: &str| dir.path().join(&id[65..]).exists();
        assert!(
            kept(&direct),
            "{case}: an object named only by a late manifest was deleted: {report:?}"
        );
        if let Some((nested_target, nested_report)) = &nested {
            assert!(
                kept(nested_target),
                "{case}: an object named only by a nested late report was deleted: {report:?}"
            );
            assert!(
                kept(nested_report),
                "{case}: a nested report named only by a late manifest was deleted: {report:?}"
            );
        }
        assert!(report.diagnostics.is_empty(), "{case}: {report:?}");
        assert_eq!(
            report.collected,
            vec![unrelated[..64].to_owned()],
            "{case}: {report:?}"
        );
    }
    Ok(())
}

#[test]
fn host_log_repartition_child() -> R {
    let Some(root) = std::env::var_os("HOH_S4_LOG_REPARTITION_CHILD") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let rchar = || -> Result<u64, Box<dyn std::error::Error>> {
        let text = std::fs::read_to_string("/proc/self/io")?;
        Ok(text
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .ok_or("rchar in /proc/self/io")?
            .trim()
            .parse::<u64>()?)
    };
    let before = rchar()?;
    let log = hoh_app::host::log::RotatingLog::open(&root.join("host.log"), 64 * 1024, 4)?;
    let read = rchar()? - before;
    drop(log);
    if read > 1 << 20 {
        return Err(format!(
            "repartitioning a 24 MiB host.log for four 64 KiB segments read {read} bytes"
        )
        .into());
    }
    Ok(())
}

// M4T03S4-211: the first start after an upgrade repartitions an oversized old host.log from the first segment
// boundary that can survive, not from byte zero (measured with the child's own read accounting, not a clock).
#[test]
fn test_064_03_log_repartition_reads_only_the_kept_tail() -> R {
    const SEGMENT: usize = 64 * 1024;
    const BLOCKS: usize = 384;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.log");
    let mut bytes = Vec::with_capacity(BLOCKS * SEGMENT + 100);
    for block in 0..BLOCKS {
        bytes.extend(std::iter::repeat_n((block % 250 + 1) as u8, SEGMENT));
    }
    bytes.extend([0xEE; 100]);
    std::fs::write(&path, &bytes)?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "host_log_repartition_child", "--nocapture"])
        .env("HOH_S4_LOG_REPARTITION_CHILD", dir.path())
        .output()?;
    assert!(
        output.status.success(),
        "child: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // 385 stream segments of the old file; the last four survive, split at the stream's own boundaries.
    let offset = (BLOCKS - 3) * SEGMENT;
    assert_eq!(std::fs::read(&path)?, &bytes[bytes.len() - 100..]);
    for n in 1..=3 {
        let from = offset + (3 - n) * SEGMENT;
        assert_eq!(
            std::fs::read(dir.path().join(format!("host.log.{n}")))?,
            &bytes[from..from + SEGMENT],
            "host.log.{n}"
        );
    }
    assert!(!dir.path().join("host.log.4").exists());
    Ok(())
}
