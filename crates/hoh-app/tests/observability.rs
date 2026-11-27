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

