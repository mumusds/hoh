use super::*;
use rusqlite::params;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn seeded_db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO ui_index_generations(generation,indexed_through,target_watermark,index_ready,active) VALUES(1,0,0,1,1);",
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
            "ui_events_run_seq",
        ),
        (
            "iteration_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.iteration_key = 'k1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui_events_iteration_seq",
        ),
        (
            "attempt_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.attempt_id = 'a1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui_events_attempt_seq",
        ),
        (
            "role",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.role = 'developer' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui_events_role_seq",
        ),
        (
            "session_id",
            "EXPLAIN QUERY PLAN SELECT i.seq FROM ui_event_index i WHERE i.session_id = 's1' AND i.seq > 0 AND i.seq <= 100 AND i.generation = 1 ORDER BY i.seq ASC LIMIT 100",
            "ui_events_session_seq",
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
