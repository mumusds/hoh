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

/// The line a prompt carries reserved input `input` in (as the store reserved it, or as the runner's `carry_inputs`
/// replaced its text): an item of its task layer's scope, the input's JSON after a fixed label. The product's packer
/// renders exactly this; the line is then encoded once more in the adapter's frame.
pub fn prompt_line(input: &serde_json::Value) -> String {
    format!("运行中输入（ASK 只回答，不改任务）：{input}")
}

/// The plan for reserved input `input` (its `text`) that a prompt carries, on `agent`: inline only when the text's own
/// [`plan`] is and so is its line's, the adapter's frame of a prompt that is only its [`prompt_line`] within
/// [`input_budget::INLINE_FRAME_LIMIT`]: the line holds the text inside the input's JSON, which the adapter encodes
/// once more, so a quote or a backslash costs four bytes there, not two (T07S5H-200). Whether the packed prompt then
/// fits its run's context budget is the packer's answer: the runner carries its texts as files when it refuses.
pub(crate) fn prompt_plan(agent: Option<&str>, input: &serde_json::Value) -> Plan {
    let text = input["text"].as_str().unwrap_or_default();
    match agent.and_then(hoh_core::config::Agent::named) {
        Some(named)
            if input_budget::plan(named, text) == Plan::Inline
                && input_budget::frame_bytes(named, &prompt_line(input))
                    <= input_budget::INLINE_FRAME_LIMIT =>
        {
            Plan::Inline
        }
        _ => Plan::File,
    }
}

/// The file `text` of input `input_id` has under attempt `attempt_id` of `project` once written, and its reference:
/// known before anything is written.
fn planned_file(
    project: &Path,
    attempt_id: &str,
    input_id: &str,
    text: &str,
) -> Result<InputFile, Refused> {
    let file = InputFile {
        path: file_path(project, attempt_id, input_id),
        bytes: text.len() as u64,
        sha256: hoh_core::specindex::digest(text.as_bytes()),
        reference: String::new(),
    };
    match reference(&file) {
        Ok(reference) => Ok(InputFile { reference, ..file }),
        Err(e) => Err(Refused::Reference(e)),
    }
}

/// Reserved input `input` as a prompt carries it once its text is in `file`: the reference in the text's place, and
/// the file.
pub(crate) fn carried_as_file(input: &serde_json::Value, file: &InputFile) -> serde_json::Value {
    serde_json::json!({
        "input_id": input["input_id"],
        "kind": input["kind"],
        "text": file.reference,
        "file": {"path": file.path, "bytes": file.bytes, "sha256": file.sha256},
    })
}

/// Whether reserved input `input` of attempt `attempt_id` makes a shorter prompt line as a file than inline (nothing
/// is written to tell).
pub(crate) fn shorter_as_file(project: &Path, attempt_id: &str, input: &serde_json::Value) -> bool {
    let (Some(input_id), Some(text)) = (input["input_id"].as_str(), input["text"].as_str()) else {
        return false;
    };
    planned_file(project, attempt_id, input_id, text).is_ok_and(|file| {
        prompt_line(&carried_as_file(input, &file)).len() < prompt_line(input).len()
    })
}

/// Write `text` to its file under `project`'s attempt `attempt_id`, atomically: a temporary file in the inputs
/// directory, written and fsynced, renamed over the final name, then that directory and each parent up to `.hoh`
/// fsynced; a reader never sees a torn or partial file, and a retry of the same input rewrites the same bytes. The
/// file is then read back and its digest checked. Blocking.
pub(crate) fn materialise(
    project: &Path,
    attempt_id: &str,
    input_id: &str,
    text: &str,
) -> Result<InputFile, Refused> {
    materialise_with(project, attempt_id, input_id, text, &|dir| {
        std::fs::File::open(dir)?.sync_all()
    })
}

/// [`materialise`] with `sync_dir` as the fsync of a directory (a unit test records which are synced; the product's
/// is the real one).
fn materialise_with(
    project: &Path,
    attempt_id: &str,
    input_id: &str,
    text: &str,
    sync_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<InputFile, Refused> {
    let dir = inputs_dir(project, attempt_id);
    std::fs::create_dir_all(&dir).map_err(|error| Refused::Write {
        path: dir.clone(),
        error,
    })?;
    let path = file_path(project, attempt_id, input_id);
    let temporary = dir.join(temporary_name(input_id));
    // A create that fails made nothing: no name of this call is removed (T07S5H-203).
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| Refused::Write {
            path: temporary.clone(),
            error,
        })?;
    let written = write_whole(file, &temporary, text.as_bytes()).and_then(|()| {
        std::fs::rename(&temporary, &path).map_err(|error| Refused::Write {
            path: path.clone(),
            error,
        })
    });
    if let Err(refused) = written {
        // Only the temporary file this call created above, by its exact path.
        let _ = std::fs::remove_file(&temporary);
        return Err(refused);
    }
    // The new name's directory, then each parent up to .hoh, as an object's (objects.rs): a crash keeps the entries
    // made for it, the inputs directory included (T07S5H-201).
    let top = project.join(".hoh");
    let mut at = Some(dir.as_path());
    while let Some(d) = at.filter(|d| d.starts_with(&top)) {
        sync_dir(d).map_err(|error| Refused::Write {
            path: path.clone(),
            error,
        })?;
        at = if d == top { None } else { d.parent() };
    }
    let file = planned_file(project, attempt_id, input_id, text)?;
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

/// Writes `bytes` to `file`, just created at `path`, and fsyncs it.
fn write_whole(mut file: std::fs::File, path: &Path, bytes: &[u8]) -> Result<(), Refused> {
    use std::io::Write as _;
    let refused = |error: std::io::Error| Refused::Write {
        path: path.to_path_buf(),
        error,
    };
    file.write_all(bytes).map_err(refused)?;
    file.sync_all().map_err(refused)?;
    Ok(())
}

/// The name of a new temporary file of `input_id` in its inputs directory.
fn temporary_name(input_id: &str) -> String {
    #[cfg(test)]
    if let Some(name) = tests::NEXT_TEMPORARY.with(|next| next.borrow_mut().take()) {
        return name;
    }
    // The process's own counter: no two calls of this process share a name, whatever the clock (T07S5H-203). A name
    // a crashed process with the same pid left makes the create fail, and the next try takes the next number.
    static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        ".{}.{}.{}.tmp",
        component(input_id),
        std::process::id(),
        TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// How `text` of input `input_id` is sent by `plan` ([`plan`] for a steer, [`prompt_plan`] for a prompt) from attempt
/// `attempt_id` of `project`: inline, to a file (the store's low-space preflight first), or deferred by that
/// preflight.
pub(crate) async fn send(
    store: &Store,
    project: &Path,
    attempt_id: &str,
    plan: Plan,
    input_id: &str,
    text: &str,
) -> Result<Sent, Refused> {
    if plan == Plan::Inline {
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

    thread_local! {
        /// The name the next temporary file of this thread is given (a collision on purpose), once.
        pub(super) static NEXT_TEMPORARY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }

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
    fn the_file_and_every_directory_up_to_hoh_are_synced_after_the_rename() {
        // T07S5H-201: a crash after the write must not lose a directory entry made for it (the new inputs/ directory
        // and its parents), as objects.rs syncs every directory up to .hoh.
        let project = temp("synced");
        let synced = std::sync::Mutex::new(Vec::new());
        let file = materialise_with(&project, "a/1", "i", "the text", &|dir| {
            synced.lock().unwrap().push(dir.to_path_buf());
            std::fs::File::open(dir)?.sync_all()
        })
        .unwrap();
        assert!(file.path.is_file());
        let attempt = project.join(".hoh/attempts").join(component("a/1"));
        assert_eq!(
            synced.into_inner().unwrap(),
            [
                attempt.join("inputs"),
                attempt.clone(),
                project.join(".hoh/attempts"),
                project.join(".hoh"),
            ],
            "the inputs directory, then each parent up to .hoh"
        );
        // A directory sync that fails refuses the write, and the file's temporary name is gone.
        let refused = materialise_with(&project, "a/1", "j", "x", &|_| {
            Err(std::io::Error::other("injected"))
        })
        .unwrap_err();
        assert!(matches!(refused, Refused::Write { .. }), "{refused:?}");
        let left: Vec<String> = std::fs::read_dir(attempt.join("inputs"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_create_that_finds_its_name_taken_removes_nothing_and_names_never_repeat() {
        // T07S5H-203: a temporary name another writer holds is not this call's to remove.
        let project = temp("taken");
        let dir = inputs_dir(&project, "a");
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = dir.join(".i.theirs.tmp");
        std::fs::write(&theirs, "the other writer's bytes").unwrap();
        NEXT_TEMPORARY.with(|next| *next.borrow_mut() = Some(".i.theirs.tmp".to_owned()));
        let refused = materialise(&project, "a", "i", "mine").unwrap_err();
        assert!(matches!(refused, Refused::Write { .. }), "{refused:?}");
        assert_eq!(
            std::fs::read_to_string(&theirs).unwrap(),
            "the other writer's bytes",
            "the other writer's temporary file is left as it is"
        );
        assert!(!file_path(&project, "a", "i").exists());
        // The next try has its own name and succeeds.
        let file = materialise(&project, "a", "i", "mine").unwrap();
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), "mine");
        // Names of one input from many threads at once never repeat (a counter, not the clock).
        let names: Vec<String> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| (0..2000).map(|_| temporary_name("i")).collect::<Vec<_>>()))
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap())
                .collect()
        });
        let distinct: std::collections::BTreeSet<&String> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "a temporary name repeated");
        let _ = std::fs::remove_dir_all(&project);
    }

    fn reserved(text: &str) -> serde_json::Value {
        serde_json::json!({"input_id": "i", "kind": "STEER", "text": text})
    }

    #[test]
    fn the_prompt_plan_counts_the_second_encoding_of_its_line() {
        // T07S5H-200: the prompt carries a text inside its input's JSON, encoded again by the adapter.
        let quotes = "\"".repeat(256 * KIB);
        for agent in ["claude", "codex", "pi"] {
            assert_eq!(
                plan(Some(agent), &quotes),
                Plan::Inline,
                "{agent}: its own encoding fits"
            );
            assert_eq!(
                prompt_plan(Some(agent), &reserved(&quotes)),
                Plan::File,
                "{agent}: its line's frame does not"
            );
            assert_eq!(
                prompt_plan(Some(agent), &reserved(&"a".repeat(256 * KIB))),
                Plan::Inline,
                "{agent}"
            );
            assert_eq!(
                prompt_plan(Some(agent), &reserved(&"\0".repeat(256 * KIB))),
                Plan::File,
                "{agent}"
            );
            assert_eq!(
                prompt_plan(Some(agent), &reserved("short")),
                Plan::Inline,
                "{agent}"
            );
        }
        assert_eq!(prompt_plan(None, &reserved("short")), Plan::File);
        assert_eq!(prompt_plan(Some("nobody"), &reserved("short")), Plan::File);
        // A packed prompt within its run's budget (three bytes a token at most) fits one frame even with every byte
        // escaped: what keeps the frame of a prompt the packer accepted under 1 MiB.
        let budget = hoh_core::context::CONTEXT_V1.budget_tokens as usize;
        for agent in [Agent::Codex, Agent::Claude, Agent::Pi] {
            let frame = input_budget::frame_bytes(agent, &"\0".repeat(3 * budget));
            assert!(
                frame <= hoh_agents::frame::FRAME_LIMIT,
                "{agent:?}: {frame}"
            );
        }
    }

    #[test]
    fn a_text_is_shorter_as_a_file_only_when_its_carried_line_is() {
        let project = temp("shorter");
        assert!(!shorter_as_file(&project, "a", &reserved("short")));
        let text = "x".repeat(4 * KIB);
        assert!(shorter_as_file(&project, "a", &reserved(&text)));
        assert!(!shorter_as_file(
            &project,
            "a",
            &serde_json::json!({"input_id": "i"})
        ));
        assert!(
            !project.join(".hoh").exists(),
            "nothing was written to tell"
        );
        // As a file, the line carries the reference, the file's path, bytes and digest, and nothing of the text.
        let file = materialise(&project, "a", "i", &text).unwrap();
        let carried = carried_as_file(&reserved(&text), &file);
        assert_eq!(
            carried,
            serde_json::json!({"input_id": "i", "kind": "STEER", "text": file.reference,
                "file": {"path": file.path, "bytes": 4 * KIB, "sha256": file.sha256}})
        );
        assert!(prompt_line(&carried).len() < prompt_line(&reserved(&text)).len());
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
        assert_eq!(plan(Some("pi"), "short"), Plan::Inline);
    }
}
