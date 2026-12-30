//! M4-T03 slice 5 part 1 integration tests: typed timeline, evidence, inputs queries,
//! bounded artifact search, and byte-bounded SSE (REQ-064, REQ-013, CR-028 §2/C3).

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::lifecycle::InputState;
#[cfg(debug_assertions)]
use hoh_core::persistence::DebugUnknownEvent;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{
    Commit, Cursor, FaultHooks, InputMove, Intent, NewEvent, NewInput, PersistError,
    TimelineFilter, query_digest, sse_event_bytes,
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

/// The cursor of a page's continuation: the field is there, null at the end and else a string (T10S4A-R-108).
fn next_cursor(page: &Value) -> R<Option<String>> {
    match page.get("next_cursor") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(cursor)) => Ok(Some(cursor.clone())),
        other => Err(format!("next_cursor: {other:?}").into()),
    }
}

/// The rows that a read must leave as they were (S4 R3.4).
fn written(project: &Path) -> R<String> {
    rows_of(
        &project.join(".hoh/state.db"),
        &["events", "input_queue", "commands", "attempts"],
    )
}

#[tokio::test]
async fn test_064_01_inputs_pages_fixed_h() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let run_id = start_run_cmd(&host, "inputs-fixed-h", "inputs paging test").await?;
    let store = host.store();

    // Seed distinct known positive role_epochs per role so enqueue_input records real distinct epochs.
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT OR REPLACE INTO role_bindings(run_id, role, agent, role_epoch, config_revision, state, bound_at) VALUES
               ('{run_id}', 'developer', 'claude', 2, 1, 'ACTIVE', '2026-11-26T00:00:00Z'),
               ('{run_id}', 'commander', 'codex',  1, 1, 'ACTIVE', '2026-11-26T00:00:00Z'),
               ('{run_id}', 'qa',        'pi',     3, 1, 'ACTIVE', '2026-11-26T00:00:00Z'),
               ('{run_id}', 'reviewer',  'codex',  4, 1, 'ACTIVE', '2026-11-26T00:00:00Z');"
        ),
    )?;

    // Enqueue 4 inputs with distinct roles/epochs and move them into QUEUED (with reserve/release/re-reserve),
    // DELIVERED, APPLIED, and REJECTED (including a run_id-NULL project-scoped input.rejected per Q10!).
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

    // inp-1: reserve on att-1 -> release -> re-reserve on att-2 (stays QUEUED at H).
    let h_reserved = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "inp-1/reserved/att-1".to_owned(),
                run_id: Some(run_id.clone()),
                kind: ProducedEventKind::InputReserved,
                payload: json!({
                    "input_id": "inp-1",
                    "attempt_id": "att-1",
                    "boundary": "next_attempt",
                }),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];
    let h_released = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "inp-1/released/att-1".to_owned(),
                run_id: Some(run_id.clone()),
                kind: ProducedEventKind::InputReleased,
                payload: json!({
                    "input_id": "inp-1",
                    "attempt_id": "att-1",
                    "reason": "attempt_not_started",
                }),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "inp-1/reserved/att-2".to_owned(),
                run_id: Some(run_id.clone()),
                kind: ProducedEventKind::InputReserved,
                payload: json!({
                    "input_id": "inp-1",
                    "attempt_id": "att-2",
                    "boundary": "next_attempt",
                }),
            }],
            ..Commit::default()
        })
        .await?;

    // inp-2 -> DELIVERED on turn boundary (commander, epoch 1).
    let seq_inp2_deliv = store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "inp-2/delivered".to_owned(),
                run_id: Some(run_id.clone()),
                kind: ProducedEventKind::InputDelivered,
                payload: json!({
                    "input_id": "inp-2",
                    "from": "QUEUED",
                    "to": "DELIVERED",
                    "boundary": "turn",
                    "attempt_id": "att-cmd-1",
                }),
            }],
            ..Commit::default()
        })
        .await?
        .event_seqs[0];

    // inp-3 -> reserved on att-qa-1, then DELIVERED -> APPLIED (qa, epoch 3).
    store
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: "inp-3/reserved/att-qa-1".to_owned(),
                run_id: Some(run_id.clone()),
                kind: ProducedEventKind::InputReserved,
                payload: json!({
                    "input_id": "inp-3",
                    "attempt_id": "att-qa-1",
                    "boundary": "next_attempt",
                }),
            }],
            ..Commit::default()
        })
        .await?;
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
    let seq_inp4_rej = store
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
        .await?
        .event_seqs[0];

    let h = store.reader()?.max_seq()?;

    // The first page and its continuation, read before the transition (S4 R3.4). No GET came before this base.
    let rows_before = written(dir.path())?;
    let first_url = format!("/v1/runs/{run_id}/inputs?watermark={h}&limit=2");
    let first_before = get(&host, &first_url).await?.json()?;
    let next_url = format!(
        "{first_url}&cursor={}",
        url_encode(&next_cursor(&first_before)?.ok_or("cursor")?)
    );
    let next_before = get(&host, &next_url).await?.json()?;
    assert_eq!(get(&host, &next_url).await?.json()?, next_before);
    assert_eq!(written(dir.path())?, rows_before, "a read wrote");

    // Commit a transition AFTER H: inp-1 moves to DELIVERED; must NOT affect pages at H!
    store
        .move_input(InputMove {
            input_id: "inp-1".to_owned(),
            from: InputState::Queued,
            to: InputState::Delivered,
            reason: None,
        })
        .await?;
    let h_after = store.reader()?.max_seq()?;
    let rows_after = written(dir.path())?;
    assert_ne!(rows_after, rows_before, "the transition wrote");

    // Pre-H snapshots capture exact reserve -> release transitions and identity fields.
    let at_reserved = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h_reserved}&limit=10"),
    )
    .await?
    .json()?;
    let inp1_res = &at_reserved["items"][0];
    assert_eq!(inp1_res["input_id"], json!("inp-1"));
    assert_eq!(inp1_res["state"], json!("QUEUED"));
    assert_eq!(inp1_res["role"], json!("developer"));
    assert_eq!(inp1_res["role_epoch"], json!(2));
    assert_eq!(inp1_res["boundary"], json!("next_attempt"));
    assert_eq!(inp1_res["attempt_id"], json!("att-1"));

    let at_released = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h_released}&limit=10"),
    )
    .await?
    .json()?;
    let inp1_rel = &at_released["items"][0];
    assert_eq!(inp1_rel["input_id"], json!("inp-1"));
    assert_eq!(inp1_rel["state"], json!("QUEUED"));
    assert_eq!(inp1_rel["role"], json!("developer"));
    assert_eq!(inp1_rel["role_epoch"], json!(2));
    assert!(inp1_rel["attempt_id"].is_null());

    // Paginate at fixed H with limit=2.
    let p1_reply = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h}&limit=2"),
    )
    .await?;
    assert_eq!(p1_reply.status, 200, "p1: {:?}", p1_reply.json());
    let p1 = p1_reply.json()?;
    assert_eq!(p1["watermark"], json!(h));
    assert_eq!(
        p1, first_before,
        "the first page at H, across the transition"
    );
    let items1 = p1["items"].as_array().ok_or("items1 array")?;
    assert_eq!(items1.len(), 2);
    let c1 = next_cursor(&p1)?.ok_or("expected next_cursor on page 1")?;

    // Replaying cursor / page 1 yields byte-identical JSON items.
    let p1_again = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h}&limit=2"),
    )
    .await?;
    assert_eq!(p1_again.json()?, p1);

    let p2_url = format!(
        "/v1/runs/{run_id}/inputs?watermark={h}&limit=2&cursor={}",
        url_encode(&c1)
    );
    let p2_reply = get(&host, &p2_url).await?;
    assert_eq!(p2_reply.status, 200, "p2: {:?}", p2_reply.json());
    let p2 = p2_reply.json()?;
    assert_eq!(p2["watermark"], json!(h));
    assert_eq!(
        p2, next_before,
        "the continuation at H, across the transition"
    );
    let items2 = p2["items"].as_array().ok_or("items2 array")?;
    assert_eq!(items2.len(), 2);
    assert_eq!(
        next_cursor(&p2)?,
        None,
        "last page next_cursor must be null"
    );

    // Replaying c1 yields identical page 2.
    let p2_again = get(&host, &p2_url).await?;
    assert_eq!(p2_again.json()?, p2);

    // Union has exact 4 distinct items in stable (accept_seq, input_id) order with H-accurate
    // states, roles, role_epochs, boundaries, attempts, and source references.
    let all: Vec<&Value> = items1.iter().chain(items2.iter()).collect();
    let ids: Vec<&str> = all.iter().filter_map(|v| v["input_id"].as_str()).collect();
    assert_eq!(ids, vec!["inp-1", "inp-2", "inp-3", "inp-4"]);
    let states: Vec<&str> = all.iter().filter_map(|v| v["state"].as_str()).collect();
    assert_eq!(
        states,
        vec!["QUEUED", "DELIVERED", "APPLIED", "REJECTED"],
        "inp-1 must remain QUEUED at H despite post-H transition, and inp-4 must fold run_id-NULL input.rejected (Q10)"
    );

    // Per-item identity, boundary, attempt, and source assertions (M4T03S5-103).
    assert_eq!(all[0]["role"], json!("developer"));
    assert_eq!(all[0]["role_epoch"], json!(2));
    assert_eq!(all[0]["boundary"], json!("next_attempt"));
    assert_eq!(all[0]["attempt_id"], json!("att-2"));
    assert!(all[0]["rejection_reason"].is_null());
    assert!(all[0]["rejection_source"].is_null());
    assert_eq!(all[0]["accept_source"]["kind"], json!("input.queued"));
    assert_eq!(all[0]["state_source"]["kind"], json!("input.queued"));

    assert_eq!(all[1]["role"], json!("commander"));
    assert_eq!(all[1]["role_epoch"], json!(1));
    assert_eq!(all[1]["boundary"], json!("turn"));
    assert_eq!(all[1]["attempt_id"], json!("att-cmd-1"));
    assert!(all[1]["rejection_source"].is_null());
    assert_eq!(all[1]["state_source"]["event_seq"], json!(seq_inp2_deliv));
    assert_eq!(all[1]["state_source"]["event_id"], json!("inp-2/delivered"));
    assert_eq!(all[1]["state_source"]["kind"], json!("input.delivered"));

    assert_eq!(all[2]["role"], json!("qa"));
    assert_eq!(all[2]["role_epoch"], json!(3));
    assert_eq!(all[2]["boundary"], json!("next_attempt"));
    assert_eq!(all[2]["attempt_id"], json!("att-qa-1"));
    assert!(all[2]["rejection_source"].is_null());
    assert_eq!(all[2]["state_source"]["kind"], json!("input.moved"));

    assert_eq!(all[3]["role"], json!("reviewer"));
    assert_eq!(all[3]["role_epoch"], json!(4));
    assert_eq!(all[3]["boundary"], json!("next_attempt"));
    assert_eq!(all[3]["rejection_reason"], json!("STALE_ROLE_EPOCH"));
    let expected_rej_src = json!({
        "event_seq": seq_inp4_rej,
        "event_id": "inp-4/project-scoped-rejected",
        "kind": "input.rejected",
    });
    assert_eq!(all[3]["rejection_source"], expected_rej_src);
    assert_eq!(all[3]["state_source"], expected_rej_src);

    // Post-H watermark sees inp-1 as DELIVERED while preserving its known role/role_epoch.
    let after = get(
        &host,
        &format!("/v1/runs/{run_id}/inputs?watermark={h_after}&limit=10"),
    )
    .await?
    .json()?;
    assert_eq!(after["items"][0]["input_id"], json!("inp-1"));
    assert_eq!(after["items"][0]["state"], json!("DELIVERED"));
    assert_eq!(after["items"][0]["role"], json!("developer"));
    assert_eq!(after["items"][0]["role_epoch"], json!(2));
    assert_eq!(after["items"][0]["boundary"], json!("next_attempt"));
    assert_eq!(
        after["items"][0]["state_source"]["kind"],
        json!("input.moved")
    );

    // The reads left the events, the queue, the commands and the attempts as they were (S4 R3.4).
    assert_eq!(written(dir.path())?, rows_after, "a read wrote");

    assert!(host.shutdown().await);
    Ok(())
}

/// FLAKE-129: getRun names the attempts that run for a running task under their role's present binding, in the read that
/// says the bindings; its `active_roles` are those attempts' roles, each once.
#[tokio::test]
async fn test_011_02_get_run_lists_the_attempts_that_run_under_the_present_bindings() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let run = start_run_cmd(&host, "active-attempts", "goal").await?;
    let attempts = |reply: Reply| -> R<(Value, Value)> {
        assert_eq!(reply.status, 200);
        let projection = reply.json()?["projection"].take();
        Ok((
            projection["active_roles"].clone(),
            projection["active_attempts"].clone(),
        ))
    };
    let path = format!("/v1/runs/{run}");
    assert_eq!(attempts(get(&host, &path).await?)?, (json!([]), json!([])));
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('sa','{project}',printf('%064d',1),7);
             INSERT OR REPLACE INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES
               ('{run}','developer','codex',NULL,2,1,'2026-12-27T00:00:00Z'),
               ('{run}','qa','claude',NULL,1,1,'2026-12-27T00:00:00Z'),
               ('{run}','reviewer','claude',NULL,1,1,'2026-12-27T00:00:00Z');
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
               ('old','{run}','sa','RUNNING','developer',0,1),('d1','{run}','sa','RUNNING','developer',0,2),
               ('d2','{run}','sa','RUNNING','developer',0,3),('q','{run}','sa','RUNNING','qa',0,4),
               ('r','{run}','sa','RUNNING','reviewer',0,5);
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES
               ('of-epoch-1','old','RUNNING',1,1,1),('A2','d1','RUNNING',2,1,1),('A3','d2','RUNNING',2,1,1),
               ('over','q','SETTLED',1,1,1),('Q','q','RUNNING',1,1,1),('starts','r','STARTING',1,1,1);",
            project = host.project_id
        ),
    )?;
    let (roles, listed) = attempts(get(&host, &path).await?)?;
    assert_eq!(roles, json!(["developer", "qa"]));
    let of =
        |role: &str, epoch: i64, id: &str| json!({"role":role,"role_epoch":epoch,"attempt_id":id});
    assert_eq!(
        listed,
        json!([
            of("developer", 2, "A2"),
            of("developer", 2, "A3"),
            of("qa", 1, "Q")
        ])
    );
    assert!(host.shutdown().await);
    Ok(())
}

/// S4 R3.9: the page `Reader::timeline_page_work` answers is the one the route gives, over the same store, and beside it
/// what its statements did: the payloads decoded, never more than 500, and no full-scan step.
#[tokio::test]
async fn test_064_01_a_page_with_its_work_is_the_page_the_route_gives() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let run = start_run_cmd(&host, "page-work", "goal").await?;
    for n in 0..5 {
        host.store()
            .enqueue_input(NewInput {
                input_id: format!("w{n}"),
                run_id: run.clone(),
                kind: "STEER".to_owned(),
                target_role: Some("developer".to_owned()),
                payload: json!({"text": n}),
            })
            .await?;
    }
    let reader = host.store().reader()?;
    let h = reader.max_seq()?;
    for (limit, iteration) in [
        (2, None),
        (500, None),
        (500, Some(format!("{run}/iteration/1"))),
    ] {
        let mut filter = TimelineFilter {
            run_id: Some(run.clone()),
            iteration_id: iteration,
            watermark: Some(h),
            limit,
            ..Default::default()
        };
        let mut pages = 0;
        loop {
            let mut path = format!("/v1/runs/{run}/timeline?watermark={h}&limit={limit}");
            for (name, value) in [
                ("iteration_id", &filter.iteration_id),
                ("cursor", &filter.cursor),
            ] {
                if let Some(value) = value {
                    path += &format!("&{name}={}", url_encode(value));
                }
            }
            let route = get(&host, &path).await?;
            assert_eq!(route.status, 200, "{path}");
            let (page, decoded, fullscan_steps) = reader
                .timeline_page_work("run_timeline", &filter)
                .map_err(|e| format!("{path}: {e:?}"))?;
            assert_eq!(serde_json::to_value(&page)?, route.json()?, "{path}");
            assert!(!page.items.is_empty(), "{path}");
            assert!(
                (page.items.len()..=500).contains(&decoded),
                "{path}: {decoded}"
            );
            assert_eq!(fullscan_steps, 0, "{path}");
            pages += 1;
            filter.cursor = page.next_cursor;
            if filter.cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages > 1, limit == 2, "{pages} pages of {limit}");
    }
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
    let cursor = next_cursor(&p1.json()?)?.ok_or("expected next_cursor")?;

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

    // A cursor of another query -> 404 BAD_REQUEST (S4 R3.4): this one with an input_id, the timeline's here, this one there.
    let timeline = get(
        &host,
        &format!("/v1/runs/{r1}/timeline?watermark={h}&limit=1"),
    )
    .await?;
    assert_eq!(timeline.status, 200, "{:?}", timeline.json());
    let timeline = timeline.json()?["next_cursor"]
        .as_str()
        .ok_or("a timeline of more than one item")?
        .to_owned();
    for (name, url) in [
        (
            "input_id",
            format!(
                "/v1/runs/{r1}/inputs?watermark={h}&limit=1&input_id=i2&cursor={}",
                url_encode(&cursor)
            ),
        ),
        (
            "timeline",
            format!(
                "/v1/runs/{r1}/inputs?watermark={h}&limit=1&cursor={}",
                url_encode(&timeline)
            ),
        ),
        (
            "inputs",
            format!(
                "/v1/runs/{r1}/timeline?watermark={h}&limit=1&cursor={}",
                url_encode(&cursor)
            ),
        ),
    ] {
        let other = get(&host, &url).await?;
        assert_eq!(other.status, 404, "{name}: {:?}", other.json());
        assert_eq!(other.json()?["code"], json!("BAD_REQUEST"), "{name}");
    }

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

#[cfg(debug_assertions)]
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
    let rows = written(dir.path())?;
    let mut before_items = Vec::new();
    let p1 = get(
        &host,
        &format!("/v1/runs/{r1}/inputs?watermark={h}&limit=1"),
    )
    .await?;
    assert_eq!(p1.status, 200);
    let p1j = p1.json()?;
    let old_cursor = next_cursor(&p1j)?.ok_or("cursor")?;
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
        cur = next_cursor(&j)?;
    }
    assert_eq!(written(dir.path())?, rows, "a read wrote");

    // Rebuild UI index at the same H via the production rebuild function (debug hook).
    let rebuilt = store.debug_rebuild_ui_index(true).await?;
    assert!(rebuilt.index_ready);
    assert!(rebuilt.generation > 1);

    // Old-generation cursor -> 410 CURSOR_EXPIRED with top-level snapshot_watermark.
    let rows = written(dir.path())?;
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
        assert_eq!(
            j["watermark"],
            json!(h),
            "every page after the rebuild is of the same snapshot"
        );
        assert_eq!(
            j["items"].as_array().map(Vec::len),
            Some(1),
            "a page is within its limit"
        );
        after_items.extend(j["items"].as_array().ok_or("items")?.clone());
        next = next_cursor(&j)?;
        if next.is_none() {
            break;
        }
    }
    assert_eq!(written(dir.path())?, rows, "a read after the rebuild wrote");
    let ids: Vec<_> = after_items.iter().map(|i| i["input_id"].clone()).collect();
    assert_eq!(ids, ["g1", "g2", "g3"], "the pages go up to the last input");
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
    assert_eq!(next_cursor(&body)?, None);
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
    assert_eq!(next_cursor(&last_j)?, None);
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

    seed_timeline_candidate(&dir.path().join(".hoh/state.db"), &r1, "cand-1")?;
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
    #[cfg(debug_assertions)]
    let seq_unknown = Some(
        store
            .debug_commit_unknown_event(DebugUnknownEvent {
                project_id: host.project_id.clone(),
                event_id: "tl/unknown".to_owned(),
                run_id: Some(r2.clone()),
                kind: "fixture.unknown".to_owned(),
                payload: json!({"note": "future kind"}),
            })
            .await?,
    );
    #[cfg(not(debug_assertions))]
    let seq_unknown: Option<i64> = None;

    let h = store.reader()?.max_seq()?;

    // Project timeline (level=project, after_seq=baseline, watermark=h): includes seq_proj, seq_cand, seq_iter_close, (and seq_unknown in debug); excludes seq_pub and seq_h1.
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
    let mut expected_proj = vec![seq_proj, seq_cand, seq_iter_close];
    if let Some(u) = seq_unknown {
        expected_proj.push(u);
        // CR044-105 adds a public project-scoped diagnostic for this unknown source.
        // Preserve every original classification assertion and verify the additional fact.
        let diagnostics = store.reader()?.events_after(u, 10)?;
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.kind.as_str(), "runner.diagnostic");
        assert_eq!(diagnostic.payload["reason"], "ui_index_invalid");
        assert_eq!(diagnostic.payload["source_seq"], u);
        expected_proj.push(diagnostic.seq);
    }
    assert_eq!(proj_seqs, expected_proj);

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

#[cfg(debug_assertions)]
#[tokio::test]
async fn timeline_routes_generation_410_and_index_rebuilding_503() -> R {
    let dir = tempfile::tempdir()?;
    let index_gate = CommitBarrier::new();
    let mut cfg = config(dir.path());
    cfg.store.faults = std::sync::Arc::new(IndexBarrier(index_gate.clone()));
    let host = Host::start(cfg).await?;
    let r1 = start_run_cmd(&host, "tl-gen", "gen & rebuild").await?;
    let store = host.store();

    for i in 0..3 {
        seed_timeline_candidate(&dir.path().join(".hoh/state.db"), &r1, &format!("c-{i}"))?;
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

    // CR-044 replaces the old "every rebuild is 503" assertion: an existing healthy
    // active v4 generation remains a valid snapshot until the atomic replacement.
    // The no-serving-generation 503 case is independently covered by the persistence routes.
    index_gate.arm();
    let release_index = ReleaseIndex(index_gate.clone());
    let building = store.debug_rebuild_ui_index(false).await?;
    assert!(!building.index_ready);
    let serving = store.reader()?.ui_serving_index_status(h)?;
    assert!(serving.index_ready);
    assert_ne!(serving.generation, building.generation);
    let available = get(&host, &format!("/v1/timeline?run_id={r1}")).await?;
    assert_eq!(available.status, 200);
    assert_eq!(get(&host, &format!("/v1/runs/{r1}")).await?.status, 200);
    let old_still_serves = get(
        &host,
        &format!(
            "/v1/timeline?run_id={r1}&watermark={h}&limit=1&cursor={}",
            url_encode(&old_cursor)
        ),
    )
    .await?;
    assert_eq!(old_still_serves.status, 200);

    // Simulate the no-serving-v4 topology while the real Host is paused at its batch boundary.
    // T02 owns projection.ui rendering; this slice proves the getRun/reader/page API boundary.
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "UPDATE ui_index_generations SET active=0 WHERE generation={};",
            serving.generation
        ),
    )?;
    assert!(!store.reader()?.ui_serving_index_status(h)?.index_ready);
    assert_eq!(get(&host, &format!("/v1/runs/{r1}")).await?.status, 200);
    for route in [
        format!("/v1/timeline?run_id={r1}"),
        format!("/v1/runs/{r1}/inputs"),
        format!("/v1/runs/{r1}/evidence"),
    ] {
        let unavailable = get(&host, &route).await?;
        assert_eq!(unavailable.status, 503, "{route}: {:?}", unavailable.json());
        assert_eq!(unavailable.json()?["details"]["reason"], "index_rebuilding");
    }
    drop(release_index);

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

/// Every row of `tables`, as another process reads them.
fn rows_of(db: &Path, tables: &[&str]) -> R<String> {
    let out = std::process::Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys; c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True, timeout=10); \
             [print(t, r) for t in sys.argv[2:] for r in c.execute(f'SELECT * FROM {t} ORDER BY 1')]",
        ])
        .arg(db)
        .args(tables)
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn seed_sql(db: &Path, sql: &str) -> R {
    let status = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import sqlite3, sys\n\
             conn = sqlite3.connect(sys.argv[1], timeout=10.0)\n\
             conn.executescript(sys.argv[2])\n\
             conn.commit()\n\
             conn.close()\n",
        )
        .arg(db)
        .arg(sql)
        .status()?;
    if !status.success() {
        return Err(format!("seed_sql failed with {status}").into());
    }
    Ok(())
}

fn register_raw_artifact(
    project: &Path,
    artifact_id: &str,
    bytes: &[u8],
    mime: &str,
) -> R<(String, std::path::PathBuf)> {
    let sha = hoh_core::objects::put(project, bytes)?;
    let rel = hoh_core::objects::relative_path(&sha);
    let db = project.join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
             VALUES('{artifact_id}', '{sha}', '{rel}', {}, '{mime}');",
            bytes.len()
        ),
    )?;
    Ok((sha.to_string(), project.join(&rel)))
}

struct RestoreMode {
    path: std::path::PathBuf,
    mode: u32,
}

impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

#[tokio::test]
async fn artifact_search_streams_over_8mib_overlap_and_resumes_limit_one() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;

    // Build a > 9 MiB valid UTF-8 text artifact:
    // - "aaaa" at offset 0 (overlapping matches for "aa" at 0, 1, 2)
    // - emoji + CJK surrounding "中文X" near offset 20
    // - "跨界Y" (7 UTF-8 bytes) starting at 8 MiB - 3 (straddling the 8 MiB window boundary!)
    // - another "跨界Y" at 9 MiB + 100
    const EIGHT_MIB: usize = 8 * 1024 * 1024;
    const TOTAL_LEN: usize = 9 * 1024 * 1024 + 256;
    let mut buf = vec![b'z'; TOTAL_LEN];
    buf[0..4].copy_from_slice(b"aaaa");
    let emoji_block = "🙂👍🏽前导中文X后继👩‍💻".as_bytes();
    let cjk_offset = 20 + "🙂👍🏽前导".len();
    buf[20..20 + emoji_block.len()].copy_from_slice(emoji_block);

    let boundary_needle = "跨界Y"; // 7 UTF-8 bytes
    let boundary_pos = EIGHT_MIB - 3;
    buf[boundary_pos..boundary_pos + boundary_needle.len()]
        .copy_from_slice(boundary_needle.as_bytes());
    let tail_pos = 9 * 1024 * 1024 + 100;
    buf[tail_pos..tail_pos + boundary_needle.len()].copy_from_slice(boundary_needle.as_bytes());

    let (_sha, _) = register_raw_artifact(dir.path(), "art-big-text", &buf, "text/plain")?;

    // 1. Overlapping literal search for "aa" with limit=1 must report offsets 0, 1, 2 (resuming at last_start + 1).
    let mut aa_offsets = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        pages += 1;
        assert!(pages < 10, "too many pages for aa search");
        let path = match &cursor {
            None => "/v1/artifacts/art-big-text/search?query=aa&limit=1".to_owned(),
            Some(c) => format!(
                "/v1/artifacts/art-big-text/search?query=aa&limit=1&cursor={}",
                url_encode(c)
            ),
        };
        let resp = get(&host, &path).await?;
        assert_eq!(
            resp.status,
            200,
            "body: {}",
            String::from_utf8_lossy(&resp.body)
        );
        let j = resp.json()?;
        for item in j["items"].as_array().ok_or("items array")? {
            let off = item["byte_offset"].as_u64().ok_or("byte_offset")? as usize;
            let len = item["length"].as_u64().ok_or("length")? as usize;
            let ctx = item["context"].as_str().ok_or("context")?;
            assert_eq!(len, 2);
            assert!(ctx.len() <= 256);
            assert!(ctx.contains("aa"));
            aa_offsets.push(off);
        }
        cursor = j["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(aa_offsets, vec![0, 1, 2]);

    // 2. Match straddling the 8 MiB window boundary ("跨界Y" at 8 MiB - 3):
    // First call scans <= 8 MiB -> empty items + continuation cursor; second call carries overlap tail and finds both!
    let q_cross = url_encode(boundary_needle);
    let w1 = get(
        &host,
        &format!("/v1/artifacts/art-big-text/search?query={q_cross}&limit=10"),
    )
    .await?;
    assert_eq!(
        w1.status,
        200,
        "body: {}",
        String::from_utf8_lossy(&w1.body)
    );
    let w1j = w1.json()?;
    assert_eq!(w1j["items"], json!([]));
    let c1 = w1j["next_cursor"]
        .as_str()
        .ok_or("expected continuation cursor after first 8 MiB window")?
        .to_owned();

    let w2 = get(
        &host,
        &format!(
            "/v1/artifacts/art-big-text/search?query={q_cross}&limit=10&cursor={}",
            url_encode(&c1)
        ),
    )
    .await?;
    assert_eq!(w2.status, 200);
    let w2j = w2.json()?;
    let cross_offsets: Vec<usize> = w2j["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .map(|it| {
            it["byte_offset"]
                .as_u64()
                .ok_or("byte_offset")
                .map(|v| v as usize)
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(cross_offsets, vec![boundary_pos, tail_pos]);
    assert!(w2j["next_cursor"].is_null());

    // Replay c1 -> identical deterministic page.
    let w2_replay = get(
        &host,
        &format!(
            "/v1/artifacts/art-big-text/search?query={q_cross}&limit=10&cursor={}",
            url_encode(&c1)
        ),
    )
    .await?;
    assert_eq!(w2_replay.status, 200);
    assert_eq!(w2_replay.json()?, w2j);

    // 3. Same boundary match with limit=1 must yield boundary_pos first, then resume and yield tail_pos without skipping.
    let mut cross_one = Vec::new();
    let mut cur: Option<String> = None;
    for _ in 0..8 {
        let path = match &cur {
            None => format!("/v1/artifacts/art-big-text/search?query={q_cross}&limit=1"),
            Some(c) => format!(
                "/v1/artifacts/art-big-text/search?query={q_cross}&limit=1&cursor={}",
                url_encode(c)
            ),
        };
        let r = get(&host, &path).await?;
        assert_eq!(r.status, 200);
        let j = r.json()?;
        for item in j["items"].as_array().ok_or("items")? {
            let ctx = item["context"].as_str().ok_or("context")?;
            assert!(ctx.len() <= 256);
            assert!(ctx.contains(boundary_needle));
            cross_one.push(item["byte_offset"].as_u64().ok_or("byte_offset")? as usize);
        }
        cur = j["next_cursor"].as_str().map(str::to_owned);
        if cur.is_none() {
            break;
        }
    }
    assert_eq!(cross_one, vec![boundary_pos, tail_pos]);

    // 4. Grapheme-aligned context around emoji/CJK match ("中文X").
    let q_cjk = url_encode("中文X");
    let r_cjk = get(
        &host,
        &format!("/v1/artifacts/art-big-text/search?query={q_cjk}&limit=1"),
    )
    .await?;
    assert_eq!(r_cjk.status, 200);
    let r_cjk_j = r_cjk.json()?;
    let item = &r_cjk_j["items"][0];
    assert_eq!(item["byte_offset"], json!(cjk_offset));
    assert_eq!(item["length"], json!("中文X".len()));
    let ctx = item["context"].as_str().ok_or("context")?;
    assert!(ctx.len() <= 256);
    assert!(ctx.contains("中文X"));

    // 5. No matches returns empty items across windows until next_cursor is null.
    let mut empty_cur: Option<String> = None;
    let mut windows = 0;
    loop {
        windows += 1;
        assert!(windows < 6);
        let path = match &empty_cur {
            None => "/v1/artifacts/art-big-text/search?query=NO_MATCH_NEEDLE".to_owned(),
            Some(c) => format!(
                "/v1/artifacts/art-big-text/search?query=NO_MATCH_NEEDLE&cursor={}",
                url_encode(c)
            ),
        };
        let r = get(&host, &path).await?;
        assert_eq!(r.status, 200);
        let j = r.json()?;
        assert_eq!(j["items"], json!([]));
        empty_cur = j["next_cursor"].as_str().map(str::to_owned);
        if empty_cur.is_none() {
            break;
        }
    }
    assert_eq!(windows, 2);

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn artifact_search_validates_errors_400_404_409_422_503() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;

    // Valid text artifact.
    let (_ok_sha, _) = register_raw_artifact(
        dir.path(),
        "art-valid",
        b"alpha beta alpha gamma alpha",
        "text/plain",
    )?;

    // 400 QUERY_INVALID parameter checks.
    for (url, expected_param) in [
        ("/v1/artifacts/art-valid/search", "query"),
        ("/v1/artifacts/art-valid/search?query=", "query"),
        (
            &format!("/v1/artifacts/art-valid/search?query={}", "x".repeat(257)),
            "query",
        ),
        ("/v1/artifacts/art-valid/search?query=a&limit=0", "limit"),
        ("/v1/artifacts/art-valid/search?query=a&limit=101", "limit"),
        ("/v1/artifacts/art-valid/search?query=a&limit=abc", "limit"),
        (
            "/v1/artifacts/art-valid/search?query=a&unknown=1&other=2",
            "unknown",
        ),
    ] {
        let r = get(&host, url).await?;
        assert_eq!(r.status, 400, "url={url}");
        let j = r.json()?;
        assert_eq!(j["code"], json!("QUERY_INVALID"), "url={url}");
        assert_eq!(j["details"]["param"], json!(expected_param), "url={url}");
    }

    // Cursor mismatch / tamper -> 400 QUERY_INVALID (param=cursor).
    let p1 = get(&host, "/v1/artifacts/art-valid/search?query=alpha&limit=1").await?;
    assert_eq!(p1.status, 200);
    let cur = p1.json()?["next_cursor"]
        .as_str()
        .ok_or("expected next_cursor")?
        .to_owned();
    let wrong_q = get(
        &host,
        &format!(
            "/v1/artifacts/art-valid/search?query=beta&limit=1&cursor={}",
            url_encode(&cur)
        ),
    )
    .await?;
    assert_eq!(wrong_q.status, 400);
    assert_eq!(wrong_q.json()?["code"], json!("QUERY_INVALID"));
    assert_eq!(wrong_q.json()?["details"]["param"], json!("cursor"));

    let mut tampered = cur.clone();
    tampered.push('A');
    let bad_cur = get(
        &host,
        &format!(
            "/v1/artifacts/art-valid/search?query=alpha&limit=1&cursor={}",
            url_encode(&tampered)
        ),
    )
    .await?;
    assert_eq!(bad_cur.status, 400);
    assert_eq!(bad_cur.json()?["code"], json!("QUERY_INVALID"));
    assert_eq!(bad_cur.json()?["details"]["param"], json!("cursor"));

    // 404 ARTIFACT_NOT_FOUND: unknown_id.
    let unk = get(&host, "/v1/artifacts/no-such-art/search?query=a").await?;
    assert_eq!(unk.status, 404);
    assert_eq!(unk.json()?["code"], json!("ARTIFACT_NOT_FOUND"));
    assert_eq!(unk.json()?["details"]["reason"], json!("unknown_id"));

    // 404 ARTIFACT_NOT_FOUND: collected (tombstoned).
    let (coll_sha, coll_path) =
        register_raw_artifact(dir.path(), "art-collected", b"collected text", "text/plain")?;
    std::fs::remove_file(&coll_path)?;
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO ui_object_tombstones(object_sha256, collected_at, reason) \
             VALUES('{coll_sha}', '2026-11-26T00:00:00Z', 'unreferenced_after_grace');"
        ),
    )?;
    let coll = get(&host, "/v1/artifacts/art-collected/search?query=collected").await?;
    assert_eq!(coll.status, 404);
    assert_eq!(coll.json()?["code"], json!("ARTIFACT_NOT_FOUND"));
    assert_eq!(coll.json()?["details"]["reason"], json!("collected"));

    // 404 ARTIFACT_NOT_FOUND: missing_file.
    let (_miss_sha, miss_path) =
        register_raw_artifact(dir.path(), "art-missing", b"gone text", "text/plain")?;
    std::fs::remove_file(&miss_path)?;
    let miss = get(&host, "/v1/artifacts/art-missing/search?query=gone").await?;
    assert_eq!(miss.status, 404);
    assert_eq!(miss.json()?["code"], json!("ARTIFACT_NOT_FOUND"));
    assert_eq!(miss.json()?["details"]["reason"], json!("missing_file"));

    // 409 ARTIFACT_INVALID: hash mismatch (same length) & size mismatch, no body bytes returned.
    let (_bad_sha, bad_path) = register_raw_artifact(
        dir.path(),
        "art-hash-mismatch",
        b"SECRET_ORIGINAL_BYTES",
        "text/plain",
    )?;
    std::fs::write(&bad_path, b"TAMPERED_CHANGED_BYTE")?;
    let bad_hash = get(
        &host,
        "/v1/artifacts/art-hash-mismatch/search?query=TAMPERED",
    )
    .await?;
    assert_eq!(bad_hash.status, 409);
    assert_eq!(bad_hash.json()?["code"], json!("ARTIFACT_INVALID"));
    assert!(!String::from_utf8_lossy(&bad_hash.body).contains("TAMPERED_CHANGED_BYTE"));

    let (_sz_sha, sz_path) =
        register_raw_artifact(dir.path(), "art-size-mismatch", b"short text", "text/plain")?;
    std::fs::write(&sz_path, b"shorter")?;
    let bad_sz = get(&host, "/v1/artifacts/art-size-mismatch/search?query=short").await?;
    assert_eq!(bad_sz.status, 409);
    assert_eq!(bad_sz.json()?["code"], json!("ARTIFACT_INVALID"));

    // 422 ARTIFACT_NOT_TEXT: NUL byte & invalid UTF-8.
    let _ = register_raw_artifact(
        dir.path(),
        "art-nul",
        b"hello\x00world",
        "application/octet-stream",
    )?;
    let nul_resp = get(&host, "/v1/artifacts/art-nul/search?query=hello").await?;
    assert_eq!(nul_resp.status, 422);
    assert_eq!(nul_resp.json()?["code"], json!("ARTIFACT_NOT_TEXT"));

    let _ = register_raw_artifact(
        dir.path(),
        "art-bad-utf8",
        b"hello\xff\xfeworld",
        "application/octet-stream",
    )?;
    let utf8_resp = get(&host, "/v1/artifacts/art-bad-utf8/search?query=hello").await?;
    assert_eq!(utf8_resp.status, 422);
    assert_eq!(utf8_resp.json()?["code"], json!("ARTIFACT_NOT_TEXT"));

    // 503 ARTIFACT_UNREADABLE (permission): chmod 000 must return 503 (never 403).
    let (_unr_sha, unr_path) =
        register_raw_artifact(dir.path(), "art-unreadable", b"locked text", "text/plain")?;
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _restore = RestoreMode {
            path: unr_path.clone(),
            mode: 0o644,
        };
        std::fs::set_permissions(&unr_path, std::fs::Permissions::from_mode(0o000))?;
        let unr = get(&host, "/v1/artifacts/art-unreadable/search?query=locked").await?;
        assert_eq!(unr.status, 503);
        assert_eq!(unr.json()?["code"], json!("ARTIFACT_UNREADABLE"));
        assert_eq!(unr.json()?["details"]["reason"], json!("permission"));
    }

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn m4low4_001_search_names_the_first_unknown_parameter_in_url_order() -> R {
    // M4LOW4-001: with several unknown parameters, `details.param` names the first one in URL order. Eight rotations
    // of 64 unknown keys: an order that is not the URL's (a HashMap's random iteration order) names the expected
    // key in all eight replies with probability 64^-8.
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    register_raw_artifact(dir.path(), "art-order", b"alpha", "text/plain")?;
    let keys: Vec<String> = (0..64).map(|i| format!("unknown{i:02}")).collect();
    for first in (0..keys.len()).step_by(8) {
        let pairs: Vec<String> = keys[first..]
            .iter()
            .chain(&keys[..first])
            .map(|k| format!("{k}=1"))
            .collect();
        let url = format!("/v1/artifacts/art-order/search?query=a&{}", pairs.join("&"));
        let r = get(&host, &url).await?;
        assert_eq!(r.status, 400, "url={url}");
        let j = r.json()?;
        assert_eq!(j["code"], json!("QUERY_INVALID"), "url={url}");
        assert_eq!(
            j["details"]["param"],
            json!(keys[first]),
            "the first unknown parameter in URL order: url={url}"
        );
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn m4low4_007_a_duplicate_or_badly_encoded_key_is_named_in_details_param() -> R {
    // M4LOW4-007 (the class of M4T03S5-206): a duplicate or badly percent-encoded key is reported by its own name
    // (a key that does not decode by its raw text), and one pass in URL order decides between unknown, duplicate
    // and badly encoded parameters (M4LOW4-001).
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    register_raw_artifact(dir.path(), "art-keys", b"alpha", "text/plain")?;
    for (query, expected_param) in [
        ("query=a&limit=1&limit=2", "limit"),
        ("limit=1&query=a&limit=2", "limit"),
        ("query=a&query=b", "query"),
        ("query=a&%zz=1", "%zz"),
        ("query=a&lim%zzit=1", "lim%zzit"),
        ("limit=%zz&query=a", "limit"),
        ("query=a&cursor=%e4%b8", "cursor"),
        ("query=%zz", "query"),
        ("query=a&zz=1&limit=1&limit=2", "zz"),
        ("query=a&limit=1&limit=2&zz=1", "limit"),
        ("query=a&limit=%zz&zz=1", "limit"),
        ("query=a&zz=1&limit=%zz", "zz"),
        ("%zz=1&zz=1", "%zz"),
    ] {
        let url = format!("/v1/artifacts/art-keys/search?{query}");
        let r = get(&host, &url).await?;
        assert_eq!(r.status, 400, "url={url}");
        let j = r.json()?;
        assert_eq!(j["code"], json!("QUERY_INVALID"), "url={url}");
        assert_eq!(j["details"]["param"], json!(expected_param), "url={url}");
    }
    // `/v1/timeline` shares the parser and also answers QUERY_INVALID with `details.param`.
    for (query, expected_param) in [
        ("limit=1&limit=2", "limit"),
        ("level=project&cursor=a&cursor=b", "cursor"),
        ("limit=%zz", "limit"),
        ("%zz=1", "%zz"),
    ] {
        let url = format!("/v1/timeline?{query}");
        let r = get(&host, &url).await?;
        assert_eq!(r.status, 400, "url={url}");
        let j = r.json()?;
        assert_eq!(j["code"], json!("QUERY_INVALID"), "url={url}");
        assert_eq!(j["details"]["param"], json!(expected_param), "url={url}");
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn artifact_search_reads_a_retained_in_place_log_whose_canonical_object_was_collected() -> R {
    // Slice 4's GC deletes canonical objects only: an artifact registered at another path (a raw log kept in place)
    // is not collected even when its digest's canonical path has a tombstone (`Reader::artifact`). The search route
    // applies the same rule to the same artifact id.
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let bytes = b"kept in place: needle in the log";
    // Its canonical copy existed and was collected: file gone, tombstone written.
    let sha = hoh_core::objects::put(dir.path(), bytes)?.to_string();
    std::fs::remove_file(dir.path().join(hoh_core::objects::relative_path(&sha)))?;
    let rel = ".hoh/attempts/m4t03-int2/stdout.log";
    std::fs::create_dir_all(dir.path().join(".hoh/attempts/m4t03-int2"))?;
    std::fs::write(dir.path().join(rel), bytes)?;
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
             VALUES('art-in-place', '{sha}', '{rel}', {}, 'text/plain'); \
             INSERT INTO ui_object_tombstones(object_sha256, collected_at, reason) \
             VALUES('{sha}', '2026-11-26T00:00:00Z', 'unreferenced_after_grace');",
            bytes.len()
        ),
    )?;
    let info = host
        .store()
        .reader()?
        .artifact("art-in-place")?
        .ok_or("registered artifact")?;
    assert!(
        !info.collected,
        "an in-place artifact is outside GC's deletion scope"
    );
    let found = get(&host, "/v1/artifacts/art-in-place/search?query=needle").await?;
    assert_eq!(
        found.status,
        200,
        "{}",
        String::from_utf8_lossy(&found.body)
    );
    let page = found.json()?;
    let items = page["items"].as_array().ok_or("items")?;
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["byte_offset"], json!(15));
    assert_eq!(items[0]["length"], json!(6));
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn m4t03s5_203_artifact_search_cache_key_includes_stat_identity_and_is_invalidated_by_a_change()
-> R {
    // M4T03S5-203: the Q11 validation cache is keyed by (sha256, dev, ino, size, mtime_ns, ctime_ns). A file
    // rewritten in place with the same length no longer validates against the registered digest, even though its
    // sha256 key is unchanged: the search must revalidate and answer 409, never the tampered content (mutation A2:
    // all stat fields zeroed).
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let (sha, path) =
        register_raw_artifact(dir.path(), "art-cache", b"needle ORIGINAL", "text/plain")?;
    assert_eq!(sha.len(), 64);
    let first = get(&host, "/v1/artifacts/art-cache/search?query=needle").await?;
    assert_eq!(
        first.status,
        200,
        "{}",
        String::from_utf8_lossy(&first.body)
    );
    assert_eq!(first.json()?["items"][0]["byte_offset"], json!(0));
    // A later, same-length rewrite: timestamps move (the kernel's coarse clock needs a tick), so the key changes.
    // The new mtime is an hour ago, inside the 48 h grace, so the Host's start-up collection can never take the
    // object between the two searches (M4LOW4-100).
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(&path, b"needle TAMPERED")?;
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)),
        )?;
    let second = get(&host, "/v1/artifacts/art-cache/search?query=TAMPERED").await?;
    assert_eq!(
        second.status,
        409,
        "a changed file must be revalidated: {}",
        String::from_utf8_lossy(&second.body)
    );
    let body = second.json()?;
    assert_eq!(body["code"], json!("ARTIFACT_INVALID"));
    assert_eq!(body["details"]["reason"], json!("hash_mismatch"));
    assert!(!String::from_utf8_lossy(&second.body).contains("needle TAMPERED"));
    // Restoring the registered bytes makes the next search validate and succeed again (the cache serves
    // nothing stale after the second change either).
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(&path, b"needle ORIGINAL")?;
    let third = get(&host, "/v1/artifacts/art-cache/search?query=needle").await?;
    assert_eq!(
        third.status,
        200,
        "{}",
        String::from_utf8_lossy(&third.body)
    );
    assert_eq!(third.json()?["items"][0]["byte_offset"], json!(0));
    assert!(host.shutdown().await);
    Ok(())
}

/// Owner guard for FIFO artifact-search tests (M4LOW4-104): unblocks any armed FIFO path on
/// error/drop and runs `host.shutdown().await` on EVERY exit path (Ok, Err, or timeout) before
/// `TempDir` drops, so no `begun`-counted search thread or `Host` outlives the test.
struct FifoUnblockGuard(Option<std::path::PathBuf>);
impl FifoUnblockGuard {
    fn arm(&mut self, fifo: std::path::PathBuf) {
        self.0 = Some(fifo);
    }
    fn unblock(&mut self) {
        if let Some(fifo) = self.0.take() {
            let _ = rustix::fs::open(
                &fifo,
                rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
                rustix::fs::Mode::empty(),
            );
        }
    }
}
impl Drop for FifoUnblockGuard {
    fn drop(&mut self) {
        self.unblock();
    }
}

async fn with_fifo_host<F>(host: Host, body: F) -> R
where
    F: AsyncFnOnce(&Host, &mut FifoUnblockGuard) -> R,
{
    use futures_util::FutureExt;
    let mut unblock = FifoUnblockGuard(None);
    let outcome = std::panic::AssertUnwindSafe(body(&host, &mut unblock))
        .catch_unwind()
        .await;
    // LOW20-R-150: on every path (Ok, Err, panic), first unblock the FIFO, then await
    // Host::shutdown until begun searches reach zero, and only then return or resume panic.
    unblock.unblock();
    let clean = host.shutdown().await;
    match outcome {
        Ok(Ok(())) => {
            assert!(clean, "no search thread is left blocked");
            Ok(())
        }
        Ok(Err(err)) => Err(err),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[tokio::test]
async fn m4t03s5_205_artifact_search_refuses_a_fifo_without_opening_it() -> R {
    // M4T03S5-205: a blocking open of a FIFO for reading waits until a writer appears, which would pin the
    // begun-counted search thread and hang the host's shutdown; the file is opened nonblocking and its type checked
    // on the descriptor (M4LOW4-004). M4LOW4-104: `with_fifo_host` guarantees host.shutdown() on failure paths too.
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let dir_path = dir.path();
    with_fifo_host(host, async |host, unblock| {
        let bytes = b"fifo text";
        let sha = hoh_core::objects::put(dir_path, bytes)?.to_string();
        let rel = ".hoh/attempts/m4t03-s5-205/stdout.fifo";
        std::fs::create_dir_all(dir_path.join(".hoh/attempts/m4t03-s5-205"))?;
        let fifo = dir_path.join(rel);
        let mkfifo = std::process::Command::new("mkfifo").arg(&fifo).status()?;
        assert!(mkfifo.success(), "mkfifo");
        unblock.arm(fifo);
        seed_sql(
            &dir_path.join(".hoh/state.db"),
            &format!(
                "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
                 VALUES('art-fifo', '{sha}', '{rel}', {}, 'text/plain');",
                bytes.len()
            ),
        )?;
        let began = std::time::Instant::now();
        let reply = tokio::time::timeout(
            Duration::from_secs(10),
            get(host, "/v1/artifacts/art-fifo/search?query=fifo"),
        )
        .await
        .map_err(|_| {
            "artifact search opened the FIFO and blocked for 10 s (file type checked after open)"
        })??;
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the refusal must not wait on the FIFO"
        );
        assert_eq!(
            reply.status,
            503,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let body = reply.json()?;
        assert_eq!(body["code"], json!("ARTIFACT_UNREADABLE"));
        assert_eq!(body["details"]["reason"], json!("io"));
        assert!(!body["retryable"].as_bool().unwrap_or(true));
        Ok(())
    })
    .await
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4low4_004_artifact_search_never_blocks_on_a_fifo_renamed_onto_the_path_after_its_checks()
-> R {
    // M4LOW4-004: a check on the path before the open leaves a window in which a FIFO can take the file's place;
    // a blocking open would then wait for a writer on the begun-counted search thread. The file is opened
    // nonblocking without following a final symlink, and its type is checked on the open descriptor. The debug seam
    // renames a FIFO onto the path after every path check, right before the open. M4LOW4-104: `with_fifo_host`
    // guarantees host.shutdown() on failure paths too.
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let dir_path = dir.path();
    with_fifo_host(host, async |host, unblock| {
        let bytes = b"needle before the swap";
        let sha = hoh_core::objects::put(dir_path, bytes)?.to_string();
        let sub = dir_path.join(".hoh/attempts/m4low4-004");
        std::fs::create_dir_all(&sub)?;
        let rel = ".hoh/attempts/m4low4-004/stdout.txt";
        let file = dir_path.join(rel);
        std::fs::write(&file, bytes)?;
        // An in-root symlink to the file is still searched at its target (the escape check is unchanged).
        std::os::unix::fs::symlink("stdout.txt", sub.join("stdout.link"))?;
        seed_sql(
            &dir_path.join(".hoh/state.db"),
            &format!(
                "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
                 VALUES('art-swap', '{sha}', '{rel}', {n}, 'text/plain'), \
                 ('art-link', '{sha}', '.hoh/attempts/m4low4-004/stdout.link', {n}, 'text/plain');",
                n = bytes.len()
            ),
        )?;
        let linked = get(host, "/v1/artifacts/art-link/search?query=needle").await?;
        assert_eq!(
            linked.status,
            200,
            "{}",
            String::from_utf8_lossy(&linked.body)
        );
        assert_eq!(linked.json()?["items"][0]["byte_offset"], json!(0));
        let fifo = sub.join("swap.fifo");
        let mkfifo = std::process::Command::new("mkfifo").arg(&fifo).status()?;
        assert!(mkfifo.success(), "mkfifo");
        unblock.arm(file);
        let swapped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (from, done) = (fifo.clone(), swapped.clone());
        host.debug_before_artifact_search_file_open(move |path| {
            if std::fs::rename(&from, path).is_ok() {
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let began = std::time::Instant::now();
        let reply = tokio::time::timeout(
            Duration::from_secs(10),
            get(host, "/v1/artifacts/art-swap/search?query=needle"),
        )
        .await
        .map_err(|_| {
            "artifact search blocked for 10 s opening a FIFO renamed onto the path after its type check"
        })??;
        assert!(
            swapped.load(std::sync::atomic::Ordering::SeqCst),
            "the seam must have renamed the FIFO onto the path"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the refusal must not wait on the FIFO"
        );
        assert_eq!(
            reply.status,
            503,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let body = reply.json()?;
        assert_eq!(body["code"], json!("ARTIFACT_UNREADABLE"));
        assert_eq!(body["details"]["reason"], json!("io"));
        assert!(!body["retryable"].as_bool().unwrap_or(true));
        Ok(())
    })
    .await
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4low4_101_artifact_search_refuses_intermediate_symlinks_and_marks_eloop_non_retryable()
-> R {
    let dir = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;

    // (1) Intermediate directory symlink pointing outside the project root must be refused via openat(O_NOFOLLOW).
    let bytes = b"needle behind intermediate symlink";
    let sha = hoh_core::objects::put(dir.path(), bytes)?.to_string();
    let escaped_dir = outside.path().join("escaped");
    std::fs::create_dir_all(&escaped_dir)?;
    std::fs::write(escaped_dir.join("secret.txt"), bytes)?;
    let attempts_dir = dir.path().join(".hoh/attempts/m4low4-101");
    std::fs::create_dir_all(&attempts_dir)?;
    std::os::unix::fs::symlink(&escaped_dir, attempts_dir.join("link_dir"))?;

    // (2) Regular file swapped for a final symlink right before open -> ELOOP must be retryable=false.
    let swap_bytes = b"needle before eloop swap";
    let swap_sha = hoh_core::objects::put(dir.path(), swap_bytes)?.to_string();
    let swap_rel = ".hoh/attempts/m4low4-101/swap.txt";
    let swap_file = dir.path().join(swap_rel);
    std::fs::write(&swap_file, swap_bytes)?;
    let target_file = attempts_dir.join("target.txt");
    std::fs::write(&target_file, swap_bytes)?;

    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) VALUES \
             ('art-mid-link', '{sha}', '.hoh/attempts/m4low4-101/link_dir/secret.txt', {}, 'text/plain'), \
             ('art-eloop', '{swap_sha}', '{swap_rel}', {}, 'text/plain');",
            bytes.len(),
            swap_bytes.len()
        ),
    )?;

    let mid = get(&host, "/v1/artifacts/art-mid-link/search?query=needle").await?;
    assert_eq!(
        mid.status,
        503,
        "M4LOW4-101: intermediate symlink must be refused, got: {}",
        String::from_utf8_lossy(&mid.body)
    );
    let mid_body = mid.json()?;
    assert_eq!(mid_body["code"], json!("ARTIFACT_UNREADABLE"));
    assert_eq!(mid_body["details"]["reason"], json!("io"));
    assert_eq!(
        mid_body["retryable"],
        json!(false),
        "M4LOW4-101: intermediate symlink ELOOP must be retryable=false"
    );

    let swap_link = attempts_dir.join("swap.link");
    std::os::unix::fs::symlink(&target_file, &swap_link)?;
    host.debug_before_artifact_search_file_open(move |path| {
        let _ = std::fs::rename(&swap_link, path);
    });
    let eloop = get(&host, "/v1/artifacts/art-eloop/search?query=needle").await?;
    assert_eq!(
        eloop.status,
        503,
        "M4LOW4-101: final symlink swapped before open must fail with ELOOP, got: {}",
        String::from_utf8_lossy(&eloop.body)
    );
    let eloop_body = eloop.json()?;
    assert_eq!(eloop_body["code"], json!("ARTIFACT_UNREADABLE"));
    assert_eq!(eloop_body["details"]["reason"], json!("io"));
    assert_eq!(
        eloop_body["retryable"],
        json!(false),
        "M4LOW4-101: ELOOP must be reported with retryable=false, got: {eloop_body}"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4low4_102_artifact_search_keeps_post_pin_reread_record() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let bytes = b"needle valid utf8 text";
    let (sha, _) = register_raw_artifact(dir.path(), "art-reread", bytes, "text/plain")?;
    let db = dir.path().join(".hoh/state.db");
    // Before the post-pin re-read, record binary text_kind in ui_object_metadata; if search_artifact
    // keeps `now`, run_search observes `now.text_kind == Some("binary")` and returns 422 ARTIFACT_NOT_TEXT.
    let hook_err = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let hook_err_writer = hook_err.clone();
    host.debug_before_artifact_search_reread(move || {
        if let Err(e) = seed_sql(
            &db,
            &format!(
                "INSERT INTO ui_object_metadata(object_sha256, bytes, text_kind, validated_at) \
                 VALUES('{sha}', {}, 'binary', '2026-12-12T00:00:00Z') \
                 ON CONFLICT(object_sha256) DO UPDATE SET text_kind = 'binary', validated_at = '2026-12-12T00:00:00Z';",
                bytes.len()
            ),
        ) {
            *hook_err_writer.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
        }
    });
    let reply = get(&host, "/v1/artifacts/art-reread/search?query=needle").await?;
    let seed_err = hook_err.lock().unwrap_or_else(|p| p.into_inner()).take();
    assert!(
        seed_err.is_none(),
        "M4LOW4-102: post-pin metadata update hook failed: {seed_err:?}"
    );
    assert_eq!(
        reply.status,
        422,
        "M4LOW4-102: post-pin re-read record (text_kind='binary') must be kept, got: {}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()?["code"], json!("ARTIFACT_NOT_TEXT"));
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn m4low4_103_timeline_and_event_routes_name_unknown_query_parameters() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    for (url, expected_param) in [
        ("/v1/timeline?bogus_key=1", "bogus_key"),
        ("/v1/timeline?z_first=1&a_second=2", "z_first"),
        ("/v1/timeline?limit=10&unknown_tail=1", "unknown_tail"),
        ("/v1/project/events?bogus_event_key=1", "bogus_event_key"),
        ("/v1/project/events?attempt_id=a1", "attempt_id"),
    ] {
        let r = get(&host, url).await?;
        assert_eq!(
            r.status,
            400,
            "url={url} body={}",
            String::from_utf8_lossy(&r.body)
        );
        let j = r.json()?;
        assert_eq!(j["code"], json!("QUERY_INVALID"), "url={url}");
        assert_eq!(
            j["details"]["param"],
            json!(expected_param),
            "M4LOW4-103: unknown parameter must be named by its own key for url={url}, got: {j}"
        );
    }
    assert!(host.shutdown().await);
    Ok(())
}

#[test]
fn m4low4_104_fifo_tests_shut_down_host_through_an_owner_guard() {
    let source = include_str!("ui_queries.rs");
    for name in [
        "async fn m4t03s5_205_artifact_search_refuses_a_fifo_without_opening_it",
        "async fn m4low4_004_artifact_search_never_blocks_on_a_fifo_renamed_onto_the_path_after_its_checks",
    ] {
        let body = source
            .split(name)
            .nth(1)
            .unwrap_or_else(|| panic!("missing {name}"))
            .split("\n#[")
            .next()
            .unwrap();
        assert!(
            body.contains("with_fifo_host("),
            "M4LOW4-104: {name} must run inside with_fifo_host owner guard so failure/timeout paths shut down Host before TempDir drops"
        );
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4low4_104_with_fifo_host_shuts_down_host_before_returning_error() -> R {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let port = host.port;
    let token = host.token.clone();
    let sock = dir.path().join(".hoh/host.sock");
    assert!(sock.exists(), "host socket exists while running");

    // Register a regular artifact and a real FIFO; arm a debug hook inside the Host's
    // `begun`-counted search thread that blocks opening the FIFO and then sleeps 150 ms
    // after unblocking before setting `search_finished = true`.
    // Only `with_fifo_host` running BOTH `unblock.unblock()` AND `host.shutdown().await`
    // (not merely `Drop`, which removes `host.sock` without waiting for `begun`) guarantees
    // `search_finished` is true when `with_fifo_host` returns `Err`.
    register_raw_artifact(
        dir.path(),
        "art-hung-fifo",
        b"needle in hung fifo search",
        "text/plain",
    )?;
    let fifo_dir = dir.path().join(".hoh/attempts/m4low4-104");
    std::fs::create_dir_all(&fifo_dir)?;
    let fifo = fifo_dir.join("hung.fifo");
    let mkfifo = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(mkfifo.success(), "mkfifo");

    let search_entered = Arc::new(AtomicBool::new(false));
    let search_finished = Arc::new(AtomicBool::new(false));
    let entered_hook = search_entered.clone();
    let finished_hook = search_finished.clone();
    let fifo_for_hook = fifo.clone();

    let mut client_task: Option<tokio::task::JoinHandle<()>> = None;
    let err = with_fifo_host(host, async |host, unblock| {
        unblock.arm(fifo);
        host.debug_before_artifact_search_file_open(move |_| {
            entered_hook.store(true, Ordering::SeqCst);
            let _ = std::fs::File::open(&fifo_for_hook);
            std::thread::sleep(Duration::from_millis(150));
            finished_hook.store(true, Ordering::SeqCst);
        });
        client_task = Some(tokio::spawn(async move {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                let req = format!(
                    "GET /v1/artifacts/art-hung-fifo/search?query=needle HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(req.as_bytes()).await;
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf).await;
            }
        }));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !search_entered.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                return Err("hung search hook never entered within 2 s".into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !search_finished.load(Ordering::SeqCst),
            "search thread must stay blocked on the FIFO until with_fifo_host unblocks and shuts down"
        );
        Err("simulated FIFO timeout".into())
    })
    .await
    .expect_err("simulated error must propagate");

    assert!(err.to_string().contains("simulated FIFO timeout"));
    assert!(
        search_finished.load(Ordering::SeqCst),
        "M4LOW4-104: with_fifo_host must unblock the hung FIFO search and await host.shutdown() (draining begun search threads) before returning Err"
    );
    assert!(
        !sock.exists(),
        "M4LOW4-104: with_fifo_host must shut down Host (removing host.sock) before returning Err"
    );
    if let Some(task) = client_task {
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn low20_r150_with_fifo_host_unblocks_and_awaits_shutdown_on_panic() -> R {
    use futures_util::FutureExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let port = host.port;
    let token = host.token.clone();
    let sock = dir.path().join(".hoh/host.sock");
    let rel = ".hoh/attempts/low20-r150-panic/data.txt";
    std::fs::create_dir_all(dir.path().join(".hoh/attempts/low20-r150-panic"))?;
    let bytes = b"hello needle";
    std::fs::write(dir.path().join(rel), bytes)?;
    let sha = hoh_core::objects::put(dir.path(), bytes)?.to_string();
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
             VALUES('art-r150-panic', '{sha}', '{rel}', {}, 'text/plain');",
            bytes.len()
        ),
    )?;

    let fifo = dir.path().join(".hoh/attempts/low20-r150-panic/block.fifo");
    let mkfifo = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(mkfifo.success(), "mkfifo");
    // Ensure the test process itself never hangs on runtime teardown if with_fifo_host fails to unblock.
    let _test_cleanup = FifoUnblockGuard(Some(fifo.clone()));

    let search_entered = Arc::new(AtomicBool::new(false));
    let search_finished = Arc::new(AtomicBool::new(false));
    let entered_hook = search_entered.clone();
    let finished_hook = search_finished.clone();
    let fifo_for_hook = fifo.clone();

    let mut client_task: Option<tokio::task::JoinHandle<()>> = None;
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        std::panic::AssertUnwindSafe(with_fifo_host(host, async |host, unblock| {
            unblock.arm(fifo);
            host.debug_before_artifact_search_file_open(move |_| {
                entered_hook.store(true, Ordering::SeqCst);
                let _ = std::fs::File::open(&fifo_for_hook);
                std::thread::sleep(Duration::from_millis(150));
                finished_hook.store(true, Ordering::SeqCst);
            });
            client_task = Some(tokio::spawn(async move {
                if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                    let req = format!(
                        "GET /v1/artifacts/art-r150-panic/search?query=needle HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(req.as_bytes()).await;
                    let mut buf = Vec::new();
                    let _ = stream.read_to_end(&mut buf).await;
                }
            }));
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !search_entered.load(Ordering::SeqCst) {
                if std::time::Instant::now() >= deadline {
                    return Err("hung search hook never entered within 2 s".into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("LOW20-R-150 simulated panic inside with_fifo_host");
        }))
        .catch_unwind(),
    )
    .await
    .expect("LOW20-R-150: with_fifo_host panic path must complete within 5s (not hang on FIFO)");

    assert!(res.is_err(), "panic must be resumed after shutdown");
    assert!(
        search_finished.load(Ordering::SeqCst),
        "LOW20-R-150: panic path must unblock FIFO and await Host::shutdown until begun searches finish"
    );
    assert!(
        !sock.exists(),
        "LOW20-R-150: panic path must await Host::shutdown (removing host.sock) before resuming panic"
    );
    if let Some(task) = client_task {
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn low20_r150_with_fifo_host_unblocks_before_shutdown_on_ok() -> R {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let port = host.port;
    let token = host.token.clone();
    let rel = ".hoh/attempts/low20-r150-ok/data.txt";
    std::fs::create_dir_all(dir.path().join(".hoh/attempts/low20-r150-ok"))?;
    let bytes = b"hello needle";
    std::fs::write(dir.path().join(rel), bytes)?;
    let sha = hoh_core::objects::put(dir.path(), bytes)?.to_string();
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "INSERT INTO artifacts(artifact_id, sha256, path, bytes, mime) \
             VALUES('art-r150-ok', '{sha}', '{rel}', {}, 'text/plain');",
            bytes.len()
        ),
    )?;

    let fifo = dir.path().join(".hoh/attempts/low20-r150-ok/block.fifo");
    let mkfifo = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(mkfifo.success(), "mkfifo");
    // Ensure the test process itself never hangs on runtime teardown if with_fifo_host fails to unblock.
    let _test_cleanup = FifoUnblockGuard(Some(fifo.clone()));

    let search_entered = Arc::new(AtomicBool::new(false));
    let search_finished = Arc::new(AtomicBool::new(false));
    let entered_hook = search_entered.clone();
    let finished_hook = search_finished.clone();
    let fifo_for_hook = fifo.clone();

    let mut client_task: Option<tokio::task::JoinHandle<()>> = None;
    tokio::time::timeout(
        Duration::from_secs(5),
        with_fifo_host(host, async |host, unblock| {
            unblock.arm(fifo);
            host.debug_before_artifact_search_file_open(move |_| {
                entered_hook.store(true, Ordering::SeqCst);
                let _ = std::fs::File::open(&fifo_for_hook);
                std::thread::sleep(Duration::from_millis(100));
                finished_hook.store(true, Ordering::SeqCst);
            });
            client_task = Some(tokio::spawn(async move {
                if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                    let req = format!(
                        "GET /v1/artifacts/art-r150-ok/search?query=needle HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(req.as_bytes()).await;
                    let mut buf = Vec::new();
                    let _ = stream.read_to_end(&mut buf).await;
                }
            }));
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !search_entered.load(Ordering::SeqCst) {
                if std::time::Instant::now() >= deadline {
                    return Err("hung search hook never entered within 2 s".into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        }),
    )
    .await
    .expect("LOW20-R-150: with_fifo_host Ok path must unblock FIFO before awaiting Host::shutdown (must not hang)")?;

    assert!(
        search_finished.load(Ordering::SeqCst),
        "LOW20-R-150: Ok path must unblock FIFO and drain begun search threads before returning"
    );
    if let Some(task) = client_task {
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4t03int2_r1_artifact_search_answers_collected_when_gc_runs_between_lookup_and_open() -> R
{
    // M4T03INT2-R1 (= M4T03I2-101/205): the route takes slice 4's read pin after its lookup and re-reads the
    // tombstone, as `GET /v1/artifacts/{id}` does. A collection that removes the file in that window yields
    // 404 `collected`, never `missing_file`. The debug seam runs the real GC there, deterministically. The Host's own
    // start-up collection has finished first, so it cannot collect the back-dated object before the seam does
    // (M4LOW4-100).
    let dir = tempfile::tempdir()?;
    let host = start_host_after_its_startup_gc(dir.path()).await?;
    let (sha, path) = register_raw_artifact(
        dir.path(),
        "art-gc-race",
        b"needle collected by gc",
        "text/plain",
    )?;
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_times(
            std::fs::FileTimes::new().set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            ),
        )?;
    let before = host
        .store()
        .reader()?
        .artifact_record("art-gc-race")?
        .ok_or("registered artifact")?;
    assert!(!before.tombstoned);
    assert_eq!(before.sha256, sha);
    host.debug_collect_objects_before_artifact_search_open(Duration::from_secs(48 * 3600));
    let reply = get(&host, "/v1/artifacts/art-gc-race/search?query=needle").await?;
    assert!(
        !path.exists(),
        "the seam must have collected the object before the open"
    );
    assert_eq!(
        reply.status,
        404,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let body = reply.json()?;
    assert_eq!(body["code"], json!("ARTIFACT_NOT_FOUND"));
    assert_eq!(
        body["details"]["reason"],
        json!("collected"),
        "a GC in the lookup/open window is reported as collected, not as a missing file"
    );
    assert!(!String::from_utf8_lossy(&reply.body).contains("needle"));
    // The seam is one shot: a second request reads the tombstone at its first lookup like any other request.
    let again = get(&host, "/v1/artifacts/art-gc-race/search?query=needle").await?;
    assert_eq!(again.status, 404);
    assert_eq!(again.json()?["details"]["reason"], json!("collected"));
    assert!(host.shutdown().await);
    Ok(())
}

/// Notified when the Host's object collection finishes (the start-up one runs after reconcile, the next an hour later).
#[cfg(debug_assertions)]
#[derive(Debug, Default)]
struct GcFinished(tokio::sync::Notify);

#[cfg(debug_assertions)]
impl hoh_app::host::HostHooks for GcFinished {
    fn object_gc_finished(&self) {
        self.0.notify_one();
    }
}

/// A Host whose start-up object collection has finished: objects back-dated after this meet only the collections the
/// test runs itself (M4LOW4-002, M4LOW4-100).
#[cfg(debug_assertions)]
async fn start_host_after_its_startup_gc(project: &Path) -> R<Host> {
    let gc = std::sync::Arc::new(GcFinished::default());
    let mut cfg = config(project);
    cfg.hooks = gc.clone();
    let host = Host::start(cfg).await?;
    tokio::time::timeout(Duration::from_secs(10), gc.0.notified())
        .await
        .map_err(|_| "the Host's start-up object collection did not finish within 10 s")?;
    Ok(host)
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn m4low4_002_artifact_search_read_pin_keeps_the_object_through_a_gc_after_the_reread() -> R {
    // M4LOW4-002: the read pin itself, not only the tombstone re-read. The debug seam runs the real GC after the pin
    // and the re-read, before the open: the pinned object survives and the search answers 200 (without the pin the
    // file is deleted and the reply is 404 missing_file). A second unreferenced object, unpinned, shows that this
    // GC ran and collected what it could.
    let dir = tempfile::tempdir()?;
    // The Host collects once after its start-up reconcile and then hourly. Wait for that first collection, so the
    // back-dated objects below meet only the seam's collection: a start-up collection after they exist removes both
    // before the request (seen twice in 20 runs).
    let host = start_host_after_its_startup_gc(dir.path()).await?;
    let old = std::fs::FileTimes::new()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    let (_, path) = register_raw_artifact(
        dir.path(),
        "art-gc-pinned",
        b"needle kept by the read pin",
        "text/plain",
    )?;
    let (_, decoy) = register_raw_artifact(
        dir.path(),
        "art-gc-decoy",
        b"an unpinned object the same collection removes",
        "text/plain",
    )?;
    for file in [&path, &decoy] {
        std::fs::File::options()
            .write(true)
            .open(file)?
            .set_times(old)?;
    }
    host.debug_collect_objects_after_artifact_search_reread(Duration::from_secs(48 * 3600));
    let reply = get(&host, "/v1/artifacts/art-gc-pinned/search?query=needle").await?;
    let answered = format!("{} {}", reply.status, String::from_utf8_lossy(&reply.body));
    assert!(
        !decoy.exists(),
        "the seam's collection ran during the request and removed the unpinned object: {answered}"
    );
    assert!(
        path.exists(),
        "a GC after the pin and the re-read must spare the pinned object: {answered}"
    );
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let page = reply.json()?;
    assert_eq!(page["items"][0]["byte_offset"], json!(0), "{page}");
    let decoy_reply = get(&host, "/v1/artifacts/art-gc-decoy/search?query=object").await?;
    assert_eq!(decoy_reply.status, 404);
    assert_eq!(decoy_reply.json()?["details"]["reason"], json!("collected"));
    // The pin ended with the request: the next collection removes the object, and the reply is collected.
    host.debug_collect_objects_before_artifact_search_open(Duration::from_secs(48 * 3600));
    let after = get(&host, "/v1/artifacts/art-gc-pinned/search?query=needle").await?;
    assert!(!path.exists(), "the released object is collected");
    assert_eq!(after.status, 404);
    assert_eq!(after.json()?["details"]["reason"], json!("collected"));
    assert!(host.shutdown().await);
    Ok(())
}

/// Synchronous barrier on `FaultHooks::before_commit` so a test can observe state strictly before COMMIT.
#[derive(Debug)]
struct CommitBarrier {
    armed: std::sync::atomic::AtomicBool,
    state: std::sync::Mutex<(bool, bool)>,
    cvar: std::sync::Condvar,
}

impl CommitBarrier {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            armed: std::sync::atomic::AtomicBool::new(false),
            state: std::sync::Mutex::new((false, false)),
            cvar: std::sync::Condvar::new(),
        })
    }

    fn arm(&self) {
        let mut g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = (false, false);
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn wait_entered(&self, timeout: Duration) -> bool {
        let g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (g, _) = self
            .cvar
            .wait_timeout_while(g, timeout, |s| !s.0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0
    }

    fn release(&self) {
        let mut g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.1 = true;
        self.cvar.notify_all();
    }
}

impl FaultHooks for CommitBarrier {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
        {
            let mut g = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.0 = true;
            self.cvar.notify_all();
            while !g.1 {
                g = self
                    .cvar
                    .wait(g)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        Ok(())
    }
}

struct SseClient {
    stream: tokio::net::TcpStream,
    chunked: bool,
    raw_buf: Vec<u8>,
    chunk_remaining: usize,
    expect_chunk_crlf: bool,
    sse_buf: String,
    eof: bool,
}

impl SseClient {
    async fn connect(
        host: &Host,
        path: &str,
        extra_headers: &[(&str, &str)],
    ) -> R<(u16, String, Option<Self>)> {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\n",
            host.port, host.token
        );
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await?;

        let mut raw_buf = Vec::new();
        let split = loop {
            let mut tmp = [0u8; 4096];
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err("EOF before HTTP response headers".into());
            }
            raw_buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = raw_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
        };
        let head = std::str::from_utf8(&raw_buf[..split])?.to_owned();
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
        let leftover = raw_buf.split_off(split + 4);
        if status != 200 {
            return Ok((status, head, None));
        }
        let mut client = Self {
            stream,
            chunked,
            raw_buf: leftover,
            chunk_remaining: 0,
            expect_chunk_crlf: false,
            sse_buf: String::new(),
            eof: false,
        };
        client.drain_raw()?;
        Ok((status, head, Some(client)))
    }

    fn drain_raw(&mut self) -> R {
        if !self.chunked {
            if !self.raw_buf.is_empty() {
                let text = String::from_utf8(std::mem::take(&mut self.raw_buf))?;
                self.sse_buf.push_str(&text);
            }
            return Ok(());
        }
        loop {
            if self.expect_chunk_crlf {
                if self.raw_buf.len() < 2 {
                    break;
                }
                self.raw_buf.drain(..2);
                self.expect_chunk_crlf = false;
            }
            if self.chunk_remaining == 0 {
                let Some(pos) = self.raw_buf.windows(2).position(|w| w == b"\r\n") else {
                    break;
                };
                let size_str = std::str::from_utf8(&self.raw_buf[..pos])?
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim();
                let size = usize::from_str_radix(size_str, 16)?;
                self.raw_buf.drain(..pos + 2);
                if size == 0 {
                    self.eof = true;
                    break;
                }
                self.chunk_remaining = size;
            }
            let avail = self.raw_buf.len().min(self.chunk_remaining);
            if avail == 0 {
                break;
            }
            let chunk: Vec<u8> = self.raw_buf.drain(..avail).collect();
            self.sse_buf.push_str(std::str::from_utf8(&chunk)?);
            self.chunk_remaining -= avail;
            if self.chunk_remaining == 0 {
                self.expect_chunk_crlf = true;
            }
        }
        Ok(())
    }

    fn pop_frame(&mut self) -> R<Option<(i64, Value)>> {
        loop {
            let Some(pos) = self.sse_buf.find("\n\n") else {
                return Ok(None);
            };
            let frame: String = self.sse_buf.drain(..pos + 2).collect();
            let mut id: Option<i64> = None;
            let mut data_lines: Vec<&str> = Vec::new();
            for line in frame.lines() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("id:") {
                    id = Some(rest.trim().parse()?);
                } else if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                }
            }
            if let (Some(seq), false) = (id, data_lines.is_empty()) {
                let val: Value = serde_json::from_str(&data_lines.join("\n"))?;
                return Ok(Some((seq, val)));
            }
        }
    }

    async fn next_event(&mut self, timeout: Duration) -> R<Option<(i64, Value)>> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(ev) = self.pop_frame()? {
                return Ok(Some(ev));
            }
            if self.eof {
                return Ok(None);
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Ok(None);
            }
            let mut tmp = [0u8; 8192];
            match tokio::time::timeout(rem, self.stream.read(&mut tmp)).await {
                Ok(Ok(0)) => {
                    self.eof = true;
                    return Ok(None);
                }
                Ok(Ok(n)) => {
                    self.raw_buf.extend_from_slice(&tmp[..n]);
                    self.drain_raw()?;
                }
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => return Ok(None),
            }
        }
    }
}

#[tokio::test]
async fn test_064_05_uncommitted_invisible() -> R {
    let dir = tempfile::tempdir()?;
    let barrier = CommitBarrier::new();
    let mut cfg = config(dir.path());
    cfg.store.faults = barrier.clone();
    let host = Host::start(cfg).await?;
    let r1 = start_run_cmd(&host, "sse-uncommitted", "barrier test").await?;
    let run_rev = get(&host, &format!("/v1/runs/{r1}")).await?.json()?["revision"]
        .as_i64()
        .ok_or("missing run revision")?;
    let h_before = host.store().reader()?.max_seq()?;

    // Open a live SSE stream starting at h_before.
    let (status, head, sse_opt) =
        SseClient::connect(&host, &format!("/v1/events?after={h_before}"), &[]).await?;
    assert_eq!(status, 200, "headers: {head}");
    let mut sse = sse_opt.ok_or("expected SSE client")?;

    // Arm the before_commit barrier for the next transaction X (SendInput).
    barrier.arm();
    let port = host.port;
    let token = host.token.clone();
    let r1_for_cmd = r1.clone();
    let cmd_task: tokio::task::JoinHandle<R<String>> = tokio::spawn(async move {
        let body = json!({
            "schema_version": "1.0",
            "command_id": "cmd-sse-barrier-tx-x",
            "idempotency_key": "sse-barrier-tx-x",
            "expected_revision": run_rev,
            "run_id": r1_for_cmd,
            "kind": "SendInput",
            "payload": {
                "text": "BARRIER_TX_X",
                "target_role": null,
                "input_kind": "ASK"
            }
        });
        let raw_body = serde_json::to_vec(&body)?;
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let req = format!(
            "POST /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            raw_body.len()
        );
        s.write_all(req.as_bytes()).await?;
        s.write_all(&raw_body).await?;
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await?;
        Ok(String::from_utf8_lossy(&resp).into_owned())
    });

    // Wait until writer tx X has inserted its rows and is paused right before COMMIT.
    let entered = tokio::task::spawn_blocking({
        let b = barrier.clone();
        move || b.wait_entered(Duration::from_secs(5))
    })
    .await?;
    assert!(entered, "writer never entered before_commit barrier");

    // While uncommitted:
    // 1. HTTP 202 has NOT been returned yet (0 responses before commit).
    assert!(!cmd_task.is_finished(), "HTTP 202 returned before commit!");
    // 2. Reader still sees watermark == h_before.
    assert_eq!(host.store().reader()?.max_seq()?, h_before);
    // 3. SSE receives NO event for uncommitted transaction X.
    let unseen = sse.next_event(Duration::from_millis(250)).await?;
    assert!(
        unseen.is_none(),
        "uncommitted transaction X leaked to SSE: {unseen:?}"
    );

    // Release the barrier so transaction X commits!
    barrier.release();

    let cmd_resp = tokio::time::timeout(Duration::from_secs(5), cmd_task).await???;
    assert!(
        cmd_resp.starts_with("HTTP/1.1 202 "),
        "expected 202 Accepted after commit, got: {cmd_resp}"
    );

    // Now SSE must deliver the committed events of transaction X cleanly.
    let mut saw_x = false;
    for _ in 0..8 {
        if let Some((seq, val)) = sse.next_event(Duration::from_secs(3)).await? {
            assert!(seq > h_before);
            if val.to_string().contains("BARRIER_TX_X") {
                saw_x = true;
                break;
            }
        } else {
            break;
        }
    }
    assert!(saw_x, "committed transaction X was not delivered over SSE");

    drop(sse);
    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_05_byte_bounded_batches() -> R {
    const ONE_MIB: usize = 1 << 20;
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "sse-bounded", "byte bounded batches").await?;
    let store = host.store();
    let h_start = store.reader()?.max_seq()?;

    // Commit 200 events of ~8 KiB each (~1.6 MiB total, > 1 MiB byte bound, < 500 item bound).
    let chunk_text = "B".repeat(8 * 1024);
    for batch_idx in 0..10 {
        let mut events = Vec::with_capacity(20);
        for j in 0..20 {
            let idx = batch_idx * 20 + j;
            events.push(NewEvent {
                intent: Intent::Record,
                project_id: host.project_id.clone(),
                event_id: format!("sse-bound/ev-{idx:03}"),
                run_id: Some(r1.clone()),
                kind: ProducedEventKind::PublicMessage,
                payload: json!({
                    "block_id": format!("blk-sse-{idx:03}"),
                    "idx": idx,
                    "text": chunk_text,
                }),
            });
        }
        store
            .commit(Commit {
                events,
                ..Commit::default()
            })
            .await?;
    }
    let h_after_200 = store.reader()?.max_seq()?;
    assert_eq!(h_after_200 - h_start, 200);

    // 1. Direct Reader::events_after_bounded(after, 500, 1 MiB) check:
    let reader = store.reader()?;
    let mut cur = h_start;
    let mut batches = 0usize;
    let mut seen_seqs = Vec::new();
    loop {
        let rows = reader.events_after_bounded(cur, 500, ONE_MIB)?;
        if rows.is_empty() {
            break;
        }
        batches += 1;
        assert!(rows.len() <= 500);
        let batch_bytes: usize = rows.iter().map(sse_event_bytes).sum();
        assert!(
            batch_bytes <= ONE_MIB,
            "batch {batches} exceeded 1 MiB: {batch_bytes} bytes ({} items)",
            rows.len()
        );
        for row in &rows {
            seen_seqs.push(row.seq);
            cur = row.seq;
        }
    }
    assert!(
        batches >= 2,
        "200 x 8 KiB (~1.6 MiB) must split into >= 2 byte-bounded batches, got {batches}"
    );
    assert_eq!(seen_seqs.len(), 200);

    // 2. Live HTTP SSE stream over all 200 events + per-stream gauge accounting on stream end.
    let (status, _head, sse_opt) =
        SseClient::connect(&host, &format!("/v1/events?after={h_start}"), &[]).await?;
    assert_eq!(status, 200);
    let mut sse = sse_opt.ok_or("expected SSE client")?;
    let mut stream_seqs = Vec::with_capacity(200);
    while stream_seqs.len() < 200 {
        let (seq, _val) = sse
            .next_event(Duration::from_secs(5))
            .await?
            .ok_or("SSE stream timed out before 200 events")?;
        stream_seqs.push(seq);
    }
    assert_eq!(stream_seqs, seen_seqs);
    drop(sse);

    // Wait briefly for server task to detect disconnect and record stream-end gauges.
    let mut metrics = host.sse_metrics();
    for _ in 0..40 {
        if metrics.streams_ended >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        metrics = host.sse_metrics();
    }
    assert!(
        metrics.streams_ended >= 1,
        "expected stream-end gauges to be recorded: {metrics:?}"
    );
    assert!(
        metrics.max_pending_items > 0 && metrics.max_pending_items < 200,
        "expected byte-bounded pending items < 200, got {metrics:?}"
    );
    assert!(
        metrics.max_pending_bytes > 0 && metrics.max_pending_bytes <= ONE_MIB,
        "expected max_pending_bytes <= 1 MiB, got {metrics:?}"
    );
    assert!(metrics.total_events_sent >= 200);
    assert_eq!(metrics.total_oversized_events, 0);

    // 3. Single oversized event (> 1 MiB) + small event after it:
    // Reader::events_after_bounded must ALWAYS return >= 1 row (oversized alone), then small event next.
    let big_text = "O".repeat(ONE_MIB + 64 * 1024);
    store
        .commit(Commit {
            events: vec![
                NewEvent {
                    intent: Intent::Record,
                    project_id: host.project_id.clone(),
                    event_id: "sse-bound/oversized".to_owned(),
                    run_id: Some(r1.clone()),
                    kind: ProducedEventKind::PublicMessage,
                    payload: json!({"block_id": "blk-big", "text": big_text}),
                },
                NewEvent {
                    intent: Intent::Record,
                    project_id: host.project_id.clone(),
                    event_id: "sse-bound/after-oversized".to_owned(),
                    run_id: Some(r1.clone()),
                    kind: ProducedEventKind::PublicMessage,
                    payload: json!({"block_id": "blk-small", "text": "after-big"}),
                },
            ],
            ..Commit::default()
        })
        .await?;

    let b1 = reader.events_after_bounded(h_after_200, 500, ONE_MIB)?;
    assert_eq!(b1.len(), 1, "oversized event must be returned alone");
    assert!(sse_event_bytes(&b1[0]) > ONE_MIB);
    let b2 = reader.events_after_bounded(b1[0].seq, 500, ONE_MIB)?;
    assert_eq!(
        b2.len(),
        1,
        "trailing small event must follow in next batch"
    );

    let (status2, _, sse2_opt) =
        SseClient::connect(&host, &format!("/v1/events?after={h_after_200}"), &[]).await?;
    assert_eq!(status2, 200);
    let mut sse2 = sse2_opt.ok_or("expected SSE client 2")?;
    let (s1, v1) = sse2
        .next_event(Duration::from_secs(5))
        .await?
        .ok_or("missing oversized event over SSE")?;
    let (s2, v2) = sse2
        .next_event(Duration::from_secs(5))
        .await?
        .ok_or("missing trailing event over SSE")?;
    assert_eq!(s1, b1[0].seq);
    assert_eq!(s2, b2[0].seq);
    assert_eq!(v1["payload"]["block_id"], json!("blk-big"));
    assert_eq!(v2["payload"]["block_id"], json!("blk-small"));
    drop(sse2);

    let mut m2 = host.sse_metrics();
    for _ in 0..40 {
        if m2.streams_ended >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        m2 = host.sse_metrics();
    }
    assert!(m2.streams_ended >= 2);
    assert_eq!(m2.total_oversized_events, 1);
    // M4T03S5-204: the in-flight accounting counts the oversized frame while the writer sends it; dropping
    // `+ in_flight_bytes` would leave only the small trailing frame here.
    assert!(
        m2.max_pending_bytes >= sse_event_bytes(&b1[0]),
        "the oversized frame ({}) must be counted in flight: {m2:?}",
        sse_event_bytes(&b1[0])
    );

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn test_064_05_conflict_409() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;

    // Disagreeing after and Last-Event-ID -> 409 CONFLICT.
    let mismatch = http_req(
        &host,
        "GET",
        "/v1/events?after=5",
        &[("Last-Event-ID", "6")],
        None,
    )
    .await?;
    assert_eq!(mismatch.status, 409);
    assert_eq!(mismatch.json()?["code"], json!("CONFLICT"));

    // Negative after -> 409 CONFLICT.
    let neg = get(&host, "/v1/events?after=-1").await?;
    assert_eq!(neg.status, 409);
    assert_eq!(neg.json()?["code"], json!("CONFLICT"));

    // Non-numeric Last-Event-ID -> 409 CONFLICT.
    let bad_hdr = http_req(
        &host,
        "GET",
        "/v1/events",
        &[("Last-Event-ID", "not-a-seq")],
        None,
    )
    .await?;
    assert_eq!(bad_hdr.status, 409);
    assert_eq!(bad_hdr.json()?["code"], json!("CONFLICT"));

    // Agreeing after and Last-Event-ID -> 200 text/event-stream.
    let (status, head, sse_opt) =
        SseClient::connect(&host, "/v1/events?after=0", &[("Last-Event-ID", "0")]).await?;
    assert_eq!(status, 200);
    assert!(
        head.to_ascii_lowercase().contains("text/event-stream"),
        "expected SSE content-type, got: {head}"
    );
    drop(sse_opt);

    assert!(host.shutdown().await);
    Ok(())
}

#[tokio::test]
async fn future_h_cursor_rejected_on_all_routes_before_index_readiness() -> R {
    let dir = tempfile::tempdir()?;
    let host = start_host(dir.path()).await?;
    let r1 = start_run_cmd(&host, "future-h-cur", "future h cursor test").await?;
    let store = host.store();
    let (sha, _) = register_raw_artifact(
        dir.path(),
        "art-future-h",
        b"alpha beta alpha",
        "text/plain",
    )?;
    let current_max = store.reader()?.max_seq()?;
    let generation = store.reader()?.ui_index_status()?.generation;
    let future_h = current_max + 100;

    let inputs_cur = Cursor {
        route: "inputs".to_owned(),
        run: Some(r1.clone()),
        query_digest: query_digest(&json!({"limit": 1})),
        h: future_h,
        generation,
        position: "1:inp-1".to_owned(),
    }
    .encode();

    let run_tl_digest = query_digest(&json!({
        "run_id": r1,
        "level": null,
        "iteration_id": null,
        "role": null,
        "role_epoch": null,
        "attempt_id": null,
        "session_id": null,
        "after_seq": null,
        "before_seq": null,
        "limit": 1,
    }));
    let run_tl_cur = Cursor {
        route: "run_timeline".to_owned(),
        run: Some(r1.clone()),
        query_digest: run_tl_digest.clone(),
        h: future_h,
        generation,
        position: "1".to_owned(),
    }
    .encode();
    let proj_tl_cur = Cursor {
        route: "project_timeline".to_owned(),
        run: Some(r1.clone()),
        query_digest: run_tl_digest,
        h: future_h,
        generation,
        position: "1".to_owned(),
    }
    .encode();

    let ev_cur = Cursor {
        route: "evidence".to_owned(),
        run: Some(r1.clone()),
        query_digest: query_digest(&json!({
            "candidate_id": null,
            "test_id": null,
            "limit": 1,
        })),
        h: future_h,
        generation: 0,
        position: "0".to_owned(),
    }
    .encode();

    let search_cur = Cursor {
        route: "artifact_search".to_owned(),
        run: None,
        query_digest: query_digest(&json!({
            "artifact_id": "art-future-h",
            "sha256": sha,
            "query": "alpha",
            "limit": 1,
        })),
        h: future_h,
        generation: 0,
        position: "1:1".to_owned(),
    }
    .encode();

    async fn assert_all_rejected(
        host: &Host,
        r1: &str,
        inputs_cur: &str,
        run_tl_cur: &str,
        proj_tl_cur: &str,
        ev_cur: &str,
        search_cur: &str,
    ) -> R {
        let r_in = get(
            host,
            &format!(
                "/v1/runs/{r1}/inputs?limit=1&cursor={}",
                url_encode(inputs_cur)
            ),
        )
        .await?;
        assert_eq!(
            r_in.status,
            404,
            "inputs future-H cursor: {:?}",
            r_in.json()
        );
        assert_eq!(r_in.json()?["code"], json!("BAD_REQUEST"));

        let r_rtl = get(
            host,
            &format!(
                "/v1/runs/{r1}/timeline?limit=1&cursor={}",
                url_encode(run_tl_cur)
            ),
        )
        .await?;
        assert_eq!(
            r_rtl.status,
            404,
            "run timeline future-H cursor: {:?}",
            r_rtl.json()
        );
        assert_eq!(r_rtl.json()?["code"], json!("BAD_REQUEST"));

        let r_ptl = get(
            host,
            &format!(
                "/v1/timeline?run_id={r1}&limit=1&cursor={}",
                url_encode(proj_tl_cur)
            ),
        )
        .await?;
        assert_eq!(
            r_ptl.status,
            400,
            "project timeline future-H cursor: {:?}",
            r_ptl.json()
        );
        assert_eq!(r_ptl.json()?["code"], json!("QUERY_INVALID"));
        assert_eq!(r_ptl.json()?["details"]["param"], json!("cursor"));

        let r_ev = get(
            host,
            &format!(
                "/v1/runs/{r1}/evidence?limit=1&cursor={}",
                url_encode(ev_cur)
            ),
        )
        .await?;
        assert_eq!(
            r_ev.status,
            404,
            "evidence future-H cursor: {:?}",
            r_ev.json()
        );
        assert_eq!(r_ev.json()?["code"], json!("BAD_REQUEST"));

        let r_srch = get(
            host,
            &format!(
                "/v1/artifacts/art-future-h/search?query=alpha&limit=1&cursor={}",
                url_encode(search_cur)
            ),
        )
        .await?;
        assert_eq!(
            r_srch.status,
            400,
            "search future-H cursor: {:?}",
            r_srch.json()
        );
        assert_eq!(r_srch.json()?["code"], json!("QUERY_INVALID"));
        assert_eq!(r_srch.json()?["details"]["param"], json!("cursor"));
        Ok(())
    }

    // 1. When UI index is ready, all 5 cursor routes reject future-H cursors with invalid cursor errors.
    assert_all_rejected(
        &host,
        &r1,
        &inputs_cur,
        &run_tl_cur,
        &proj_tl_cur,
        &ev_cur,
        &search_cur,
    )
    .await?;

    // 2. A later v4 rebuild keeps the healthy serving generation; future-H cursor
    // rejection remains independent from either generation's readiness.
    #[cfg(debug_assertions)]
    {
        let building = store.debug_rebuild_ui_index(false).await?;
        assert!(!building.index_ready);
        let available = get(&host, &format!("/v1/timeline?run_id={r1}")).await?;
        assert_eq!(available.status, 200);

        assert_all_rejected(
            &host,
            &r1,
            &inputs_cur,
            &run_tl_cur,
            &proj_tl_cur,
            &ev_cur,
            &search_cur,
        )
        .await?;
    }

    assert!(host.shutdown().await);
    Ok(())
}

#[cfg(debug_assertions)]
#[derive(Debug, Default)]
struct IndexJobs(std::sync::atomic::AtomicUsize);
#[cfg(debug_assertions)]
impl FaultHooks for IndexJobs {
    fn before_job(&self, job: &'static str) {
        if job == "UiBackfill" {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn cr044_host_index_worker_rearms_after_becoming_ready() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-index-rearm-")
        .tempdir()?;
    let observation = std::sync::Arc::new(IndexJobs::default());
    let mut cfg = config(dir.path());
    cfg.store.faults = observation.clone();
    let host = Host::start(cfg).await?;
    let run = start_run_cmd(&host, "index-rearm", "index worker rearm").await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while observation.0.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    // This completes behind the startup request on the same single writer.
    let before = host.store().ui_backfill().await?;
    assert!(before.index_ready);
    let building = host.store().debug_rebuild_ui_index(false).await?;
    assert!(!building.index_ready);
    // The test does not call backfill again: the actual Host loop must observe and finish it.
    let recovered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = host.store().reader()?.ui_index_status()?;
            if state.generation == building.generation && state.index_ready {
                return Ok::<_, PersistError>(state);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let reply = get(&host, &format!("/v1/runs/{run}")).await?;
    let stopped = host.shutdown().await;
    assert!(stopped);
    assert_eq!(reply.status, 200);
    let recovered = recovered
        .map_err(|_| "Host exited after its first ready generation and never resumed")??;
    assert_eq!(recovered.pending_seq, None);
    assert_eq!(recovered.pending_key, None);
    Ok(())
}

#[cfg(debug_assertions)]
#[derive(Debug)]
struct IndexBarrier(std::sync::Arc<CommitBarrier>);
#[cfg(debug_assertions)]
impl FaultHooks for IndexBarrier {
    fn before_job(&self, job: &'static str) {
        if job == "UiBackfill" {
            assert!(self.0.before_commit().is_ok());
        }
    }
}
#[cfg(debug_assertions)]
#[derive(Debug)]
struct ReleaseIndex(std::sync::Arc<CommitBarrier>);
#[cfg(debug_assertions)]
impl Drop for ReleaseIndex {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn cr044_host_recovers_a_live_projection_sql_failure_after_ready() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-host-live-index-failure-")
        .tempdir()?;
    let jobs = std::sync::Arc::new(IndexJobs::default());
    let mut cfg = config(dir.path());
    cfg.store.faults = jobs.clone();
    let host = Host::start(cfg).await?;
    let run = start_run_cmd(&host, "live-index-failure", "observe index recovery").await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while jobs.0.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let before = host.store().ui_backfill().await?;
    assert!(before.index_ready);
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        "CREATE TRIGGER test_cr044_projection_failure BEFORE INSERT ON ui_event_index WHEN EXISTS(SELECT 1 FROM events WHERE seq=NEW.seq AND event_id='fault-source') BEGIN SELECT RAISE(ABORT,'injected projection write failure'); END;",
    )?;
    let failed = host
        .store()
        .commit(Commit {
            events: vec![NewEvent {
                project_id: host.project_id.clone(),
                run_id: Some(run.clone()),
                event_id: "fault-source".into(),
                kind: ProducedEventKind::RunnerDiagnostic,
                payload: json!({"reason":"fixture"}),
                intent: Intent::Record,
            }],
            ..Commit::default()
        })
        .await;
    assert!(failed.is_err());
    let recovered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = host.store().reader()?.ui_index_status()?;
            if state.generation > before.generation && state.index_ready {
                return Ok::<_, PersistError>(state);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let reply = get(&host, &format!("/v1/runs/{run}")).await?;
    assert!(host.shutdown().await);
    assert_eq!(reply.status, 200);
    let ready = recovered
        .map_err(|_| "a ready Host must wake after an actual live projection SQL failure")??;
    assert_eq!(
        ready.generation,
        before.generation + 1,
        "one failed transaction arms one reusable build"
    );
    Ok(())
}

// S1's ApproveSpec reuses world/approval.rs through the module path other binaries already
// declare (recovery.rs). The persistence scan refuses #[path] and include!, tests included.
#[cfg(debug_assertions)]
mod pty;
#[cfg(debug_assertions)]
mod world;

mod ui_queries {
    use super::*;
    mod cr044_cost;
    #[cfg(debug_assertions)]
    mod cr044_fanout;
    mod cr044_world;
    #[cfg(debug_assertions)]
    mod s1_control;
    #[cfg(debug_assertions)]
    mod s3_one_h;
    mod s3_projection_ui;
    #[cfg(debug_assertions)]
    mod s3_registry;
    #[cfg(debug_assertions)]
    mod s5_get_run_port;
    mod s6_mode_pending;
}

// A frozen event names immutable candidate metadata, as the real producer does.
fn seed_timeline_candidate(db: &Path, run: &str, candidate: &str) -> R {
    seed_sql(
        db,
        &format!(
            "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES('{candidate}','{run}','0123456789abcdef0123456789abcdef01234567','0123456789abcdef0123456789abcdef01234567',printf('%064d',1),printf('%064d',2),printf('%064d',3),'/fixture','FROZEN','2026-11-30T00:00:00Z');"
        ),
    )
}
