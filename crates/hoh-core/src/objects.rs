//! The content-addressed object directory (docs/04-architecture.md; ADR-026 decision 6): `.hoh/objects/sha256/<first
//! two hex digits>/<sha256>`, each object its bytes under their own digest. Written whole and linked into place, so a
//! place only ever holds a whole object; read back only when the bytes still match their name. And the resource
//! bundle version every packed prompt records (decision 7).

pub mod inspect;
mod staged;
pub use staged::StagedFile;
mod paths;
pub mod pins;
pub use paths::open_relative;
pub(crate) use paths::remove_managed;
pub use pins::ObjectHash;

use crate::space::{self, LowSpace, SpaceError};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Failure injection step for [`put_with_fault`] (AC-064-04 / CR-028 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutStep {
    WriteTemp,
    FsyncTemp,
    Publish,
    SyncDir,
}

/// Typed error for preflighted object writes.
#[derive(Debug)]
pub enum PutError {
    LowSpace(LowSpace),
    Io(std::io::Error),
}

impl std::fmt::Display for PutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LowSpace(low) => write!(f, "{low}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PutError {}

impl From<SpaceError> for PutError {
    fn from(err: SpaceError) -> Self {
        match err {
            SpaceError::LowSpace(low) => Self::LowSpace(low),
            SpaceError::Io(io) => Self::Io(io),
        }
    }
}

impl From<std::io::Error> for PutError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Every resource built into the binary that a packed prompt can depend on, by its path in the source tree: the
/// built-in role contracts and the schemas the output contracts come from.
pub const RESOURCES: [(&str, &str); 41] = [
    (
        "resources/prompts/commander.md",
        include_str!("../../../resources/prompts/commander.md"),
    ),
    (
        "resources/prompts/cto.md",
        include_str!("../../../resources/prompts/cto.md"),
    ),
    (
        "resources/prompts/developer.md",
        include_str!("../../../resources/prompts/developer.md"),
    ),
    (
        "resources/prompts/qa.md",
        include_str!("../../../resources/prompts/qa.md"),
    ),
    (
        "resources/prompts/researcher.md",
        include_str!("../../../resources/prompts/researcher.md"),
    ),
    (
        "resources/prompts/reviewer.md",
        include_str!("../../../resources/prompts/reviewer.md"),
    ),
    (
        "contracts/protocol.schema.json",
        include_str!("../../../contracts/protocol.schema.json"),
    ),
    (
        "contracts/independent-report.schema.json",
        include_str!("../../../contracts/independent-report.schema.json"),
    ),
    (
        "contracts/acceptance-observation.schema.json",
        include_str!("../../../contracts/acceptance-observation.schema.json"),
    ),
    (
        "resources/skills/architecture/SKILL.md",
        include_str!("../../../resources/skills/architecture/SKILL.md"),
    ),
    (
        "resources/skills/code-review/SKILL.md",
        include_str!("../../../resources/skills/code-review/SKILL.md"),
    ),
    (
        "resources/skills/decision-map/SKILL.md",
        include_str!("../../../resources/skills/decision-map/SKILL.md"),
    ),
    (
        "resources/skills/domain-modeling/SKILL.md",
        include_str!("../../../resources/skills/domain-modeling/SKILL.md"),
    ),
    (
        "resources/skills/implementation/SKILL.md",
        include_str!("../../../resources/skills/implementation/SKILL.md"),
    ),
    (
        "resources/skills/independent-qa/SKILL.md",
        include_str!("../../../resources/skills/independent-qa/SKILL.md"),
    ),
    (
        "resources/skills/recovery/SKILL.md",
        include_str!("../../../resources/skills/recovery/SKILL.md"),
    ),
    (
        "resources/skills/release/SKILL.md",
        include_str!("../../../resources/skills/release/SKILL.md"),
    ),
    (
        "resources/skills/requirements/SKILL.md",
        include_str!("../../../resources/skills/requirements/SKILL.md"),
    ),
    (
        "resources/skills/research/SKILL.md",
        include_str!("../../../resources/skills/research/SKILL.md"),
    ),
    (
        "resources/skills/task-planning/SKILL.md",
        include_str!("../../../resources/skills/task-planning/SKILL.md"),
    ),
    (
        "resources/skills/tdd/SKILL.md",
        include_str!("../../../resources/skills/tdd/SKILL.md"),
    ),
    (
        "resources/skills/ux-validation/SKILL.md",
        include_str!("../../../resources/skills/ux-validation/SKILL.md"),
    ),
    (
        "resources/templates/spec.md",
        include_str!("../../../resources/templates/spec.md"),
    ),
    (
        "resources/templates/acceptance.md",
        include_str!("../../../resources/templates/acceptance.md"),
    ),
    (
        "resources/templates/adr.md",
        include_str!("../../../resources/templates/adr.md"),
    ),
    (
        "resources/templates/api-data.md",
        include_str!("../../../resources/templates/api-data.md"),
    ),
    (
        "resources/templates/architecture.md",
        include_str!("../../../resources/templates/architecture.md"),
    ),
    (
        "resources/templates/change-request.md",
        include_str!("../../../resources/templates/change-request.md"),
    ),
    (
        "resources/templates/changelog.md",
        include_str!("../../../resources/templates/changelog.md"),
    ),
    (
        "resources/templates/contributing.md",
        include_str!("../../../resources/templates/contributing.md"),
    ),
    (
        "resources/templates/deployment.md",
        include_str!("../../../resources/templates/deployment.md"),
    ),
    (
        "resources/templates/development-plan.md",
        include_str!("../../../resources/templates/development-plan.md"),
    ),
    (
        "resources/templates/feature.md",
        include_str!("../../../resources/templates/feature.md"),
    ),
    (
        "resources/templates/milestone-report.md",
        include_str!("../../../resources/templates/milestone-report.md"),
    ),
    (
        "resources/templates/prd.md",
        include_str!("../../../resources/templates/prd.md"),
    ),
    (
        "resources/templates/product-definition.md",
        include_str!("../../../resources/templates/product-definition.md"),
    ),
    (
        "resources/templates/test-plan.md",
        include_str!("../../../resources/templates/test-plan.md"),
    ),
    (
        "resources/templates/user-guide.md",
        include_str!("../../../resources/templates/user-guide.md"),
    ),
    (
        "resources/templates/ux.md",
        include_str!("../../../resources/templates/ux.md"),
    ),
    (
        "resources/skills/registry.json",
        include_str!("../../../resources/skills/registry.json"),
    ),
    (
        "resources/templates/profiles.json",
        include_str!("../../../resources/templates/profiles.json"),
    ),
];

/// Where the object named `sha256` lives under the project at `project`; only a lower-case sha256 names one.
pub fn object_path(project: &Path, sha256: &str) -> Result<PathBuf, String> {
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!("{sha256:?} is not a lower-case sha256"));
    }
    Ok(project
        .join(".hoh/objects/sha256")
        .join(&sha256[..2])
        .join(sha256))
}

/// The counter of staged names: each staged file has its own name, this process's id and the next count, created
/// only if absent (a name a dead process of the same id left is skipped, never reused).
static STAGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps `bytes` as an object and returns its sha256: written whole to a file of its own, synced, then linked to its
/// place, which fails if anything is there already; the directory synced so the link outlives a power loss. The same
/// bytes there already are taken; other bytes there (a damaged object) are replaced by this write's synced copy, which
/// its name says is right, then checked again (docs/adr/ADR-026.md decision 6).
/// Preflights free space with [`space::DEFAULT_MIN_FREE_BYTES`] before writing any new object.
pub fn put(project: &Path, bytes: &[u8]) -> Result<ObjectHash, String> {
    put_checked(project, bytes, space::DEFAULT_MIN_FREE_BYTES, None).map_err(|e| e.to_string())
}

/// Preflighted object write with explicit `min_free_bytes` and optional test-only `available_override`.
/// Existing verified objects (`holds() == true`) are reused without requiring new room.
pub fn put_checked(
    project: &Path,
    bytes: &[u8],
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<ObjectHash, PutError> {
    put_with_fault(project, bytes, min_free_bytes, available_override, &|_| {
        Ok(())
    })
}

/// Preflighted object write with a per-step fault hook (for AC-064-04 write/fsync/publish/sync fault tests).
pub fn put_with_fault(
    project: &Path,
    bytes: &[u8],
    min_free_bytes: u64,
    available_override: Option<u64>,
    fault: &dyn Fn(PutStep) -> std::io::Result<()>,
) -> Result<ObjectHash, PutError> {
    let sha256 = sha256_hex(bytes);
    let reservation = pins::Pins::for_project(project)?.pin(&sha256);
    let path = object_path(project, &sha256).map_err(std::io::Error::other)?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    // Reuse only verified bytes. Rewriting a resource already pinned by another Run needlessly requires room and
    // a writable mount even when the database's open descriptors still work. Damaged or unreadable objects repair
    // through the usual staged write.
    let already_held = holds(&path, &sha256).unwrap_or(false);
    if !already_held {
        space::preflight_with(
            &project.join(".hoh"),
            Some(bytes.len() as u64),
            min_free_bytes,
            available_override,
        )?;
        state_dir(project)?;
        std::fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
        place_with_fault(project, &path, &sha256, bytes, fault)?;
    } else {
        state_dir(project)?;
    }
    let top = project.join(".hoh");
    let mut at = Some(dir);
    while let Some(d) = at {
        fault(PutStep::SyncDir)?;
        std::fs::File::open(d)
            .and_then(|f| f.sync_all())
            .map_err(|e| io_at(d, e))?;
        at = if d == top { None } else { d.parent() };
    }
    Ok(ObjectHash::reserved(
        sha256,
        reservation,
        !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok(),
    ))
}

/// Public segments are sealed before their ArtifactRef is committed (CR-028): preflight, fsync, rename, directory fsync.
#[allow(dead_code)]
pub(crate) fn put_public_checked(
    project: &Path,
    bytes: &[u8],
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<ObjectHash, PutError> {
    put_public_with_fault(project, bytes, min_free_bytes, available_override, &|_| {
        Ok(())
    })
}

/// Like [`put_public_checked`], with a CR-006 per-step fault hook (no-op in product).
pub(crate) fn put_public_with_fault(
    project: &Path,
    bytes: &[u8],
    min_free_bytes: u64,
    available_override: Option<u64>,
    fault: &dyn Fn(PutStep) -> std::io::Result<()>,
) -> Result<ObjectHash, PutError> {
    use std::io::Write as _;
    use std::sync::atomic::Ordering;
    let sha256 = sha256_hex(bytes);
    let reservation = pins::Pins::for_project(project)?.pin(&sha256);
    let path = object_path(project, &sha256).map_err(std::io::Error::other)?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no object directory"))?;
    let already_held = holds(&path, &sha256).unwrap_or(false);
    if !already_held {
        space::preflight_with(
            &project.join(".hoh"),
            Some(bytes.len() as u64),
            min_free_bytes,
            available_override,
        )?;
        state_dir(project)?;
        std::fs::create_dir_all(dir)?;
        let staged = dir.join(format!(
            ".public-{}-{}-{}",
            sha256,
            std::process::id(),
            STAGED.fetch_add(1, Ordering::Relaxed)
        ));
        let _stage_pin = stage_pin(project, &staged)?;
        let mut file = std::fs::File::create_new(&staged)?;
        let sealed = (|| {
            fault(PutStep::WriteTemp)?;
            file.write_all(bytes)?;
            fault(PutStep::FsyncTemp)?;
            file.sync_all()?;
            fault(PutStep::Publish)?;
            std::fs::rename(&staged, &path)
        })();
        drop(file);
        // This exact path was created above. No other temporary object is removed.
        if sealed.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        sealed?;
    } else {
        state_dir(project)?;
    }
    let top = project.join(".hoh");
    let mut at = Some(dir);
    while let Some(d) = at {
        fault(PutStep::SyncDir)?;
        std::fs::File::open(d)?.sync_all()?;
        at = if d == top { None } else { d.parent() };
    }
    Ok(ObjectHash::reserved(
        sha256,
        reservation,
        !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok(),
    ))
}

fn io_at(path: &Path, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// The project's `.hoh/`, made with its `.gitignore` before an object goes under it (docs/adr/ADR-027.md decision 3).
fn state_dir(project: &Path) -> std::io::Result<()> {
    let top = project.join(".hoh");
    // Object writes depend on access, not on best-effort legacy mode hardening (diagnosed at host startup).
    crate::state_dir::ensure(&top)
        .map(|_| ())
        .map_err(|e| io_at(&top, e))
}

/// [`put`] with `sync_dir` syncing a directory: the object's own directory once its link is made (or found), then
/// each parent up to `.hoh`, whose entries name the directories a first object made.
#[cfg(test)]
fn put_with(
    project: &Path,
    bytes: &[u8],
    sync_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<String> {
    let sha256 = sha256_hex(bytes);
    let path = object_path(project, &sha256).map_err(std::io::Error::other)?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    let already_held = holds(&path, &sha256).unwrap_or(false);
    if !already_held {
        space::preflight_with(
            &project.join(".hoh"),
            Some(bytes.len() as u64),
            space::DEFAULT_MIN_FREE_BYTES,
            None,
        )
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        state_dir(project)?;
        std::fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
        place_with_fault(project, &path, &sha256, bytes, &|_| Ok(()))?;
    } else {
        state_dir(project)?;
    }
    let top = project.join(".hoh");
    let mut at = Some(dir);
    while let Some(d) = at {
        sync_dir(d).map_err(|e| io_at(d, e))?;
        at = if d == top { None } else { d.parent() };
    }
    Ok(sha256)
}

/// Publish only a whole, synced object; remove only this call's staged file, including on write failure.
fn place_with_fault(
    project: &Path,
    path: &Path,
    sha256: &str,
    bytes: &[u8],
    fault: &dyn Fn(PutStep) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::Ordering;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    let mut tries = 0;
    let (staged, mut file, _stage_pin) = loop {
        let staged = dir.join(format!(
            ".{sha256}.{}.{}",
            std::process::id(),
            STAGED.fetch_add(1, Ordering::Relaxed)
        ));
        let stage_pin = stage_pin(project, &staged)?;
        match std::fs::File::create_new(&staged) {
            Ok(file) => break (staged, file, stage_pin),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 1_000 => tries += 1,
            Err(e) => return Err(io_at(&staged, e)),
        }
    };
    let placed = (|| -> std::io::Result<()> {
        let at = |e: std::io::Error| io_at(&staged, e);
        fault(PutStep::WriteTemp).map_err(at)?;
        file.write_all(bytes).map_err(at)?;
        fault(PutStep::FsyncTemp).map_err(at)?;
        file.sync_all().map_err(at)?;
        fault(PutStep::Publish).map_err(|e| io_at(path, e))?;
        match std::fs::hard_link(&staged, path) {
            Ok(()) => Ok(()),
            // Made by another write of the same bytes: taken if its bytes match its name. Damaged: its name says
            // what it must hold, so this write's own staged copy (whole and synced) is renamed over it, then read
            // back.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !holds(path, sha256).unwrap_or(false) {
                    std::fs::rename(&staged, path).map_err(|e| io_at(path, e))?;
                    if !holds(path, sha256).map_err(std::io::Error::other)? {
                        return Err(std::io::Error::other(format!(
                            "{}: its bytes no longer match its name",
                            path.display()
                        )));
                    }
                }
                Ok(())
            }
            Err(e) => Err(io_at(path, e)),
        }
    })();
    drop(file);
    let _ = std::fs::remove_file(&staged);
    placed
}

/// Keeps the file `file` as an object, hashed in pieces (a raw log is not bounded), and returns its sha256 and size:
/// hashes first and reuses an already-held verified object without preflight or staging; otherwise preflights free
/// space using the hashed size, copies to a staged file under `.hoh/objects/staging`, syncs, then links to its place
/// as [`put`] does.
pub fn put_file(project: &Path, file: &Path) -> Result<(ObjectHash, u64), String> {
    put_file_checked(project, file, space::DEFAULT_MIN_FREE_BYTES, None).map_err(|e| e.to_string())
}

/// Preflighted [`put_file`] with explicit `min_free_bytes` and optional test-only `available_override`.
/// Hashes `file` first and skips preflight and staging when the object is already held and verified.
pub fn put_file_checked(
    project: &Path,
    file: &Path,
    min_free_bytes: u64,
    available_override: Option<u64>,
) -> Result<(ObjectHash, u64), PutError> {
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::Ordering;
    let (initial_sha, initial_size, initial_text) =
        inspect::inspect(&mut open_regular(file).map_err(std::io::Error::other)?)?;
    let pins = pins::Pins::for_project(project)?;
    let initial_reservation = pins.pin(&initial_sha);
    let initial_path = object_path(project, &initial_sha).map_err(std::io::Error::other)?;
    let initial_dir = initial_path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    if holds(&initial_path, &initial_sha).unwrap_or(false) {
        state_dir(project)?;
        let top = project.join(".hoh");
        let mut at = Some(initial_dir);
        while let Some(d) = at {
            std::fs::File::open(d)
                .and_then(|f| f.sync_all())
                .map_err(|e| io_at(d, e))?;
            at = if d == top { None } else { d.parent() };
        }
        return Ok((
            ObjectHash::reserved(initial_sha, initial_reservation, initial_text),
            initial_size,
        ));
    }
    space::preflight_with(
        &project.join(".hoh"),
        Some(initial_size),
        min_free_bytes,
        available_override,
    )?;
    let staging = project.join(".hoh/objects/staging");
    state_dir(project)?;
    std::fs::create_dir_all(&staging).map_err(|e| io_at(&staging, e))?;
    let mut tries = 0;
    let (staged, mut out, _stage_pin) = loop {
        let staged = staging.join(format!(
            ".{}.{}",
            std::process::id(),
            STAGED.fetch_add(1, Ordering::Relaxed)
        ));
        let stage_pin = stage_pin(project, &staged)?;
        match std::fs::File::create_new(&staged) {
            Ok(out) => break (staged, out, stage_pin),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 1_000 => tries += 1,
            Err(e) => return Err(io_at(&staged, e).into()),
        }
    };
    let copied = (|| -> Result<(ObjectHash, u64), PutError> {
        let at = |e: std::io::Error| io_at(file, e);
        let mut input = open_regular(file).map_err(std::io::Error::other)?;
        let mut digest = Sha256::new();
        let mut classification = inspect::Text::default();
        let mut size = 0u64;
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let n = input.read(&mut buffer).map_err(at)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
            classification.update(&buffer[..n]);
            out.write_all(&buffer[..n]).map_err(|e| io_at(&staged, e))?;
            size += n as u64;
        }
        out.sync_all().map_err(|e| io_at(&staged, e))?;
        let sha: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let reservation = pins.pin(&sha);
        let path = object_path(project, &sha).map_err(std::io::Error::other)?;
        let dir = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no directory"))?;
        std::fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
        match std::fs::hard_link(&staged, &path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !holds(&path, &sha).unwrap_or(false) {
                    std::fs::rename(&staged, &path).map_err(|e| io_at(&path, e))?;
                    if !holds(&path, &sha).map_err(std::io::Error::other)? {
                        return Err(std::io::Error::other(format!(
                            "{}: its bytes no longer match its name",
                            path.display()
                        ))
                        .into());
                    }
                }
            }
            Err(e) => return Err(io_at(&path, e).into()),
        }
        let top = project.join(".hoh");
        let mut at = Some(dir);
        while let Some(d) = at {
            std::fs::File::open(d)
                .and_then(|f| f.sync_all())
                .map_err(|e| io_at(d, e))?;
            at = if d == top { None } else { d.parent() };
        }
        Ok((
            ObjectHash::reserved(sha, reservation, classification.is_text()),
            size,
        ))
    })();
    drop(out);
    let _ = std::fs::remove_file(&staged);
    copied
}

/// The sha256 of the regular file `file` and its size, read in fixed-size pieces (M2T09R-02: a raw log is not bounded,
/// so it is never read whole to be checked). Anything else is refused without being read: it is opened without blocking
/// and kept only if it is a regular file, since a FIFO blocks its reader until someone writes and a device may never end
/// (M2T10R-04).
pub fn hash_file(file: &Path) -> Result<(String, u64), String> {
    let (sha, size, _) = inspect::inspect(&mut open_regular(file)?)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok((sha, size))
}

/// Verify a completed raw log in place when canonical publication failed. This reserves its digest and classifies
/// the whole file without writing bytes, but deliberately grants no proof that a canonical object was recreated.
pub fn reserve_in_place(project: &Path, file: &Path) -> Result<(ObjectHash, u64), String> {
    use std::os::unix::fs::MetadataExt;
    let at = |error: std::io::Error| format!("{}: {error}", file.display());
    let relative = file
        .strip_prefix(project)
        .map_err(|e| e.to_string())?
        .to_str()
        .ok_or_else(|| "raw log path is not UTF-8".to_owned())?;
    let mut input = open_relative(project, relative).map_err(at)?;
    let identity = |m: &std::fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    let before = identity(&input.metadata().map_err(at)?);
    let (sha, bytes, text) = inspect::inspect(&mut input).map_err(at)?;
    let reservation = pins::Pins::for_project(project).map_err(at)?.pin(&sha);
    if bytes != before.2 || identity(&input.metadata().map_err(at)?) != before {
        return Err(format!(
            "{}: raw log changed during publication",
            file.display()
        ));
    }
    Ok((ObjectHash::in_place(sha, reservation, text), bytes))
}

/// The regular file `file`, opened without blocking; anything else refused without being read (M2T10R-04, -203).
pub fn open_regular(file: &Path) -> Result<std::fs::File, String> {
    use rustix::fs::{Mode, OFlags};
    let at = |e: std::io::Error| format!("{}: {e}", file.display());
    let fd = rustix::fs::open(
        file,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| at(e.into()))?;
    let input = std::fs::File::from(fd);
    if !input.metadata().map_err(at)?.file_type().is_file() {
        return Err(format!("{}: not a regular file", file.display()));
    }
    Ok(input)
}

/// The bytes of the regular file `file`, read whole; anything else is refused at once, never read (M2T10R-203).
pub fn read_regular(file: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    open_regular(file)?
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(bytes)
}

/// Whether the project's object `sha256` is there and still holds its bytes.
pub fn present(project: &Path, sha256: &str) -> bool {
    let Ok(pins) = pins::Pins::for_project(project) else {
        return false;
    };
    let _pin = pins.pin(sha256);
    object_path(project, sha256).is_ok_and(|p| holds(&p, sha256).unwrap_or(false))
}

/// Whether the file at `path` holds bytes whose sha256 is `sha256`, read in pieces.
fn holds(path: &Path, sha256: &str) -> Result<bool, String> {
    Ok(hash_file(path)?.0 == sha256)
}

/// The object named `sha256`, if its bytes still match its name.
pub fn get(project: &Path, sha256: &str) -> Result<Vec<u8>, String> {
    let _pin = pins::Pins::for_project(project)
        .map_err(|e| e.to_string())?
        .pin(sha256);
    let path = object_path(project, sha256)?;
    // A regular file opened without blocking, as every object read (M2T10R-301).
    let bytes = read_regular(&path)?;
    if sha256_hex(&bytes) != sha256 {
        return Err(format!(
            "{}: its bytes no longer match its name",
            path.display()
        ));
    }
    Ok(bytes)
}

/// Repacks the prompt whose manifest is the object `manifest_sha256` in the project at `project`, from its objects only
/// and under this binary's resource bundle version (docs/adr/ADR-026.md decision 7): a damaged object fails it.
pub fn repack(project: &Path, manifest_sha256: &str) -> Result<crate::context::Packed, String> {
    let manifest = get(project, manifest_sha256)?;
    crate::context::repack(&manifest, &resource_bundle_version(), &|sha| {
        get(project, sha)
    })
}

/// The project-relative path of the object named `sha256` (what `artifacts` rows and references name).
pub fn relative_path(sha256: &str) -> String {
    format!(
        ".hoh/objects/sha256/{}/{sha256}",
        &sha256[..2.min(sha256.len())]
    )
}

/// `<crate version>+<digest of every resource>`: the same binary gives the same version, and a binary whose
/// resources differ in any byte gives another.
pub fn resource_bundle_version() -> String {
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        digest_of(&with_format(&RESOURCES, crate::context::FORMAT))
    )
}

/// The resources and the packing format, which the digest covers as one more line.
pub(crate) fn with_format<'a>(
    resources: &[(&'a str, &'a str)],
    format: &'a str,
) -> Vec<(&'a str, &'a str)> {
    let mut all = resources.to_vec();
    all.push(("context::FORMAT", format));
    all
}

/// The sha256 of the resources' `<path> <sha256>` lines, sorted by path.
pub(crate) fn digest_of(resources: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = resources
        .iter()
        .map(|(path, text)| format!("{path} {}\n", sha256_hex(text.as_bytes())))
        .collect();
    lines.sort();
    sha256_hex(lines.concat().as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests;

fn stage_pin(project: &Path, path: &Path) -> std::io::Result<pins::Pin> {
    let relative = path
        .strip_prefix(project)
        .map_err(std::io::Error::other)?
        .to_string_lossy();
    Ok(pins::Pins::for_project(project)?.pin(&format!("staged:{relative}")))
}
