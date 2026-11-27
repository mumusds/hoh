use super::*;
use rusqlite::params;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn seeded_db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z');",
    )?;
    Ok(conn)
}

#[test]
fn inputs_page_bounds_rows_and_deserializations_to_limit() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    // Seed 610 distinct inputs:
    // - inp-000 has input.accepted + input.queued + public.message
    // - inp-001..inp-608 have input.queued (unrelated history)
    // - inp-609 is a Q10 project-scoped (run_id = NULL, payload.run_id = 'r1') input.rejected
    let mut seq = 0i64;
    let mut push_ev =
        |event_id: &str, run_id: Option<&str>, kind: &str, payload: Value| -> R<i64> {
            seq += 1;
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,?2,?3,?4,'2026-11-26T00:00:00Z')",
                params![event_id, run_id, kind, payload.to_string()],
            )?;
            Ok(seq)
        };

    push_ev(
        "ev/inp-000/acc",
        Some("r1"),
        "input.accepted",
        json!({"input_id":"inp-000","command_id":"cmd-000","kind":"STEER","target_role":"developer","role_epoch":2}),
    )?;
    push_ev(
        "ev/inp-000/q",
        Some("r1"),
        "input.queued",
        json!({"input_id":"inp-000","kind":"STEER","target_role":"developer","role_epoch":2,"to":"QUEUED"}),
    )?;
    push_ev(
        "ev/inp-000/pub",
        Some("r1"),
        "public.message",
        json!({"input_id":"inp-000","block_id":"blk-000","role":"developer","role_epoch":2,"text":"hello"}),
    )?;

    let mut seq_before_last = 0i64;
    for i in 1..=608 {
        let id = format!("inp-{i:03}");
        let s = push_ev(
            &format!("ev/{id}/q"),
            Some("r1"),
            "input.queued",
            json!({"input_id":id,"kind":"STEER","target_role":"commander","role_epoch":1,"to":"QUEUED"}),
        )?;
        if i == 608 {
            seq_before_last = s;
        }
    }

    let last_seq = push_ev(
        "ev/inp-609/rej",
        None,
        "input.rejected",
        json!({
            "run_id": "r1",
            "input_id": "inp-609",
            "from": "QUEUED",
            "to": "REJECTED",
            "reason": "STALE_ROLE_EPOCH",
            "target_role": "reviewer",
            "role_epoch": 3,
            "boundary": "next_attempt"
        }),
    )?;

    conn.execute(
        "INSERT INTO ui_index_generations(generation,indexed_through,target_watermark,index_ready,active) \
         VALUES(1,?1,?1,1,1)",
        params![last_seq],
    )?;
    conn.execute_batch("COMMIT")?;

    // Page 1 with limit=1 must only read/decode events for inp-000 (plus 1 lookahead id), NOT all 610+ events.
    let (p1, stats1) = query_with_stats(&conn, "r1", Some(last_seq), 1, None).expect("p1");
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.items[0].input_id, "inp-000");
    assert_eq!(p1.items[0].role.as_deref(), Some("developer"));
    assert_eq!(p1.items[0].role_epoch, Some(2));
    assert_eq!(p1.items[0].public_block_id.as_deref(), Some("blk-000"));
    assert!(p1.next_cursor.is_some());
    assert!(
        stats1.payloads_decoded <= 10,
        "inputs?limit=1 decoded {} payloads across 610 inputs (must be bounded by limit)",
        stats1.payloads_decoded
    );
    assert!(
        stats1.rows_read <= 10,
        "inputs?limit=1 read {} rows across 610 inputs (must be bounded by limit)",
        stats1.rows_read
    );

    // Final page via cursor right before inp-609 preserves Q10 run_id-NULL attribution and stays bounded.
    let cursor_before_last = Cursor {
        route: ROUTE.to_owned(),
        run: Some("r1".to_owned()),
        query_digest: query_digest(&json!({"limit": 1})),
        h: last_seq,
        generation: 1,
        position: format!("{seq_before_last}:inp-608"),
    }
    .encode();
    let (p_last, stats_last) =
        query_with_stats(&conn, "r1", Some(last_seq), 1, Some(&cursor_before_last))
            .expect("p_last");
    assert_eq!(p_last.items.len(), 1);
    assert_eq!(p_last.items[0].input_id, "inp-609");
    assert_eq!(p_last.items[0].state, "REJECTED");
    assert_eq!(
        p_last.items[0].rejection_reason.as_deref(),
        Some("STALE_ROLE_EPOCH")
    );
    assert_eq!(p_last.items[0].role.as_deref(), Some("reviewer"));
    assert_eq!(p_last.items[0].role_epoch, Some(3));
    assert!(p_last.next_cursor.is_none());
    assert!(
        stats_last.payloads_decoded <= 10,
        "final page decoded {} payloads (must be bounded by limit)",
        stats_last.payloads_decoded
    );
    assert!(
        stats_last.rows_read <= 10,
        "final page read {} rows (must be bounded by limit)",
        stats_last.rows_read
    );
    Ok(())
}
