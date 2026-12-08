//! FLAKE-25: a held public drain cannot postpone or erase the native stream's end facts.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Default)]
struct HeldDrain {
    entered: AtomicBool,
    gate: Arc<tokio::sync::Notify>,
}

impl hoh_app::host::HostHooks for HeldDrain {
    fn public_drain_gate(&self, attempt: &str) -> Option<Arc<tokio::sync::Notify>> {
        if attempt != "FLAKE25/attempt-1" {
            return None;
        }
        self.entered.store(true, Ordering::SeqCst);
        Some(self.gate.clone())
    }
}

/// AC-011-05 / REQ-014: the recorded Pi retries end at EOF before agent_settled. HostHooks holds the drain
/// before its first receive, so its unchanged 800 ms share necessarily expires with the native gap still queued.
/// No sleep, load assumption, product environment switch or live agent participates in the cut.
#[tokio::test]
async fn test_011_05_flake25_cut_pi_keeps_native_gap_when_drain_budget_expires() -> R {
    let recorded = std::fs::read_to_string(format!(
        "{FAULTS}/pi/1.5.0/rpc-fault-429-retry-after/stdout.jsonl"
    ))?;
    let mut frames = String::new();
    let mut cut = false;
    for line in recorded.lines() {
        let frame: Value = serde_json::from_str(line)?;
        if frame["type"] == "agent_settled" {
            cut = true;
            break;
        }
        frames.push_str(line);
        frames.push('\n');
    }
    assert!(cut, "the recording has the settlement boundary being cut");
    frames.push_str(&format!("{}\n", json!({"hoh_exit": 0})));
    let world = World::new()?;
    world.claude(None)?;
    world.codex("gpt-6-astra")?;
    world.pi()?;
    std::fs::write(world.bin().join("pi.d/frames.jsonl"), frames)?;
    world.bind_installed()?;
    let hooks = Arc::new(HeldDrain::default());
    let mut config = world.config();
    config.hooks = hooks.clone();
    let host = start_when_free(config).await?;
    let project = world.project();
    // Keep assertions outside the running host's lifetime: a red assertion must still reap every fake.
    let observed = async {
        let run = started(&host, &project, "flake25-cut").await?;
        ready(&project, &run, &[("FLAKE25", "qa")])?;
        until(
            &project,
            "SELECT count(*) FROM attempts WHERE attempt_id='FLAKE25/attempt-1' AND state='FAILED'",
            "1",
            Duration::from_secs(30),
        )
        .await?;
        let state = query(
            &project,
            "SELECT state||'/'||failure_reason FROM attempts WHERE attempt_id='FLAKE25/attempt-1'",
        )?;
        let rows = chain::public_rows(&project, "FLAKE25/attempt-1")?;
        R::Ok((state, rows))
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    let (state, rows) = observed?;
    assert!(
        hooks.entered.load(Ordering::SeqCst),
        "the product drain reached the gate"
    );
    assert_eq!(state, "FAILED/PROTOCOL_INCOMPLETE");
    assert!(
        rows.iter()
            .any(|r| r["payload"]["reason"] == "public_storage_interrupted_at_process_end"),
        "the unchanged drain budget expired: {rows:?}"
    );
    let gaps: Vec<_> = rows
        .iter()
        .filter(|r| r["payload"]["reason"] == "native_stream_unfinished")
        .collect();
    assert_eq!(
        gaps.len(),
        1,
        "FLAKE25-R-001: terminal FAILED/PROTOCOL_INCOMPLETE must already have the queued native_stream_unfinished gap"
    );
    let p = &gaps[0]["payload"];
    assert_eq!(p["attempt_id"], "FLAKE25/attempt-1");
    assert_eq!(p["native_stream"], "pi");
    assert_eq!(p["current"], false);
    assert_eq!(p["complete"], false);
    for key in [
        "run_id",
        "task_id",
        "role",
        "role_epoch",
        "session_id",
        "config_revision",
        "spec_id",
    ] {
        assert!(!p[key].is_null(), "the end fact keeps {key}");
    }
    Ok(())
}
