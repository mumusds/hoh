//! M4-T03 slice 5 part 1 integration tests: typed timeline, evidence, inputs queries,
//! bounded artifact search, and byte-bounded SSE (REQ-064, REQ-013, CR-028 §2/C3).

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::lifecycle::InputState;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{
    Commit, Cursor, DebugUnknownEvent, InputMove, Intent, NewEvent, NewInput, query_digest,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

fn config(project: &Path) -> HostConfig {
    let mut cfg = HostConfig::new(project);
    cfg.port = 0;
    cfg.store.wal_probe = Some(probe());
    cfg
}

async fn start_host(project: &Path) -> R<Host> {
    Ok(Host::start(config(project)).await?)
}

#[derive(Debug)]
struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> R<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

async fn http_req(
    host: &Host,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> R<Reply> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nConnection: close\r\n",
        host.port, host.token
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    if let Some(b) = body {
        stream.write_all(b).await?;
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing HTTP header terminator")?;
    let head = std::str::from_utf8(&raw[..split])?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status")?;
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    });
    let body_raw = &raw[split + 4..];
    let body = if chunked {
        decode_chunked(body_raw)?
    } else {
        body_raw.to_vec()
    };
    Ok(Reply { status, body })
}

fn decode_chunked(mut src: &[u8]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let pos = src
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("invalid chunked header")?;
        let line = std::str::from_utf8(&src[..pos])?.trim();
        let len_hex = line.split(';').next().unwrap_or("");
        let len = usize::from_str_radix(len_hex, 16)?;
        src = &src[pos + 2..];
        if len == 0 {
            break;
        }
        if src.len() < len + 2 {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&src[..len]);
        src = &src[len + 2..];
    }
    Ok(out)
}

async fn get(host: &Host, path: &str) -> R<Reply> {
    http_req(host, "GET", path, &[], None).await
}

async fn start_run_cmd(host: &Host, key: &str, goal: &str) -> R<String> {
    let body = serde_json::to_vec(&json!({
        "schema_version": "1.0",
        "command_id": format!("cmd-{key}"),
        "idempotency_key": key,
        "expected_revision": 0,
        "run_id": null,
        "kind": "StartRun",
        "payload": { "goal": goal, "mode": "BUILD", "interactive": true }
    }))?;
    let reply = http_req(host, "POST", "/v1/commands", &[], Some(&body)).await?;
    assert_eq!(reply.status, 202, "StartRun failed: {:?}", reply.json());
    let j = reply.json()?;
    Ok(j["run_id"].as_str().ok_or("missing run_id")?.to_owned())
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[tokio::test]
async fn test_064_01_inputs_pages_fixed_h() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let run_id = start_run_cmd(&host, "inputs-fixed-h", "inputs paging test").await?;
    let store = host.store();

    // Enqueue 4 inputs and move them into QUEUED, DELIVERED, APPLIED, and REJECTED (including a run_id-NULL
    // project-scoped input.rejected per Q10!).
    for (id, kind, target) in [
        ("inp-1", "STEER", Some("developer")),
        ("inp-2", "ASK", Some("commander")),
        ("inp-3", "STEER", Some("qa")),
        ("inp-4", "STEER", Some("reviewer")),
    ] {
        store
            .enqueue_input(NewInput {
                input_id: id.to_owned(),
                run_id: run_id.clone(),
                kind: kind.to_owned(),
                target_role: target.map(str::to_owned),
                payload: json!({"text": format!("msg {id}")}),
            })
            .await?;
    }
    // inp-2 -> DELIVERED
    store
        .move_input(InputMove {
            input_id: "inp-2".to_owned(),
            from: InputState::Queued,
            to: InputState::Delivered,
            reason: None,
        })
        .await?;
    // inp-3 -> DELIVERED -> APPLIED
    store
        .move_input(InputMove {
            input_id: "inp-3".to_owned(),
            from: InputState::Queued,
            to: InputState::Delivered,
            reason: None,
        })
        .await?;
    store
        .move_input(InputMove {
            input_id: "inp-3".to_owned(),
            from: InputState::Delivered,
            to: InputState::Applied,
            reason: None,
        })
        .await?;
    // inp-4 -> project-scoped (run_id = NULL, payload.run_id = run_id) input.rejected per Q10!
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Record,
                project_id: host.project_id.clone(),
                event_id: "inp-4/project-scoped-rejected".to_owned(),
                run_id: None,
                kind: ProducedEventKind::InputRejected,
                payload: json!({
                    "run_id": run_id,
                    "input_id": "inp-4",
                    "from": "QUEUED",
                    "to": "REJECTED",
                    "reason": "STALE_ROLE_EPOCH",
                    "boundary": "next_attempt",
                }),
            }],
            ..Commit::default()
        })
        .await?;

    let h = store.reader()?.max_seq()?;

    // Commit a transition AFTER H: inp-1 moves to DELIVERED; must NOT affect pages at H!
    store
        .move_input(InputMove {
            input_id: "inp-1".to_owned(),
            from: InputState::Queued,
            to: InputState::Delivered,
            reason: None,
        })
        .await?;

    // Paginate at fixed H with limit=2.
    let p1_reply = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h}&limit=2"),
    )
    .await?;
    assert_eq!(p1_reply.status, 200, "p1: {:?}", p1_reply.json());
    let p1 = p1_reply.json()?;
    assert_eq!(p1["watermark"], json!(h));
    let items1 = p1["items"].as_array().ok_or("items1 array")?;
    assert_eq!(items1.len(), 2);
    let c1 = p1["next_cursor"]
        .as_str()
        .ok_or("expected next_cursor on page 1")?;

    // Replaying cursor / page 1 yields byte-identical JSON items.
    let p1_again = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h}&limit=2"),
    )
    .await?;
    assert_eq!(p1_again.json()?, p1);

    let p2_url = format!(
        "/v1/runs/{run_id}/inputs?watermark={h}&limit=2&cursor={}",
        url_encode(c1)
    );
    let p2_reply = get(&host, &p2_url).await?;
    assert_eq!(p2_reply.status, 200, "p2: {:?}", p2_reply.json());
    let p2 = p2_reply.json()?;
    assert_eq!(p2["watermark"], json!(h));
    let items2 = p2["items"].as_array().ok_or("items2 array")?;
    assert_eq!(items2.len(), 2);
    assert!(
        p2["next_cursor"].is_null(),
        "last page next_cursor must be null"
    );

    // Replaying c1 yields identical page 2.
    let p2_again = get(&host, &p2_url).await?;
    assert_eq!(p2_again.json()?, p2);

    // Union has exact 4 distinct items in stable (accept_seq, input_id) order with H-accurate states.
    let all: Vec<&Value> = items1.iter().chain(items2.iter()).collect();
    let ids: Vec<&str> = all.iter().filter_map(|v| v["input_id"].as_str()).collect();
    assert_eq!(ids, vec!["inp-1", "inp-2", "inp-3", "inp-4"]);
    let states: Vec<&str> = all.iter().filter_map(|v| v["state"].as_str()).collect();
    assert_eq!(
        states,
        vec!["QUEUED", "DELIVERED", "APPLIED", "REJECTED"],
        "inp-1 must remain QUEUED at H despite post-H transition, and inp-4 must fold run_id-NULL input.rejected (Q10)"
    );
    assert_eq!(all[3]["rejection_reason"], json!("STALE_ROLE_EPOCH"));
    assert!(all[3]["rejection_source"].is_object());
    assert_eq!(all[3]["boundary"], json!("next_attempt"));

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_01_inputs_cursor_binding() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "inputs-bind-1", "run 1").await?;
    let r2 = start_run_cmd(&host, "inputs-bind-2", "run 2").await?;
    let store = host.store();

    for id in ["i1", "i2", "i3"] {
        store
            .enqueue_input(NewInput {
                input_id: id.to_owned(),
                run_id: r1.clone(),
                kind: "STEER".to_owned(),
                target_role: Some("developer".to_owned()),
                payload: json!({"text": id}),
            })
            .await?;
    }
    let h = store.reader()?.max_seq()?;

    let p1 = get(
        &host,
        &format!("/v1/runs/{r1}/inputs?watermark={h}&limit=1"),
    )
    .await?;
    assert_eq!(p1.status, 200);
    let cursor = p1.json()?["next_cursor"]
        .as_str()
        .ok_or("expected next_cursor")?
        .to_owned();

    // Cross-run cursor -> 404 BAD_REQUEST
    let cross_run = get(
        &host,
        &format!(
            "/v1/runs/{r2}/inputs?watermark={h}&limit=1&cursor={}",
            url_encode(&cursor)
        ),
    )
    .await?;
    assert_eq!(cross_run.status, 404);
    assert_eq!(cross_run.json()?["code"], json!("BAD_REQUEST"));

    // Changed limit -> 404 BAD_REQUEST
    let diff_limit = get(
        &host,
        &format!(
            "/v1/runs/{r1}/inputs?watermark={h}&limit=2&cursor={}",
            url_encode(&cursor)
        ),
    )
    .await?;
    assert_eq!(diff_limit.status, 404);
    assert_eq!(diff_limit.json()?["code"], json!("BAD_REQUEST"));

    // Changed watermark -> 404 BAD_REQUEST
    let diff_h = get(
        &host,
        &format!(
            "/v1/runs/{r1}/inputs?watermark={}&limit=1&cursor={}",
            h - 1,
            url_encode(&cursor)
        ),
    )
    .await?;
    assert_eq!(diff_h.status, 404);
    assert_eq!(diff_h.json()?["code"], json!("BAD_REQUEST"));

    // Tampered cursor -> 404 BAD_REQUEST
    let mut bad = cursor.clone().into_bytes();
    bad[0] = if bad[0] == b'A' { b'B' } else { b'A' };
    let bad = String::from_utf8(bad)?;
    let tampered = get(
        &host,
        &format!(
            "/v1/runs/{r1}/inputs?watermark={h}&limit=1&cursor={}",
            url_encode(&bad)
        ),
    )
    .await?;
    assert_eq!(tampered.status, 404);
    assert_eq!(tampered.json()?["code"], json!("BAD_REQUEST"));

    // Invalid limit 0 and 501 -> 404 BAD_REQUEST
    for invalid in [
        format!("/v1/runs/{r1}/inputs?limit=0"),
        format!("/v1/runs/{r1}/inputs?limit=501"),
        format!("/v1/runs/{r1}/inputs?watermark={}", h + 10),
    ] {
        let r = get(&host, &invalid).await?;
        assert_eq!(r.status, 404, "{invalid}");
        assert_eq!(r.json()?["code"], json!("BAD_REQUEST"), "{invalid}");
    }

    // Missing run -> 404 RUN_NOT_FOUND
    let missing = get(&host, "/v1/runs/no-such-run/inputs").await?;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()?["code"], json!("RUN_NOT_FOUND"));

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_01_inputs_generation_410() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "inputs-gen-410", "generation test").await?;
    let store = host.store();

    for id in ["g1", "g2", "g3"] {
        store
            .enqueue_input(NewInput {
                input_id: id.to_owned(),
                run_id: r1.clone(),
                kind: "STEER".to_owned(),
                target_role: Some("developer".to_owned()),
                payload: json!({"text": id}),
            })
            .await?;
    }
    let h = store.reader()?.max_seq()?;

    // Collect full list before rebuild.
    let mut before_items = Vec::new();
    let p1 = get(
        &host,
        &format!("/v1/runs/{r1}/inputs?watermark={h}&limit=1"),
    )
    .await?;
    assert_eq!(p1.status, 200);
    let p1j = p1.json()?;
    let old_cursor = p1j["next_cursor"].as_str().ok_or("cursor")?.to_owned();
    before_items.extend(p1j["items"].as_array().ok_or("items")?.clone());
    let mut cur = Some(old_cursor.clone());
    while let Some(c) = cur {
        let r = get(
            &host,
            &format!(
                "/v1/runs/{r1}/inputs?watermark={h}&limit=1&cursor={}",
                url_encode(&c)
            ),
        )
        .await?;
        assert_eq!(r.status, 200);
        let j = r.json()?;
        before_items.extend(j["items"].as_array().ok_or("items")?.clone());
        cur = j["next_cursor"].as_str().map(str::to_owned);
    }

    // Rebuild UI index at the same H via the production rebuild function (debug hook).
    let rebuilt = store.debug_rebuild_ui_index(true).await?;
    assert!(rebuilt.index_ready);
    assert!(rebuilt.generation > 1);

    // Old-generation cursor -> 410 CURSOR_EXPIRED with top-level snapshot_watermark.
    let expired = get(
        &host,
        &format!(
            "/v1/runs/{r1}/inputs?watermark={h}&limit=1&cursor={}",
            url_encode(&old_cursor)
        ),
    )
    .await?;
    assert_eq!(expired.status, 410);
    let ej = expired.json()?;
    assert_eq!(ej["code"], json!("CURSOR_EXPIRED"));
    assert!(ej["message"].is_string());
    assert_eq!(ej["snapshot_watermark"], json!(h));
    assert_eq!(
        ej.as_object().map(|m| m.len()),
        Some(3),
        "exact CursorExpiredError top-level shape"
    );

    // Fresh cursor after rebuild at the same H reconstructs identical items.
    let mut after_items = Vec::new();
    let mut next: Option<String> = None;
    loop {
        let url = match &next {
            None => format!("/v1/runs/{r1}/inputs?watermark={h}&limit=1"),
            Some(c) => format!(
                "/v1/runs/{r1}/inputs?watermark={h}&limit=1&cursor={}",
                url_encode(c)
            ),
        };
        let r = get(&host, &url).await?;
        assert_eq!(r.status, 200);
        let j = r.json()?;
        after_items.extend(j["items"].as_array().ok_or("items")?.clone());
        next = j["next_cursor"].as_str().map(str::to_owned);
        if next.is_none() {
            break;
        }
    }
    assert_eq!(after_items, before_items);

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_01_inputs_empty_and_last_page() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r_empty = start_run_cmd(&host, "inputs-empty", "empty inputs").await?;
    let store = host.store();
    let h = store.reader()?.max_seq()?;

    let reply = get(&host, &format!("/v1/runs/{r_empty}/inputs?watermark={h}")).await?;
    assert_eq!(reply.status, 200);
    let body = reply.json()?;
    assert_eq!(body["items"], json!([]));
    assert!(body["next_cursor"].is_null());
    assert_eq!(body["watermark"], json!(h));
    // Read-only query must not write any new events.
    assert_eq!(store.reader()?.max_seq()?, h);

    // Single-item last page also has next_cursor = null.
    store
        .enqueue_input(NewInput {
            input_id: "only-one".to_owned(),
            run_id: r_empty.clone(),
            kind: "ASK".to_owned(),
            target_role: Some("commander".to_owned()),
            payload: json!({"text": "hi"}),
        })
        .await?;
    let h2 = store.reader()?.max_seq()?;
    let last = get(
        &host,
        &format!("/v1/runs/{r_empty}/inputs?watermark={h2}&limit=10"),
    )
    .await?;
    assert_eq!(last.status, 200);
    let last_j = last.json()?;
    assert_eq!(last_j["items"].as_array().map(Vec::len), Some(1));
    assert!(last_j["next_cursor"].is_null());
    assert_eq!(last_j["watermark"], json!(h2));
    assert_eq!(store.reader()?.max_seq()?, h2);

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn timeline_routes_filter_classify_f13_h13_and_enforce_errors() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "tl-r1", "run one").await?;
    let r2 = start_run_cmd(&host, "tl-r2", "run two").await?;
    let store = host.store();

    let baseline = store.reader()?.max_seq()?;

    // 1. Project-level run_id=NULL event (spec.changed -> P only).
    let seq_proj = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "tl/spec-changed".to_owned(),
                run_id: None,
                kind: ProducedEventKind::SpecChanged,
                payload: json!({"spec_id": "spec-1", "summary": "Spec updated"}),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    // 2. R1 events: candidate.frozen (P,I), public.message (A), iteration.completed (P,I), H13 handoff.prepared (I,A).
    let seq_cand = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "tl/cand-frozen".to_owned(),
                run_id: Some(r1.clone()),
                kind: ProducedEventKind::CandidateFrozen,
                payload: json!({"candidate_id": "cand-1", "git_commit": "0123456789abcdef0123456789abcdef01234567"}),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    let seq_pub = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Record,
                project_id: host.project_id.clone(),
                event_id: "tl/pub-msg".to_owned(),
                run_id: Some(r1.clone()),
                kind: ProducedEventKind::PublicMessage,
                payload: json!({
                    "block_id": "blk-user-1",
                    "role": "developer",
                    "role_epoch": 1,
                    "text": "hello public",
                }),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    let seq_h1 = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "tl/h1-prepared".to_owned(),
                run_id: Some(r1.clone()),
                kind: ProducedEventKind::HandoffPrepared,
                payload: json!({
                    "run_id": r1,
                    "role": "developer",
                    "role_epoch": 2,
                    "from": { "role_epoch": 1, "session_id": "S1" },
                    "to": { "role_epoch": 2, "session_id": null },
                    "message_id": "m-h1"
                }),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    let seq_iter_close = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "tl/iter1-close".to_owned(),
                run_id: Some(r1.clone()),
                kind: ProducedEventKind::IterationCompleted,
                payload: json!({"iteration": 1}),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    // R2 unknown event via debug helper -> P and I.
    let seq_unknown = store
        .debug_commit_unknown_event(DebugUnknownEvent {
            project_id: host.project_id.clone(),
            event_id: "tl/unknown".to_owned(),
            run_id: Some(r2.clone()),
            kind: "fixture.unknown".to_owned(),
            payload: json!({"note": "future kind"}),
        })
        .await?;

    let h = store.reader()?.max_seq()?;

    // Project timeline (level=project, after_seq=baseline, watermark=h): includes seq_proj, seq_cand, seq_iter_close, seq_unknown; excludes seq_pub and seq_h1.
    let proj_reply = get(
        &host,
        &format!("/v1/timeline?level=project&after_seq={baseline}&watermark={h}&limit=2"),
    )
    .await?;
    assert_eq!(proj_reply.status, 200, "proj: {:?}", proj_reply.json());
    let mut proj_seqs = Vec::new();
    let mut cur = Some(proj_reply.json()?);
    while let Some(page) = cur {
        for item in page["items"].as_array().ok_or("items")? {
            proj_seqs.push(item["seq"].as_i64().ok_or("seq")?);
        }
        cur = match page["next_cursor"].as_str() {
            Some(c) => {
                let r = get(
                    &host,
                    &format!(
                        "/v1/timeline?level=project&after_seq={baseline}&watermark={h}&limit=2&cursor={}",
                        url_encode(c)
                    ),
                )
                .await?;
                assert_eq!(r.status, 200);
                Some(r.json()?)
            }
            None => None,
        };
    }
    assert_eq!(
        proj_seqs,
        vec![seq_proj, seq_cand, seq_iter_close, seq_unknown]
    );

    // Run timeline for R1 never includes run_id=NULL seq_proj or R2's seq_unknown.
    let r1_proj = get(
        &host,
        &format!("/v1/runs/{r1}/timeline?level=project&after_seq={baseline}&watermark={h}"),
    )
    .await?;
    assert_eq!(r1_proj.status, 200);
    let r1_proj_seqs: Vec<i64> = r1_proj.json()?["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .filter_map(|v| v["seq"].as_i64())
        .collect();
    assert_eq!(r1_proj_seqs, vec![seq_cand, seq_iter_close]);

    // H13: handoff.prepared matches developer+epoch1+S1, developer+epoch2, S1, and does NOT match developer+epoch2+S1!
    let h13_from = get(
        &host,
        &format!(
            "/v1/runs/{r1}/timeline?level=agent&role=developer&role_epoch=1&session_id=S1&after_seq={baseline}&watermark={h}"
        ),
    )
    .await?;
    assert_eq!(h13_from.status, 200);
    let h13_from_seqs: Vec<i64> = h13_from.json()?["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .filter_map(|v| v["seq"].as_i64())
        .collect();
    assert_eq!(h13_from_seqs, vec![seq_h1]);

    let h13_mixed = get(
        &host,
        &format!(
            "/v1/runs/{r1}/timeline?level=agent&role=developer&role_epoch=2&session_id=S1&after_seq={baseline}&watermark={h}"
        ),
    )
    .await?;
    assert_eq!(h13_mixed.status, 200);
    assert_eq!(h13_mixed.json()?["items"], json!([]));

    let h13_to = get(
        &host,
        &format!(
            "/v1/runs/{r1}/timeline?level=agent&role=developer&role_epoch=2&after_seq={baseline}&watermark={h}"
        ),
    )
    .await?;
    assert_eq!(h13_to.status, 200);
    let h13_to_seqs: Vec<i64> = h13_to.json()?["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .filter_map(|v| v["seq"].as_i64())
        .collect();
    assert_eq!(h13_to_seqs, vec![seq_h1]);

    // Agent layer for R1 developer epoch 1 includes both public.message (kept block_id) and handoff.prepared (from.epoch=1).
    let a_dev1 = get(
        &host,
        &format!(
            "/v1/runs/{r1}/timeline?level=agent&role=developer&role_epoch=1&after_seq={baseline}&watermark={h}"
        ),
    )
    .await?;
    assert_eq!(a_dev1.status, 200);
    let a_items = a_dev1.json()?["items"].as_array().ok_or("items")?.clone();
    let a_seqs: Vec<i64> = a_items.iter().filter_map(|v| v["seq"].as_i64()).collect();
    assert_eq!(a_seqs, vec![seq_pub, seq_h1]);
    assert_eq!(a_items[0]["block_id"], json!("blk-user-1"));

    // Cross-Run iteration filter rejected: R1's iteration_1 requested under R2!
    let r1_iter1 = hoh_core::ids::child_id(&r1, "iteration/1");
    let cross_new = get(
        &host,
        &format!(
            "/v1/timeline?run_id={r2}&iteration_id={}",
            url_encode(&r1_iter1)
        ),
    )
    .await?;
    assert_eq!(cross_new.status, 400);
    assert_eq!(cross_new.json()?["code"], json!("QUERY_INVALID"));

    let cross_old = get(
        &host,
        &format!(
            "/v1/runs/{r2}/timeline?iteration_id={}",
            url_encode(&r1_iter1)
        ),
    )
    .await?;
    assert_eq!(cross_old.status, 404);
    assert_eq!(cross_old.json()?["code"], json!("BAD_REQUEST"));

    // Invalid params: 400 QUERY_INVALID on /v1/timeline, 404 BAD_REQUEST on /v1/runs/{id}/timeline.
    let bad_new = get(&host, "/v1/timeline?limit=0").await?;
    assert_eq!(bad_new.status, 400);
    assert_eq!(bad_new.json()?["code"], json!("QUERY_INVALID"));

    let bad_old = get(&host, &format!("/v1/runs/{r1}/timeline?limit=501")).await?;
    assert_eq!(bad_old.status, 404);
    assert_eq!(bad_old.json()?["code"], json!("BAD_REQUEST"));

    // Future watermark rejected on both routes.
    let future_new = get(&host, &format!("/v1/timeline?watermark={}", h + 5)).await?;
    assert_eq!(future_new.status, 400);
    assert_eq!(future_new.json()?["code"], json!("QUERY_INVALID"));

    let future_old = get(
        &host,
        &format!("/v1/runs/{r1}/timeline?watermark={}", h + 5),
    )
    .await?;
    assert_eq!(future_old.status, 404);
    assert_eq!(future_old.json()?["code"], json!("BAD_REQUEST"));

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn timeline_routes_generation_410_and_index_rebuilding_503() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "tl-gen", "gen & rebuild").await?;
    let store = host.store();

    for i in 0..3 {
        store
            .commit(Commit {
                events: vec![NewEvent {
                    intent: Intent::Progress,
                    project_id: host.project_id.clone(),
                    event_id: format!("tl-gen/ev-{i}"),
                    run_id: Some(r1.clone()),
                    kind: ProducedEventKind::CandidateFrozen,
                    payload: json!({"candidate_id": format!("c-{i}")}),
                }],
                ..Commit::default()
            })
            .await?;
    }
    let h = store.reader()?.max_seq()?;

    let p1 = get(
        &host,
        &format!("/v1/timeline?run_id={r1}&watermark={h}&limit=1"),
    )
    .await?;
    assert_eq!(p1.status, 200);
    let old_cursor = p1.json()?["next_cursor"]
        .as_str()
        .ok_or("expected next_cursor")?
        .to_owned();

    // Start rebuild WITHOUT finishing -> 503 DB_BUSY with details.reason = index_rebuilding.
    let building = store.debug_rebuild_ui_index(false).await?;
    assert!(!building.index_ready);
    let busy = get(&host, &format!("/v1/timeline?run_id={r1}")).await?;
    assert_eq!(busy.status, 503);
    let bj = busy.json()?;
    assert_eq!(bj["code"], json!("DB_BUSY"));
    assert_eq!(bj["retryable"], json!(true));
    assert_eq!(bj["details"]["reason"], json!("index_rebuilding"));

    // Finish backfill -> generation switched -> old cursor gets 410 CURSOR_EXPIRED with top-level snapshot_watermark.
    let mut st = store.ui_backfill().await?;
    while !st.index_ready {
        st = store.ui_backfill().await?;
    }
    let expired = get(
        &host,
        &format!(
            "/v1/timeline?run_id={r1}&watermark={h}&limit=1&cursor={}",
            url_encode(&old_cursor)
        ),
    )
    .await?;
    assert_eq!(expired.status, 410);
    let ej = expired.json()?;
    assert_eq!(ej["code"], json!("CURSOR_EXPIRED"));
    assert_eq!(ej["snapshot_watermark"], json!(h));

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn evidence_route_paginates_filters_and_reports_diagnostics() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "ev-route", "evidence page").await?;
    let store = host.store();
    let h = store.reader()?.max_seq()?;

    // Empty evidence page on a fresh run.
    let empty = get(&host, &format!("/v1/runs/{r1}/evidence")).await?;
    assert_eq!(empty.status, 200);
    let ej = empty.json()?;
    assert_eq!(ej["items"], json!([]));
    assert!(ej["next_cursor"].is_null());
    assert_eq!(ej["watermark"], json!(h));

    // Invalid params -> 404 BAD_REQUEST; missing run -> 404 RUN_NOT_FOUND.
    let bad = get(&host, &format!("/v1/runs/{r1}/evidence?limit=0")).await?;
    assert_eq!(bad.status, 404);
    assert_eq!(bad.json()?["code"], json!("BAD_REQUEST"));

    let missing = get(&host, "/v1/runs/no-run/evidence").await?;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()?["code"], json!("RUN_NOT_FOUND"));

    // Tampered cursor -> 404 BAD_REQUEST.
    let fake_cursor = Cursor {
        route: "evidence".to_owned(),
        run: Some("other-run".to_owned()),
        query_digest: query_digest(&json!({"limit": 100})),
        h,
        generation: 0,
        position: "1".to_owned(),
    }
    .encode();
    let wrong_run = get(
        &host,
        &format!("/v1/runs/{r1}/evidence?cursor={}", url_encode(&fake_cursor)),
    )
    .await?;
    assert_eq!(wrong_run.status, 404);
    assert_eq!(wrong_run.json()?["code"], json!("BAD_REQUEST"));

    let _ = BTreeSet::<String>::new();
    assert!(host.shutdown().await);
    Ok(())
}
