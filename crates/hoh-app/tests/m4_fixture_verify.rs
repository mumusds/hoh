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

/// `git -C <repo> <args>`'s stdout, trimmed.
fn git(repo: &Path, args: &[&str]) -> R<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// The files CR-042 decision 1 requires in a fixture root besides the database's objects: the three binaries, the
/// build record, the per-object list, the driver's batch report, and the raw logs (driver, readback, both builds, the
/// helper's version, the toolchain and `cc`).
const REQUIRED: &[&str] = &[
    "bin/hoh",
    "bin/m4_fixture",
    "bin/m4-sqlite",
    "build/record.json",
    "objects.jsonl",
    "project/.hoh/state.db",
    "report/batches.jsonl",
    "logs/fixture.stdout",
    "logs/fixture.stderr",
    "logs/readback.stdout",
    "logs/readback.stderr",
    "logs/build-old.stdout",
    "logs/build-old.stderr",
    "logs/build-helper.stdout",
    "logs/build-helper.stderr",
    "logs/helper-version.stdout",
    "logs/toolchain-pin-rustc.stdout",
    "logs/toolchain-pin-cargo.stdout",
    "logs/toolchain-helper-rustc.stdout",
    "logs/toolchain-helper-cargo.stdout",
    "logs/toolchain-cc.stdout",
];

/// M4T03F1-102: what CR-042 decision 1 requires of a fixture root, beyond the manifest's agreement with the disk: each
/// required artifact listed; the per-object list; the build record (the manifest's own copy) with the repository's
/// HEAD and its identity files, the toolchain and `cc`, each build's `env -i` argv and variables, the driver's run and
/// its hashed logs; the binaries' hashes; and the manifest written last (no file of the root modified, or its mode
/// changed, after the manifest's bytes were written), every file 0444.
fn root_requirements(
    repo: &Path,
    root: &Path,
    manifest: &Value,
    listed: &[(String, u64)],
) -> R<Value> {
    use std::collections::BTreeSet;
    use std::os::unix::fs::MetadataExt as _;
    let missing: Vec<&str> = REQUIRED
        .iter()
        .copied()
        .filter(|r| !listed.iter().any(|(p, _)| p == r))
        .collect();
    let object_files: BTreeSet<&str> = listed
        .iter()
        .map(|(p, _)| p.as_str())
        .filter(|p| p.starts_with("project/.hoh/objects/"))
        .collect();
    let objects: Vec<Value> = std::fs::read_to_string(root.join("objects.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    // One line per object file of the store: the 10 registered objects of 16 KiB, the old store's other objects, and
    // its resource bundle, the one file without an artifact row (prepare.py's check).
    let (mut in_list, mut objects_hashed) = (BTreeSet::new(), true);
    for o in &objects {
        let rel = format!("project/{}", o["path"].as_str().ok_or("object path")?);
        let path = root.join(&rel);
        objects_hashed &= o["bytes"] == std::fs::metadata(&path)?.len()
            && o["sha256"].as_str() == Some(sha256_file(&path)?.as_str());
        in_list.insert(rel);
    }
    let fixture_objects = objects
        .iter()
        .filter(|o| o["bytes"] == 16384 && o["registered"] == true)
        .count();
    let unregistered = objects.iter().filter(|o| o["registered"] != true).count();
    let record: Value = serde_json::from_slice(&std::fs::read(root.join("build/record.json"))?)?;
    let tracked: BTreeSet<String> = git(
        repo,
        &[
            "ls-files",
            "--",
            "scripts/product/m4measure/fixture",
            "scripts/product/m4measure/sqlite-helper",
        ],
    )?
    .lines()
    .map(str::to_owned)
    .collect();
    let (mut identity, mut identity_hashed) = (BTreeSet::new(), true);
    for f in record["self"]["files"].as_array().ok_or("self files")? {
        let path = f["path"].as_str().ok_or("self file path")?;
        identity.insert(path.to_owned());
        identity_hashed &= f["sha256"].as_str() == Some(sha256_file(&repo.join(path))?.as_str());
    }
    let kept: BTreeSet<&str> = [
        "CARGO_HOME",
        "CARGO_TARGET_DIR",
        "HOME",
        "PATH",
        "RUSTUP_HOME",
    ]
    .into();
    let env_i = |b: &Value| {
        b["argv"]
            .as_array()
            .is_some_and(|a| a.first() == Some(&json!("cargo")))
            && b["env"]
                .as_object()
                .is_some_and(|e| e.keys().map(String::as_str).collect::<BTreeSet<_>>() == kept)
    };
    let tool = |key: &str, prefix: &str| {
        record["toolchain"][key]
            .as_str()
            .is_some_and(|v| v.starts_with(prefix))
    };
    let (mut logs, mut logs_hashed) = (BTreeSet::new(), true);
    for l in record["logs"].as_array().ok_or("logs")? {
        let path = l["path"].as_str().ok_or("log path")?;
        logs.insert(path.to_owned());
        logs_hashed &= l["sha256"].as_str() == Some(sha256_file(&root.join(path))?.as_str());
    }
    let logs_cover = REQUIRED
        .iter()
        .filter(|r| r.starts_with("logs/") || r.starts_with("report/"))
        .all(|r| logs.contains(*r));
    let mut binaries_hashed = true;
    for name in ["hoh", "m4_fixture", "m4-sqlite"] {
        let b = &manifest["binaries"][name];
        binaries_hashed &= b["path"] == format!("bin/{name}")
            && b["sha256"].as_str() == Some(sha256_file(&root.join("bin").join(name))?.as_str())
            && b["argv"].as_array().is_some_and(|a| !a.is_empty());
    }
    let helper = &manifest["binaries"]["m4-sqlite"];
    let written = std::fs::metadata(root.join("manifest.json"))?;
    let at = (written.mtime(), written.mtime_nsec());
    let (mut before, mut modes) = (true, written.mode() & 0o777 == 0o444);
    for (path, _) in listed {
        let m = std::fs::metadata(root.join(path))?;
        before &= (m.mtime(), m.mtime_nsec()) <= at && (m.ctime(), m.ctime_nsec()) <= at;
        modes &= m.mode() & 0o777 == 0o444;
    }
    Ok(json!({
        "required_artifacts_listed": missing.is_empty(),
        "object_files_listed": in_list.iter().map(String::as_str).collect::<BTreeSet<_>>() == object_files
            && in_list.len() == objects.len(),
        "objects_jsonl_hashed": objects_hashed && fixture_objects == 10 && unregistered == 1,
        "build_record_is_the_manifests": manifest["build_record"] == record,
        "record_self_is_head": record["self"]["commit"] == git(repo, &["rev-parse", "HEAD"])?,
        "record_identity_files": identity == tracked && identity_hashed
            && identity.contains("scripts/product/m4measure/fixture/prepare.py")
            && identity.contains("scripts/product/m4measure/fixture/m4_fixture.rs")
            && identity.contains("scripts/product/m4measure/sqlite-helper/src/main.rs"),
        "record_toolchain": tool("pin_rustc", "rustc ") && tool("helper_rustc", "rustc ")
            && tool("pin_cargo", "cargo ") && tool("helper_cargo", "cargo ")
            && record["toolchain"]["cc"]["realpath"].as_str().is_some_and(|p| p.starts_with('/'))
            && record["toolchain"]["cc"]["version"].as_str().is_some_and(|v| !v.trim().is_empty()),
        "record_builds_env_i": env_i(&record["builds"]["old"]) && env_i(&record["builds"]["helper"]),
        "record_fixture_run": record["fixture"]["argv"].as_array().is_some_and(|a| a.contains(&json!("--batches")))
            && record["fixture"]["env"]["PATH"].is_string(),
        "record_logs_hashed": logs_cover && logs_hashed,
        "binaries_hashed": binaries_hashed && helper["sqlite_version"] == "3.54.1"
            && helper["sqlite_sourceid"].as_str().is_some_and(|s| !s.is_empty()),
        "manifest_written_last": before,
        "every_file_0444": modes,
        "missing": missing,
    }))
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
    let mut required = root_requirements(&repo, &root, &manifest, &listed)?;
    println!("root requirements (CR-042 decision 1): {required}");
    let missing = required
        .as_object_mut()
        .and_then(|o| o.remove("missing"))
        .unwrap_or(Value::Null);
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
    assert_all(
        &required,
        &format!(
            "missing {missing}; record {}",
            std::fs::read_to_string(root.join("build/record.json")).unwrap_or_default()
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
    fixture_case("f2.py", name)
}

/// One case of `crates/hoh-app/tests/m4measure/<case_script>` on the shared small fixture f2.py prepares.
fn fixture_case(case_script: &str, name: &str) -> R {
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
        .arg(
            repo.join("crates/hoh-app/tests/m4measure")
                .join(case_script),
        )
        .arg(name)
        .arg(base)
        .env("HOH_R3_HOH", env!("CARGO_BIN_EXE_hoh"))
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
    m4_fixture_verify_dispatch_notice_fails,
);

// R3 (docs/adr/ADR-042.md decision 3 backfill invariants, M4T03R-706): candidate_readback.py on the same small fixture.
macro_rules! r3_cases {
    ($($name:ident),+ $(,)?) => {$(
        #[test]
        #[ignore = "component: prepares the pinned old writer and helper; run with the F2 cases on each candidate"]
        fn $name() -> R { fixture_case("r3.py", stringify!($name)) }
    )+};
}

r3_cases!(
    m4_candidate_readback_matches_fixture_readback,
    m4_backfill_upgraded_clone_does_not_dispatch,
);
