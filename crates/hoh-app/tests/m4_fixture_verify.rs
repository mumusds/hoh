//! The fixture preparation command run for real on small parameters (docs/adr/ADR-042.md decision 11, "F1 的测试",
//! Q-fixture-negatives): each test builds the pin's old tree and the helper, so the target is `#[ignore]` and run in
//! the foreground on a frozen candidate (`cargo test --locked -p hoh-app --test m4_fixture_verify -- --ignored`). No
//! TEST id; component, never a release measurement. The command runs through its wrapper's core function on a fixture
//! lock pair of the test's own (never the machine's D4 lock); every root and work directory is on the project disk (the
//! repository's parent directory), removed at the end.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The small fixture of R0b's minimal size: 1 run x 2 iterations, 1,000 events, 10 objects of 16 KiB.
const SMALL: &str = r#"{"runs":1,"iterations":2,"events":1000,"objects":10}"#;

fn repository() -> R<PathBuf> {
    Ok(std::fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
    )?)
}

/// A temporary directory on the project disk: `<T>/w` (the wrapper's --out, empty), `<T>/locks`, `<T>/root` (absent).
fn place(name: &str) -> R<tempfile::TempDir> {
    let repo = repository()?;
    let t = tempfile::Builder::new()
        .prefix(&format!("m4t03-f1-{name}-"))
        .tempdir_in(repo.parent().ok_or("the repository has no parent")?)?;
    std::fs::create_dir(t.path().join("w"))?;
    Ok(t)
}

/// The preparation command of the checkout `repo`, run by that checkout's wrapper core function on `<T>`'s fixture
/// locks, with `params`; bounded by `limit`.
fn prepare(repo: &Path, t: &Path, params: Option<&str>, limit: Duration) -> R<Output> {
    let package = repo.join("scripts/product/m4measure");
    let code = "import os, sys; os.closerange(3, os.sysconf('SC_OPEN_MAX')); sys.path.insert(0, sys.argv[1]); \
                import prepare_wrap; sys.exit(prepare_wrap.component(sys.argv[2:]))";
    let (w, root) = (t.join("w"), t.join("root"));
    let mut c = Command::new("python3");
    c.args(["-c", code])
        .arg(&package)
        .arg("--out")
        .arg(&w)
        .arg("--fixture-locks")
        .arg(t.join("locks"))
        .arg("--root")
        .arg(&root)
        .arg("--")
        .arg("python3")
        .arg(package.join("fixture/prepare.py"))
        .arg("--root")
        .arg(&root)
        .arg("--work")
        .arg(w.join("build"));
    if let Some(p) = params {
        c.args(["--params", p]);
    }
    c.env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn()?;
    let end = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("the preparation did not end within {} s", limit.as_secs()).into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(child.wait_with_output()?)
}

fn sha256_file(path: &Path) -> R<String> {
    let bytes = std::fs::read(path)?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The regular files under a root (relative path, bytes), and what else is there (links, other kinds).
type Listing = (Vec<(String, u64)>, Vec<String>);

/// Every regular file under `root` (relative path, bytes) and whether anything else (a link, another kind) is there.
fn listing(root: &Path) -> R<Listing> {
    let (mut files, mut other) = (Vec::new(), Vec::new());
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let rel = entry
                .path()
                .strip_prefix(root)?
                .to_string_lossy()
                .into_owned();
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                files.push((rel, entry.metadata()?.len()));
            } else {
                other.push(rel);
            }
        }
    }
    files.sort();
    Ok((files, other))
}

fn log(t: &Path, name: &str, out: &Output) -> R {
    std::fs::write(t.join(format!("{name}.stdout")), &out.stdout)?;
    std::fs::write(t.join(format!("{name}.stderr")), &out.stderr)?;
    Ok(())
}

fn assert_all(checks: &Value, context: &str) {
    for (name, ok) in checks.as_object().into_iter().flatten() {
        assert_eq!(ok, &json!(true), "{name}: {context}");
    }
}

#[test]
#[ignore = "builds the pin's old tree and the helper (minutes): run in the foreground on a frozen candidate"]
fn m4_fixture_prepare_small_writes_manifest_last() -> R {
    let repo = repository()?;
    let t = place("small")?;
    let out = prepare(&repo, t.path(), Some(SMALL), Duration::from_secs(1800))?;
    log(t.path(), "prepare", &out)?;
    let root = t.path().join("root");
    let manifest_bytes = std::fs::read(root.join("manifest.json"))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)?;
    let (files, other) = listing(&root)?;
    let listed: Vec<(String, u64)> = manifest["files"]
        .as_array()
        .ok_or("files")?
        .iter()
        .filter_map(|f| Some((f["path"].as_str()?.to_owned(), f["bytes"].as_u64()?)))
        .collect();
    let on_disk: Vec<(String, u64)> = files
        .iter()
        .filter(|(p, _)| p != "manifest.json")
        .cloned()
        .collect();
    let mut hashes_match = true;
    for f in manifest["files"].as_array().ok_or("files")? {
        let path = root.join(f["path"].as_str().ok_or("path")?);
        hashes_match &= f["sha256"].as_str() == Some(sha256_file(&path)?.as_str());
    }
    let rb = &manifest["readback"];
    let wrapper: Value = serde_json::from_slice(&std::fs::read(t.path().join("w/wrapper.json"))?)?;
    let params = json!({"runs": 1, "iterations": 2, "events": 1000, "objects": 10, "object_bytes": 16384,
        "batch_rows": 500, "batch_bytes": 1048576});
    let checks = json!({
        "exit_0": out.status.success() && wrapper["exit"] == 0 && wrapper["proof_ok"] == true,
        "manifest_and_the_listed_files_only": on_disk == listed && files.iter().any(|(p, _)| p == "manifest.json"),
        "no_tmp_no_link": !root.join("manifest.json.tmp").exists() && other.is_empty(),
        "listed_hashes_match": hashes_match,
        "build_directory_deleted": !t.path().join("w/build").exists(),
        "params_small": manifest["params"] == params,
        "readback_user_version_2": rb["user_version"] == 2 && rb["header"] == json!({"write_version": 2, "read_version": 2}),
        "readback_run_terminal": rb["runs_by_state"] == json!({"FAILED": 1}),
        "readback_iterations_closed": rb["iterations"].as_array().is_some_and(|i| i.len() == 2),
        "readback_events": rb["max_seq"].as_i64().is_some_and(|m| m >= 1000),
        "readback_objects": rb["artifacts_by_bytes"]["16384"] == 10,
        "batches_within_500": manifest["batches"]["max_rows"].as_i64().is_some_and(|m| (1..=500).contains(&m)),
        "manifest_digest_printed": String::from_utf8_lossy(&out.stdout).contains(
            &Sha256::digest(&manifest_bytes).iter().map(|b| format!("{b:02x}")).collect::<String>()),
    });
    println!(
        "small fixture: {} files, batches {}, elapsed {} s",
        listed.len(),
        manifest["batches"],
        manifest["elapsed_seconds"]
    );
    assert_all(
        &checks,
        &format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stderr),
            serde_json::to_string(&manifest["batches"])?
        ),
    );
    Ok(())
}

#[test]
#[ignore = "runs the preparation command's preflight (run with the other preparation tests)"]
fn m4_fixture_prepare_refuses_existing_root() -> R {
    let repo = repository()?;
    let t = place("existing")?;
    let root = t.path().join("root");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("keep"), b"kept")?;
    let out = prepare(&repo, t.path(), Some(SMALL), Duration::from_secs(300))?;
    log(t.path(), "prepare", &out)?;
    let (files, other) = listing(&root)?;
    let checks = json!({
        "nonzero": !out.status.success(),
        "says_exists": String::from_utf8_lossy(&out.stderr).contains("exists"),
        "root_unchanged": files == vec![("keep".to_owned(), 4)] && other.is_empty()
            && std::fs::read(root.join("keep"))? == b"kept",
        "no_build_directory": !t.path().join("w/build").exists(),
    });
    assert_all(&checks, &String::from_utf8_lossy(&out.stderr));
    Ok(())
}

#[test]
#[ignore = "clones the repository and runs the preparation command's preflight (run with the other preparation tests)"]
fn m4_fixture_prepare_refuses_dirty_identity_files() -> R {
    let repo = repository()?;
    let t = place("dirty")?;
    let head = String::from_utf8(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["rev-parse", "HEAD"])
            .output()?
            .stdout,
    )?;
    let clone = t.path().join("clone");
    for args in [
        vec![
            "clone".to_owned(),
            "--quiet".to_owned(),
            "--no-checkout".to_owned(),
            repo.display().to_string(),
            clone.display().to_string(),
        ],
        vec![
            "-C".to_owned(),
            clone.display().to_string(),
            "checkout".to_owned(),
            "--quiet".to_owned(),
            "--detach".to_owned(),
            head.trim().to_owned(),
        ],
    ] {
        let out = Command::new("git").args(&args).output()?;
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let calls = clone.join("scripts/product/m4measure/fixture/CALLS.md");
    let mut text = std::fs::read_to_string(&calls)?;
    text.push_str("\nan uncommitted change\n");
    std::fs::write(&calls, text)?;
    let out = prepare(&clone, t.path(), Some(SMALL), Duration::from_secs(300))?;
    log(t.path(), "prepare", &out)?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let checks = json!({
        "nonzero": !out.status.success(),
        "says_uncommitted": stderr.contains("uncommitted"),
        "no_root": !t.path().join("root").exists(),
        "no_build_directory": !t.path().join("w/build").exists(),
    });
    assert_all(&checks, &stderr);
    Ok(())
}

// F2: all faults call the production verifier; Python supplies only fixture preparation and deliberate mutations.
// A caller may provide a freshly prepared diagnostic fixture for this invocation. Otherwise concurrent cases share
// one owned fixture through Weak/Arc; the last case removes it, including on failure (no static TempDir leak).
static F2_PREPARED: std::sync::Mutex<std::sync::Weak<tempfile::TempDir>> =
    std::sync::Mutex::new(std::sync::Weak::new());

fn f2_verify(name: &str) -> R {
    let repo = repository()?;
    assert!(
        repo.join("scripts/product/m4measure/fixture_verify.py")
            .is_file(),
        "the production fixture verifier is missing"
    );
    let script = repo.join("crates/hoh-app/tests/m4measure/f2.py");
    let mut owned = None;
    let base = if let Some(path) = std::env::var_os("HOH_M4_F2_FIXTURE") {
        PathBuf::from(path)
    } else {
        let mut weak = F2_PREPARED.lock().map_err(|_| "fixture cache poisoned")?;
        let fixture = if let Some(fixture) = weak.upgrade() {
            fixture
        } else {
            // On the project disk, as place(): never TMPDIR, which may be a tmpfs or /tmp.
            let fixture = std::sync::Arc::new(
                tempfile::Builder::new()
                    .prefix("m4t03-f2-small-")
                    .tempdir_in(repo.parent().ok_or("the repository has no parent")?)?,
            );
            let out = Command::new("python3")
                .arg(&script)
                .arg("prepare")
                .arg(fixture.path())
                .output()?;
            assert!(
                out.status.success(),
                "prepare: {}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            *weak = std::sync::Arc::downgrade(&fixture);
            fixture
        };
        let path = fixture.path().to_path_buf();
        owned = Some(fixture);
        path
    };
    let out = Command::new("python3")
        .arg(script)
        .arg(name)
        .arg(base)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .env_remove("HOH_EVIDENCE_DIR")
        .output()?;
    println!("{name}: {}", String::from_utf8_lossy(&out.stdout));
    assert!(
        out.status.success(),
        "{name}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    drop(owned);
    Ok(())
}

macro_rules! fixture_faults {
    ($($name:ident),+ $(,)?) => {$(
        #[test]
        #[ignore = "component/fault injection: prepares the pinned old writer and helper; run on each F2 candidate"]
        fn $name() -> R { f2_verify(stringify!($name)) }
    )+};
}

fixture_faults!(
    m4_fixture_verify_small_control_passes,
    m4_fixture_verify_missing_manifest_fails,
    m4_fixture_verify_digest_mismatch_fails,
    m4_fixture_verify_wal_only_rewrite_fails,
    m4_fixture_verify_empty_shm_fails,
    m4_fixture_verify_empty_journal_fails,
    m4_fixture_verify_listed_sidecar_fails,
    m4_fixture_verify_test_disk_fails,
    m4_fixture_verify_unlisted_file_fails,
    m4_fixture_verify_symlink_fails,
    m4_fixture_verify_source_rewritten_during_copy_fails,
    m4_fixture_verify_copy_rewritten_before_clone_fails,
    m4_fixture_verify_root_changed_during_verify_fails,
    m4_fixture_verify_small_self_consistent_fails,
    m4_fixture_verify_params_claim_full_fails,
    m4_fixture_verify_object_missing_fails,
    m4_fixture_verify_object_extra_fails,
    m4_fixture_verify_object_size_fails,
    m4_fixture_verify_object_hash_fails,
    m4_fixture_verify_dangling_reference_fails,
    m4_fixture_verify_reference_attempt_missing_fails,
    m4_fixture_verify_iteration_open_fails,
    m4_fixture_verify_attempt_unended_fails,
    m4_fixture_verify_run_not_terminal_fails,
    m4_fixture_verify_schedulable_task_fails,
    m4_fixture_verify_user_version_fails,
    m4_fixture_verify_migration_003_object_fails,
    m4_fixture_verify_batch_rows_fails,
    m4_fixture_verify_batch_bytes_fails,
    m4_fixture_verify_pragma_fails,
    m4_fixture_verify_batch_ranges_gap_fails,
    m4_fixture_verify_raw_log_missing_fails,
    m4_fixture_verify_raw_log_hash_fails,
    m4_fixture_verify_prepare_source_changed_fails,
    m4_fixture_verify_driver_source_changed_fails,
    m4_fixture_verify_helper_hash_fails,
    m4_fixture_verify_cc_version_fails,
    m4_fixture_verify_toolchain_version_fails,
    m4_fixture_verify_root_symlink_fails,
    m4_fixture_verify_manifest_symlink_fails,
    m4_fixture_verify_manifest_not_json_fails,
    m4_fixture_verify_manifest_not_object_fails,
    m4_fixture_verify_hard_link_fails,
    m4_fixture_verify_rewritten_after_copy_fails,
    m4_fixture_verify_build_record_pin_fails,
);
