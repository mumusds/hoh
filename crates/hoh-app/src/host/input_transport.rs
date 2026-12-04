//! How a user input's text reaches its adapter (REQ-015 AC-015-03; CR-028 §4 "adapter 帧预算", §5's STORAGE_LOW_SPACE).
//!
//! A text goes inline only when `hoh_agents::input_budget` says so on the bytes it is actually encoded to; anything
//! else is written once, atomically, to a file in the attempt's readable root (`<project>/.hoh/attempts/<attempt_id>/
//! inputs/<input_id>.txt`, the inventory's Q5 default) and the adapter is sent the short reference in its place (path,
//! bytes, sha256). Before the file is written the store's low-space preflight runs (M4-T03's
//! [`hoh_core::persistence::Store::defer_input_if_low_space`]): on low space the input stays QUEUED with its
//! `STORAGE_LOW_SPACE` diagnostic and nothing is written. The file is read back and its digest checked right after it
//! is written and again right before the reference is sent: a file that cannot be read, or whose bytes are not the
//! text's, refuses the send explicitly (the chain rejects the input; nothing is truncated).
//!
//! This is the transport of the one M3 delivery chain (the host's `inputs` loop and the runner's prompt packing); it
//! is not a second delivery loop, and APPLIED keeps its M3 meaning.

use hoh_agents::input_budget::{self, Plan, ReferenceError};
use hoh_core::layout::{attempt_logs, component};
use hoh_core::persistence::{PersistError, Store};
use std::path::{Path, PathBuf};

/// How the text was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sent {
    /// In the adapter's frame, as itself.
    Inline,
    /// To a file in the attempt's readable root; `reference` is what the adapter is told instead.
    File {
        reference: String,
        path: PathBuf,
        bytes: u64,
        sha256: String,
    },
    /// The store's low-space preflight deferred it: the input stays QUEUED with its diagnostic, nothing was written.
    Deferred,
}

/// Why the text was not sent. Never silent: the chain rejects the input or refuses the attempt with this.
#[derive(Debug)]
pub(crate) enum Refused {
    /// The store's preflight did not answer (DB_BUSY, DB_FULL...): nothing was decided, the delivery is retried.
    Store(PersistError),
    /// The file could not be written.
    Write {
        path: PathBuf,
        error: std::io::Error,
    },
    /// The file cannot be read back.
    Unreadable {
        path: PathBuf,
        error: std::io::Error,
    },
    /// The file's bytes are not the text's.
    Digest {
        path: PathBuf,
        expected: String,
        seen: String,
    },
    /// The reference for the file cannot be made.
    Reference(ReferenceError),
}

impl Refused {
    /// The input's rejection reason (an `input.rejected` payload `reason`): the two the AC names are codes, the
    /// others name the step that failed.
    pub(crate) fn reason(&self) -> String {
        match self {
            Refused::Store(_) => "INPUT_FILE_PREFLIGHT_FAILED".to_owned(),
            Refused::Write { .. } => "INPUT_FILE_UNWRITABLE".to_owned(),
            Refused::Unreadable { .. } => "INPUT_FILE_UNREADABLE".to_owned(),
            Refused::Digest { .. } => "INPUT_FILE_DIGEST_MISMATCH".to_owned(),
            Refused::Reference(_) => "INPUT_FILE_REFERENCE_IMPOSSIBLE".to_owned(),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Store(e) => write!(f, "the low-space preflight failed: {e}"),
            Refused::Write { path, error } => write!(f, "{}: {error}", path.display()),
            Refused::Unreadable { path, error } => write!(f, "{}: {error}", path.display()),
            Refused::Digest {
                path,
                expected,
                seen,
            } => write!(f, "{}: sha256 {seen}, expected {expected}", path.display()),
            Refused::Reference(e) => write!(f, "{e:?}"),
        }
    }
}

/// The file written for one input: where, how large, its digest, and what the agent is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub reference: String,
}

/// The text's file in the attempt's readable root, whatever its state on disk.
pub(crate) fn file_path(project: &Path, attempt_id: &str, input_id: &str) -> PathBuf {
    inputs_dir(project, attempt_id).join(format!("{}.txt", component(input_id)))
}

fn inputs_dir(project: &Path, attempt_id: &str) -> PathBuf {
    attempt_logs(project, attempt_id).join("inputs")
}

/// The plan for `text` on `agent` (an agent's name as the store records it): inline or file, on the encoded bytes.
/// An agent that is not a registered adapter is sent a file: the reference always fits inline.
pub(crate) fn plan(agent: Option<&str>, text: &str) -> Plan {
    match agent.and_then(hoh_core::config::Agent::named) {
        Some(agent) => input_budget::plan(agent, text),
        None => Plan::File,
    }
}

/// Whether `text` needs a file at all.
pub(crate) fn needs_file(agent: Option<&str>, text: &str) -> bool {
    plan(agent, text) == Plan::File
}

/// Write `text` to its file under `project`'s attempt `attempt_id`, atomically: a temporary file in the inputs
/// directory, written and fsynced, renamed over the final name, the directory fsynced; a reader never sees a torn
/// or partial file, and a retry of the same input rewrites the same bytes. The file is then read back and its digest
/// checked. Blocking.
pub(crate) fn materialise(
    project: &Path,
    attempt_id: &str,
    input_id: &str,
    text: &str,
) -> Result<InputFile, Refused> {
    let dir = inputs_dir(project, attempt_id);
    std::fs::create_dir_all(&dir).map_err(|error| Refused::Write {
        path: dir.clone(),
        error,
    })?;
    let path = file_path(project, attempt_id, input_id);
    let temporary = dir.join(format!(
        ".{}.{}.{}.tmp",
        component(input_id),
        std::process::id(),
        random()
    ));
    let written = write_whole(&temporary, text.as_bytes()).and_then(|()| {
        std::fs::rename(&temporary, &path)
            .map_err(|error| Refused::Write {
                path: path.clone(),
                error,
            })
            .and_then(|()| sync_dir(&dir, &path))
    });
    if let Err(refused) = written {
        // Only the temporary file this call made, by its exact path.
        let _ = std::fs::remove_file(&temporary);
        return Err(refused);
    }
    let file = InputFile {
        path: path.clone(),
        bytes: text.len() as u64,
        sha256: hoh_core::specindex::digest(text.as_bytes()),
        reference: String::new(),
    };
    let file = match reference(&file) {
        Ok(reference) => InputFile { reference, ..file },
        Err(e) => return Err(Refused::Reference(e)),
    };
    verify(&file)?;
    Ok(file)
}

/// The reference the adapter is told in place of `file`'s text (`input_budget::reference`: at most 16 KiB).
fn reference(file: &InputFile) -> Result<String, ReferenceError> {
    input_budget::reference(&file.path.to_string_lossy(), file.bytes, &file.sha256)
}

/// Read `file` back and check its bytes against its digest: the send's last check.
pub(crate) fn verify(file: &InputFile) -> Result<(), Refused> {
    let bytes = std::fs::read(&file.path).map_err(|error| Refused::Unreadable {
        path: file.path.clone(),
        error,
    })?;
    let seen = hoh_core::specindex::digest(&bytes);
    if seen != file.sha256 || bytes.len() as u64 != file.bytes {
        return Err(Refused::Digest {
            path: file.path.clone(),
            expected: file.sha256.clone(),
            seen,
        });
    }
    Ok(())
}

fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), Refused> {
    use std::io::Write as _;
    let refused = |error: std::io::Error| Refused::Write {
        path: path.to_path_buf(),
        error,
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(refused)?;
    file.write_all(bytes).map_err(refused)?;
    file.sync_all().map_err(refused)?;
    Ok(())
}

fn sync_dir(dir: &Path, path: &Path) -> Result<(), Refused> {
    let opened = std::fs::File::open(dir).and_then(|d| d.sync_all());
    opened.map_err(|error| Refused::Write {
        path: path.to_path_buf(),
        error,
    })
}

/// A name no other temporary file of this input has (the pid alone would repeat after a restart).
fn random() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
    (nanos ^ (u64::from(std::process::id()) << 32)) | 1
}

/// How `text` of input `input_id` is sent to `agent` from attempt `attempt_id` of `project`: inline, to a file (the
/// store's low-space preflight first), or deferred by that preflight.
pub(crate) async fn send(
    store: &Store,
    project: &Path,
    attempt_id: &str,
    agent: Option<&str>,
    input_id: &str,
    text: &str,
) -> Result<Sent, Refused> {
    if !needs_file(agent, text) {
        return Ok(Sent::Inline);
    }
    let deferred = store
        .defer_input_if_low_space(input_id, Some(text.len() as u64))
        .await
        .map_err(Refused::Store)?;
    if deferred {
        return Ok(Sent::Deferred);
    }
    let (project, attempt, input, text) = (
        project.to_path_buf(),
        attempt_id.to_owned(),
        input_id.to_owned(),
        text.to_owned(),
    );
    let file = super::begun::spawn_blocking(move || materialise(&project, &attempt, &input, &text))
        .await
        .map_err(|e| Refused::Store(PersistError::Storage(format!("its input file: {e}"))))??;
    Ok(Sent::File {
        reference: file.reference,
        path: file.path,
        bytes: file.bytes,
        sha256: file.sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoh_core::config::Agent;

    const KIB: usize = 1 << 10;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hoh-input-transport-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_text_is_written_atomically_read_back_and_referenced() {
        let project = temp("written");
        let text = "甲\n\"乙\"\\\u{0}".repeat(KIB);
        let file = materialise(&project, "a/1%2", "i-1", &text).unwrap();
        assert_eq!(
            file.path,
            project
                .join(".hoh/attempts")
                .join("a%2F1%252")
                .join("inputs")
                .join("i-1.txt")
        );
        assert_eq!(file.bytes, text.len() as u64);
        assert_eq!(file.sha256, hoh_core::specindex::digest(text.as_bytes()));
        let read = std::fs::read(&file.path).unwrap();
        assert_eq!(read, text.as_bytes());
        assert!(file.reference.contains(&file.path.display().to_string()));
        assert!(file.reference.contains(&format!("字节数：{}", text.len())));
        assert!(file.reference.contains(&file.sha256));
        assert!(file.reference.contains("读取该文件"));
        for agent in [Agent::Codex, Agent::Claude, Agent::Pi] {
            assert_eq!(input_budget::plan(agent, &file.reference), Plan::Inline);
        }
        // No temporary file is left behind.
        let left: Vec<_> = std::fs::read_dir(file.path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["i-1.txt"]);
        // The same input again: the same bytes, still one file.
        let again = materialise(&project, "a/1%2", "i-1", &text).unwrap();
        assert_eq!(again, file);
        // Another input of the same attempt, and the same input of another attempt: their own files.
        let other = materialise(&project, "a/1%2", "i-2", "hello").unwrap();
        assert_ne!(other.path, file.path);
        let elsewhere = materialise(&project, "a-2", "i-1", &text).unwrap();
        assert!(
            elsewhere
                .path
                .starts_with(project.join(".hoh/attempts/a-2/inputs"))
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn an_unreadable_file_or_another_digest_is_refused_by_name() {
        let project = temp("refused");
        let file = materialise(&project, "a", "i", "the text").unwrap();
        assert!(verify(&file).is_ok());
        // One byte changed: the digest differs.
        std::fs::write(&file.path, "the texT").unwrap();
        let refused = verify(&file).unwrap_err();
        assert!(matches!(refused, Refused::Digest { .. }), "{refused:?}");
        assert_eq!(refused.reason(), "INPUT_FILE_DIGEST_MISMATCH");
        // Unreadable (this test runs as a non-root user): the read fails.
        std::fs::write(&file.path, "the text").unwrap();
        let mut permissions = std::fs::metadata(&file.path).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(0o000);
        std::fs::set_permissions(&file.path, permissions).unwrap();
        let refused = verify(&file).unwrap_err();
        let uid = {
            use std::os::unix::fs::MetadataExt as _;
            std::fs::metadata(&file.path).unwrap().uid()
        };
        if uid == 0 {
            eprintln!("root reads anything: the unreadable case is not exercised");
        } else {
            assert!(matches!(refused, Refused::Unreadable { .. }), "{refused:?}");
            assert_eq!(refused.reason(), "INPUT_FILE_UNREADABLE");
        }
        // A missing file is unreadable too.
        std::fs::remove_file(&file.path).unwrap();
        assert!(matches!(verify(&file), Err(Refused::Unreadable { .. })));
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_file_in_the_way_of_the_write_is_refused_and_leaves_no_temporary_file() {
        let project = temp("in_the_way");
        let path = file_path(&project, "a", "i");
        std::fs::create_dir_all(&path).unwrap();
        let refused = materialise(&project, "a", "i", "x").unwrap_err();
        assert!(matches!(refused, Refused::Write { .. }), "{refused:?}");
        assert_eq!(refused.reason(), "INPUT_FILE_UNWRITABLE");
        let left: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["i.txt"], "the temporary file was removed");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn the_plan_is_the_budget_plans_and_an_unknown_agent_gets_a_file() {
        assert_eq!(plan(Some("claude"), &"a".repeat(256 * KIB)), Plan::Inline);
        assert_eq!(plan(Some("claude"), &"a".repeat(256 * KIB + 1)), Plan::File);
        assert_eq!(plan(Some("codex"), &"\0".repeat(256 * KIB)), Plan::File);
        assert_eq!(plan(Some("pi"), &"a".repeat(1 << 20)), Plan::File);
        assert_eq!(plan(None, "short"), Plan::File);
        assert_eq!(plan(Some("nobody"), "short"), Plan::File);
        assert!(needs_file(Some("nobody"), "short"));
        assert!(!needs_file(Some("pi"), "short"));
    }
}
