//! Optional, cumulative candidate patches (REQ-012; DC-T05-KINDS r4 decision 3).
use crate::host::control::{GitOutputError, git_to_writer};
use hoh_core::objects::{ObjectHash, PutError, StagedFile};
use hoh_core::persistence::{ArtifactRow, CandidateDiff, DiffReason, DiffStats};
use std::io::{self, Write};
use std::path::Path;

pub(super) fn prepare(
    checkout: &Path,
    project: &Path,
    base: Option<&str>,
    commit: &str,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> CandidateDiff {
    let Some(base) = base else {
        return CandidateDiff::Unavailable {
            base: None,
            reason: DiffReason::NoBase,
        };
    };
    let mut base = base.to_owned();
    let result = (|| {
        // The first capacity observation bounds the producer itself, including its later canonical copy.
        let free = available_override
            .map_or_else(
                || hoh_core::space::available_bytes(&project.join(".hoh/objects/staging")),
                Ok,
            )
            .map_err(io_reason)?;
        // Resolve the context's legacy empty-tree marker in this repository's object format.
        // Keep the no-budget path free of Git invocations, including this bounded observation.
        if free <= min_free_bytes || (free - min_free_bytes) / 2 == 0 {
            return Err(DiffReason::StorageLowSpace);
        }
        if base == "4b825dc642cb6eb9a060e54bf8d69288fbee4904" {
            let mut hash = Vec::new();
            git_to_writer(
                checkout,
                &["hash-object", "-t", "tree", "/dev/null"],
                &mut hash,
                Some(128),
            )
            .map_err(|_| DiffReason::GitFailed)?;
            let hash = std::str::from_utf8(&hash)
                .map_err(|_| DiffReason::GitFailed)?
                .trim();
            if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(DiffReason::GitFailed);
            }
            base = hash.to_owned();
        }
        write_with(
            project,
            &base,
            commit,
            min_free_bytes,
            free,
            &mut |args, out, limit| git_to_writer(checkout, args, out, limit),
            &mut |file, floor| {
                hoh_core::objects::put_file_checked(project, file, floor, available_override)
            },
        )
    })();
    match result {
        Ok((artifact, stats)) => CandidateDiff::Stored {
            base,
            artifact: Box::new(artifact),
            stats,
        },
        Err(reason) => CandidateDiff::Unavailable {
            base: Some(base),
            reason,
        },
    }
}

type Git<'a> = dyn FnMut(&[&str], &mut dyn Write, Option<u64>) -> Result<(), GitOutputError> + 'a;
type Put<'a> = dyn FnMut(&Path, u64) -> Result<(ObjectHash, u64), PutError> + 'a;

fn write_with(
    project: &Path,
    base: &str,
    commit: &str,
    floor: u64,
    free: u64,
    git: &mut Git<'_>,
    put: &mut Put<'_>,
) -> Result<(ArtifactRow, DiffStats), DiffReason> {
    // Check before subtraction, staging creation, and every Git invocation.
    if free <= floor {
        return Err(DiffReason::StorageLowSpace);
    }
    let budget = (free - floor) / 2;
    if budget == 0 {
        return Err(DiffReason::StorageLowSpace);
    }
    let mut staged = StagedFile::create(project).map_err(io_reason)?;
    let result = (|| {
        git(
            &diff_args(&["--binary"], base, commit),
            staged.file(),
            Some(budget),
        )
        .map_err(git_reason)?;
        staged.file().flush().map_err(io_reason)?;
        let mut stats = Numstat::default();
        git(
            &diff_args(&["--numstat", "-z"], base, commit),
            &mut stats,
            None,
        )
        .map_err(git_reason)?;
        let stats = stats.finish().map_err(io_reason)?;
        // The canonical path performs a second capacity preflight and returns the reservation carried by Freeze.
        let (sha256, bytes) = put(staged.path(), floor).map_err(|e| match e {
            PutError::LowSpace(_) => DiffReason::StorageLowSpace,
            PutError::Io(error) => io_reason(error),
        })?;
        let artifact = ArtifactRow {
            path: hoh_core::objects::relative_path(&sha256),
            text_kind: sha256.text_classification().map(Into::into),
            sha256,
            bytes,
            mime: "text/x-diff".into(),
            kind: "candidate_diff".into(),
            name: "candidate.diff".into(),
        };
        Ok((artifact, stats))
    })();
    // Explicit cleanup on success, overflow, Git failure and a refused put; Drop retries only this exact file.
    staged.remove().map_err(io_reason)?;
    result
}

// The same neutral configuration as host::drafting's observation (S5B0-R-202), for both patch and numstat.
fn diff_args<'a>(mode: &[&'a str], base: &'a str, commit: &'a str) -> Vec<&'a str> {
    let mut args = vec![
        "--no-pager",
        "-c",
        "log.showSignature=false",
        "-c",
        "log.decorate=false",
        "-c",
        "log.follow=false",
        "-c",
        "color.ui=false",
        "-c",
        "diff.renames=false",
        "-c",
        "diff.relative=false",
        "-c",
        "diff.ignoreSubmodules=none",
        "-c",
        "diff.submodule=short",
        "-c",
        "diff.orderFile=/dev/null",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    args.extend_from_slice(mode);
    args.extend([base, commit]);
    args
}

fn io_reason(error: io::Error) -> DiffReason {
    if hoh_core::space::is_space_error(&error) {
        DiffReason::StorageLowSpace
    } else {
        DiffReason::GitFailed
    }
}
fn git_reason(error: GitOutputError) -> DiffReason {
    match error {
        GitOutputError::LimitExceeded => DiffReason::StorageLowSpace,
        GitOutputError::Io(error) => io_reason(error),
        GitOutputError::Git(_) => DiffReason::GitFailed,
    }
}

/// Parse numstat -z incrementally; paths (including rename pairs) are never retained in memory.
#[derive(Default)]
struct Numstat {
    stats: DiffStats,
    state: u8,
    count: u64,
    seen: bool,
    binary: bool,
    path_seen: bool,
}
impl Numstat {
    fn invalid() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "invalid git numstat")
    }
    fn file(&mut self) -> io::Result<()> {
        self.stats.files_changed = self
            .stats
            .files_changed
            .checked_add(1)
            .ok_or_else(Self::invalid)?;
        self.state = 0;
        self.path_seen = false;
        Ok(())
    }
    fn finish(self) -> io::Result<DiffStats> {
        if self.state != 0 || self.seen {
            Err(Self::invalid())
        } else {
            Ok(self.stats)
        }
    }
}
impl Write for Numstat {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for &b in bytes {
            if self.state < 2 {
                match b {
                    b'-' if !self.seen => {
                        self.seen = true;
                        self.binary = true;
                    }
                    b'0'..=b'9' if !self.binary => {
                        self.seen = true;
                        self.count = self
                            .count
                            .checked_mul(10)
                            .and_then(|n| n.checked_add(u64::from(b - b'0')))
                            .ok_or_else(Self::invalid)?;
                    }
                    b'\t' if self.seen => {
                        let total = if self.state == 0 {
                            &mut self.stats.insertions
                        } else {
                            &mut self.stats.deletions
                        };
                        *total = total.checked_add(self.count).ok_or_else(Self::invalid)?;
                        self.state += 1;
                        self.count = 0;
                        self.seen = false;
                        self.binary = false;
                    }
                    _ => return Err(Self::invalid()),
                }
            } else if b == 0 {
                match self.state {
                    2 if self.path_seen => self.file()?,
                    2 => self.state = 3,
                    3 => self.state = 4,
                    4 => self.file()?,
                    _ => return Err(Self::invalid()),
                }
                self.path_seen = false;
            } else {
                self.path_seen = true;
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn repository() -> R<(tempfile::TempDir, String, String, Vec<u8>)> {
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| crate::host::control::git(dir.path(), args);
        git(&["init", "-q"])?;
        std::fs::write(dir.path().join("source"), "before\n")?;
        git(&["add", "source"])?;
        let commit = || {
            git(&[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ])
        };
        commit()?;
        let base = String::from_utf8(git(&["rev-parse", "HEAD"])?)?
            .trim()
            .to_owned();
        std::fs::write(dir.path().join("source"), "new line\n".repeat(1_000))?;
        git(&["add", "source"])?;
        commit()?;
        let head = String::from_utf8(git(&["rev-parse", "HEAD"])?)?
            .trim()
            .to_owned();
        let expected = git(&[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            &base,
            &head,
        ])?;
        Ok((dir, base, head, expected))
    }
    fn clean(root: &Path) -> R {
        let staging = root.join(".hoh/objects/staging");
        if staging.exists() {
            assert_eq!(std::fs::read_dir(staging)?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn no_diff_git_or_put_at_or_below_the_configured_floor() -> R {
        let dir = tempfile::tempdir()?;
        let floor = 73 << 20;
        for free in [0, floor - 1, floor, floor + 1] {
            let result = write_with(
                dir.path(),
                "base",
                "head",
                floor,
                free,
                &mut |_, _, _| panic!("Git must not start without a byte budget"),
                &mut |_, _| panic!("put must not run without a patch"),
            );
            assert_eq!(result, Err(DiffReason::StorageLowSpace));
            clean(dir.path())?;
        }
        Ok(())
    }

    #[test]
    fn streaming_budget_stops_real_git_and_cleans_with_nondefault_floor() -> R {
        let (dir, base, head, _) = repository()?;
        let floor = 73 << 20;
        for free in [floor + 256, floor + 257] {
            let mut invocations = 0;
            let result = write_with(
                dir.path(),
                &base,
                &head,
                floor,
                free,
                &mut |args, out, limit| {
                    invocations += 1;
                    assert_eq!(limit, Some(128));
                    struct Count<'a> {
                        out: &'a mut dyn Write,
                        bytes: u64,
                    }
                    impl Write for Count<'_> {
                        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                            let n = self.out.write(bytes)?;
                            self.bytes += n as u64;
                            Ok(n)
                        }
                        fn flush(&mut self) -> io::Result<()> {
                            self.out.flush()
                        }
                    }
                    let mut counted = Count { out, bytes: 0 };
                    let result = git_to_writer(dir.path(), args, &mut counted, limit);
                    assert_eq!(
                        counted.bytes, 128,
                        "staging never receives a budget+1 sentinel byte"
                    );
                    result
                },
                &mut |_, _| panic!("an incomplete patch cannot be published"),
            );
            assert_eq!(result, Err(DiffReason::StorageLowSpace));
            assert_eq!(invocations, 1, "numstat does not run after overflow");
            clean(dir.path())?;
        }
        Ok(())
    }

    #[test]
    fn complete_patch_refused_by_the_second_space_check_is_cleaned() -> R {
        let (dir, base, head, expected) = repository()?;
        let floor = 73 << 20;
        let mut puts = 0;
        let result = write_with(
            dir.path(),
            &base,
            &head,
            floor,
            floor + 2 * expected.len() as u64,
            &mut |args, out, limit| git_to_writer(dir.path(), args, out, limit),
            &mut |file, actual_floor| {
                puts += 1;
                assert_eq!(actual_floor, floor);
                assert_eq!(
                    std::fs::read(file).expect("complete staging file"),
                    expected
                );
                // The real canonical path refuses after the producer has written all bytes.
                hoh_core::objects::put_file_checked(dir.path(), file, actual_floor, Some(floor))
            },
        );
        assert_eq!(result, Err(DiffReason::StorageLowSpace));
        assert_eq!(puts, 1);
        clean(dir.path())?;
        Ok(())
    }

    #[test]
    fn exact_stream_budget_publishes_canonical_patch_and_releases_staging() -> R {
        let (dir, base, head, expected) = repository()?;
        let floor = 73 << 20;
        let (row, stats) = write_with(
            dir.path(),
            &base,
            &head,
            floor,
            floor + 2 * expected.len() as u64,
            &mut |args, out, limit| git_to_writer(dir.path(), args, out, limit),
            &mut |file, actual_floor| {
                hoh_core::objects::put_file_checked(dir.path(), file, actual_floor, None)
            },
        )
        .map_err(|r| format!("{r:?}"))?;
        assert!(row.sha256.published_canonical());
        assert!(row.sha256.reservation().is_some());
        assert_eq!(hoh_core::objects::get(dir.path(), &row.sha256)?, expected);
        assert_eq!(row.json()["text_kind"], "text");
        assert_eq!(
            (stats.files_changed, stats.insertions, stats.deletions),
            (1, 1000, 1)
        );
        clean(dir.path())?;
        Ok(())
    }

    #[test]
    fn numstat_counts_binary_and_renamed_paths_across_arbitrary_chunks() -> R {
        let bytes = b"12\t3\tone\0-\t-\tbinary\0\x30\t0\t\0old\tname\0new\nname\0";
        for chunk in 1..=bytes.len() {
            let mut stats = Numstat::default();
            for part in bytes.chunks(chunk) {
                stats.write_all(part)?;
            }
            let stats = stats.finish()?;
            assert_eq!(
                (stats.files_changed, stats.insertions, stats.deletions),
                (3, 12, 3)
            );
        }
        for bytes in [
            b"12\t".as_slice(),
            b"x\t0\ta\0",
            b"1\t2\t\0old\0",
            b"18446744073709551616\t0\tx\0",
        ] {
            let mut stats = Numstat::default();
            assert!(
                stats
                    .write_all(bytes)
                    .and_then(|()| stats.finish().map(|_| ()))
                    .is_err()
            );
        }
        Ok(())
    }
}
