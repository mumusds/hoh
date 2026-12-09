//! S4 round-1 reviewer reproductions. Real git/filesystem; hook spawners change one boundary.
use super::*;
use crate::block_export::{create_temp_export_file, open_exports_dir};
use hoh_core::spawn::{Helper, HelperStderr, Spawner, WaitOnly};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Hook = dyn Fn(usize, &mut Command) -> std::io::Result<()> + Send + Sync;

struct HookSpawner {
    calls: AtomicUsize,
    hook: Box<Hook>,
}

impl std::fmt::Debug for HookSpawner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookSpawner").finish_non_exhaustive()
    }
}

impl Spawner for HookSpawner {
    fn helper(&self, command: &mut Command, stderr: HelperStderr) -> std::io::Result<Helper> {
        (self.hook)(self.calls.fetch_add(1, Ordering::SeqCst) + 1, command)?;
        Direct::plain().helper(command, stderr)
    }

    fn host(&self, _: &mut Command) -> std::io::Result<WaitOnly> {
        Err(std::io::Error::other("export must not start a host"))
    }
}

fn hooked(
    hook: impl Fn(usize, &mut Command) -> std::io::Result<()> + Send + Sync + 'static,
) -> Arc<dyn Spawner> {
    Arc::new(HookSpawner {
        calls: AtomicUsize::new(0),
        hook: Box::new(hook),
    })
}

fn project(git: bool) -> R<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix("m4t05-s4fix1-").tempdir()?;
    if git {
        init_git_project(dir.path())?;
    } else {
        hoh_core::state_dir::ensure(&dir.path().join(".hoh"))?;
    }
    Ok(dir)
}

fn only_temp(dir: &Path) -> std::io::Result<PathBuf> {
    let paths = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(
        paths.len(),
        1,
        "fixture owns exactly one export temp: {paths:?}"
    );
    assert!(
        paths[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".export-")
    );
    Ok(paths[0].clone())
}

#[test]
fn s4fix1_e03c_fourth_git_call_keeps_fd_and_foreign_temp_on_failure() -> R {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    let observed = Arc::new(Mutex::new(None));
    let record = Arc::clone(&observed);
    let spawner = hooked(move |call, _| {
        if call == 4 {
            let temp = only_temp(&exports)?;
            let before = std::fs::metadata(&temp)?;
            // Observe the lifetime independently of inode allocator behaviour on this filesystem.
            let held = std::fs::read_dir("/proc/self/fd")?
                .filter_map(Result::ok)
                .any(|entry| {
                    std::fs::metadata(entry.path())
                        .is_ok_and(|m| m.dev() == before.dev() && m.ino() == before.ino())
                });
            std::fs::remove_file(&temp)?; // the hook replaces this test's recorded temp
            std::fs::write(&temp, b"foreign file at the old temp name")?;
            let after = std::fs::metadata(&temp)?;
            *record.lock().unwrap() = Some((temp, held, before.ino() == after.ino()));
            return Err(std::io::Error::other("E03c second ignore check fails"));
        }
        Ok(())
    });
    let result = export_plain_text(dir.path(), spawner, "file", "public text");
    assert!(result.is_err(), "{result:?}");
    let (temp, held, reused) = observed.lock().unwrap().clone().expect("fourth git call");
    let remaining = std::fs::read(&temp).ok();
    eprintln!(
        "E03c held_fd={held}, inode_reused={reused}, foreign_survived={}",
        remaining.is_some()
    );
    assert_eq!(
        remaining.as_deref(),
        Some(b"foreign file at the old temp name".as_slice())
    );
    assert!(
        held,
        "temp fd must remain open through the fourth git call even on filesystems that do not reuse the inode"
    );
    Ok(())
}

#[test]
fn s4fix1_e03_swapped_temp_is_not_published() -> R {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    let observed = Arc::new(Mutex::new(None));
    let record = Arc::clone(&observed);
    let spawner = hooked(move |call, _| {
        if call == 4 {
            let temp = only_temp(&exports)?;
            std::fs::remove_file(&temp)?;
            std::fs::write(&temp, b"USER FILE CONTENT")?;
            *record.lock().unwrap() = Some(temp);
        }
        Ok(())
    });
    let result = export_plain_text(dir.path(), spawner, "file", "public text");
    assert!(
        result.is_err(),
        "swapped temp must not yield a receipt: {result:?}"
    );
    assert!(
        !dir.path()
            .join(".hoh/exports")
            .join(format!("{}.txt", sha256_hex(b"public text")))
            .exists()
    );
    assert_eq!(
        std::fs::read(observed.lock().unwrap().as_ref().expect("swapped"))?,
        b"USER FILE CONTENT"
    );
    Ok(())
}

#[test]
fn s4fix1_post_rename_checks_target_against_held_file() -> R {
    let dir = project(false)?;
    let target = dir
        .path()
        .join(".hoh/exports")
        .join(format!("{}.txt", sha256_hex(b"public text")));
    let result = export_plain_text_with_fault(
        dir.path(),
        Direct::shared(),
        "file",
        "public text",
        &|step| {
            if step == ExportStep::SyncDir {
                // The export has renamed its own file; a different actor replaces the target.
                std::fs::remove_file(&target)?;
                std::fs::write(&target, b"foreign published target")?;
            }
            Ok(())
        },
    );
    assert!(
        result.is_err(),
        "post-rename identity must not return a false receipt: {result:?}"
    );
    assert_eq!(
        std::fs::read(target)?,
        b"foreign published target",
        "never unlink a published target on error"
    );
    Ok(())
}

fn swapped_directory(step_to_swap: ExportStep) -> R {
    let dir = project(false)?;
    let exports = dir.path().join(".hoh/exports");
    let moved = dir.path().join("exports-moved-by-test");
    let result = export_plain_text_with_fault(
        dir.path(),
        Direct::shared(),
        "file",
        "public text",
        &|step| {
            if step == step_to_swap {
                std::fs::rename(&exports, &moved)?;
                std::fs::create_dir(&exports)?;
                std::fs::write(exports.join("user.txt"), b"keep user export")?;
            }
            Ok(())
        },
    );
    assert!(
        result.is_err(),
        "directory replacement must not yield a receipt: {result:?}"
    );
    assert_eq!(
        std::fs::read(exports.join("user.txt"))?,
        b"keep user export"
    );
    assert_eq!(std::fs::read_dir(exports)?.count(), 1);
    if step_to_swap == ExportStep::BeforeRename {
        assert_eq!(
            std::fs::read_dir(moved)?.count(),
            0,
            "refuse before publishing; clean only the held, unrenamed temp"
        );
    } else {
        assert_eq!(
            std::fs::read(moved.join(format!("{}.txt", sha256_hex(b"public text"))))?,
            b"public text",
            "never unlink the export after rename"
        );
    }
    Ok(())
}

#[test]
fn s4fix1_e07_non_git_directory_swap_before_rename_is_refused() -> R {
    swapped_directory(ExportStep::BeforeRename)
}

#[test]
fn s4fix1_e07_non_git_directory_swap_after_rename_is_refused() -> R {
    swapped_directory(ExportStep::SyncDir)
}

#[test]
fn s4fix1_unlink_identity_does_not_follow_replacement_symlink() -> R {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    let observed = Arc::new(Mutex::new(None));
    let record = Arc::clone(&observed);
    let spawner = hooked(move |call, _| {
        if call == 4 {
            let temp = only_temp(&exports)?;
            let original = exports.join("original-held-by-test");
            std::fs::rename(&temp, &original)?;
            std::os::unix::fs::symlink(&original, &temp)?;
            *record.lock().unwrap() = Some((temp, original));
            return Err(std::io::Error::other(
                "refuse after replacing temp with symlink",
            ));
        }
        Ok(())
    });
    let result = export_plain_text(dir.path(), spawner, "file", "public text");
    assert!(result.is_err());
    let (temp, original) = observed.lock().unwrap().clone().expect("fourth git call");
    assert!(
        std::fs::symlink_metadata(temp)?.is_symlink(),
        "do not unlink somebody else's symlink even when it points to our inode"
    );
    assert_eq!(std::fs::read(original)?, b"public text");
    Ok(())
}

#[test]
fn s4fix1_first_ignore_check_sees_an_existing_empty_exports_directory() -> R {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    let spawner = hooked(move |call, _| {
        if call == 1 {
            assert!(
                exports.is_dir(),
                "directory-only Git patterns need an existing directory"
            );
            assert_eq!(
                std::fs::read_dir(&exports)?.count(),
                0,
                "no temp before the first ignore check"
            );
        }
        Ok(())
    });
    export_plain_text(dir.path(), spawner, "file", "public text")?;
    Ok(())
}

#[test]
fn s4fix1_e02_inherited_git_repository_cannot_bypass_project_ignore() -> R {
    let dir = project(true)?;
    let other = project(true)?;
    std::fs::remove_file(dir.path().join(".hoh/.gitignore"))?;
    // Environment changes belong to this child only; the test harness stays parallel-safe.
    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "block_export::tests::fix1::s4fix1_e02_child",
            "--ignored",
            "--nocapture",
        ])
        .env("S4FIX1_PROJECT", dir.path())
        .env("GIT_DIR", other.path().join(".git"))
        .env("GIT_WORK_TREE", other.path())
        .output()?;
    assert!(
        output.status.success(),
        "E02 child: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!git_status_porcelain(dir.path())?.contains("exports"));
    Ok(())
}

#[test]
#[ignore = "process helper; invoked by s4fix1_e02_inherited_git_repository_cannot_bypass_project_ignore"]
fn s4fix1_e02_child() -> R {
    let dir = PathBuf::from(std::env::var_os("S4FIX1_PROJECT").ok_or("missing child project")?);
    let result = export_plain_text(&dir, Direct::shared(), "file", "public text");
    assert!(
        matches!(result, Err(ExportError::IgnoreRuleMissing { .. })),
        "foreign Git environment bypassed guard: {result:?}"
    );
    Ok(())
}

#[test]
fn s4fix1_git_environment_and_locale_are_pinned_at_every_call() -> R {
    let dir = project(true)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let spawner = hooked(move |_, command| {
        let vars: std::collections::BTreeMap<_, _> = command.get_envs().collect();
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_CEILING_DIRECTORIES",
            "LANGUAGE",
        ] {
            assert_eq!(
                vars.get(std::ffi::OsStr::new(key)),
                Some(&None),
                "{key} must be cleared"
            );
        }
        assert_eq!(
            vars.get(std::ffi::OsStr::new("LC_ALL")),
            Some(&Some(std::ffi::OsStr::new("C")))
        );
        seen.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    export_plain_text(dir.path(), spawner, "file", "public text")?;
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    Ok(())
}

#[test]
fn s4fix1_git_toplevel_outside_project_is_refused() -> R {
    let dir = project(true)?;
    let other = project(true)?;
    let other_path = other.path().to_owned();
    let spawner = hooked(move |call, command| {
        if call == 1 {
            *command = Command::new("git");
            command
                .arg("-C")
                .arg(&other_path)
                .args(["rev-parse", "--show-toplevel"])
                .stdout(std::process::Stdio::piped());
        }
        Ok(())
    });
    let result = check_exports_ignored(dir.path(), spawner, None);
    assert!(
        matches!(result, Err(ExportError::IgnoreRuleMissing { .. })),
        "foreign top must refuse: {result:?}"
    );
    Ok(())
}

#[test]
fn s4fix1_e10h_directory_reinclude_refuses_before_writing_any_temp() -> R {
    let dir = project(true)?;
    std::fs::write(
        dir.path().join(".hoh/.gitignore"),
        "*\n!exports/\n!exports/.export-[0-9]*\n",
    )?;
    let writes = AtomicUsize::new(0);
    let result = export_plain_text_with_fault(
        dir.path(),
        Direct::shared(),
        "file",
        "public text",
        &|step| {
            if step == ExportStep::WriteTemp {
                writes.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        },
    );
    assert!(
        matches!(result, Err(ExportError::IgnoreRuleMissing { .. })),
        "{result:?}"
    );
    assert_eq!(
        writes.load(Ordering::SeqCst),
        0,
        "E10H: do not write body before knowing the real temp shape is ignored"
    );
    assert!(!git_status_porcelain(dir.path())?.contains("exports"));
    Ok(())
}

#[test]
fn s4fix1_e10_directory_only_ignore_allows_first_export() -> R {
    let dir = project(true)?;
    std::fs::remove_file(dir.path().join(".hoh/.gitignore"))?;
    std::fs::write(dir.path().join(".git/info/exclude"), ".hoh/exports/\n")?;
    let result = export_plain_text(dir.path(), Direct::shared(), "file", "public text")?;
    assert_eq!(std::fs::read(result.path)?, b"public text");
    assert!(git_status_porcelain(dir.path())?.is_empty());
    Ok(())
}

#[test]
fn s4fix1_e01_unicode_git_subdirectory_uses_nul_paths() -> R {
    let dir = project(true)?;
    let project = dir.path().join("工具");
    std::fs::create_dir(&project)?;
    hoh_core::state_dir::ensure(&project.join(".hoh"))?;
    let result = export_plain_text(&project, Direct::shared(), "file", "public text")?;
    assert_eq!(std::fs::read(result.path)?, b"public text");
    assert!(git_status_porcelain(dir.path())?.is_empty());
    Ok(())
}

#[test]
fn s4fix1_e14_missing_hoh_is_refused_without_creating_state() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t05-s4fix1-missing-")
        .tempdir()?;
    let result = export_plain_text(dir.path(), Direct::shared(), "file", "public text");
    assert!(
        matches!(result, Err(ExportError::Io { .. })),
        "state_dir::ensure owns .hoh creation: {result:?}"
    );
    assert!(!dir.path().join(".hoh").exists());
    Ok(())
}

#[test]
fn s4fix1_exports_created_with_private_mode() -> R {
    let dir = project(false)?;
    let (path, _) = open_exports_dir(dir.path())?;
    assert_eq!(std::fs::metadata(path)?.mode() & 0o777, 0o700);
    Ok(())
}

fn symlink_refused(component: &str) -> R {
    let dir = project(false)?;
    let victim = tempfile::Builder::new()
        .prefix("m4t05-s4fix1-victim-")
        .tempdir()?;
    let link = dir.path().join(component);
    if component == ".hoh" {
        std::fs::rename(&link, dir.path().join("original-state"))?;
        std::fs::create_dir(victim.path().join("exports"))?;
    }
    std::os::unix::fs::symlink(victim.path(), &link)?;
    // Test only the directory-opening guard: Git and later identity checks cannot mask it.
    assert!(
        open_exports_dir(dir.path()).is_err(),
        "{component} symlink was followed"
    );
    assert!(std::fs::symlink_metadata(link)?.is_symlink());
    Ok(())
}

#[test]
fn s4fix1_mr2_hoh_symlink_refused_by_open_chain() -> R {
    symlink_refused(".hoh")
}

#[test]
fn s4fix1_mr2_exports_symlink_refused_by_open_chain() -> R {
    symlink_refused(".hoh/exports")
}

// M4T05S4-400: each collision is made through the `before_create` hook for the exact proposed
// name, so the test does not depend on the process-wide `EXPORT_TEMP_SEQ` standing still between
// its read and the call (a parallel test advancing the counter by 1000 let the old version skip
// every pre-built file). Every proposal but the last meets an existing file: O_EXCL skips each
// without truncating it, and the last proposal opens a new, empty file of its own.
#[test]
fn s4fix1_mr5_exclusive_temp_creation_preserves_colliding_files() -> R {
    let dir = project(false)?;
    let (path, fd) = open_exports_dir(dir.path())?;
    let created = Mutex::new(Vec::new());
    let result = create_temp_export_file(&path, &fd, &|name| {
        if created.lock().unwrap().len() < 999 {
            let entry = path.join(name);
            std::fs::write(&entry, b"already owned; never truncate")
                .map_err(|e| super::super::io_err(&entry, e))?;
            let ino = std::fs::metadata(&entry)
                .map_err(|e| super::super::io_err(&entry, e))?
                .ino();
            created.lock().unwrap().push((entry, ino));
        }
        Ok(())
    });
    let (name, file) = result.expect("the 1000th proposal meets no file");
    let created = created.into_inner().unwrap();
    assert_eq!(created.len(), 999, "every earlier proposal collided");
    for (entry, ino) in created.iter() {
        assert_eq!(
            std::fs::read(entry)?,
            b"already owned; never truncate",
            "{}",
            entry.display()
        );
        assert_eq!(std::fs::metadata(entry)?.ino(), *ino);
    }
    assert!(name.starts_with(".export-"), "{name}");
    assert!(
        created
            .iter()
            .all(|(entry, _)| entry.file_name() != Some(std::ffi::OsStr::new(&name))),
        "the opened name {name} must be a proposal of its own"
    );
    assert_eq!(file.metadata()?.len(), 0, "a fresh exclusive file is empty");
    assert_eq!(std::fs::read_dir(&path)?.count(), 1000);
    Ok(())
}

#[test]
fn s4fix1_mr4_check_ignore_error_is_not_permission_to_export() -> R {
    let dir = project(true)?;
    let spawner = hooked(|_, command| {
        if command.get_args().any(|arg| arg == "check-ignore") {
            // Appending an option after the old guard's `--` would only add a path. Make Git
            // itself fail before evaluating paths, without bypassing the production spawner.
            command.env("GIT_CONFIG_COUNT", "not-an-integer");
        }
        Ok(())
    });
    let result = export_plain_text(dir.path(), spawner, "file", "public text");
    assert!(
        matches!(result, Err(ExportError::IgnoreRuleMissing { .. })),
        "failed check-ignore must refuse: {result:?}"
    );
    Ok(())
}

fn unwritable_error_view() -> R<(String, PathBuf)> {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    std::fs::create_dir(&exports)?;
    let _restore = RestoreMode {
        path: exports.clone(),
        mode: 0o700,
    };
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(0o500))?;
    let result = export_plain_text(dir.path(), Direct::shared(), "file", "public text");
    assert!(matches!(result, Err(ExportError::Io { .. })), "{result:?}");
    Ok((export_status_view(&result), exports))
}

#[test]
fn s4fix1_mr3_error_view_keeps_path() -> R {
    if skip_mode_clause_as_root("M4T05S4-110: a 0o500 exports directory still admits root") {
        return Ok(());
    }
    let (view, path) = unwritable_error_view()?;
    assert!(view.contains(&path.display().to_string()), "{view}");
    Ok(())
}

#[test]
fn s4fix1_mr3_error_view_keeps_reason() -> R {
    if skip_mode_clause_as_root("M4T05S4-110: a 0o500 exports directory still admits root") {
        return Ok(());
    }
    let (view, _) = unwritable_error_view()?;
    assert!(view.contains("Permission denied"), "{view}");
    Ok(())
}

#[test]
fn s4fix1_mr5_removing_only_excl_cannot_open_an_existing_name() -> R {
    let dir = project(false)?;
    let (path, fd) = open_exports_dir(dir.path())?;
    let created = Mutex::new(Vec::new());
    let result = create_temp_export_file(&path, &fd, &|name| {
        // Create a collision for this exact proposal, independent of other tests' sequence use.
        let entry = path.join(name);
        std::fs::write(&entry, b"owned before openat")
            .map_err(|e| super::super::io_err(&entry, e))?;
        let ino = std::fs::metadata(&entry)
            .map_err(|e| super::super::io_err(&entry, e))?
            .ino();
        created.lock().unwrap().push((entry, ino));
        Ok(())
    });
    assert!(
        result.is_err(),
        "O_EXCL must refuse opening an existing name even without TRUNC"
    );
    let created = created.lock().unwrap();
    assert_eq!(created.len(), 1000);
    for (entry, ino) in created.iter() {
        assert_eq!(std::fs::read(entry)?, b"owned before openat");
        assert_eq!(std::fs::metadata(entry)?.ino(), *ino);
    }
    Ok(())
}

#[test]
fn s4fix1_mr4_nonzero_exit_refused_even_with_all_paths_on_stdout() -> R {
    let dir = project(true)?;
    let paths = vec![
        ".hoh/exports".to_owned(),
        format!(".hoh/exports/{}.txt", "0".repeat(64)),
        format!(".hoh/exports/.export-{}-0.tmp", std::process::id()),
    ];
    let spawner = hooked(move |_, command| {
        if command.get_args().any(|arg| arg == "check-ignore") {
            // Fault-injected helper response: complete stdout cannot authorize a failed check.
            // The preceding rev-parse and ls-files still run real Git. This is not live Git output.
            *command = Command::new("sh");
            command
                .args([
                    "-c",
                    "printf '%s\\0' \"$@\"; printf 'injected check failure\\n' >&2; exit 128",
                    "s4fix1-check-ignore-fixture",
                ])
                .args(&paths)
                .stdout(std::process::Stdio::piped());
        }
        Ok(())
    });
    let result = check_exports_ignored(dir.path(), spawner, None);
    assert!(
        matches!(result, Err(ExportError::IgnoreRuleMissing { .. })),
        "nonzero exit must be rejected independently of stdout coverage: {result:?}"
    );
    Ok(())
}

// M4T05S4-300 (round 2, reviewer 1): the guard's paths are relative to the project, so a project
// directory whose name starts with ':' is never read as pathspec magic (':' -> the toplevel's own
// `.hoh/exports`, '::x' -> the sibling `x/.hoh/exports`).
#[test]
fn s4fix1_r2_300_colon_project_directory_is_not_pathspec_magic() -> R {
    let dir = project(true)?;
    let sibling = dir.path().join("x");
    std::fs::create_dir(&sibling)?;
    hoh_core::state_dir::ensure(&sibling.join(".hoh"))?;
    for name in [":", "::x"] {
        let project = dir.path().join(name);
        std::fs::create_dir(&project)?;
        hoh_core::state_dir::ensure(&project.join(".hoh"))?;
        let first = export_plain_text(&project, Direct::shared(), "file", "public text")?;
        assert_eq!(std::fs::read(&first.path)?, b"public text", "{name}");
        assert!(git_status_porcelain(dir.path())?.is_empty(), "{name}");

        std::fs::remove_file(project.join(".hoh/.gitignore"))?;
        let refused = export_plain_text(&project, Direct::shared(), "file", "other text");
        assert!(
            matches!(refused, Err(ExportError::IgnoreRuleMissing { .. })),
            "{name}: another directory's ignore rule stood in for the project's: {refused:?}"
        );
        assert_eq!(
            std::fs::read_dir(project.join(".hoh/exports"))?.count(),
            1,
            "{name}: only the first export exists"
        );
        hoh_core::state_dir::ensure(&project.join(".hoh"))?;
    }
    assert!(git_status_porcelain(dir.path())?.is_empty());
    Ok(())
}

// M4T05S4-301 (round 2, reviewer 1): the exports-directory identity check that follows the first
// ignore check has a negative of its own. The directory is moved to a place git does not ignore
// while the third git call (check-ignore) runs; the export stops before it creates any file.
#[test]
fn s4fix1_r2_301_exports_moved_during_first_check_is_refused_before_create() -> R {
    let dir = project(true)?;
    let exports = dir.path().join(".hoh/exports");
    std::fs::create_dir(&exports)?;
    let moved = dir.path().join("moved-exports");
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let (from, to) = (exports.clone(), moved.clone());
    let spawner = hooked(move |call, _| {
        seen.store(call, Ordering::SeqCst);
        if call == 3 {
            std::fs::rename(&from, &to)?;
            std::fs::create_dir(&from)?;
        }
        Ok(())
    });
    let steps = Mutex::new(Vec::new());
    let result =
        export_plain_text_with_fault(dir.path(), spawner, "file", "public text", &|step| {
            steps.lock().unwrap().push(step);
            Ok(())
        });
    assert!(
        matches!(&result, Err(ExportError::Io { message, .. }) if message.contains("exports directory identity changed")),
        "{result:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "refused before the second ignore check"
    );
    assert!(
        steps.lock().unwrap().is_empty(),
        "no write step was reached"
    );
    assert_eq!(std::fs::read_dir(&moved)?.count(), 0);
    assert_eq!(std::fs::read_dir(&exports)?.count(), 0);
    assert!(git_status_porcelain(dir.path())?.is_empty());
    Ok(())
}
