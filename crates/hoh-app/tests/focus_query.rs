//! AC-011-03 (`TEST-011-03`, integration per CTO Q10): drives `hoh_client::focus` query/fold and
//! artifact-segment resolution over HTTP against an in-process product `Host` whose facts come
//! solely from real producers (product runner, `team::checkpoint` + `handover` for H13, native
//! `codex-app-server-v1` public stream normaliser, and sealed `public_segments`). Zero SQL seeding.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
#[allow(dead_code)]
mod wire;
mod world;

use hoh_client::HostInfo;
use hoh_client::focus::{
    FocusQuery, SegmentBody, fetch_page, fold_focus_pages, is_handoff_kind, load_focus,
    resolve_block,
};
use hoh_core::persistence::TimelinePage;
use serde_json::{Value, json};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = "S6_INTERNAL_SECRET_9f8e7d";

fn host_info(host: &hoh_app::host::Host) -> HostInfo {
    HostInfo {
        pid: std::process::id(),
        socket: host.socket.clone(),
        token: host.token.clone(),
    }
}

/// Every page the host answers for the client's own request path of `query`, at the first page's watermark and
/// unfolded: what the query layer of ADR-041 decision 75 alone delivers, before `fold_focus_pages`.
fn raw_pages(info: &HostInfo, query: &FocusQuery) -> R<Vec<TimelinePage>> {
    let mut pages: Vec<TimelinePage> = Vec::new();
    let mut cursors = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let watermark = pages.first().map(|page| page.watermark);
        let page = fetch_page(info, query, watermark, cursor.as_deref())?;
        let next = page.next_cursor.clone();
        pages.push(page);
        match next {
            Some(next) if cursors.insert(next.clone()) => cursor = Some(next),
            _ => break,
        }
    }
    Ok(pages)
}

/// AC-011-03 「内部字段不在响应」 on an answer as the host sent it, `head` and `body` as bytes: the secret is nowhere in
/// them, and no key and no string at any depth of the JSON is an internal field or holds the secret, however it is
/// escaped; a string that is itself JSON is looked into too. The JSON objects are counted into `objects`.
fn holds_no_internal_field(head: &[u8], body: &[u8], objects: &mut usize) -> R<Value> {
    for (what, bytes) in [("head", head), ("body", body)] {
        if pty::find(bytes, SECRET.as_bytes(), 0).is_some() {
            return Err(format!("the internal secret in the answer's {what}").into());
        }
    }
    fn text(text: &str, at: &str) -> R {
        if text.contains(SECRET) {
            return Err(format!("the internal secret at {at}").into());
        }
        Ok(())
    }
    fn look(value: &Value, at: &str, objects: &mut usize) -> R {
        match value {
            Value::Object(fields) => {
                *objects += 1;
                for (key, value) in fields {
                    let named = key.to_ascii_lowercase();
                    if ["thinking", "system_prompt", "authorization", "env"]
                        .contains(&named.as_str())
                    {
                        return Err(format!("internal field {at}/{key}").into());
                    }
                    text(key, &format!("the key {at}/{key}"))?;
                    look(value, &format!("{at}/{key}"), objects)?;
                }
            }
            Value::Array(items) => {
                for (i, value) in items.iter().enumerate() {
                    look(value, &format!("{at}/{i}"), objects)?;
                }
            }
            Value::String(said) => {
                text(said, at)?;
                if let Ok(inner @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str(said)
                {
                    look(&inner, &format!("{at} (JSON in it)"), &mut 0)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let answer: Value = serde_json::from_slice(body)?;
    look(&answer, "", objects)?;
    Ok(answer)
}

/// An answer's status, head and body.
type Raw = (u16, Vec<u8>, Vec<u8>);

/// Every page of `query`, each as the host sent it ([`holds_no_internal_field`]); how many objects were looked at.
fn raw_pages_hold_no_internal_field(get: &dyn Fn(&str) -> R<Raw>, query: &FocusQuery) -> R<usize> {
    let mut objects = 0;
    let (mut watermark, mut cursor) = (None, None::<String>);
    let mut cursors = std::collections::BTreeSet::new();
    loop {
        let path = query.path(watermark, cursor.as_deref());
        let (status, head, body) = get(&path)?;
        assert_eq!(status, 200, "{path}");
        let page = holds_no_internal_field(&head, &body, &mut objects)
            .map_err(|e| format!("{path}: {e}"))?;
        watermark = page["watermark"].as_i64();
        match page["next_cursor"].as_str() {
            Some(next) if cursors.insert(next.to_owned()) => cursor = Some(next.to_owned()),
            _ => return Ok(objects),
        }
    }
}

/// The reader of [`holds_no_internal_field`]: each place an answer can carry an internal field in is refused.
#[test]
fn the_internal_field_reader_looks_everywhere() -> R {
    let ok =
        |head: &str, body: &str| holds_no_internal_field(head.as_bytes(), body.as_bytes(), &mut 0);
    ok(
        "HTTP/1.1 200 OK",
        r#"{"items":[{"text":"environment, thinking"}]}"#,
    )?;
    let escaped = format!("\\u0053{}", &SECRET[1..]);
    for (head, body) in [
        (format!("X-Debug: {SECRET}"), "{}".to_owned()),
        (String::new(), format!(r#"{{"a":["{SECRET}"]}}"#)),
        (String::new(), format!(r#"{{"a":[{{"{SECRET}":true}}]}}"#)),
        (String::new(), format!(r#"{{"a":"{escaped}"}}"#)),
        (String::new(), format!(r#"{{"{escaped}":1}}"#)),
        (String::new(), r#"{"a":[{"Thinking":null}]}"#.to_owned()),
        (String::new(), r#"{"a":"{\"env\":{}}"}"#.to_owned()),
    ] {
        assert!(ok(&head, &body).is_err(), "{head} {body} passed");
    }
    Ok(())
}

#[test]
fn test_011_03_focus_query_fold_h13_and_missing_segment() -> R {
    let world = world::World::named("focus-011-03")?;
    world.commit_project(&world::fixture_spec())?;
    // Same agent (`codex`) holds TWO roles (`developer` and `cto`); `developer` later rebinds to
    // `claude`, giving three sessions S1 (developer/epoch1), S2 (developer/epoch2), S3 (cto/epoch1).
    let team = [
        ("commander", "claude"),
        ("cto", "codex"),
        ("developer", "codex"),
        ("qa", "pi"),
        ("reviewer", "pi"),
        ("researcher", "pi"),
    ];
    world.configure(&team, "")?;
    world.register()?;

    let big_tool_output = format!("Authorization: Bearer {SECRET}\nA1_TOOL_LOG_LINE\n").repeat(600);
    assert!(
        big_tool_output.len() > 16 * 1024,
        "tool output must exceed 16 KiB so persistence seals a real public_segments object"
    );

    let a1_extra_notes = json!([
        {
            "method": "item/started",
            "params": {
                "threadId": "$THREAD",
                "turnId": "$TURN",
                "item": {
                    "type": "reasoning",
                    "id": "item-secret-reasoning",
                    "summary": [SECRET],
                    "content": [SECRET]
                },
                "startedAtMs": 10
            }
        },
        {
            "method": "item/completed",
            "params": {
                "threadId": "$THREAD",
                "turnId": "$TURN",
                "item": {
                    "type": "reasoning",
                    "id": "item-secret-reasoning",
                    "summary": [SECRET],
                    "content": [SECRET]
                },
                "completedAtMs": 11
            }
        },
        {
            "method": "item/started",
            "params": {
                "threadId": "$THREAD",
                "turnId": "$TURN",
                "item": {
                    "type": "commandExecution",
                    "id": "item-s6-tool",
                    "command": "echo a1-tool",
                    "commandActions": [],
                    "cwd": "/hoh-suite",
                    "status": "inProgress"
                },
                "startedAtMs": 12
            }
        },
        {
            "method": "item/completed",
            "params": {
                "threadId": "$THREAD",
                "turnId": "$TURN",
                "item": {
                    "type": "commandExecution",
                    "id": "item-s6-tool",
                    "command": "echo a1-tool",
                    "commandActions": [],
                    "cwd": "/hoh-suite",
                    "status": "completed",
                    "aggregatedOutput": big_tool_output,
                    "exitCode": 0,
                    "durationMs": 5
                },
                "completedAtMs": 13
            }
        },
        {
            "method": "error",
            "params": {
                "threadId": "$THREAD",
                "turnId": "$TURN",
                "willRetry": true,
                "error": {
                    "message": "A1_PUBLIC_ERROR_TEXT",
                    "codexErrorInfo": null,
                    "additionalDetails": null
                }
            }
        }
    ]);

    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix": "t1", "role": "developer", "writer": false},
            {"suffix": "cto", "role": "cto", "writer": false}
        ]),
    )?;
    world.setting(
        &["developer", "tasks"],
        json!({
            "t1": {
                "commit": false,
                "public_text": "A1_PUBLIC_MESSAGE_TEXT",
                "extra_notes": a1_extra_notes
            },
            "cto": {
                "work_as_developer": true,
                "commit": false,
                "public_text": "CTO_S3_PUBLIC_MESSAGE"
            }
        }),
    )?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        world.seed_spec()?;
        let run = runtime.block_on(world::start_run(&host, "s6-011-03", "focus query test"))?;
        let a1 = format!("{run}-t1/attempt-1");
        let a_cto = format!("{run}-cto/attempt-1");

        // Wait for both A1 (developer/epoch1/S1) and A_cto (cto/epoch1/S3) to settle through real runner.
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a1}'"),
            "SETTLED",
            Duration::from_secs(90),
        )?;
        world.wait(
            &format!("SELECT state FROM attempts WHERE attempt_id = '{a_cto}'"),
            "SETTLED",
            Duration::from_secs(90),
        )?;

        let s1 = world.query(&format!(
            "SELECT session_id FROM attempts WHERE attempt_id = '{a1}'"
        ))?;
        let s3 = world.query(&format!(
            "SELECT session_id FROM attempts WHERE attempt_id = '{a_cto}'"
        ))?;
        assert!(
            !s1.is_empty() && !s3.is_empty() && s1 != s3,
            "s1={s1} s3={s3}"
        );

        // Produce H13 through real ConfigureTeam + team::checkpoint + handover::prepare + bind_session + handover::settle.
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let team_rev = snap["projection"]["team_revision"]
            .as_i64()
            .ok_or("team_revision")?;
        let rebind = json!({
            "schema_version": "1.0",
            "command_id": "s6-011-03-rebind",
            "idempotency_key": "s6-011-03-rebind",
            "expected_revision": team_rev,
            "kind": "ConfigureTeam",
            "run_id": run,
            "payload": {"apply_at": "checkpoint", "bindings": {"developer": {"agent": "claude"}}}
        });
        let (status, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&rebind),
        ))?;
        assert_eq!(status, 202, "rebind: {reply}");

        // Wait for both real H13 events: handoff.prepared (h1) and handoff.delivered (h2).
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'handoff.prepared' \
                 AND json_extract(payload_json, '$.role') = 'developer'"
            ),
            "1",
            Duration::from_secs(30),
        )?;
        world.wait(
            &format!(
                "SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'handoff.delivered' \
                 AND json_extract(payload_json, '$.role') = 'developer'"
            ),
            "1",
            Duration::from_secs(30),
        )?;

        // Pause the Run so no background runner activity alters counts during read-only Focus queries.
        let (_, snap) = runtime.block_on(world::exchange(
            &host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        let run_rev = snap["revision"].as_i64().ok_or("run revision")?;
        let pause = json!({
            "schema_version": "1.0",
            "command_id": "s6-011-03-pause",
            "idempotency_key": "s6-011-03-pause",
            "expected_revision": run_rev,
            "kind": "PauseRun",
            "run_id": run,
            "payload": {"reason": "freeze for read-only focus queries"}
        });
        let (status, reply) =
            runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&pause)))?;
        assert_eq!(status, 202, "pause: {reply}");
        world.wait(
            &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
            "PAUSED",
            Duration::from_secs(30),
        )?;

        let s2 = world.query(&format!(
            "SELECT session_id FROM role_bindings WHERE run_id = '{run}' AND role = 'developer' AND role_epoch = 2"
        ))?;
        assert!(
            !s2.is_empty() && s2 != s1 && s2 != s3,
            "three distinct sessions: {s1}, {s2}, {s3}"
        );

        let h1_seq: i64 = world
            .query(&format!(
                "SELECT seq FROM events WHERE run_id = '{run}' AND kind = 'handoff.prepared' \
                 AND json_extract(payload_json, '$.role') = 'developer'"
            ))?
            .parse()?;
        let h2_seq: i64 = world
            .query(&format!(
                "SELECT seq FROM events WHERE run_id = '{run}' AND kind = 'handoff.delivered' \
                 AND json_extract(payload_json, '$.role') = 'developer'"
            ))?
            .parse()?;

        // Verify the sealed public_segments object for A1's public.tool_completed exists, then unlink
        // ONLY the backing file on disk to produce a genuine missing public log segment (missing_file).
        let seg_rows = world.rows(&format!(
            "SELECT ps.artifact_id, a.path FROM public_segments ps \
             JOIN artifacts a ON a.artifact_id = ps.artifact_id \
             WHERE ps.attempt_id = '{a1}' ORDER BY ps.created_seq, ps.first_offset"
        ))?;
        assert!(
            !seg_rows.is_empty(),
            "A1 must have a real sealed public_segments row from >16 KiB tool output"
        );
        let missing_artifact_id = seg_rows[0]["artifact_id"]
            .as_str()
            .ok_or("artifact_id")?
            .to_owned();
        let missing_rel_path = seg_rows[0]["path"].as_str().ok_or("path")?.to_owned();
        let missing_abs_path = world.project().join(&missing_rel_path);
        assert!(
            missing_abs_path.is_file(),
            "sealed object file must exist before simulating missing file: {}",
            missing_abs_path.display()
        );
        std::fs::remove_file(&missing_abs_path)?;

        // Snapshot counts before all Focus & artifact queries (must not spawn or write tasks/attempts).
        let snapshot_counts = || -> R<(String, String, String, String, usize)> {
            Ok((
                world.query("SELECT count(*) FROM commands")?,
                world.query("SELECT count(*) FROM tasks")?,
                world.query("SELECT count(*) FROM attempts")?,
                world.query("SELECT count(*) FROM events")?,
                world.log("turns.jsonl")?.len(),
            ))
        };
        let counts_before = snapshot_counts()?;

        let info = host_info(&host);
        // What the queries of the client really get is written down as the host sends it, before any type of the client's
        // drops a field of it.
        let wire = wire::Wire::front(&world.project())?;

        // 1. Traverse Focus by A1 with small page size (limit=2) so client pagination + TimelineFold run.
        let a1_view = load_focus(
            &info,
            &FocusQuery::for_attempt(&run, "developer", 1, &a1, Some(s1.clone())).with_limit(2),
        )?;
        assert!(
            a1_view.pages_fetched >= 2,
            "limit=2 must exercise real client pagination, got {} page(s)",
            a1_view.pages_fetched
        );
        // Strictly ascending seq, no duplicates, no mixing role/epoch/attempt/session.
        assert!(
            a1_view.blocks.windows(2).all(|w| w[0].seq < w[1].seq),
            "A1 blocks must be in strict seq order: {:?}",
            a1_view.blocks
        );
        for block in &a1_view.blocks {
            assert_eq!(block.role.as_deref(), Some("developer"), "{block:?}");
            assert_eq!(block.role_epoch, Some(1), "{block:?}");
            assert_eq!(block.attempt_id.as_deref(), Some(a1.as_str()), "{block:?}");
            assert_eq!(block.session_id.as_deref(), Some(s1.as_str()), "{block:?}");
        }
        // Must contain A1's public tool start, tool end (with artifact ref), error, and message in order.
        let tool_start = a1_view
            .blocks
            .iter()
            .find(|b| b.kind == "public.tool_started")
            .ok_or_else(|| {
                format!(
                    "missing public.tool_started in A1 focus: {:?}",
                    a1_view.blocks
                )
            })?;
        let tool_end = a1_view
            .blocks
            .iter()
            .find(|b| b.kind == "public.tool_completed")
            .ok_or_else(|| {
                format!(
                    "missing public.tool_completed in A1 focus: {:?}",
                    a1_view.blocks
                )
            })?;
        let pub_error = a1_view
            .blocks
            .iter()
            .find(|b| {
                (b.kind == "public.diagnostic" && b.summary.contains("A1_PUBLIC_ERROR_TEXT"))
                    || b.kind == "adapter.error"
            })
            .ok_or_else(|| format!("missing public error in A1 focus: {:?}", a1_view.blocks))?;
        let pub_msg = a1_view
            .blocks
            .iter()
            .find(|b| b.kind == "public.message" && b.summary.contains("A1_PUBLIC_MESSAGE_TEXT"))
            .ok_or_else(|| format!("missing public.message in A1 focus: {:?}", a1_view.blocks))?;
        assert!(
            tool_start.seq < tool_end.seq
                && tool_end.seq < pub_error.seq
                && pub_error.seq < pub_msg.seq,
            "expected tool_start({}) < tool_end({}) < error({}) < message({})",
            tool_start.seq,
            tool_end.seq,
            pub_error.seq,
            pub_msg.seq
        );
        // Verify A1's public blocks are complete (every persisted public_native_parts row present in
        // strict seq order) and that tool_start < tool_end < error < message in BOTH received_offset and seq.
        let part_rows = world.rows(&format!(
            "SELECT DISTINCT created_seq FROM public_native_parts WHERE attempt_id = '{a1}' ORDER BY created_seq"
        ))?;
        let all_part_seqs: Vec<i64> = part_rows
            .iter()
            .filter_map(|r| r["created_seq"].as_i64())
            .collect();
        let seen_public_seqs: Vec<i64> = a1_view
            .blocks
            .iter()
            .filter(|b| b.kind.starts_with("public."))
            .map(|b| b.seq)
            .collect();
        assert_eq!(
            seen_public_seqs, all_part_seqs,
            "A1 Focus must return every committed public part in seq order"
        );
        let offset_of = |seq: i64| -> R<i64> {
            Ok(world
                .query(&format!(
                    "SELECT received_offset FROM public_native_parts WHERE attempt_id = '{a1}' AND created_seq = {seq}"
                ))?
                .parse()?)
        };
        assert!(
            offset_of(tool_start.seq)? < offset_of(tool_end.seq)?
                && offset_of(tool_end.seq)? < offset_of(pub_error.seq)?
                && offset_of(pub_error.seq)? < offset_of(pub_msg.seq)?,
            "A1 message/tool/error must also be ordered by received_offset"
        );
        // Attempt-only query (without session_id) also includes adapter.error and keeps handoffs empty.
        let a1_no_sess = load_focus(
            &info,
            &FocusQuery::for_attempt(&run, "developer", 1, &a1, None),
        )?;
        assert!(
            a1_no_sess.blocks.iter().any(|b| b.kind == "adapter.error"),
            "attempt-only A1 Focus must include adapter.error: {:?}",
            a1_no_sess.blocks
        );
        assert!(
            a1_no_sess.handoffs.is_empty(),
            "attempt-only A1 Focus must have empty handoffs"
        );
        assert!(
            a1_view.handoffs.is_empty(),
            "Attempt filter must have empty handoffs: {:?}",
            a1_view.handoffs
        );

        // 2. H13 role/epoch and session views item by item, plus Attempt filter empty.
        let handoff_seqs = |view: &hoh_client::focus::FocusView| -> Vec<i64> {
            view.handoffs.iter().map(|b| b.seq).collect()
        };
        let dev_e1 = load_focus(
            &info,
            &FocusQuery::for_role_epoch(&run, "developer", 1).with_limit(2),
        )?;
        let dev_e2 = load_focus(
            &info,
            &FocusQuery::for_role_epoch(&run, "developer", 2).with_limit(2),
        )?;
        let sess_s1 = load_focus(&info, &FocusQuery::for_session(&run, &s1).with_limit(2))?;
        let sess_s2 = load_focus(&info, &FocusQuery::for_session(&run, &s2).with_limit(2))?;
        let mixed_e2_s1 = load_focus(
            &info,
            &FocusQuery::for_role_epoch_session(&run, "developer", 2, &s1),
        )?;
        let s1_with_a1 = load_focus(&info, &FocusQuery::for_session(&run, &s1).with_attempt(&a1))?;
        let dev_e1_with_a1 = load_focus(
            &info,
            &FocusQuery::for_role_epoch(&run, "developer", 1).with_attempt(&a1),
        )?;
        let qa_e1 = load_focus(&info, &FocusQuery::for_role_epoch(&run, "qa", 1))?;
        let cto_with_attempt = load_focus(
            &info,
            &FocusQuery::for_attempt(&run, "cto", 1, &a_cto, Some(s3.clone())),
        )?;

        assert_eq!(handoff_seqs(&dev_e1), vec![h1_seq], "developer/epoch1 H13");
        assert_eq!(
            handoff_seqs(&dev_e2),
            vec![h1_seq, h2_seq],
            "developer/epoch2 H13"
        );
        assert_eq!(handoff_seqs(&sess_s1), vec![h1_seq], "session S1 H13");
        assert_eq!(handoff_seqs(&sess_s2), vec![h2_seq], "session S2 H13");
        assert!(
            handoff_seqs(&mixed_e2_s1).is_empty(),
            "developer/epoch2/S1 must never mix from.session with to.epoch"
        );
        assert!(
            handoff_seqs(&s1_with_a1).is_empty(),
            "session S1 + attempt_id=A1 must have empty handoffs (never infer Attempt from session)"
        );
        assert!(
            handoff_seqs(&dev_e1_with_a1).is_empty(),
            "developer/epoch1 + attempt_id=A1 must have empty handoffs"
        );
        assert!(
            handoff_seqs(&qa_e1).is_empty(),
            "qa/epoch1 has no H13 handoffs"
        );
        assert!(
            handoff_seqs(&cto_with_attempt).is_empty(),
            "cto + attempt_id=A_cto has no handoffs"
        );

        // ADR-041 decision 75 filters an Attempt twice, in the query and in the fold. Each layer is
        // checked on its own here so that neither hides the loss of the other (M4T02S6-100).
        // Layer 1, the query: the host's raw pages for the client's own Attempt-filtered request
        // paths, before any fold, hold only blocks of that exact Attempt and no handoff.
        for query in [
            FocusQuery::for_attempt(&run, "developer", 1, &a1, Some(s1.clone())).with_limit(2),
            FocusQuery::for_attempt(&run, "developer", 1, &a1, None).with_limit(2),
            FocusQuery::for_session(&run, &s1)
                .with_attempt(&a1)
                .with_limit(2),
            FocusQuery::for_role_epoch(&run, "developer", 1)
                .with_attempt(&a1)
                .with_limit(2),
        ] {
            let path = query.path(None, None);
            let pages = raw_pages(&info, &query)?;
            let items: Vec<_> = pages.iter().flat_map(|page| page.items.iter()).collect();
            assert!(!items.is_empty(), "query layer: no block for {path}");
            for block in items {
                assert_eq!(
                    block.attempt_id.as_deref(),
                    Some(a1.as_str()),
                    "query layer: the host must answer {path} with A1 blocks only, before any fold: {block:?}"
                );
                assert!(
                    !is_handoff_kind(&block.kind),
                    "query layer: a handoff in the host's answer to {path}: {block:?}"
                );
            }
        }
        // Layer 2, the fold: real pages fetched WITHOUT an Attempt filter hold H13's handoffs
        // (attempt_id null) and the cto Attempt's blocks; folded with attempt_id=A1 they keep
        // exactly the blocks of A1.
        let run_wide = FocusQuery {
            run_id: run.clone(),
            role: None,
            role_epoch: None,
            attempt_id: None,
            session_id: None,
            watermark: None,
            limit: 2,
        };
        let s1_pages = raw_pages(&info, &FocusQuery::for_session(&run, &s1).with_limit(2))?;
        let dev_e1_pages = raw_pages(
            &info,
            &FocusQuery::for_role_epoch(&run, "developer", 1).with_limit(2),
        )?;
        let run_pages = raw_pages(&info, &run_wide)?;
        let has =
            |pages: &[TimelinePage],
             pred: &dyn Fn(&hoh_core::persistence::BlockDescriptor) -> bool| {
                pages.iter().flat_map(|page| page.items.iter()).any(pred)
            };
        for (name, pages) in [
            ("session S1", &s1_pages),
            ("developer/epoch1", &dev_e1_pages),
        ] {
            assert!(
                has(pages, &|b| b.seq == h1_seq && b.attempt_id.is_none()),
                "fold layer: the unfiltered {name} pages must carry H13 h1 without attempt_id"
            );
        }
        assert!(
            has(&run_pages, &|b| b.attempt_id.as_deref()
                == Some(a_cto.as_str())),
            "fold layer: the run-wide pages must carry the cto Attempt's blocks"
        );
        // H13 whole, as the host sent it and before the copy below is relabelled: neither handoff has an attempt_id.
        for (name, pages) in [
            ("run-wide", &run_pages),
            (
                "developer/epoch2",
                &raw_pages(&info, &FocusQuery::for_role_epoch(&run, "developer", 2))?,
            ),
        ] {
            let sent: Vec<(i64, Option<&str>)> = pages
                .iter()
                .flat_map(|page| page.items.iter())
                .filter(|block| is_handoff_kind(&block.kind))
                .map(|block| (block.seq, block.attempt_id.as_deref()))
                .collect();
            assert_eq!(
                sent,
                [(h1_seq, None), (h2_seq, None)],
                "query layer: H13 in the {name} pages"
            );
        }
        // A copy of the run-wide pages in which every handoff carries the cto Attempt's id: a page
        // the host never sends, so the fold alone must drop a handoff of another Attempt.
        let mut mismatched_pages = run_pages.clone();
        let mut relabelled = 0usize;
        for block in mismatched_pages
            .iter_mut()
            .flat_map(|page| page.items.iter_mut())
            .filter(|block| is_handoff_kind(&block.kind))
        {
            block.attempt_id = Some(a_cto.clone());
            relabelled += 1;
        }
        assert!(relabelled >= 2, "fold layer: h1 and h2 relabelled");
        for (name, pages, expected) in [
            ("session S1", &s1_pages, Some(&s1_with_a1)),
            ("developer/epoch1", &dev_e1_pages, Some(&dev_e1_with_a1)),
            ("run-wide", &run_pages, None),
            (
                "run-wide with handoffs of the cto Attempt",
                &mismatched_pages,
                None,
            ),
        ] {
            let folded = fold_focus_pages(pages, Some(a1.as_str()))?;
            assert!(
                folded.handoffs.is_empty(),
                "fold layer: {name} pages folded with attempt_id=A1 kept handoffs: {:?}",
                folded.handoffs
            );
            assert!(
                !folded.blocks.is_empty(),
                "fold layer: {name} kept no A1 block"
            );
            for block in &folded.blocks {
                assert_eq!(
                    block.attempt_id.as_deref(),
                    Some(a1.as_str()),
                    "fold layer: {name} pages folded with attempt_id=A1 kept another Attempt's block: {block:?}"
                );
            }
            if let Some(expected) = expected {
                assert_eq!(
                    folded.blocks.iter().map(|b| b.seq).collect::<Vec<_>>(),
                    expected.blocks.iter().map(|b| b.seq).collect::<Vec<_>>(),
                    "fold layer: {name} pages folded with attempt_id=A1 differ from the host's A1 answer"
                );
            }
        }

        // 3. Query the other role (`cto`, same agent `codex`, session S3): no mixing, empty handoffs.
        let cto_role = load_focus(&info, &FocusQuery::for_role_epoch(&run, "cto", 1))?;
        let cto_sess = load_focus(&info, &FocusQuery::for_session(&run, &s3))?;
        assert!(
            cto_role
                .blocks
                .iter()
                .any(|b| b.kind == "public.message" && b.summary.contains("CTO_S3_PUBLIC_MESSAGE")),
            "cto role view must show cto message: {:?}",
            cto_role.blocks
        );
        assert!(
            cto_sess
                .blocks
                .iter()
                .any(|b| b.kind == "public.message" && b.summary.contains("CTO_S3_PUBLIC_MESSAGE")),
            "S3 session view must show cto message: {:?}",
            cto_sess.blocks
        );
        for b in &cto_role.blocks {
            assert_eq!(b.role.as_deref(), Some("cto"), "{b:?}");
            assert!(
                b.session_id.is_none() || b.session_id.as_deref() == Some(s3.as_str()),
                "cto role view must never mix developer sessions: {b:?}"
            );
            assert_ne!(b.attempt_id.as_deref(), Some(a1.as_str()), "{b:?}");
        }
        for b in &cto_sess.blocks {
            assert_eq!(b.role.as_deref(), Some("cto"), "{b:?}");
            assert_eq!(b.session_id.as_deref(), Some(s3.as_str()), "{b:?}");
            assert_ne!(b.attempt_id.as_deref(), Some(a1.as_str()), "{b:?}");
        }
        assert!(cto_role.handoffs.is_empty());
        assert!(cto_sess.handoffs.is_empty());

        // 4. Internal fields & secrets absent from every response.
        for view in [
            &a1_view, &dev_e1, &dev_e2, &sess_s1, &sess_s2, &cto_role, &cto_sess,
        ] {
            let serialized = serde_json::to_string(&view.blocks)?;
            assert!(
                !serialized.contains(SECRET),
                "internal secret leaked in Focus response: {serialized}"
            );
            for forbidden in [
                "\"thinking\"",
                "\"system_prompt\"",
                "\"authorization\"",
                "\"env\"",
            ] {
                assert!(
                    !serialized.contains(forbidden),
                    "internal field {forbidden} leaked in Focus response: {serialized}"
                );
            }
        }

        // And on the bytes the host sent for each of them, before a type drops the fields it does not know.
        let get = |path: &str| runtime.block_on(world::exchange_raw(&host, path));
        for query in [
            FocusQuery::for_attempt(&run, "developer", 1, &a1, Some(s1.clone())),
            FocusQuery::for_attempt(&run, "developer", 1, &a1, None),
            FocusQuery::for_role_epoch(&run, "developer", 1),
            FocusQuery::for_role_epoch(&run, "developer", 2),
            FocusQuery::for_session(&run, &s1),
            FocusQuery::for_session(&run, &s2),
            FocusQuery::for_role_epoch(&run, "cto", 1),
            FocusQuery::for_session(&run, &s3),
            run_wide.clone(),
        ] {
            let objects = raw_pages_hold_no_internal_field(&get, &query)?;
            assert!(objects > 1, "{} answered no block", query.path(None, None));
        }
        // And on what the client's own path received above, newest page first as it asks: every page of every load, each
        // of its answers read whole.
        let mut newest_first = 0;
        for page in wire.log() {
            if page.method != "GET" || !page.path.contains("/timeline") {
                continue;
            }
            assert_eq!(page.status(), Some(200), "{}", page.path);
            let mut objects = 0;
            holds_no_internal_field(&page.head, &page.answer, &mut objects)
                .map_err(|e| format!("{}: {e}", page.path))?;
            assert!(objects > 0, "{} answered no JSON object", page.path);
            newest_first += usize::from(page.path.contains("order=desc"));
        }
        let loaded: usize = [
            &a1_view,
            &a1_no_sess,
            &dev_e1,
            &dev_e2,
            &sess_s1,
            &sess_s2,
            &mixed_e2_s1,
            &s1_with_a1,
            &dev_e1_with_a1,
            &qa_e1,
            &cto_with_attempt,
        ]
        .iter()
        .map(|view| view.pages_fetched)
        .sum();
        assert!(
            loaded > 11 && newest_first >= loaded,
            "{newest_first} descending answers were looked at, the client loaded {loaded} pages"
        );

        // 5. Missing segment: ARTIFACT_NOT_FOUND with descriptor keeping identity and missing note, never empty success.
        assert!(
            tool_end
                .refs
                .iter()
                .any(|r| r.ref_type == "artifact" && r.id == missing_artifact_id),
            "tool_end descriptor must reference the sealed segment {missing_artifact_id}: {:?}",
            tool_end.refs
        );
        let resolved = resolve_block(&info, tool_end);
        assert_eq!(
            resolved.descriptor, *tool_end,
            "resolved block must preserve full descriptor identity"
        );
        let (_, seg_body) = resolved
            .segments
            .iter()
            .find(|(id, _)| id == &missing_artifact_id)
            .ok_or("missing segment entry not resolved")?;
        match seg_body {
            SegmentBody::Missing {
                status,
                code,
                reason,
                note,
            } => {
                assert_eq!(*status, 404);
                assert_eq!(code, "ARTIFACT_NOT_FOUND");
                assert_eq!(reason.as_deref(), Some("missing_file"));
                assert!(
                    note.contains("ARTIFACT_NOT_FOUND") && note.contains(&missing_artifact_id),
                    "missing note must name error and artifact identity: {note}"
                );
            }
            other => {
                return Err(format!(
                    "missing public log segment must yield ARTIFACT_NOT_FOUND, never empty success: {other:?}"
                )
                .into());
            }
        }

        // 6. Zero spawn or task/attempt/command writes during all Focus & artifact queries.
        let counts_after = snapshot_counts()?;
        assert_eq!(
            counts_after, counts_before,
            "Focus & artifact queries must not spawn agents or write commands/tasks/attempts/events"
        );
        let _: Value = json!({"a1_blocks": a1_view.blocks.len(), "h1": h1_seq, "h2": h2_seq});
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}
