//! AC-013-04. Use the real writer, freezer, check runner and page reader in the unit
//! target. Command inputs (including the approval origin) are local fixture data.
use super::{BlockFilter, TimelineFold, projection, seqs};
use hoh_app::{
    host::Host,
    verify::{
        check::{Request, run},
        freeze::{Inputs, freeze},
    },
};
use hoh_core::{
    ids::child_id,
    kinds::{Layer, ProducedEventKind as Kind},
    persistence::{
        self as db, Commit, Intent, NewEvent, RunTarget, SubmitCommand, TimelineFilter,
        TimelinePage,
    },
    public_output::{PublicKind, PublicPart},
    specindex::{self, Source},
};
use serde_json::{Value, json};
use std::{path::Path, process::Command};
type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn checkout(root: &Path) -> R<db::SpecFiles> {
    let source = Source {
        path:"docs/spec/spec.md".into(),
        bytes: "# 用户\n用户\n# 范围\n范围\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n## REQ-901 Fixture\n### AC-901-01\ngiven: F13\nwhen: run\nthen: ok\ncheck: unit\n".as_bytes().to_vec(),
    };
    let index = specindex::generate_index(std::slice::from_ref(&source))?
        .bytes()
        .to_vec();
    let line = json!({"schema_version":"1.0","test_id":"TEST-901-01","name":"test_901_01_fixture","status":"PASS"});
    let script = format!("printf '%s\\n' '{line}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"");
    let plan = json!({"schema_version":"1.0","plan_id":"f13","checks":{"unit":{
        "mode":"product","argv":["sh","-c",script],"artifacts":["test-results.jsonl"],"timeout_seconds":60}}});
    for (file, bytes) in [
        (source.path.as_str(), source.bytes.clone()),
        (specindex::PATH, index.clone()),
        ("tests/check-plan.json", serde_json::to_vec(&plan)?),
        ("environment.json", b"{}\n".to_vec()),
        (".gitignore", b".hoh/\n".to_vec()),
    ] {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().ok_or("parent")?)?;
        std::fs::write(path, bytes)?;
    }
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &["commit", "-qm", "F13"],
    ] {
        assert!(
            Command::new("git")
                .current_dir(root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()?
                .status
                .success()
        );
    }
    Ok(db::SpecFiles {
        sources: vec![source],
        existing_index: Some(index.clone()),
        tracked_index: Some(index),
    })
}

fn event(host: &Host, id: &str, run: Option<&str>, kind: Kind, payload: Value) -> NewEvent {
    NewEvent {
        intent: Intent::Progress,
        project_id: host.project_id.clone(),
        event_id: id.into(),
        run_id: run.map(str::to_owned),
        kind,
        payload,
    }
}

async fn command(
    host: &Host,
    run: Option<&str>,
    kind: &str,
    target: RunTarget,
    produced: Kind,
    payload: Value,
) -> R {
    let reader = host.store().reader()?;
    let revision = match run {
        Some(id) => reader.snapshot(id)?.map_or(0, |(r, _)| r.revision),
        None => reader.team_revision(&host.project_id)?,
    };
    let id = format!("{}-{kind}", run.unwrap_or("project"));
    let out = host
        .store()
        .submit_command(SubmitCommand {
            command_id: id.clone(),
            idempotency_key: id.clone(),
            kind: kind.into(),
            run_id: run.unwrap_or_default().into(),
            expected_revision: revision,
            payload_sha256: specindex::digest(&serde_json::to_vec(&payload)?),
            event: event(
                host,
                &id,
                run,
                produced,
                hoh_app::host::command_event_payload(&id, &payload),
            ),
            target,
            payload,
            outbox: None,
        })
        .await?;
    assert!(matches!(out, db::CommandOutcome::Accepted { .. }));
    Ok(())
}

async fn start(host: &Host, id: &str) -> R {
    let config = hoh_core::config::Config::default();
    command(
        host,
        Some(id),
        "StartRun",
        RunTarget::Start {
            project: config.project,
            mode: "BUILD".into(),
            budget: config.budget,
            policy: "balanced".into(),
            max_discussion_rounds: 2,
            assumptions: Default::default(),
            unattended: false,
            mode_cycle: config.ui.mode_cycle,
        },
        Kind::RunCreated,
        hoh_app::host::start_run_details(id, "BUILD", true),
    )
    .await
}

async fn append(host: &Host, e: NewEvent) -> R {
    let result = host
        .store()
        .commit(Commit {
            events: vec![e],
            ..Default::default()
        })
        .await?;
    assert_eq!(result.event_seqs.len(), 1);
    Ok(())
}

fn attempt(id: &str, task: &str, session: Option<&str>) -> db::NewAttempt {
    db::NewAttempt {
        attempt_id: id.into(),
        task_id: task.into(),
        session_id: session.map(str::to_owned),
        role_epoch: 1,
        host_epoch: 1,
        config_revision: 1,
        agent: None,
    }
}

fn part(item: &str, kind: PublicKind, name: Option<&str>) -> PublicPart {
    PublicPart {
        native_stream: "claude".into(),
        native_item_id: item.into(),
        part: 0,
        received_offset: 0,
        block_key: item.into(),
        stream: "text".into(),
        first_offset: 0,
        kind,
        speaker: Some("assistant".into()),
        name: name.map(str::to_owned),
        text: item.into(),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: true,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}

async fn f13(host: &Host, root: &Path, files: db::SpecFiles) -> R {
    let store = host.store();
    start(host, "R1").await?;
    let sha = specindex::generate_index(&files.sources)?.sha256();
    command(
        host,
        Some("R1"),
        "ApproveSpec",
        RunTarget::Specification(Box::new(db::SpecRequest {
            origin: hoh_core::origin::Origin::User,
            action: db::SpecAction::Approve(hoh_core::protocol::ApproveSpec {
                spec_sha256: sha.clone(),
                decision: hoh_core::protocol::SpecDecision::ApproveOnly,
                note: None,
            }),
            files: Ok(files),
        })),
        Kind::SpecChanged,
        json!({"spec_sha256":sha,"decision":"APPROVE_ONLY"}),
    )
    .await?;
    start(host, "R2").await?;
    for (id, agent, role) in [("S1", "claude", "developer"), ("S2", "pi", "qa")] {
        store
            .upsert_session(db::Session {
                session_id: id.into(),
                agent: agent.into(),
                role: role.into(),
                native_id: None,
                native_path: None,
                agent_version: "1".into(),
                capabilities: json!({}),
            })
            .await?;
    }
    for (r, t, role) in [
        ("R1", "T1", "developer"),
        ("R2", "T2", "qa"),
        ("R1", "T-rev", "reviewer"),
    ] {
        store.debug_insert_unplanned_task(r, t, role).await?;
    }
    store
        .create_attempt(attempt("A2", "T2", Some("S2")))
        .await?;
    store
        .create_attempt(attempt("A-rev", "T-rev", None))
        .await?;
    let after = store.reader()?.max_seq()?;
    let spec = child_id("R1-ApproveSpec", "spec");
    append(
        host,
        event(
            host,
            "project",
            None,
            Kind::SpecChanged,
            db::spec_changed_payload("project", None, &spec, 1, &sha, None),
        ),
    )
    .await?;
    store
        .create_attempt(attempt("A1", "T1", Some("S1")))
        .await?;
    for item in [
        part("msg", PublicKind::Message, None),
        part("tool", PublicKind::ToolEnd, Some("tool")),
    ] {
        assert!(store.record_public("A1", 1, item).await?.is_some());
    }
    let local = root.join(".hoh");
    let inputs = Inputs {
        spec: specindex::PATH.into(),
        environment: "environment.json".into(),
        test_plan: "tests/check-plan.json".into(),
    };
    let db::Frozen::New {
        candidate_id: c, ..
    } = freeze(store, root, &local, "R1", &inputs)
        .await
        .map_err(|e| format!("{e:?}"))?
    else {
        return Err("no new candidate".into());
    };
    let plan: Value = serde_json::from_slice(&std::fs::read(root.join("tests/check-plan.json"))?)?;
    let check = run(
        store,
        root,
        &local,
        &Request {
            candidate_id: c.clone(),
            check_id: "unit".into(),
            argv: serde_json::from_value(plan["checks"]["unit"]["argv"].clone())?,
            producer_attempt_id: "A-rev".into(),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(check.outcome.status.code(), "PASS");
    let evidence = check.record_id;
    let issue = child_id(&c, "acceptance/AC-901-01/TEST-901-01");
    let fingerprint = hoh_core::verification::acceptance::fingerprint(
        "high",
        "ac-fail AC-901-01 TEST-901-01",
        &[],
    );
    append(
        host,
        event(
            host,
            &child_id(&issue, "opened"),
            Some("R1"),
            Kind::IssueOpened,
            db::acceptance_issue_payload(
                &issue,
                &c,
                &fingerprint,
                "AC-901-01",
                Some("TEST-901-01"),
                Some(&evidence),
            ),
        ),
    )
    .await?;
    let assumption =
        hoh_core::protocol::encode(&hoh_core::protocol::DecisionPayload::RecordAssumption {
            statement: "fixture".into(),
            basis: "F13".into(),
        })?;
    append(
        host,
        event(
            host,
            "d/applied",
            Some("R1"),
            Kind::DecisionApplied,
            db::decision_applied_payload(
                "d",
                "record_assumption",
                &assumption,
                None,
                &hoh_core::time::now_rfc3339(),
            ),
        ),
    )
    .await?;
    let eight = after + 8;
    assert_eq!(store.reader()?.max_seq()?, eight);
    let snapshot = pages(host, after, eight, 4)?;
    append(
        host,
        event(
            host,
            &child_id(&c, "iteration"),
            Some("R1"),
            Kind::IterationCompleted,
            db::iteration_completed_payload(1, &c, "passable"),
        ),
    )
    .await?;
    append(
        host,
        event(
            host,
            "ten",
            Some("R2"),
            Kind::RunCreated,
            hoh_app::host::command_event_payload(
                "ten",
                &hoh_app::host::start_run_details("R2", "BUILD", true),
            ),
        ),
    )
    .await?;
    assert!(
        store
            .record_public("A2", 1, part("qa", PublicKind::Message, None))
            .await?
            .is_some()
    );
    let h = store
        .debug_commit_unknown_event(db::DebugUnknownEvent {
            project_id: host.project_id.clone(),
            event_id: "twelve".into(),
            run_id: Some("R2".into()),
            kind: "fixture.unknown".into(),
            payload: json!({}),
        })
        .await?;
    assert_eq!(h, after + 12);
    folds(host, after, h, snapshot, &evidence)
}

fn pages(host: &Host, after: i64, h: i64, limit: usize) -> R<Vec<TimelinePage>> {
    let reader = host.store().reader()?;
    let mut filter = TimelineFilter {
        after_seq: Some(after),
        watermark: Some(h),
        limit,
        ..Default::default()
    };
    let mut out = vec![];
    for _ in after..h {
        let page = reader
            .timeline_page("project_timeline", &filter)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(page.watermark, h);
        filter.cursor = page.next_cursor.clone();
        out.push(page);
        if filter.cursor.is_none() {
            return Ok(out);
        }
    }
    Err("F13 cursor did not terminate".into())
}

fn folds(host: &Host, after: i64, h: i64, snapshot: Vec<TimelinePage>, evidence: &str) -> R {
    let labels: Vec<_> = (after + 1..=h).collect();
    let eight = after + 8;
    let all = pages(host, after, h, 5)?;
    let blocks: Vec<_> = all.iter().flat_map(|p| p.items.iter().cloned()).collect();
    assert_eq!(blocks.iter().map(|b| b.seq).collect::<Vec<_>>(), labels);
    assert_eq!(
        blocks.iter().map(|b| b.kind.as_str()).collect::<Vec<_>>(),
        super::f13()
            .iter()
            .map(|b| b.kind.as_str())
            .collect::<Vec<_>>()
    );
    let source = host.store().reader()?.events_after(after, 12)?;
    assert_eq!(source.len(), blocks.len());
    for (e, b) in source.iter().zip(&blocks) {
        assert_eq!((e.seq, &e.kind, &e.run_id), (b.seq, &b.kind, &b.run_id));
        let fallback = format!("event:{}:{}:0", e.project_id, e.seq);
        assert_eq!(
            b.block_id,
            e.payload["block_id"].as_str().unwrap_or(&fallback)
        );
    }
    assert_eq!(blocks[5].attempt_id.as_deref(), Some("A-rev"));
    assert!(
        blocks[5]
            .refs
            .iter()
            .any(|r| r.ref_type == "evidence" && r.id == evidence)
    );
    let full = TimelineFold::from_snapshot(&all)?;
    let mut increment = TimelineFold::from_snapshot(&snapshot)?;
    let mut reconnect = increment.clone();
    assert_eq!(increment.last_applied_seq(), Some(eight));
    // A live 12 before catch-up, then the missed interval, plus overlaps at 4 and 9.
    reconnect.absorb_page(&pages(host, labels[10], h, 1)?[0])?;
    for page in pages(host, eight, h, 2)? {
        increment.absorb_page(&page)?;
        reconnect.absorb_page(&page)?;
    }
    for fold in [&mut increment, &mut reconnect] {
        for page in pages(host, labels[2], labels[8], 3)? {
            assert_eq!(fold.absorb_page(&page)?, 0);
        }
    }
    for fold in [full, increment, reconnect] {
        let view = projection(&fold);
        assert_eq!(view.blocks, blocks);
        assert_eq!(view.diagnostics, [h]);
        assert_eq!((view.watermark, view.last_applied_seq), (h, Some(h)));
        let a1 = BlockFilter {
            attempt_id: Some("A1".into()),
            ..Default::default()
        };
        assert_eq!(seqs(fold.view(&a1)), labels[1..4]);
        assert_eq!(
            fold.view(&BlockFilter::default()),
            blocks.iter().collect::<Vec<_>>()
        );
        assert_eq!(projection(&fold), view);
    }
    Ok(())
}

fn grant(run: &str, agent: &str, epoch: i64) -> hoh_core::persistence::SessionGrant {
    hoh_core::persistence::SessionGrant {
        run_id: run.to_owned(),
        role: "developer".to_owned(),
        role_epoch: epoch,
        agent: agent.to_owned(),
        agent_version: "1".to_owned(),
        capabilities: json!({}),
        identity: hoh_core::staffing::AgentIdentity {
            launcher_path: format!("/opt/{agent}"),
            launcher_sha256: "0".repeat(64),
            implementation_path: format!("/opt/{agent}.js"),
            implementation_sha256: "1".repeat(64),
        },
    }
}

async fn h13(host: &Host) -> R {
    let run = "H13";
    start(host, run).await?;
    let store = host.store();
    store.debug_insert_unplanned_task(run, "T-qa", "qa").await?;
    store.create_attempt(attempt("A-qa", "T-qa", None)).await?;
    let reader = store.reader()?;
    let team = reader.run_view(run)?.ok_or("H13")?.1;
    let developer = team
        .members
        .iter()
        .find(|m| m.role == "developer")
        .ok_or("developer")?;
    let first = developer.agent.as_deref().ok_or("unbound")?;
    assert_eq!((developer.role_epoch, &developer.session_id), (1, &None));
    let second = if first == "pi" { "claude" } else { "pi" };
    assert!(store.bind_session(grant(run, first, 1)).await?);
    let bindings = json!({"developer":{"agent":second}});
    let after = reader.max_seq()?;
    command(
        host,
        None,
        "ConfigureTeam",
        RunTarget::Team(db::TeamChange {
            bindings: Some(bindings.clone()),
            scheduler: None,
            root: None,
            file: None,
        }),
        Kind::TeamConfigured,
        json!({"bindings":bindings,"apply_at":"checkpoint"}),
    )
    .await?;
    assert!(
        store
            .team_checkpoint(run, std::collections::BTreeSet::<String>::new())
            .await?
    );
    let h1 = reader.max_seq()?;
    assert!(store.bind_session(grant(run, second, 2)).await?);
    let mid = reader.max_seq()?;
    let (s1, s2) = ("H13/session/developer/1", "H13/session/developer/2");
    assert!(
        store
            .deliver_session_start("H13/session-start/developer/2", s2)
            .await?
    );
    let h2 = reader.max_seq()?;
    let events = reader.events_after(after, 100)?;
    let at = |seq| events.iter().find(|e| e.seq == seq).expect("H13 event");
    assert_eq!(at(h1).kind, "handoff.prepared");
    assert_eq!(at(h1).payload["from"]["session_id"], s1);
    assert_eq!(at(h1).payload["from"]["role_epoch"], 1);
    assert_eq!(at(h1).payload["to"]["role_epoch"], 2);
    assert!(at(h1).payload["to"]["session_id"].is_null());
    assert_eq!(at(mid).kind, "team.session_bound");
    assert_eq!(at(h2).kind, "handoff.delivered");
    assert_eq!(at(h2).payload["session_id"], s2);
    assert_eq!(at(h2).payload["role_epoch"], 2);
    assert!(h1 < mid && mid < h2);
    for (role, epoch, session, id, want) in [
        (None, None, None, None, vec![h1, h2]),
        (Some("developer"), Some(1), None, None, vec![h1]),
        (Some("developer"), Some(2), None, None, vec![h1, h2]),
        (None, Some(1), None, None, vec![h1]),
        (None, Some(2), None, None, vec![h1, h2]),
        (None, None, Some(s1), None, vec![h1]),
        (None, None, Some(s2), None, vec![h2]),
        (Some("developer"), Some(1), Some(s1), None, vec![h1]),
        (Some("developer"), Some(2), Some(s2), None, vec![h2]),
        (Some("developer"), Some(2), Some(s1), None, vec![]),
        (Some("developer"), Some(1), Some(s2), None, vec![]),
        (Some("qa"), None, None, None, vec![]),
        (None, Some(3), None, None, vec![]),
        (None, None, None, Some("A-qa"), vec![]),
    ] {
        for level in [Layer::Project, Layer::Iteration, Layer::Agent] {
            let filter = TimelineFilter {
                run_id: Some(run.into()),
                level: Some(level),
                role: role.map(str::to_owned),
                role_epoch: epoch,
                session_id: session.map(str::to_owned),
                attempt_id: id.map(str::to_owned),
                after_seq: Some(after),
                watermark: Some(h2),
                limit: 100,
                ..Default::default()
            };
            let page = reader
                .timeline_page("run_timeline", &filter)
                .map_err(|e| format!("{e:?}"))?;
            assert!(page.next_cursor.is_none());
            if level == Layer::Project
                && role.is_none()
                && epoch.is_none()
                && session.is_none()
                && id.is_none()
            {
                assert!(
                    page.items
                        .iter()
                        .any(|b| b.seq == mid && b.kind == "team.session_bound")
                );
            }
            let handoffs: Vec<_> = page
                .items
                .iter()
                .filter(|b| b.kind.starts_with("handoff."))
                .map(|b| {
                    assert!(b.attempt_id.is_none());
                    b.seq
                })
                .collect();
            assert_eq!(
                handoffs,
                if level == Layer::Project {
                    &[][..]
                } else {
                    want.as_slice()
                },
                "{filter:?}"
            );
        }
    }
    Ok(())
}

pub(super) async fn real_pages() -> R {
    let project = tempfile::tempdir()?;
    let root = project.path();
    let files = checkout(root)?;
    let host = Host::start(crate::client::tests::config(root).map_err(|e| e.to_string())?).await?;
    let result = async {
        f13(&host, root, files).await?;
        h13(&host).await
    }
    .await;
    assert!(host.shutdown().await);
    result
}
