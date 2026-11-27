//! REQ-064 slice 4: production object/log lifecycle, isolated fixtures and explicit fault seams.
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
    for n in 0..6u8 {
        writer.write_all(&vec![n; segment as usize])?;
    }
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
    let expected = host.store().debug_seed_object_roots().await?;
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
        assert!(
            references.iter().any(|r| &r.2 == sha),
            "{label}: reference index missing {sha}"
        );
        let (actual, _) =
            hoh_core::objects::hash_file(&hoh_core::objects::object_path(dir.path(), sha)?)?;
        assert_eq!(&actual, sha, "{label}: referenced bytes changed");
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
}
impl hoh_core::persistence::FaultHooks for KillAtGc {
    fn at(&self, job: &'static str, point: hoh_core::persistence::WritePoint) {
        if job == "ObjectGcSweep" && point == self.point {
            let record = serde_json::json!({"pid":std::process::id(),"start":std::fs::read_to_string(format!("/proc/{}/stat",std::process::id())).ok(),"point":format!("{point:?}")});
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
    let mut config = host_config(&root);
    config.store.faults = std::sync::Arc::new(KillAtGc {
        point,
        root: root.clone(),
    });
    let host = hoh_app::host::Host::start(config).await?;
    host.store().collect_objects(&root, GRACE).await?;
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
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "gc_kill_child", "--nocapture"])
            .env("HOH_S4_GC_CHILD", dir.path())
            .env("HOH_S4_GC_POINT", point)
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
        let mut options = host_config(dir.path()).store;
        options.clock = Some(hoh_core::persistence::StoreClock(std::sync::Arc::new(
            GcClock(std::sync::atomic::AtomicU64::new(GC_BIRTH + 49 * 3600)),
        )));
        let store = hoh_core::persistence::Store::open(&dir.path().join(".hoh/state.db"), options)?;
        assert_eq!(
            store.reader()?.artifact(&id)?.ok_or("artifact")?.collected,
            point == "after",
            "before commit rolls back; after commit retains tombstone"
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
