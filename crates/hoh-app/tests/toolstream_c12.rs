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
    let result = replay(&host, &spec, &project.root()).await;
    let stopped = host.shutdown().await;
    result?;
    assert!(stopped);
    Ok(())
}

async fn replay(host: &hoh_app::host::Host, spec: &str, root: &std::path::Path) -> R {
    let first = f13::start_run(host, "c12-first").await?;
    f13::approve(host, &first, "c12-approve", spec).await?;
    let run = f13::start_run(host, "c12").await?;
    f13::seed_tasks(host, &run, &[("T1", "developer")]).await?;
    let store = host.store();
    store
        .create_attempt(f13::new_attempt("A1", "T1", None))
        .await?;
    let after = store.reader()?.max_seq()?;
    let mut parts = read_parts(root).await?;
    for (i, body) in parts.iter().enumerate() {
        assert_eq!(body.native_stream, "codex-app-server");
        assert_eq!(body.native_item_id, "item/completed/X");
        assert_eq!(body.block_key, "tool/X");
        assert_eq!(body.stream, "output");
        assert_eq!(body.part, i as u64 + 1);
        assert_eq!(body.first_offset, i as u64 * 262_144);
        assert_eq!(body.complete, i == 3);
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

// The same ordinal key through the product reader. The scripted peer writes
// four full lines; only the driver answer is injected.
async fn read_parts(root: &std::path::Path) -> R<Vec<hoh_core::public_output::PublicPart>> {
    use hoh_agents::codex::app_server::{REDUCE, SKIP};
    use hoh_agents::compat::{
        self, Agent, AgentEntry, CompatManifest, Suite, SuiteCase, SuiteStatus,
    };
    use hoh_agents::process::{Config, Event, Grant, InheritedHoh, Process};
    use hoh_agents::public_stream::{Mode, channel};
    use std::time::Duration;
    let mode = Mode::CodexAppServer;
    let transport = mode.transport();
    let family = compat::public::table()?
        .family("codex-app-server-v2")
        .ok_or("v2")?;
    let cases = std::iter::once("probe")
        .chain(compat::fixtures::CASES.iter().copied())
        .chain(["read_only"])
        .map(str::to_owned)
        .chain(
            family
                .cases
                .iter()
                .map(|case| compat::public::case_name(transport, &family.id, case)),
        )
        .map(|case| SuiteCase {
            case,
            status: SuiteStatus::Pass,
        })
        .collect();
    let entry = AgentEntry {
        cli_version: "codex-cli 0.177.3".into(),
        launcher_path: "/fixture/launcher".into(),
        launcher_sha256: "1".repeat(64),
        implementation_path: "/fixture/implementation".into(),
        implementation_sha256: "2".repeat(64),
        transport,
        help_sha256: "3".repeat(64),
        schema_sha256: Some("4".repeat(64)),
        capabilities: Default::default(),
        suite: Suite {
            status: SuiteStatus::Pass,
            fixture_set_sha256: compat::SUITE_SET_SHA256.clone(),
            run_at: Some(Some("2026-12-07T00:00:00Z".into())),
            cases: Some(cases),
        },
    };
    let manifest = CompatManifest::new([(Agent::Codex, entry.clone())].into());
    let admission = compat::admission::Admission::of(
        Some(&manifest),
        Agent::Codex,
        &entry,
        &compat::SUITE_SET_SHA256,
        None,
    );
    let (publisher, mut receiver) = channel(mode, &admission);
    assert!(publisher.authorization().granted().is_some());
    let mut peer = std::process::Command::new("python3");
    peer.arg("-c").arg(r#"import json
for method in ['item/started','item/completed']:
    item={'type':'commandExecution','id':'X','command':'ls'}
    if method=='item/completed':
        item['aggregatedOutput']=('a'*262143+'\n')*4
    print(json.dumps({'method':method,'params':{'item':item,'threadId':'T','turnId':'U'}},separators=(',',':')))
"#);
    let mut process = Process::spawn(
        peer,
        Config {
            public: Some(publisher),
            reduce: Some(REDUCE),
            skip: Some(SKIP),
            stdout_copy: Some(root.join("c12.stdout")),
            drain_grace: Duration::from_secs(60),
            deadline: Some(Duration::from_secs(90)),
            ..Default::default()
        },
        &hoh_core::spawn::Direct::plain(),
        InheritedHoh::PlainInheritUnchanged,
    )?;
    let drive = async {
        while let Some((event, _, routing)) = process.next_judged().await {
            if let Some(ask) = routing.ask {
                let reply = ask.send(Grant::Eligible {
                    seq: 1,
                    start_seq: 0,
                    id: "X".into(),
                });
                assert!(reply.is_ok(), "reader still waiting for the driver");
            }
            if let Event::Exit(exit) = event {
                return exit.stdout.reread_jobs;
            }
        }
        0
    };
    let drain = async {
        let mut parts = Vec::new();
        while let Some(p) = receiver.recv().await {
            receiver.loss.settled();
            if p.part.kind == PublicKind::ToolEnd {
                parts.push(p.part);
            }
        }
        parts
    };
    let (jobs, parts) = tokio::join!(drive, drain);
    assert_eq!(jobs, 1);
    assert_eq!(parts.len(), 4);
    Ok(parts)
}
