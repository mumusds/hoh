//! File-system capacity preflight for object writes and new-writing Attempts (CR-028 §5, REQ-064).
//!
//! Uses `rustix::fs::statvfs` (`f_bavail * f_frsize`) against the nearest existing ancestor of the target directory:
//! `available_bytes >= object_write_bytes + min_free_bytes`. Unknown-length writes (such as streaming segments or
//! new-writing Attempt dispatch preflight) reserve [`UNKNOWN_LENGTH_RESERVE_BYTES`] (1 MiB) on top of `min_free_bytes`.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Default minimum free reserve (`observability.min_free_bytes` = 32 MiB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 32 << 20;

/// Reserve added for streaming / unknown-length writes (1 MiB segment cap).
pub const UNKNOWN_LENGTH_RESERVE_BYTES: u64 = 1 << 20;

/// Capacity preflight refusal (`STORAGE_LOW_SPACE`), distinct from state-transaction `DB_FULL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LowSpace {
    pub available_bytes: u64,
    pub required_bytes: u64,
    pub min_free_bytes: u64,
}

impl LowSpace {
    /// Machine-readable `details` payload for HTTP 503 `STORAGE_LOW_SPACE`, `decisions.reason_code`,
    /// `schedule.round` `rejected[]`, and `QUEUED` delivery diagnostics.
    pub fn details_json(&self) -> Value {
        json!({
            "reason": "STORAGE_LOW_SPACE",
            "available_bytes": self.available_bytes,
            "required_bytes": self.required_bytes,
            "min_free_bytes": self.min_free_bytes,
        })
    }
}

impl std::fmt::Display for LowSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "STORAGE_LOW_SPACE: available {} bytes < required {} bytes (min_free_bytes {})",
            self.available_bytes, self.required_bytes, self.min_free_bytes
        )
    }
}

impl std::error::Error for LowSpace {}

/// Failure returned by [`preflight`] / [`preflight_with`].
#[derive(Debug)]
pub enum SpaceError {
    LowSpace(LowSpace),
    Io(std::io::Error),
}

impl std::fmt::Display for SpaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LowSpace(low) => write!(f, "{low}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SpaceError {}

impl From<LowSpace> for SpaceError {
    fn from(low: LowSpace) -> Self {
        Self::LowSpace(low)
    }
}

impl From<std::io::Error> for SpaceError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Nearest existing ancestor of `path` suitable for `statvfs`.
fn existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }
    cur
}

/// Unprivileged available bytes (`f_bavail * f_frsize`) on the filesystem holding `dir`.
pub fn available_bytes(dir: &Path) -> std::io::Result<u64> {
    let target = existing_ancestor(dir);
    let fs = rustix::fs::statvfs(&target)
        .map_err(|errno| std::io::Error::from_raw_os_error(errno.raw_os_error()))?;
    Ok(fs.f_bavail.saturating_mul(fs.f_frsize))
}

/// Pure arithmetic check: `available_bytes >= write_bytes + min_free_bytes`
/// (with `None` reserving [`UNKNOWN_LENGTH_RESERVE_BYTES`]).
pub const fn check(
    available_bytes: u64,
    object_write_bytes: Option<u64>,
    min_free_bytes: u64,
) -> Result<(), LowSpace> {
    let write_bytes = match object_write_bytes {
        Some(n) => n,
        None => UNKNOWN_LENGTH_RESERVE_BYTES,
    };
    let required_bytes = write_bytes.saturating_add(min_free_bytes);
    if available_bytes < required_bytes {
        Err(LowSpace {
            available_bytes,
            required_bytes,
            min_free_bytes,
        })
    } else {
        Ok(())
    }
}

/// Preflight free space on `dir`'s filesystem before an object write or new-writing Attempt.
pub fn preflight(
    dir: &Path,
    object_write_bytes: Option<u64>,
    min_free_bytes: u64,
) -> Result<(), SpaceError> {
    preflight_with(dir, object_write_bytes, min_free_bytes, None)
}

/// Like [`preflight`], with an optional test-only `override_available` byte count (CR-006).
pub fn preflight_with(
    dir: &Path,
    object_write_bytes: Option<u64>,
    min_free_bytes: u64,
    override_available: Option<u64>,
) -> Result<(), SpaceError> {
    let available = match override_available {
        Some(bytes) => bytes,
        None => available_bytes(dir)?,
    };
    check(available, object_write_bytes, min_free_bytes)?;
    Ok(())
}

/// Whether `err` is an out-of-space or over-quota OS error (`ENOSPC` / `EDQUOT` / `StorageFull` / `QuotaExceeded`).
pub fn is_space_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    ) || matches!(err.raw_os_error(), Some(28 | 122))
}

/// Build a fresh [`LowSpace`] snapshot after a post-preflight OS space error (`ENOSPC`/`EDQUOT`).
/// Always queries current filesystem capacity via `statvfs` (falling back to 0 if unavailable),
/// never reusing a stale preflight estimate.
pub fn low_space_after_io(
    dir: &Path,
    object_write_bytes: Option<u64>,
    min_free_bytes: u64,
) -> LowSpace {
    let write_bytes = object_write_bytes.unwrap_or(UNKNOWN_LENGTH_RESERVE_BYTES);
    let required_bytes = write_bytes.saturating_add(min_free_bytes);
    let available_bytes = available_bytes(dir).unwrap_or(0);
    LowSpace {
        available_bytes,
        required_bytes,
        min_free_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_preflight_exact_arithmetic_and_unknown_length_reserve() {
        let min_free = DEFAULT_MIN_FREE_BYTES;
        // Exact boundary passes.
        assert_eq!(check(min_free + 32_768, Some(32_768), min_free), Ok(()));
        // One byte short fails with exact numbers.
        assert_eq!(
            check(min_free + 32_767, Some(32_768), min_free),
            Err(LowSpace {
                available_bytes: min_free + 32_767,
                required_bytes: min_free + 32_768,
                min_free_bytes: min_free,
            })
        );
        // Unknown length reserves 1 MiB.
        assert_eq!(
            check(min_free + UNKNOWN_LENGTH_RESERVE_BYTES, None, min_free),
            Ok(())
        );
        assert_eq!(
            check(min_free + UNKNOWN_LENGTH_RESERVE_BYTES - 1, None, min_free),
            Err(LowSpace {
                available_bytes: min_free + UNKNOWN_LENGTH_RESERVE_BYTES - 1,
                required_bytes: min_free + UNKNOWN_LENGTH_RESERVE_BYTES,
                min_free_bytes: min_free,
            })
        );
    }

    #[test]
    fn space_preflight_statvfs_works_on_existing_and_nested_nonexistent_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join(".hoh/objects/sha256/ab");
        let avail = available_bytes(&nested).expect("statvfs via existing ancestor");
        assert!(avail > 0);
        // With an override below min_free, preflight_with rejects cleanly.
        let low = preflight_with(&nested, Some(32 << 10), DEFAULT_MIN_FREE_BYTES, Some(1024));
        assert!(matches!(
            low,
            Err(SpaceError::LowSpace(LowSpace {
                available_bytes: 1024,
                required_bytes: 33_587_200,
                min_free_bytes: 33_554_432,
            }))
        ));
    }

    #[test]
    fn space_error_detects_enospc_and_edquot() {
        assert!(is_space_error(&std::io::Error::from_raw_os_error(28)));
        assert!(is_space_error(&std::io::Error::from_raw_os_error(122)));
        assert!(!is_space_error(&std::io::Error::from_raw_os_error(13)));
    }
}
