//! Atomic, comment-preserving persistence for `ui.keybindings` in `<project>/.hoh/config.toml` (REQ-016, CR-028 §4,
//! inventory §9.2, decisions Q7/Q8).
//!
//! # Save protocol
//! 1. Read the file bytes (or absence) and compute SHA-256 digest `d0`; parse with `config::parse` and refuse any
//!    invalid file before touching disk.
//! 2. Edit only `ui.keybindings` via `toml_edit`, preserving every other byte, table, key and comment across inline
//!    arrays, multi-line arrays and `[[ui.keybindings]]` array-of-tables forms (decision Q7).
//! 3. Run the caller's keymap validator on the intended bindings before the typed re-parse, so an unknown scope is
//!    `InvalidKeymap` with that binding's action, scope and key. Then re-parse the edited text with `config::parse`
//!    (load-time refusal of unknown values is unchanged), verify `ui.keybindings` matches the intended bindings, and
//!    verify every other field equals the prior configuration.
//! 4. Write to a same-directory temp file (`config.toml.ui-save.<pid>-<rand>-<seq>.tmp`) inside `.hoh/` (ensuring
//!    `.hoh/` via `state_dir::ensure`), apply the original file mode and `fsync` the temp file; then, holding the
//!    writers' lock, re-read the target file's digest and refuse on any mismatch with `d0` (removing the temp file and
//!    leaving the target unchanged) and rename into place; then `fsync` the `.hoh/` directory and clean up stale temp
//!    files matching only our own naming.
//!
//! # Concurrency and filesystem semantics (decision Q8, ADR-041 d79)
//! Every HoH writer takes an exclusive advisory `flock` on `.hoh/config.toml.lock` (opened `O_NOFOLLOW`, created
//! `0o600`, never unlinked) across the final digest re-read and the rename, and across the digest check of a restore
//! that changes no byte. Of two HoH writers (threads or processes) saving from one snapshot, exactly one commits and
//! the other gets [`UiSaveError::CasConflict`]; no update is lost. After an absent snapshot the rename is
//! `renameat2(RENAME_NOREPLACE)`, so a file created by anyone after the re-read is never replaced (`EEXIST` is a
//! `CasConflict`; a filesystem without `RENAME_NOREPLACE` falls back to `rename(2)` under the lock). The only remaining window: a writer that does not take the lock (an external editor) replacing an
//! existing file between the locked re-read and `rename(2)` loses its write to the later rename. Stale own temp files
//! left by a crash are ignored by git (`.hoh/.gitignore` holds `*`) and cleaned
//! on the next save only when they are regular files matching this module's exact `<pid>-<16hex>-<seq>` naming whose
//! embedded PID is no longer alive (`kill(pid, 0) == ESRCH`) and whose mtime is at least [`STALE_TEMP_MIN_AGE`] old;
//! temps belonging to a live PID and unrelated files are never removed. Cleanup assumes all writers share the same
//! PID namespace. A `.hoh` directory shared between distinct PID namespaces is not supported by this liveness check.
//!
//! Because saving uses same-directory temp write + `rename(2)`:
//! - A symlink at `.hoh` or `.hoh/config.toml` is refused with [`UiSaveError::SymlinkNotAllowed`] so neither the link
//!   nor its target is modified or silently replaced.
//! - A non-directory at `.hoh` is refused with [`UiSaveError::NotADirectory`].
//! - A read-only regular `.hoh/config.toml` (e.g. mode `0o444`) inside a writable `.hoh/` directory is replaced by the
//!   atomic rename (preserving the original mode on the new inode), and any existing hard links to `.hoh/config.toml`
//!   are broken (they continue pointing at the old inode).

use super::{Config, ConfigError, FILE, Keybinding, VERSION, parse, validate_statusline};
use sha2::{Digest as _, Sha256};
use std::fmt;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Exact filename prefix for temporary files created by this module.
pub const TEMP_PREFIX: &str = "config.toml.ui-save.";
/// Exact filename suffix for temporary files created by this module.
pub const TEMP_SUFFIX: &str = ".tmp";
/// Minimum mtime age before a dead-PID temp file is eligible for stale-temp cleanup (guards against PID reuse).
pub const STALE_TEMP_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(60);
/// Default mode when creating `.hoh/config.toml` for the first time.
const DEFAULT_NEW_FILE_MODE: u32 = 0o600;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Snapshot of `.hoh/config.toml` captured before editing, used as the CAS precondition `d0`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigSnapshot {
    /// Lowercase hex SHA-256 of the raw file bytes, or `None` if the file did not exist.
    digest: Option<String>,
    /// Raw UTF-8 bytes of the file as read, or `None` if the file did not exist.
    raw_bytes: Option<Vec<u8>>,
    /// Original Unix permission bits (`mode & 0o7777`), or `None` if the file did not exist.
    mode: Option<u32>,
    /// Parsed effective configuration at `d0`.
    config: Config,
}

impl ConfigSnapshot {
    /// Immutable parsed configuration captured with the private byte/digest precondition.
    pub fn config(&self) -> &Config {
        &self.config
    }

    fn verify<E>(&self) -> Result<(), UiSaveError<E>> {
        let valid = match (&self.raw_bytes, &self.digest, self.mode) {
            (None, None, None) => self.config == Config::default(),
            (Some(bytes), Some(digest), Some(_)) => {
                sha256_hex(bytes) == *digest
                    && std::str::from_utf8(bytes)
                        .ok()
                        .and_then(|s| parse(s).ok())
                        .as_ref()
                        == Some(&self.config)
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(UiSaveError::VerificationFailed(
                "inconsistent config snapshot".into(),
            ))
        }
    }
}

/// Result of a committed save or restore-defaults operation.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveOutcome {
    /// Lowercase hex SHA-256 of the file after the operation, or `None` if no file exists.
    pub digest: Option<String>,
    /// Effective configuration after the operation.
    pub config: Config,
    /// Paths of stale own temp files removed after the commit.
    pub cleaned_temp_files: Vec<PathBuf>,
}

/// Errors returned by [`read_snapshot`], [`save_keybindings_cas`], [`update_keybindings`],
/// [`restore_default_keybindings_cas`], and [`restore_default_keybindings`].
#[derive(Debug)]
pub enum UiSaveError<E = String> {
    /// Target path exists but is not a regular file.
    NotRegularFile(PathBuf),
    /// `.hoh` exists but is not a directory.
    NotADirectory(PathBuf),
    /// `.hoh` or `.hoh/config.toml` is a symlink, which save refuses to replace or follow.
    SymlinkNotAllowed(PathBuf),
    /// Existing config file is not valid UTF-8.
    InvalidUtf8(PathBuf),
    /// Existing config file failed `config::parse` and cannot be safely edited.
    InvalidConfig(Box<ConfigError>),
    /// TOML lossless editor could not parse or update the document.
    TomlEdit(String),
    /// Re-parsed config differed on a field other than `ui.keybindings` or did not match intended bindings.
    VerificationFailed(String),
    /// Caller-supplied keymap validation refused the resulting bindings.
    InvalidKeymap(E),
    /// Target file changed on disk since `d0` was captured; target left untouched.
    CasConflict {
        expected: Option<String>,
        actual: Option<String>,
    },
    /// Target file was atomically replaced on disk, but fsyncing `.hoh/` failed.
    /// Callers must treat `outcome` as committed rather than retrying with the stale `d0`.
    CommittedDirSyncFailed {
        outcome: Box<SaveOutcome>,
        source: std::io::Error,
    },
    /// Underlying filesystem I/O failure.
    Io(std::io::Error),
}

impl<E: fmt::Display> fmt::Display for UiSaveError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRegularFile(path) => {
                write!(f, "{} is not a regular file", path.display())
            }
            Self::NotADirectory(path) => {
                write!(f, "{} exists and is not a directory", path.display())
            }
            Self::SymlinkNotAllowed(path) => {
                write!(f, "refusing to save through symlink {}", path.display())
            }
            Self::InvalidUtf8(path) => write!(f, "{} is not valid UTF-8", path.display()),
            Self::InvalidConfig(err) => write!(f, "invalid configuration: {err}"),
            Self::TomlEdit(msg) => write!(f, "failed to edit TOML: {msg}"),
            Self::VerificationFailed(msg) => {
                write!(f, "post-edit verification failed: {msg}")
            }
            Self::InvalidKeymap(err) => write!(f, "invalid keymap: {err}"),
            Self::CasConflict { expected, actual } => write!(
                f,
                "config changed concurrently (expected digest {expected:?}, found {actual:?})"
            ),
            Self::CommittedDirSyncFailed { source, .. } => write!(
                f,
                "config committed (target replaced), but directory fsync failed: {source}"
            ),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for UiSaveError<E> {}

/// Returns true iff `file_name` matches the exact naming pattern of temp files created by this module.
pub fn is_own_temp_name(file_name: &str) -> bool {
    parse_own_temp_pid(file_name).is_some()
}

/// Read `<project_root>/.hoh/config.toml`, compute its SHA-256 digest `d0`, and parse it with `config::parse`.
pub fn read_snapshot<E>(project_root: &Path) -> Result<ConfigSnapshot, UiSaveError<E>> {
    let hoh_dir = project_root.join(".hoh");
    let target = project_root.join(FILE);
    if !ensure_hoh_dir_kind(&hoh_dir)? {
        return Ok(ConfigSnapshot {
            digest: None,
            raw_bytes: None,
            mode: None,
            config: Config::default(),
        });
    }
    let Some((raw_bytes, mode)) = read_target_no_follow(&target)? else {
        return Ok(ConfigSnapshot {
            digest: None,
            raw_bytes: None,
            mode: None,
            config: Config::default(),
        });
    };
    let text =
        std::str::from_utf8(&raw_bytes).map_err(|_| UiSaveError::InvalidUtf8(target.clone()))?;
    let digest = Some(sha256_hex(&raw_bytes));
    let config = parse(text).map_err(|mut err| {
        err.file = Some(target);
        UiSaveError::InvalidConfig(Box::new(err))
    })?;
    Ok(ConfigSnapshot {
        digest,
        raw_bytes: Some(raw_bytes),
        mode: Some(mode),
        config,
    })
}

/// Atomically save `bindings` into `ui.keybindings` using `expected` as the CAS precondition.
pub fn save_keybindings_cas<E, F>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    bindings: &[Keybinding],
    validate: F,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    save_keybindings_with_hook(project_root, expected, bindings, validate, || {})
}

/// Read snapshot then atomically save `bindings` into `ui.keybindings`.
pub fn update_keybindings<E, F>(
    project_root: &Path,
    bindings: &[Keybinding],
    validate: F,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    let snapshot = read_snapshot(project_root)?;
    save_keybindings_cas(project_root, &snapshot, bindings, validate)
}

/// Atomically remove only the `ui.keybindings` override using `expected` as the CAS precondition.
pub fn restore_default_keybindings_cas<E, F>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    validate: F,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    restore_default_keybindings_with_hook(project_root, expected, validate, || {})
}

/// Read snapshot then atomically remove only the `ui.keybindings` override.
pub fn restore_default_keybindings<E, F>(
    project_root: &Path,
    validate: F,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    let snapshot = read_snapshot(project_root)?;
    restore_default_keybindings_cas(project_root, &snapshot, validate)
}

/// Atomically save `ui.statusline` (and optionally `ui.statusline_fields`) into `<project>/.hoh/config.toml`
/// using `expected` as the CAS precondition (REQ-014 AC-014-03, REQ-018, CR-028 §4).
///
/// Validates before touching disk, preserves comments and all other tables/keys, writes to a same-directory
/// temp file, `fsync`s, checks CAS digest, `rename`s atomically, and `fsync`s `.hoh/` (no deletion of config).
pub fn save_statusline_cas<E>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    statusline: &str,
    fields: Option<&[String]>,
) -> Result<SaveOutcome, UiSaveError<E>> {
    validate_statusline(statusline, fields).map_err(UiSaveError::VerificationFailed)?;
    expected.verify()?;
    let raw_text = match &expected.raw_bytes {
        Some(bytes) => Some(
            std::str::from_utf8(bytes)
                .map_err(|_| UiSaveError::InvalidUtf8(project_root.join(FILE)))?,
        ),
        None => None,
    };
    let new_text =
        edit_set_statusline(raw_text, statusline, fields).map_err(UiSaveError::TomlEdit)?;
    let new_config = verify_edited_statusline(&new_text, expected, statusline, fields)?;
    commit_atomic(project_root, expected, &new_text, new_config, || {})
}

/// Read snapshot then atomically save `ui.statusline` (and optionally `ui.statusline_fields`).
pub fn update_statusline<E>(
    project_root: &Path,
    statusline: &str,
    fields: Option<&[String]>,
) -> Result<SaveOutcome, UiSaveError<E>> {
    validate_statusline(statusline, fields).map_err(UiSaveError::VerificationFailed)?;
    let snapshot = read_snapshot(project_root)?;
    save_statusline_cas(project_root, &snapshot, statusline, fields)
}

fn save_keybindings_with_hook<E, F, H>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    bindings: &[Keybinding],
    validate: F,
    before_cas_check: H,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
    H: FnOnce(),
{
    expected.verify()?;
    let raw_text = match &expected.raw_bytes {
        Some(bytes) => Some(
            std::str::from_utf8(bytes)
                .map_err(|_| UiSaveError::InvalidUtf8(project_root.join(FILE)))?,
        ),
        None => None,
    };
    let new_text = edit_set_keybindings(raw_text, bindings).map_err(UiSaveError::TomlEdit)?;
    let new_config = verify_edited_config(&new_text, expected, bindings, validate)?;
    commit_atomic(
        project_root,
        expected,
        &new_text,
        new_config,
        before_cas_check,
    )
}

/// [`save_keybindings_cas`] with every seam of the commit path supplied by a test.
#[cfg(test)]
fn save_keybindings_with_seams<E, F>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    bindings: &[Keybinding],
    validate: F,
    seams: Seams<'_>,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    expected.verify()?;
    let raw_text = match &expected.raw_bytes {
        Some(bytes) => Some(
            std::str::from_utf8(bytes)
                .map_err(|_| UiSaveError::InvalidUtf8(project_root.join(FILE)))?,
        ),
        None => None,
    };
    let new_text = edit_set_keybindings(raw_text, bindings).map_err(UiSaveError::TomlEdit)?;
    let new_config = verify_edited_config(&new_text, expected, bindings, validate)?;
    commit_atomic_with_seams(project_root, expected, &new_text, new_config, seams)
}

fn restore_default_keybindings_with_hook<E, F, H>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    validate: F,
    before_cas_check: H,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
    H: FnOnce(),
{
    expected.verify()?;
    let Some(bytes) = &expected.raw_bytes else {
        // File was absent at d0: validate defaults, verify still absent, clean stale own temp files if .hoh exists.
        validate(&[]).map_err(UiSaveError::InvalidKeymap)?;
        before_cas_check();
        let cleaned = recheck_unchanged(project_root, expected)?;
        return Ok(SaveOutcome {
            digest: None,
            config: Config::default(),
            cleaned_temp_files: cleaned,
        });
    };

    let raw_text = std::str::from_utf8(bytes)
        .map_err(|_| UiSaveError::InvalidUtf8(project_root.join(FILE)))?;
    let new_text = edit_remove_keybindings(raw_text).map_err(UiSaveError::TomlEdit)?;
    let new_config = verify_edited_config(&new_text, expected, &[], validate)?;
    if new_text == raw_text {
        before_cas_check();
        let cleaned = recheck_unchanged(project_root, expected)?;
        return Ok(SaveOutcome {
            digest: expected.digest.clone(),
            config: new_config,
            cleaned_temp_files: cleaned,
        });
    }
    commit_atomic(
        project_root,
        expected,
        &new_text,
        new_config,
        before_cas_check,
    )
}

/// A restore that changes no byte still proves its precondition: the digest is rechecked under the writers' lock
/// when `.hoh/` exists (a no-op never creates `.hoh/`), then stale own temps are cleaned.
fn recheck_unchanged<E>(
    project_root: &Path,
    expected: &ConfigSnapshot,
) -> Result<Vec<PathBuf>, UiSaveError<E>> {
    let hoh_dir = project_root.join(".hoh");
    let target = project_root.join(FILE);
    let lock = if ensure_hoh_dir_kind(&hoh_dir)? {
        Some(lock_writers(&hoh_dir)?)
    } else {
        None
    };
    let actual = match &lock {
        Some(lock) => digest_under_lock(lock, &target)?.digest,
        // No `.hoh/`, so no lock file: a no-op never creates `.hoh/`, and a cooperating writer creates it first.
        None => current_digest(&target)?,
    };
    if actual != expected.digest {
        return Err(UiSaveError::CasConflict {
            expected: expected.digest.clone(),
            actual,
        });
    }
    drop(lock);
    Ok(if ensure_hoh_dir_kind(&hoh_dir)? {
        clean_stale_own_temps(&hoh_dir, None)
    } else {
        Vec::new()
    })
}

fn verify_edited_config<E, F>(
    new_text: &str,
    expected: &ConfigSnapshot,
    intended_bindings: &[Keybinding],
    validate: F,
) -> Result<Config, UiSaveError<E>>
where
    F: FnOnce(&[Keybinding]) -> Result<(), E>,
{
    // Before the typed parse: an unknown scope is not in the schema, and the refusal must carry
    // the action, the scope and the key (REQ-016). Load-time refusal stays on `config::parse`.
    validate(intended_bindings).map_err(UiSaveError::InvalidKeymap)?;
    let new_config = parse(new_text).map_err(|err| {
        UiSaveError::VerificationFailed(format!("edited config failed to parse: {err}"))
    })?;
    if new_config.ui.keybindings != intended_bindings {
        return Err(UiSaveError::VerificationFailed(
            "edited ui.keybindings did not match intended bindings".to_owned(),
        ));
    }
    let mut projected = new_config.clone();
    projected.ui.keybindings = expected.config.ui.keybindings.clone();
    if projected != expected.config {
        return Err(UiSaveError::VerificationFailed(
            "editing ui.keybindings altered another configuration field".to_owned(),
        ));
    }
    Ok(new_config)
}

fn verify_edited_statusline<E>(
    new_text: &str,
    expected: &ConfigSnapshot,
    intended_statusline: &str,
    intended_fields: Option<&[String]>,
) -> Result<Config, UiSaveError<E>> {
    let new_config = parse(new_text).map_err(|err| {
        UiSaveError::VerificationFailed(format!("edited config failed to parse: {err}"))
    })?;
    if new_config.ui.statusline != intended_statusline {
        return Err(UiSaveError::VerificationFailed(
            "edited ui.statusline did not match intended value".to_owned(),
        ));
    }
    if let Some(fields) = intended_fields
        && new_config.ui.statusline_fields != fields
    {
        return Err(UiSaveError::VerificationFailed(
            "edited ui.statusline_fields did not match intended fields".to_owned(),
        ));
    }
    let mut projected = new_config.clone();
    projected.ui.statusline = expected.config.ui.statusline.clone();
    if intended_fields.is_some() {
        projected.ui.statusline_fields = expected.config.ui.statusline_fields.clone();
    }
    if projected != expected.config {
        return Err(UiSaveError::VerificationFailed(
            "editing ui.statusline altered another configuration field".to_owned(),
        ));
    }
    Ok(new_config)
}

fn commit_atomic<E, H>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    new_text: &str,
    new_config: Config,
    before_cas_check: H,
) -> Result<SaveOutcome, UiSaveError<E>>
where
    H: FnOnce(),
{
    let mut hook = Some(before_cas_check);
    commit_atomic_with_seams(
        project_root,
        expected,
        new_text,
        new_config,
        Seams {
            before_cas_check: &mut || {
                if let Some(hook) = hook.take() {
                    hook();
                }
            },
            before_rename: &mut || {},
            sync_file: &mut |file: &std::fs::File| file.sync_all(),
            sync_dir: &mut sync_directory,
        },
    )
}

fn sync_directory(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir).and_then(|d| d.sync_all())
}

/// The points of the commit path a test can observe or fail; the product passes the real syncs and no-op hooks.
struct Seams<'a> {
    /// After the temp file is written and synced, before the final digest recheck.
    before_cas_check: &'a mut dyn FnMut(),
    /// After the final digest recheck, right before `rename(2)`.
    before_rename: &'a mut dyn FnMut(),
    /// `fsync` of the written temp file, which must complete before `rename(2)`.
    sync_file: &'a mut dyn FnMut(&std::fs::File) -> std::io::Result<()>,
    /// `fsync` of `.hoh/` after `rename(2)`.
    sync_dir: &'a mut dyn FnMut(&Path) -> std::io::Result<()>,
}

fn commit_atomic_with_seams<E>(
    project_root: &Path,
    expected: &ConfigSnapshot,
    new_text: &str,
    new_config: Config,
    seams: Seams<'_>,
) -> Result<SaveOutcome, UiSaveError<E>> {
    let hoh_dir = project_root.join(".hoh");
    let target = project_root.join(FILE);
    ensure_hoh_dir_kind(&hoh_dir)?;
    crate::state_dir::ensure(&hoh_dir).map_err(UiSaveError::Io)?;

    let temp_path = unique_temp_path(&hoh_dir)?;
    let mode = expected.mode.unwrap_or(DEFAULT_NEW_FILE_MODE);
    let new_bytes = new_text.as_bytes();
    let new_digest = sha256_hex(new_bytes);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp_path)?;
        file.write_all(new_bytes)?;
        // Set permissions explicitly so process umask cannot strip bits from an existing file's mode.
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        (seams.sync_file)(&file)?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(UiSaveError::Io(err));
    }

    (seams.before_cas_check)();

    // Decision Q8: the final digest recheck and the rename run under the writers' lock, so of two cooperating
    // writers from one snapshot exactly one commits and the other sees the changed digest.
    let lock = match lock_writers(&hoh_dir) {
        Ok(lock) => lock,
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err);
        }
    };
    let rechecked = match digest_under_lock(&lock, &target) {
        Ok(rechecked) => rechecked,
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err);
        }
    };
    if rechecked.digest != expected.digest {
        let _ = std::fs::remove_file(&temp_path);
        return Err(UiSaveError::CasConflict {
            expected: expected.digest.clone(),
            actual: rechecked.digest,
        });
    }

    (seams.before_rename)();
    if let Err(err) = rename_into_place(&rechecked, &temp_path, &target, expected.digest.is_none())
    {
        let _ = std::fs::remove_file(&temp_path);
        if err.raw_os_error() == Some(rustix::io::Errno::EXIST.raw_os_error()) {
            // A file appeared after an absent snapshot (a writer outside the lock): never replace it.
            return Err(UiSaveError::CasConflict {
                expected: None,
                actual: current_digest(&target)?,
            });
        }
        return Err(UiSaveError::Io(err));
    }
    drop(lock);
    let dir_sync_result = (seams.sync_dir)(&hoh_dir);
    let cleaned = clean_stale_own_temps(&hoh_dir, Some(&temp_path));
    let outcome = SaveOutcome {
        digest: Some(new_digest),
        config: new_config,
        cleaned_temp_files: cleaned,
    };
    if let Err(source) = dir_sync_result {
        return Err(UiSaveError::CommittedDirSyncFailed {
            outcome: Box::new(outcome),
            source,
        });
    }
    Ok(outcome)
}

/// Name of the advisory lock file inside `.hoh/` that serialises cooperating writers (decision Q8, ADR-041 d79).
const LOCK_FILE_NAME: &str = "config.toml.lock";

/// The writers' exclusive advisory `flock` on `.hoh/<LOCK_FILE_NAME>`, held until this is dropped. Each step that must
/// run under the lock takes `&WritersLock` or a [`Rechecked`] borrowing it, so releasing the lock before such a step
/// does not compile (T08S1-R-350).
/// Dropping it unlocks explicitly: the lock belongs to the open file description, which a child another thread forked
/// holds a copy of until it execs, so closing this descriptor alone could leave the lock held meanwhile (FLAKE-29).
struct WritersLock {
    _file: std::fs::File,
}

impl Drop for WritersLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self._file, rustix::fs::FlockOperation::Unlock);
    }
}

/// Takes the exclusive advisory `flock` on `.hoh/<LOCK_FILE_NAME>` (created `0o600`, never through a symlink); the
/// lock is held until the returned guard is dropped. The file is never unlinked: a writer locking a fresh inode while
/// another still holds the old one would not be excluded.
fn lock_writers<E>(hoh_dir: &Path) -> Result<WritersLock, UiSaveError<E>> {
    let path = hoh_dir.join(LOCK_FILE_NAME);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&path)
        .map_err(|e| {
            if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
                UiSaveError::SymlinkNotAllowed(path.clone())
            } else {
                UiSaveError::Io(e)
            }
        })?;
    let meta = file.metadata().map_err(UiSaveError::Io)?;
    if !meta.file_type().is_file() {
        return Err(UiSaveError::NotRegularFile(path));
    }
    loop {
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive) {
            Ok(()) => return Ok(WritersLock { _file: file }),
            Err(rustix::io::Errno::INTR) => {}
            Err(errno) => return Err(UiSaveError::Io(errno.into())),
        }
    }
}

/// The target's digest as the recheck read it under the writers' lock. It borrows that lock, so the rename that relies
/// on the recheck runs under the very lock the recheck ran under: `drop(lock); let lock = lock_writers(..)?;
/// rename_into_place(&rechecked, ..)` does not compile (T08S1-R-402).
struct Rechecked<'a> {
    _held: &'a WritersLock,
    digest: Option<String>,
}

/// Renames the temp file onto the target. After an absent snapshot the rename never replaces a file
/// (`renameat2(RENAME_NOREPLACE)`, `EEXIST` when one appeared); a filesystem without `RENAME_NOREPLACE` (`EINVAL`)
/// falls back to `rename(2)`, which the writers' lock still serialises against cooperating writers.
fn rename_into_place(
    _rechecked: &Rechecked<'_>,
    temp: &Path,
    target: &Path,
    no_replace: bool,
) -> std::io::Result<()> {
    if no_replace {
        match rustix::fs::renameat_with(
            rustix::fs::CWD,
            temp,
            rustix::fs::CWD,
            target,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Err(rustix::io::Errno::INVAL) => {}
            other => return other.map_err(Into::into),
        }
    }
    std::fs::rename(temp, target)
}

/// Checks `.hoh` via `symlink_metadata`: returns `Ok(true)` if it exists as a real directory, `Ok(false)` if absent,
/// `SymlinkNotAllowed` if it is a symlink, and `NotADirectory` if it exists as any other non-directory type.
fn ensure_hoh_dir_kind<E>(hoh_dir: &Path) -> Result<bool, UiSaveError<E>> {
    match std::fs::symlink_metadata(hoh_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(UiSaveError::SymlinkNotAllowed(hoh_dir.to_path_buf()));
            }
            if !meta.file_type().is_dir() {
                return Err(UiSaveError::NotADirectory(hoh_dir.to_path_buf()));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(UiSaveError::Io(e)),
    }
}

/// Reads a regular target file without following symlinks, returning `(raw_bytes, mode & 0o7777)` or `None` if absent.
fn read_target_no_follow<E>(target: &Path) -> Result<Option<(Vec<u8>, u32)>, UiSaveError<E>> {
    match std::fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(UiSaveError::SymlinkNotAllowed(target.to_path_buf()));
            }
            if !meta.file_type().is_file() {
                return Err(UiSaveError::NotRegularFile(target.to_path_buf()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(UiSaveError::Io(e)),
    }

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(target)
        .map_err(|e| {
            if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
                UiSaveError::SymlinkNotAllowed(target.to_path_buf())
            } else {
                UiSaveError::Io(e)
            }
        })?;
    let meta = file.metadata().map_err(UiSaveError::Io)?;
    if !meta.file_type().is_file() {
        return Err(UiSaveError::NotRegularFile(target.to_path_buf()));
    }
    let mode = meta.permissions().mode() & 0o7777;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).map_err(UiSaveError::Io)?;
    Ok(Some((bytes, mode)))
}

fn current_digest<E>(target: &Path) -> Result<Option<String>, UiSaveError<E>> {
    if let Some(hoh_dir) = target.parent()
        && !ensure_hoh_dir_kind(hoh_dir)?
    {
        return Ok(None);
    }
    Ok(read_target_no_follow(target)?.map(|(bytes, _)| sha256_hex(&bytes)))
}

/// [`current_digest`] for a recheck that must run while the writers' lock is held (decision Q8).
fn digest_under_lock<'a, E>(
    held: &'a WritersLock,
    target: &Path,
) -> Result<Rechecked<'a>, UiSaveError<E>> {
    Ok(Rechecked {
        _held: held,
        digest: current_digest(target)?,
    })
}

fn unique_temp_path<E>(dir: &Path) -> Result<PathBuf, UiSaveError<E>> {
    let mut rand_bytes = [0u8; 8];
    rustix::rand::getrandom(&mut rand_bytes, rustix::rand::GetRandomFlags::empty()).map_err(
        |errno| UiSaveError::Io(std::io::Error::from_raw_os_error(errno.raw_os_error())),
    )?;
    let rand_val = u64::from_ne_bytes(rand_bytes);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "{TEMP_PREFIX}{}-{rand_val:016x}-{seq}{TEMP_SUFFIX}",
        std::process::id()
    );
    Ok(dir.join(name))
}

fn parse_own_temp_pid(file_name: &str) -> Option<u32> {
    let body = file_name
        .strip_prefix(TEMP_PREFIX)?
        .strip_suffix(TEMP_SUFFIX)?;
    let mut parts = body.split('-');
    let pid_str = parts.next()?;
    let rand_str = parts.next()?;
    let seq_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if rand_str.len() != 16 || !rand_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if seq_str.is_empty() || !seq_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seq: u64 = seq_str.parse().ok()?;
    let rand = u64::from_str_radix(rand_str, 16).ok()?;
    let pid: u32 = pid_str.parse().ok()?;
    if pid == 0 || pid > i32::MAX as u32 || format!("{pid}-{rand:016x}-{seq}") != body {
        return None;
    }
    Some(pid)
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    let Ok(raw_pid) = i32::try_from(pid) else {
        return true;
    };
    let Some(pid_t) = rustix::process::Pid::from_raw(raw_pid) else {
        return true;
    };
    pid_probe_is_alive(rustix::process::test_kill_process(pid_t))
}

fn pid_probe_is_alive(result: Result<(), rustix::io::Errno>) -> bool {
    match result {
        Ok(()) | Err(rustix::io::Errno::PERM) => true,
        Err(rustix::io::Errno::SRCH) => false,
        Err(_) => true,
    }
}

fn clean_stale_own_temps(dir: &Path, skip: Option<&Path>) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return removed;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if skip.is_some_and(|s| s == path) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(pid) = parse_own_temp_pid(&name) else {
            continue;
        };
        // Only remove regular files, never symlinks or directories.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        // Never remove a temp belonging to a live process, regardless of age.
        if is_pid_alive(pid) {
            continue;
        }
        // Against PID reuse and clock skew, only clean dead-PID residue at least STALE_TEMP_MIN_AGE old.
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age < STALE_TEMP_MIN_AGE {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn build_keybindings_array(bindings: &[Keybinding], multiline: bool) -> toml_edit::Array {
    let mut arr = toml_edit::Array::new();
    for kb in bindings {
        let mut tbl = toml_edit::InlineTable::new();
        tbl.insert("action", toml_edit::Value::from(kb.action.as_str()));
        tbl.insert("scope", toml_edit::Value::from(kb.scope.as_str()));
        tbl.insert("key", toml_edit::Value::from(kb.key.as_str()));
        tbl.fmt();
        let mut val = toml_edit::Value::InlineTable(tbl);
        if multiline {
            val.decor_mut().set_prefix("\n    ");
        }
        arr.push_formatted(val);
    }
    if multiline && !bindings.is_empty() {
        arr.set_trailing_comma(true);
        arr.set_trailing("\n");
    }
    arr
}

fn detect_newline(raw_text: Option<&str>) -> &'static str {
    let Some(text) = raw_text else {
        return "\n";
    };
    let crlf = text.matches("\r\n").count();
    let total_lf = text.bytes().filter(|&b| b == b'\n').count();
    let bare_lf = total_lf.saturating_sub(crlf);
    if crlf > 0 && crlf >= bare_lf {
        "\r\n"
    } else {
        "\n"
    }
}

fn apply_newline_and_eof_style(rendered: String, raw_text: Option<&str>) -> String {
    let newline = detect_newline(raw_text);
    let mut out = if newline == "\r\n" {
        rendered.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        rendered
    };
    if let Some(orig) = raw_text
        && !orig.ends_with('\n')
    {
        if out.ends_with("\r\n") {
            out.truncate(out.len() - 2);
        } else if out.ends_with('\n') {
            out.pop();
        }
    }
    out
}

fn copy_decor(from: &toml_edit::Decor, to: &mut toml_edit::Decor) {
    if let Some(prefix) = from.prefix().and_then(|s| s.as_str()) {
        to.set_prefix(prefix);
    }
    if let Some(suffix) = from.suffix().and_then(|s| s.as_str()) {
        to.set_suffix(suffix);
    }
}

fn refuse_mixed_endings(text: &str) -> Result<(), String> {
    let crlf = text.as_bytes().windows(2).filter(|p| *p == b"\r\n").count();
    let lf = text.bytes().filter(|b| *b == b'\n').count();
    if crlf > 0 && lf > crlf {
        Err("mixed LF/CRLF line endings cannot be edited without changing unrelated bytes".into())
    } else {
        Ok(())
    }
}

fn edit_set_keybindings(raw_text: Option<&str>, bindings: &[Keybinding]) -> Result<String, String> {
    if let Some(text) = raw_text {
        refuse_mixed_endings(text)?;
    }
    let mut doc = match raw_text {
        Some(text) => text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?,
        None => format!("config_version = \"{VERSION}\"\n\n[ui]\n")
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?,
    };

    match doc.get_mut("ui") {
        Some(toml_edit::Item::Table(ui_table)) => {
            let was_implicit = ui_table.is_implicit();
            if was_implicit {
                ui_table.set_implicit(false);
            }
            let existing = ui_table
                .get_key_value("keybindings")
                .map(|(k, item)| (k.clone(), item));
            match existing {
                Some((old_key, toml_edit::Item::Value(old_val))) => {
                    let existing_val_decor = old_val.decor().clone();
                    let mut val = toml_edit::Value::Array(build_keybindings_array(bindings, true));
                    copy_decor(&existing_val_decor, val.decor_mut());
                    ui_table.insert_formatted(&old_key, toml_edit::Item::Value(val));
                }
                Some((old_key, toml_edit::Item::ArrayOfTables(aot))) => {
                    let first_prefix = aot
                        .get(0)
                        .and_then(|t| t.decor().prefix())
                        .and_then(|s| s.as_str())
                        .map(str::to_owned);
                    let first_pos = aot.get(0).and_then(|t| t.position());
                    if was_implicit {
                        if first_pos.is_some() {
                            ui_table.set_position(first_pos);
                        }
                        if let Some(prefix) = first_prefix.as_deref() {
                            ui_table.decor_mut().set_prefix(prefix);
                        }
                    }
                    let mut key = old_key;
                    if was_implicit {
                        key.leaf_decor_mut().set_prefix("");
                    } else if let Some(prefix) = first_prefix.as_deref() {
                        key.leaf_decor_mut().set_prefix(prefix);
                    }
                    if key
                        .leaf_decor()
                        .suffix()
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .is_empty()
                    {
                        key.leaf_decor_mut().set_suffix(" ");
                    }
                    let mut val = toml_edit::Value::Array(build_keybindings_array(bindings, true));
                    val.decor_mut().set_prefix(" ");
                    ui_table.insert_formatted(&key, toml_edit::Item::Value(val));
                }
                None => {
                    let val = toml_edit::Value::Array(build_keybindings_array(bindings, true));
                    ui_table.insert("keybindings", toml_edit::Item::Value(val));
                }
                Some(_) => {
                    return Err("ui.keybindings entry has unsupported TOML item type".to_owned());
                }
            }
        }
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(inline))) => {
            let arr = build_keybindings_array(bindings, false);
            if let Some(existing_val) = inline.get_mut("keybindings") {
                let existing_decor = existing_val.decor().clone();
                let mut val = toml_edit::Value::Array(arr);
                copy_decor(&existing_decor, val.decor_mut());
                *existing_val = val;
            } else {
                // Move the whitespace before `}` to the new last value, not before the comma.
                let last = inline.iter().last().map(|(key, _)| key.to_owned());
                let suffix = last
                    .as_deref()
                    .and_then(|k| inline.get(k))
                    .and_then(|v| v.decor().suffix())
                    .and_then(|s| s.as_str())
                    .map(str::to_owned);
                if let Some(value) = last.as_deref().and_then(|key| inline.get_mut(key)) {
                    value.decor_mut().set_suffix("");
                }
                let mut value = toml_edit::Value::Array(arr);
                if let Some(suffix) = suffix {
                    value.decor_mut().set_suffix(suffix);
                }
                inline.insert("keybindings", value);
            }
        }
        None => {
            let mut ui_table = toml_edit::Table::new();
            let val = toml_edit::Value::Array(build_keybindings_array(bindings, true));
            ui_table.insert("keybindings", toml_edit::Item::Value(val));
            doc.insert("ui", toml_edit::Item::Table(ui_table));
        }
        Some(_) => return Err("ui entry is not a table".to_owned()),
    }

    Ok(apply_newline_and_eof_style(doc.to_string(), raw_text))
}

fn build_string_array(items: &[String]) -> toml_edit::Array {
    let mut arr = toml_edit::Array::new();
    for item in items {
        arr.push(item.as_str());
    }
    arr
}

fn set_table_value(
    table: &mut toml_edit::Table,
    key: &str,
    mut val: toml_edit::Value,
) -> Result<(), String> {
    let existing = table.get_key_value(key).map(|(k, item)| (k.clone(), item));
    match existing {
        Some((old_key, toml_edit::Item::Value(old_val))) => {
            let decor = old_val.decor().clone();
            copy_decor(&decor, val.decor_mut());
            table.insert_formatted(&old_key, toml_edit::Item::Value(val));
            Ok(())
        }
        None => {
            table.insert(key, toml_edit::Item::Value(val));
            Ok(())
        }
        Some(_) => Err(format!("ui.{key} entry has unsupported TOML item type")),
    }
}

fn set_inline_value(inline: &mut toml_edit::InlineTable, key: &str, mut val: toml_edit::Value) {
    if let Some(existing_val) = inline.get_mut(key) {
        let decor = existing_val.decor().clone();
        copy_decor(&decor, val.decor_mut());
        *existing_val = val;
    } else {
        inline.insert(key, val);
    }
}

fn edit_set_statusline(
    raw_text: Option<&str>,
    statusline: &str,
    fields: Option<&[String]>,
) -> Result<String, String> {
    if let Some(text) = raw_text {
        refuse_mixed_endings(text)?;
    }
    let mut doc = match raw_text {
        Some(text) => text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?,
        None => format!("config_version = \"{VERSION}\"\n\n[ui]\n")
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?,
    };
    match doc.get_mut("ui") {
        Some(toml_edit::Item::Table(ui_table)) => {
            if ui_table.is_implicit() {
                ui_table.set_implicit(false);
            }
            set_table_value(ui_table, "statusline", toml_edit::Value::from(statusline))?;
            if let Some(list) = fields {
                set_table_value(
                    ui_table,
                    "statusline_fields",
                    toml_edit::Value::Array(build_string_array(list)),
                )?;
            }
        }
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(inline))) => {
            set_inline_value(inline, "statusline", toml_edit::Value::from(statusline));
            if let Some(list) = fields {
                set_inline_value(
                    inline,
                    "statusline_fields",
                    toml_edit::Value::Array(build_string_array(list)),
                );
            }
        }
        None => {
            let mut ui_table = toml_edit::Table::new();
            ui_table.insert(
                "statusline",
                toml_edit::Item::Value(toml_edit::Value::from(statusline)),
            );
            if let Some(list) = fields {
                ui_table.insert(
                    "statusline_fields",
                    toml_edit::Item::Value(toml_edit::Value::Array(build_string_array(list))),
                );
            }
            doc.insert("ui", toml_edit::Item::Table(ui_table));
        }
        Some(_) => return Err("ui entry is not a table".to_owned()),
    }
    Ok(apply_newline_and_eof_style(doc.to_string(), raw_text))
}

fn find_next_table_pos(table: &toml_edit::Table, after_pos: isize, best: &mut Option<isize>) {
    for (_, item) in table.iter() {
        match item {
            toml_edit::Item::Table(sub) => {
                if !sub.is_implicit()
                    && let Some(pos) = sub.position()
                    && pos > after_pos
                    && best.is_none_or(|b| pos < b)
                {
                    *best = Some(pos);
                }
                find_next_table_pos(sub, after_pos, best);
            }
            toml_edit::Item::ArrayOfTables(aot) => {
                for sub in aot.iter() {
                    if let Some(pos) = sub.position()
                        && pos > after_pos
                        && best.is_none_or(|b| pos < b)
                    {
                        *best = Some(pos);
                    }
                    find_next_table_pos(sub, after_pos, best);
                }
            }
            _ => {}
        }
    }
}

fn prepend_prefix_at_pos(table: &mut toml_edit::Table, target_pos: isize, prefix: &str) -> bool {
    for (_, item) in table.iter_mut() {
        match item {
            toml_edit::Item::Table(sub) => {
                if !sub.is_implicit() && sub.position() == Some(target_pos) {
                    let cur = sub
                        .decor()
                        .prefix()
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned();
                    sub.decor_mut().set_prefix(format!("{prefix}{cur}"));
                    return true;
                }
                if prepend_prefix_at_pos(sub, target_pos, prefix) {
                    return true;
                }
            }
            toml_edit::Item::ArrayOfTables(aot) => {
                for sub in aot.iter_mut() {
                    if sub.position() == Some(target_pos) {
                        let cur = sub
                            .decor()
                            .prefix()
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_owned();
                        sub.decor_mut().set_prefix(format!("{prefix}{cur}"));
                        return true;
                    }
                    if prepend_prefix_at_pos(sub, target_pos, prefix) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn edit_remove_keybindings(raw_text: &str) -> Result<String, String> {
    let mut doc = raw_text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| e.to_string())?;
    let mut orphan_comment_prefix: Option<(Option<isize>, String)> = None;
    match doc.get_mut("ui") {
        Some(toml_edit::Item::Table(ui_table)) => {
            if !ui_table.contains_key("keybindings") {
                return Ok(raw_text.to_owned());
            }
            let mut next_key_name: Option<String> = None;
            let mut saw_keybindings = false;
            for (k, _) in ui_table.iter() {
                if saw_keybindings {
                    next_key_name = Some(k.to_owned());
                    break;
                }
                if k == "keybindings" {
                    saw_keybindings = true;
                }
            }
            let (removed_prefix, anchor_pos) = match ui_table.get_key_value("keybindings") {
                Some((key, toml_edit::Item::Value(_))) => (
                    key.leaf_decor()
                        .prefix()
                        .and_then(|s| s.as_str())
                        .map(str::to_owned),
                    ui_table.position(),
                ),
                Some((_, toml_edit::Item::ArrayOfTables(aot))) => (
                    aot.get(0)
                        .and_then(|t| t.decor().prefix())
                        .and_then(|s| s.as_str())
                        .map(str::to_owned),
                    aot.iter()
                        .filter_map(|t| t.position())
                        .max()
                        .or_else(|| ui_table.position()),
                ),
                _ => (None, ui_table.position()),
            };
            ui_table.remove("keybindings");

            if let Some(prefix) = removed_prefix
                && prefix.contains('#')
            {
                if let Some(next_name) = next_key_name
                    && let Some(mut next_key) = ui_table.key_mut(&next_name)
                {
                    let cur = next_key
                        .leaf_decor()
                        .prefix()
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned();
                    next_key
                        .leaf_decor_mut()
                        .set_prefix(format!("{prefix}{cur}"));
                } else {
                    orphan_comment_prefix = Some((anchor_pos, prefix));
                }
            }
        }
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(inline))) => {
            if !inline.contains_key("keybindings") {
                return Ok(raw_text.to_owned());
            }
            let last = inline
                .iter()
                .last()
                .is_some_and(|(key, _)| key == "keybindings");
            let suffix = inline
                .get("keybindings")
                .and_then(|v| v.decor().suffix())
                .and_then(|s| s.as_str())
                .map(str::to_owned);
            inline.remove("keybindings");
            if last && let Some(suffix) = suffix {
                let remaining = inline.iter().last().map(|(key, _)| key.to_owned());
                if let Some(value) = remaining.as_deref().and_then(|key| inline.get_mut(key)) {
                    value.decor_mut().set_suffix(suffix);
                }
            }
        }
        None => return Ok(raw_text.to_owned()),
        Some(_) => return Err("ui entry is not a table".to_owned()),
    }
    if let Some((anchor_pos, prefix)) = orphan_comment_prefix {
        let mut next_pos = None;
        if let Some(pos) = anchor_pos {
            find_next_table_pos(doc.as_table(), pos, &mut next_pos);
        }
        if let Some(target_pos) = next_pos {
            let _ = prepend_prefix_at_pos(doc.as_table_mut(), target_pos, &prefix);
        } else {
            let cur = doc.trailing().as_str().unwrap_or("").to_owned();
            doc.set_trailing(format!("{prefix}{cur}"));
        }
    }
    refuse_mixed_endings(raw_text)?;
    Ok(apply_newline_and_eof_style(doc.to_string(), Some(raw_text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    pub(super) fn kb(action: &str, scope: &str, key: &str) -> Keybinding {
        Keybinding {
            action: action.to_owned(),
            scope: scope.to_owned(),
            key: key.to_owned(),
        }
    }

    pub(super) fn accept_all(_: &[Keybinding]) -> Result<(), String> {
        Ok(())
    }

    pub(super) fn write_config(root: &Path, content: &str) -> R<PathBuf> {
        let dir = root.join(".hoh");
        std::fs::create_dir_all(&dir)?;
        let path = root.join(FILE);
        std::fs::write(&path, content)?;
        Ok(path)
    }

    #[test]
    fn saves_keybindings_preserving_every_other_byte_comment_and_mode() -> R {
        let dir = tempfile::tempdir()?;
        let original = concat!(
            "# Top header comment\n",
            "config_version = \"1.0\"  # keep version comment\n",
            "\n",
            "# Team customization\n",
            "[team.developer]\n",
            "agent = \"codex\"  # developer agent comment\n",
            "\n",
            "[budget]\n",
            "max_iterations = 42  # budget comment\n",
            "\n",
            "[ui]\n",
            "# UI section comment\n",
            "view = \"team\"  # view comment\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "mode_cycle = [\"PLAN\", \"AUTO\"]  # keep cycle\n",
            "keybindings = []  # inline keybindings comment\n",
            "\n",
            "# Footer comment\n",
        );
        let path = write_config(dir.path(), original)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;

        let new_bindings = vec![
            kb("list.copy", "list", "c"),
            kb("palette.open", "global", "Ctrl+O"),
        ];
        let outcome = update_keybindings(dir.path(), &new_bindings, accept_all)?;

        assert_eq!(outcome.config.ui.keybindings, new_bindings);
        assert_eq!(outcome.config.ui.icons, "ascii");
        assert_eq!(outcome.config.ui.view, "team");
        assert!(!outcome.config.ui.mouse);
        assert_eq!(outcome.config.ui.mode_cycle, vec!["PLAN", "AUTO"]);
        assert_eq!(outcome.config.budget.max_iterations, 42);

        let saved = std::fs::read_to_string(&path)?;
        let before_prefix = original
            .split("keybindings = []")
            .next()
            .ok_or("missing keybindings marker")?;
        assert!(
            saved.starts_with(before_prefix),
            "bytes before ui.keybindings must remain byte-identical:\n{saved}"
        );
        assert!(
            saved.ends_with("  # inline keybindings comment\n\n# Footer comment\n"),
            "bytes after ui.keybindings (including inline and footer comments) must remain byte-identical:\n{saved}"
        );
        let mode = std::fs::metadata(&path)?.permissions().mode() & 0o7777;
        assert_eq!(mode, 0o640, "file mode must be preserved");
        Ok(())
    }

    #[test]
    fn lossless_editing_handles_array_of_tables_with_and_without_ui_header() -> R {
        // Case 1: [[ui.keybindings]] with NO explicit [ui] header.
        let dir1 = tempfile::tempdir()?;
        let aot_only = concat!(
            "# Keep me\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 15\n",
            "\n",
            "[[ui.keybindings]]\n",
            "action = \"list.copy\"\n",
            "scope = \"list\"\n",
            "key = \"c\"\n",
            "\n",
            "# End comment\n",
        );
        let path1 = write_config(dir1.path(), aot_only)?;
        let updated = vec![kb("palette.open", "global", "Ctrl+O")];
        let out1 = update_keybindings(dir1.path(), &updated, accept_all)?;
        assert_eq!(out1.config.ui.keybindings, updated);
        assert_eq!(out1.config.budget.max_iterations, 15);
        let text1 = std::fs::read_to_string(&path1)?;
        assert!(text1.contains("# Keep me"), "{text1}");
        assert!(text1.contains("# End comment"), "{text1}");
        assert_eq!(parse(&text1)?.ui.keybindings, updated);

        // Case 2: [[ui.keybindings]] WITH explicit [ui] header, then restore defaults.
        let dir2 = tempfile::tempdir()?;
        let aot_with_ui = concat!(
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "# ui comment\n",
            "icons = \"ascii\"\n",
            "mode_cycle = [\"BUILD\", \"AUTO\"]\n",
            "\n",
            "[[ui.keybindings]]\n",
            "action = \"list.copy\"\n",
            "scope = \"list\"\n",
            "key = \"c\"\n",
        );
        let path2 = write_config(dir2.path(), aot_with_ui)?;
        let restored = restore_default_keybindings(dir2.path(), accept_all)?;
        assert!(restored.config.ui.keybindings.is_empty());
        assert_eq!(restored.config.ui.icons, "ascii");
        assert_eq!(restored.config.ui.mode_cycle, vec!["BUILD", "AUTO"]);
        let text2 = std::fs::read_to_string(&path2)?;
        assert!(text2.contains("# ui comment"), "{text2}");
        assert!(!text2.contains("keybindings"), "{text2}");
        Ok(())
    }

    #[test]
    fn creates_minimal_config_and_gitignore_when_file_is_absent() -> R {
        let dir = tempfile::tempdir()?;
        let bindings = vec![kb("list.copy", "list", "c")];
        let outcome = update_keybindings(dir.path(), &bindings, accept_all)?;
        assert_eq!(outcome.config.ui.keybindings, bindings);
        assert!(dir.path().join(".hoh/.gitignore").is_file());
        let reloaded = super::super::load(dir.path())?;
        assert_eq!(reloaded.ui.keybindings, bindings);
        Ok(())
    }

    #[test]
    fn cas_conflict_refuses_save_and_leaves_target_byte_identical_with_no_temp_residue() -> R {
        let dir = tempfile::tempdir()?;
        let initial = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let path = write_config(dir.path(), initial)?;
        let snapshot = read_snapshot::<String>(dir.path())?;

        // External concurrent edit changes the file on disk after snapshot d0 was read.
        let concurrent = "config_version = \"1.0\"\n# external edit\n[ui]\nmouse = false\n";
        std::fs::write(&path, concurrent)?;

        let err = match save_keybindings_cas(
            dir.path(),
            &snapshot,
            &[kb("list.copy", "list", "c")],
            accept_all,
        ) {
            Ok(outcome) => panic!("expected CAS conflict, got {outcome:?}"),
            Err(e) => e,
        };
        assert!(matches!(err, UiSaveError::CasConflict { .. }), "{err:?}");
        assert_eq!(
            std::fs::read(&path)?,
            concurrent.as_bytes(),
            "CAS refusal must leave target byte-identical"
        );
        // No temp file left behind in .hoh/.
        let left_temps: Vec<_> = std::fs::read_dir(dir.path().join(".hoh"))?
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_str().is_some_and(is_own_temp_name))
            .collect();
        assert!(left_temps.is_empty(), "temp file leaked: {left_temps:?}");
        Ok(())
    }

    #[test]
    fn cas_conflict_detected_right_before_rename_leaves_concurrent_write_intact() -> R {
        let dir = tempfile::tempdir()?;
        let initial = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let path = write_config(dir.path(), initial)?;
        let snapshot = read_snapshot::<String>(dir.path())?;
        let concurrent =
            "config_version = \"1.0\"\n# written right before rename\n[ui]\nmouse = false\n";

        let path_clone = path.clone();
        let err = match save_keybindings_with_hook(
            dir.path(),
            &snapshot,
            &[kb("list.copy", "list", "c")],
            accept_all,
            || {
                let _ = std::fs::write(&path_clone, concurrent);
            },
        ) {
            Ok(outcome) => panic!("expected pre-rename CAS conflict, got {outcome:?}"),
            Err(e) => e,
        };
        assert!(matches!(err, UiSaveError::CasConflict { .. }), "{err:?}");
        assert_eq!(std::fs::read(&path)?, concurrent.as_bytes());
        let left_temps: Vec<_> = std::fs::read_dir(dir.path().join(".hoh"))?
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_str().is_some_and(is_own_temp_name))
            .collect();
        assert!(left_temps.is_empty(), "temp file leaked: {left_temps:?}");
        Ok(())
    }

    #[test]
    fn cas_conflict_when_absent_file_appears_before_save_leaves_new_file_byte_identical() -> R {
        let dir = tempfile::tempdir()?;
        let snapshot = read_snapshot::<String>(dir.path())?;
        assert_eq!(snapshot.digest, None);

        let concurrent = "config_version = \"1.0\"\n# created concurrently\n";
        let path = write_config(dir.path(), concurrent)?;

        let err = match save_keybindings_cas(
            dir.path(),
            &snapshot,
            &[kb("list.copy", "list", "c")],
            accept_all,
        ) {
            Ok(outcome) => panic!("expected CAS conflict, got {outcome:?}"),
            Err(e) => e,
        };
        assert!(matches!(
            err,
            UiSaveError::CasConflict {
                expected: None,
                actual: Some(_)
            }
        ));
        assert_eq!(std::fs::read(&path)?, concurrent.as_bytes());
        Ok(())
    }

    #[test]
    fn invalid_file_is_refused_and_left_byte_identical() -> R {
        for bad in [
            "config_version = \"1.0\"\n[ui]\nmouse = tru\n",
            "config_version = \"2.0\"\n[ui]\nmouse = true\n",
            "config_version = \"1.0\"\n[ui]\nicons = \"invalid\"\n",
            "config_version = \"1.0\"\n[ui]\nunknown_key = 1\n",
        ] {
            let dir = tempfile::tempdir()?;
            let path = write_config(dir.path(), bad)?;
            let err =
                match update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all) {
                    Ok(outcome) => panic!("expected invalid file refusal for {bad:?}: {outcome:?}"),
                    Err(e) => e,
                };
            assert!(matches!(err, UiSaveError::InvalidConfig(_)), "{err:?}");
            assert_eq!(std::fs::read(&path)?, bad.as_bytes());
        }
        Ok(())
    }

    #[test]
    fn invalid_keymap_validator_refusal_leaves_file_byte_identical() -> R {
        let dir = tempfile::tempdir()?;
        let original = "config_version = \"1.0\"\n# untouched\n[ui]\nmouse = true\n";
        let path = write_config(dir.path(), original)?;

        let err = match update_keybindings(dir.path(), &[kb("list.copy", "list", "Ctrl+C")], |_| {
            Err("reserved key Ctrl+C".to_owned())
        }) {
            Ok(outcome) => panic!("expected keymap refusal, got {outcome:?}"),
            Err(e) => e,
        };
        assert!(
            matches!(err, UiSaveError::InvalidKeymap(ref msg) if msg == "reserved key Ctrl+C"),
            "{err:?}"
        );
        assert_eq!(std::fs::read(&path)?, original.as_bytes());
        Ok(())
    }

    #[test]
    fn crash_residue_cleanup_removes_only_own_regular_temp_files() -> R {
        let dir = tempfile::tempdir()?;
        let original = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let _path = write_config(dir.path(), original)?;
        let hoh = dir.path().join(".hoh");

        let dead_pid = reap_dead_pid()?;
        let stale_own = hoh.join(format!(
            "{TEMP_PREFIX}{dead_pid}-deadbeef00000000-0{TEMP_SUFFIX}"
        ));
        let unrelated_tmp = hoh.join("config.toml.other.tmp");
        let backup = hoh.join("config.toml.bak");
        let target_for_link = hoh.join("keep-target.txt");
        let own_named_symlink = hoh.join(format!(
            "{TEMP_PREFIX}{dead_pid}-deadbeef00000001-0{TEMP_SUFFIX}"
        ));

        std::fs::write(&stale_own, "partial crash output")?;
        set_file_mtime(
            &stale_own,
            std::time::SystemTime::now()
                - (STALE_TEMP_MIN_AGE + std::time::Duration::from_secs(60)),
        )?;
        std::fs::write(&unrelated_tmp, "user temp")?;
        std::fs::write(&backup, "user backup")?;
        std::fs::write(&target_for_link, "do not delete")?;
        std::os::unix::fs::symlink(&target_for_link, &own_named_symlink)?;
        // Backdate the symlink itself so the regular-file guard (not the age guard) is what keeps it.
        let past = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .saturating_sub(STALE_TEMP_MIN_AGE + std::time::Duration::from_secs(60));
        let ts = rustix::fs::Timespec {
            tv_sec: i64::try_from(past.as_secs())?,
            tv_nsec: i64::from(past.subsec_nanos()),
        };
        rustix::fs::utimensat(
            rustix::fs::CWD,
            &own_named_symlink,
            &rustix::fs::Timestamps {
                last_access: ts,
                last_modification: ts,
            },
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )?;

        let outcome = update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all)?;
        assert!(!stale_own.exists(), "own stale temp file must be cleaned");
        assert!(outcome.cleaned_temp_files.contains(&stale_own));
        assert!(unrelated_tmp.exists(), "unrelated .tmp must be preserved");
        assert!(backup.exists(), "unrelated .bak must be preserved");
        assert!(
            own_named_symlink.symlink_metadata().is_ok(),
            "symlinks must not be removed by crash cleanup"
        );
        assert!(target_for_link.exists());
        Ok(())
    }

    struct ChildGuard(Option<std::process::Child>);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn set_file_mtime(path: &Path, time: std::time::SystemTime) -> R {
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.set_modified(time)?;
        Ok(())
    }

    fn reap_dead_pid() -> R<u32> {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()?;
        let pid = child.id();
        let status = child.wait()?;
        assert!(status.success());
        Ok(pid)
    }

    #[test]
    fn live_peer_temp_file_is_never_deleted_by_concurrent_save() -> R {
        use std::io::BufRead as _;

        let dir = tempfile::tempdir()?;
        let original = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let _path = write_config(dir.path(), original)?;
        let hoh = dir.path().join(".hoh");

        // Spawn a real peer process that creates a temp file with its own PID and keeps it open.
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "f=\"$1/config.toml.ui-save.$$-0123456789abcdef-0.tmp\"; exec 3>\"$f\"; printf 'in-flight' >&3; printf '%s\\n' \"$f\"; read _ || true",
                "--",
            ])
            .arg(&hoh)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let child_pid = child.id();
        let stdout = child.stdout.take().ok_or("missing child stdout")?;
        let stdin = child.stdin.take().ok_or("missing child stdin")?;
        let mut guard = ChildGuard(Some(child));

        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let live_temp = PathBuf::from(line.trim());
        assert!(live_temp.is_file(), "child must have created {live_temp:?}");

        // Even an older temp file carrying the live peer's PID must never be deleted.
        let aged_live_temp = hoh.join(format!(
            "{TEMP_PREFIX}{child_pid}-fedcba9876543210-1{TEMP_SUFFIX}"
        ));
        std::fs::write(&aged_live_temp, "still-owned-by-live-pid")?;
        set_file_mtime(
            &aged_live_temp,
            std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
        )?;

        let outcome = update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all)?;
        assert!(
            live_temp.exists(),
            "in-flight temp held open by live peer must survive concurrent save"
        );
        assert!(
            aged_live_temp.exists(),
            "aged temp owned by live PID must never be deleted"
        );
        assert!(!outcome.cleaned_temp_files.contains(&live_temp));
        assert!(!outcome.cleaned_temp_files.contains(&aged_live_temp));
        assert_eq!(std::fs::read_to_string(&live_temp)?, "in-flight");

        // Let the peer exit cleanly and reap it before tempdir drops.
        drop(stdin);
        if let Some(mut c) = guard.0.take() {
            let _ = c.wait();
        }
        Ok(())
    }

    #[test]
    fn dead_pid_temp_file_is_cleaned_only_after_minimum_age() -> R {
        let dir = tempfile::tempdir()?;
        let original = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let _path = write_config(dir.path(), original)?;
        let hoh = dir.path().join(".hoh");

        let dead_pid = reap_dead_pid()?;
        let fresh_dead = hoh.join(format!(
            "{TEMP_PREFIX}{dead_pid}-1111222233334444-0{TEMP_SUFFIX}"
        ));
        let aged_dead = hoh.join(format!(
            "{TEMP_PREFIX}{dead_pid}-5555666677778888-1{TEMP_SUFFIX}"
        ));
        std::fs::write(&fresh_dead, "recent dead-pid temp")?;
        std::fs::write(&aged_dead, "aged dead-pid residue")?;
        set_file_mtime(
            &aged_dead,
            std::time::SystemTime::now() - std::time::Duration::from_secs(120),
        )?;

        let outcome = update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all)?;
        assert!(
            fresh_dead.exists(),
            "temp younger than minimum age must not be removed (protects against PID reuse)"
        );
        assert!(!outcome.cleaned_temp_files.contains(&fresh_dead));
        assert!(!aged_dead.exists(), "aged dead-pid temp must be cleaned");
        assert!(outcome.cleaned_temp_files.contains(&aged_dead));
        Ok(())
    }

    #[test]
    fn restore_defaults_removes_only_ui_keybindings_preserving_everything_else() -> R {
        let dir = tempfile::tempdir()?;
        let original = concat!(
            "# Project header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[team.developer]\n",
            "agent = \"codex\"\n",
            "prompt = \".hoh/prompts/dev.md\"  # prompt comment\n",
            "\n",
            "[budget]\n",
            "max_iterations = 55\n",
            "\n",
            "[ui]\n",
            "# ui comments stay\n",
            "view = \"focus\"\n",
            "icons = \"ascii\"\n",
            "mode_cycle = [\"PLAN\", \"AUTO\"]\n",
            "keybindings = [\n",
            "  { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "  { action = \"palette.open\", scope = \"global\", key = \"Ctrl+O\" },\n",
            "]\n",
            "\n",
            "# Trailing comment\n",
        );
        let path = write_config(dir.path(), original)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;

        let outcome = restore_default_keybindings(dir.path(), accept_all)?;
        assert!(outcome.config.ui.keybindings.is_empty());
        assert_eq!(outcome.config.ui.icons, "ascii");
        assert_eq!(outcome.config.ui.view, "focus");
        assert_eq!(outcome.config.ui.mode_cycle, vec!["PLAN", "AUTO"]);
        assert_eq!(outcome.config.budget.max_iterations, 55);
        assert_eq!(
            outcome.config.team["developer"].prompt.as_deref(),
            Some(".hoh/prompts/dev.md")
        );

        let after = std::fs::read_to_string(&path)?;
        assert!(!after.contains("keybindings"), "{after}");
        for preserved in [
            "# Project header",
            "agent = \"codex\"",
            "prompt = \".hoh/prompts/dev.md\"  # prompt comment",
            "max_iterations = 55",
            "# ui comments stay",
            "view = \"focus\"",
            "icons = \"ascii\"",
            "mode_cycle = [\"PLAN\", \"AUTO\"]",
            "# Trailing comment",
        ] {
            assert!(after.contains(preserved), "lost {preserved:?} in:\n{after}");
        }
        let mode = std::fs::metadata(&path)?.permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);

        // Restore on absent file is a no-op and does not create .hoh/config.toml.
        let empty = tempfile::tempdir()?;
        let empty_out = restore_default_keybindings(empty.path(), accept_all)?;
        assert_eq!(empty_out.digest, None);
        assert!(!empty.path().join(FILE).exists());

        // Restore with stale CAS snapshot fails leaving target byte-identical.
        let cas_dir = tempfile::tempdir()?;
        let cas_path = write_config(
            cas_dir.path(),
            "config_version = \"1.0\"\n[ui]\nkeybindings = [{ action = \"list.copy\", scope = \"list\", key = \"c\" }]\n",
        )?;
        let snap = read_snapshot::<String>(cas_dir.path())?;
        let concurrent = "config_version = \"1.0\"\n# changed\n[ui]\nmouse = false\n";
        std::fs::write(&cas_path, concurrent)?;
        let res = restore_default_keybindings_cas(cas_dir.path(), &snap, accept_all);
        assert!(matches!(res, Err(UiSaveError::CasConflict { .. })));
        assert_eq!(std::fs::read(&cas_path)?, concurrent.as_bytes());
        Ok(())
    }

    #[test]
    fn non_regular_file_and_invalid_utf8_are_refused_leaving_target_unchanged() -> R {
        // Directory at .hoh/config.toml
        let dir1 = tempfile::tempdir()?;
        std::fs::create_dir_all(dir1.path().join(FILE))?;
        let res1 = update_keybindings(dir1.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(matches!(res1, Err(UiSaveError::NotRegularFile(_))));
        assert!(dir1.path().join(FILE).is_dir());

        // Invalid UTF-8 bytes at .hoh/config.toml
        let dir2 = tempfile::tempdir()?;
        std::fs::create_dir_all(dir2.path().join(".hoh"))?;
        let bad_bytes = vec![0xff, 0xfe, 0xfd, b'\n'];
        std::fs::write(dir2.path().join(FILE), &bad_bytes)?;
        let res2 = update_keybindings(dir2.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(matches!(res2, Err(UiSaveError::InvalidUtf8(_))));
        assert_eq!(std::fs::read(dir2.path().join(FILE))?, bad_bytes);
        Ok(())
    }

    #[test]
    fn symlinked_config_or_hoh_dir_is_refused_leaving_link_and_target_unchanged() -> R {
        // Case 1: .hoh/config.toml is a symlink to a regular file.
        let dir1 = tempfile::tempdir()?;
        std::fs::create_dir_all(dir1.path().join(".hoh"))?;
        let real_target = dir1.path().join("real-config.toml");
        let original = "config_version = \"1.0\"\n# real file\n[ui]\nmouse = true\n";
        std::fs::write(&real_target, original)?;
        let link_path = dir1.path().join(FILE);
        std::os::unix::fs::symlink(&real_target, &link_path)?;

        let res1 = update_keybindings(dir1.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(
            matches!(res1, Err(UiSaveError::SymlinkNotAllowed(ref p)) if p == &link_path),
            "expected SymlinkNotAllowed for symlinked config.toml, got {res1:?}"
        );
        assert!(
            std::fs::symlink_metadata(&link_path)?
                .file_type()
                .is_symlink(),
            "symlink at .hoh/config.toml must remain a symlink"
        );
        assert_eq!(std::fs::read_link(&link_path)?, real_target);
        assert_eq!(std::fs::read_to_string(&real_target)?, original);

        // Case 2: dangling symlink at .hoh/config.toml.
        let dir2 = tempfile::tempdir()?;
        std::fs::create_dir_all(dir2.path().join(".hoh"))?;
        let dangling = dir2.path().join(FILE);
        std::os::unix::fs::symlink(dir2.path().join("missing.toml"), &dangling)?;
        let res2 = update_keybindings(dir2.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(
            matches!(res2, Err(UiSaveError::SymlinkNotAllowed(ref p)) if p == &dangling),
            "expected SymlinkNotAllowed for dangling symlink, got {res2:?}"
        );
        assert!(
            std::fs::symlink_metadata(&dangling)?
                .file_type()
                .is_symlink()
        );

        // Case 3: .hoh itself is a symlink to a real directory containing config.toml.
        let dir3 = tempfile::tempdir()?;
        let real_hoh = dir3.path().join("real-hoh");
        std::fs::create_dir_all(&real_hoh)?;
        let real_cfg = real_hoh.join("config.toml");
        std::fs::write(&real_cfg, original)?;
        let hoh_link = dir3.path().join(".hoh");
        std::os::unix::fs::symlink(&real_hoh, &hoh_link)?;

        let res3 = update_keybindings(dir3.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(
            matches!(res3, Err(UiSaveError::SymlinkNotAllowed(ref p)) if p == &hoh_link),
            "expected SymlinkNotAllowed for symlinked .hoh, got {res3:?}"
        );
        assert!(
            std::fs::symlink_metadata(&hoh_link)?
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_link(&hoh_link)?, real_hoh);
        assert_eq!(std::fs::read_to_string(&real_cfg)?, original);

        // Case 4: symlink appears right before rename during CAS save.
        let dir4 = tempfile::tempdir()?;
        std::fs::create_dir_all(dir4.path().join(".hoh"))?;
        let snap4 = read_snapshot::<String>(dir4.path())?;
        let ext_target = dir4.path().join("ext.toml");
        std::fs::write(&ext_target, original)?;
        let link4 = dir4.path().join(FILE);
        let link4_clone = link4.clone();
        let ext_clone = ext_target.clone();
        let res4 = save_keybindings_with_hook(
            dir4.path(),
            &snap4,
            &[kb("list.copy", "list", "c")],
            accept_all,
            || {
                let _ = std::os::unix::fs::symlink(&ext_clone, &link4_clone);
            },
        );
        assert!(
            matches!(res4, Err(UiSaveError::SymlinkNotAllowed(ref p)) if p == &link4),
            "expected SymlinkNotAllowed on concurrent symlink swap, got {res4:?}"
        );
        assert!(std::fs::symlink_metadata(&link4)?.file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&ext_target)?, original);
        Ok(())
    }

    #[test]
    fn regular_file_at_hoh_dir_is_refused_with_not_a_directory() -> R {
        let dir = tempfile::tempdir()?;
        let hoh_file = dir.path().join(".hoh");
        let sentinel = "not a directory\n";
        std::fs::write(&hoh_file, sentinel)?;

        let res_save = update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all);
        assert!(
            matches!(res_save, Err(UiSaveError::NotADirectory(ref p)) if p == &hoh_file),
            "expected NotADirectory on save, got {res_save:?}"
        );
        let res_restore = restore_default_keybindings(dir.path(), accept_all);
        assert!(
            matches!(res_restore, Err(UiSaveError::NotADirectory(ref p)) if p == &hoh_file),
            "expected NotADirectory on restore, got {res_restore:?}"
        );
        assert!(hoh_file.is_file());
        assert_eq!(std::fs::read_to_string(&hoh_file)?, sentinel);
        Ok(())
    }

    #[test]
    fn dir_fsync_failure_after_rename_reports_committed_warning_and_still_cleans_temps() -> R {
        let dir = tempfile::tempdir()?;
        let original = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let path = write_config(dir.path(), original)?;
        let hoh = dir.path().join(".hoh");

        let dead_pid = reap_dead_pid()?;
        let stale = hoh.join(format!(
            "{TEMP_PREFIX}{dead_pid}-aabbccdd11223344-0{TEMP_SUFFIX}"
        ));
        std::fs::write(&stale, "stale crash residue")?;
        set_file_mtime(
            &stale,
            std::time::SystemTime::now()
                - (STALE_TEMP_MIN_AGE + std::time::Duration::from_secs(60)),
        )?;

        let snapshot = read_snapshot::<String>(dir.path())?;
        let bindings = vec![kb("list.copy", "list", "c")];
        let raw_text = std::str::from_utf8(snapshot.raw_bytes.as_deref().ok_or("missing bytes")?)?;
        let new_text = edit_set_keybindings(Some(raw_text), &bindings)?;
        let new_config = verify_edited_config(&new_text, &snapshot, &bindings, accept_all)?;

        let err = match commit_atomic_with_seams::<String>(
            dir.path(),
            &snapshot,
            &new_text,
            new_config,
            Seams {
                before_cas_check: &mut || {},
                before_rename: &mut || {},
                sync_file: &mut |file: &std::fs::File| file.sync_all(),
                sync_dir: &mut |_: &Path| {
                    Err(std::io::Error::other("simulated directory fsync error"))
                },
            },
        ) {
            Ok(out) => panic!("expected CommittedDirSyncFailed, got {out:?}"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(
            msg.contains("committed") && msg.contains("directory fsync failed"),
            "warning message must state target is committed: {msg}"
        );
        match err {
            UiSaveError::CommittedDirSyncFailed { outcome, source } => {
                assert!(
                    source
                        .to_string()
                        .contains("simulated directory fsync error")
                );
                assert_eq!(outcome.config.ui.keybindings, bindings);
                assert_eq!(outcome.digest, Some(sha256_hex(&std::fs::read(&path)?)));
                assert!(
                    !stale.exists(),
                    "stale-temp cleanup must still run after dir fsync failure"
                );
                assert!(outcome.cleaned_temp_files.contains(&stale));
            }
            other => panic!("expected CommittedDirSyncFailed (not plain Io), got {other:?}"),
        }
        assert_eq!(
            parse(&std::fs::read_to_string(&path)?)?.ui.keybindings,
            bindings
        );
        Ok(())
    }

    #[test]
    fn preserves_comments_blank_lines_and_quoted_key_directly_above_keybindings() -> R {
        let bindings = vec![kb("list.copy", "list", "c")];

        // 1. Inline array with blank line + comments above + single-quoted key.
        let dir1 = tempfile::tempdir()?;
        let inline_quoted = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "\n",
            "# 键位说明\n",
            "# keep line above keybindings\n",
            "'keybindings' = []  # inline note\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let expected_inline_quoted = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "\n",
            "# 键位说明\n",
            "# keep line above keybindings\n",
            "'keybindings' = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]  # inline note\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let p1 = write_config(dir1.path(), inline_quoted)?;
        update_keybindings(dir1.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p1)?, expected_inline_quoted);

        // 2. Double-quoted key in multi-line array with blank line + comment above.
        let dir2 = tempfile::tempdir()?;
        let multiline_quoted = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# before multi-line\n",
            "\"keybindings\" = [\n",
            "    { action = \"list.search\", scope = \"list\", key = \"/\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let expected_multiline_quoted = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# before multi-line\n",
            "\"keybindings\" = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let p2 = write_config(dir2.path(), multiline_quoted)?;
        update_keybindings(dir2.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p2)?, expected_multiline_quoted);

        // 3. [[ui.keybindings]] WITH explicit [ui] header and blank line + comment above first header.
        let dir3 = tempfile::tempdir()?;
        let aot_explicit = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# bindings below\n",
            "[[ui.keybindings]]\n",
            "action = \"list.search\"\n",
            "scope = \"list\"\n",
            "key = \"/\"\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let expected_aot_explicit = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# bindings below\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let p3 = write_config(dir3.path(), aot_explicit)?;
        update_keybindings(dir3.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p3)?, expected_aot_explicit);

        // 4. [[ui.keybindings]] WITHOUT explicit [ui] header and blank line + comment above first header.
        let dir4 = tempfile::tempdir()?;
        let aot_implicit = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 15\n",
            "\n",
            "# about bindings\n",
            "[[ui.keybindings]]\n",
            "action = \"list.search\"\n",
            "scope = \"list\"\n",
            "key = \"/\"\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let expected_aot_implicit = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 15\n",
            "\n",
            "# about bindings\n",
            "[ui]\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let p4 = write_config(dir4.path(), aot_implicit)?;
        update_keybindings(dir4.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p4)?, expected_aot_implicit);

        // 5. Restore defaults preserves comments directly above keybindings and trailing [web] table.
        let dir5 = tempfile::tempdir()?;
        let restore_src = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# keep comment above keybindings on restore\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let expected_restore = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "\n",
            "# keep comment above keybindings on restore\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let p5 = write_config(dir5.path(), restore_src)?;
        restore_default_keybindings(dir5.path(), accept_all)?;
        assert_eq!(std::fs::read_to_string(&p5)?, expected_restore);

        Ok(())
    }

    #[test]
    fn preserves_crlf_newline_style_and_eof_without_trailing_newline() -> R {
        let bindings = vec![kb("list.copy", "list", "c")];

        // 1. CRLF file keeps \r\n everywhere, including newly inserted keybinding lines.
        let dir1 = tempfile::tempdir()?;
        let crlf_src = concat!(
            "# Header\r\n",
            "config_version = \"1.0\"\r\n",
            "\r\n",
            "[ui]\r\n",
            "icons = \"ascii\"\r\n",
            "# bindings comment\r\n",
            "keybindings = []\r\n",
            "\r\n",
            "[web]\r\n",
            "port = 8787\r\n",
        );
        let crlf_expected = concat!(
            "# Header\r\n",
            "config_version = \"1.0\"\r\n",
            "\r\n",
            "[ui]\r\n",
            "icons = \"ascii\"\r\n",
            "# bindings comment\r\n",
            "keybindings = [\r\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\r\n",
            "]\r\n",
            "\r\n",
            "[web]\r\n",
            "port = 8787\r\n",
        );
        let p1 = write_config(dir1.path(), crlf_src)?;
        update_keybindings(dir1.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p1)?, crlf_expected);

        // 2. LF file with no trailing newline at EOF (ending at keybindings and ending at [web]).
        let dir2 = tempfile::tempdir()?;
        let no_eof_nl_src = concat!(
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "# keep\n",
            "keybindings = []",
        );
        let no_eof_nl_expected = concat!(
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "# keep\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]",
        );
        let p2 = write_config(dir2.path(), no_eof_nl_src)?;
        update_keybindings(dir2.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p2)?, no_eof_nl_expected);

        // 3. CRLF file with no trailing newline at EOF (trailing [web] table) + restore defaults.
        let dir3 = tempfile::tempdir()?;
        let crlf_no_eof = concat!(
            "config_version = \"1.0\"\r\n",
            "[ui]\r\n",
            "icons = \"ascii\"\r\n",
            "# note\r\n",
            "keybindings = [\r\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\r\n",
            "]\r\n",
            "\r\n",
            "[web]\r\n",
            "port = 8787",
        );
        let crlf_no_eof_restored = concat!(
            "config_version = \"1.0\"\r\n",
            "[ui]\r\n",
            "icons = \"ascii\"\r\n",
            "# note\r\n",
            "\r\n",
            "[web]\r\n",
            "port = 8787",
        );
        let p3 = write_config(dir3.path(), crlf_no_eof)?;
        restore_default_keybindings(dir3.path(), accept_all)?;
        assert_eq!(std::fs::read_to_string(&p3)?, crlf_no_eof_restored);

        // 4. Adding keybindings to a [ui] table with no trailing newline keeps EOF without newline.
        let dir4 = tempfile::tempdir()?;
        let no_kb_no_eof = "config_version = \"1.0\"\n[ui]\nicons = \"ascii\"";
        let expected_no_kb_no_eof = concat!(
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]",
        );
        let p4 = write_config(dir4.path(), no_kb_no_eof)?;
        update_keybindings(dir4.path(), &bindings, accept_all)?;
        assert_eq!(std::fs::read_to_string(&p4)?, expected_no_kb_no_eof);

        Ok(())
    }

    #[test]
    fn restore_defaults_is_noop_without_rewrite_when_ui_keybindings_is_absent() -> R {
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir()?;
        let original = concat!(
            "# untouched\n",
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "icons = \"ascii\"\n",
            "[web]\n",
            "port = 8787\n",
        );
        let path = write_config(dir.path(), original)?;
        let before_ino = std::fs::metadata(&path)?.ino();
        let before_snap = read_snapshot::<String>(dir.path())?;

        let outcome = restore_default_keybindings(dir.path(), accept_all)?;
        let after_ino = std::fs::metadata(&path)?.ino();
        assert_eq!(
            after_ino, before_ino,
            "restore with absent ui.keybindings must not rewrite the file (inode changed)"
        );
        assert_eq!(outcome.digest, before_snap.digest);
        assert_eq!(std::fs::read_to_string(&path)?, original);

        // Even on the no-op path, a concurrent change must still be caught as a CAS conflict.
        let concurrent = "config_version = \"1.0\"\n[ui]\nicons = \"unicode\"\n";
        std::fs::write(&path, concurrent)?;
        let err = restore_default_keybindings_cas(dir.path(), &before_snap, accept_all);
        assert!(matches!(err, Err(UiSaveError::CasConflict { .. })));
        assert_eq!(std::fs::read_to_string(&path)?, concurrent);
        Ok(())
    }

    #[test]
    fn byte_exact_inline_form_lf_and_crlf_with_comment_above_and_trailing_web_table() -> R {
        let bindings = vec![
            kb("list.copy", "list", "c"),
            kb("palette.open", "global", "Ctrl+O"),
        ];
        let lf_input = concat!(
            "# Top header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 42\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# inline keybindings header comment\n",
            "keybindings = []  # inline suffix\n",
            "\n",
            "[web]\n",
            "# keep trailing web table\n",
            "port = 8787\n",
        );
        let lf_expected = concat!(
            "# Top header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 42\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# inline keybindings header comment\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "    { action = \"palette.open\", scope = \"global\", key = \"Ctrl+O\" },\n",
            "]  # inline suffix\n",
            "\n",
            "[web]\n",
            "# keep trailing web table\n",
            "port = 8787\n",
        );

        for (label, input, expected) in [
            ("lf", lf_input.to_owned(), lf_expected.to_owned()),
            (
                "crlf",
                lf_input.replace('\n', "\r\n"),
                lf_expected.replace('\n', "\r\n"),
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let path = write_config(dir.path(), &input)?;
            let outcome = update_keybindings(dir.path(), &bindings, accept_all)?;
            assert_eq!(outcome.config.web.port, 8787, "{label}");
            assert!(!outcome.config.ui.mouse, "{label}");
            assert_eq!(std::fs::read(&path)?, expected.as_bytes(), "{label}");
        }
        Ok(())
    }

    #[test]
    fn byte_exact_multiline_form_lf_and_crlf_with_comment_above_and_trailing_web_table() -> R {
        let bindings = vec![kb("palette.open", "global", "Ctrl+O")];
        let lf_input = concat!(
            "# Project config\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# multi-line keybindings comment\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "    { action = \"list.search\", scope = \"list\", key = \"/\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "host = \"127.0.0.1\"\n",
            "port = 8787\n",
        );
        let lf_expected = concat!(
            "# Project config\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# multi-line keybindings comment\n",
            "keybindings = [\n",
            "    { action = \"palette.open\", scope = \"global\", key = \"Ctrl+O\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "host = \"127.0.0.1\"\n",
            "port = 8787\n",
        );

        for (label, input, expected) in [
            ("lf", lf_input.to_owned(), lf_expected.to_owned()),
            (
                "crlf",
                lf_input.replace('\n', "\r\n"),
                lf_expected.replace('\n', "\r\n"),
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let path = write_config(dir.path(), &input)?;
            let outcome = update_keybindings(dir.path(), &bindings, accept_all)?;
            assert_eq!(outcome.config.web.port, 8787, "{label}");
            assert!(!outcome.config.ui.mouse, "{label}");
            assert_eq!(std::fs::read(&path)?, expected.as_bytes(), "{label}");
        }
        Ok(())
    }

    #[test]
    fn byte_exact_array_of_tables_form_lf_and_crlf_with_comment_above_and_trailing_web_table() -> R
    {
        let bindings = vec![kb("palette.open", "global", "Ctrl+O")];

        let explicit_lf_in = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# AoT bindings comment\n",
            "[[ui.keybindings]]\n",
            "action = \"list.copy\"\n",
            "scope = \"list\"\n",
            "key = \"c\"\n",
            "\n",
            "[[ui.keybindings]]\n",
            "action = \"list.search\"\n",
            "scope = \"list\"\n",
            "key = \"/\"\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let explicit_lf_out = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# AoT bindings comment\n",
            "keybindings = [\n",
            "    { action = \"palette.open\", scope = \"global\", key = \"Ctrl+O\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );

        let implicit_lf_in = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 15\n",
            "\n",
            "# Implicit ui AoT comment\n",
            "[[ui.keybindings]]\n",
            "action = \"list.copy\"\n",
            "scope = \"list\"\n",
            "key = \"c\"\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let implicit_lf_out = concat!(
            "config_version = \"1.0\"\n",
            "\n",
            "[budget]\n",
            "max_iterations = 15\n",
            "\n",
            "# Implicit ui AoT comment\n",
            "[ui]\n",
            "keybindings = [\n",
            "    { action = \"palette.open\", scope = \"global\", key = \"Ctrl+O\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );

        for (label, input, expected) in [
            (
                "explicit-lf",
                explicit_lf_in.to_owned(),
                explicit_lf_out.to_owned(),
            ),
            (
                "explicit-crlf",
                explicit_lf_in.replace('\n', "\r\n"),
                explicit_lf_out.replace('\n', "\r\n"),
            ),
            (
                "implicit-lf",
                implicit_lf_in.to_owned(),
                implicit_lf_out.to_owned(),
            ),
            (
                "implicit-crlf",
                implicit_lf_in.replace('\n', "\r\n"),
                implicit_lf_out.replace('\n', "\r\n"),
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let path = write_config(dir.path(), &input)?;
            let outcome = update_keybindings(dir.path(), &bindings, accept_all)?;
            assert_eq!(outcome.config.web.port, 8787, "{label}");
            assert_eq!(std::fs::read(&path)?, expected.as_bytes(), "{label}");
        }
        Ok(())
    }

    #[test]
    fn byte_exact_restore_defaults_lf_and_crlf_with_comment_above_and_trailing_web_table() -> R {
        let ml_in = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# comment above keybindings\n",
            "keybindings = [\n",
            "    { action = \"list.copy\", scope = \"list\", key = \"c\" },\n",
            "]\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let ml_out = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# comment above keybindings\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );

        let aot_in = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# comment above AoT\n",
            "[[ui.keybindings]]\n",
            "action = \"list.copy\"\n",
            "scope = \"list\"\n",
            "key = \"c\"\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );
        let aot_out = concat!(
            "# Header\n",
            "config_version = \"1.0\"\n",
            "\n",
            "[ui]\n",
            "mouse = false\n",
            "icons = \"ascii\"\n",
            "\n",
            "# comment above AoT\n",
            "\n",
            "[web]\n",
            "port = 8787\n",
        );

        for (label, input, expected) in [
            ("multiline-lf", ml_in.to_owned(), ml_out.to_owned()),
            (
                "multiline-crlf",
                ml_in.replace('\n', "\r\n"),
                ml_out.replace('\n', "\r\n"),
            ),
            ("aot-lf", aot_in.to_owned(), aot_out.to_owned()),
            (
                "aot-crlf",
                aot_in.replace('\n', "\r\n"),
                aot_out.replace('\n', "\r\n"),
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let path = write_config(dir.path(), &input)?;
            let outcome = restore_default_keybindings(dir.path(), accept_all)?;
            assert!(outcome.config.ui.keybindings.is_empty(), "{label}");
            assert_eq!(outcome.config.web.port, 8787, "{label}");
            assert!(!outcome.config.ui.mouse, "{label}");
            assert_eq!(std::fs::read(&path)?, expected.as_bytes(), "{label}");
        }
        Ok(())
    }

    #[test]
    fn verify_edited_config_rejects_any_non_keybinding_field_change() -> R {
        let dir = tempfile::tempdir()?;
        let original = concat!(
            "config_version = \"1.0\"\n",
            "[budget]\n",
            "max_iterations = 42\n",
            "[ui]\n",
            "mouse = false\n",
            "keybindings = []\n",
            "[web]\n",
            "port = 8787\n",
        );
        let _path = write_config(dir.path(), original)?;
        let snapshot = read_snapshot::<String>(dir.path())?;
        let intended = vec![kb("list.copy", "list", "c")];

        let valid_edited = concat!(
            "config_version = \"1.0\"\n",
            "[budget]\n",
            "max_iterations = 42\n",
            "[ui]\n",
            "mouse = false\n",
            "keybindings = [{ action = \"list.copy\", scope = \"list\", key = \"c\" }]\n",
            "[web]\n",
            "port = 8787\n",
        );
        assert!(verify_edited_config(valid_edited, &snapshot, &intended, accept_all).is_ok());

        for (label, tampered) in [
            (
                "trailing web.port altered",
                valid_edited.replace("port = 8787", "port = 1"),
            ),
            (
                "budget.max_iterations altered",
                valid_edited.replace("max_iterations = 42", "max_iterations = 7"),
            ),
            (
                "ui.mouse flipped",
                valid_edited.replace("mouse = false", "mouse = true"),
            ),
        ] {
            let res = verify_edited_config(&tampered, &snapshot, &intended, accept_all);
            assert!(
                matches!(res, Err(UiSaveError::VerificationFailed(_))),
                "expected VerificationFailed when {label}, got {res:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn preserves_file_mode_even_under_restrictive_umask() -> R {
        const CHILD_ENV: &str = "HOH_TEST_UMASK_077_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let exe = std::env::current_exe()?;
            let output = std::process::Command::new("sh")
                .args(["-c", "umask 077 && exec \"$@\"", "--"])
                .arg(&exe)
                .args([
                    "--exact",
                    "config::ui_save::tests::preserves_file_mode_even_under_restrictive_umask",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .output()?;
            assert!(
                output.status.success(),
                "umask-077 child test failed ({}):\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return Ok(());
        }

        let dir = tempfile::tempdir()?;
        // Verify umask 077 actually strips group/other bits on freshly created files.
        let probe = dir.path().join("umask-probe");
        let _probe_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o640)
            .open(&probe)?;
        assert_eq!(
            std::fs::metadata(&probe)?.permissions().mode() & 0o7777,
            0o600,
            "child process must run under umask 077"
        );

        let original = "config_version = \"1.0\"\n[ui]\nmouse = true\n";
        let path = write_config(dir.path(), original)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;

        update_keybindings(dir.path(), &[kb("list.copy", "list", "c")], accept_all)?;
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o7777,
            0o640,
            "save must preserve 0o640 even under umask 077"
        );

        restore_default_keybindings(dir.path(), accept_all)?;
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o7777,
            0o640,
            "restore must preserve 0o640 even under umask 077"
        );
        Ok(())
    }

    #[test]
    fn inline_ui_table_supports_save_and_restore_preserving_comments() -> R {
        let dir = tempfile::tempdir()?;
        let original = concat!(
            "# header\n",
            "config_version = \"1.0\"\n",
            "ui = { mouse = false, icons = \"ascii\" } # inline ui comment\n",
        );
        let path = write_config(dir.path(), original)?;
        let bindings = vec![kb("list.copy", "list", "c")];
        let saved = update_keybindings(dir.path(), &bindings, accept_all)?;
        assert_eq!(saved.config.ui.keybindings, bindings);
        assert!(!saved.config.ui.mouse);
        assert_eq!(saved.config.ui.icons, "ascii");
        let after_save = std::fs::read_to_string(&path)?;
        assert!(after_save.contains("# header"), "{after_save}");
        assert!(after_save.contains("# inline ui comment"), "{after_save}");

        let restored = restore_default_keybindings(dir.path(), accept_all)?;
        assert!(restored.config.ui.keybindings.is_empty());
        assert!(!restored.config.ui.mouse);
        assert_eq!(restored.config.ui.icons, "ascii");
        let after_restore = std::fs::read_to_string(&path)?;
        assert!(after_restore.contains("# header"), "{after_restore}");
        assert!(
            after_restore.contains("# inline ui comment"),
            "{after_restore}"
        );
        Ok(())
    }

    #[test]
    fn update_statusline_persists_atomically_preserves_comments_and_refuses_invalid() -> R {
        let dir = tempfile::tempdir()?;
        // 1. Absent file creates .hoh/config.toml atomically.
        let first = update_statusline::<String>(dir.path(), "minimal", None)?;
        assert_eq!(first.config.ui.statusline, "minimal");
        assert!(first.config.ui.statusline_fields.is_empty());
        let loaded = super::super::load(dir.path())?;
        assert_eq!(loaded.ui.statusline, "minimal");

        // 2. Existing file with comments and team/budget sections is preserved.
        let original = concat!(
            "# keep top comment\n",
            "config_version = \"1.0\"\n",
            "[team.qa]\n",
            "agent = \"pi\"\n",
            "model = \"requested-X\"\n",
            "[ui]\n",
            "# keep ui comment\n",
            "statusline = \"standard\" # inline comment\n",
            "mouse = false\n",
        );
        let path = write_config(dir.path(), original)?;
        let fields = vec!["budget".to_owned(), "candidate".to_owned()];
        let saved = update_statusline::<String>(dir.path(), "custom", Some(&fields))?;
        assert_eq!(saved.config.ui.statusline, "custom");
        assert_eq!(saved.config.ui.statusline_fields, fields);
        assert!(!saved.config.ui.mouse);
        assert_eq!(
            saved.config.team["qa"].model.as_deref(),
            Some("requested-X")
        );
        let on_disk = std::fs::read_to_string(&path)?;
        assert!(on_disk.contains("# keep top comment"), "{on_disk}");
        assert!(on_disk.contains("# keep ui comment"), "{on_disk}");
        assert!(on_disk.contains("# inline comment"), "{on_disk}");

        // 3. Invalid statusline or duplicate/unknown fields are refused and leave disk byte-identical.
        let before_bytes = std::fs::read(&path)?;
        for bad in [
            vec!["budget".to_owned(), "budget".to_owned()],
            vec!["bogus".to_owned()],
        ] {
            let err = update_statusline::<String>(dir.path(), "custom", Some(&bad))
                .expect_err("invalid fields must fail");
            assert!(
                matches!(err, UiSaveError::VerificationFailed(_)),
                "unexpected error: {err:?}"
            );
            assert_eq!(std::fs::read(&path)?, before_bytes);
        }
        let err = update_statusline::<String>(dir.path(), "verbose", None)
            .expect_err("invalid statusline must fail");
        assert!(
            matches!(err, UiSaveError::VerificationFailed(_)),
            "unexpected error: {err:?}"
        );
        assert_eq!(std::fs::read(&path)?, before_bytes);
        Ok(())
    }

    // AC-016-03 save safety and the S0 deferrals; under a `tests` directory, outside the host's spawn scan.
    mod s1;
}
