//! IDLERSS-01, IDLERSS-02 (DC-IDLERSS I3): a synthetic history, and one measured act in a process of its own.
use hoh_core::persistence::selftest::ProbeCommand;
use hoh_core::persistence::{ArtifactRow, Commit, Intent, NewEvent, Options, Store};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Where the measured process finds the history its parent wrote.
const STORE: &str = "HOH_IDLE_RSS_STORE";

/// The store of `root`, this binary's `wal_probe_helper` as its WAL probe.
pub fn store(root: &Path) -> R<Store> {
    let probe = ProbeCommand {
        program: std::env::current_exe()?,
        args: [
            "wal_probe_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(OsString::from)
        .to_vec(),
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    };
    Ok(Store::open(
        &root.join(".hoh/state.db"),
        Options {
            wal_probe: Some(probe),
            ..Options::new(hoh_core::spawn::Direct::shared())
        },
    )?)
}

/// `artifacts` registered objects and `events` `attempt.artifacts` events naming `items` of them each, every event an
/// owner of its own with an id as long as the product's (the reference fixture: 21,005 artifacts, 79,604 references).
pub fn history(root: &Path, project: &str, artifacts: usize, events: usize, items: usize) -> R {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let store = store(root)?;
    let sha = |n: usize| format!("{:064x}", (n as u128 + 1) * 0x9e37_79b9_7f4a_7c15_f39c_c060);
    let path = |sha: &str| hoh_core::objects::relative_path(sha);
    runtime.block_on(async {
        store
            .ensure_project(project, &root.to_string_lossy())
            .await?;
        for batch in (0..artifacts).collect::<Vec<_>>().chunks(2000) {
            let rows = batch
                .iter()
                .map(|n| ArtifactRow {
                    sha256: sha(*n).into(),
                    path: path(&sha(*n)),
                    bytes: 1,
                    mime: "text/plain".into(),
                    kind: "raw_log".into(),
                    name: "stdout.jsonl".into(),
                    text_kind: None,
                })
                .collect();
            store.debug_register_artifacts(rows).await?;
        }
        for batch in (0..events).collect::<Vec<_>>().chunks(1000) {
            let events = batch
                .iter()
                .map(|n| NewEvent {
                    project_id: project.into(),
                    event_id: format!("CAND-{}/round/1/{n}", sha(*n)),
                    run_id: None,
                    kind: hoh_core::kinds::ProducedEventKind::AttemptArtifacts,
                    payload: serde_json::json!({"items":(0..items).map(|i| {
                        let sha = sha((n * items + i) % artifacts);
                        serde_json::json!({"path":path(&sha),"sha256":sha})
                    }).collect::<Vec<_>>()}),
                    intent: Intent::Progress,
                })
                .collect();
            store
                .commit(Commit {
                    events,
                    ..Commit::default()
                })
                .await?;
        }
        Ok(())
    })
}

/// This process's anonymous resident memory, in KiB.
pub fn rss_anon_kib() -> R<u64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let line = status
        .lines()
        .find(|l| l.starts_with("RssAnon:"))
        .ok_or("no RssAnon")?;
    Ok(line.split_whitespace().nth(1).ok_or("no value")?.parse()?)
}

/// The history to measure on: none when the ignored test was started by hand.
pub fn measured_store() -> Option<PathBuf> {
    std::env::var_os(STORE).map(PathBuf::from)
}

/// The measured process's answer to its parent.
pub fn answer(before: u64, after: u64) {
    println!("RssAnon {before} -> {after} KiB");
}

/// Runs the ignored test `act` of this binary on the history in `root`, in a new process with malloc's own defaults
/// (the product's: its unit sets none), and returns by how many KiB the act left RssAnon higher.
pub fn left_behind_kib(act: &str, root: &Path) -> R<u64> {
    let mut command = Command::new(std::env::current_exe()?);
    for set in [
        "GLIBC_TUNABLES",
        "MALLOC_ARENA_MAX",
        "MALLOC_ARENA_TEST",
        "MALLOC_MMAP_MAX_",
        "MALLOC_MMAP_THRESHOLD_",
        "MALLOC_TOP_PAD_",
        "MALLOC_TRIM_THRESHOLD_",
    ] {
        command.env_remove(set);
    }
    let done = command
        .args([
            act,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(STORE, root)
        .output()?;
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    if !done.status.success() {
        let err = String::from_utf8_lossy(&done.stderr).into_owned();
        return Err(format!("{act}: {}\n{said}\n{err}", done.status).into());
    }
    let (_, sizes) = said.split_once("RssAnon ").ok_or("no answer")?;
    let (sizes, _) = sizes.split_once(" KiB").ok_or("no answer")?;
    let (before, after) = sizes.split_once(" -> ").ok_or("no answer")?;
    let grew = after.parse::<u64>()?.saturating_sub(before.parse()?);
    println!("{act}: {sizes} KiB, grew by {grew} KiB");
    Ok(grew)
}
