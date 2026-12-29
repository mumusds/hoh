//! M4-T06 S2: F13/H13 over the real timeline routes, and the trace-label round trip (REQ-013).
//! Self-test, not acceptance. The TUI evidence detail view is M4-T05 and is not started here.
//!
//! Every event of these fixtures is written by the producer that writes it in the product (the Store or HTTP entry it
//! is reached through), or, where that producer cannot run at the table's position, with the payload built by that
//! producer's own payload function and committed through the Store's writer (`commit_event`). What no producer writes
//! goes through the Store's debug-only fixture seams on the same writer, which a release build does not compile and the
//! production call graph may not reference (CR-028 §5.1; the source guard in hoh-core's hold tests): a task outside a
//! plan (`debug_insert_unplanned_task`; a planned task waits for its revision's review, and the host's runner takes it
//! itself), F13's repeated and reversed timestamps (`debug_restamp_event`) and the lost artifact row of a broken
//! evidence (`debug_drop_evidence_artifact`). So the tests that need one are debug-only; a release build lists them as
//! ignored.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

#[cfg(debug_assertions)]
use hoh_app::host::Host;
use hoh_app::host::cursor_expired_body;
#[cfg(debug_assertions)]
use hoh_core::ids::child_id;
#[cfg(debug_assertions)]
use hoh_core::specindex::{self, Index, Source};
use serde_json::Value;
#[cfg(debug_assertions)]
use serde_json::json;
use std::path::Path;

mod pty;
mod world;

mod f13;
use f13::*;

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_f13_pages_match_the_table() -> R {
    let project = Project::new()?;
    let index = project.commit(
        &requirement("901", &[("result 1", "unit")]),
        &json!({"unit": check_passing("TEST-901-01")}),
        "pub fn f13() {}\n",
    )?;
    let host = start_host(&project.root()).await?;
    let outcome = f13_body(&host, &project, &index).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// The F13 table's twelve events (CR-028 REQ-013), each by its producer, one per step (seq k maps to L+k).
#[cfg(debug_assertions)]
async fn f13_body(host: &Host, project: &Project, index: &Index) -> R {
    use hoh_core::kinds::ProducedEventKind;
    let store = host.store();
    let mut fixture = F13::through_eight(host, project, index).await?;
    fixture.through_twelve(host).await?;
    let F13 {
        r1,
        r2,
        spec_id,
        candidate: _,
        evidence: _,
        after,
        seqs,
    } = fixture;
    // Through H=L+12: the host may write after it (a diagnostic of the unknown source, CR044-105).
    let listed: Vec<(i64, String)> = store
        .reader()?
        .events_after(after, 50)?
        .into_iter()
        .filter(|e| e.seq <= seqs[11])
        .map(|e| (e.seq, e.kind))
        .collect();
    assert_eq!(
        listed.iter().map(|l| l.0).collect::<Vec<_>>(),
        seqs,
        "the twelve events are seq L+1..L+12: {listed:?}"
    );
    assert_eq!(
        listed.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(),
        F13_KINDS.to_vec()
    );
    // The producers' identities the index reads: event 2 names its creation session (CR-028 F13 row 2). Event 6 keeps
    // the real producer's identity, the reviewing attempt's (A-rev, reviewer), as CR-071 corrects F13 row 6: evidence is
    // recorded for the attempt that ran the check.
    let w12 = seqs[11];
    let ids = store.reader()?.ui_identities(&r1, w12)?;
    let of = |seq: i64| ids.iter().find(|i| i.seq == seq).cloned();
    let created = of(seqs[1]).ok_or("event 2 identity")?;
    assert_eq!(
        (
            created.attempt_id.as_deref(),
            created.role.as_deref(),
            created.role_epoch,
            created.session_id.as_deref()
        ),
        (Some("A1"), Some("developer"), Some(1), Some("S1"))
    );
    let recorded = of(seqs[5]).ok_or("event 6 identity")?;
    assert_eq!(
        (
            recorded.attempt_id.as_deref(),
            recorded.role.as_deref(),
            recorded.role_epoch,
            recorded.session_id.as_deref()
        ),
        (Some("A-rev"), Some("reviewer"), Some(1), None),
        "event 6 carries the real producer's identity (CR-071)"
    );
    let event13 = commit_event(
        host,
        "f13/13",
        None,
        ProducedEventKind::SpecChanged,
        hoh_core::persistence::spec_changed_payload(
            "cmd-f13-later",
            None,
            &spec_id,
            1,
            &index.sha256(),
            None,
        ),
    )
    .await?;
    assert!(event13 > w12, "event 13 must land after event 12");

    // Duplicate and reversed timestamps. Seq order must still win.
    let stamp = [
        (seqs[0], "2026-01-01T00:00:01Z"),
        (seqs[4], "2026-01-01T00:00:09Z"),
        (seqs[6], "2026-01-01T00:00:05Z"),
        (seqs[7], "2026-01-01T00:00:05Z"),
        (seqs[8], "2026-01-01T00:00:03Z"),
        (seqs[9], "2026-01-01T00:00:02Z"),
        (seqs[11], "2026-01-01T00:00:04Z"),
        (seqs[2], "2026-01-02T00:00:05Z"),
        (seqs[3], "2026-01-02T00:00:05Z"),
        (seqs[10], "2026-01-02T00:00:01Z"),
    ];
    for (seq, at) in stamp {
        store.debug_restamp_event(seq, at).await?;
    }
    let stamped: Vec<(i64, String)> = store
        .reader()?
        .events_after(after, 50)?
        .into_iter()
        .map(|e| (e.seq, e.created_at))
        .collect();
    let at = |seq: i64| {
        stamped
            .iter()
            .find(|s| s.0 == seq)
            .map(|s| s.1.clone())
            .unwrap_or_default()
    };
    let mut by_time = pick(&seqs, &[1, 5, 7, 8, 9, 10, 12]);
    by_time.sort_by_key(|seq| (at(*seq), *seq));
    let by_seq = pick(&seqs, &[1, 5, 7, 8, 9, 10, 12]);
    assert_ne!(
        by_time, by_seq,
        "timestamp order must differ from seq order"
    );
    assert_eq!(at(seqs[6]), at(seqs[7]), "events 7 and 8 share a timestamp");

    let p = &[1, 5, 7, 8, 9, 10, 12];
    let i = &[2, 5, 6, 7, 8, 9, 12];
    let a = &[3, 4, 11];
    let r1p = &[5, 7, 8, 9];
    let r1i = &[2, 5, 6, 7, 8, 9];
    let r1a = &[3, 4];
    let r2p = &[10, 12];
    let r2i = &[12];
    let r2a = &[11];
    let dev_i = &[2usize];
    let dev_a = &[3, 4];
    let none: &[usize] = &[];
    let qa_a = &[11usize];
    let i1 = child_id(&r1, "iteration/1");
    let i2 = child_id(&r2, "iteration/1");

    // Legal empty sets first, so a non-null cursor on items=[] fails here.
    for (path, extra) in [
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r1.as_str()), ("role", "qa")],
        ),
        (format!("/v1/runs/{r1}/timeline"), vec![("role", "qa")]),
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str()), ("role", "developer")],
        ),
        (
            format!("/v1/runs/{r2}/timeline"),
            vec![("role", "developer")],
        ),
        ("/v1/timeline".to_string(), vec![("role_epoch", "2")]),
        (format!("/v1/runs/{r1}/timeline"), vec![("role_epoch", "2")]),
        (
            "/v1/timeline".to_string(),
            vec![("session_id", "S-missing")],
        ),
        ("/v1/timeline".to_string(), vec![("role", "no-such-role")]),
        // CR-071: event 6 belongs to R1 and has no session.
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str()), ("role", "reviewer")],
        ),
        (
            format!("/v1/runs/{r2}/timeline"),
            vec![("role", "reviewer"), ("role_epoch", "1")],
        ),
        (
            "/v1/timeline".to_string(),
            vec![("role", "reviewer"), ("session_id", "S1")],
        ),
        (
            format!("/v1/runs/{r1}/timeline"),
            vec![("attempt_id", "A-rev"), ("session_id", "S1")],
        ),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", none), ("iteration", none), ("agent", none)],
        )
        .await?;
    }

    expect_levels(
        host,
        "/v1/timeline",
        &[],
        after,
        w12,
        &seqs,
        &[("project", p), ("iteration", i), ("agent", a)],
    )
    .await?;
    let project_items = pages(
        host,
        &format!("/v1/timeline?level=project&after_seq={after}&watermark={w12}&limit=2"),
    )
    .await?;
    let null_runs: Vec<i64> = project_items
        .iter()
        .filter(|item| item["run_id"].is_null())
        .filter_map(|item| item["seq"].as_i64())
        .collect();
    assert_eq!(
        null_runs,
        vec![seqs[0]],
        "only event 1 is run_id null at project"
    );
    for level in ["iteration", "agent"] {
        let items = pages(
            host,
            &format!("/v1/timeline?level={level}&after_seq={after}&watermark={w12}&limit=2"),
        )
        .await?;
        assert!(
            items.iter().all(|item| !item["run_id"].is_null()),
            "run_id null is absent at {level}"
        );
    }
    let frozen = project_items
        .iter()
        .find(|item| item["seq"].as_i64() == Some(seqs[4]))
        .ok_or("event 5 missing")?;
    assert!(
        frozen["attempt_id"].is_null(),
        "event 5 has no attempt identity"
    );

    // R1 and R2, by run filter and by run route; I1 and I2 on both routes and without run_id.
    for (path, extra, want) in [
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r1.as_str())],
            [r1p.as_slice(), r1i, r1a],
        ),
        (format!("/v1/runs/{r1}/timeline"), vec![], [r1p, r1i, r1a]),
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str())],
            [r2p.as_slice(), r2i, r2a],
        ),
        (format!("/v1/runs/{r2}/timeline"), vec![], [r2p, r2i, r2a]),
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r1.as_str()), ("iteration_id", i1.as_str())],
            [r1p, r1i, r1a],
        ),
        (
            format!("/v1/runs/{r1}/timeline"),
            vec![("iteration_id", i1.as_str())],
            [r1p, r1i, r1a],
        ),
        (
            "/v1/timeline".to_string(),
            vec![("iteration_id", i1.as_str())],
            [r1p, r1i, r1a],
        ),
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str()), ("iteration_id", i2.as_str())],
            [r2p, r2i, r2a],
        ),
        (
            format!("/v1/runs/{r2}/timeline"),
            vec![("iteration_id", i2.as_str())],
            [r2p, r2i, r2a],
        ),
        (
            "/v1/timeline".to_string(),
            vec![("iteration_id", i2.as_str())],
            [r2p, r2i, r2a],
        ),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[
                ("project", want[0]),
                ("iteration", want[1]),
                ("agent", want[2]),
            ],
        )
        .await?;
    }
    // A1 / S1 / developer / developer epoch 1, each alone and together; on the project route and R1's.
    let dev = [
        vec![("attempt_id", "A1")],
        vec![("session_id", "S1")],
        vec![("role", "developer")],
        vec![("role", "developer"), ("role_epoch", "1")],
        vec![("attempt_id", "A1"), ("session_id", "S1")],
        vec![
            ("attempt_id", "A1"),
            ("session_id", "S1"),
            ("role", "developer"),
            ("role_epoch", "1"),
        ],
    ];
    for extra in dev {
        for path in [
            "/v1/timeline".to_string(),
            format!("/v1/runs/{r1}/timeline"),
        ] {
            expect_levels(
                host,
                &path,
                &extra,
                after,
                w12,
                &seqs,
                &[("project", none), ("iteration", dev_i), ("agent", dev_a)],
            )
            .await?;
        }
    }
    // A2 / S2 / qa / qa epoch 1, each alone and together; on the project route and R2's.
    let qa = [
        vec![("attempt_id", "A2")],
        vec![("session_id", "S2")],
        vec![("role", "qa")],
        vec![("role", "qa"), ("role_epoch", "1")],
        vec![("attempt_id", "A2"), ("session_id", "S2")],
        vec![
            ("attempt_id", "A2"),
            ("session_id", "S2"),
            ("role", "qa"),
            ("role_epoch", "1"),
        ],
    ];
    for extra in qa {
        for path in [
            "/v1/timeline".to_string(),
            format!("/v1/runs/{r2}/timeline"),
        ] {
            expect_levels(
                host,
                &path,
                &extra,
                after,
                w12,
                &seqs,
                &[("project", none), ("iteration", none), ("agent", qa_a)],
            )
            .await?;
        }
    }

    for extra in [
        vec![("role", "reviewer")],
        vec![("role", "reviewer"), ("role_epoch", "1")],
        vec![("attempt_id", "A-rev")],
        vec![("attempt_id", "A-rev"), ("role_epoch", "1")],
        vec![
            ("role", "reviewer"),
            ("role_epoch", "1"),
            ("attempt_id", "A-rev"),
        ],
    ] {
        for path in [
            "/v1/timeline".to_string(),
            format!("/v1/runs/{r1}/timeline"),
        ] {
            expect_levels(
                host,
                &path,
                &extra,
                after,
                w12,
                &seqs,
                &[("project", none), ("iteration", &[6]), ("agent", none)],
            )
            .await?;
        }
    }
    // Intersections of the F13 rows, not of results returned by the server. Epoch 1 includes
    // the reviewing attempt, even though it has no session. A boundary excludes the event at it.
    let before_four = seqs[3].to_string();
    let before_nine = seqs[8].to_string();
    for (extra, project, iteration, agent) in [
        (vec![("role_epoch", "1")], none, &[2, 6][..], a.as_slice()),
        (
            vec![("attempt_id", "A1"), ("session_id", "S2")],
            none,
            none,
            none,
        ),
        (vec![("session_id", "S1"), ("role", "qa")], none, none, none),
        (
            vec![("attempt_id", "A2"), ("role", "developer")],
            none,
            none,
            none,
        ),
        (
            vec![("before_seq", before_nine.as_str())],
            &[1, 5, 7, 8],
            &[2, 5, 6, 7, 8],
            &[3, 4],
        ),
        (
            vec![("before_seq", before_four.as_str()), ("role_epoch", "1")],
            none,
            dev_i,
            &[3],
        ),
    ] {
        expect_levels(
            host,
            "/v1/timeline",
            &extra,
            after,
            w12,
            &seqs,
            &[
                ("project", project),
                ("iteration", iteration),
                ("agent", agent),
            ],
        )
        .await?;
    }

    // Run pages must intersect those same filters with their own membership.
    for (run, iteration, agent) in [
        (&r1, &[2, 6][..], dev_a.as_slice()),
        (&r2, none, qa_a.as_slice()),
    ] {
        expect_levels(
            host,
            &format!("/v1/runs/{run}/timeline"),
            &[("role_epoch", "1")],
            after,
            w12,
            &seqs,
            &[
                ("project", none),
                ("iteration", iteration),
                ("agent", agent),
            ],
        )
        .await?;
    }
    expect_levels(
        host,
        &format!("/v1/runs/{r1}/timeline"),
        &[("before_seq", before_nine.as_str())],
        after,
        w12,
        &seqs,
        &[
            ("project", &[5, 7, 8]),
            ("iteration", &[2, 5, 6, 7, 8]),
            ("agent", dev_a),
        ],
    )
    .await?;

    let later = pages(
        host,
        &format!("/v1/timeline?level=project&after_seq={w12}&watermark={event13}&limit=2"),
    )
    .await?;
    assert!(
        later
            .iter()
            .any(|item| item["seq"].as_i64() == Some(event13)),
        "event 13 is visible once the watermark moves: {later:?}"
    );
    assert!(
        pages(
            host,
            &format!("/v1/timeline?level=project&after_seq={after}&watermark={w12}&limit=2"),
        )
        .await?
        .iter()
        .all(|item| item["seq"].as_i64().unwrap_or(0) != event13),
        "event 13 stays out of the H12 page"
    );
    Ok(())
}

/// A release build does not compile the debug-only writer entry (CR-028 §REQ-013): the test is listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "F13's unknown event needs the debug-only writer entry (CR-028 REQ-013); run the debug integration check"]
async fn test_013_02_f13_pages_match_the_table() -> R {
    Ok(())
}

#[tokio::test]
async fn test_013_02_repeated_cursor_is_the_same_page() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let run = start_run(&host, "cursor-repeat").await?;
        let h = host.store().reader()?.max_seq()?;
        let first = get(
            &host,
            &format!("/v1/runs/{run}/timeline?watermark={h}&limit=1"),
        )
        .await?;
        assert_eq!(first.status, 200, "{:?}", first.json());
        let cursor = first.json()?["next_cursor"]
            .as_str()
            .ok_or("expected a cursor")?
            .to_owned();
        let path = format!(
            "/v1/runs/{run}/timeline?watermark={h}&limit=1&cursor={}",
            url_encode(&cursor)
        );
        let a = get(&host, &path).await?;
        let b = get(&host, &path).await?;
        assert_eq!(a.status, 200, "{:?}", a.json());
        assert_eq!(a.body, b.body, "the same cursor must return the same page");
        assert!(!a.json()?["items"].as_array().ok_or("items")?.is_empty());
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// A release build does not compile the debug-only fixture seams (CR-028 §5.1): the test is listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the cross-Run attempt needs a task outside a plan from the debug-only fixture seam (CR-028 §5.1); run the debug integration check"]
async fn test_013_02_illegal_is_400_on_project_timeline_and_404_on_run_timeline() -> R {
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_illegal_is_400_on_project_timeline_and_404_on_run_timeline() -> R {
    let project = Project::new()?;
    let index = project.small()?;
    let host = start_host(&project.root()).await?;
    let outcome = illegal_body(&host, &index).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[cfg(debug_assertions)]
async fn assert_illegal(host: &Host, path: &str, status: u16, code: &str) -> R {
    let reply = get(host, path).await?;
    let body = reply.json().unwrap_or(Value::Null);
    assert_eq!(reply.status, status, "{path} {body}");
    assert_eq!(body["code"], code, "{path}");
    Ok(())
}

#[cfg(debug_assertions)]
async fn illegal_body(host: &Host, index: &Index) -> R {
    let r1 = start_run(host, "bad-r1").await?;
    approve(host, &r1, "bad-approve", &index.sha256()).await?;
    let r2 = start_run(host, "bad-r2").await?;
    // T-bad of R1 (outside a plan), and its attempt by the store's producer.
    seed_tasks(host, &r1, &[("T-bad", "developer")]).await?;
    host.store()
        .create_attempt(new_attempt("A-bad", "T-bad", None))
        .await?;
    let h = host.store().reader()?.max_seq()?;
    let i1 = child_id(&r1, "iteration/1");
    let new_cases = [
        "/v1/timeline?limit=0".to_owned(),
        "/v1/timeline?limit=501".to_owned(),
        format!("/v1/timeline?watermark={}", h + 5),
        "/v1/timeline?not_a_param=1".to_owned(),
        "/v1/timeline?iteration_id=".to_owned(),
        format!("/v1/timeline?run_id={r2}&iteration_id={}", url_encode(&i1)),
        format!("/v1/timeline?run_id={r2}&attempt_id=A-bad"),
    ];
    for path in &new_cases {
        assert_illegal(host, path, 400, "QUERY_INVALID").await?;
    }
    let old_cases = [
        format!("/v1/runs/{r1}/timeline?limit=0"),
        format!("/v1/runs/{r1}/timeline?limit=501"),
        format!("/v1/runs/{r1}/timeline?watermark={}", h + 5),
        format!("/v1/runs/{r1}/timeline?not_a_param=1"),
        format!("/v1/runs/{r1}/timeline?iteration_id="),
        format!("/v1/runs/{r2}/timeline?iteration_id={}", url_encode(&i1)),
        format!("/v1/runs/{r2}/timeline?attempt_id=A-bad"),
    ];
    for path in &old_cases {
        assert_illegal(host, path, 404, "BAD_REQUEST").await?;
    }

    let page = get(host, &format!("/v1/timeline?run_id={r1}&limit=1")).await?;
    assert_eq!(page.status, 200, "{:?}", page.json());
    let cursor = page.json()?["next_cursor"]
        .as_str()
        .ok_or("cursor")?
        .to_owned();
    let enc = url_encode(&cursor);
    assert_illegal(
        host,
        &format!("/v1/timeline?run_id={r1}&limit=1&level=agent&cursor={enc}"),
        400,
        "QUERY_INVALID",
    )
    .await?;
    assert_illegal(
        host,
        &format!("/v1/timeline?run_id={r1}&limit=1&watermark=0&cursor={enc}"),
        400,
        "QUERY_INVALID",
    )
    .await?;
    let old = get(host, &format!("/v1/runs/{r1}/timeline?limit=1")).await?;
    assert_eq!(old.status, 200, "{:?}", old.json());
    let old_cursor = url_encode(old.json()?["next_cursor"].as_str().ok_or("cursor")?);
    assert_illegal(
        host,
        &format!("/v1/runs/{r1}/timeline?limit=1&level=agent&cursor={old_cursor}"),
        404,
        "BAD_REQUEST",
    )
    .await?;
    assert_illegal(
        host,
        &format!("/v1/runs/{r1}/timeline?limit=1&watermark=0&cursor={old_cursor}"),
        404,
        "BAD_REQUEST",
    )
    .await?;
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_both_page_routes_return_410_with_snapshot_watermark() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let run = start_run(&host, "gen-410").await?;
        let h = host.store().reader()?.max_seq()?;
        let project = get(
            &host,
            &format!("/v1/timeline?run_id={run}&watermark={h}&limit=1"),
        )
        .await?;
        let run_page = get(
            &host,
            &format!("/v1/runs/{run}/timeline?watermark={h}&limit=1"),
        )
        .await?;
        assert_eq!(project.status, 200, "{:?}", project.json());
        assert_eq!(run_page.status, 200, "{:?}", run_page.json());
        let project_cursor = project.json()?["next_cursor"]
            .as_str()
            .ok_or("project cursor")?
            .to_owned();
        let run_cursor = run_page.json()?["next_cursor"]
            .as_str()
            .ok_or("run cursor")?
            .to_owned();
        let rebuilt = host.store().debug_rebuild_ui_index(true).await?;
        assert!(rebuilt.index_ready);
        let max_seq = host.store().reader()?.max_seq()?;
        for path in [
            format!(
                "/v1/timeline?run_id={run}&watermark={h}&limit=1&cursor={}",
                url_encode(&project_cursor)
            ),
            format!(
                "/v1/runs/{run}/timeline?watermark={h}&limit=1&cursor={}",
                url_encode(&run_cursor)
            ),
        ] {
            let reply = get(&host, &path).await?;
            let body = reply.json()?;
            assert_eq!(reply.status, 410, "{path} {body}");
            assert_eq!(body["code"], "CURSOR_EXPIRED");
            assert!(body["message"].is_string());
            assert_eq!(body["snapshot_watermark"], max_seq);
            let mut keys: Vec<_> = body.as_object().ok_or("object")?.keys().cloned().collect();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    "code".to_owned(),
                    "message".to_owned(),
                    "snapshot_watermark".to_owned()
                ],
                "{path} body keys"
            );
        }
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// A release build does not compile the debug-only index rebuild (CR-028 §5.1 seam): the test is listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "generation expiry needs the debug-only index rebuild (CR-028 §5.1); run the debug integration check"]
async fn test_013_02_both_page_routes_return_410_with_snapshot_watermark() -> R {
    Ok(())
}

#[tokio::test]
async fn test_013_02_sse_409_is_real_http() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let reply = http_req(
            &host,
            "GET",
            "/v1/events?after=1",
            &[("Last-Event-ID", "2")],
            None,
        )
        .await?;
        let body = reply.json()?;
        assert_eq!(reply.status, 409, "{body}");
        assert_eq!(body["code"], "CONFLICT");
        assert!(
            body["message"].as_str().unwrap_or("").contains("disagree"),
            "{body}"
        );
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// SSE 410 is not reachable in v1 (no event is deleted): the OpenAPI shape is checked statically, and the product's
/// one 410 body builder (the page routes') is checked against it.
#[test]
fn test_013_02_sse_410_openapi_shape_is_static() -> R {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/openapi.json");
    let spec: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let schema = &spec["paths"]["/v1/events"]["get"]["responses"]["410"]["content"]["application/json"]
        ["schema"];
    let mut required: Vec<String> = schema["required"]
        .as_array()
        .ok_or("required")?
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_owned())
        .collect();
    required.sort();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    let props = schema["properties"].as_object().ok_or("properties")?;
    let mut names: Vec<String> = props.keys().cloned().collect();
    names.sort();
    assert_eq!(names, required, "every property is required");
    assert_eq!(props["code"]["const"], "CURSOR_EXPIRED");
    assert_eq!(props["message"]["type"], "string");
    assert_eq!(props["snapshot_watermark"]["type"], "integer");
    assert_eq!(props["snapshot_watermark"]["minimum"], 0);
    assert!(props.get("details").is_none());
    assert!(props["snapshot_watermark"].get("properties").is_none());

    let body = cursor_expired_body(110, "load the snapshot");
    let mut keys: Vec<String> = body.as_object().ok_or("object")?.keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys, required,
        "the product's 410 body has the required fields only"
    );
    assert_eq!(body["code"], props["code"]["const"]);
    assert!(body["message"].is_string());
    let watermark = body["snapshot_watermark"]
        .as_i64()
        .ok_or("snapshot_watermark is an integer")?;
    assert!(watermark >= props["snapshot_watermark"]["minimum"].as_i64().unwrap_or(0));
    assert_eq!(watermark, 110);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// AC-013-02: H13 over both timeline routes, from a real rebind.

/// A release build does not compile the debug-only fixture seams (CR-028 §5.1): the test is listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the qa attempt needs a task outside a plan from the debug-only fixture seam (CR-028 §5.1); run the debug integration check"]
async fn test_013_02_h13_handoff_membership() -> R {
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_h13_handoff_membership() -> R {
    let project = Project::new()?;
    let index = project.small()?;
    let host = start_host(&project.root()).await?;
    let outcome = h13_body(&host, &index).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// The developer's binding of `run` (agent, epoch, session) as the run's projection shows it, and the team revision.
#[cfg(debug_assertions)]
async fn developer(host: &Host, run: &str) -> R<(String, i64, Option<String>, i64)> {
    let snapshot = get(host, &format!("/v1/runs/{run}")).await?.json()?;
    let member = snapshot["projection"]["team"]
        .as_array()
        .ok_or("team")?
        .iter()
        .find(|m| m["role"] == "developer")
        .cloned()
        .ok_or("no developer")?;
    Ok((
        member["agent"].as_str().ok_or("agent")?.to_owned(),
        member["role_epoch"].as_i64().ok_or("role_epoch")?,
        member["session_id"].as_str().map(str::to_owned),
        snapshot["projection"]["team_revision"]
            .as_i64()
            .unwrap_or(0),
    ))
}

#[cfg(debug_assertions)]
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

/// H13 (CR-028 REQ-013): the developer bound to session S1 at epoch 1, the team changed, the checkpoint hands the role
/// to epoch 2 (h1 = handoff.prepared, no session yet), S2 bound (team.session_bound between), the package delivered to
/// S2 (h2 = handoff.delivered). Every event by its producer.
#[cfg(debug_assertions)]
async fn h13_body(host: &Host, index: &Index) -> R {
    let store = host.store();
    let run = start_run(host, "h13").await?;
    approve(host, &run, "h13-approve", &index.sha256()).await?;
    // A qa attempt of the run, for the "any attempt" filter.
    seed_tasks(host, &run, &[("T-qa", "qa")]).await?;
    store
        .create_attempt(new_attempt("A-qa", "T-qa", None))
        .await?;
    let (agent1, epoch1, none_yet, team_revision) = developer(host, &run).await?;
    assert_eq!((epoch1, none_yet), (1, None));
    let after = store.reader()?.max_seq()?;
    assert!(store.bind_session(grant(&run, &agent1, 1)).await?);
    let s1 = format!("{run}/session/developer/1");
    assert_eq!(developer(host, &run).await?.2.as_deref(), Some(s1.as_str()));
    let agent2 = ["codex", "claude", "pi"]
        .into_iter()
        .find(|a| *a != agent1)
        .ok_or("another agent")?;
    let (status, body) = post_command(
        host,
        &json!({"schema_version": "1.0", "command_id": "cmd-h13-team", "idempotency_key": "h13-team",
            "expected_revision": team_revision, "kind": "ConfigureTeam", "run_id": null,
            "payload": {"bindings": {"developer": {"agent": agent2}}, "apply_at": "checkpoint"}}),
    )
    .await?;
    assert_eq!(status, 202, "{body}");
    assert!(
        store
            .team_checkpoint(&run, std::collections::BTreeSet::<String>::new())
            .await?
    );
    let window = store.reader()?.events_after(after, 50)?;
    let prepared = window
        .iter()
        .find(|e| e.kind == "handoff.prepared")
        .ok_or("no handoff.prepared")?;
    let h1 = prepared.seq;
    // The producer's shape: target epoch on top, the sides as the binding change records them.
    assert_eq!(prepared.payload["role"], "developer");
    assert_eq!(prepared.payload["role_epoch"], 2);
    assert_eq!(prepared.payload["from"]["role_epoch"], 1);
    assert_eq!(prepared.payload["from"]["session_id"], s1.as_str());
    assert_eq!(prepared.payload["to"]["role_epoch"], 2);
    assert!(
        prepared.payload["to"]
            .get("session_id")
            .is_none_or(Value::is_null)
    );
    let before = store.reader()?.max_seq()?;
    assert!(store.bind_session(grant(&run, agent2, 2)).await?);
    let s2 = format!("{run}/session/developer/2");
    let mid = one_event(host, before, "team.session_bound")?;
    assert!(
        store
            .deliver_session_start(&format!("{run}/session-start/developer/2"), &s2)
            .await?
    );
    let h2 = one_event(host, mid, "handoff.delivered")?;
    let delivered = store.reader()?.events_after(mid, 1)?;
    assert_eq!(delivered[0].payload["session_id"], s2.as_str());
    assert_eq!(delivered[0].payload["role_epoch"], 2);
    assert!(
        h1 < mid && mid < h2,
        "the real session bind stays between the handoffs"
    );

    let both = vec![h1, h2];
    let empty: Vec<i64> = Vec::new();
    // The run route, the project route filtered by run, and the project route without run_id (H13's index branches).
    let routes = [
        (format!("/v1/runs/{run}/timeline"), None),
        ("/v1/timeline".to_owned(), Some(run.as_str())),
        ("/v1/timeline".to_owned(), None),
    ];
    for (path, run_filter) in &routes {
        let load = |extra: &[(&str, &str)], level: Option<&str>| {
            let mut parts = vec![
                format!("after_seq={after}"),
                format!("watermark={h2}"),
                "limit=2".to_owned(),
            ];
            if let Some(level) = level {
                parts.push(format!("level={level}"));
            }
            if let Some(r) = run_filter {
                parts.push(format!("run_id={}", url_encode(r)));
            }
            for (k, v) in extra {
                parts.push(format!("{k}={}", url_encode(v)));
            }
            format!("{path}?{}", parts.join("&"))
        };
        let all = pages(host, &load(&[], None)).await?;
        assert_eq!(handoffs(&all), both, "{path} handoff subset in seq order");
        assert!(
            seqs_of(&all).contains(&mid),
            "{path}: the bind between keeps its seq"
        );
        for level in ["iteration", "agent"] {
            assert_eq!(handoffs(&pages(host, &load(&[], Some(level))).await?), both);
        }
        let project_level = pages(host, &load(&[], Some("project"))).await?;
        assert_eq!(handoffs(&project_level), empty, "{path}: P has no handoff");
        assert!(
            project_level
                .iter()
                .any(|item| item["seq"].as_i64() == Some(mid)
                    && item["kind"] == "team.session_bound"),
            "{path}: the bind is a project fact"
        );
        for (extra, want) in [
            (vec![("role", "developer"), ("role_epoch", "1")], vec![h1]),
            (
                vec![("role", "developer"), ("role_epoch", "2")],
                both.clone(),
            ),
            (vec![("role_epoch", "1")], vec![h1]),
            (vec![("role_epoch", "2")], both.clone()),
            (vec![("session_id", s1.as_str())], vec![h1]),
            (vec![("session_id", s2.as_str())], vec![h2]),
            (
                vec![
                    ("role", "developer"),
                    ("role_epoch", "1"),
                    ("session_id", s1.as_str()),
                ],
                vec![h1],
            ),
            (
                vec![
                    ("role", "developer"),
                    ("role_epoch", "2"),
                    ("session_id", s2.as_str()),
                ],
                vec![h2],
            ),
            (vec![("role", "developer")], both.clone()),
        ] {
            for level in ["iteration", "agent"] {
                assert_eq!(
                    handoffs(&pages(host, &load(&extra, Some(level))).await?),
                    want,
                    "{path} {level} {extra:?}"
                );
            }
            assert_eq!(
                handoffs(&pages(host, &load(&extra, Some("project"))).await?),
                empty,
                "{path} project {extra:?}"
            );
        }
        // No splice of one side's epoch with the other's session, no Attempt from a session.
        for extra in [
            vec![
                ("role", "developer"),
                ("role_epoch", "2"),
                ("session_id", s1.as_str()),
            ],
            vec![
                ("role", "developer"),
                ("role_epoch", "1"),
                ("session_id", s2.as_str()),
            ],
            vec![("role", "qa")],
            vec![("role", "qa"), ("role_epoch", "3")],
            vec![("role_epoch", "3")],
            vec![("attempt_id", "A-qa")],
            vec![("role", "qa"), ("role_epoch", "3"), ("attempt_id", "A-qa")],
        ] {
            for level in [None, Some("project"), Some("iteration"), Some("agent")] {
                assert_eq!(
                    handoffs(&pages(host, &load(&extra, level)).await?),
                    empty,
                    "{path} {level:?} {extra:?} must have no handoff"
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// AC-013-03: the four chains, through refs, before and after a new revision.

/// A release build does not compile the debug-only fixture seams (CR-028 §5.1): the test is listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the chains need a task outside a plan and the broken evidence's fault injection from the debug-only fixture seams (CR-028 §5.1); run the debug integration check"]
async fn test_013_03_four_chains_round_trip_labels_before_and_after_revision() -> R {
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_03_four_chains_round_trip_labels_before_and_after_revision() -> R {
    let project = Project::new()?;
    let spec = requirement(
        "902",
        &[
            ("result 1", "br"),
            ("result 2", "or"),
            ("result 3", "cu"),
            ("result 4", "fl"),
        ],
    );
    // Count starts outside the checkout, before even a result-less check can exit. Pass the
    // counter as a positional argument, never interpolate the temporary path into shell code.
    let starts = project.root().with_file_name("check-starts");
    let mut plan = json!({"br": check_passing("TEST-902-01"), "or": check_passing("TEST-902-02"),
        "cu": check_passing("TEST-902-03"), "fl": check_failing("TEST-902-04"),
        "veto": check_vetoing()});
    for check in plan.as_object_mut().ok_or("checks")?.values_mut() {
        let script = check["argv"][2].as_str().ok_or("check script")?;
        check["argv"] = json!([
            "sh",
            "-c",
            format!("printf x >> \"$1\" || exit 97; {script}"),
            "check",
            starts
        ]);
    }
    let index = project.commit(&spec, &plan, "pub fn chains() {}\n")?;
    let host = start_host(&project.root()).await?;
    let outcome = chains_body(&host, &project, &index, &spec).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

/// What a read could have written: evidence rows (by the evidence route), evidence events and the last seq.
#[cfg(debug_assertions)]
async fn written(host: &Host, run: &str) -> R<(usize, usize, i64)> {
    let evidence = pages(host, &format!("/v1/runs/{run}/evidence?limit=1"))
        .await
        .map(|items| items.len());
    let reader = host.store().reader()?;
    let events = reader.events_after(0, 100_000)?;
    Ok((
        evidence.unwrap_or(usize::MAX),
        events
            .iter()
            .filter(|e| e.kind == "evidence.recorded")
            .count(),
        reader.max_seq()?,
    ))
}

/// The evidence route's items of `run` filtered by `query` (`candidate_id=…`, `test_id=…`), as (id, diagnostic).
#[cfg(debug_assertions)]
async fn evidence(host: &Host, run: &str, query: &str) -> R<Vec<(String, String)>> {
    let join = if query.is_empty() { "" } else { "&" };
    let reply = get(
        host,
        &format!("/v1/runs/{run}/evidence?limit=50{join}{query}"),
    )
    .await?;
    assert_eq!(reply.status, 200, "{:?}", reply.json());
    let page = reply.json()?;
    assert!(page["next_cursor"].is_null(), "fixture fits one page");
    Ok(page["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .map(|item| {
            (
                item["evidence_id"].as_str().unwrap_or("").to_owned(),
                item["diagnostic"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect())
}

#[cfg(debug_assertions)]
fn diag<'a>(rows: &'a [(String, String)], id: &str) -> &'a str {
    rows.iter()
        .find(|row| row.0 == id)
        .map(|row| row.1.as_str())
        .unwrap_or("")
}

/// The seq of each evidence's `evidence.recorded` in `timeline`, by the item's evidence ref.
#[cfg(debug_assertions)]
fn recorded_seqs(timeline: &[Value]) -> std::collections::BTreeMap<String, i64> {
    let mut out = std::collections::BTreeMap::new();
    for item in timeline.iter().filter(|i| i["kind"] == "evidence.recorded") {
        for r in item["refs"].as_array().into_iter().flatten() {
            if r["type"] == "evidence"
                && let (Some(id), Some(seq)) = (r["id"].as_str(), item["seq"].as_i64())
            {
                out.insert(id.to_owned(), seq);
            }
        }
    }
    out
}

/// M4T06S2-FIX3-L2: the evidence label follows the caller's `artifact_of`. `labelled_nodes` does
/// not look up the artifact itself.
#[test]
fn low14_l2_evidence_label_follows_the_callers_artifact_of() {
    let export = serde_json::json!({
        "spec_revision": 1,
        "candidate_id": "C",
        "candidates": [{"candidate_id": "C", "state": "FROZEN"}],
        "evidence": [{"evidence_id": "E", "candidate_id": "C", "outcome": "PASS"}],
        "results": [{
            "ac_id": "AC",
            "spec_revision": 1,
            "candidate_id": "C",
            "evidence_id": "E",
            "status": "PASS"
        }],
    });
    let label_of = |artifact_of: &dyn Fn(&str) -> bool| {
        hoh_core::trace::labelled_nodes(&export, |_, _| None, artifact_of)
            .into_iter()
            .find(|n| n.kind == hoh_core::trace::NodeKind::Evidence && n.id == "E")
            .map(|n| n.label)
    };
    assert_eq!(
        label_of(&|_| true),
        Some(hoh_core::trace::TraceLabel::Current)
    );
    assert_eq!(
        label_of(&|_| false),
        Some(hoh_core::trace::TraceLabel::Broken)
    );
}

/// The labels of `trace` with each node's seq from `timeline`'s events.
///
/// M4T06S2-FIX3-L2: `labelled_nodes` does not resolve ArtifactRef. This passes the evidence
/// route's artifact presence in as `artifact_of` (covered: a false predicate labels that evidence
/// broken, see `low14_l2_evidence_label_follows_the_callers_artifact_of`). Not covered:
/// `labelled_nodes` does not query artifacts; a wrong caller predicate changes the label; the
/// export lists no ArtifactRef (ADR-039 decision 2).
#[cfg(debug_assertions)]
fn labels(
    trace: &Value,
    timeline: &[Value],
    artifacts: &std::collections::BTreeMap<String, bool>,
) -> Vec<hoh_core::trace::LabelledNode> {
    let seqs = recorded_seqs(timeline);
    hoh_core::trace::labelled_nodes(
        trace,
        |kind, id| match kind {
            hoh_core::trace::NodeKind::Evidence => seqs.get(id).copied(),
            _ => None,
        },
        |id| artifacts.get(id).copied().unwrap_or(false),
    )
}

/// Whether each evidence of `run` has its ArtifactRef, as its detail (the evidence route) shows it: what the trace
/// export does not list (ADR-039 decision 2) and the trace's evidence labels read from the caller.
#[cfg(debug_assertions)]
async fn artifact_refs(host: &Host, run: &str) -> R<std::collections::BTreeMap<String, bool>> {
    let reply = get(host, &format!("/v1/runs/{run}/evidence?limit=50")).await?;
    assert_eq!(reply.status, 200, "{:?}", reply.json());
    let page = reply.json()?;
    Ok(page["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .filter_map(|item| {
            Some((
                item["evidence_id"].as_str()?.to_owned(),
                !item["artifact"].is_null(),
            ))
        })
        .collect())
}

#[cfg(debug_assertions)]
fn node<'a>(
    nodes: &'a [hoh_core::trace::LabelledNode],
    kind: hoh_core::trace::NodeKind,
    id: &str,
) -> R<&'a hoh_core::trace::LabelledNode> {
    nodes
        .iter()
        .find(|n| n.kind == kind && n.id == id)
        .ok_or_else(|| {
            format!(
                "no {kind:?} {id}: {:?}",
                nodes.iter().map(|n| (&n.id, n.label)).collect::<Vec<_>>()
            )
            .into()
        })
}

/// DC-T06S2b at one watermark: the evidence route lists the export's evidence, and every trace node on an evidence (its
/// evidence node and its result node; each evidence of this fixture has at most one result) carries the route's
/// diagnostic for it, and each evidence is a trace node of its own. The evidence ids in the route's order.
///
/// M4T06S2-FIX3-L3: equality is asserted at the two live watermarks the fixture reads, "before the
/// revision" and "after the revision" (current PASS, current FAIL, INVALID veto, orphan, and the
/// post-revision stale chain). Not asserted: a cursor bound to an older H after the watermark
/// moves (the evidence route's page uses `current_max` when there is no cursor, and getRun's trace
/// export is the current watermark; comparing an old cursor after later commits needs a historical
/// trace export). Not asserted for a REJECTED candidate: this fixture has none.
#[cfg(debug_assertions)]
async fn route_agrees_with_trace(
    host: &Host,
    run: &str,
    trace: &Value,
    nodes: &[hoh_core::trace::LabelledNode],
    at: &str,
) -> R<Vec<String>> {
    use hoh_core::trace::NodeKind;
    let mut seen = std::collections::BTreeSet::new();
    for node in nodes {
        assert!(
            seen.insert((node.kind, &node.id)),
            "{at}: duplicate label for {:?} {}",
            node.kind,
            node.id
        );
    }
    let rows = evidence(host, run, "").await?;
    let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let exported: Vec<&str> = trace["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["evidence_id"].as_str())
        .collect();
    assert_eq!(ids, exported, "{at}: the route lists the trace's evidence");
    let mut differ = Vec::new();
    for (ev, diagnostic) in &rows {
        let on: Vec<&hoh_core::trace::LabelledNode> = nodes
            .iter()
            .filter(|n| {
                (n.kind == NodeKind::Evidence && n.id == *ev)
                    || (n.kind == NodeKind::Result && n.id.ends_with(&format!("/{ev}")))
            })
            .collect();
        assert!(
            on.iter().filter(|n| n.kind == NodeKind::Result).count() <= 1,
            "{at}: {ev} has at most one result"
        );
        for n in on {
            if n.label.as_str() != diagnostic {
                differ.push(format!(
                    "{ev}: the route says {diagnostic}, the trace's {} node {} says {}",
                    n.kind.as_str(),
                    n.id,
                    n.label.as_str()
                ));
            }
        }
    }
    assert_eq!(
        differ,
        Vec::<String>::new(),
        "{at}: the evidence route and the trace label each evidence alike"
    );
    let unlabelled: Vec<&str> = ids
        .iter()
        .filter(|ev| {
            !nodes
                .iter()
                .any(|n| n.kind == NodeKind::Evidence && n.id == **ev)
        })
        .map(String::as_str)
        .collect();
    assert_eq!(
        unlabelled,
        Vec::<&str>::new(),
        "{at}: every evidence is a trace node"
    );
    Ok(ids)
}

/// Each counted AC as (AC, counts in `passing`, its result current), and `passing`.
#[cfg(debug_assertions)]
type ChainCounts = (Vec<(String, Option<bool>, bool)>, i64);

/// DC-T06S2c item 2 at one read: each counted AC of `run`'s acceptance snapshot as (AC, whether it counts in `passing`
/// as the serialised snapshot says, whether its result nodes in `nodes` on the snapshot's candidate under its revision
/// are all labelled current and it has one), and the snapshot's `passing`.
#[cfg(debug_assertions)]
fn chain_counts(host: &Host, run: &str, nodes: &[hoh_core::trace::LabelledNode]) -> R<ChainCounts> {
    use hoh_core::trace::{NodeKind, TraceLabel};
    let view = host.store().reader()?.acceptance(run)?.ok_or("no run")?;
    let view = serde_json::to_value(&view)?;
    let candidate = view["candidate"]["candidate_id"]
        .as_str()
        .unwrap_or_default();
    let revision = view["spec_revision"].as_i64().unwrap_or_default();
    let mut out = Vec::new();
    for ac in view["acs"].as_array().ok_or("acs")? {
        assert_eq!(
            ac["counted"], true,
            "every AC of these fixtures counts: {ac}"
        );
        let id = ac["ac_id"].as_str().unwrap_or_default();
        let prefix = format!("{id}@{revision}/{candidate}/");
        let results: Vec<TraceLabel> = nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Result && n.id.starts_with(&prefix))
            .map(|n| n.label)
            .collect();
        out.push((
            id.to_owned(),
            ac["passing"].as_bool(),
            !results.is_empty() && results.iter().all(|l| *l == TraceLabel::Current),
        ));
    }
    Ok((out, view["passing"].as_i64().ok_or("passing")?))
}

/// DC-T06S2c item 2: an AC counts in `passing` exactly when its result is current (`chain_counts`), and `passing` is
/// their number. The ACs that count.
#[cfg(debug_assertions)]
fn counts_follow_trace(counts: &ChainCounts, at: &str) -> Vec<String> {
    let (acs, passing) = counts;
    let current: Vec<String> = acs.iter().filter(|a| a.2).map(|a| a.0.clone()).collect();
    assert_eq!(
        *passing,
        i64::try_from(current.len()).unwrap_or(-1),
        "{at}: passing is the number of ACs whose result is current: {acs:?}"
    );
    let differ: Vec<&(String, Option<bool>, bool)> =
        acs.iter().filter(|a| a.1 != Some(a.2)).collect();
    assert_eq!(
        differ,
        Vec::<&(String, Option<bool>, bool)>::new(),
        "{at}: an AC counts in passing exactly when its result is current"
    );
    current
}

#[cfg(debug_assertions)]
async fn chains_body(host: &Host, project: &Project, index: &Index, spec: &str) -> R {
    use hoh_core::trace::{NodeKind, TraceLabel};
    let store = host.store();
    let run = start_run(host, "chains").await?;
    approve(host, &run, "chains-approve-1", &index.sha256()).await?;
    seed_tasks(host, &run, &[("T-qa", "qa")]).await?;
    store
        .create_attempt(new_attempt("A-qa", "T-qa", None))
        .await?;

    // orphan: TEST-902-02's PASS on c-old, then a vetoing record (a check that observes nothing) makes c-old INVALID
    // (not STALE), and c-cur is frozen from a later commit.
    let c_old = project.freeze(host, &run).await?;
    let (ev_or, outcome, why) = project.check(host, &c_old, "or", "A-qa").await?;
    assert_eq!(outcome, "PASS", "{why}");
    let (ev_veto, outcome, why) = project.check(host, &c_old, "veto", "A-qa").await?;
    assert_eq!(outcome, "INVALID", "{why}");
    // A second vetoing record whose artifact stays: the evidence of an INVALID candidate, broken by its own facts.
    let (ev_veto2, outcome, why) = project.check(host, &c_old, "veto", "A-qa").await?;
    assert_eq!(outcome, "INVALID", "{why}");
    std::fs::write(
        project.root().join("src/lib.rs"),
        "pub fn chains() -> u8 { 2 }\n",
    )?;
    project.commit_tree("second")?;
    let c_cur = project.freeze(host, &run).await?;
    // current: TEST-902-03's PASS on c-cur. broken: TEST-902-01 has no evidence at all.
    let (ev_cu, outcome, why) = project.check(host, &c_cur, "cu", "A-qa").await?;
    assert_eq!(outcome, "PASS", "{why}");
    // A FAIL on the current candidate: its result is on the chain but never current, never accepted.
    let (ev_fl, outcome, why) = project.check(host, &c_cur, "fl", "A-qa").await?;
    assert_eq!(outcome, "FAIL", "{why}");
    // A broken evidence row: the vetoing record's artifact row lost (fault injection through the Store's debug-only
    // seam; no producer removes an artifact an evidence row names).
    let lost = store.debug_drop_evidence_artifact(&ev_veto).await?;
    assert!(!lost.is_empty(), "the vetoing record named an artifact");
    let gone = get(host, &format!("/v1/artifacts/{}", url_encode(&lost))).await?;
    assert_eq!(
        gone.status, 404,
        "the artifact route agrees the row is gone"
    );

    let h0 = store.reader()?.max_seq()?;
    let starts = project.root().with_file_name("check-starts");
    assert_eq!(std::fs::read(&starts)?, b"xxxxx", "including both vetoes");
    let before_counts = written(host, &run).await?;
    let timeline0 = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h0}&limit=2"),
    )
    .await?;
    let snapshot = get(host, &format!("/v1/runs/{run}")).await?.json()?;
    let acceptance = &snapshot["projection"]["acceptance"];
    assert_eq!(acceptance["candidate_id"], c_cur.as_str());
    assert_eq!(acceptance["spec_revision"], 1);
    assert_eq!(acceptance["total"], 4, "{acceptance}");
    assert_eq!(
        acceptance["passing"], 1,
        "only the current chain passes: the orphan PASS does not count: {acceptance}"
    );
    assert_eq!(
        acceptance["accepted"], 0,
        "c-cur is not ACCEPTED: {acceptance}"
    );
    let trace = snapshot["projection"]["trace"].clone();
    let exported = trace.clone();
    let artifacts0 = artifact_refs(host, &run).await?;
    assert_eq!(
        artifacts0.get(&ev_veto),
        Some(&false),
        "the vetoing record's ArtifactRef is gone"
    );
    assert_eq!(
        artifacts0.values().filter(|resolves| !**resolves).count(),
        1
    );
    let nodes = labels(&trace, &timeline0, &artifacts0);
    assert_eq!(trace, exported, "labelling must not rewrite the export");
    // DC-T06S2b: the evidence route and the trace label every evidence of the fixture alike.
    let listed = route_agrees_with_trace(host, &run, &trace, &nodes, "before the revision").await?;
    // DC-T06S2c item 2: only the current chain's AC counts, and it counts because its result is current.
    let counted = counts_follow_trace(&chain_counts(host, &run, &nodes)?, "before the revision");
    assert_eq!(counted, vec!["AC-902-03".to_owned()]);
    assert_eq!(
        listed,
        vec![
            ev_or.clone(),
            ev_veto.clone(),
            ev_veto2.clone(),
            ev_cu.clone(),
            ev_fl.clone()
        ],
        "every evidence of the fixture, in its recording order"
    );
    let broken = node(&nodes, NodeKind::Test, "TEST-902-01")?;
    assert_eq!((broken.label, broken.seq), (TraceLabel::Broken, None));
    let orphan = node(
        &nodes,
        NodeKind::Result,
        &format!("AC-902-02@1/{c_old}/{ev_or}"),
    )?;
    assert_eq!(orphan.label, TraceLabel::Orphan);
    let current = node(
        &nodes,
        NodeKind::Result,
        &format!("AC-902-03@1/{c_cur}/{ev_cu}"),
    )?;
    assert_eq!(current.label, TraceLabel::Current);
    assert!(current.label.counts_as_accepted());
    let failing = node(
        &nodes,
        NodeKind::Result,
        &format!("AC-902-04@1/{c_cur}/{ev_fl}"),
    )?;
    assert_eq!(
        failing.label,
        TraceLabel::Broken,
        "a FAIL on the current candidate is no complete chain"
    );
    let accepted: Vec<&str> = nodes
        .iter()
        .filter(|n| n.label.counts_as_accepted())
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(
        accepted,
        vec![current.id.as_str(), ev_cu.as_str()],
        "only the current chain counts: its result and its evidence"
    );
    // Each result's seq is its evidence.recorded event's, through the timeline's refs.
    let seqs0 = recorded_seqs(&timeline0);
    assert_eq!(orphan.seq, seqs0.get(&ev_or).copied());
    assert_eq!(current.seq, seqs0.get(&ev_cu).copied());
    assert_eq!(failing.seq, seqs0.get(&ev_fl).copied());
    assert!(orphan.seq.is_some() && current.seq.is_some() && failing.seq.is_some());
    // Through refs to the details: the evidence route by candidate and by TEST, and the artifact.
    let all = evidence(host, &run, "").await?;
    assert_eq!(diag(&all, &ev_or), "orphan");
    assert_eq!(diag(&all, &ev_cu), "current");
    assert_eq!(diag(&all, &ev_veto), "broken", "its artifact is gone");
    assert_eq!(
        diag(&all, &ev_veto2),
        "broken",
        "the evidence of a vetoed (INVALID) candidate is no complete chain"
    );
    assert_eq!(
        diag(&all, &ev_fl),
        "broken",
        "a FAIL on the current candidate is no complete chain"
    );
    let on_old = evidence(host, &run, &format!("candidate_id={}", url_encode(&c_old))).await?;
    assert_eq!(
        on_old.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        vec![ev_or.as_str(), ev_veto.as_str(), ev_veto2.as_str()]
    );
    let by_test = evidence(host, &run, "test_id=TEST-902-03").await?;
    assert_eq!(by_test, vec![(ev_cu.clone(), "current".to_owned())]);
    assert_eq!(
        evidence(host, &run, "test_id=TEST-902-01").await?,
        Vec::new()
    );
    let recorded_cu = timeline0
        .iter()
        .find(|item| item["seq"].as_i64() == current.seq)
        .ok_or("ev-cu's event")?;
    let artifact = recorded_cu["refs"]
        .as_array()
        .ok_or("refs")?
        .iter()
        .find(|r| r["type"] == "artifact")
        .and_then(|r| r["id"].as_str())
        .ok_or("an artifact ref")?;
    let fetched = get(host, &format!("/v1/artifacts/{}", url_encode(artifact))).await?;
    assert_eq!(
        fetched.status,
        200,
        "{}",
        String::from_utf8_lossy(&fetched.body)
    );
    assert_eq!(
        written(host, &run).await?,
        before_counts,
        "the reads wrote nothing"
    );

    assert_eq!(
        std::fs::read(&starts)?,
        b"xxxxx",
        "revision 1 reads ran a check"
    );

    // Revision 2 (only AC-902-03's then changes), proposed and approved through the product.
    let path = project.root().join("docs/spec/spec.md");
    let text = format!("{PREFIX}{spec}").replacen("then: result 3", "then: result X", 1);
    std::fs::write(&path, &text)?;
    let next = specindex::generate_index(&[Source {
        path: "docs/spec/spec.md".into(),
        bytes: text.into_bytes(),
    }])?;
    run_command(
        host,
        &run,
        "chains-revise",
        "ProposeSpecChange",
        json!({"spec_sha256": next.sha256(), "reason": "revise REQ-902"}),
    )
    .await?;
    approve(host, &run, "chains-approve-2", &next.sha256()).await?;
    project.commit_tree("revision 2")?;
    let c_new = project.freeze(host, &run).await?;
    let (ev_cu2, outcome, why) = project.check(host, &c_new, "cu", "A-qa").await?;
    assert_eq!(outcome, "PASS", "{why}");

    let h1 = store.reader()?.max_seq()?;
    assert_eq!(std::fs::read(&starts)?, b"xxxxxx", "one new check");
    let after_counts = written(host, &run).await?;
    // The H0 page is the same page: identity, original seq and refs kept.
    let again = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h0}&limit=2"),
    )
    .await?;
    assert_eq!(again, timeline0, "the H0 page keeps seq, refs and identity");
    // At the new watermark: the same items first, then the revision's events.
    let timeline1 = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h1}&limit=2"),
    )
    .await?;
    assert_eq!(&timeline1[..timeline0.len()], timeline0.as_slice());
    let new_kinds: Vec<&str> = timeline1[timeline0.len()..]
        .iter()
        .filter_map(|i| i["kind"].as_str())
        .collect();
    assert!(new_kinds.contains(&"spec.changed"), "{new_kinds:?}");
    assert!(new_kinds.contains(&"candidate.frozen"), "{new_kinds:?}");
    assert!(new_kinds.contains(&"evidence.recorded"), "{new_kinds:?}");
    let snapshot = get(host, &format!("/v1/runs/{run}")).await?.json()?;
    let acceptance = &snapshot["projection"]["acceptance"];
    assert_eq!(acceptance["candidate_id"], c_new.as_str());
    assert_eq!(acceptance["spec_revision"], 2);
    assert_eq!(
        acceptance["passing"], 1,
        "revision 1's PASSes count no more: {acceptance}"
    );
    assert_eq!(acceptance["accepted"], 0, "{acceptance}");
    let trace2 = snapshot["projection"]["trace"].clone();
    assert_eq!(trace2["spec_revision"], 2);
    let nodes2 = labels(&trace2, &timeline1, &artifact_refs(host, &run).await?);
    let listed2 =
        route_agrees_with_trace(host, &run, &trace2, &nodes2, "after the revision").await?;
    let counted2 = counts_follow_trace(&chain_counts(host, &run, &nodes2)?, "after the revision");
    assert_eq!(counted2, vec!["AC-902-03".to_owned()]);
    assert_eq!(
        listed2,
        vec![
            ev_or.clone(),
            ev_veto.clone(),
            ev_veto2.clone(),
            ev_cu.clone(),
            ev_fl.clone(),
            ev_cu2.clone()
        ],
        "every evidence of the fixture, the revision's included"
    );
    // stale: every node of revision 1, the old orphan included, once (M3 keeps it in both arrays).
    let orphan_ids: Vec<&str> = trace2["orphan"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n["evidence_id"].as_str())
        .collect();
    assert!(
        orphan_ids.contains(&ev_or.as_str()),
        "M3 keeps it orphan: {orphan_ids:?}"
    );
    let old: Vec<_> = nodes2
        .iter()
        .filter(|n| n.kind == NodeKind::Result && n.id.contains("@1/"))
        .collect();
    let mut old_ids: Vec<&str> = old.iter().map(|n| n.id.as_str()).collect();
    old_ids.sort_unstable();
    let mut want_old = vec![
        format!("AC-902-02@1/{c_old}/{ev_or}"),
        format!("AC-902-03@1/{c_cur}/{ev_cu}"),
        format!("AC-902-04@1/{c_cur}/{ev_fl}"),
    ];
    want_old.sort_unstable();
    assert_eq!(old_ids, want_old, "revision 1's result nodes, each once");
    assert!(old.iter().all(|n| n.label == TraceLabel::Stale), "{old:?}");
    assert_eq!(
        nodes2
            .iter()
            .filter(|n| n.id == format!("AC-902-02@1/{c_old}/{ev_or}"))
            .count(),
        1,
        "the old orphan is one stale node, not another orphan or history row"
    );
    let stale_or = node(
        &nodes2,
        NodeKind::Result,
        &format!("AC-902-02@1/{c_old}/{ev_or}"),
    )?;
    assert_eq!(stale_or.seq, orphan.seq, "its original seq");
    assert_eq!(
        node(
            &nodes2,
            NodeKind::Result,
            &format!("AC-902-04@1/{c_cur}/{ev_fl}"),
        )?
        .seq,
        failing.seq,
        "the old FAIL keeps its original seq"
    );
    let current2 = node(
        &nodes2,
        NodeKind::Result,
        &format!("AC-902-03@2/{c_new}/{ev_cu2}"),
    )?;
    assert_eq!(current2.label, TraceLabel::Current);
    assert_eq!(
        current2.seq,
        recorded_seqs(&timeline1).get(&ev_cu2).copied()
    );
    assert_eq!(
        node(&nodes2, NodeKind::Test, "TEST-902-01")?.label,
        TraceLabel::Broken
    );
    let accepted2: Vec<&str> = nodes2
        .iter()
        .filter(|n| n.label.counts_as_accepted())
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(accepted2, vec![current2.id.as_str(), ev_cu2.as_str()]);
    let all2 = evidence(host, &run, "").await?;
    // The vetoing record has no result of any revision and its candidate is INVALID, not STALE: still broken.
    for (ev, want) in [
        (&ev_or, "stale"),
        (&ev_veto, "broken"),
        (&ev_veto2, "broken"),
        (&ev_cu, "stale"),
        (&ev_fl, "stale"),
        (&ev_cu2, "current"),
    ] {
        assert_eq!(diag(&all2, ev), want, "{ev}");
    }
    // A chain with every fact (a revision-1 PASS on c-old, a FAIL record whose ArtifactRef is lost): stale first.
    let all_facts = hoh_core::trace::evidence_facts(&hoh_core::trace::EvidenceChain {
        binding: hoh_core::trace::Binding {
            revision: Some(2),
            candidate_state: Some("INVALID"),
            current: false,
        },
        outcome: "FAIL",
        artifact: false,
        results: &[(1, "PASS")],
    });
    assert!(all_facts.stale() && all_facts.orphan() && all_facts.broken());
    assert_eq!(
        hoh_client::timeline::trace_label(all_facts),
        TraceLabel::Stale
    );
    assert_eq!(
        written(host, &run).await?,
        after_counts,
        "the reads wrote nothing"
    );
    assert_eq!(
        std::fs::read(&starts)?,
        b"xxxxxx",
        "revision 2 reads ran a check"
    );
    Ok(())
}

/// M4T06S2-300 (Codex's round-2 probes; DC-T06S2c items 1 and 2): the current candidate's PASS, whose chain is then
/// broken after the fact: the candidate vetoed INVALID by a real check, or the record's only ArtifactRef lost (the
/// debug-only fault seam; no producer removes one). Its result node is broken like its evidence, never current, and its
/// AC counts in neither `passing` nor `accepted`; each AC counts exactly when its result is current, before and after.
/// The check output is the fixture's; freezing, checking, publishing, invalidation and the reads are the product's.
#[cfg(debug_assertions)]
async fn broken_current_chain(lost_artifact: bool) -> R {
    let project = Project::new()?;
    let index = project.commit(
        &requirement("905", &[("one observable result", "unit")]),
        &json!({"unit": check_passing("TEST-905-01"), "veto": check_vetoing()}),
        "pub fn broken_chain() {}\n",
    )?;
    let host = start_host(&project.root()).await?;
    let outcome = broken_current_chain_body(&host, &project, &index, lost_artifact).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[cfg(debug_assertions)]
async fn broken_current_chain_body(
    host: &Host,
    project: &Project,
    index: &Index,
    lost_artifact: bool,
) -> R {
    use hoh_core::trace::{NodeKind, TraceLabel};
    let run = start_run(host, "broken-chain").await?;
    approve(host, &run, "broken-chain-approve", &index.sha256()).await?;
    seed_tasks(host, &run, &[("T-qa", "qa")]).await?;
    host.store()
        .create_attempt(new_attempt("A-qa", "T-qa", None))
        .await?;
    let candidate = project.freeze(host, &run).await?;
    let (evidence_id, status, why) = project.check(host, &candidate, "unit", "A-qa").await?;
    assert_eq!(status, "PASS", "{why}");
    let result_id = format!("AC-905-01@1/{candidate}/{evidence_id}");
    let run = run.as_str();
    let read = |at: &'static str| async move {
        let snapshot = get(host, &format!("/v1/runs/{run}")).await?.json()?;
        let h = host.store().reader()?.max_seq()?;
        let timeline = pages(
            host,
            &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h}&limit=2"),
        )
        .await?;
        let nodes = labels(
            &snapshot["projection"]["trace"],
            &timeline,
            &artifact_refs(host, run).await?,
        );
        let counts = chain_counts(host, run, &nodes)?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
            at,
            snapshot["projection"]["acceptance"].clone(),
            nodes,
            counts,
        ))
    };
    let before = read("before the break").await?;
    assert_eq!(before.1["passing"], 1, "{}", before.1);
    assert_eq!(
        node(&before.2, NodeKind::Result, &result_id)?.label,
        TraceLabel::Current
    );
    if lost_artifact {
        let artifact = host
            .store()
            .debug_drop_evidence_artifact(&evidence_id)
            .await?;
        let gone = get(host, &format!("/v1/artifacts/{}", url_encode(&artifact))).await?;
        assert_eq!(
            gone.status, 404,
            "the artifact route agrees the row is gone"
        );
    } else {
        let (_, status, why) = project.check(host, &candidate, "veto", "A-qa").await?;
        assert_eq!(status, "INVALID", "{why}");
    }
    let after = read("after the break").await?;
    let rows = evidence(host, run, "").await?;
    assert_eq!(diag(&rows, &evidence_id), "broken");
    assert_eq!(
        node(&after.2, NodeKind::Evidence, &evidence_id)?.label,
        TraceLabel::Broken
    );
    let result = node(&after.2, NodeKind::Result, &result_id)?;
    assert_eq!(
        result.label,
        TraceLabel::Broken,
        "AC-013-03: a result whose only evidence is broken is broken, never current"
    );
    assert!(!result.label.counts_as_accepted());
    assert_eq!(
        (&after.1["passing"], &after.1["accepted"]),
        (&json!(0), &json!(0)),
        "a broken chain counts in neither: {}",
        after.1
    );
    for (at, _, _, counts) in [&before, &after] {
        let counted = counts_follow_trace(counts, at);
        let want: Vec<String> = if *at == "before the break" {
            vec!["AC-905-01".to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(counted, want, "{at}");
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn s2_fix4_a_vetoed_current_candidates_pass_is_broken_and_not_counted() -> R {
    broken_current_chain(false).await
}

#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the qa attempt needs a task outside a plan from the debug-only fixture seam (CR-028 §5.1); run the debug integration check"]
async fn s2_fix4_a_vetoed_current_candidates_pass_is_broken_and_not_counted() -> R {
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn s2_fix4_a_lost_artifacts_current_pass_is_broken_and_not_counted() -> R {
    broken_current_chain(true).await
}

#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the lost artifact needs the debug-only fault seam (CR-028 §5.1); run the debug integration check"]
async fn s2_fix4_a_lost_artifacts_current_pass_is_broken_and_not_counted() -> R {
    Ok(())
}
