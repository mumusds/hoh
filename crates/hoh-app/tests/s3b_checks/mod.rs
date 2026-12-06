//! Pure checks for the four-path gate. These names are not `test_015_02_*`: a path test earns that
//! name only once every clause it names has run on all four manifest paths.

use super::keyboard::transport::{self, Kind};
use super::pty::R;
use serde_json::{Value, json};

fn row() -> Value {
    json!([{"sent": "0d", "received": "0d"}])
}

fn manifest(platform: &str) -> Value {
    json!({
        "platform": platform,
        "paths": {
            "direct": {"delivery": row()},
            "ssh": {"delivery": row()},
            "tmux": {"delivery": row()},
            "ssh-tmux": {"delivery": row()},
        }
    })
}

#[test]
fn s3b_gate_rejects_a_missing_check_id() {
    let platform = "ubuntu-26.04-x86_64";
    let problem = transport::gate_problem(None, &manifest(platform), platform);
    assert!(
        problem.is_some(),
        "missing HOH_CHECK_ID must not pass: {problem:?}"
    );
}

#[test]
fn s3b_gate_rejects_a_missing_manifest_path() {
    let platform = "ubuntu-26.04-x86_64";
    let mut doc = manifest(platform);
    doc["paths"].as_object_mut().expect("paths").remove("ssh");
    let problem = transport::gate_problem(Some("tui-pty"), &doc, platform);
    assert!(
        problem.as_deref().is_some_and(|p| p.contains("ssh")),
        "a manifest without ssh must fail, got {problem:?}"
    );
}

#[test]
fn s3b_gate_accepts_the_four_paths() {
    let platform = "ubuntu-26.04-x86_64";
    assert_eq!(
        transport::gate_problem(Some("tui-pty"), &manifest(platform), platform),
        None
    );
}

#[test]
fn s3b_skipped_keyboard_case_fails_the_set() {
    transport::clear_active();
    for name in [
        "multiline",
        "shift-enter",
        "escape-timing",
        "layers",
        "history",
        "noops",
        "rearm",
        "palette-cancel",
        "detach-cancel",
        "armed-list",
        "rejected-paste",
        "rejected-history",
        "bounded-paste",
    ] {
        transport::finished(name);
    }
    let missing = transport::missing_cases(&[
        "multiline",
        "shift-enter",
        "escape-timing",
        "layers",
        "history",
        "noops",
        "rearm",
        "palette-cancel",
        "detach-cancel",
        "armed-list",
        "rejected-paste",
        "rejected-history",
        "bounded-paste",
    ]);
    assert_eq!(missing, vec!["ctrl-c"]);
    assert!(
        transport::assert_cases().is_err(),
        "a set that skipped ctrl-c must fail"
    );
    transport::clear_active();
}

#[test]
fn s3b_wrong_delivery_row_fails() {
    let committed = json!([{"sent": "0d", "received": "0d"}]);
    let problem = transport::table_diff(&committed, &[("0d", "0a")]);
    assert!(
        problem.is_some(),
        "a rewritten row must not match the committed table"
    );
    assert_eq!(transport::table_diff(&committed, &[("0d", "0d")]), None);
}

/// CI (and any machine without this platform's fixture) has nothing to compare. A present fixture
/// must satisfy the same gate the matrix panics on. No `test_015_02` name: this is not the matrix.
#[test]
fn s3b_smoke_manifest_when_present() -> R {
    let platform = transport::platform_id()?;
    let path = transport::manifest_path(&platform);
    if !path.is_file() {
        eprintln!(
            "s3b smoke: no platform manifest for {platform} at {}",
            path.display()
        );
        return Ok(());
    }
    let doc: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    if let Some(problem) = transport::gate_problem(Some("tui-pty"), &doc, &platform) {
        return Err(problem.into());
    }
    Ok(())
}

/// The unpacked sshd the SSH paths use. Fails when the recorded digest does not match the file.
#[test]
fn s3b_smoke_test_sshd_digest() -> R {
    let infra: Value = serde_json::from_slice(&std::fs::read(transport::infra_path())?)?;
    let sshd = infra["test_sshd"]["sshd"]["path"]
        .as_str()
        .ok_or("test-infra.json has no test sshd")?;
    let want = infra["test_sshd"]["sshd"]["sha256"]
        .as_str()
        .ok_or("test sshd digest")?;
    let got = super::world::sha256_hex(&std::fs::read(sshd)?);
    assert_eq!(got, want, "unpacked sshd digest");
    Ok(())
}

/// T07S3B-R-100: the wrapper's files are named by an absolute path, whatever the test's cwd.
#[test]
fn s3b_fix1_owned_temp_is_absolute() -> R {
    let path = transport::owned_temp_path()?;
    assert!(
        path.is_absolute(),
        "OwnedTemp path {} is relative",
        path.display()
    );
    Ok(())
}

/// T07S3B-R-100/R-212: every path's recorder starts and reports through the wrapper: the tmux pane
/// (its own cwd) and the SSH remote (its login directory) find the pane script and pid file. No
/// TEST id: this is the transport smoke CI runs, not the matrix.
#[test]
fn s3b_fix1_measure_reaches_the_recorder_on_every_path() -> R {
    for kind in [
        Kind::Direct,
        Kind::Tmux { mouse: false },
        Kind::Ssh,
        Kind::SshTmux { mouse: false },
    ] {
        let rows = transport::measure(kind).map_err(|e| format!("{}: {e}", kind.id()))?;
        assert_eq!(rows.len(), 21, "{} rows", kind.id());
        // Plain text is never rewritten by any wrapper.
        let chinese = rows
            .iter()
            .find(|(sent, _)| sent.as_slice() == "甲".as_bytes())
            .ok_or("no 甲 row")?;
        assert_eq!(chinese.1, "甲".as_bytes(), "{}", kind.id());
        eprintln!("s3b smoke: {} measured {} rows", kind.id(), rows.len());
    }
    Ok(())
}

/// Measures and writes this platform's delivery tables, metadata and not-applicable clauses. A tool,
/// not a check: ignored unless asked for (`HOH_S3B_WRITE_MANIFEST=1 ... -- --ignored --exact`), so a
/// run without the switch is neither a pass nor a measurement (T07S3B-R-214).
#[test]
#[ignore = "records the platform manifest: HOH_S3B_WRITE_MANIFEST=1, --ignored"]
fn s3b_record_delivery_tables() -> R {
    if std::env::var_os("HOH_S3B_WRITE_MANIFEST").is_none() {
        return Err("set HOH_S3B_WRITE_MANIFEST=1 to record the platform manifest".into());
    }
    for kind in [
        Kind::Direct,
        Kind::Tmux { mouse: false },
        Kind::Ssh,
        Kind::SshTmux { mouse: false },
        Kind::Tmux { mouse: true },
        Kind::SshTmux { mouse: true },
    ] {
        let rows = transport::install(kind)?;
        eprintln!(
            "s3b recorded {} {} rows (mouse {})",
            kind.id(),
            rows.len(),
            kind_mouse(kind)
        );
    }
    Ok(())
}

fn kind_mouse(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Tmux { mouse: true } | Kind::SshTmux { mouse: true }
    )
}

/// Detach leaves hoh a zombie until the test reaps it. Opening that pid's stdin is EACCES, and
/// the delivery barrier used to fail the direct Ctrl+C case after Enter had already been decoded.
#[test]
fn s3b_zombie_stdin_queue_is_empty() {
    let mut pty = super::pty::Pty::new(24, 80).expect("pty");
    let child = std::process::Command::new("/usr/bin/python3")
        .arg("-c")
        .arg("import select,tty\ntty.setraw(0)\np=select.poll()\np.register(0, select.POLLIN)\np.poll(60000)\n")
        .stdin(pty.stdio().expect("stdin"))
        .stdout(pty.stdio().expect("stdout"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("python");
    let pid = child.id();
    let start = hoh_agents::identity::start_id(pid)
        .expect("start")
        .expect("live");
    struct Reap {
        child: std::process::Child,
        start: String,
    }
    impl Drop for Reap {
        fn drop(&mut self) {
            let pid = self.child.id();
            let _ = hoh_agents::identity::signal_if_same(
                pid,
                &self.start,
                rustix::process::Signal::KILL,
            );
            let _ = self.child.wait();
        }
    }
    let reap = Reap { child, start };
    super::pty::in_input_wait(pid, std::time::Duration::from_secs(5)).expect("in poll");
    assert!(
        hoh_agents::identity::signal_if_same(pid, &reap.start, rustix::process::Signal::STOP)
            .expect("stop")
    );
    let stopped = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while super::pty::proc_state(pid).expect("state") != Some('T') {
        assert!(std::time::Instant::now() < stopped, "reader did not stop");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    pty.send(&[0x1b, b'\r']).expect("queue bytes");
    // The tty queue is not always visible on the ioctl that immediately follows the write.
    let visible = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut live;
    loop {
        let state = super::pty::proc_state(pid).expect("state");
        assert_eq!(
            state,
            Some('T'),
            "reader left the stopped state before FIONREAD"
        );
        live = super::pty::queued_pid(pid).expect("stopped queue");
        if live >= 2 || std::time::Instant::now() >= visible {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        live >= 2,
        "a stopped reader must show the queued bytes, saw {live}"
    );
    assert!(
        hoh_agents::identity::signal_if_same(pid, &reap.start, rustix::process::Signal::KILL)
            .expect("kill")
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let state = super::pty::proc_state(pid).expect("state");
        if matches!(state, Some('Z') | Some('X')) {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "reader did not become a zombie (state {state:?})"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(
        hoh_agents::identity::start_id(pid)
            .expect("stat")
            .as_deref(),
        Some(reap.start.as_str()),
        "pid was reused before the queue check"
    );
    assert_eq!(
        super::pty::queued_pid(pid).expect("zombie stdin is an empty queue, not EACCES"),
        0
    );
    drop(reap);
}

/// T07S3B-R-206: a case counts only once it reached its end (`finished`); `began` alone is not a
/// run, and a variant is recorded only with every case its path requires.
#[test]
fn s3b_fix1_206_a_case_counts_only_at_its_end_and_per_variant() {
    transport::clear_active();
    transport::began("ctrl-c");
    assert!(
        !transport::ran().iter().any(|c| c == "ctrl-c"),
        "entry is not completion"
    );
    let keyboard = [
        "multiline",
        "shift-enter",
        "escape-timing",
        "layers",
        "history",
        "noops",
        "rearm",
        "palette-cancel",
        "detach-cancel",
        "ctrl-c",
        "armed-list",
        "rejected-paste",
        "rejected-history",
        "bounded-paste",
    ];
    for name in keyboard {
        transport::finished(name);
    }
    assert!(transport::assert_cases().is_ok());
    // tmux with mouse on also needs the mouse-capture clause; the direct path the raw SGR clauses.
    let tmux_on = transport::required_cases(Kind::Tmux { mouse: true });
    assert!(tmux_on.contains(&transport::MOUSE_CAPTURE));
    let direct = transport::required_cases(Kind::Direct);
    for sgr in transport::SGR_CASES {
        assert!(direct.contains(sgr), "{sgr}");
    }
    assert!(!transport::required_cases(Kind::Ssh).contains(&transport::MOUSE_CAPTURE));
    transport::clear_active();
}

/// T07S3B-R-205: a version, digest, TERM, locale or tmux configuration that differs from the
/// manifest is drift, field by field.
#[test]
fn s3b_fix1_205_meta_drift_is_named() {
    let fresh = json!({"term": "tmux-256color", "locale": "C.UTF-8",
        "terminal": {"program": "/usr/bin/tmux", "version": "tmux 3.6", "sha256": "aa"}});
    let mut entry = fresh.clone();
    entry["delivery"] = json!([]);
    assert_eq!(transport::meta_drift(&entry, &fresh), None);
    entry["terminal"]["version"] = json!("tmux 3.5a");
    let drift = transport::meta_drift(&entry, &fresh).expect("version drift");
    assert!(drift.contains("terminal"), "{drift}");
    let mut entry = fresh.clone();
    entry["locale"] = json!("POSIX");
    assert!(transport::meta_drift(&entry, &fresh).is_some());
    let mut entry = fresh.clone();
    entry.as_object_mut().expect("object").remove("term");
    assert!(transport::meta_drift(&entry, &fresh).is_some());
}
