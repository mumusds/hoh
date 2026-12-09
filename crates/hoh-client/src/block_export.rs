//! Plain-text block export to `.hoh/exports/<sha256>.txt` (REQ-012, AC-012-03, CR-028 §4).
//!
//! Clipboard mode supports only `file`; `osc52` is deferred and refused with zero OSC/DCS output.
//! Exports check that `.hoh/exports/` is git-ignored before creating any file, stream plain text
//! single-threaded to a same-directory temporary file, fsync, and publish via `renameat2` with
//! `RENAME_NOREPLACE` so an existing user file is never overwritten or unlinked.

#[cfg(test)]
mod tests;

use crate::artifact::{ArtifactFailure, BodySegment, get_range};
use crate::block_action::MAX_PAGE_BYTES;
use crate::block_cache::Utf8PageDecoder;
use crate::client::HostInfo;
use hoh_agents::probe::{ProbeEnv, find_on_path, run_status};
use hoh_core::spawn::{Helper, HelperStderr, Spawner, WaitOnly};
use rustix::fs::{
    AtFlags, MemfdFlags, Mode, OFlags, RenameFlags, fstat, fsync, memfd_create, mkdirat, open,
    openat, renameat_with, statat, unlinkat,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read as _, Seek as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static EXPORT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// Name prefix of an export's temporary file (`.export-<pid>-<seq>.tmp`), shared with the usage
/// listing of leftovers.
const EXPORT_TEMP_PREFIX: &str = ".export-";
const GIT_GUARD_TIMEOUT: Duration = Duration::from_secs(10);

/// Supported clipboard modes (CR-028 §4: `file` only; `osc52` is deferred and refused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMode {
    File,
}

/// Why a clipboard configuration value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardError {
    pub value: String,
    pub detail: String,
}

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for ClipboardError {}

impl ClipboardMode {
    /// Parse a `ui.clipboard` value. Only `"file"` is accepted; `"osc52"` and all other values
    /// are refused without emitting any terminal sequence.
    pub fn parse(value: &str) -> Result<Self, ClipboardError> {
        if value == "file" {
            Ok(Self::File)
        } else {
            Err(ClipboardError {
                value: value.to_owned(),
                detail: format!(
                    "ui.clipboard \"{value}\" is not allowed; only \"file\" is supported (osc52 is deferred)"
                ),
            })
        }
    }

    pub fn from_config(config: &hoh_core::config::Config) -> Result<Self, ClipboardError> {
        Self::parse(&config.ui.clipboard)
    }
}

/// Fault injection step for testing the single-threaded temp-file unlink invariant. A test hook
/// of this module's tests, not part of the crate's API (M4T05S4-112).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportStep {
    WriteTemp,
    FsyncTemp,
    BeforeRename,
    Rename,
    SyncDir,
}

/// Receipt of a completed plain-text file export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReceipt {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

/// Read-only storage accounting for `.hoh/exports/` (never deletes or GCs user exports).
///
/// Every directory entry is either a published export (`file_count`, `total_bytes`: a regular
/// file whose name does not start with `.`) or a leftover temporary file of an interrupted export
/// (`temp_files`, `temp_bytes`: a regular file named `.export-<pid>-<seq>.tmp`), listed on its
/// own so that a crash's leftovers are seen next to the user's exports. Directories and symbolic
/// links inside `exports` are not measured. Nothing is followed: entries are read with `lstat`,
/// and a `.hoh` or `.hoh/exports` that is itself a symbolic link is an error, as it is for the
/// export (M4T05S4-109).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportsUsage {
    pub dir: PathBuf,
    pub file_count: usize,
    pub total_bytes: u64,
    /// Leftover temporary files (`.export-<pid>-<seq>.tmp`) of interrupted exports.
    pub temp_files: usize,
    pub temp_bytes: u64,
}

/// Why a plain-text block export did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    ClipboardRefused {
        value: String,
        detail: String,
    },
    IgnoreRuleMissing {
        path: PathBuf,
        detail: String,
    },
    TargetExists {
        path: PathBuf,
    },
    NotText {
        detail: String,
    },
    InvalidUtf8 {
        offset: usize,
    },
    Artifact(ArtifactFailure),
    Io {
        path: PathBuf,
        message: String,
    },
    /// The export file is published under its final name, but the directory sync after the
    /// rename failed, so the name is not known to be durable. The bytes are at `path`; a retry
    /// finds them there and returns the same receipt (M4T05S4-108).
    PublishedUnsynced {
        path: PathBuf,
        message: String,
    },
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClipboardRefused { detail, .. } => f.write_str(detail),
            Self::IgnoreRuleMissing { path, detail } => {
                write!(f, "{}: {detail}", path.display())
            }
            Self::TargetExists { path } => {
                write!(
                    f,
                    "{}: existing user export file differs and was left untouched",
                    path.display()
                )
            }
            Self::NotText { detail } => f.write_str(detail),
            Self::InvalidUtf8 { offset } => {
                write!(
                    f,
                    "plain-text export failed: invalid UTF-8 at byte {offset}"
                )
            }
            Self::Artifact(err) => write!(f, "{err}"),
            Self::Io { path, message } => write!(f, "{}: {message}", path.display()),
            Self::PublishedUnsynced { path, message } => write!(
                f,
                "{}: the export file is published, but the exports directory could not be \
                 synced ({message}); a retry confirms the file",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ExportError {}

fn io_err(path: &Path, err: impl std::fmt::Display) -> ExportError {
    ExportError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    }
}

/// Why an `O_DIRECTORY | O_NOFOLLOW` open of a directory component failed (M4T05S4-303). A
/// symbolic link is named as one (Linux reports it as `ENOTDIR` here, because `O_DIRECTORY` is
/// checked before `O_NOFOLLOW`; the entry itself tells it from a regular file), and anything else
/// that is not a directory is named as that. Other errors keep the OS text.
fn dir_open_err(path: &Path, errno: rustix::io::Errno) -> ExportError {
    let io = std::io::Error::from(errno);
    let symlink = match errno {
        rustix::io::Errno::LOOP => true,
        rustix::io::Errno::NOTDIR => {
            std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
        }
        _ => false,
    };
    let reason = match (symlink, errno) {
        (true, _) => "it is a symbolic link; refusing to export through it",
        (false, rustix::io::Errno::NOTDIR) => {
            "it is not a directory; refusing to export through it"
        }
        (false, _) => "",
    };
    let message = if reason.is_empty() {
        io.to_string()
    } else {
        format!("{reason}: {io}")
    };
    ExportError::Io {
        path: path.to_path_buf(),
        message,
    }
}

fn has_git_ancestor(dir: &Path) -> bool {
    let mut cur = Some(dir);
    while let Some(path) = cur {
        if path.join(".git").exists() {
            return true;
        }
        cur = path.parent();
    }
    false
}

struct GitOutput {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Keep the existing managed probe lifetime/timeout while pinning Git's repository, locale and
/// input. A private memory file supplies NUL-delimited stdin without a writer thread or pipe wait.
#[derive(Debug)]
struct ExportGitSpawner {
    inner: Arc<dyn Spawner>,
    input: Option<Vec<u8>>,
}

impl Spawner for ExportGitSpawner {
    fn helper(&self, command: &mut Command, stderr: HelperStderr) -> std::io::Result<Helper> {
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_CEILING_DIRECTORIES",
            "LANGUAGE",
        ] {
            command.env_remove(key);
        }
        command.env("LC_ALL", "C");
        if let Some(input) = &self.input {
            let mut file = File::from(memfd_create("hoh-export-git-input", MemfdFlags::CLOEXEC)?);
            file.write_all(input)?;
            file.rewind()?;
            command.stdin(Stdio::from(file));
        }
        self.inner.helper(command, stderr)
    }

    fn host(&self, _: &mut Command) -> std::io::Result<WaitOnly> {
        Err(std::io::Error::other(
            "export Git guard cannot start a host",
        ))
    }
}

fn run_git(
    dir: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    spawner: Arc<dyn Spawner>,
) -> Result<GitOutput, String> {
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let git = find_on_path("git", &path_env).ok_or_else(|| "git not found on PATH".to_owned())?;
    let dir_str = dir
        .to_str()
        .ok_or_else(|| "project path is not valid UTF-8".to_owned())?;
    let mut full_args = Vec::with_capacity(args.len() + 2);
    full_args.push("-C");
    full_args.push(dir_str);
    full_args.extend_from_slice(args);
    let env = ProbeEnv {
        path: path_env,
        fixture_root: None,
        timeout: GIT_GUARD_TIMEOUT,
        log: None,
        deadline: None,
        cancel: None,
        spawner: Arc::new(ExportGitSpawner {
            inner: spawner,
            input: input.map(Vec::from),
        }),
    };
    let captured = run_status(&git, &full_args, &env).map_err(|e| e.to_string())?;
    Ok(GitOutput {
        code: captured.status.code(),
        stdout: captured.stdout,
        stderr: captured.stderr,
    })
}

/// Verify that `.hoh/exports/` (and optional `target_file`) is ignored and untracked in git.
///
/// Does not create state or restore ignore rules. The export pipeline first opens/creates the
/// empty exports directory, so directory-only ignore patterns apply before it creates a file.
pub fn check_exports_ignored(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    target_file: Option<&str>,
) -> Result<(), ExportError> {
    let sample = format!(".export-{}-0.tmp", std::process::id());
    check_exports_ignored_named(project, spawner, target_file, &sample)
}

fn check_exports_ignored_named(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    target_file: Option<&str>,
    temp_name: &str,
) -> Result<(), ExportError> {
    let exports_dir = project.join(".hoh/exports");
    let GitOutput {
        code,
        stdout,
        stderr,
    } = run_git(
        project,
        &["rev-parse", "--show-toplevel"],
        None,
        Arc::clone(&spawner),
    )
    .map_err(|detail| ExportError::IgnoreRuleMissing {
        path: exports_dir.clone(),
        detail: format!("could not check git ignore state: {detail}"),
    })?;
    if code == Some(128)
        && String::from_utf8_lossy(&stderr).contains("not a git repository")
        && !has_git_ancestor(project)
    {
        return Ok(());
    }
    if code != Some(0) {
        return Err(ExportError::IgnoreRuleMissing {
            path: exports_dir,
            detail: format!(
                "git rev-parse failed (exit {:?}): {}",
                code,
                String::from_utf8_lossy(&stderr).trim()
            ),
        });
    }
    let top_raw = std::str::from_utf8(&stdout).map_err(|e| io_err(project, e))?;
    let top_raw = top_raw.strip_suffix('\n').unwrap_or(top_raw);
    let top_canon = std::fs::canonicalize(top_raw).map_err(|e| io_err(Path::new(top_raw), e))?;
    let project_canon = std::fs::canonicalize(project).map_err(|e| io_err(project, e))?;
    if !project_canon.starts_with(&top_canon) {
        return Err(ExportError::IgnoreRuleMissing {
            path: exports_dir,
            detail: "git toplevel does not contain the project".to_owned(),
        });
    }
    // Both commands run in the project directory with paths relative to it. A path that starts
    // with `.hoh/` is never pathspec magic, whatever the project's own path is (M4T05S4-300: a
    // directory named ':' or '::x' made the toplevel-relative path select another `.hoh`).
    let mut paths = vec![
        ".hoh/exports".to_owned(),
        ".hoh/exports/0000000000000000000000000000000000000000000000000000000000000000.txt"
            .to_owned(),
        format!(".hoh/exports/{temp_name}"),
    ];
    if let Some(file) = target_file {
        paths.push(format!(".hoh/exports/{file}"));
    }

    let mut ls_args = vec!["ls-files", "-z", "--"];
    ls_args.extend(paths.iter().map(String::as_str));
    let GitOutput {
        code: ls_code,
        stdout: ls_out,
        stderr: ls_err,
    } = run_git(&project_canon, &ls_args, None, Arc::clone(&spawner)).map_err(|detail| {
        ExportError::IgnoreRuleMissing {
            path: exports_dir.clone(),
            detail: format!("git ls-files failed: {detail}"),
        }
    })?;
    if ls_code != Some(0) {
        return Err(ExportError::IgnoreRuleMissing {
            path: exports_dir,
            detail: format!(
                "git ls-files failed (exit {:?}): {}",
                ls_code,
                String::from_utf8_lossy(&ls_err).trim()
            ),
        });
    }
    if let Some(tracked) = ls_out
        .split(|b| *b == 0)
        .find(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
    {
        return Err(ExportError::IgnoreRuleMissing {
            path: exports_dir,
            detail: format!(
                "{tracked} is tracked by git; exports must remain untracked and ignored"
            ),
        });
    }

    let mut input = Vec::new();
    for path in &paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let GitOutput {
        code: ign_code,
        stdout: ign_out,
        stderr: ign_err,
    } = run_git(
        &project_canon,
        &["check-ignore", "--stdin", "-z"],
        Some(&input),
        spawner,
    )
    .map_err(|detail| ExportError::IgnoreRuleMissing {
        path: exports_dir.clone(),
        detail: format!("git check-ignore failed: {detail}"),
    })?;
    if ign_code != Some(0) && ign_code != Some(1) {
        return Err(ExportError::IgnoreRuleMissing {
            path: exports_dir,
            detail: format!(
                "git check-ignore failed (exit {:?}): {}",
                ign_code,
                String::from_utf8_lossy(&ign_err).trim()
            ),
        });
    }
    let ignored: BTreeSet<&[u8]> = ign_out.split(|b| *b == 0).collect();
    for required in &paths {
        if !ignored.contains(required.as_bytes()) {
            return Err(ExportError::IgnoreRuleMissing {
                path: exports_dir,
                detail: format!(
                    "{required} is not ignored by git; restore the .hoh/exports ignore rule before exporting"
                ),
            });
        }
    }
    Ok(())
}

/// Guards the single temporary file created inside `.hoh/exports/` by this export action.
struct TempExportGuard<'a> {
    dir_fd: &'a OwnedFd,
    temp_name: String,
    file: File,
    renamed: bool,
}

fn same_file(dir_fd: &OwnedFd, name: &str, held: &impl AsFd) -> bool {
    let Ok(held) = fstat(held) else {
        return false;
    };
    statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|entry| entry.st_dev == held.st_dev && entry.st_ino == held.st_ino)
}

impl TempExportGuard<'_> {
    fn verify_identity(&self, name: &str, path: &Path) -> Result<(), ExportError> {
        if same_file(self.dir_fd, name, &self.file) {
            Ok(())
        } else {
            Err(io_err(path, "export file identity changed"))
        }
    }
}

impl Drop for TempExportGuard<'_> {
    fn drop(&mut self) {
        // File deletion invariant (M4-T05 S4, CR-028 §4, docs/24 §2.6):
        // The ONLY unlink allowed here is of the temporary file this exact export action created
        // in the same `.hoh/exports/` directory (`O_CREAT | O_EXCL`) and has not yet renamed into
        // place (`!self.renamed`). Hold its File until this decision, preventing inode reuse.
        // Compare fstat(held fd) to statat(SYMLINK_NOFOLLOW) of the directory entry. Never
        // delete a user's export file, never overwrite an existing target (`RENAME_NOREPLACE`),
        // and never add a GC for exports.
        //
        // Residual window (M4T05S4-302): between that statat and the unlinkat below, another
        // process of the same user could rename a different file onto the temporary name, and
        // that file would then be unlinked. It needs a rename onto our private, unpredictable
        // name within microseconds; no fault point of the pipeline can widen it, and an
        // O_TMPFILE + linkat replacement is left for a file-system decision. The check is a
        // guard, not an absolute guarantee.
        if self.renamed {
            return;
        }
        if same_file(self.dir_fd, &self.temp_name, &self.file) {
            let _ = unlinkat(self.dir_fd, &self.temp_name, AtFlags::empty());
        }
    }
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn open_hoh_dir(project: &Path) -> Result<OwnedFd, ExportError> {
    let project_fd =
        open(project, directory_flags(), Mode::empty()).map_err(|e| dir_open_err(project, e))?;
    // `.hoh` belongs to state_dir::ensure. Do not create it or follow a symlink at any level.
    openat(&project_fd, ".hoh", directory_flags(), Mode::empty())
        .map_err(|e| dir_open_err(&project.join(".hoh"), e))
}

fn open_exports_dir(project: &Path) -> Result<(PathBuf, OwnedFd), ExportError> {
    let hoh_fd = open_hoh_dir(project)?;
    let hoh_dir = project.join(".hoh");
    let exports_dir = hoh_dir.join("exports");
    match mkdirat(&hoh_fd, "exports", Mode::RUSR | Mode::WUSR | Mode::XUSR) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(e) => return Err(io_err(&exports_dir, std::io::Error::from(e))),
    }
    let fd = openat(&hoh_fd, "exports", directory_flags(), Mode::empty())
        .map_err(|e| dir_open_err(&exports_dir, e))?;
    Ok((exports_dir, fd))
}

fn verify_exports_dir(
    project: &Path,
    exports_dir: &Path,
    held: &OwnedFd,
) -> Result<(), ExportError> {
    let hoh_fd = open_hoh_dir(project)?;
    if same_file(&hoh_fd, "exports", held) {
        Ok(())
    } else {
        Err(io_err(exports_dir, "exports directory identity changed"))
    }
}

fn create_temp_export_file(
    exports_dir: &Path,
    dir_fd: &OwnedFd,
    before_create: &dyn Fn(&str) -> Result<(), ExportError>,
) -> Result<(String, File), ExportError> {
    for _ in 0..1_000 {
        let seq = EXPORT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!("{EXPORT_TEMP_PREFIX}{}-{seq}.tmp", std::process::id());
        // Check this exact proposed name, including after an O_EXCL collision, before writing.
        before_create(&temp_name)?;
        match openat(
            dir_fd,
            &temp_name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        ) {
            Ok(fd) => {
                return Ok((temp_name, File::from(fd)));
            }
            Err(rustix::io::Errno::EXIST) => continue,
            Err(err) => {
                return Err(io_err(
                    &exports_dir.join(&temp_name),
                    std::io::Error::from(err),
                ));
            }
        }
    }
    Err(io_err(
        exports_dir,
        "could not allocate a unique temporary export filename",
    ))
}

/// Check whether an existing regular file at `target_name` inside `dir_fd` already holds the
/// exact exported bytes (`expected_sha256` and `expected_bytes`). Never follows symlinks.
fn existing_target_matches(
    dir_fd: &OwnedFd,
    target_name: &str,
    expected_sha256: &str,
    expected_bytes: u64,
) -> bool {
    let Ok(fd) = openat(
        dir_fd,
        target_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let mut file = File::from(fd);
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() != expected_bytes {
        return false;
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    if total != expected_bytes {
        return false;
    }
    let got: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    got == expected_sha256 && same_file(dir_fd, target_name, &file)
}

/// The failure after the rename: the file is published, the directory sync is what failed.
fn unsynced(target: &Path, exports_dir: &Path, err: impl std::fmt::Display) -> ExportError {
    ExportError::PublishedUnsynced {
        path: target.to_path_buf(),
        message: format!("{}: {err}", exports_dir.display()),
    }
}

/// Single-threaded streaming write -> fsync -> `RENAME_NOREPLACE` export pipeline.
fn export_stream_with_fault<F>(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    clipboard: &str,
    fault: &dyn Fn(ExportStep) -> std::io::Result<()>,
    mut feed: F,
) -> Result<ExportReceipt, ExportError>
where
    F: FnMut(&mut dyn FnMut(&[u8]) -> Result<(), ExportError>) -> Result<(), ExportError>,
{
    ClipboardMode::parse(clipboard).map_err(|err| ExportError::ClipboardRefused {
        value: err.value,
        detail: err.detail,
    })?;
    let (exports_dir, dir_fd) = open_exports_dir(project)?;
    let (temp_name, file) = create_temp_export_file(&exports_dir, &dir_fd, &|name| {
        check_exports_ignored_named(project, Arc::clone(&spawner), None, name)?;
        verify_exports_dir(project, &exports_dir, &dir_fd)
    })?;
    let temp_path = exports_dir.join(&temp_name);
    let mut guard = TempExportGuard {
        dir_fd: &dir_fd,
        temp_name,
        file,
        renamed: false,
    };

    let mut hasher = Sha256::new();
    let mut total_bytes = 0u64;
    let mut write_checked = false;
    let mut write_chunk = |chunk: &[u8]| -> Result<(), ExportError> {
        if !write_checked {
            fault(ExportStep::WriteTemp).map_err(|e| io_err(&temp_path, e))?;
            write_checked = true;
        }
        guard
            .file
            .write_all(chunk)
            .map_err(|e| io_err(&temp_path, e))?;
        hasher.update(chunk);
        total_bytes += chunk.len() as u64;
        Ok(())
    };
    feed(&mut write_chunk)?;
    if !write_checked {
        fault(ExportStep::WriteTemp).map_err(|e| io_err(&temp_path, e))?;
    }
    fault(ExportStep::FsyncTemp).map_err(|e| io_err(&temp_path, e))?;
    guard.file.sync_all().map_err(|e| io_err(&temp_path, e))?;

    let sha256: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let target_name = format!("{sha256}.txt");
    let target_path = exports_dir.join(&target_name);

    // Re-check with the concrete filename before publishing (catches file-specific `!sha.txt`).
    check_exports_ignored_named(project, spawner, Some(&target_name), &guard.temp_name)?;
    fault(ExportStep::BeforeRename).map_err(|e| io_err(&target_path, e))?;
    fault(ExportStep::Rename).map_err(|e| io_err(&target_path, e))?;
    verify_exports_dir(project, &exports_dir, &dir_fd)?;
    guard.verify_identity(&guard.temp_name, &temp_path)?;

    match renameat_with(
        &dir_fd,
        &guard.temp_name,
        &dir_fd,
        &target_name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => {
            guard.renamed = true;
            // From here on the export file is published: a failure is not "export failed"
            // (M4T05S4-108).
            fault(ExportStep::SyncDir).map_err(|e| unsynced(&target_path, &exports_dir, e))?;
            fsync(&dir_fd)
                .map_err(|e| unsynced(&target_path, &exports_dir, std::io::Error::from(e)))?;
            guard.verify_identity(&target_name, &target_path)?;
            verify_exports_dir(project, &exports_dir, &dir_fd)?;
            Ok(ExportReceipt {
                path: target_path,
                sha256,
                bytes: total_bytes,
            })
        }
        Err(rustix::io::Errno::EXIST) => {
            // `guard.renamed` stays false so Drop unlinks ONLY our unrenamed temp file; the
            // existing user file at `target_name` is never overwritten or unlinked.
            if existing_target_matches(&dir_fd, &target_name, &sha256, total_bytes) {
                verify_exports_dir(project, &exports_dir, &dir_fd)?;
                Ok(ExportReceipt {
                    path: target_path,
                    sha256,
                    bytes: total_bytes,
                })
            } else {
                Err(ExportError::TargetExists { path: target_path })
            }
        }
        Err(err) => Err(io_err(&target_path, std::io::Error::from(err))),
    }
}

/// Export an already-loaded plain-text string to `.hoh/exports/<sha256>.txt`.
pub fn export_plain_text(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    clipboard: &str,
    text: &str,
) -> Result<ExportReceipt, ExportError> {
    export_plain_text_with_fault(project, spawner, clipboard, text, &|_| Ok(()))
}

/// Export a plain-text string with a per-step fault hook: the tests' way into the pipeline
/// (M4T05S4-112); product callers use [`export_plain_text`].
fn export_plain_text_with_fault(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    clipboard: &str,
    text: &str,
    fault: &dyn Fn(ExportStep) -> std::io::Result<()>,
) -> Result<ExportReceipt, ExportError> {
    export_stream_with_fault(project, spawner, clipboard, fault, |emit| {
        for chunk in text.as_bytes().chunks(MAX_PAGE_BYTES) {
            emit(chunk)?;
        }
        Ok(())
    })
}

/// Stream a block's bound public segments through the host Artifact Range API and export the
/// assembled plain text to `.hoh/exports/<sha256>.txt`.
pub fn export_segments(
    project: &Path,
    host: &HostInfo,
    spawner: Arc<dyn Spawner>,
    clipboard: &str,
    segments: &[BodySegment],
) -> Result<ExportReceipt, ExportError> {
    let mut ordered = segments.to_vec();
    ordered.sort_by_key(|seg| seg.first_offset);
    let mut expected_offset = 0u64;
    for seg in &ordered {
        if !seg.text {
            return Err(ExportError::NotText {
                detail: format!(
                    "segment {} is registered as binary and cannot be exported as plain text",
                    seg.artifact_id
                ),
            });
        }
        if seg.first_offset != expected_offset {
            return Err(ExportError::Io {
                path: project.join(".hoh/exports"),
                message: format!(
                    "segments are not contiguous at offset {expected_offset} (got {})",
                    seg.first_offset
                ),
            });
        }
        expected_offset = expected_offset.saturating_add(seg.len);
    }

    export_stream_with_fault(project, spawner, clipboard, &|_| Ok(()), |emit| {
        let mut decoder = Utf8PageDecoder::new();
        let mut scratch = String::new();
        for seg in &ordered {
            let mut local_offset = 0u64;
            while local_offset < seg.len {
                let page_len = (MAX_PAGE_BYTES as u64).min(seg.len - local_offset);
                let local_end = local_offset + page_len - 1;
                let page = get_range(host, &seg.artifact_id, &seg.sha256, local_offset, local_end)
                    .map_err(ExportError::Artifact)?;
                scratch.clear();
                decoder.push(&page, &mut scratch).map_err(|e| match e {
                    crate::block_cache::Utf8PageError::Invalid { offset }
                    | crate::block_cache::Utf8PageError::Truncated { offset } => {
                        ExportError::InvalidUtf8 { offset }
                    }
                })?;
                if !scratch.is_empty() {
                    emit(scratch.as_bytes())?;
                }
                local_offset += page_len;
            }
        }
        decoder.finish().map_err(|e| match e {
            crate::block_cache::Utf8PageError::Invalid { offset }
            | crate::block_cache::Utf8PageError::Truncated { offset } => {
                ExportError::InvalidUtf8 { offset }
            }
        })?;
        Ok(())
    })
}

/// Count published exports and leftover temporary files under `.hoh/exports/` without modifying
/// or deleting anything; see [`ExportsUsage`].
pub fn exports_usage(project: &Path) -> std::io::Result<ExportsUsage> {
    let hoh = project.join(".hoh");
    let dir = hoh.join("exports");
    for component in [&hoh, &dir] {
        match std::fs::symlink_metadata(component) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::other(format!(
                    "{} is a symbolic link; exports usage is not read through it",
                    component.display()
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ExportsUsage {
                    dir: dir.clone(),
                    file_count: 0,
                    total_bytes: 0,
                    temp_files: 0,
                    temp_bytes: 0,
                });
            }
            Err(e) => return Err(e),
        }
    }
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExportsUsage {
                dir,
                file_count: 0,
                total_bytes: 0,
                temp_files: 0,
                temp_bytes: 0,
            });
        }
        Err(e) => return Err(e),
    };
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut temp_files = 0usize;
    let mut temp_bytes = 0u64;
    let mut listed = Vec::new();
    for entry in entries {
        let entry = entry?;
        listed.push((entry.path(), entry.file_name()));
    }
    #[cfg(test)]
    USAGE_LISTED.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook(&dir);
        }
    });
    for (path, file_name) in listed {
        let name = file_name.to_string_lossy();
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.file_type().is_file() {
            continue;
        }
        if name.starts_with(EXPORT_TEMP_PREFIX) {
            temp_files += 1;
            temp_bytes = temp_bytes.saturating_add(meta.len());
        } else if !name.starts_with('.') {
            file_count += 1;
            total_bytes = total_bytes.saturating_add(meta.len());
        }
    }
    Ok(ExportsUsage {
        dir,
        file_count,
        total_bytes,
        temp_files,
        temp_bytes,
    })
}

#[cfg(test)]
type UsageListedHook = Box<dyn FnOnce(&Path)>;

#[cfg(test)]
thread_local! {
    static USAGE_LISTED: std::cell::RefCell<Option<UsageListedHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Test seam of this module's tests, between the listing of `.hoh/exports` and the stat of its
/// entries in [`exports_usage`] (LOW7-R-100): the hook runs once, in the thread that calls
/// `exports_usage`, and is forgotten afterwards; the guard clears it if the test ends first.
#[cfg(test)]
fn after_usage_listing(hook: impl FnOnce(&Path) + 'static) -> impl Drop {
    USAGE_LISTED.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            USAGE_LISTED.with(|slot| *slot.borrow_mut() = None);
        }
    }
    Clear
}

fn sanitize_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Render the UI feedback line for an export result (never claims system clipboard; failures
/// never emit a success message, `PASS`, or OSC/DCS sequences). An export whose file is published
/// but whose directory sync failed says so instead of "export failed" (M4T05S4-108).
pub fn export_status_view(result: &Result<ExportReceipt, ExportError>) -> String {
    match result {
        Ok(receipt) => format!(
            "copied to file {}\nsha256 {}\nbytes {}\n",
            sanitize_line(&receipt.path.display().to_string()),
            sanitize_line(&receipt.sha256),
            receipt.bytes
        ),
        Err(err @ ExportError::PublishedUnsynced { .. }) => {
            format!("status error\n{}\n", sanitize_line(&err.to_string()))
        }
        Err(err) => format!(
            "status error\nexport failed: {}\n",
            sanitize_line(&err.to_string())
        ),
    }
}
