use super::*;
use rusqlite::params;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn classified_artifact_keeps_timeline_identity_without_extending_block_ref() -> R {
    let payload = serde_json::json!({"artifacts":[{"artifact_id":"artifact-id","sha256":"a".repeat(64),
        "path":".hoh/objects/body","bytes":12,"mime":"application/octet-stream","kind":"candidate_diff",
        "name":"candidate.diff","text_kind":"text"}]});
    let refs = extract_refs(&payload, Some("spec"), Some("candidate"), Some("attempt"));
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].id, "artifact-id");
    assert_eq!(refs[0].sha256.as_deref(), Some("a".repeat(64).as_str()));
    assert_eq!(refs[0].candidate_id.as_deref(), Some("candidate"));
    assert!(
        serde_json::to_value(&refs[0])?.get("text_kind").is_none(),
        "BlockRef's closed schema is unchanged"
    );
    Ok(())
}

fn seeded_db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z');",
    )?;
    Ok(conn)
}

fn insert_indexed(
    conn: &Connection,
    event_id: &str,
    run_id: Option<&str>,
    kind: &str,
    payload: &Value,
) -> R<i64> {
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p',?1,?2,?3,?4,'2026-11-26T00:00:00Z')",
        params![event_id, run_id, kind, payload.to_string()],
    )?;
    let seq = conn.last_insert_rowid();
    super::super::ui::index_event(conn, 1, seq, run_id, kind, payload)?;
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through = ?1, target_watermark = ?1 WHERE generation = 1",
        params![seq],
    )?;
    Ok(seq)
}

#[test]
fn timeline_queries_use_designated_ui_event_index_plans() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let plans = [
        (
            "run_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.run_id = 'r1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui4_events_run_seq",
        ),
        (
            "iteration_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.iteration_key = 'k1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui4_events_iteration_seq",
        ),
        (
            "attempt_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.attempt_id = 'a1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui4_events_attempt_seq",
        ),
        (
            "role",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.role = 'developer' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui4_events_role_seq",
        ),
        (
            "session_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.session_id = 's1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui4_events_session_seq",
        ),
    ];
    for (label, sql, expected_index) in plans {
        let mut stmt = conn.prepare(sql)?;
        let details: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(3))?
            .collect::<Result<_, _>>()?;
        let joined = details.join(" | ");
        assert!(
            joined.contains(expected_index),
            "{label}: expected plan to use {expected_index}, got: {joined}"
        );
    }
    Ok(())
}

#[test]
fn timeline_sparse_and_no_match_queries_stay_within_decode_budget() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    for i in 0..600 {
        insert_indexed(
            &conn,
            &format!("ev/non-agent/{i:03}"),
            Some("r1"),
            "input.queued",
            &json!({"input_id": format!("inp-{i:03}"), "role": "developer", "role_epoch": 1}),
        )?;
    }
    let h_no_agent: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    let agent_seq = insert_indexed(
        &conn,
        "ev/agent/last",
        Some("r1"),
        "public.message",
        &json!({"block_id": "blk-last", "role": "qa", "role_epoch": 2, "text": "sparse match"}),
    )?;
    conn.execute_batch("COMMIT")?;

    // 1. No-match query (level=agent&limit=1 at h_no_agent): SQL pushdown decodes 0 payloads.
    let (empty_page, empty_stats) = query_with_stats(
        &conn,
        "run_timeline",
        &TimelineFilter {
            run_id: Some("r1".to_owned()),
            level: Some(Layer::Agent),
            watermark: Some(h_no_agent),
            limit: 1,
            ..TimelineFilter::default()
        },
    )
    .expect("no-match agent query");
    assert!(empty_page.items.is_empty());
    assert!(empty_page.next_cursor.is_none());
    assert_eq!(
        empty_stats.payloads_decoded, 0,
        "no-match level=agent decoded {} payloads across 600 non-agent events",
        empty_stats.payloads_decoded
    );
    assert_eq!(empty_stats.rows_read, 0);

    // 2. Sparse match query (level=agent&limit=1 at agent_seq): SQL pushdown reads/decodes <= 2 rows.
    let (sparse_page, sparse_stats) = query_with_stats(
        &conn,
        "run_timeline",
        &TimelineFilter {
            run_id: Some("r1".to_owned()),
            level: Some(Layer::Agent),
            watermark: Some(agent_seq),
            limit: 1,
            ..TimelineFilter::default()
        },
    )
    .expect("sparse agent query");
    assert_eq!(sparse_page.items.len(), 1);
    assert_eq!(sparse_page.items[0].seq, agent_seq);
    assert!(sparse_page.next_cursor.is_none());
    assert!(
        sparse_stats.payloads_decoded <= 2,
        "sparse level=agent decoded {} payloads across 600 non-agent events",
        sparse_stats.payloads_decoded
    );
    assert!(sparse_stats.rows_read <= 2);

    // 3. Combined role + role_epoch pushdown over 600 developer/epoch-1 events.
    let (role_page, role_stats) = query_with_stats(
        &conn,
        "run_timeline",
        &TimelineFilter {
            run_id: Some("r1".to_owned()),
            role: Some("qa".to_owned()),
            role_epoch: Some(2),
            watermark: Some(agent_seq),
            limit: 1,
            ..TimelineFilter::default()
        },
    )
    .expect("role+epoch query");
    assert_eq!(role_page.items.len(), 1);
    assert_eq!(role_page.items[0].seq, agent_seq);
    assert!(role_stats.payloads_decoded <= 2);

    // 4. Combined role + unmatched role_epoch pushdown -> 0 rows decoded.
    let (no_epoch, no_epoch_stats) = query_with_stats(
        &conn,
        "run_timeline",
        &TimelineFilter {
            run_id: Some("r1".to_owned()),
            role: Some("developer".to_owned()),
            role_epoch: Some(99),
            watermark: Some(agent_seq),
            limit: 1,
            ..TimelineFilter::default()
        },
    )
    .expect("unmatched role_epoch");
    assert!(no_epoch.items.is_empty());
    assert!(no_epoch.next_cursor.is_none());
    assert_eq!(no_epoch_stats.payloads_decoded, 0);
    Ok(())
}

#[test]
fn timeline_post_decode_h13_filter_caps_scan_and_returns_continuation_cursor() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    // Seed 600 handoff.prepared rows where from=(epoch 1, S1) and to=(epoch 2, S2):
    // querying role=developer&role_epoch=2&session_id=S1 cannot match either side under H13,
    // which requires decoding payload_json. Must bound per-page scan and return continuation cursors.
    for i in 0..600 {
        insert_indexed(
            &conn,
            &format!("ev/h13/miss/{i:03}"),
            Some("r1"),
            "handoff.prepared",
            &json!({
                "run_id": "r1",
                "role": "developer",
                "role_epoch": 2,
                "from": {"role_epoch": 1, "session_id": "S1"},
                "to": {"role_epoch": 2, "session_id": "S2"},
                "message_id": format!("m-{i:03}")
            }),
        )?;
    }
    let match_seq = insert_indexed(
        &conn,
        "ev/h13/hit",
        Some("r1"),
        "handoff.prepared",
        &json!({
            "run_id": "r1",
            "role": "developer",
            "role_epoch": 2,
            "from": {"role_epoch": 1, "session_id": "S0"},
            "to": {"role_epoch": 2, "session_id": "S1"},
            "message_id": "m-hit"
        }),
    )?;
    conn.execute_batch("COMMIT")?;

    let mut cursor: Option<String> = None;
    let mut found = Vec::new();
    let mut pages = 0usize;
    loop {
        pages += 1;
        assert!(pages <= 20, "continuation cursors failed to converge");
        let (page, stats) = query_with_stats(
            &conn,
            "run_timeline",
            &TimelineFilter {
                run_id: Some("r1".to_owned()),
                level: Some(Layer::Agent),
                role: Some("developer".to_owned()),
                role_epoch: Some(2),
                session_id: Some("S1".to_owned()),
                watermark: Some(match_seq),
                limit: 1,
                cursor: cursor.clone(),
                ..TimelineFilter::default()
            },
        )
        .expect("paged h13 scan");
        assert!(
            stats.rows_read <= 256 && stats.payloads_decoded <= 256,
            "page {pages} exceeded per-page scan cap: {stats:?}"
        );
        for item in page.items {
            found.push(item.seq);
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(
        pages >= 3,
        "expected bounded scan across 601 H13 handoffs to yield continuation cursors, got {pages} page(s)"
    );
    assert_eq!(found, vec![match_seq]);
    Ok(())
}

#[test]
fn timeline_level_pushdown_matches_classification_including_tail_hidden_and_unknown() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    let s_sn_proj = insert_indexed(
        &conn,
        "ev/sn-proj",
        Some("r1"),
        "session.native",
        &json!({"note": "no epoch"}),
    )?;
    let s_sn_agent = insert_indexed(
        &conn,
        "ev/sn-agent",
        Some("r1"),
        "session.native",
        &json!({"role": "developer", "role_epoch": 1}),
    )?;
    let s_unknown = insert_indexed(
        &conn,
        "ev/unk",
        Some("r1"),
        "fixture.custom_future",
        &json!({"note": "future"}),
    )?;
    let s_close = insert_indexed(
        &conn,
        "ev/close1",
        Some("r1"),
        "iteration.completed",
        &json!({"iteration": 1}),
    )?;
    // Open tail event after iteration 1 close:
    let s_tail_agent = insert_indexed(
        &conn,
        "ev/tail-msg",
        Some("r1"),
        "public.message",
        &json!({"block_id": "blk-tail", "role": "developer", "role_epoch": 1, "text": "tail"}),
    )?;
    let h_before_stop = s_tail_agent;
    // Terminal run.result hides the open tail iteration at h_after_stop:
    let h_after_stop = insert_indexed(
        &conn,
        "ev/run-done",
        Some("r1"),
        "run.result",
        &json!({"state": "COMPLETED"}),
    )?;
    conn.execute_batch("COMMIT")?;

    let seqs = |level: Layer, h: i64| -> Vec<i64> {
        query(
            &conn,
            "run_timeline",
            &TimelineFilter {
                run_id: Some("r1".to_owned()),
                level: Some(level),
                watermark: Some(h),
                limit: 100,
                ..TimelineFilter::default()
            },
        )
        .expect("query")
        .items
        .into_iter()
        .map(|d| d.seq)
        .collect()
    };

    // Before terminal stop: tail public.message is in Agent, NOT in Project.
    assert_eq!(
        seqs(Layer::Agent, h_before_stop),
        vec![s_sn_agent, s_tail_agent]
    );
    assert_eq!(
        seqs(Layer::Project, h_before_stop),
        vec![s_sn_proj, s_unknown, s_close]
    );
    assert_eq!(
        seqs(Layer::Iteration, h_before_stop),
        vec![s_unknown, s_close]
    );

    // After terminal stop: open tail public.message moves out of Agent into Project only.
    assert_eq!(seqs(Layer::Agent, h_after_stop), vec![s_sn_agent]);
    assert_eq!(
        seqs(Layer::Project, h_after_stop),
        vec![s_sn_proj, s_unknown, s_close, s_tail_agent, h_after_stop]
    );
    assert_eq!(
        seqs(Layer::Iteration, h_after_stop),
        vec![s_unknown, s_close]
    );
    Ok(())
}

fn assert_bounded_16n(label: &str, small: QueryStats, big: QueryStats) {
    // DC-M4T03S5b's exact ceiling, in addition to the original diagnostics below.
    for (metric, n, n16) in [
        ("vm_steps", small.vm_steps, big.vm_steps),
        (
            "payloads_decoded",
            small.payloads_decoded as u64,
            big.payloads_decoded as u64,
        ),
        ("statements", small.statements, big.statements),
        (
            "compiled_statements",
            small.compiled_statements,
            big.compiled_statements,
        ),
    ] {
        assert!(
            n16 * 2 <= n * 3,
            "{label}: {metric} exceeds 1.5x; N={small:?}; 16N={big:?}"
        );
    }
    eprintln!("{label}: N={small:?}; 16N={big:?}");
    assert!(small.statements > 0 && big.statements > 0);
    assert!(
        big.statements <= small.statements * 3 / 2 + 4,
        "{label}: statement budget"
    );
    assert!(
        big.compiled_statements <= small.compiled_statements * 3 / 2 + 4,
        "{label}: compilation budget; N={small:?}; 16N={big:?}"
    );
    assert_eq!(small.fullscan_steps, 0, "{label}: fullscan at N");
    assert!(
        small.vm_steps > 0 && big.vm_steps > 0,
        "{label}: expected non-zero VM steps (small={small:?}, big={big:?})"
    );
    let vm_limit = (small.vm_steps * 3) / 2 + 250;
    assert!(
        big.vm_steps <= vm_limit,
        "{label}: 16N vm_steps={} exceeded 1.5x N vm_steps={} (limit={vm_limit}; small={small:?}, big={big:?})",
        big.vm_steps,
        small.vm_steps
    );
    let decode_limit = (small.payloads_decoded * 3) / 2 + 4;
    assert!(
        big.payloads_decoded <= decode_limit,
        "{label}: 16N payloads_decoded={} exceeded 1.5x N payloads_decoded={} (limit={decode_limit})",
        big.payloads_decoded,
        small.payloads_decoded
    );
    assert_eq!(
        big.fullscan_steps, 0,
        "{label}: fullscan_steps must be 0 at 16N, got {}",
        big.fullscan_steps
    );
}

fn seed_timeline_scale(n_events: usize, scenario: &str) -> R<(Connection, i64)> {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    let mut seq = 0i64;
    let mut push = |event_id: &str,
                    run_id: Option<&str>,
                    kind: &str,
                    role: Option<&str>,
                    epoch: Option<i64>,
                    iter_key: Option<&str>,
                    payload: &str|
     -> R<i64> {
        seq += 1;
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p',?1,?2,?3,?4,'2026-11-26T00:00:00Z')",
            params![event_id, run_id, kind, payload],
        )?;
        conn.execute(
                "INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id) \
                 VALUES(1,?1,?2,?3,NULL,?4,?5,NULL)",
                params![seq, run_id, iter_key, role, epoch],
            )?;
        Ok(seq)
    };

    let iter_r1 = crate::ids::child_id("r1", "iteration/1");
    conn.execute(
        "INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq) VALUES(1,'r1',1,?1,0)",
        params![&iter_r1],
    )?;

    match scenario {
        "dense_match" => {
            for i in 0..n_events {
                let eid = format!("ev/d/{i:06}");
                let p = format!(
                    r#"{{"block_id":"blk-{i}","role":"developer","role_epoch":1,"text":"msg {i}"}}"#
                );
                push(
                    &eid,
                    Some("r1"),
                    "public.message",
                    Some("developer"),
                    Some(1),
                    Some(&iter_r1),
                    &p,
                )?;
            }
        }
        "no_match" => {
            for i in 0..n_events {
                let eid = format!("ev/nm/{i:06}");
                let p = format!(r#"{{"input_id":"inp-{i}","role":"developer","role_epoch":1}}"#);
                push(
                    &eid,
                    Some("r1"),
                    "input.queued",
                    Some("developer"),
                    Some(1),
                    Some(&iter_r1),
                    &p,
                )?;
            }
        }
        "sparse_match" => {
            for i in 0..n_events {
                let eid = format!("ev/sp/{i:06}");
                let p = format!(r#"{{"input_id":"inp-{i}","role":"developer","role_epoch":1}}"#);
                push(
                    &eid,
                    Some("r1"),
                    "input.queued",
                    Some("developer"),
                    Some(1),
                    Some(&iter_r1),
                    &p,
                )?;
            }
            push(
                "ev/sp/hit",
                Some("r1"),
                "public.message",
                Some("qa"),
                Some(2),
                Some(&iter_r1),
                r#"{"block_id":"blk-hit","role":"qa","role_epoch":2,"text":"hit"}"#,
            )?;
        }
        "repeated_transitions" => {
            let pairs = n_events / 2;
            for i in 0..pairs {
                let eid_inc = format!("ev/inc/{i:06}");
                let eid_res = format!("ev/res/{i:06}");
                push(
                    &eid_inc,
                    Some("r1"),
                    "run.incomplete",
                    None,
                    None,
                    Some(&iter_r1),
                    r#"{"stop":"budget","from":"RUNNING","remaining":[]}"#,
                )?;
                push(
                    &eid_res,
                    Some("r1"),
                    "run.resumed",
                    None,
                    None,
                    Some(&iter_r1),
                    r#"{"from":"INCOMPLETE","to":"RUNNING","due":"user"}"#,
                )?;
            }
            push(
                "ev/trans/hit",
                Some("r1"),
                "public.message",
                Some("developer"),
                Some(1),
                Some(&iter_r1),
                r#"{"block_id":"blk-tr","role":"developer","role_epoch":1,"text":"after transitions"}"#,
            )?;
        }
        "many_runs" => {
            let num_runs = n_events / 2;
            for i in 0..num_runs {
                let run = format!("run-{i:06}");
                let iter_k = crate::ids::child_id(&run, "iteration/1");
                conn.execute(
                    "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES(?1,'p',NULL,'COMPLETED','BUILD','2026-11-26T00:00:00Z')",
                    params![&run],
                )?;
                conn.execute(
                    "INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq) VALUES(1,?1,1,?2,0)",
                    params![&run, &iter_k],
                )?;
                push(
                    &format!("ev/mr/msg/{i:06}"),
                    Some(&run),
                    "public.message",
                    Some("developer"),
                    Some(1),
                    Some(&iter_k),
                    r#"{"block_id":"blk","role":"developer","role_epoch":1,"text":"hi"}"#,
                )?;
                push(
                    &format!("ev/mr/done/{i:06}"),
                    Some(&run),
                    "run.result",
                    None,
                    None,
                    Some(&iter_k),
                    r#"{"state":"COMPLETED"}"#,
                )?;
            }
        }
        _ => unreachable!(),
    }

    conn.execute(
        "UPDATE ui_index_generations SET indexed_through = ?1, target_watermark = ?1 WHERE generation = 1",
        params![seq],
    )?;
    conn.execute_batch("COMMIT")?;
    Ok((conn, seq))
}

#[test]
fn run_timeline_measured_vm_step_budget_bounded_at_16n() -> R {
    const N: usize = 1_000;
    const N16: usize = 16 * N;
    for scenario in [
        "dense_match",
        "no_match",
        "sparse_match",
        "repeated_transitions",
    ] {
        let (conn_n, h_n) = seed_timeline_scale(N, scenario)?;
        let (conn_16n, h_16n) = seed_timeline_scale(N16, scenario)?;
        let filter = |h| TimelineFilter {
            run_id: Some("r1".to_owned()),
            level: Some(Layer::Agent),
            watermark: Some(h),
            limit: 1,
            ..TimelineFilter::default()
        };
        let (_p_n, stats_n) = query_with_stats(&conn_n, "run_timeline", &filter(h_n)).expect("N");
        let (_p_16n, stats_16n) =
            query_with_stats(&conn_16n, "run_timeline", &filter(h_16n)).expect("16N");
        assert_bounded_16n(&format!("run_timeline/{scenario}"), stats_n, stats_16n);
    }
    Ok(())
}

#[test]
fn project_timeline_measured_vm_step_budget_bounded_at_16n() -> R {
    const N: usize = 1_000;
    const N16: usize = 16 * N;
    for scenario in [
        "dense_match",
        "no_match",
        "sparse_match",
        "repeated_transitions",
        "many_runs",
    ] {
        let (conn_n, h_n) = seed_timeline_scale(N, scenario)?;
        let (conn_16n, h_16n) = seed_timeline_scale(N16, scenario)?;
        let filter = |h| TimelineFilter {
            run_id: None,
            level: Some(Layer::Agent),
            watermark: Some(h),
            limit: 1,
            ..TimelineFilter::default()
        };
        let (_p_n, stats_n) =
            query_with_stats(&conn_n, "project_timeline", &filter(h_n)).expect("N");
        let (_p_16n, stats_16n) =
            query_with_stats(&conn_16n, "project_timeline", &filter(h_16n)).expect("16N");
        assert_bounded_16n(&format!("project_timeline/{scenario}"), stats_n, stats_16n);
    }
    Ok(())
}

#[test]
fn timeline_window_continuation_across_boundaries_has_no_skips_or_repeats() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    let iter_r1 = crate::ids::child_id("r1", "iteration/1");
    conn.execute(
        "INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq) VALUES(1,'r1',1,?1,0)",
        params![&iter_r1],
    )?;
    // Interleave Agent hits after a >TIMELINE_WINDOW_ENTRIES (768) non-agent prefix and on exact
    // 768-entry boundaries across 1,800 events.
    let target_indices: std::collections::BTreeSet<usize> = [
        TIMELINE_WINDOW_ENTRIES + 24,
        TIMELINE_WINDOW_ENTRIES + 25,
        2 * TIMELINE_WINDOW_ENTRIES - 1,
        2 * TIMELINE_WINDOW_ENTRIES,
        2 * TIMELINE_WINDOW_ENTRIES + 1,
        1799,
    ]
    .into_iter()
    .collect();
    let mut expected_seqs = Vec::new();
    let mut seq = 0i64;
    for i in 0..1800usize {
        seq += 1;
        if target_indices.contains(&i) {
            let payload = format!(
                r#"{{"block_id":"blk-{i}","role":"developer","role_epoch":1,"text":"hit {i}"}}"#
            );
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p',?1,'r1','public.message',?2,'2026-11-26T00:00:00Z')",
                params![format!("ev/hit/{i:04}"), payload],
            )?;
            expected_seqs.push(seq);
        } else {
            let payload = format!(r#"{{"input_id":"inp-{i}","role":"developer","role_epoch":1}}"#);
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p',?1,'r1','input.queued',?2,'2026-11-26T00:00:00Z')",
                params![format!("ev/fill/{i:04}"), payload],
            )?;
        }
        conn.execute(
            "INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id) \
             VALUES(1,?1,'r1',?2,NULL,'developer',1,NULL)",
            params![seq, &iter_r1],
        )?;
    }
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through = ?1, target_watermark = ?1 WHERE generation = 1",
        params![seq],
    )?;
    conn.execute_batch("COMMIT")?;

    for (route, run_id) in [("run_timeline", Some("r1")), ("project_timeline", None)] {
        for limit in [1usize, 2, 5] {
            let mut found = Vec::new();
            let mut cursor: Option<String> = None;
            let mut saw_empty_continuation = false;
            let mut pages = 0usize;
            loop {
                pages += 1;
                assert!(pages <= 30, "{route}/limit={limit}: cursor loop stalled");
                let (page, stats) = query_with_stats(
                    &conn,
                    route,
                    &TimelineFilter {
                        run_id: run_id.map(str::to_owned),
                        level: Some(Layer::Agent),
                        watermark: Some(seq),
                        limit,
                        cursor: cursor.clone(),
                        ..TimelineFilter::default()
                    },
                )
                .expect("page");
                assert_eq!(stats.fullscan_steps, 0);
                assert!(page.items.len() <= limit);
                if page.items.is_empty() && page.next_cursor.is_some() {
                    saw_empty_continuation = true;
                }
                for item in page.items {
                    found.push(item.seq);
                }
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(
                found, expected_seqs,
                "{route}/limit={limit}: window-end continuation must neither skip nor repeat rows"
            );
            assert!(
                saw_empty_continuation,
                "{route}/limit={limit}: expected empty page with non-null next_cursor across 768-entry prefix"
            );
        }
    }
    Ok(())
}

fn s5_fix3_session_history(n: usize) -> R<(Connection, i64)> {
    let conn = seeded_db()?;
    conn.execute(
        "INSERT INTO sessions VALUES('S1','codex','developer',NULL,NULL,'fixture','{}')",
        [],
    )?;
    conn.execute_batch("BEGIN")?;
    let mut h = 0;
    for i in 0..n {
        h = insert_indexed(
            &conn,
            &format!("s5-fix3/handoff/{i}"),
            Some("r1"),
            "handoff.delivered",
            &json!({"role":"developer","role_epoch":1,"session_id":"S1","message_id":format!("m-{i}")}),
        )?;
    }
    conn.execute_batch("COMMIT")?;
    Ok((conn, h))
}

#[test]
fn s5_fix3_501_session_union_budget_first_and_deep_limit_1_and_500() -> R {
    let mut sizes = Vec::new();
    for n in [1000, 16000] {
        let (conn, h) = s5_fix3_session_history(n)?;
        let mut measurements = Vec::new();
        for limit in [1, 500] {
            for deep in [false, true] {
                let mut filter = TimelineFilter {
                    run_id: Some("r1".into()),
                    session_id: Some("S1".into()),
                    limit,
                    watermark: Some(h),
                    ..Default::default()
                };
                if deep {
                    filter.cursor = Some(
                        Cursor {
                            route: "run_timeline".into(),
                            run: filter.run_id.clone(),
                            query_digest: filter_digest(&filter),
                            h,
                            generation: 1,
                            position: (h - 500).to_string(),
                        }
                        .encode(),
                    );
                }
                let (p, stats) =
                    query_with_stats(&conn, "run_timeline", &filter).expect("session page");
                assert!(!p.items.is_empty());
                eprintln!("M4T03S5-501 N={n} limit={limit} deep={deep} {stats:?}");
                measurements.push(stats);
            }
        }
        sizes.push(measurements);
    }
    for (i, (small, big)) in sizes[0].iter().zip(&sizes[1]).enumerate() {
        assert_bounded_16n(&format!("M4T03S5-501 case {i}"), *small, *big);
    }
    Ok(())
}

#[test]
fn s5_fix3_601_timeline_budget_deep_cursor_and_limit_500_every_scenario() -> R {
    for (route, run) in [("run_timeline", Some("r1")), ("project_timeline", None)] {
        for scenario in [
            "dense_match",
            "no_match",
            "sparse_match",
            "repeated_transitions",
            "many_runs",
        ] {
            let mut sizes = Vec::new();
            for n in [1_000, 16_000] {
                let (conn, h) = seed_timeline_scale(n, scenario)?;
                let mut measured = Vec::new();
                for limit in [1, 500] {
                    for deep in [false, true] {
                        let mut filter = TimelineFilter {
                            run_id: run.map(str::to_owned),
                            level: Some(Layer::Agent),
                            watermark: Some(h),
                            limit,
                            ..Default::default()
                        };
                        if deep {
                            filter.cursor = Some(
                                Cursor {
                                    route: route.into(),
                                    run: filter.run_id.clone(),
                                    query_digest: filter_digest(&filter),
                                    h,
                                    generation: 1,
                                    position: (h - 500).max(h / 2).to_string(),
                                }
                                .encode(),
                            );
                        }
                        let (_, stats) = query_with_stats(&conn, route, &filter).expect("page");
                        measured.push(stats);
                    }
                }
                sizes.push(measured);
            }
            for (case, (small, big)) in sizes[0].iter().zip(&sizes[1]).enumerate() {
                assert_bounded_16n(&format!("{route}/{scenario}/case-{case}"), *small, *big);
            }
        }
    }
    Ok(())
}

#[test]
fn s5_fix3_601_limit500_decodes_at_most500_descriptors() -> R {
    let (conn, h) = s5_fix3_session_history(1000)?;
    let filter = TimelineFilter {
        run_id: Some("r1".into()),
        session_id: Some("S1".into()),
        watermark: Some(h),
        limit: 500,
        ..Default::default()
    };
    let (page, stats) = query_with_stats(&conn, "run_timeline", &filter).expect("page");
    assert_eq!(page.items.len(), 500);
    assert!(page.next_cursor.is_some());
    assert!(stats.payloads_decoded <= 500, "descriptor bound: {stats:?}");
    Ok(())
}

/// T10S4A-R-101: a full page of an ended Run decodes its 500 descriptors. The lifecycle payload that says the Run ended
/// is a payload decoded too, and no descriptor.
#[test]
fn s4_a_full_page_of_an_ended_run_decodes_500_descriptors() -> R {
    let (conn, h) = s5_fix3_session_history(600)?;
    let ended = json!({"state":"FAILED"});
    let h = h.max(insert_indexed(
        &conn,
        "s4/ended",
        Some("r1"),
        "run.result",
        &ended,
    )?);
    let filter = TimelineFilter {
        run_id: Some("r1".into()),
        watermark: Some(h),
        limit: 500,
        ..Default::default()
    };
    let (_, stats) = query_with_stats(&conn, "run_timeline", &filter).expect("page");
    assert_eq!(stats.payloads_decoded, 501);
    let reader = crate::persistence::Reader {
        conn,
        resource_version: "fixture".into(),
        #[cfg(debug_assertions)]
        trace: Default::default(),
    };
    let (page, decoded, _) = reader
        .timeline_page_work("run_timeline", &filter)
        .expect("page");
    assert_eq!((page.items.len(), decoded), (500, 500));
    Ok(())
}

#[test]
fn s5_fix3_501_session_window_preserves_the_exact_union() -> R {
    let (conn, mut h) = s5_fix3_session_history(1600)?;
    for i in 0..12 {
        h = insert_indexed(
            &conn,
            &format!("s5-fix3/side/{i}"),
            Some("r1"),
            "handoff.prepared",
            &json!({"role":"developer","role_epoch":1,"from":{"role_epoch":1,"session_id":"S1"},"to":{"role_epoch":2,"session_id":"unrelated"},"message_id":format!("side-{i}")}),
        )?;
    }
    for limit in [1, 500] {
        let mut filter = TimelineFilter {
            run_id: Some("r1".into()),
            session_id: Some("S1".into()),
            watermark: Some(h),
            limit,
            ..Default::default()
        };
        let mut found = Vec::new();
        for _ in 0..2000 {
            let page = query(&conn, "run_timeline", &filter).expect("page");
            assert_eq!(query(&conn, "run_timeline", &filter).expect("repeat"), page);
            found.extend(page.items.iter().map(|item| item.seq));
            let Some(cursor) = page.next_cursor else {
                break;
            };
            let parsed = Cursor::decode(&cursor).expect("cursor");
            assert!(
                parsed.position.parse::<i64>().is_ok(),
                "one window frontier"
            );
            filter.cursor = Some(cursor);
        }
        assert_eq!(
            found,
            (1..=h).collect::<Vec<_>>(),
            "limit={limit}: exact union"
        );
    }
    Ok(())
}

mod delivered;
mod ioracle;
mod progress;

// ------------------------------------------------------------------------------------------------
// AC-013-04 / TEST-013-04 (M4-T06 S1).
// ------------------------------------------------------------------------------------------------

/// The handoff subset of a complete Timeline result, by kind only: independent of identity and class, so the H13
/// assertions never drop the intervening events from the evidence they are checked against (CR-028 §2, H13).
fn handoff_seqs(items: &[BlockDescriptor]) -> Vec<i64> {
    items
        .iter()
        .filter(|b| b.kind.starts_with("handoff."))
        .map(|b| b.seq)
        .collect()
}

/// A block that is a diagnostic of the read: an unknown kind (`UI_UNKNOWN_EVENT`, CR-028 §2 last row) or a kind that is
/// itself a diagnostic.
fn is_diagnostic_block(block: &BlockDescriptor) -> bool {
    block.summary.starts_with("UI_UNKNOWN_EVENT")
        || block.kind.ends_with(".diagnostic")
        || block.kind == "adapter.unknown_event"
}

/// AC-013-04 / TEST-013-04: the H13 member sets of CR-028 §2, read through the Timeline query over index rows that
/// carry the producers' payload shapes (`handover.rs`: `handoff.prepared` with its `from`/`to` bindings as
/// `team.binding_applied` records them and its top-level `role_epoch` the target epoch; `handoff.delivered` with its own
/// `role`/`role_epoch`/`session_id`), with real team and session events between the two handoffs. role, role_epoch and
/// session_id must match on one sender or receiver tuple; `from.session_id` is never spliced with `to.role_epoch`.
#[test]
fn test_013_04_h13_role_epoch_session_sets_equal_the_table() -> R {
    let conn = seeded_db()?;
    // S2's turn A2 is the Developer's attempt at epoch 2: the index resolves session.native's role and epoch from it.
    conn.execute_batch(
        "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
           ('S1', 'claude', 'developer', '1', '{}'), ('S2', 'codex', 'developer', '1', '{}');
         INSERT INTO specs VALUES('s', 'p', printf('%064d', 1), 1);
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq) VALUES('T2', 'r1', 's', 'RUNNING', 'developer', 1);
         INSERT INTO attempts(attempt_id, task_id, session_id, state, role_epoch, host_epoch, config_revision)
           VALUES('A2', 'T2', 'S2', 'SETTLED', 2, 1, 1);",
    )?;
    conn.execute_batch("BEGIN")?;
    let binding = |agent: &str, epoch: i64, session: Option<&str>| json!({"agent": agent, "model": "m", "role_epoch": epoch, "session_id": session});
    // h1 = prepared, role = developer, from = {epoch 1, session S1}, to = {epoch 2, no session}.
    let h1 = insert_indexed(
        &conn,
        "ev/h13/prepared",
        Some("r1"),
        "handoff.prepared",
        &json!({
            "run_id": "r1", "role": "developer", "role_epoch": 2,
            "from": binding("claude", 1, Some("S1")), "to": binding("codex", 2, None),
            "message_id": "r1/session-start/developer/2", "spec_revision": 1, "candidate_id": null, "state": {}
        }),
    )?;
    let team = insert_indexed(
        &conn,
        "ev/team/applied",
        Some("r1"),
        "team.binding_applied",
        &json!({
            "run_id": "r1", "role": "developer", "config_revision": 1,
            "from": binding("claude", 1, Some("S1")), "to": binding("codex", 2, None)
        }),
    )?;
    // session.native as its only writer records it (writer.rs `write_session_native`): session, native id, attempt.
    let native = insert_indexed(
        &conn,
        "ev/session/native",
        Some("r1"),
        "session.native",
        &json!({"session_id": "S2", "native_id": "native-S2", "attempt_id": "A2"}),
    )?;
    // h2 = delivered, role = developer / epoch 2 / session S2.
    let h2 = insert_indexed(
        &conn,
        "ev/h13/delivered",
        Some("r1"),
        "handoff.delivered",
        &json!({
            "run_id": "r1", "role": "developer", "message_id": "r1/session-start/developer/2",
            "session_id": "S2", "role_epoch": 2
        }),
    )?;
    conn.execute_batch("COMMIT")?;
    assert!(
        h1 < team && team < native && native < h2,
        "the two handoffs are not adjacent: real team and session events keep their seq between them"
    );

    let seqs = |items: &[BlockDescriptor]| -> Vec<i64> { items.iter().map(|b| b.seq).collect() };
    let level = |layer: Layer| TimelineFilter {
        level: Some(layer),
        ..TimelineFilter::default()
    };
    // Every set through both Timeline routes: the Run's (`run_timeline`) and the project's (`project_timeline`, no
    // run), whose role/epoch/session filters read the H13 member indexes (TimelineH13Session/FromSession/ToSession,
    // TimelineH13FromEpoch/ToEpoch) rather than the Run's rows.
    for (route, run_id) in [("run_timeline", Some("r1")), ("project_timeline", None)] {
        let complete = |filter: TimelineFilter| -> R<Vec<BlockDescriptor>> {
            Ok(query(
                &conn,
                route,
                &TimelineFilter {
                    run_id: run_id.map(str::to_owned),
                    watermark: Some(h2),
                    limit: 100,
                    ..filter
                },
            )
            .expect("timeline query")
            .items)
        };

        // The complete unfiltered result keeps every intervening event; its handoff subset is both handoffs.
        let all = complete(TimelineFilter::default())?;
        assert_eq!(seqs(&all), vec![h1, team, native, h2], "{route}");
        assert_eq!(handoff_seqs(&all), vec![h1, h2], "{route}");
        assert!(!all.iter().any(is_diagnostic_block), "{route}: {all:?}");
        // Full I = [h1, h2], A = [h1, h2], P = [].
        assert_eq!(
            handoff_seqs(&complete(level(Layer::Iteration))?),
            vec![h1, h2],
            "{route}"
        );
        assert_eq!(
            handoff_seqs(&complete(level(Layer::Agent))?),
            vec![h1, h2],
            "{route}"
        );
        assert_eq!(
            handoff_seqs(&complete(level(Layer::Project))?),
            Vec::<i64>::new(),
            "{route}"
        );
        // The registry's classes of the intervening events, read through the same query: team.binding_applied is
        // Project only; session.native, with the role and epoch of its attempt, is Agent only.
        assert_eq!(
            seqs(&complete(level(Layer::Project))?),
            vec![team],
            "{route}"
        );
        assert_eq!(
            seqs(&complete(level(Layer::Agent))?),
            vec![h1, native, h2],
            "{route}"
        );

        // The H13 table's Agent-level sets: every filter matches on one tuple.
        let identity =
            |role: Option<&str>, epoch: Option<i64>, session: Option<&str>| TimelineFilter {
                level: Some(Layer::Agent),
                role: role.map(str::to_owned),
                role_epoch: epoch,
                session_id: session.map(str::to_owned),
                ..TimelineFilter::default()
            };
        for (label, filter, expected) in [
            (
                "developer",
                identity(Some("developer"), None, None),
                vec![h1, h2],
            ),
            (
                "developer/epoch1",
                identity(Some("developer"), Some(1), None),
                vec![h1],
            ),
            (
                "developer/epoch2",
                identity(Some("developer"), Some(2), None),
                vec![h1, h2],
            ),
            ("S1", identity(None, None, Some("S1")), vec![h1]),
            ("S2", identity(None, None, Some("S2")), vec![h2]),
            // Never from.session_id spliced with to.role_epoch.
            (
                "developer/epoch2/S1",
                identity(Some("developer"), Some(2), Some("S1")),
                vec![],
            ),
            ("qa/epoch3", identity(Some("qa"), Some(3), None), vec![]),
            ("epoch3", identity(None, Some(3), None), vec![]),
            ("S3", identity(None, None, Some("S3")), vec![]),
            // An epoch alone (the fixture's one role): h1 at epoch 1 by its sender's `from.role_epoch` only.
            ("epoch1", identity(None, Some(1), None), vec![h1]),
            ("epoch2", identity(None, Some(2), None), vec![h1, h2]),
        ] {
            let items = complete(filter)?;
            assert_eq!(handoff_seqs(&items), expected, "{route}: {label}");
        }
        // Any attempt filter: a handoff without attempt_id is never an Attempt's, not even the attempt of the session
        // it was delivered to (A2 of S2 has session.native, and no handoff).
        let by_attempt = |attempt: &str| TimelineFilter {
            attempt_id: Some(attempt.to_owned()),
            ..level(Layer::Agent)
        };
        assert!(complete(by_attempt("A1"))?.is_empty(), "{route}");
        assert_eq!(seqs(&complete(by_attempt("A2"))?), vec![native], "{route}");
    }

    // The member rules on the filter itself, for the shapes the producers have not written as events here.
    let row = |kind: &str| RawIndexRow {
        seq: 0,
        run_id: Some("r1".to_owned()),
        raw_iteration_key: None,
        close_seq: None,
        attempt_id: None,
        role: None,
        role_epoch: None,
        session_id: None,
        project_id: "p".to_owned(),
        kind: kind.to_owned(),
        payload_json: None,
        delivered: false,
    };
    let matches = |kind: &str, payload: &Value, filter: &TimelineFilter| {
        matches_filters(&row(kind), Some("r1/iteration/1"), false, payload, filter)
    };
    let with = |role: Option<&str>, epoch: Option<i64>, session: Option<&str>| TimelineFilter {
        role: role.map(str::to_owned),
        role_epoch: epoch,
        session_id: session.map(str::to_owned),
        ..TimelineFilter::default()
    };
    // `session.start` is an outbox notice today (handover.rs: role, role_epoch, package; no session_id): its fields
    // match role and role_epoch only, never a session or an attempt, and no event is injected for it here.
    let notice = json!({
        "notice": "runtime", "kind": "session.start", "run_id": "r1", "role": "developer", "role_epoch": 2, "package": {}
    });
    assert!(matches(
        "session.start",
        &notice,
        &with(Some("developer"), Some(2), None)
    ));
    assert!(!matches(
        "session.start",
        &notice,
        &with(Some("developer"), Some(1), None)
    ));
    assert!(!matches(
        "session.start",
        &notice,
        &with(None, None, Some("S2"))
    ));
    assert!(!matches(
        "session.start",
        &notice,
        &with(Some("qa"), Some(2), None)
    ));
    // Never an attempt: not on its own, and not with the role/epoch tuple the notice does match.
    for attempt in ["A1", "A2"] {
        assert!(!matches(
            "session.start",
            &notice,
            &TimelineFilter {
                attempt_id: Some(attempt.to_owned()),
                ..TimelineFilter::default()
            }
        ));
        assert!(!matches(
            "session.start",
            &notice,
            &TimelineFilter {
                attempt_id: Some(attempt.to_owned()),
                ..with(Some("developer"), Some(2), None)
            }
        ));
    }
    // A null side is no member: `from: null` gives nothing at the old epoch or old session.
    let null_from = json!({"role": "developer", "role_epoch": 2, "from": null, "to": {"role_epoch": 2, "session_id": "S2"}});
    assert!(!matches(
        "handoff.prepared",
        &null_from,
        &with(Some("developer"), Some(1), None)
    ));
    assert!(!matches(
        "handoff.prepared",
        &null_from,
        &with(None, None, Some("S1"))
    ));
    assert!(matches(
        "handoff.prepared",
        &null_from,
        &with(Some("developer"), Some(2), Some("S2"))
    ));
    // A side without a session matches role/epoch only, never a session.
    let no_session = json!({"role": "developer", "role_epoch": 2, "from": {"role_epoch": 1}, "to": {"role_epoch": 2}});
    assert!(matches(
        "handoff.prepared",
        &no_session,
        &with(Some("developer"), Some(1), None)
    ));
    assert!(!matches(
        "handoff.prepared",
        &no_session,
        &with(None, None, Some("S1"))
    ));
    // Both sides null: no member at all, not even for the role alone.
    let both_null = json!({"role": "developer", "role_epoch": 2, "from": null, "to": null});
    for filter in [
        with(Some("developer"), None, None),
        with(Some("developer"), Some(2), None),
        with(None, Some(2), None),
        with(None, None, Some("S2")),
    ] {
        assert!(
            !matches("handoff.prepared", &both_null, &filter),
            "{filter:?}"
        );
    }
    // The top-level role_epoch is the target's: with `to: null` it is no member's epoch, and the sender's older epoch
    // is read from `from`, never overwritten by it.
    let top_epoch_only =
        json!({"role": "developer", "role_epoch": 2, "from": {"role_epoch": 1}, "to": null});
    assert!(!matches(
        "handoff.prepared",
        &top_epoch_only,
        &with(Some("developer"), Some(2), None)
    ));
    assert!(!matches(
        "handoff.prepared",
        &top_epoch_only,
        &with(None, Some(2), None)
    ));
    assert!(matches(
        "handoff.prepared",
        &top_epoch_only,
        &with(Some("developer"), Some(1), None)
    ));
    Ok(())
}

/// AC-013-04 / TEST-013-04: the `candidate_ready` that `results.rs` writes for a Developer's COMPLETED TaskResult is an
/// Iteration engineering fact of the Timeline read model: Project and Agent add nothing of it, no block of that read is
/// a diagnostic, and its block keeps the producer's real task, candidate, attempt and round (read back by the block's
/// seq, the same row the producer wrote, not recomputed here). Not "it has a class": this class.
#[tokio::test]
async fn test_013_04_results_candidate_ready_is_an_iteration_block_with_its_real_references() -> R {
    use crate::ids::child_id;
    use crate::persistence::WriterCompleted;
    use crate::persistence::completion::tests::{completion, freeze, freeze_of, open, result};
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let job = freeze_of('b');
    let candidate_id = job.sealed.candidate_id.clone();
    let done = store
        .complete_writer_attempt(completion(freeze(job, result(None)?)))
        .await?;
    assert!(
        matches!(&done, WriterCompleted::Verifying { candidate_id: accepted, .. } if *accepted == candidate_id),
        "{done:?}"
    );

    // What the producer wrote, by its own row.
    let conn = Connection::open(&path)?;
    let payload_of = |where_sql: &str| -> R<(i64, Value)> {
        Ok(conn.query_row(where_sql, [], |r| {
            Ok((
                r.get(0)?,
                serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or(Value::Null),
            ))
        })?)
    };
    let (ready_seq, ready) =
        payload_of("SELECT seq, payload_json FROM events WHERE kind = 'candidate_ready'")?;
    assert_eq!(ready["task_id"], "D");
    assert_eq!(ready["attempt_id"], "A");
    assert_eq!(ready["candidate_id"], candidate_id);
    let round_id = ready["round_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("candidate_ready has no round_id")?;
    let task_of_attempt: String = conn.query_row(
        "SELECT task_id FROM attempts WHERE attempt_id = 'A'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(task_of_attempt, "D", "A is D's attempt");
    let (round_seq, round) = payload_of(&format!(
        "SELECT seq, payload_json FROM events WHERE kind = 'verification.round_opened' AND json_extract(payload_json, '$.round_id') = '{round_id}'"
    ))?;
    assert_eq!(round["round_id"], round_id);
    assert_eq!(
        round_seq,
        ready_seq + 1,
        "the round opens in candidate_ready's transaction"
    );

    // The Timeline read model at H, the last committed seq.
    let h: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    let reader = store.reader()?;
    let page = |route: &str, filter: TimelineFilter| -> R<TimelinePage> {
        reader
            .timeline_page(route, &filter)
            .map_err(|e| format!("timeline query {route} {filter:?}: {e:?}").into())
    };
    let run_page = |level: Option<Layer>| -> R<TimelinePage> {
        page(
            "run_timeline",
            TimelineFilter {
                run_id: Some("R".to_owned()),
                level,
                watermark: Some(h),
                limit: 500,
                ..TimelineFilter::default()
            },
        )
    };
    fn of_kind<'a>(page: &'a TimelinePage, kind: &str) -> Vec<&'a BlockDescriptor> {
        page.items.iter().filter(|b| b.kind == kind).collect()
    }

    // No diagnostic of any kind in the whole read: no UI_UNKNOWN_EVENT block and no diagnostic block.
    let all = run_page(None)?;
    assert!(!all.items.is_empty());
    let diagnostics: Vec<i64> = all
        .items
        .iter()
        .filter(|b| is_diagnostic_block(b))
        .map(|b| b.seq)
        .collect();
    assert_eq!(
        diagnostics,
        Vec::<i64>::new(),
        "diagnostic blocks at H in {all:?}"
    );
    assert!(
        all.items.iter().all(|b| b.seq <= h),
        "a block beyond the watermark"
    );

    // Iteration holds it, once, with the producer's identities.
    let iteration = run_page(Some(Layer::Iteration))?;
    let block = *of_kind(&iteration, "candidate_ready")
        .first()
        .ok_or("candidate_ready is not an Iteration block")?;
    assert_eq!(of_kind(&iteration, "candidate_ready").len(), 1);
    assert_eq!(block.seq, ready_seq);
    assert!(!is_diagnostic_block(block), "{block:?}");
    assert!(!block.summary.starts_with("UI_UNKNOWN_EVENT"));
    assert_eq!(block.run_id.as_deref(), Some("R"));
    assert_eq!(
        block.iteration_id.as_deref(),
        Some(child_id("R", "iteration/1").as_str())
    );
    assert_eq!(block.candidate_id.as_deref(), Some(candidate_id.as_str()));
    assert_eq!(block.attempt_id.as_deref(), Some("A"));
    // Project and Agent add nothing of it.
    assert!(of_kind(&run_page(Some(Layer::Project))?, "candidate_ready").is_empty());
    assert!(of_kind(&run_page(Some(Layer::Agent))?, "candidate_ready").is_empty());
    // The block's seq leads back to the producer's row: task, candidate, attempt and round are the real ones.
    let (by_seq, by_seq_payload) = payload_of(&format!(
        "SELECT seq, payload_json FROM events WHERE seq = {ready_seq}"
    ))?;
    assert_eq!(by_seq, block.seq);
    assert_eq!(by_seq_payload, ready);
    // The project route lists it once too, under its run.
    let project = page(
        "project_timeline",
        TimelineFilter {
            watermark: Some(h),
            limit: 500,
            ..TimelineFilter::default()
        },
    )?;
    assert_eq!(
        of_kind(&project, "candidate_ready")
            .into_iter()
            .map(|b| b.seq)
            .collect::<Vec<i64>>(),
        vec![ready_seq]
    );
    Ok(())
}

#[test]
fn m4t03s5_952_timeline_and_ui_share_one_h13_extractor() {
    let source = include_str!("../timeline.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("production timeline.rs");
    assert!(
        source.contains("h13_membership("),
        "M4T03S5-952: timeline.rs must delegate H13 extraction to the shared ui::h13_membership extractor"
    );
    assert!(
        !source.contains("fn match_handoff_prepared("),
        "M4T03S5-952: timeline.rs must not keep a duplicate match_handoff_prepared implementation"
    );
    assert!(
        !source.contains("payload[\"from\"]") && !source.contains("payload[\"to\"]"),
        "M4T03S5-952: timeline.rs must not re-parse handoff from/to payload tuples directly"
    );
}

#[test]
fn m4t03s5_952_shared_h13_extractor_keeps_write_seek_columns_superset_of_read_residual() -> R {
    let conn = seeded_db()?;
    let shapes = [
        (
            "prep-both",
            "handoff.prepared",
            json!({"role":"developer","from":{"role_epoch":1,"session_id":"s-from"},"to":{"role_epoch":2,"session_id":"s-to"}}),
        ),
        (
            "prep-null-from",
            "handoff.prepared",
            json!({"role":"developer","from":null,"to":{"role_epoch":3,"session_id":"s-to2"}}),
        ),
        (
            "prep-bad-epoch",
            "handoff.prepared",
            json!({"role":"developer","from":{"role_epoch":0,"session_id":""},"to":{"role_epoch":4,"session_id":"s-to3"}}),
        ),
        (
            "delivered-raw",
            "handoff.delivered",
            json!({"role":"developer","role_epoch":5,"session_id":"s-deliv"}),
        ),
        (
            "session-start",
            "session.start",
            json!({"role":"qa","role_epoch":6,"session_id":"s-start"}),
        ),
    ];
    let mut inserted = Vec::new();
    for (id, kind, payload) in &shapes {
        let seq = insert_indexed(&conn, id, Some("r1"), kind, payload)?;
        inserted.push((seq, *id, *kind, payload));
    }
    #[derive(Debug, PartialEq, Eq)]
    struct H13Row {
        session: Option<String>,
        from_session: Option<String>,
        to_session: Option<String>,
        from_epoch: Option<i64>,
        to_epoch: Option<i64>,
    }
    // Verify the exact H13 seek columns written into `ui_event_index` by `ui::index_event`, AND
    // verify both run-scoped (`run_timeline`) and session/epoch-index-driven (`project_timeline`,
    // `run_id: None`) queries find every `(session_id, role_epoch)` tuple returned by `h13_membership`.
    for (seq, id, kind, payload) in &inserted {
        let membership = super::super::ui::h13_membership(kind, payload);
        let written = conn.query_row(
            "SELECT h13_session_id, h13_from_session_id, h13_to_session_id, h13_from_role_epoch, h13_to_role_epoch \
             FROM ui_event_index WHERE generation = 1 AND seq = ?1",
            [seq],
            |r| {
                Ok(H13Row {
                    session: r.get(0)?,
                    from_session: r.get(1)?,
                    to_session: r.get(2)?,
                    from_epoch: r.get(3)?,
                    to_epoch: r.get(4)?,
                })
            },
        )?;
        let expected_written = match membership {
            super::super::ui::H13Membership::Prepared { from, to } => H13Row {
                session: None,
                from_session: from.and_then(|t| t.session.map(str::to_owned)),
                to_session: to.and_then(|t| t.session.map(str::to_owned)),
                from_epoch: from.and_then(|t| t.epoch),
                to_epoch: to.and_then(|t| t.epoch),
            },
            super::super::ui::H13Membership::Single(t) => H13Row {
                session: t.session.map(str::to_owned),
                from_session: None,
                to_session: None,
                from_epoch: None,
                to_epoch: None,
            },
            super::super::ui::H13Membership::None => H13Row {
                session: None,
                from_session: None,
                to_session: None,
                from_epoch: None,
                to_epoch: None,
            },
        };
        assert_eq!(
            written, expected_written,
            "M4T03S5-952: ui_event_index H13 seek columns written via ui::index_event drifted for {id} ({kind})"
        );
        let tuples: Vec<_> = match membership {
            super::super::ui::H13Membership::Prepared { from, to } => {
                [from, to].into_iter().flatten().collect()
            }
            super::super::ui::H13Membership::Single(t) => vec![t],
            super::super::ui::H13Membership::None => Vec::new(),
        };
        for t in tuples {
            if let Some(sess) = t.session {
                for (route, run_id) in [
                    ("run_timeline", Some("r1".into())),
                    ("project_timeline", None),
                ] {
                    let page = query(
                        &conn,
                        route,
                        &TimelineFilter {
                            run_id,
                            session_id: Some(sess.into()),
                            limit: 50,
                            ..TimelineFilter::default()
                        },
                    )
                    .map_err(|e| format!("{e:?}"))?;
                    assert!(
                        page.items.iter().any(|b| b.kind == *kind && b.seq == *seq),
                        "M4T03S5-952: {id} session={sess} missing from {route}"
                    );
                }
            }
            if let Some(ep) = t.epoch {
                for (route, run_id) in [
                    ("run_timeline", Some("r1".into())),
                    ("project_timeline", None),
                ] {
                    let page = query(
                        &conn,
                        route,
                        &TimelineFilter {
                            run_id,
                            role_epoch: Some(ep),
                            limit: 50,
                            ..TimelineFilter::default()
                        },
                    )
                    .map_err(|e| format!("{e:?}"))?;
                    assert!(
                        page.items.iter().any(|b| b.kind == *kind && b.seq == *seq),
                        "M4T03S5-952: {id} epoch={ep} missing from {route}"
                    );
                }
            }
        }
    }
    Ok(())
}

/// The Run r1 has the iteration k1 and the Attempt A1.
fn s4_iteration_and_attempt(conn: &Connection) -> R {
    conn.execute_batch(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p',printf('%064d',1),1);
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('T1','r1','s1','LEASED','developer',1,1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('A1','T1','RUNNING',1,1,1);
         INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq) VALUES(1,'r1',2,'k1',0);",
    )?;
    Ok(())
}

/// `n` events of the Run r0, then `n` of r1, each of these in its iteration k1 (closed) and of its Attempt A1.
fn s4_probe_world(n: i64) -> R<(Connection, i64)> {
    let conn = seeded_db()?;
    conn.execute_batch(
        "BEGIN;
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r0','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z');",
    )?;
    s4_iteration_and_attempt(&conn)?;
    for seq in 1..=2 * n {
        let (run, iteration, attempt) = if seq > n {
            ("r1", Some("k1"), Some("A1"))
        } else {
            ("r0", None, None)
        };
        conn.prepare_cached(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,?2,'public.message',?3,'2026-11-26T00:00:00Z')",
        )?
        .execute(params![
            format!("s4/{seq}"),
            run,
            json!({"block_id": format!("b{seq}"), "text": "a line"}).to_string()
        ])?;
        conn.prepare_cached(
            "INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id) \
             VALUES(1,?1,?2,?3,?4,'developer',1,NULL)",
        )?
        .execute(params![seq, run, iteration, attempt])?;
    }
    conn.execute(
        "UPDATE ui_iteration_ranges SET start_seq=?1, close_seq=?2 WHERE iteration_key='k1'",
        params![n, 2 * n],
    )?;
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1, target_watermark=?1 WHERE generation=1",
        params![2 * n],
    )?;
    conn.execute_batch("COMMIT")?;
    Ok((conn, 2 * n))
}

/// T10S4A-R-100: the requests of the scale probe name no level, role, epoch or session. Their work is their page's, not
/// their Run's history's: every registered statement of the request is counted, and one that read past its window
/// (the review's variant: no LIMIT for these requests alone) does 16 times the work here.
#[test]
fn s4_the_scale_probes_requests_stay_within_the_16n_budget() -> R {
    use super::super::query_sql::counted::Capture;
    let named = |iteration: Option<&str>, attempt: Option<&str>| TimelineFilter {
        run_id: Some("r1".into()),
        iteration_id: iteration.map(str::to_owned),
        attempt_id: attempt.map(str::to_owned),
        ..Default::default()
    };
    let shapes = [
        ("run_timeline", named(None, None)),
        ("run_timeline", named(Some("k1"), None)),
        ("run_timeline", named(None, Some("A1"))),
        ("project_timeline", TimelineFilter::default()),
    ];
    let mut sizes = Vec::new();
    for n in [1_000, 16_000] {
        let (conn, mut h) = s4_probe_world(n)?;
        let mut measured = Vec::new();
        for ended in [false, true] {
            if ended {
                h = insert_indexed(
                    &conn,
                    "s4/ended",
                    Some("r1"),
                    "run.result",
                    &json!({"state":"FAILED"}),
                )?;
            }
            for (route, shape) in &shapes {
                for (descending, limit) in [(false, 100), (false, 500), (true, 100), (true, 500)] {
                    for later in [false, true] {
                        let case = format!(
                            "{route} iteration {:?} attempt {:?} ended {ended} descending {descending} limit {limit} later {later}",
                            shape.iteration_id, shape.attempt_id
                        );
                        let mut filter = TimelineFilter {
                            descending,
                            limit,
                            watermark: Some(h),
                            ..shape.clone()
                        };
                        if later {
                            let first = query(&conn, route, &filter).expect(&case);
                            filter.cursor = Some(first.next_cursor.expect(&case));
                        }
                        conn.execute_batch("BEGIN")?;
                        let all = Capture::start(&conn);
                        let (page, stats) = query_in_tx(&conn, route, &filter).expect(&case);
                        let ran = all.snapshot().stats;
                        drop(all);
                        conn.execute_batch("COMMIT")?;
                        assert_eq!(
                            (stats.statements, stats.vm_steps, stats.fullscan_steps),
                            (ran.statements, ran.vm_steps, ran.fullscan_steps),
                            "{case}: a statement whose work is not counted"
                        );
                        measured.push((case, page.items.len(), stats));
                    }
                }
            }
        }
        sizes.push(measured);
    }
    for ((case, items, small), (_, same, big)) in sizes[0].iter().zip(&sizes[1]) {
        assert!(
            *items > 0 && items == same,
            "{case}: {items} and {same} items"
        );
        assert_bounded_16n(case, *small, *big);
    }
    Ok(())
}

/// T10S4A-R-100: a window whose statement gives more rows than it may is an error of the store, for every branch and both
/// orders, at the first such row: the work does not grow with the rows behind it.
#[test]
fn s4_a_window_that_gives_more_rows_than_its_bound_is_an_error() -> R {
    let filter = |set: &dyn Fn(&mut TimelineFilter)| {
        let mut filter = TimelineFilter::default();
        set(&mut filter);
        filter
    };
    let shapes = [
        filter(&|_| {}),
        filter(&|f| f.run_id = Some("r1".into())),
        filter(&|f| f.iteration_id = Some("k1".into())),
        filter(&|f| f.attempt_id = Some("A1".into())),
        filter(&|f| f.session_id = Some("S1".into())),
        filter(&|f| f.role = Some("developer".into())),
        filter(&|f| f.role_epoch = Some(1)),
        filter(&|f| {
            f.run_id = Some("r1".into());
            f.level = Some(Layer::Agent);
        }),
    ];
    let mut work = Vec::new();
    for n in [1, 1_000] {
        let (conn, h) = s5_fix3_session_history(n)?;
        s4_iteration_and_attempt(&conn)?;
        conn.execute(
            "UPDATE ui_event_index SET iteration_key='k1', attempt_id='A1'",
            [],
        )?;
        let mut steps = Vec::new();
        for shape in &shapes {
            for descending in [false, true] {
                let filter = TimelineFilter {
                    descending,
                    ..shape.clone()
                };
                let window = |limit: i64| {
                    let mut stats = QueryStats::default();
                    let run = filter.attempt_id.is_some().then(|| "r1".to_owned());
                    let mut texts = Deliveries::new(&filter, run, 1, h, None);
                    let got = fetch_window(
                        &conn, 1, &filter, h, None, &mut texts, 0, h, limit, &mut stats,
                    );
                    (got.map(|(rows, _)| rows.len()), stats.vm_steps)
                };
                // As many rows as it may give, and none left out.
                assert_eq!(window(n as i64).0.expect("a full window"), n, "{filter:?}");
                // SQLite reads a negative LIMIT as none: the statement has lost its bound.
                let (got, vm_steps) = window(-1);
                assert!(
                    matches!(got, Err(PersistError::IntegrityViolation(_))),
                    "{filter:?}: {got:?}"
                );
                steps.push(vm_steps);
            }
        }
        work.push(steps);
    }
    assert_eq!(
        work[0], work[1],
        "rows past the first one too many were read"
    );
    Ok(())
}
