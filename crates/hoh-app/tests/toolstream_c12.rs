//! C12 Guard (BR-8). Use the existing debug task fixture and the real Store.
#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod f13;
mod pty;
mod world;

use f13::R;
use hoh_core::public_output::{NativeHit, PublicKind};
use std::collections::BTreeSet;

#[tokio::test]
async fn test_011_05_reread_identities_are_unique_and_replay_is_idempotent() -> R {
    let project = f13::Project::new()?;
    let spec = project.small()?.sha256();
    let host = f13::start_host(&project.root()).await?;
    let result = replay(&host, &spec).await;
    let stopped = host.shutdown().await;
    result?;
    assert!(stopped);
    Ok(())
}

async fn replay(host: &hoh_app::host::Host, spec: &str) -> R {
    let first = f13::start_run(host, "c12-first").await?;
    f13::approve(host, &first, "c12-approve", spec).await?;
    let run = f13::start_run(host, "c12").await?;
    f13::seed_tasks(host, &run, &[("T1", "developer")]).await?;
    let store = host.store();
    store
        .create_attempt(f13::new_attempt("A1", "T1", None))
        .await?;
    let after = store.reader()?.max_seq()?;
    let mut parts = Vec::new();
    let id = "item/completed/X";
    for k in 1..=4 {
        let mut body = f13::public_part(id, PublicKind::ToolEnd, Some("command"), "same\n");
        body.native_stream = "codex-app-server".into();
        body.block_key = "tool/X".into();
        body.stream = "output".into();
        body.received_offset = 4;
        body.part = k;
        body.first_offset = (k - 1) * 5;
        body.complete = k == 4;
        parts.push(body);
    }
    let mut codex = parts[0].clone();
    codex.native_item_id.push_str("/segment/1");
    codex.block_key.push_str("/segment/1");
    codex.part = 0;
    parts.push(codex);
    let mut claude = parts[0].clone();
    claude.native_stream = "claude".into();
    parts.push(claude);
    let mut seqs = BTreeSet::new();
    let mut rows = Vec::new();
    for p in &parts {
        let hit = store.record_public("A1", 1, p).await?;
        assert!(matches!(hit, NativeHit::Fresh(_)));
        assert!(seqs.insert(hit.row().seq));
        rows.push(hit.row().clone());
    }
    for (p, row) in parts.iter().zip(rows) {
        assert_eq!(
            store.record_public("A1", 1, p).await?,
            NativeHit::Prior(row)
        );
    }
    let events = store.reader()?.events_after(after, 100)?;
    let mut ids = BTreeSet::new();
    for event in events.iter().filter(|e| seqs.contains(&e.seq)) {
        assert!(ids.insert(&event.event_id));
    }
    assert_eq!(ids.len(), parts.len());
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == "public.tool_completed")
            .count(),
        parts.len()
    );
    Ok(())
}
