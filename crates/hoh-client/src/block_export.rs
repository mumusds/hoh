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
use hoh_core::spawn::Spawner;
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, fsync, open, openat, renameat_with, statat, unlinkat,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static EXPORT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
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

/// Fault injection step for testing the single-threaded temp-file unlink invariant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStep {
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportsUsage {
    pub dir: PathBuf,
    pub file_count: usize,
    pub total_bytes: u64,
}

/// Why a plain-text block export did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    ClipboardRefused { value: String, detail: String },
    IgnoreRuleMissing { path: PathBuf, detail: String },
    TargetExists { path: PathBuf },
    NotText { detail: String },
    InvalidUtf8 { offset: usize },
    Artifact(ArtifactFailure),
    Io { path: PathBuf, message: String },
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

fn run_git(dir: &Path, args: &[&str], spawner: Arc<dyn Spawner>) -> Result<GitOutput, String> {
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
        spawner,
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
/// Never creates `.hoh/` or `.hoh/.gitignore` or `.hoh/exports/`: when the user removes the
/// ignore rule, the export is refused before any file or directory is created (AC-012-03).
pub fn check_exports_ignored(
    project: &Path,
    spawner: Arc<dyn Spawner>,
    target_file: Option<&str>,
) -> Result<(), ExportError> {
    let exports_dir = project.join(".hoh/exports");
    let GitOutput {
        code,
        stdout,
        stderr,
    } = run_git(
        project,
        &["rev-parse", "--show-toplevel"],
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
    let top_raw = String::from_utf8_lossy(&stdout).trim().to_owned();
    let top_canon = std::fs::canonicalize(&top_raw).map_err(|e| io_err(Path::new(&top_raw), e))?;
    let project_canon = std::fs::canonicalize(project).map_err(|e| io_err(project, e))?;
    let hoh_virtual = project_canon.join(".hoh");
    let Ok(rel_hoh) = hoh_virtual.strip_prefix(&top_canon) else {
        return Ok(());
    };
    let rel_prefix = rel_hoh.to_string_lossy();
    let mut paths = vec![
        format!("{rel_prefix}/exports"),
        format!(
            "{rel_prefix}/exports/0000000000000000000000000000000000000000000000000000000000000000.txt"
        ),
        format!("{rel_prefix}/exports/.export-check.tmp"),
    ];
    if let Some(file) = target_file {
        paths.push(format!("{rel_prefix}/exports/{file}"));
    }

    let mut ls_args = vec!["ls-files", "-z", "--"];
    ls_args.extend(paths.iter().map(String::as_str));
    let GitOutput {
        code: ls_code,
        stdout: ls_out,
        stderr: ls_err,
    } = run_git(&top_canon, &ls_args, Arc::clone(&spawner)).map_err(|detail| {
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

    let mut ign_args = vec!["check-ignore", "--"];
    ign_args.extend(paths.iter().map(String::as_str));
    let GitOutput {
        code: ign_code,
        stdout: ign_out,
        stderr: ign_err,
    } = run_git(&top_canon, &ign_args, spawner).map_err(|detail| {
        ExportError::IgnoreRuleMissing {
            path: exports_dir.clone(),
            detail: format!("git check-ignore failed: {detail}"),
        }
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
    let ignored: BTreeSet<String> = String::from_utf8_lossy(&ign_out)
        .lines()
        .map(str::to_owned)
        .collect();
    for required in &paths {
        if !ignored.contains(required) {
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
    dev: u64,
    ino: u64,
    renamed: bool,
}

impl Drop for TempExportGuard<'_> {
    fn drop(&mut self) {
        // File deletion invariant (M4-T05 S4, CR-028 §4, docs/24 §2.6):
        // The ONLY unlink allowed here is of the temporary file this exact export action created
        // in the same `.hoh/exports/` directory (`O_CREAT | O_EXCL`) and has not yet renamed into
        // place (`!self.renamed`). Before unlinking, verify via `statat(SYMLINK_NOFOLLOW)` that
        // the directory entry still refers to the exact `(dev, ino)` created by this call. Never
        // delete a user's export file, never overwrite an existing target (`RENAME_NOREPLACE`),
        // and never add a GC for exports.
        if self.renamed {
            return;
        }
        if let Ok(stat) = statat(self.dir_fd, &self.temp_name, AtFlags::SYMLINK_NOFOLLOW)
            && stat.st_dev == self.dev
            && stat.st_ino == self.ino
        {
            let _ = unlinkat(self.dir_fd, &self.temp_name, AtFlags::empty());
        }
    }
}

fn open_exports_dir(project: &Path) -> Result<(PathBuf, OwnedFd), ExportError> {
    let hoh_dir = project.join(".hoh");
    if let Ok(meta) = std::fs::symlink_metadata(&hoh_dir)
        && meta.file_type().is_symlink()
    {
        return Err(io_err(
            &hoh_dir,
            "refusing to export through a .hoh symlink",
        ));
    }
    let exports_dir = hoh_dir.join("exports");
    if let Ok(meta) = std::fs::symlink_metadata(&exports_dir)
        && meta.file_type().is_symlink()
    {
        return Err(io_err(
            &exports_dir,
            "refusing to export through a .hoh/exports symlink",
        ));
    }
    std::fs::create_dir_all(&exports_dir).map_err(|e| io_err(&exports_dir, e))?;
    let fd = open(
        &exports_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io_err(&exports_dir, std::io::Error::from(e)))?;
    Ok((exports_dir, fd))
}

fn create_temp_export_file(
    exports_dir: &Path,
    dir_fd: &OwnedFd,
) -> Result<(String, File, u64, u64), ExportError> {
    for _ in 0..1_000 {
        let seq = EXPORT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".export-{}-{seq}.tmp", std::process::id());
        match openat(
            dir_fd,
            &temp_name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        ) {
            Ok(fd) => {
                let file = File::from(fd);
                let meta = file
                    .metadata()
                    .map_err(|e| io_err(&exports_dir.join(&temp_name), e))?;
                return Ok((temp_name, file, meta.dev(), meta.ino()));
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
    got == expected_sha256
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
    check_exports_ignored(project, Arc::clone(&spawner), None)?;
    let (exports_dir, dir_fd) = open_exports_dir(project)?;
    let (temp_name, mut file, dev, ino) = create_temp_export_file(&exports_dir, &dir_fd)?;
    let temp_path = exports_dir.join(&temp_name);
    let mut guard = TempExportGuard {
        dir_fd: &dir_fd,
        temp_name,
        dev,
        ino,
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
        file.write_all(chunk).map_err(|e| io_err(&temp_path, e))?;
        hasher.update(chunk);
        total_bytes += chunk.len() as u64;
        Ok(())
    };
    feed(&mut write_chunk)?;
    if !write_checked {
        fault(ExportStep::WriteTemp).map_err(|e| io_err(&temp_path, e))?;
    }
    fault(ExportStep::FsyncTemp).map_err(|e| io_err(&temp_path, e))?;
    file.sync_all().map_err(|e| io_err(&temp_path, e))?;
    drop(file);

    let sha256: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let target_name = format!("{sha256}.txt");
    let target_path = exports_dir.join(&target_name);

    // Re-check with the concrete filename before publishing (catches file-specific `!sha.txt`).
    check_exports_ignored(project, spawner, Some(&target_name))?;
    fault(ExportStep::BeforeRename).map_err(|e| io_err(&target_path, e))?;
    fault(ExportStep::Rename).map_err(|e| io_err(&target_path, e))?;

    match renameat_with(
        &dir_fd,
        &guard.temp_name,
        &dir_fd,
        &target_name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => {
            guard.renamed = true;
            fault(ExportStep::SyncDir).map_err(|e| io_err(&exports_dir, e))?;
            fsync(&dir_fd).map_err(|e| io_err(&exports_dir, std::io::Error::from(e)))?;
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

/// Export a plain-text string with a per-step fault hook (for testing the unlink invariant).
pub fn export_plain_text_with_fault(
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

/// Count regular files and bytes under `.hoh/exports/` without modifying or deleting anything.
pub fn exports_usage(project: &Path) -> std::io::Result<ExportsUsage> {
    let dir = project.join(".hoh/exports");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExportsUsage {
                dir,
                file_count: 0,
                total_bytes: 0,
            });
        }
        Err(e) => return Err(e),
    };
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_file() {
            file_count += 1;
            total_bytes = total_bytes.saturating_add(meta.len());
        }
    }
    Ok(ExportsUsage {
        dir,
        file_count,
        total_bytes,
    })
}

fn sanitize_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Render the UI feedback line for an export result (never claims system clipboard; failures
/// never emit a success message, `PASS`, or OSC/DCS sequences).
pub fn export_status_view(result: &Result<ExportReceipt, ExportError>) -> String {
    match result {
        Ok(receipt) => format!(
            "copied to file {}\nsha256 {}\nbytes {}\n",
            sanitize_line(&receipt.path.display().to_string()),
            sanitize_line(&receipt.sha256),
            receipt.bytes
        ),
        Err(err) => format!(
            "status error\nexport failed: {}\n",
            sanitize_line(&err.to_string())
        ),
    }
}
