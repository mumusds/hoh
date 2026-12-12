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
            super::super::ui::index_event(&conn, 1, seq, run_id, kind, &payload)?;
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
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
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
    let vm_limit = (small.vm_steps * 3) / 2 + 200;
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

fn seed_inputs_scale(n_events: usize, scenario: &str) -> R<(Connection, i64)> {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    conn.execute(
        "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r2','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z')",
        [],
    )?;
    let mut seq = 0i64;
    let mut push = |event_id: &str, run_id: Option<&str>, kind: &str, payload: &str| -> R<i64> {
        seq += 1;
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,?2,?3,?4,'2026-11-26T00:00:00Z')",
            params![event_id, run_id, kind, payload],
        )?;
        super::super::ui::index_event(
            &conn,
            1,
            seq,
            run_id,
            kind,
            &serde_json::from_str::<Value>(payload)?,
        )?;
        Ok(seq)
    };
    match scenario {
        "dense_many_inputs" => {
            for i in 0..n_events {
                let id = format!("inp-{i:06}");
                let eid = crate::ids::child_id(&id, "QUEUED");
                let payload = format!(
                    r#"{{"input_id":"{id}","kind":"STEER","target_role":"developer","role_epoch":1,"to":"QUEUED"}}"#
                );
                push(&eid, Some("r1"), "input.queued", &payload)?;
            }
        }
        "repeated_transitions" => {
            let eid = crate::ids::child_id("inp-loop", "QUEUED");
            push(
                &eid,
                Some("r1"),
                "input.queued",
                r#"{"input_id":"inp-loop","kind":"STEER","target_role":"developer","role_epoch":2,"to":"QUEUED"}"#,
            )?;
            let pairs = n_events / 2;
            for i in 0..pairs {
                let att = format!("att-{i:06}");
                let res_id = crate::ids::child_id("inp-loop", &format!("reserved/{att}"));
                let rel_id = crate::ids::child_id("inp-loop", &format!("released/{att}"));
                let res_p = format!(
                    r#"{{"input_id":"inp-loop","attempt_id":"{att}","boundary":"next_attempt"}}"#
                );
                let rel_p = format!(
                    r#"{{"input_id":"inp-loop","attempt_id":"{att}","reason":"attempt_not_started"}}"#
                );
                push(&res_id, Some("r1"), "input.reserved", &res_p)?;
                push(&rel_id, Some("r1"), "input.released", &rel_p)?;
            }
        }
        "no_match_other_run_records" => {
            for i in 0..n_events {
                let id = format!("other-{i:06}");
                let eid = crate::ids::child_id(&id, "rejected");
                let payload = format!(
                    r#"{{"run_id":"r2","input_id":"{id}","from":"QUEUED","to":"REJECTED","reason":"STALE_ROLE_EPOCH"}}"#
                );
                push(&eid, None, "input.rejected", &payload)?;
            }
        }
        "sparse_match_after_filler" => {
            for i in 0..n_events {
                let id = format!("other-{i:06}");
                let eid = crate::ids::child_id(&id, "rejected");
                let payload = format!(
                    r#"{{"run_id":"r2","input_id":"{id}","from":"QUEUED","to":"REJECTED","reason":"STALE_ROLE_EPOCH"}}"#
                );
                push(&eid, None, "input.rejected", &payload)?;
            }
            let eid = crate::ids::child_id("inp-tail", "QUEUED");
            push(
                &eid,
                Some("r1"),
                "input.queued",
                r#"{"input_id":"inp-tail","kind":"STEER","target_role":"qa","role_epoch":3,"to":"QUEUED"}"#,
            )?;
        }
        _ => unreachable!(),
    }
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
        params![seq],
    )?;
    conn.execute_batch("COMMIT")?;
    Ok((conn, seq))
}

#[test]
fn inputs_page_measured_vm_step_budget_bounded_at_16n() -> R {
    const N: usize = 1_000;
    const N16: usize = 16 * N;
    for scenario in [
        "dense_many_inputs",
        "repeated_transitions",
        "no_match_other_run_records",
        "sparse_match_after_filler",
    ] {
        let (conn_n, h_n) = seed_inputs_scale(N, scenario)?;
        let (conn_16n, h_16n) = seed_inputs_scale(N16, scenario)?;
        let (_page_n, stats_n) = query_with_stats(&conn_n, "r1", Some(h_n), 1, None).expect("N");
        let (_page_16n, stats_16n) =
            query_with_stats(&conn_16n, "r1", Some(h_16n), 1, None).expect("16N");
        assert_bounded_16n(&format!("inputs/{scenario}"), stats_n, stats_16n);
    }
    Ok(())
}

#[test]
fn inputs_page_window_continuation_across_boundaries_has_no_skips_or_repeats() -> R {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN")?;
    conn.execute(
        "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r2','p',NULL,'RUNNING','BUILD','2026-11-26T00:00:00Z')",
        [],
    )?;
    // Interleave r1 inputs after an >INPUT_WINDOW_ENTRIES (768) filler prefix and around exact
    // 768-entry window boundaries amidst 1,800 r2 NULL-run filler rows, guaranteeing both an empty
    // page with non-null next_cursor and non-empty window-end continuation cursors.
    let target_indices: std::collections::BTreeSet<usize> = [
        INPUT_WINDOW_ENTRIES + 32,
        INPUT_WINDOW_ENTRIES + 33,
        2 * INPUT_WINDOW_ENTRIES - 1,
        2 * INPUT_WINDOW_ENTRIES,
        2 * INPUT_WINDOW_ENTRIES + 1,
        1799,
    ]
    .into_iter()
    .collect();
    let mut expected_ids = Vec::new();
    let mut seq = 0i64;
    for i in 0..1800usize {
        seq += 1;
        if target_indices.contains(&i) {
            let id = format!("r1-inp-{i:04}");
            let eid = crate::ids::child_id(&id, "QUEUED");
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p',?1,'r1','input.queued',?2,'2026-11-26T00:00:00Z')",
                params![
                    eid,
                    format!(r#"{{"input_id":"{id}","kind":"STEER","target_role":"developer","role_epoch":1,"to":"QUEUED"}}"#)
                ],
            )?;
            expected_ids.push(id);
        } else {
            let id = format!("r2-fill-{i:04}");
            let eid = crate::ids::child_id(&id, "rejected");
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p',?1,NULL,'input.rejected',?2,'2026-11-26T00:00:00Z')",
                params![
                    eid,
                    format!(r#"{{"run_id":"r2","input_id":"{id}","from":"QUEUED","to":"REJECTED","reason":"STALE_ROLE_EPOCH"}}"#)
                ],
            )?;
        }
    }
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
        params![seq],
    )?;
    conn.execute_batch("COMMIT")?;

    for limit in [1usize, 2, 5, 20] {
        let mut collected = Vec::new();
        let mut cursor: Option<String> = None;
        let mut saw_empty_continuation = false;
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(pages <= 30, "limit={limit}: cursor loop did not terminate");
            let (page, stats) =
                query_with_stats(&conn, "r1", Some(seq), limit, cursor.as_deref()).expect("page");
            assert_eq!(stats.fullscan_steps, 0);
            assert!(page.items.len() <= limit);
            if page.items.is_empty() && page.next_cursor.is_some() {
                saw_empty_continuation = true;
            }
            for item in page.items {
                collected.push(item.input_id);
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(
            collected, expected_ids,
            "limit={limit}: window-end continuation must neither skip nor repeat items"
        );
        if limit == 1 {
            assert!(
                saw_empty_continuation,
                "expected at least one empty page with non-null next_cursor across 768-entry filler gap"
            );
        }
    }
    Ok(())
}

#[test]
fn s5_fix3_601_inputs_budget_deep_cursor_and_limit_500_every_scenario() -> R {
    for scenario in [
        "dense_many_inputs",
        "repeated_transitions",
        "no_match_other_run_records",
        "sparse_match_after_filler",
    ] {
        let mut sizes = Vec::new();
        for n in [1_000, 16_000] {
            let (conn, h) = seed_inputs_scale(n, scenario)?;
            let mut measured = Vec::new();
            for limit in [1, 500] {
                for deep in [false, true] {
                    let cursor = deep.then(|| {
                        Cursor {
                            route: ROUTE.into(),
                            run: Some("r1".into()),
                            query_digest: query_digest(&json!({"limit":limit})),
                            h,
                            generation: 1,
                            position: format!("{}:window", (h - 500).max(h / 2)),
                        }
                        .encode()
                    });
                    let (_, stats) =
                        query_with_stats(&conn, "r1", Some(h), limit, cursor.as_deref())
                            .expect("page");
                    measured.push(stats);
                }
            }
            sizes.push(measured);
        }
        for (case, (small, big)) in sizes[0].iter().zip(&sizes[1]).enumerate() {
            assert_bounded_16n(&format!("inputs/{scenario}/case-{case}"), *small, *big);
        }
    }
    Ok(())
}

fn cr044_input_event(
    conn: &Connection,
    input: &str,
    suffix: &str,
    kind: &str,
    extra: Value,
) -> R<i64> {
    let mut payload =
        json!({"input_id":input,"kind":"STEER","target_role":"developer","role_epoch":1});
    for (key, value) in extra.as_object().ok_or("object")? {
        payload[key] = value.clone();
    }
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1',?2,?3,'2026-11-28T00:00:00Z')",
        params![crate::ids::child_id(input,suffix),kind,payload.to_string()],
    )?;
    let seq = conn.last_insert_rowid();
    super::super::ui::index_event(conn, 1, seq, Some("r1"), kind, &payload)?;
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
        [seq],
    )?;
    Ok(seq)
}

/// Query regression fixture uses the exact identities/payloads of the reservation producer.
/// It is not a replacement for Store replay or acceptance evidence.
#[test]
fn cr044_500_600_twenty_reservations_are_identical_before_and_after_unrelated_commit() -> R {
    let conn = seeded_db()?;
    for i in 0..40 {
        let id = format!("reserved-{i:03}");
        cr044_input_event(&conn, &id, "QUEUED", "input.queued", json!({"to":"QUEUED"}))?;
        conn.execute(
            "INSERT INTO input_queue VALUES(?1,'r1','STEER','developer','QUEUED',?2)",
            params![
                id,
                json!({"attempt_id":"att","boundary":"next_attempt"}).to_string()
            ],
        )?;
    }
    let mut h = 0;
    for i in 0..40 {
        h = cr044_input_event(
            &conn,
            &format!("reserved-{i:03}"),
            "reserved/att",
            "input.reserved",
            json!({"attempt_id":"att","boundary":"next_attempt"}),
        )?;
    }
    let (before, _) =
        query_with_stats(&conn, "r1", Some(h), 500, None).map_err(|e| format!("{e:?}"))?;
    assert_eq!(before.items.len(), 40);
    assert!(
        before
            .items
            .iter()
            .all(|item| item.attempt_id.as_deref() == Some("att"))
    );
    cr044_input_event(
        &conn,
        "unrelated",
        "message",
        "public.message",
        json!({"block_id":"unrelated","text":"after H"}),
    )?;
    let (after, _) =
        query_with_stats(&conn, "r1", Some(h), 500, None).map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        before, after,
        "500/600: H does not change when max advances; 40 reservations exceed the last-16 probe"
    );
    Ok(())
}

#[test]
fn cr044_500_600_release_preserves_boundary_after_twenty_other_reservations() -> R {
    let conn = seeded_db()?;
    cr044_input_event(
        &conn,
        "focus",
        "QUEUED",
        "input.queued",
        json!({"to":"QUEUED"}),
    )?;
    conn.execute("INSERT INTO input_queue VALUES('focus','r1','STEER','developer','QUEUED','{\"boundary\":\"next_attempt\"}')",[])?;
    cr044_input_event(
        &conn,
        "focus",
        "reserved/att",
        "input.reserved",
        json!({"attempt_id":"att","boundary":"next_attempt"}),
    )?;
    let release = cr044_input_event(
        &conn,
        "focus",
        "released/att",
        "input.released",
        json!({"attempt_id":"att","reason":"attempt_not_started"}),
    )?;
    for i in 0..20 {
        cr044_input_event(
            &conn,
            &format!("other-{i:03}"),
            "reserved/other",
            "input.reserved",
            json!({"attempt_id":"other","boundary":"next_attempt"}),
        )?;
    }
    let (page, _) = query_with_stats(&conn, "r1", None, 500, None).map_err(|e| format!("{e:?}"))?;
    let focus = page
        .items
        .iter()
        .find(|item| item.input_id == "focus")
        .ok_or("focus")?;
    assert_eq!(focus.attempt_id, None);
    assert_eq!(focus.last_seq, release);
    assert_eq!(
        focus.boundary.as_deref(),
        Some("next_attempt"),
        "600: release clears the reservation, not its committed boundary"
    );
    Ok(())
}

#[test]
fn cr044_noncanonical_input_identity_is_exact_across_distant_events_and_project_scope() -> R {
    let conn = seeded_db()?;
    let append = |id: &str, run: Option<&str>, kind: &str, payload: Value| -> R<i64> {
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,?2,?3,?4,'now')",params![id,run,kind,payload.to_string()])?;
        let seq = conn.last_insert_rowid();
        super::super::ui::index_event(&conn, 1, seq, run, kind, &payload)?;
        conn.execute("UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",[seq])?;
        Ok(seq)
    };
    let born = append(
        "unrelated-id-A",
        Some("r1"),
        "input.accepted",
        json!({"input_id":"focus","command_id":"c"}),
    )?;
    for n in 0..40 {
        append(
            &format!("other-{n}"),
            Some("r1"),
            "input.accepted",
            json!({"input_id":format!("other-{n}")}),
        )?;
    }
    append(
        "unrelated-id-B",
        Some("r1"),
        "input.queued",
        json!({"input_id":"focus","to":"QUEUED"}),
    )?;
    append(
        "unrelated-id-C",
        None,
        "public.message",
        json!({"run_id":"r1","input_id":"focus","block_id":"block"}),
    )?;
    let rejected = append(
        "unrelated-id-D",
        Some("r1"),
        "input.rejected",
        json!({"input_id":"focus","to":"REJECTED","reason":"refused"}),
    )?;
    let (page, _) =
        query_with_stats(&conn, "r1", Some(rejected), 500, None).map_err(|e| format!("{e:?}"))?;
    let focus: Vec<_> = page
        .items
        .iter()
        .filter(|i| i.input_id == "focus")
        .collect();
    assert_eq!(
        focus.len(),
        1,
        "exact birth identity suppresses distant duplicate birth"
    );
    assert_eq!(focus[0].accept_seq, born);
    assert_eq!(focus[0].state, "REJECTED");
    assert_eq!(focus[0].last_seq, rejected);
    assert_eq!(focus[0].public_block_id.as_deref(), Some("block"));
    Ok(())
}

#[test]
fn cr044_long_input_identity_terminal_bound_and_fixed_h_continuation() -> R {
    let conn = seeded_db()?;
    let focus = format!("{}focus", "long-identity-".repeat(20));
    cr044_input_event(
        &conn,
        &focus,
        "QUEUED",
        "input.queued",
        json!({"to":"QUEUED"}),
    )?;
    cr044_input_event(
        &conn,
        &focus,
        "reserved/a",
        "input.reserved",
        json!({"attempt_id":"a","boundary":"next_attempt"}),
    )?;
    let terminal = cr044_input_event(
        &conn,
        &focus,
        "DELIVERED",
        "input.delivered",
        json!({"to":"DELIVERED","attempt_id":"a"}),
    )?;
    // Even at current H a later reservation does not cross the original terminal boundary.
    cr044_input_event(
        &conn,
        &focus,
        "released/a",
        "input.released",
        json!({"attempt_id":"a"}),
    )?;
    cr044_input_event(
        &conn,
        &focus,
        "reserved/b",
        "input.reserved",
        json!({"attempt_id":"b","boundary":"later"}),
    )?;
    let mut h = 0;
    for n in 0..540 {
        h = cr044_input_event(
            &conn,
            &format!("other-{n:04}"),
            "QUEUED",
            "input.queued",
            json!({"to":"QUEUED"}),
        )?;
    }
    let (first, _) =
        query_with_stats(&conn, "r1", Some(h), 500, None).map_err(|e| format!("{e:?}"))?;
    let item = &first.items[0];
    assert_eq!(item.input_id, focus);
    assert_eq!(item.state, "DELIVERED");
    assert_eq!(item.last_seq, terminal);
    assert_eq!(item.attempt_id.as_deref(), Some("a"));
    assert_eq!(item.boundary.as_deref(), Some("next_attempt"));
    let cursor = first.next_cursor.as_deref().ok_or("continuation")?;
    let before = query_with_stats(&conn, "r1", Some(h), 500, Some(cursor))
        .map_err(|e| format!("{e:?}"))?
        .0;
    cr044_input_event(
        &conn,
        "future",
        "QUEUED",
        "input.queued",
        json!({"to":"QUEUED"}),
    )?;
    assert_eq!(
        query_with_stats(&conn, "r1", Some(h), 500, None)
            .map_err(|e| format!("{e:?}"))?
            .0,
        first
    );
    assert_eq!(
        query_with_stats(&conn, "r1", Some(h), 500, Some(cursor))
            .map_err(|e| format!("{e:?}"))?
            .0,
        before
    );
    Ok(())
}

#[test]
fn t10h_r_100_query_filtered_refuses_empty_input_id() -> R {
    let conn = seeded_db()?;
    let err = query_filtered(&conn, "r1", None, 100, None, Some(""))
        .expect_err("T10H-R-100: empty input_id must be refused below HTTP");
    assert!(
        matches!(
            err,
            QueryError::Invalid {
                param: "input_id",
                ..
            }
        ),
        "expected QueryError::Invalid for input_id, got: {err:?}"
    );
    Ok(())
}

mod cache;
