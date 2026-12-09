//! Unit tests for plain-text file export, exports ignore guard, temp-file unlink invariant,
//! and `osc52` refusal (M4-T05 S4, AC-012-03 parts owned by T05; self-test, not acceptance).
//!
//! No test here is named `test_012_03*`: S5 must wire the TUI actions, observe the actual editor,
//! and connect block 403 errors to M4-T02 S4.

use super::{
    ClipboardMode, ExportError, ExportStep, after_usage_listing, check_exports_ignored,
    export_plain_text, export_plain_text_with_fault, export_status_view, exports_usage,
    open_exports_dir,
};
use hoh_core::spawn::Direct;
use sha2::{Digest, Sha256};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

mod fix1;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct RestoreMode {
    path: PathBuf,
    mode: u32,
}

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

/// The unwritable-directory clauses set a directory mode (0o500, 0o600) that does not bind root
/// (M4T05S4-110, LOW7-R-106). Under euid 0 such a clause is skipped with that reason; for every
/// other user it runs unchanged. Returns `true` when the clause is to be skipped.
fn skip_mode_clause_as_root(clause: &str) -> bool {
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped ({clause}): euid is 0 and a directory mode does not bind root");
        return true;
    }
    false
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn make_65kib_text() -> String {
    let prefix = "START_65KIB_中文_";
    let suffix = "_END_65KIB_中文\n";
    let target = 65 * 1024;
    let mut s = String::with_capacity(target);
    s.push_str(prefix);
    let body_need = target - prefix.len() - suffix.len();
    let line = "public plain text line 0123456789abcdef\n";
    while s.len() + line.len() <= prefix.len() + body_need {
        s.push_str(line);
    }
    while s.len() < prefix.len() + body_need {
        s.push('x');
    }
    s.push_str(suffix);
    assert_eq!(s.len(), target);
    s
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
    std::fs::write(dir.join("fixture.txt"), "fixture\n")?;
    run(&["add", "fixture.txt"])?;
    run(&["commit", "-q", "-m", "init"])?;
    hoh_core::state_dir::ensure(&dir.join(".hoh"))?;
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

fn assert_no_osc_or_dcs(bytes: &[u8]) {
    assert!(
        !bytes.windows(2).any(|w| w == b"\x1b]"),
        "7-bit OSC sequence found in output"
    );
    assert!(
        !bytes.windows(2).any(|w| w == b"\x1bP"),
        "7-bit DCS sequence found in output"
    );
    assert!(!bytes.contains(&0x1B), "ESC byte found in output");
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                assert!(
                    !valid.contains('\u{009D}'),
                    "8-bit OSC (U+009D) found in output"
                );
                assert!(
                    !valid.contains('\u{0090}'),
                    "8-bit DCS (U+0090) found in output"
                );
                break;
            }
            Err(err) => {
                let valid = std::str::from_utf8(&rest[..err.valid_up_to()]).expect("valid prefix");
                assert!(
                    !valid.contains('\u{009D}'),
                    "8-bit OSC (U+009D) found in output"
                );
                assert!(
                    !valid.contains('\u{0090}'),
                    "8-bit DCS (U+0090) found in output"
                );
                let bad_len = err.error_len().unwrap_or(rest.len() - err.valid_up_to());
                let bad = &rest[err.valid_up_to()..err.valid_up_to() + bad_len];
                assert!(!bad.contains(&0x9D), "raw 8-bit OSC (0x9D) found in output");
                assert!(!bad.contains(&0x90), "raw 8-bit DCS (0x90) found in output");
                rest = &rest[err.valid_up_to() + bad_len..];
            }
        }
    }
}

#[test]
fn s4_export_65kib_plain_text_writes_complete_file_and_reports_usage() -> R {
    let dir = tempfile::Builder::new().prefix("m4t05-s4-exp-").tempdir()?;
    init_git_project(dir.path())?;
    let text = make_65kib_text();
    let expected_sha = sha256_hex(text.as_bytes());

    let receipt = export_plain_text(dir.path(), Direct::shared(), "file", &text)?;
    assert_eq!(receipt.sha256, expected_sha);
    assert_eq!(receipt.bytes, text.len() as u64);
    assert_eq!(
        receipt.path,
        dir.path()
            .join(".hoh/exports")
            .join(format!("{expected_sha}.txt"))
    );

    let on_disk = std::fs::read(&receipt.path)?;
    assert_eq!(on_disk, text.as_bytes());
    assert!(!on_disk.contains(&0x1B));

    let usage = exports_usage(dir.path())?;
    assert_eq!(usage.file_count, 1);
    assert_eq!(usage.total_bytes, text.len() as u64);

    let view = export_status_view(&Ok(receipt.clone()));
    assert!(view.contains("copied to file"), "{view}");
    assert!(view.contains(&expected_sha), "{view}");
    assert!(!view.contains("system clipboard"), "{view}");
    assert_no_osc_or_dcs(view.as_bytes());

    // Git work tree stays clean because `.hoh/exports` is ignored.
    assert!(git_status_porcelain(dir.path())?.is_empty());
    Ok(())
}

#[test]
fn s4_export_into_unwritable_directory_fails_with_no_success_message() -> R {
    if skip_mode_clause_as_root("M4T05S4-110: a 0o500 exports directory still admits root") {
        return Ok(());
    }
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4-rodir-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let exports_dir = dir.path().join(".hoh/exports");
    std::fs::create_dir_all(&exports_dir)?;
    let _restore = RestoreMode {
        path: exports_dir.clone(),
        mode: 0o700,
    };
    std::fs::set_permissions(&exports_dir, std::fs::Permissions::from_mode(0o500))?;

    let text = make_65kib_text();
    let result = export_plain_text(dir.path(), Direct::shared(), "file", &text);
    assert!(
        matches!(result, Err(ExportError::Io { .. })),
        "expected Io error for unwritable dir, got {result:?}"
    );
    let view = export_status_view(&result);
    assert!(view.contains("status error"), "{view}");
    assert!(view.contains("export failed"), "{view}");
    assert!(!view.contains("copied to file"), "{view}");
    assert!(!view.contains("PASS"), "{view}");
    assert_no_osc_or_dcs(view.as_bytes());

    // Nothing was created in the unwritable directory.
    let entries: Vec<_> = std::fs::read_dir(&exports_dir)?.collect();
    assert!(entries.is_empty(), "leftover entries: {entries:?}");
    Ok(())
}

#[test]
fn s4_export_refused_when_ignore_rule_removed_leaves_no_untracked_file() -> R {
    let dir = tempfile::Builder::new().prefix("m4t05-s4-ign-").tempdir()?;
    init_git_project(dir.path())?;
    let text = make_65kib_text();

    // Case A: user un-ignores `.hoh/exports` in `.hoh/.gitignore`.
    std::fs::write(
        dir.path().join(".hoh/.gitignore"),
        "*\n!exports\n!exports/**\n",
    )?;
    let res_a = export_plain_text(dir.path(), Direct::shared(), "file", &text);
    assert!(
        matches!(res_a, Err(ExportError::IgnoreRuleMissing { .. })),
        "expected IgnoreRuleMissing when !exports is set, got {res_a:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path().join(".hoh/exports"))?.count(),
        0,
        "refused export may create the empty directory but must not create any file"
    );
    let status_a = git_status_porcelain(dir.path())?;
    assert!(
        !status_a.contains(".hoh/exports"),
        "git status must have no untracked exports: {status_a}"
    );

    // Case B: user deletes `.hoh/.gitignore` entirely.
    std::fs::remove_file(dir.path().join(".hoh/.gitignore"))?;
    let res_b = export_plain_text(dir.path(), Direct::shared(), "file", &text);
    assert!(
        matches!(res_b, Err(ExportError::IgnoreRuleMissing { .. })),
        "expected IgnoreRuleMissing when .hoh/.gitignore deleted, got {res_b:?}"
    );
    assert!(
        !dir.path().join(".hoh/.gitignore").exists(),
        "refused export must NOT silently recreate .hoh/.gitignore"
    );
    assert_eq!(
        std::fs::read_dir(dir.path().join(".hoh/exports"))?.count(),
        0
    );
    let status_b = git_status_porcelain(dir.path())?;
    assert!(
        !status_b.contains(".hoh/exports"),
        "git status must have no untracked exports: {status_b}"
    );

    // Case C: user un-ignores only the specific target filename inside exports (`!exports/` +
    // `exports/*` + `!exports/<sha>.txt`, matching Git's parent-directory re-inclusion rule).
    let sha = sha256_hex(text.as_bytes());
    std::fs::write(
        dir.path().join(".hoh/.gitignore"),
        format!("*\n!exports/\nexports/*\n!exports/{sha}.txt\n"),
    )?;
    assert!(
        check_exports_ignored(dir.path(), Direct::shared(), Some(&format!("{sha}.txt"))).is_err()
    );
    let res_c = export_plain_text(dir.path(), Direct::shared(), "file", &text);
    assert!(
        matches!(res_c, Err(ExportError::IgnoreRuleMissing { .. })),
        "expected IgnoreRuleMissing for file-specific negation, got {res_c:?}"
    );
    let remaining: Vec<_> = std::fs::read_dir(dir.path().join(".hoh/exports"))
        .into_iter()
        .flatten()
        .collect();
    assert!(
        remaining.is_empty(),
        "no file may be left on ignore refusal: {remaining:?}"
    );
    let status_c = git_status_porcelain(dir.path())?;
    assert!(
        !status_c.contains(".hoh/exports"),
        "git status must have no untracked exports: {status_c}"
    );
    Ok(())
}

#[test]
fn s4_export_unlink_invariant_cleans_only_own_temp_and_preserves_existing_user_file() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4-unlink-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let exports_dir = dir.path().join(".hoh/exports");
    let text = "plain-text body for unlink rule test\n";
    let sha = sha256_hex(text.as_bytes());
    let target = exports_dir.join(format!("{sha}.txt"));

    // 1. Failure after the temp file exists at WriteTemp, FsyncTemp, BeforeRename, Rename:
    //    leaves ZERO files behind in `.hoh/exports/`.
    for fail_step in [
        ExportStep::WriteTemp,
        ExportStep::FsyncTemp,
        ExportStep::BeforeRename,
        ExportStep::Rename,
    ] {
        let res =
            export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &|step| {
                if step == fail_step {
                    Err(std::io::Error::other(format!("injected {fail_step:?}")))
                } else {
                    Ok(())
                }
            });
        assert!(res.is_err(), "step {fail_step:?} must fail");
        let leftover: Vec<_> = std::fs::read_dir(&exports_dir)?
            .map(|e| e.map(|de| de.file_name()))
            .collect::<Result<_, _>>()?;
        assert!(
            leftover.is_empty(),
            "step {fail_step:?} left temp file behind: {leftover:?}"
        );
    }

    // 2. Existing user file with the exact target name AND another unrelated user file in exports:
    //    neither is ever deleted or modified!
    let other_user_file = exports_dir.join("user-kept-note.txt");
    std::fs::write(&other_user_file, b"keep other user file")?;
    let other_meta_before = std::fs::symlink_metadata(&other_user_file)?;

    let user_bytes = b"USER_EXISTING_TARGET_CONTENT_DO_NOT_TOUCH";
    std::fs::write(&target, user_bytes)?;
    let target_meta_before = std::fs::symlink_metadata(&target)?;

    // 2a. Failure after temp file exists while target user file exists -> temp unlinked, target untouched.
    for fail_step in [
        ExportStep::WriteTemp,
        ExportStep::FsyncTemp,
        ExportStep::BeforeRename,
    ] {
        let res =
            export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &|step| {
                if step == fail_step {
                    Err(std::io::Error::other("injected failure"))
                } else {
                    Ok(())
                }
            });
        assert!(res.is_err());
        let target_meta_after = std::fs::symlink_metadata(&target)?;
        assert_eq!(target_meta_after.ino(), target_meta_before.ino());
        assert_eq!(std::fs::read(&target)?, user_bytes);
    }

    // 2b. Normal export (no fault) when target user file has DIFFERENT bytes -> refused
    //     (TargetExists), temp unlinked, existing user file completely untouched!
    let conflict = export_plain_text(dir.path(), Direct::shared(), "file", text);
    assert!(
        matches!(conflict, Err(ExportError::TargetExists { .. })),
        "must not overwrite an existing user file with different bytes: {conflict:?}"
    );
    let target_meta_after = std::fs::symlink_metadata(&target)?;
    assert_eq!(target_meta_after.ino(), target_meta_before.ino());
    assert_eq!(std::fs::read(&target)?, user_bytes);
    let view = export_status_view(&conflict);
    assert!(view.contains("status error"), "{view}");
    assert!(!view.contains("copied to file"), "{view}");

    // 2c. Normal export when target already holds the exact same bytes -> succeeds idempotently,
    //     temp unlinked, original inode untouched!
    let same_text = "exact same bytes already exported\n";
    let same_sha = sha256_hex(same_text.as_bytes());
    let same_target = exports_dir.join(format!("{same_sha}.txt"));
    std::fs::write(&same_target, same_text.as_bytes())?;
    let same_meta_before = std::fs::symlink_metadata(&same_target)?;

    let receipt = export_plain_text(dir.path(), Direct::shared(), "file", same_text)?;
    assert_eq!(receipt.path, same_target);
    let same_meta_after = std::fs::symlink_metadata(&same_target)?;
    assert_eq!(
        same_meta_after.ino(),
        same_meta_before.ino(),
        "existing matching export file must not be unlinked/replaced"
    );

    // Confirm no temp files remain and the other user file is untouched (no GC!).
    let other_meta_after = std::fs::symlink_metadata(&other_user_file)?;
    assert_eq!(other_meta_after.ino(), other_meta_before.ino());
    assert_eq!(std::fs::read(&other_user_file)?, b"keep other user file");
    let mut names: Vec<String> = std::fs::read_dir(&exports_dir)?
        .map(|e| Ok::<_, std::io::Error>(e?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    names.sort();
    assert_eq!(names.len(), 3, "unexpected files in exports: {names:?}");
    assert!(
        !names.iter().any(|n| n.starts_with('.')),
        "temp file left behind: {names:?}"
    );
    Ok(())
}

#[test]
fn s4_osc52_is_refused_with_zero_osc_or_dcs_output() -> R {
    let err = ClipboardMode::parse("osc52").expect_err("osc52 must be refused");
    assert_eq!(err.value, "osc52");
    assert!(err.detail.contains("osc52"), "{}", err.detail);
    assert_eq!(
        ClipboardMode::parse("file").expect("file"),
        ClipboardMode::File
    );

    let dir = tempfile::Builder::new().prefix("m4t05-s4-osc-").tempdir()?;
    init_git_project(dir.path())?;
    let res = export_plain_text(dir.path(), Direct::shared(), "osc52", "secret text");
    assert!(
        matches!(res, Err(ExportError::ClipboardRefused { ref value, .. }) if value == "osc52"),
        "expected ClipboardRefused for osc52, got {res:?}"
    );
    assert!(!dir.path().join(".hoh/exports").exists());

    let view = export_status_view(&res);
    let captured = capture_pty(view.as_bytes())?;
    assert_no_osc_or_dcs(&captured);
    let text = String::from_utf8_lossy(&captured);
    assert!(text.contains("osc52"), "{text}");
    assert!(text.contains("status error"), "{text}");
    assert!(!text.contains("copied to file"), "{text}");
    assert!(!text.contains("PASS"), "{text}");
    Ok(())
}

// M4T05S4-303: `O_DIRECTORY | O_NOFOLLOW` reports a symlinked `.hoh` or `exports` as ENOTDIR, so
// the refusal used to read "Not a directory (os error 20)". A symlink is named as one; a regular
// file in that place is named as that.
/// `component` of `project` is made a symlink to the victim, then the directory chain is opened.
/// Returns the link's path and the refusal.
fn symlink_refusal(victim: &Path, component: &str, project: &Path) -> R<(PathBuf, ExportError)> {
    hoh_core::state_dir::ensure(&project.join(".hoh"))?;
    let link = project.join(component);
    if component == ".hoh" {
        std::fs::rename(&link, project.join("original-state"))?;
        std::fs::create_dir(victim.join("exports"))?;
    }
    std::os::unix::fs::symlink(victim, &link)?;
    let err = open_exports_dir(project).expect_err("the directory chain must be refused");
    Ok((link, err))
}

fn refused_dir_error(setup: impl FnOnce(&Path)) -> R<ExportError> {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-dir-")
        .tempdir()?;
    hoh_core::state_dir::ensure(&dir.path().join(".hoh"))?;
    setup(dir.path());
    Ok(open_exports_dir(dir.path()).expect_err("the directory chain must be refused"))
}

/// A named refusal is the whole message: no OS text that says something else (LOW7-R-104). The
/// check is case-insensitive because "Not a directory (os error 20)" once followed "it is a
/// symbolic link" and passed a case-sensitive check.
fn assert_symlink_refusal(link: &Path, err: &ExportError) {
    assert_eq!(
        err.to_string(),
        format!(
            "{}: it is a symbolic link; refusing to export through it",
            link.display()
        ),
        "{err:?}"
    );
    assert!(
        !err.to_string().to_lowercase().contains("not a directory"),
        "{err}"
    );
    let ExportError::Io { path, .. } = err else {
        panic!("expected Io, got {err}");
    };
    assert_eq!(path, link, "{path:?}");
}

#[test]
fn s4low7_303_symlinked_hoh_or_exports_is_refused_as_a_symlink() -> R {
    let victim = tempfile::Builder::new()
        .prefix("m4t05-s4low7-victim-")
        .tempdir()?;
    for component in [".hoh", ".hoh/exports"] {
        let project = tempfile::Builder::new()
            .prefix("m4t05-s4low7-dir-")
            .tempdir()?;
        let (link, err) = symlink_refusal(victim.path(), component, project.path())?;
        assert_symlink_refusal(&link, &err);
        assert!(
            std::fs::symlink_metadata(&link)?.file_type().is_symlink(),
            "the link is still there: nothing was followed or replaced"
        );
    }
    Ok(())
}

#[test]
fn s4low7_303_regular_file_in_place_of_hoh_is_refused_as_not_a_directory() -> R {
    let err = refused_dir_error(|project| {
        let state = project.join(".hoh");
        std::fs::remove_dir_all(&state).unwrap();
        std::fs::write(&state, "not a state directory").unwrap();
    })?;
    let text = err.to_string();
    assert!(
        text.contains("it is not a directory; refusing to export through it"),
        "{text}"
    );
    assert!(!text.contains("symbolic link"), "{text}");
    Ok(())
}

// M4T05S4-108: a directory fsync failure after the rename used to be reported as "export
// failed" although the complete file was published and a retry succeeded at once.
#[test]
fn s4low7_108_sync_dir_failure_reports_the_published_file_and_a_retry_confirms_it() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-sync-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let text = "public text published before the sync failed";
    let target = dir
        .path()
        .join(".hoh/exports")
        .join(format!("{}.txt", sha256_hex(text.as_bytes())));
    let result =
        export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &|step| {
            if step == ExportStep::SyncDir {
                Err(std::io::Error::other("injected directory fsync failure"))
            } else {
                Ok(())
            }
        });
    let err = result.expect_err("an unsynced directory is still an error");
    assert!(
        matches!(&err, ExportError::PublishedUnsynced { path, .. } if *path == target),
        "{err:?}"
    );
    // The complete file is published under its final name, and nothing else is left.
    assert_eq!(std::fs::read(&target)?, text.as_bytes());
    let names: Vec<String> = std::fs::read_dir(dir.path().join(".hoh/exports"))?
        .map(|e| Ok::<_, std::io::Error>(e?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names, vec![format!("{}.txt", sha256_hex(text.as_bytes()))]);

    let view = export_status_view(&Err(err));
    assert!(view.contains("status error"), "{view}");
    assert!(!view.contains("export failed"), "{view}");
    assert!(view.contains("published"), "{view}");
    assert!(view.contains(&target.display().to_string()), "{view}");
    assert!(view.contains("injected directory fsync failure"), "{view}");
    assert!(!view.contains("copied to file"), "{view}");
    assert!(!view.contains("PASS"), "{view}");
    assert_no_osc_or_dcs(view.as_bytes());
    assert_eq!(view.lines().count(), 2, "{view}");

    // A retry finds the published bytes and confirms the same file (same inode).
    let ino_before = std::fs::metadata(&target)?.ino();
    let receipt = export_plain_text(dir.path(), Direct::shared(), "file", text)?;
    assert_eq!(receipt.path, target);
    assert_eq!(std::fs::metadata(&target)?.ino(), ino_before);
    assert_eq!(std::fs::read(&target)?, text.as_bytes());
    Ok(())
}

// M4T05S4-109: usage follows no symlink. A `.hoh` or `.hoh/exports` that is one is an error, as
// it is for the export; the victim directory's files are never counted.
#[test]
fn s4low7_109_symlinked_exports_directory_is_not_followed_by_usage() -> R {
    for component in [".hoh", ".hoh/exports"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t05-s4low7-uselink-")
            .tempdir()?;
        init_git_project(dir.path())?;
        let text = "published export";
        let receipt = export_plain_text(dir.path(), Direct::shared(), "file", text)?;
        let link = dir.path().join(component);
        let moved = dir.path().join("moved-by-test");
        std::fs::rename(&link, &moved)?;
        std::os::unix::fs::symlink(&moved, &link)?;
        assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
        let err = exports_usage(dir.path()).expect_err("usage must not follow a symlink");
        assert!(
            err.to_string().contains("symbolic link"),
            "{component}: {err}"
        );
        assert!(
            err.to_string().contains(&link.display().to_string()),
            "{err}"
        );
        // The directory behind the link is untouched and still holds the one export.
        let behind = if component == ".hoh" {
            moved.join("exports")
        } else {
            moved
        };
        assert_eq!(std::fs::read_dir(behind)?.count(), 1);
        assert_eq!(std::fs::read(&receipt.path)?, text.as_bytes());
    }
    Ok(())
}

// M4T05S4-109: a crash's leftover temporary file is listed on its own, not skipped as a dot file.
#[test]
fn s4low7_109_usage_lists_leftover_temp_files_apart_from_exports() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-usetemp-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let text = "published export body";
    let receipt = export_plain_text(dir.path(), Direct::shared(), "file", text)?;
    let exports = dir.path().join(".hoh/exports");
    let leftover: Vec<u8> = std::iter::repeat_n(b'x', 1024 * 1024 + 7).collect();
    let mut temp = std::fs::File::create(exports.join(".export-4242-7.tmp"))?;
    temp.write_all(&leftover)?;
    let usage = exports_usage(dir.path())?;
    assert_eq!(usage.dir, exports);
    assert_eq!(usage.file_count, 1);
    assert_eq!(usage.total_bytes, text.len() as u64);
    assert_eq!(usage.temp_files, 1);
    assert_eq!(usage.temp_bytes, leftover.len() as u64);
    assert_eq!(std::fs::read(&receipt.path)?, text.as_bytes());
    // A directory and a symlink inside exports are not measured. The link resolves to an existing
    // regular file, the published export itself (LOW7-R-103: with a dangling link a stat that
    // followed links gave the same answer as one that did not).
    std::fs::create_dir(exports.join("subdir"))?;
    std::os::unix::fs::symlink(&receipt.path, exports.join("alias.txt"))?;
    assert!(std::fs::metadata(exports.join("alias.txt"))?.is_file());
    let usage = exports_usage(dir.path())?;
    assert_eq!(usage.file_count, 1, "a symlink is not an export file");
    assert_eq!(usage.total_bytes, text.len() as u64);
    assert_eq!(usage.temp_files, 1);
    assert_eq!(usage.temp_bytes, leftover.len() as u64);
    // A regular file with the temporary name's shape counts as a temporary file, whoever wrote it.
    std::fs::write(exports.join(".export-7-1.tmp"), b"not from an export")?;
    let usage = exports_usage(dir.path())?;
    assert_eq!(usage.temp_files, 2);
    assert_eq!(
        usage.temp_bytes,
        leftover.len() as u64 + b"not from an export".len() as u64
    );
    std::fs::remove_file(exports.join(".export-7-1.tmp"))?;
    // The link dangling changes nothing either.
    std::fs::remove_file(&receipt.path)?;
    let usage = exports_usage(dir.path())?;
    assert_eq!((usage.file_count, usage.total_bytes), (0, 0));
    assert_eq!(
        (usage.temp_files, usage.temp_bytes),
        (1, leftover.len() as u64)
    );
    // Without the directory there is nothing to report.
    let empty = exports_usage(&dir.path().join("elsewhere"))?;
    assert_eq!(
        (
            empty.file_count,
            empty.total_bytes,
            empty.temp_files,
            empty.temp_bytes
        ),
        (0, 0, 0, 0)
    );
    Ok(())
}

// LOW7-R-100 (M4T05S4-109): an entry that disappears between the listing and its stat, as a
// concurrent export's temporary file does when it is renamed to its final name, must not fail
// the whole call. The seam between the two makes the window deterministic.
#[test]
fn s4low7_fix1_r100_usage_skips_an_entry_that_vanishes_between_listing_and_stat() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-vanish-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let text = "published export body";
    let receipt = export_plain_text(dir.path(), Direct::shared(), "file", text)?;
    let exports = dir.path().join(".hoh/exports");
    let other = b"another export's body, renamed into place by the hook";
    let temp = exports.join(".export-4242-9.tmp");
    std::fs::write(&temp, other)?;

    // 1. The temporary file is renamed to its final name after the listing: it was listed as a
    //    temporary file and is gone when its stat comes, so it is counted neither way.
    let (temp, listed_dir) = (temp.clone(), exports.clone());
    let renamed = Arc::new(Mutex::new(None));
    let fired = Arc::clone(&renamed);
    let _seam = after_usage_listing(move |listed: &Path| {
        assert_eq!(listed, listed_dir);
        let final_name = listed.join(format!("{}.txt", sha256_hex(other)));
        std::fs::rename(&temp, &final_name).unwrap();
        *fired.lock().unwrap() = Some(final_name);
    });
    let usage = exports_usage(dir.path())?;
    assert!(
        renamed.lock().unwrap().is_some(),
        "the seam between the listing and the stat did not run"
    );
    assert_eq!(usage.dir, exports);
    assert_eq!(usage.file_count, 1, "{usage:?}");
    assert_eq!(usage.total_bytes, text.len() as u64, "{usage:?}");
    assert_eq!(usage.temp_files, 0, "{usage:?}");
    assert_eq!(usage.temp_bytes, 0, "{usage:?}");

    // 2. A published export removed in the same window: the listing is the snapshot, and an
    //    entry that is no longer there to be stat'ed is not counted.
    let removed = Arc::new(AtomicBool::new(false));
    let fired = Arc::clone(&removed);
    let gone = receipt.path.clone();
    let _seam = after_usage_listing(move |_: &Path| {
        std::fs::remove_file(&gone).unwrap();
        fired.store(true, Ordering::SeqCst);
    });
    let usage = exports_usage(dir.path())?;
    assert!(removed.load(Ordering::SeqCst), "the seam did not run");
    assert_eq!(usage.file_count, 1, "{usage:?}");
    assert_eq!(usage.total_bytes, other.len() as u64, "{usage:?}");
    assert_eq!((usage.temp_files, usage.temp_bytes), (0, 0));
    Ok(())
}

// LOW7-R-100: only an entry that is gone is skipped. A stat the directory refuses (its mode
// allows listing but not lookup) is still an error, not a usage that counts nothing.
#[test]
fn s4low7_fix1_r100_usage_reports_a_refused_stat_instead_of_counting_nothing() -> R {
    if skip_mode_clause_as_root("LOW7-R-100: a 0o600 exports directory still admits root") {
        return Ok(());
    }
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-nosearch-")
        .tempdir()?;
    init_git_project(dir.path())?;
    export_plain_text(
        dir.path(),
        Direct::shared(),
        "file",
        "published export body",
    )?;
    let exports = dir.path().join(".hoh/exports");
    let _restore = RestoreMode {
        path: exports.clone(),
        mode: 0o700,
    };
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(0o600))?;
    assert_eq!(
        std::fs::read_dir(&exports)?.count(),
        1,
        "the listing is allowed"
    );
    let err = exports_usage(dir.path()).expect_err("a refused stat is an error");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
    Ok(())
}

// LOW7-R-101 (M4T05S4-108): the retry after a PublishedUnsynced error returns a receipt. It must
// also redo the directory sync the failed attempt could not complete (the reviewer's P5), and a
// retry whose own sync fails is reported the same way instead of confirming the file.
#[test]
fn s4low7_fix1_r101_retry_after_unsynced_syncs_the_directory_and_fails_the_same_way() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-resync-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let text = "published before the sync failed";
    let target = dir
        .path()
        .join(".hoh/exports")
        .join(format!("{}.txt", sha256_hex(text.as_bytes())));
    let unsynced = |step| {
        if step == ExportStep::SyncDir {
            Err(std::io::Error::other("injected directory fsync failure"))
        } else {
            Ok(())
        }
    };
    let first = export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &unsynced);
    assert!(
        matches!(first, Err(ExportError::PublishedUnsynced { .. })),
        "{first:?}"
    );
    let ino_before = std::fs::metadata(&target)?.ino();

    let steps = Mutex::new(Vec::new());
    let receipt =
        export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &|step| {
            steps.lock().unwrap().push(step);
            Ok(())
        })?;
    let steps = steps.into_inner().unwrap();
    assert_eq!(receipt.path, target);
    assert_eq!(std::fs::metadata(&target)?.ino(), ino_before);
    assert_eq!(std::fs::read(&target)?, text.as_bytes());
    assert!(
        steps.contains(&ExportStep::SyncDir),
        "the retry returned a receipt without reaching the directory sync: {steps:?}"
    );

    let again = export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &unsynced);
    assert!(
        matches!(&again, Err(ExportError::PublishedUnsynced { path, .. }) if path == &target),
        "a retry whose sync fails again must not confirm the file: {again:?}"
    );
    assert_eq!(std::fs::metadata(&target)?.ino(), ino_before);
    assert_eq!(std::fs::read(&target)?, text.as_bytes());
    let names: Vec<String> = std::fs::read_dir(dir.path().join(".hoh/exports"))?
        .map(|e| Ok::<_, std::io::Error>(e?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names, vec![format!("{}.txt", sha256_hex(text.as_bytes()))]);
    Ok(())
}

// LOW7-R-102 (M4T05S4-108): PublishedUnsynced states that `path` holds this export's published
// file. When another file took the name before the sync failed (the reviewer's P6), the error is
// the identity error; the foreign file is left alone.
#[test]
fn s4low7_fix1_r102_unsynced_names_only_this_exports_published_file() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-ident-")
        .tempdir()?;
    init_git_project(dir.path())?;
    let text = "our exported bytes";
    let target = dir
        .path()
        .join(".hoh/exports")
        .join(format!("{}.txt", sha256_hex(text.as_bytes())));
    let foreign = dir.path().join("foreign.txt");
    std::fs::write(&foreign, b"FOREIGN BYTES")?;
    let result =
        export_plain_text_with_fault(dir.path(), Direct::shared(), "file", text, &|step| {
            if step == ExportStep::SyncDir {
                std::fs::rename(&foreign, &target)?;
                Err(std::io::Error::other("injected directory fsync failure"))
            } else {
                Ok(())
            }
        });
    assert!(
        !matches!(result, Err(ExportError::PublishedUnsynced { .. })),
        "PublishedUnsynced names a file that is not this export's: {result:?}"
    );
    assert!(
        matches!(&result, Err(ExportError::Io { path, message }) if path == &target && message == "export file identity changed"),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&target)?, b"FOREIGN BYTES");
    let view = export_status_view(&result);
    assert!(view.contains("status error"), "{view}");
    assert!(view.contains("export failed"), "{view}");
    assert!(!view.contains("published"), "{view}");
    assert!(!view.contains("copied to file"), "{view}");
    Ok(())
}

// LOW7-R-103 (M4T05S4-303): the project path itself is opened without following a link, and the
// refusal names it (the reviewer's mutant that fell back to the bare OS text survived).
#[test]
fn s4low7_fix1_303_symlinked_project_path_is_refused_by_name() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4low7-projlink-")
        .tempdir()?;
    let real = dir.path().join("real-project");
    std::fs::create_dir(&real)?;
    init_git_project(&real)?;
    let link = dir.path().join("project-link");
    std::os::unix::fs::symlink(&real, &link)?;
    let text = "public text";
    let err = open_exports_dir(&link).expect_err("the project path must be opened, not followed");
    assert_symlink_refusal(&link, &err);
    let err = export_plain_text(&link, Direct::shared(), "file", text)
        .expect_err("a symlinked project path must be refused");
    assert_symlink_refusal(&link, &err);
    let usage = exports_usage(&link).expect_err("usage must not read through a symlinked project");
    assert_eq!(
        usage.to_string(),
        format!(
            "{}: it is a symbolic link; exports usage is not read through it",
            link.display()
        )
    );
    assert_eq!(
        std::fs::read_dir(real.join(".hoh/exports"))?.count(),
        0,
        "nothing was written through the link"
    );
    assert!(git_status_porcelain(&real)?.is_empty());
    Ok(())
}
