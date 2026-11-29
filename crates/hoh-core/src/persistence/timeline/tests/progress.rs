//! DC-S5d / AC-064-01: count requests as well as work within a request.
use super::*;

// A/I/R/S/O/E bits enumerate every optional identity combination in the OpenAPI.
fn filter(mask: u8, level: Option<Layer>, h: i64) -> TimelineFilter {
    TimelineFilter {
        attempt_id: (mask & 32 != 0).then(|| "target-attempt".into()),
        iteration_id: (mask & 16 != 0).then(|| crate::ids::child_id("r1", "iteration/1")),
        run_id: (mask & 8 != 0).then(|| "r1".into()),
        session_id: (mask & 4 != 0).then(|| "target-session".into()),
        role: (mask & 2 != 0).then(|| "developer".into()),
        role_epoch: (mask & 1 != 0).then_some(7),
        level,
        watermark: Some(h),
        limit: 100,
        ..Default::default()
    }
}

fn history(n: usize) -> R<(Connection, i64, Vec<i64>, Vec<i64>)> {
    let conn = seeded_db()?;
    conn.execute_batch("BEGIN;
        INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('other','p','s','RUNNING','BUILD','now');
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t','r1','s','RUNNING','developer',1,0);
        INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,session_id) VALUES('target-attempt','t','RUNNING',7,1,1,NULL);
        INSERT INTO sessions VALUES('target-session','codex','developer',NULL,NULL,'fixture','{}');")?;
    for i in 0..n {
        insert_indexed(
            &conn,
            &format!("other/{i}"),
            Some("other"),
            "public.message",
            &json!({"role":"qa","role_epoch":2,"text":"other identity"}),
        )?;
    }
    let mut ordinary = Vec::new();
    for i in 0..10 {
        // Unknown explicit-Attempt kinds belong to all three layers, by CR-028.
        ordinary.push(insert_indexed(&conn, &format!("target/{i}"), Some("r1"), "future.progress",
            &json!({"attempt_id":"target-attempt","role":"developer","role_epoch":7,"session_id":"target-session"}))?);
    }
    let mut handoffs = Vec::new();
    for (id, payload) in [
        (
            "from",
            json!({"role":"developer","role_epoch":9,"from":{"role_epoch":7,"session_id":"target-session"},"to":{"role_epoch":9,"session_id":"elsewhere"}}),
        ),
        (
            "to",
            json!({"role":"developer","role_epoch":7,"from":{"role_epoch":9,"session_id":"elsewhere"},"to":{"role_epoch":7,"session_id":"target-session"}}),
        ),
        (
            "both",
            json!({"role":"developer","role_epoch":7,"from":{"role_epoch":7,"session_id":"target-session"},"to":{"role_epoch":7,"session_id":"target-session"}}),
        ),
    ] {
        handoffs.push(insert_indexed(
            &conn,
            id,
            Some("r1"),
            "handoff.prepared",
            &payload,
        )?);
    }
    for kind in [
        "handoff.delivered",
        "handoff.undelivered",
        "handoff.superseded",
    ] {
        handoffs.push(insert_indexed(
            &conn,
            kind,
            Some("r1"),
            kind,
            &json!({"role":"developer","role_epoch":7,"session_id":"target-session"}),
        )?);
    }
    let h = *handoffs.last().unwrap();
    conn.execute_batch("COMMIT")?;
    Ok((conn, h, ordinary, handoffs))
}

fn first_match(
    conn: &Connection,
    route: &str,
    mut f: TimelineFilter,
) -> R<(usize, TimelinePage, u64)> {
    let mut requests = 0;
    let mut steps = 0;
    loop {
        requests += 1;
        assert!(requests < 100, "no progress: {f:?}");
        let (page, stats) = query_with_stats(conn, route, &f).expect("query page");
        steps += stats.vm_steps;
        if !page.items.is_empty() || page.next_cursor.is_none() {
            return Ok((requests, page, steps));
        }
        f.cursor = page.next_cursor;
    }
}

#[test]
fn s5_impl5_700_first_page_identity_probe_and_h13_members() -> R {
    let mut failures = Vec::new();
    for n in [1000, 16000] {
        let (conn, h, ordinary, handoffs) = history(n)?;
        for (label, mask) in [
            ("run", 8),
            ("iteration", 16),
            ("attempt", 32),
            ("role", 2),
            ("session", 4),
            ("epoch", 1),
        ] {
            let route = if mask == 8 {
                "run_timeline"
            } else {
                "project_timeline"
            };
            let (requests, page, steps) = first_match(&conn, route, filter(mask, None, h))?;
            eprintln!(
                "S5D_PROBE identity={label} N={n} requests={requests} items={} vm_steps={steps}",
                page.items.len()
            );
            let mut expected = ordinary.clone();
            if mask != 32 {
                expected.extend(&handoffs);
            }
            if requests != 1 || page.items.iter().map(|i| i.seq).collect::<Vec<_>>() != expected {
                failures.push(format!(
                    "{label} N={n} requests={requests} items={:?}",
                    page.items.iter().map(|i| i.seq).collect::<Vec<_>>()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "first request must return the scope's items: {failures:#?}"
    );
    Ok(())
}

#[test]
fn s5_impl5_700_every_combination_progress_at_n_and_16n() -> R {
    let small = history(1000)?;
    let large = history(16000)?;
    let mut failures = Vec::new();
    for mask in 0..64 {
        for level in [
            None,
            Some(Layer::Project),
            Some(Layer::Iteration),
            Some(Layer::Agent),
        ] {
            // run_id is legal on both routes; without it only the project route is legal.
            for route in ["project_timeline", "run_timeline"] {
                if route == "run_timeline" && mask & 8 == 0 {
                    continue;
                }
                let (a, pa, _) = first_match(&small.0, route, filter(mask, level, small.1))?;
                let (b, pb, _) = first_match(&large.0, route, filter(mask, level, large.1))?;
                eprintln!(
                    "S5D_COMBINATION mask={mask:02} level={level:?} route={route} N_requests={a} N16_requests={b}"
                );
                assert!(!pa.items.is_empty() && !pb.items.is_empty());
                // Without an identity, all of this is the project's own history.
                // public.message is Agent-only; Project/Iteration are residual misses.
                let expected =
                    if mask == 0 && matches!(level, Some(Layer::Project | Layer::Iteration)) {
                        (2, 21)
                    } else {
                        (1, 1)
                    };
                if (a, b) != expected {
                    failures.push((mask, level, route, a, b));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "other identities must not add requests: {failures:#?}"
    );
    Ok(())
}

#[test]
fn s5_impl5_registered_route_plans_name_identity_indexes() -> R {
    let mut missing = Vec::new();
    for (column, index) in [
        ("attempt_id", "ui4_events_attempt_seq"),
        ("iteration_key", "ui4_events_iteration_seq"),
        ("run_id", "ui4_events_run_seq"),
        ("role", "ui4_events_role_seq"),
        ("session_id", "ui4_events_session_seq"),
    ] {
        if !super::super::super::query_sql::REGISTER.iter().any(|p| {
            p.sql.contains("e.project_id,e.kind,CASE WHEN")
                && p.indexes.contains(&index)
                && p.equality_keys.contains(&column)
        }) {
            missing.push(index);
        }
    }
    assert!(
        missing.is_empty(),
        "route statements missing exact indexed identities: {missing:?}"
    );
    Ok(())
}

#[test]
fn s5_impl5_704_timeline_warm_second_page_compiles_nothing() -> R {
    let (fixture, h, _, _) = history(1000)?;
    let (_dir, conn) = crate::persistence::query_sql::tests::configured_copy(&fixture)?;
    for mask in [0, 1, 2, 4, 8, 16, 32] {
        let route = if mask == 8 {
            "run_timeline"
        } else {
            "project_timeline"
        };
        let mut f = filter(mask, None, h);
        f.limit = 1;
        // Each route/path starts cold, independent of the previous route.
        conn.flush_prepared_statement_cache();
        let (first, cold) = query_with_stats(&conn, route, &f).expect("query page");
        f.cursor = Some(first.next_cursor.expect("multiple timeline pages"));
        let (_, warm) = query_with_stats(&conn, route, &f).expect("query page");
        assert!(cold.compiled_statements > 0);
        eprintln!("S5D_CACHE timeline mask={mask} cold={cold:?} warm={warm:?}");
        assert_eq!(warm.compiled_statements, 0, "mask={mask}");
    }
    Ok(())
}

#[test]
fn s5_impl5_h13_union_unknown_session_and_tuple_membership() -> R {
    let (conn, _, _, _) = history(16000)?;
    let mut expected = Vec::new();
    for kind in [
        "handoff.delivered",
        "handoff.undelivered",
        "handoff.superseded",
    ] {
        expected.push(insert_indexed(
            &conn,
            &format!("unknown/{kind}"),
            Some("r1"),
            kind,
            &json!({"role":"developer","role_epoch":7,"session_id":"unregistered-session"}),
        )?);
    }
    expected.push(insert_indexed(&conn,"unknown/both",Some("r1"),"handoff.prepared",
        &json!({"role":"developer","role_epoch":9,"from":{"role_epoch":7,"session_id":"unregistered-session"},"to":{"role_epoch":9,"session_id":"unregistered-session"}}))?);
    let h = *expected.last().unwrap();
    let f = TimelineFilter {
        session_id: Some("unregistered-session".into()),
        role_epoch: Some(7),
        limit: 100,
        watermark: Some(h),
        ..Default::default()
    };
    let (requests, page, _) = first_match(&conn, "project_timeline", f.clone())?;
    assert_eq!(
        requests, 1,
        "unregistered H13 sessions need an exact-key path too"
    );
    assert_eq!(
        page.items.iter().map(|i| i.seq).collect::<Vec<_>>(),
        expected
    );
    // A same-session/from+to overlap is one event, including across one-item pages.
    let mut f = TimelineFilter { limit: 1, ..f };
    let mut found = Vec::new();
    loop {
        let p = query(&conn, "project_timeline", &f).expect("query page");
        assert_eq!(query(&conn, "project_timeline", &f).expect("query page"), p);
        found.extend(p.items.iter().map(|i| i.seq));
        let Some(c) = p.next_cursor else {
            break;
        };
        f.cursor = Some(c);
    }
    assert_eq!(found, expected);
    // Same tuple, never from.session + to.epoch.
    let f = TimelineFilter {
        session_id: Some("target-session".into()),
        role_epoch: Some(9),
        limit: 100,
        ..Default::default()
    };
    let p = query(&conn, "project_timeline", &f).expect("query page");
    assert!(p.items.is_empty());
    Ok(())
}

#[test]
fn s5_impl5_every_combination_residual_progress_and_fixed_h() -> R {
    let mut sizes = Vec::new();
    for n in [1000, 16000] {
        let (conn, _, _, _) = history(n)?;
        let after: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        for i in 0..900 {
            insert_indexed(
                &conn,
                &format!("own-prefix/{i}"),
                Some("r1"),
                "input.queued",
                &json!({"input_id":format!("i-{i}"),"attempt_id":"target-attempt","role":"developer","role_epoch":7,"session_id":"target-session"}),
            )?;
        }
        let h = insert_indexed(
            &conn,
            "own-hit",
            Some("r1"),
            "future.progress",
            &json!({"attempt_id":"target-attempt","role":"developer","role_epoch":7,"session_id":"target-session"}),
        )?;
        let mut counts = Vec::new();
        for mask in 0..64 {
            let f = TimelineFilter {
                after_seq: Some(after),
                ..filter(mask, Some(Layer::Agent), h)
            };
            let (requests, page, _) = first_match(&conn, "project_timeline", f.clone())?;
            assert_eq!(
                page.items.iter().map(|i| i.seq).collect::<Vec<_>>(),
                vec![h]
            );
            assert_eq!(requests, 2, "mask={mask}: 900 own residual misses / W=768");
            let first = query(&conn, "project_timeline", &f).expect("query page");
            assert!(first.items.is_empty());
            let cursor = first.next_cursor.expect("own window continuation");
            let next = TimelineFilter {
                cursor: Some(cursor),
                ..f
            };
            let before = query(&conn, "project_timeline", &next).expect("query page");
            if mask == 0 {
                insert_indexed(
                    &conn,
                    "future-after-h",
                    Some("r1"),
                    "future.progress",
                    &json!({"attempt_id":"target-attempt","role":"developer","role_epoch":7,"session_id":"target-session"}),
                )?;
            }
            assert_eq!(
                query(&conn, "project_timeline", &next).expect("query page"),
                before
            );
            counts.push(requests);
        }
        sizes.push(counts);
    }
    assert_eq!(sizes[0], sizes[1]);
    Ok(())
}

#[test]
fn s5_impl5_h13_union_boundaries_and_work_at_n_and_16n() -> R {
    let mut sizes = Vec::new();
    for n in [1000, 16000] {
        let (conn, after, _, _) = history(n)?;
        let mut expected = Vec::new();
        let mut h = after;
        conn.execute_batch("BEGIN")?;
        for i in 0..1100 {
            let hit = [255, 256, 767, 768, 1099].contains(&i);
            // Every event belongs to this session, but only these five match the
            // session/epoch tuple. Hits overlap the ordinary/from/to session branches.
            let from_epoch = if hit { 7 } else { 9 };
            h = insert_indexed(
                &conn,
                &format!("union/{i}"),
                Some("r1"),
                "handoff.prepared",
                &json!({"role":"developer","role_epoch":9,"session_id":"target-session",
                    "from":{"role_epoch":from_epoch,"session_id":"target-session"},
                    "to":{"role_epoch":7,"session_id":if hit {"target-session"} else {"elsewhere"}}}),
            )?;
            if hit {
                expected.push(h);
            }
        }
        conn.execute_batch("COMMIT")?;
        let mut measured = Vec::new();
        for mask in [1, 4, 5] {
            for limit in [1, 100, 500] {
                let mut f = TimelineFilter {
                    after_seq: Some(after),
                    limit,
                    ..filter(mask, None, h)
                };
                let mut found = Vec::new();
                let mut requests = 0;
                loop {
                    let (page, stats) =
                        query_with_stats(&conn, "project_timeline", &f).expect("union page");
                    assert_eq!(query(&conn, "project_timeline", &f).expect("replay"), page);
                    assert_eq!(page.watermark, h);
                    measured.push(stats);
                    found.extend(page.items.iter().map(|i| i.seq));
                    requests += 1;
                    assert!(requests <= 1101, "union cursor must advance");
                    let Some(cursor) = page.next_cursor else {
                        break;
                    };
                    f.cursor = Some(cursor);
                }
                let wanted = if mask == 5 {
                    expected.clone()
                } else {
                    ((after + 1)..=h).collect()
                };
                assert_eq!(found, wanted, "N={n} mask={mask} limit={limit}");
                eprintln!(
                    "S5D_UNION N={n} mask={mask} limit={limit} requests={requests} items={}",
                    found.len()
                );
            }
        }
        sizes.push(measured);
    }
    assert_eq!(sizes[0].len(), sizes[1].len());
    // Compare every page, including empty continuations and deep cursors. Keep the
    // diagnostic output compact by reporting the page with the largest VM work.
    for (small, big) in sizes[0].iter().zip(&sizes[1]) {
        assert_eq!(small, big, "other identities must not add union page work");
    }
    let largest = sizes[0]
        .iter()
        .enumerate()
        .max_by_key(|(_, s)| s.vm_steps)
        .unwrap()
        .0;
    assert_bounded_16n(
        "S5D_H13_union/worst-page",
        sizes[0][largest],
        sizes[1][largest],
    );
    Ok(())
}

#[test]
fn s5_impl5_union_consumes_only_to_saturated_branch_frontier() -> R {
    let conn = seeded_db()?;
    conn.execute(
        "INSERT INTO sessions VALUES('S','codex','developer',NULL,NULL,'fixture','{}')",
        [],
    )?;
    // M4T03S5-900 / AC-064-01: the session branch saturates on two
    // residual misses before a3. Later from-session hits must not skip a3.
    let mut expected = Vec::new();
    for (id, epoch) in [("a1", 3), ("a2", 3), ("a3", 7)] {
        let seq = insert_indexed(
            &conn,
            id,
            Some("r1"),
            "future.progress",
            &json!({"role":"developer","role_epoch":epoch,"session_id":"S"}),
        )?;
        if id == "a3" {
            expected.push(seq);
        }
    }
    for id in ["b0", "b1", "b2"] {
        expected.push(insert_indexed(
            &conn,
            id,
            Some("r1"),
            "handoff.prepared",
            &json!({"role":"developer","role_epoch":9,
                "from":{"role_epoch":7,"session_id":"S"},
                "to":{"role_epoch":9,"session_id":"elsewhere"}}),
        )?);
    }
    assert_saturated_branch_union(
        &conn,
        TimelineFilter {
            session_id: Some("S".into()),
            role_epoch: Some(7),
            ..Default::default()
        },
        &expected,
    );
    Ok(())
}

#[test]
fn s5_impl5_epoch_union_consumes_only_to_saturated_branch_frontier() -> R {
    let conn = seeded_db()?;
    // The epoch-only three-branch mirror: the first two ordinary epoch
    // entries are Agent-only, so the Iteration residual rejects them.
    let mut expected = Vec::new();
    for (id, kind) in [
        ("a1", "public.message"),
        ("a2", "public.message"),
        ("a3", "future.progress"),
    ] {
        let seq = insert_indexed(
            &conn,
            id,
            Some("r1"),
            kind,
            &json!({"role":"developer","role_epoch":7}),
        )?;
        if id == "a3" {
            expected.push(seq);
        }
    }
    for id in ["b0", "b1", "b2"] {
        expected.push(insert_indexed(
            &conn,
            id,
            Some("r1"),
            "handoff.prepared",
            &json!({"role":"developer","role_epoch":9,
                "from":{"role_epoch":7,"session_id":"S"},
                "to":{"role_epoch":9,"session_id":"elsewhere"}}),
        )?);
    }
    assert_saturated_branch_union(
        &conn,
        TimelineFilter {
            role_epoch: Some(7),
            level: Some(Layer::Iteration),
            ..Default::default()
        },
        &expected,
    );
    Ok(())
}

fn assert_saturated_branch_union(conn: &Connection, filter: TimelineFilter, expected: &[i64]) {
    let h = *expected.last().unwrap();
    let mut unions = Vec::new();
    for limit in [1, 2] {
        let mut f = TimelineFilter {
            limit,
            watermark: Some(h),
            ..filter.clone()
        };
        let mut found = Vec::new();
        let mut requests = 0;
        loop {
            requests += 1;
            assert!(requests <= 10, "union cursor must advance: {f:?}");
            let page = query(conn, "project_timeline", &f).expect("union page");
            assert!(page.items.len() <= limit);
            assert_eq!(page.watermark, h);
            // Preserve page order and duplicates so the equality below checks both.
            found.extend(page.items.iter().map(|item| item.seq));
            let Some(cursor) = page.next_cursor else {
                break;
            };
            f.cursor = Some(cursor);
        }
        eprintln!(
            "S5_FRONTIER filter={filter:?} limit={limit} requests={requests} found={found:?} expected={expected:?}"
        );
        unions.push((limit, found));
    }
    assert_eq!(
        unions,
        vec![(1, expected.to_vec()), (2, expected.to_vec())],
        "each page union must contain a3, b0, b1, b2 in seq order with no repeat"
    );
}

#[test]
fn s5_impl5_union_cursor_generation_and_rebuilding_binding() -> R {
    for mask in [1, 4] {
        let (conn, h, _, _) = history(1000)?;
        let mut f = TimelineFilter {
            limit: 1,
            ..filter(mask, None, h)
        };
        let first = query(&conn, "project_timeline", &f).expect("first page");
        f.cursor = Some(first.next_cursor.expect("continuation"));
        let changed = TimelineFilter {
            role: Some("qa".into()),
            ..f.clone()
        };
        assert!(matches!(
            query(&conn, "project_timeline", &changed),
            Err(QueryError::Invalid { .. })
        ));
        conn.execute_batch(
            "UPDATE ui_index_generations SET active=0,index_ready=0 WHERE generation=1",
        )?;
        assert!(matches!(
            query(&conn, "project_timeline", &f),
            Err(QueryError::IndexRebuilding)
        ));
        conn.execute("INSERT INTO ui_index_generations(generation,indexed_through,target_watermark,index_ready,active) VALUES(2,?1,?1,1,1)", [h])?;
        assert!(matches!(
            query(&conn, "project_timeline", &f),
            Err(QueryError::CursorExpired { .. })
        ));
    }
    Ok(())
}
