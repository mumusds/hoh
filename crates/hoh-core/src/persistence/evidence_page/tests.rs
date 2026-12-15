use super::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

// These tests deliberately seed authoritative rows with SQL. Project those immutable source
// events with the production extractor before measuring a reader; query timing excludes setup.
// This is fixture setup, not evidence of the real Store producer equivalence contract.
fn index_fixture_events(conn: &Connection) -> R {
    let through: i64 = conn.query_row(
        "SELECT indexed_through FROM ui_index_generations WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    let rows = conn
        .prepare("SELECT seq,run_id,kind,payload_json FROM events WHERE seq>?1 ORDER BY seq")?
        .query_map([through], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let tx = conn.unchecked_transaction()?;
    let mut through = through;
    for (seq, run, kind, raw) in rows {
        super::super::ui::index_event(
            &tx,
            1,
            seq,
            run.as_deref(),
            &kind,
            &serde_json::from_str(&raw)?,
        )?;
        through = seq;
    }
    tx.execute(
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
        [through],
    )?;
    tx.commit()?;
    Ok(())
}

#[test]
fn evidence_page_filters_by_candidate_and_test_and_classifies_diagnostics() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha2 = "b".repeat(64);
    let sha_c = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s2','p','{sha2}',2);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s2','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s2','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s2','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s2','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c-old','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','STALE','2026-11-26T00:00:00Z');
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c-cur','r1','{commit}','{commit}','{sha2}','{sha2}','{sha2}','/repo','VERIFYING','2026-11-26T00:00:01Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_c}','.hoh/objects/sha256/cc/{sha_c}',42,'application/json');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-1','c-old','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:00Z');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-2','c-cur','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c-old','ev-1','PASS','ok');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s2','c-cur','ev-2','PASS','ok');"
    ))?;

    // CR-044 removes the mutable candidate-table fallback. Preserve all behavioral assertions
    // with the immutable freeze/round facts that establish the fixture's stated lifecycle.
    for (id, kind, payload) in [
        (
            "c-old/frozen",
            "candidate.frozen",
            json!({"candidate_id":"c-old"}),
        ),
        (
            "c-cur/frozen",
            "candidate.frozen",
            json!({"candidate_id":"c-cur"}),
        ),
        (
            "c-cur/round/1/opened",
            "verification.round_opened",
            json!({"candidate_id":"c-cur","round_id":"c-cur/round/1"}),
        ),
    ] {
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1',?2,?3,'now')",params![id,kind,payload.to_string()])?;
    }

    for id in ["ev-1", "ev-2"] {
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
            params![
                child_id(id, "evidence"),
                json!({"evidence_id":id}).to_string()
            ],
        )?;
    }

    index_fixture_events(&conn)?;
    let p1 = query(&conn, "r1", None, Some("TEST-1"), 1, None).expect("p1");
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.items[0].evidence_id, "ev-1");
    assert_eq!(p1.items[0].diagnostic, "stale");
    assert_eq!(p1.items[0].spec_revision, Some(1));
    assert!(p1.items[0].artifact.is_some());
    let cursor = p1.next_cursor.as_deref().expect("next_cursor");

    index_fixture_events(&conn)?;
    let p2 = query(&conn, "r1", None, Some("TEST-1"), 1, Some(cursor)).expect("p2");
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.items[0].evidence_id, "ev-2");
    assert_eq!(p2.items[0].diagnostic, "current");
    assert_eq!(p2.items[0].spec_revision, Some(2));
    assert!(p2.next_cursor.is_none());

    index_fixture_events(&conn)?;
    let only_cur = query(&conn, "r1", Some("c-cur"), None, 10, None).expect("only_cur");
    assert_eq!(only_cur.items.len(), 1);
    assert_eq!(only_cur.items[0].evidence_id, "ev-2");
    Ok(())
}

#[test]
fn evidence_cursor_bounds_rows_and_diagnostics_to_h() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha2 = "b".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s2','p','{sha2}',2);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s2','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s2','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c1','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','VERIFYING','2026-11-26T00:00:00Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c1\",\"superseded\":[]}}','2026-11-26T00:00:00Z');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','round-1/open','r1','verification.round_opened','{{\"round_id\":\"round-1\",\"candidate_id\":\"c1\"}}','2026-11-26T00:00:00Z');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-1','c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c1','ev-1','PASS','ok');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','ev-1/evidence','r1','evidence.recorded','{{\"evidence_id\":\"ev-1\",\"record_id\":\"ev-1\",\"candidate_id\":\"c1\",\"outcome\":\"PASS\",\"deferred_rows\":false}}','2026-11-26T00:00:01Z');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-2','c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:02Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c1','ev-2','PASS','ok');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','ev-2/evidence','r1','evidence.recorded','{{\"evidence_id\":\"ev-2\",\"record_id\":\"ev-2\",\"candidate_id\":\"c1\",\"outcome\":\"PASS\",\"deferred_rows\":false}}','2026-11-26T00:00:02Z');"
    ))?;

    let h: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    assert_eq!(h, 4);

    index_fixture_events(&conn)?;
    let p1 = query(&conn, "r1", None, Some("TEST-1"), 1, None).expect("p1");
    assert_eq!(p1.watermark, h);
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.items[0].evidence_id, "ev-1");
    assert_eq!(p1.items[0].diagnostic, "current");
    assert_eq!(p1.items[0].candidate_state.as_deref(), Some("VERIFYING"));
    let c_p1 = p1.next_cursor.clone().expect("p1 next_cursor");

    index_fixture_events(&conn)?;
    let p2 = query(&conn, "r1", None, Some("TEST-1"), 1, Some(&c_p1)).expect("p2");
    assert_eq!(p2.watermark, h);
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.items[0].evidence_id, "ev-2");
    assert_eq!(p2.items[0].diagnostic, "current");
    assert_eq!(p2.items[0].candidate_state.as_deref(), Some("VERIFYING"));
    assert!(p2.next_cursor.is_none());

    // Commit newer evidence ev-3, supersede c1 with c2, and advance spec to s2 AFTER H=4.
    conn.execute_batch(&format!(
        "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-3','c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:03Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c1','ev-3','PASS','ok');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','ev-3/evidence','r1','evidence.recorded','{{\"evidence_id\":\"ev-3\",\"record_id\":\"ev-3\",\"candidate_id\":\"c1\",\"outcome\":\"PASS\",\"deferred_rows\":false}}','2026-11-26T00:00:03Z');
         UPDATE candidates SET state = 'STALE' WHERE candidate_id = 'c1';
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c2','r1','{commit}','{commit}','{sha2}','{sha2}','{sha2}','/repo','FROZEN','2026-11-26T00:00:04Z');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c2/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c2\",\"superseded\":[\"c1\"]}}','2026-11-26T00:00:04Z');
         UPDATE runs SET spec_id = 's2' WHERE run_id = 'r1';
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','spec/s2','r1','spec.changed','{{\"run_id\":\"r1\",\"spec_id\":\"s2\",\"spec_revision\":2,\"spec_sha256\":\"{sha2}\",\"from\":1}}','2026-11-26T00:00:05Z');"
    ))?;

    // Replaying the old cursor at H=4 must return the exact same final page (no ev-3, no drift).
    index_fixture_events(&conn)?;
    let p2_replay = query(&conn, "r1", None, Some("TEST-1"), 1, Some(&c_p1)).expect("p2_replay");
    assert_eq!(
        p2_replay, p2,
        "replaying old evidence cursor after newer commits must not drift rows, diagnostics, or next_cursor"
    );

    // Fresh query at the new watermark sees all 3 rows as stale under s2/c2.
    let h_new: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    index_fixture_events(&conn)?;
    let fresh = query(&conn, "r1", None, Some("TEST-1"), 10, None).expect("fresh");
    assert_eq!(fresh.watermark, h_new);
    let fresh_ids: Vec<&str> = fresh.items.iter().map(|i| i.evidence_id.as_str()).collect();
    assert_eq!(fresh_ids, vec!["ev-1", "ev-2", "ev-3"]);
    assert!(fresh.items.iter().all(|i| i.diagnostic == "stale"));
    assert!(fresh.next_cursor.is_none());
    Ok(())
}

#[test]
fn evidence_page_rejected_candidate_stays_rejected_after_late_invalid_evidence_at_h() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c1','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','FROZEN','2026-11-26T00:00:00Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c1\",\"superseded\":[]}}','2026-11-26T00:00:00Z');
         UPDATE candidates SET state = 'VERIFYING' WHERE candidate_id = 'c1' AND state = 'FROZEN';
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/round/1/opened','r1','verification.round_opened','{{\"round_id\":\"c1/round/1\",\"candidate_id\":\"c1\"}}','2026-11-26T00:00:01Z');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-1','c1','a1','art-1','unit','check','FAIL','product','2026-11-26T00:00:02Z');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','ev-1/evidence','r1','evidence.recorded','{{\"evidence_id\":\"ev-1\",\"record_id\":\"ev-1\",\"candidate_id\":\"c1\",\"outcome\":\"FAIL\",\"deferred_rows\":false}}','2026-11-26T00:00:02Z');
         UPDATE candidates SET state = 'REJECTED' WHERE candidate_id = 'c1' AND state = 'VERIFYING';
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/rejected','r1','candidate.rejected','{{\"candidate_id\":\"c1\",\"round_id\":\"c1/round/1\"}}','2026-11-26T00:00:03Z');
         -- Late INVALID evidence arrives after REJECTED: production guard excludes REJECTED, so candidate stays REJECTED.
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('ev-2','c1','a1','art-1','unit','check','INVALID','product','2026-11-26T00:00:04Z');
         UPDATE candidates SET state = 'INVALID' WHERE candidate_id = 'c1' AND state IN ('FROZEN','VERIFYING','ACCEPTED','STALE');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','ev-2/evidence','r1','evidence.recorded','{{\"evidence_id\":\"ev-2\",\"record_id\":\"ev-2\",\"candidate_id\":\"c1\",\"outcome\":\"INVALID\",\"deferred_rows\":false}}','2026-11-26T00:00:04Z');"
    ))?;

    let h: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    index_fixture_events(&conn)?;
    let p1 = query(&conn, "r1", None, None, 1, None).expect("p1");
    assert_eq!(p1.items[0].candidate_state.as_deref(), Some("REJECTED"));
    let c1 = p1.next_cursor.clone().expect("c1");
    index_fixture_events(&conn)?;
    let p2_before = query(&conn, "r1", None, None, 1, Some(&c1)).expect("p2_before");
    assert_eq!(p2_before.items[0].evidence_id, "ev-2");
    assert_eq!(
        p2_before.items[0].candidate_state.as_deref(),
        Some("REJECTED")
    );

    // Commit an unrelated event after H so watermark < current_max triggers historical reconstruction.
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','ctrl/after','r1','run.control','{\"note\":\"after\"}','2026-11-26T00:00:05Z')",
        [],
    )?;
    index_fixture_events(&conn)?;
    let p2_after = query(&conn, "r1", None, None, 1, Some(&c1)).expect("p2_after");
    assert_eq!(
        p2_after, p2_before,
        "M4T03S5-302: fixed-H evidence page must keep REJECTED (never flip to INVALID) after unrelated commit at seq > H={h}"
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

fn seed_evidence_scale(
    n_events: usize,
    scenario: &str,
) -> R<(Connection, Option<String>, Option<String>)> {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch("BEGIN")?;
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-2','REQ-1','s1','{{\"test_id\":\"TEST-2\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c1','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','VERIFYING','2026-11-26T00:00:00Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c1\",\"superseded\":[]}}','2026-11-26T00:00:00Z');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/round/1/opened','r1','verification.round_opened','{{\"round_id\":\"c1/round/1\",\"candidate_id\":\"c1\"}}','2026-11-26T00:00:00Z');"
    ))?;

    let mut test_filter: Option<String> = None;
    let mut cursor_at_h: Option<String> = None;

    match scenario {
        "filler_events_dense" => {
            for i in 0..n_events {
                conn.execute(
                    "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                     VALUES('p',?1,'r1','run.control','{\"note\":\"fill\"}','2026-11-26T00:00:00Z')",
                    params![format!("fill/{i:06}")],
                )?;
            }
            for i in 0..5 {
                let ev = format!("ev-{i:04}");
                conn.execute(
                    "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
                     VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z')",
                    params![&ev],
                )?;
                conn.execute(
                    "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c1',?1,'PASS','ok')",
                    params![&ev],
                )?;
                conn.execute(
                    "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                     VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
                    params![
                        crate::ids::child_id(&ev, "evidence"),
                        format!(r#"{{"evidence_id":"{ev}","record_id":"{ev}","candidate_id":"c1","outcome":"PASS","deferred_rows":false}}"#)
                    ],
                )?;
            }
        }
        "historical_h_replay" => {
            let mut h_snap = 0i64;
            for i in 0..n_events {
                let ev = format!("ev-{i:06}");
                conn.execute(
                    "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
                     VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z')",
                    params![&ev],
                )?;
                conn.execute(
                    "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                     VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
                    params![
                        crate::ids::child_id(&ev, "evidence"),
                        format!(r#"{{"evidence_id":"{ev}","record_id":"{ev}","candidate_id":"c1","outcome":"PASS","deferred_rows":false}}"#)
                    ],
                )?;
                h_snap = conn.last_insert_rowid();
            }
            conn.execute(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p','after/h','r1','run.control','{\"note\":\"after\"}','2026-11-26T00:00:02Z')",
                [],
            )?;
            let digest = query_digest(&json!({"candidate_id": null, "test_id": null, "limit": 1}));
            cursor_at_h = Some(
                Cursor {
                    route: ROUTE.to_owned(),
                    run: Some("r1".to_owned()),
                    query_digest: digest,
                    h: h_snap,
                    generation: 1,
                    position: "1".to_owned(),
                }
                .encode(),
            );
        }
        "no_match_test_id" => {
            test_filter = Some("TEST-MISSING".to_owned());
            for i in 0..n_events {
                let ev = format!("ev-{i:06}");
                conn.execute(
                    "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
                     VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z')",
                    params![&ev],
                )?;
                conn.execute(
                    "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES('AC-1','s1','c1',?1,'PASS','ok')",
                    params![&ev],
                )?;
                conn.execute(
                    "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                     VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
                    params![
                        crate::ids::child_id(&ev, "evidence"),
                        format!(r#"{{"evidence_id":"{ev}","record_id":"{ev}","candidate_id":"c1","outcome":"PASS","deferred_rows":false}}"#)
                    ],
                )?;
            }
        }
        "sparse_test_id" => {
            test_filter = Some("TEST-2".to_owned());
            for i in 0..n_events {
                let ev = format!("ev-{i:06}");
                conn.execute(
                    "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
                     VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z')",
                    params![&ev],
                )?;
                let ac = if i + 1 == n_events { "AC-2" } else { "AC-1" };
                conn.execute(
                    "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES(?1,'s1','c1',?2,'PASS','ok')",
                    params![ac, &ev],
                )?;
                conn.execute(
                    "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                     VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
                    params![
                        crate::ids::child_id(&ev, "evidence"),
                        format!(r#"{{"evidence_id":"{ev}","record_id":"{ev}","candidate_id":"c1","outcome":"PASS","deferred_rows":false}}"#)
                    ],
                )?;
            }
        }
        _ => unreachable!(),
    }
    conn.execute_batch("COMMIT")?;
    index_fixture_events(&conn)?;
    Ok((conn, test_filter, cursor_at_h))
}

#[test]
fn evidence_page_measured_vm_step_budget_bounded_at_16n() -> R {
    const N: usize = 1_000;
    const N16: usize = 16 * N;
    for scenario in [
        "filler_events_dense",
        "historical_h_replay",
        "no_match_test_id",
        "sparse_test_id",
    ] {
        let (conn_n, test_n, cur_n) = seed_evidence_scale(N, scenario)?;
        let (conn_16n, test_16n, cur_16n) = seed_evidence_scale(N16, scenario)?;
        let (_p_n, stats_n) =
            query_with_stats(&conn_n, "r1", None, test_n.as_deref(), 1, cur_n.as_deref())
                .expect("N");
        let (_p_16n, stats_16n) = query_with_stats(
            &conn_16n,
            "r1",
            None,
            test_16n.as_deref(),
            1,
            cur_16n.as_deref(),
        )
        .expect("16N");
        assert_bounded_16n(&format!("evidence/{scenario}"), stats_n, stats_16n);
    }
    Ok(())
}

#[test]
fn evidence_page_candidate_state_replay_matches_production_transitions() -> R {
    // DC-M4T03S5a Rule 4 / M4T03S5-302: verify shared transition rule `apply_transition` matches
    // the production SQL UPDATE guards at every single watermark H = 1..=max_seq across 3 paths:
    //   c1: FROZEN -> VERIFYING -> REJECTED -> late INVALID evidence (MUST stay REJECTED)
    //   c2: FROZEN -> VERIFYING -> ACCEPTED -> STALE (superseded by c3) -> INVALID evidence (-> INVALID)
    //   c3: FROZEN -> VERIFYING -> INVALID evidence (-> INVALID) -> late candidate.rejected (MUST stay INVALID)
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');"
    ))?;

    let mut expected_at_seq: Vec<(i64, String, String)> = Vec::new();
    let record_live = |conn: &Connection, cid: &str, out: &mut Vec<(i64, String, String)>| -> R {
        let seq: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        let state: String = conn.query_row(
            "SELECT state FROM candidates WHERE candidate_id = ?1",
            params![cid],
            |r| r.get(0),
        )?;
        out.push((seq, cid.to_owned(), state));
        Ok(())
    };

    // Helper running exact production SQL guards:
    // c1: FROZEN -> VERIFYING -> REJECTED -> late INVALID evidence
    conn.execute(
        "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) \
         VALUES('c1','r1',?1,?1,?2,?2,?2,'/repo','FROZEN','2026-11-26T00:00:00Z')",
        params![commit, sha1],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c1/frozen','r1','candidate.frozen','{\"candidate_id\":\"c1\",\"superseded\":[]}','2026-11-26T00:00:00Z')",
        [],
    )?;
    record_live(&conn, "c1", &mut expected_at_seq)?;

    conn.execute(
        "UPDATE candidates SET state = 'VERIFYING' WHERE candidate_id = 'c1' AND state = 'FROZEN'",
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c1/round/1/opened','r1','verification.round_opened','{\"round_id\":\"c1/round/1\",\"candidate_id\":\"c1\"}','2026-11-26T00:00:01Z')",
        [],
    )?;
    record_live(&conn, "c1", &mut expected_at_seq)?;

    conn.execute(
        "UPDATE candidates SET state = 'REJECTED' WHERE candidate_id = 'c1' AND state = 'VERIFYING'",
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c1/rejected','r1','candidate.rejected','{\"candidate_id\":\"c1\",\"round_id\":\"c1/round/1\"}','2026-11-26T00:00:02Z')",
        [],
    )?;
    record_live(&conn, "c1", &mut expected_at_seq)?;

    conn.execute(
        "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
         VALUES('ev-c1-inv','c1','a1','art-1','unit','check','INVALID','product','2026-11-26T00:00:03Z')",
        [],
    )?;
    conn.execute(
        &format!(
            "UPDATE candidates SET state = 'INVALID' WHERE candidate_id = 'c1' AND state IN {}",
            super::super::candidates::INVALIDATABLE_SQL
        ),
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','ev-c1-inv/evidence','r1','evidence.recorded','{\"evidence_id\":\"ev-c1-inv\",\"candidate_id\":\"c1\",\"outcome\":\"INVALID\",\"deferred_rows\":false}','2026-11-26T00:00:03Z')",
        [],
    )?;
    record_live(&conn, "c1", &mut expected_at_seq)?;
    assert_eq!(expected_at_seq.last().expect("c1").2, "REJECTED");

    // c2: FROZEN -> VERIFYING -> ACCEPTED -> STALE (superseded by c3) -> INVALID
    conn.execute(
        &format!(
            "UPDATE candidates SET state = 'STALE' WHERE run_id = 'r1' AND state IN {}",
            super::super::candidates::CURRENT
        ),
        [],
    )?;
    conn.execute(
        "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) \
         VALUES('c2','r1',?1,?1,?2,?2,?2,'/repo','FROZEN','2026-11-26T00:00:04Z')",
        params![commit, sha1],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c2/frozen','r1','candidate.frozen','{\"candidate_id\":\"c2\",\"superseded\":[]}','2026-11-26T00:00:04Z')",
        [],
    )?;
    record_live(&conn, "c2", &mut expected_at_seq)?;

    conn.execute(
        "UPDATE candidates SET state = 'VERIFYING' WHERE candidate_id = 'c2' AND state = 'FROZEN'",
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c2/round/1/opened','r1','verification.round_opened','{\"round_id\":\"c2/round/1\",\"candidate_id\":\"c2\"}','2026-11-26T00:00:05Z')",
        [],
    )?;
    record_live(&conn, "c2", &mut expected_at_seq)?;

    conn.execute(
        "UPDATE candidates SET state = 'ACCEPTED' WHERE candidate_id = 'c2' AND state = 'VERIFYING'",
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c2/accepted','r1','candidate.accepted','{\"candidate_id\":\"c2\"}','2026-11-26T00:00:06Z')",
        [],
    )?;
    record_live(&conn, "c2", &mut expected_at_seq)?;

    // c3 freezes and supersedes c2 -> c2 becomes STALE
    conn.execute(
        &format!(
            "UPDATE candidates SET state = 'STALE' WHERE run_id = 'r1' AND state IN {}",
            super::super::candidates::CURRENT
        ),
        [],
    )?;
    conn.execute(
        "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) \
         VALUES('c3','r1',?1,?1,?2,?2,?2,'/repo','FROZEN','2026-11-26T00:00:07Z')",
        params![commit, sha1],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c3/frozen','r1','candidate.frozen','{\"candidate_id\":\"c3\",\"superseded\":[\"c2\"]}','2026-11-26T00:00:07Z')",
        [],
    )?;
    record_live(&conn, "c2", &mut expected_at_seq)?;
    assert_eq!(expected_at_seq.last().expect("c2 stale").2, "STALE");
    record_live(&conn, "c3", &mut expected_at_seq)?;

    // c2 receives INVALID evidence while STALE -> becomes INVALID
    conn.execute(
        "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
         VALUES('ev-c2-inv','c2','a1','art-1','unit','check','INVALID','product','2026-11-26T00:00:08Z')",
        [],
    )?;
    conn.execute(
        &format!(
            "UPDATE candidates SET state = 'INVALID' WHERE candidate_id = 'c2' AND state IN {}",
            super::super::candidates::INVALIDATABLE_SQL
        ),
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','ev-c2-inv/evidence','r1','evidence.recorded','{\"evidence_id\":\"ev-c2-inv\",\"candidate_id\":\"c2\",\"outcome\":\"INVALID\",\"deferred_rows\":false}','2026-11-26T00:00:08Z')",
        [],
    )?;
    record_live(&conn, "c2", &mut expected_at_seq)?;
    assert_eq!(expected_at_seq.last().expect("c2 invalid").2, "INVALID");

    // c3: VERIFYING -> INVALID -> late rejected (stays INVALID)
    conn.execute(
        "UPDATE candidates SET state = 'VERIFYING' WHERE candidate_id = 'c3' AND state = 'FROZEN'",
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','c3/round/1/opened','r1','verification.round_opened','{\"round_id\":\"c3/round/1\",\"candidate_id\":\"c3\"}','2026-11-26T00:00:09Z')",
        [],
    )?;
    record_live(&conn, "c3", &mut expected_at_seq)?;

    conn.execute(
        "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
         VALUES('ev-c3-inv','c3','a1','art-1','unit','check','INVALID','product','2026-11-26T00:00:10Z')",
        [],
    )?;
    conn.execute(
        &format!(
            "UPDATE candidates SET state = 'INVALID' WHERE candidate_id = 'c3' AND state IN {}",
            super::super::candidates::INVALIDATABLE_SQL
        ),
        [],
    )?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
         VALUES('p','ev-c3-inv/evidence','r1','evidence.recorded','{\"evidence_id\":\"ev-c3-inv\",\"candidate_id\":\"c3\",\"outcome\":\"INVALID\",\"deferred_rows\":false}','2026-11-26T00:00:10Z')",
        [],
    )?;
    record_live(&conn, "c3", &mut expected_at_seq)?;
    assert_eq!(expected_at_seq.last().expect("c3 invalid").2, "INVALID");

    // Replay every recorded (seq, cid) after all transitions have committed, and verify
    // `reconstruct_candidate_state_at_h` reproduces the exact production state at every single H!
    index_fixture_events(&conn)?;
    for (h, cid, expected) in expected_at_seq {
        let live_state: String = conn.query_row(
            "SELECT state FROM candidates WHERE candidate_id = ?1",
            params![&cid],
            |r| r.get(0),
        )?;
        let mut cache = HashMap::new();
        let mut stats = QueryStats::default();
        let got =
            reconstruct_candidate_state_at_h(&conn, "r1", &cid, h, 1, &mut cache, &mut stats)?;
        assert_eq!(
            got.as_deref(),
            Some(expected.as_str()),
            "replay mismatch for {cid} at H={h} (live={live_state})"
        );
        assert_eq!(stats.fullscan_steps, 0);
    }

    // Direct unit check on apply_transition guard for REJECTED + InvalidEvidence:
    assert_eq!(
        super::super::candidates::apply_transition(
            Some("REJECTED"),
            super::super::candidates::CandidateTransition::InvalidEvidence,
        ),
        Some("REJECTED")
    );
    assert_eq!(
        super::super::candidates::apply_transition(
            Some("INVALID"),
            super::super::candidates::CandidateTransition::Rejected,
        ),
        Some("INVALID")
    );
    Ok(())
}

#[test]
fn evidence_page_window_continuation_across_boundaries_has_no_skips_or_repeats() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    conn.execute_batch("BEGIN")?;
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-2','REQ-1','s1','{{\"test_id\":\"TEST-2\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c1','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','VERIFYING','2026-11-26T00:00:00Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c1\",\"superseded\":[]}}','2026-11-26T00:00:00Z');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c1/round/1/opened','r1','verification.round_opened','{{\"round_id\":\"c1/round/1\",\"candidate_id\":\"c1\"}}','2026-11-26T00:00:00Z');"
    ))?;

    let target_indices: std::collections::BTreeSet<usize> = [
        EVIDENCE_WINDOW_ENTRIES + 16,
        EVIDENCE_WINDOW_ENTRIES + 17,
        2 * EVIDENCE_WINDOW_ENTRIES - 1,
        2 * EVIDENCE_WINDOW_ENTRIES,
        2 * EVIDENCE_WINDOW_ENTRIES + 1,
        1299,
    ]
    .into_iter()
    .collect();
    let mut expected_ids = Vec::new();
    for i in 0..1300usize {
        let ev = format!("ev-{i:04}");
        let ac = if target_indices.contains(&i) {
            expected_ids.push(ev.clone());
            "AC-2"
        } else {
            "AC-1"
        };
        conn.execute(
            "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
             VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-26T00:00:01Z')",
            params![&ev],
        )?;
        conn.execute(
            "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES(?1,'s1','c1',?2,'PASS','ok')",
            params![ac, &ev],
        )?;
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-26T00:00:01Z')",
            params![
                crate::ids::child_id(&ev, "evidence"),
                format!(r#"{{"evidence_id":"{ev}","record_id":"{ev}","candidate_id":"c1","outcome":"PASS","deferred_rows":false}}"#)
            ],
        )?;
    }
    conn.execute_batch("COMMIT")?;

    index_fixture_events(&conn)?;
    for limit in [1usize, 2, 5] {
        let mut found = Vec::new();
        let mut cursor: Option<String> = None;
        let mut saw_empty_continuation = false;
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(pages <= 20, "limit={limit}: cursor loop stalled");
            let (page, stats) =
                query_with_stats(&conn, "r1", None, Some("TEST-2"), limit, cursor.as_deref())
                    .expect("page");
            assert_eq!(stats.fullscan_steps, 0);
            assert!(page.items.len() <= limit);
            if page.items.is_empty() && page.next_cursor.is_some() {
                saw_empty_continuation = true;
            }
            for item in page.items {
                found.push(item.evidence_id);
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(
            found, expected_ids,
            "limit={limit}: window-end continuation must neither skip nor repeat evidence rows"
        );
        assert!(
            saw_empty_continuation,
            "limit={limit}: expected empty page with non-null next_cursor across 512-entry prefix"
        );
    }
    Ok(())
}

#[test]
fn s5_fix3_503_last_page_stable_after_future_evidence_windows() -> R {
    let (conn, _, _) = seed_evidence_scale(1000, "filler_events_dense")?;
    index_fixture_events(&conn)?;
    let first = query(&conn, "r1", None, None, 1, None).expect("first");
    let mut cursor = first.next_cursor.expect("cursor");
    let before = loop {
        index_fixture_events(&conn)?;
        let p = query(&conn, "r1", None, None, 1, Some(&cursor)).expect("next");
        if let Some(next) = p.next_cursor {
            cursor = next;
        } else {
            break p;
        }
    };
    assert!(!before.items.is_empty());
    for i in 0..2048 {
        let id = format!("future-{i}");
        conn.execute("INSERT INTO evidence VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','2026-11-28T00:00:00Z')",params![id])?;
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1','evidence.recorded',?2,'2026-11-28T00:00:00Z')",params![child_id(&id,"evidence"),json!({"evidence_id":id,"outcome":"PASS"}).to_string()])?;
    }
    index_fixture_events(&conn)?;
    let after = query(&conn, "r1", None, None, 1, Some(&cursor)).expect("replay");
    assert_eq!(
        after, before,
        "M4T03S5-503: a fixed-H final cursor stays final after several future windows"
    );
    Ok(())
}

#[test]
fn s5_fix3_504_production_candidate_writers_share_transition_rule() {
    // Structural part of DC rule 6: a hand-copied SQL guard is not a shared transition rule.
    for (name, source) in [
        ("evidence", include_str!("../evidence.rs")),
        ("results", include_str!("../results.rs")),
        ("join", include_str!("../join.rs")),
        ("closing", include_str!("../closing.rs")),
        ("recovery", include_str!("../recovery.rs")),
    ] {
        assert!(
            source.contains("candidates::transition("),
            "M4T03S5-504: {name} does not call the shared candidate transition writer"
        );
    }
}

#[tokio::test]
async fn s5_fix3_504_replay_observes_real_store_candidate_transitions() -> R {
    use crate::persistence::{
        completion::tests as completion, issues::tests as issues, join::tests as join,
    };
    use crate::verification::Status;

    for pass in [true, false] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-s5-fix3-replay-")
            .tempdir()?;
        let (store, path) = completion::open(dir.path())?;
        let conn = Connection::open(&path)?;
        let freeze = completion::freeze_of('b');
        let candidate = freeze.sealed.candidate_id.clone();
        let mut snapshots = Vec::new();
        let observe = |snapshots: &mut Vec<(i64, String)>| -> R<String> {
            let h = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
            let state: String = conn.query_row(
                "SELECT state FROM candidates WHERE candidate_id=?1",
                params![candidate],
                |r| r.get(0),
            )?;
            snapshots.push((h, state.clone()));
            Ok(state)
        };
        store.freeze_candidate(freeze).await?;
        assert_eq!(observe(&mut snapshots)?, "FROZEN");
        assert_eq!(issues::freeze_d(&store, &path, 0, 'b').await?, candidate);
        assert_eq!(observe(&mut snapshots)?, "VERIFYING");
        join::start_all(&store, &path).await?;
        let round = child_id(&candidate, "round/1");
        let (qa, reviewer) = join::attempts_of(&path, &round)?;
        let mut record =
            crate::persistence::evidence::tests::recording("replay-evidence", &candidate, &qa);
        record.rows[0].ac_id = "AC-1-01".to_owned();
        if !pass {
            record.outcome.status = Status::Fail;
            record.record.exit_code = 1;
            record.observations[0]["status"] = json!("FAIL");
            record.rows[0].status = "FAIL";
            record.rows[0].reason = "TEST-001-01 case: FAIL".to_owned();
            record.rows[0].failing = vec!["case".to_owned()];
        }
        store.record_evidence(record).await?;
        assert_eq!(observe(&mut snapshots)?, "VERIFYING");
        issues::settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
        issues::settle(&store, &path, &reviewer, ("reviewer", "PASS"), &[], &[]).await?;
        issues::reconcile(&store).await?;
        assert_eq!(
            observe(&mut snapshots)?,
            if pass { "ACCEPTED" } else { "REJECTED" }
        );
        if pass {
            store.freeze_candidate(completion::freeze_of('c')).await?;
            assert_eq!(observe(&mut snapshots)?, "STALE");
        }
        let mut late =
            crate::persistence::evidence::tests::recording("replay-invalid", &candidate, &qa);
        late.outcome.status = Status::Invalid;
        late.rows.clear();
        late.source = crate::persistence::RecordingSource::Recovery;
        store.record_evidence(late).await?;
        assert_eq!(
            observe(&mut snapshots)?,
            if pass { "INVALID" } else { "REJECTED" }
        );
        for (h, expected) in snapshots {
            let state = reconstruct_candidate_state_at_h(
                &conn,
                "R",
                &candidate,
                h,
                1,
                &mut HashMap::new(),
                &mut QueryStats::default(),
            )?;
            assert_eq!(
                state.as_deref(),
                Some(expected.as_str()),
                "Store replay pass={pass}, H={h}"
            );
        }
        drop(conn);
        drop(store);
    }
    Ok(())
}

#[test]
fn s5_fix3_601_evidence_budget_deep_cursor_and_limit_500_every_scenario() -> R {
    for scenario in [
        "filler_events_dense",
        "historical_h_replay",
        "no_match_test_id",
        "sparse_test_id",
    ] {
        let mut sizes = Vec::new();
        for n in [1_000, 16_000] {
            let (conn, test_filter, old_cursor) = seed_evidence_scale(n, scenario)?;
            let h: i64 = match old_cursor {
                Some(ref c) => Cursor::decode(c).expect("cursor").h,
                None => conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?,
            };
            let rows: i64 = conn.query_row("SELECT count(*) FROM evidence", [], |r| r.get(0))?;
            let mut measured = Vec::new();
            for limit in [1, 500] {
                for deep in [false, true] {
                    let after = if deep { (rows - 500).max(rows / 2) } else { 0 };
                    let cursor = Cursor {
                        route: ROUTE.into(),
                        run: Some("r1".into()),
                        query_digest: query_digest(
                            &json!({"candidate_id":null,"test_id":test_filter,"limit":limit}),
                        ),
                        h,
                        generation: 1,
                        position: after.to_string(),
                    }
                    .encode();
                    let (_, stats) = query_with_stats(
                        &conn,
                        "r1",
                        None,
                        test_filter.as_deref(),
                        limit,
                        Some(&cursor),
                    )
                    .expect("page");
                    measured.push(stats);
                }
            }
            sizes.push(measured);
        }
        for (case, (small, big)) in sizes[0].iter().zip(&sizes[1]).enumerate() {
            assert_bounded_16n(&format!("evidence/{scenario}/case-{case}"), *small, *big);
        }
    }
    Ok(())
}

#[test]
fn cr044_502_invalid_history_ignores_mutable_candidate_state() -> R {
    let (conn, _, _) = seed_evidence_scale(1, "filler_events_dense")?;
    conn.execute_batch("INSERT INTO evidence VALUES('inv','c1','a1','art-1','unit','check','INVALID','product','now');
      INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
        VALUES('p','inv/evidence','r1','evidence.recorded','{\"evidence_id\":\"inv\",\"candidate_id\":\"c1\",\"outcome\":\"INVALID\"}','now');")?;
    let h = conn.last_insert_rowid();
    let mut stats = QueryStats::default();
    assert_eq!(
        reconstruct_candidate_state_at_h(&conn, "r1", "c1", h, 1, &mut HashMap::new(), &mut stats)?
            .as_deref(),
        Some("INVALID")
    );
    index_fixture_events(&conn)?;
    let at_h = query(&conn, "r1", None, None, 500, None).expect("current page");
    assert!(
        at_h.items
            .iter()
            .all(|e| e.candidate_state.as_deref() == Some("INVALID"))
    );
    conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','later','r1','run.control','{}','now')", [])?;
    let cursor = Cursor {
        route: ROUTE.into(),
        run: Some("r1".into()),
        query_digest: query_digest(&json!({"candidate_id":null,"test_id":null,"limit":500})),
        h,
        generation: 1,
        position: "0".into(),
    }
    .encode();
    assert_eq!(
        at_h,
        query(&conn, "r1", None, None, 500, Some(&cursor)).expect("historical page")
    );
    Ok(())
}

#[test]
fn cr044_current_candidate_has_no_mutable_fixture_fallback() -> R {
    let (conn, _, _) = seed_evidence_scale(1, "filler_events_dense")?;
    // Legacy/incomplete fixture has current rows but no immutable freeze fact at any H.
    conn.execute(
        "DELETE FROM ui_event_index WHERE seq=(SELECT seq FROM events WHERE event_id='c1/frozen')",
        [],
    )?;
    conn.execute("DELETE FROM events WHERE event_id='c1/frozen'", [])?;
    let h = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    let mut stats = QueryStats::default();
    assert_eq!(
        current_candidate_at_h(&conn, "r1", h, Some(&"a".repeat(64)), &mut stats)?,
        None
    );
    index_fixture_events(&conn)?;
    let page = query(&conn, "r1", None, None, 500, None).expect("missing-freeze page");
    assert!(!page.items.is_empty());
    assert!(
        page.items.iter().all(|item| item.candidate_state.is_none()),
        "CR044-204: a mutable row without an immutable freeze cannot supply historical state"
    );
    Ok(())
}

#[tokio::test]
async fn cr044_201_deferred_late_and_retry_publish_each_evidence_once() -> R {
    use crate::persistence::{
        completion::tests as completion, issues::tests as issues, join::tests as join,
    };
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-acceptance-publication-")
        .tempdir()?;
    let (store, path) = completion::open(dir.path())?;
    let db = Connection::open(&path)?;
    let candidate = issues::freeze_d(&store, &path, 0, 'b').await?;
    join::start_all(&store, &path).await?;
    let round = child_id(&candidate, "round/1");
    let (qa, reviewer) = join::attempts_of(&path, &round)?;
    db.execute_batch("INSERT INTO specs SELECT 'same-bytes-Y',project_id,sha256,2 FROM specs WHERE spec_id='s1';
        INSERT INTO requirements SELECT requirement_id,'same-bytes-Y',title,required_release,release_class FROM requirements WHERE spec_id='s1';
        INSERT INTO acceptance_criteria SELECT ac_id,requirement_id,'same-bytes-Y',body,check_id FROM acceptance_criteria WHERE spec_id='s1';
        UPDATE runs SET spec_id='same-bytes-Y' WHERE run_id='R';")?;
    let mut first = crate::persistence::evidence::tests::recording("deferred-Y", &candidate, &qa);
    first.rows[0].ac_id = "AC-1-01".into();
    first.rows[0].spec_id = "same-bytes-Y".into();
    store.record_evidence(first.clone()).await?;
    store.record_evidence(first.clone()).await?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM acceptance_results WHERE evidence_id='deferred-Y'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        query(&db, "R", Some(&candidate), None, 500, None)
            .expect("deferred page")
            .items[0]
            .results
            .len(),
        0
    );
    issues::settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
    issues::settle(&store, &path, &reviewer, ("reviewer", "PASS"), &[], &[]).await?;
    for _ in 0..3 {
        issues::reconcile(&store).await?;
    }
    for _ in 0..3 {
        store.record_evidence(first.clone()).await?;
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM acceptance_results WHERE evidence_id='deferred-Y'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let closed = query(&db, "R", Some(&candidate), None, 500, None).expect("closed page");
    let result = &closed
        .items
        .iter()
        .find(|i| i.evidence_id == "deferred-Y")
        .expect("evidence")
        .results;
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].spec_id, "same-bytes-Y");
    assert_eq!(result[0].spec_revision, 2);
    let mut late = crate::persistence::evidence::tests::recording("late-Y", &candidate, &qa);
    late.rows[0].ac_id = "AC-1-01".into();
    late.rows[0].spec_id = "same-bytes-Y".into();
    late.source = crate::persistence::RecordingSource::Recovery;
    store.record_evidence(late.clone()).await?;
    store.record_evidence(late).await?;
    issues::reconcile(&store).await?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM acceptance_results WHERE evidence_id='late-Y'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE kind='verification.round_closed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn cr044_502_invalid_tail_budget_first_deep_limit_1_500_and_all_h() -> R {
    let mut measurements = Vec::new();
    for n in [1000, 16000] {
        let (conn, _, _) = seed_evidence_scale(n, "historical_h_replay")?;
        let before: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        conn.execute_batch("INSERT INTO evidence VALUES('invalid-tail','c1','a1','art-1','unit','check','INVALID','product','now');
          UPDATE candidates SET state='INVALID' WHERE candidate_id='c1';
          INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','invalid-tail/evidence','r1','evidence.recorded','{\"evidence_id\":\"invalid-tail\",\"candidate_id\":\"c1\",\"outcome\":\"INVALID\",\"deferred_rows\":false}','now');")?;
        let invalid = conn.last_insert_rowid();
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','after-invalid','r1','run.control','{}','now')",[])?;
        let current = conn.last_insert_rowid();
        index_fixture_events(&conn)?;
        let mut cases = Vec::new();
        for (name, h, expected) in [
            ("before-invalid", before, "VERIFYING"),
            ("after-invalid", invalid, "INVALID"),
            ("current", current, "INVALID"),
        ] {
            for deep in [false, true] {
                for limit in [1, 500] {
                    let cursor = Cursor {
                        route: ROUTE.into(),
                        run: Some("r1".into()),
                        query_digest: query_digest(
                            &json!({"candidate_id":null,"test_id":null,"limit":limit}),
                        ),
                        h,
                        generation: 1,
                        position: if deep {
                            (n / 2).to_string()
                        } else {
                            "0".into()
                        },
                    }
                    .encode();
                    let (page, stats) =
                        query_with_stats(&conn, "r1", None, None, limit, Some(&cursor))
                            .expect("budget page");
                    assert_eq!(page.items.len(), limit);
                    assert!(
                        page.items
                            .iter()
                            .all(|r| r.candidate_state.as_deref() == Some(expected)),
                        "{name}, deep={deep}, limit={limit}"
                    );
                    cases.push((format!("{name}/deep={deep}/limit={limit}"), stats));
                }
            }
        }
        measurements.push(cases);
    }
    for ((name, small), (other, big)) in measurements[0].iter().zip(&measurements[1]) {
        assert_eq!(name, other);
        println!("CR044_502_BUDGET {name}: N={small:?}; 16N={big:?}");
        assert_bounded_16n(name, *small, *big);
    }
    Ok(())
}

#[test]
fn cr044_candidate_round_identity_survives_unrelated_rounds_and_noncanonical_ids() -> R {
    let mut measured = Vec::new();
    for unrelated in [20_i64, 1000, 16000] {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        conn.execute_batch("INSERT INTO projects VALUES('p','/repo',0,'now'); INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','AUTO','now');")?;
        for n in 0..unrelated + 2 {
            let (id, kind, candidate) = if n == 0 {
                (
                    "wanted/frozen".to_string(),
                    "candidate.frozen",
                    "wanted".to_string(),
                )
            } else if n == unrelated + 1 {
                (
                    "noncanonical-final-round".to_string(),
                    "verification.round_opened",
                    "wanted".to_string(),
                )
            } else {
                (
                    format!("unrelated-round-{n}"),
                    "verification.round_opened",
                    format!("other-{n}"),
                )
            };
            let payload = json!({"candidate_id":candidate,"round_id":id});
            conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r',?2,?3,'now')", params![id,kind,payload.to_string()])?;
            super::super::ui::index_event(
                &conn,
                1,
                conn.last_insert_rowid(),
                Some("r"),
                kind,
                &payload,
            )?;
        }
        conn.execute("UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",[unrelated+2])?;
        let mut measurements = Vec::new();
        for (h, expected) in [
            (1, "FROZEN"),
            (unrelated + 1, "FROZEN"),
            (unrelated + 2, "VERIFYING"),
        ] {
            let mut stats = QueryStats::default();
            let state = reconstruct_candidate_state_at_h(
                &conn,
                "r",
                "wanted",
                h,
                1,
                &mut HashMap::new(),
                &mut stats,
            )?;
            assert_eq!(
                state.as_deref(),
                Some(expected),
                "candidate identity at H={h}"
            );
            measurements.push(stats);
        }
        measured.push(measurements);
    }
    for (n, stats) in measured[1].iter().zip(&measured[2]) {
        assert_bounded_16n("noncanonical candidate round", *n, *stats);
    }
    Ok(())
}

#[test]
fn cr044_evidence_without_a_serving_generation_returns_rebuilding() -> R {
    let (conn, _, _) = seed_evidence_scale(5, "filler_events_dense")?;
    conn.execute_batch(
        "UPDATE ui_index_generations SET active=0,index_ready=0 WHERE generation=1;",
    )?;
    assert!(matches!(
        query(&conn, "r1", None, None, 1, None),
        Err(QueryError::IndexRebuilding)
    ));
    Ok(())
}

#[cfg(debug_assertions)]
#[test]
fn cr044_evidence_cursor_stays_on_serving_generation_until_atomic_switch() -> R {
    let (mut conn, _, _) = seed_evidence_scale(5, "filler_events_dense")?;
    let first = query(&conn, "r1", None, None, 1, None).expect("first");
    let cursor = first.next_cursor.expect("cursor");
    assert_eq!(
        Cursor::decode(&cursor)?.generation,
        1,
        "generation zero is no longer a valid evidence cursor"
    );
    let mut obsolete = Cursor::decode(&cursor)?;
    obsolete.generation = 0;
    assert!(
        matches!(
            query(&conn, "r1", None, None, 1, Some(&obsolete.encode())),
            Err(QueryError::CursorExpired { .. })
        ),
        "generation-zero evidence cursors cannot silently bind a v4 snapshot"
    );
    index_fixture_events(&conn)?;
    let before = query(&conn, "r1", None, None, 1, Some(&cursor)).expect("before");
    super::super::hold::install(&conn)?;
    let build =
        super::super::ui::debug_rebuild(&mut conn, false, &super::super::writer::Ctx::quiet())?;
    assert!(!build.index_ready);
    assert_eq!(
        query(&conn, "r1", None, None, 1, Some(&cursor)).expect("during"),
        before
    );
    let mut ready = super::super::ui::backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
    while !ready.index_ready {
        // Classification diagnostics are source events too; the old generation remains serving
        // until those newly appended rows have also been consumed.
        assert_eq!(
            query(&conn, "r1", None, None, 1, Some(&cursor)).expect("during diagnostic catch-up"),
            before
        );
        let previous = ready.progress_key();
        ready = super::super::ui::backfill(&mut conn, &super::super::writer::Ctx::quiet())?;
        assert_ne!(previous, ready.progress_key());
    }
    assert!(ready.index_ready);
    assert!(matches!(
        query(&conn, "r1", None, None, 1, Some(&cursor)),
        Err(QueryError::CursorExpired { .. })
    ));
    Ok(())
}

#[test]
fn cr044_deferred_publication_uses_explicit_evidence_identity_at_every_h() -> R {
    let (conn, _, _) = seed_evidence_scale(0, "filler_events_dense")?;
    conn.execute_batch("INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('review-task','r1','s1','IMPLEMENTED','reviewer',2);
        INSERT INTO evidence VALUES('deep-publication','c1','a1','art-1','unit','check','PASS','product','now');
        INSERT INTO acceptance_results VALUES('AC-2','s1','c1','deep-publication','PASS','ok');")?;
    let append = |id: &str, kind: &str, payload: Value| -> R<i64> {
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1',?2,?3,'now')",params![id,kind,payload.to_string()])?;
        let seq = conn.last_insert_rowid();
        super::super::ui::inserted(&conn, seq, Some("r1"), kind, &payload)?;
        Ok(seq)
    };
    let evidence = append(
        "deep-publication/evidence",
        "evidence.recorded",
        json!({"evidence_id":"deep-publication","candidate_id":"c1","deferred_rows":true}),
    )?;
    let early = Cursor {
        route: ROUTE.into(),
        run: Some("r1".into()),
        query_digest: query_digest(&json!({"candidate_id":null,"test_id":"TEST-2","limit":500})),
        h: evidence,
        generation: 1,
        position: "0".into(),
    }
    .encode();
    assert!(
        query(&conn, "r1", None, Some("TEST-2"), 500, Some(&early))
            .expect("before publication")
            .items
            .is_empty()
    );
    append(
        "round/noncanonical/100/closed",
        "verification.round_closed",
        json!({"round_id":"round/noncanonical/100","candidate_id":"c1","tasks":{"qa":"t1","reviewer":"review-task"},"published":["deep-publication"]}),
    )?;
    let now = query(&conn, "r1", None, Some("TEST-2"), 500, None).expect("after publication");
    assert_eq!(
        now.items
            .iter()
            .map(|e| e.evidence_id.as_str())
            .collect::<Vec<_>>(),
        ["deep-publication"]
    );
    assert_eq!(now.items[0].results.len(), 1);
    assert!(
        query(&conn, "r1", None, Some("TEST-2"), 500, Some(&early))
            .expect("same old H")
            .items
            .is_empty()
    );
    Ok(())
}

#[test]
fn cr044_publication_whole_page_deep_limit_500_n16_all_h() -> R {
    let mut measured = Vec::new();
    for n in [1000, 16000] {
        let (conn, _, _) = seed_evidence_scale(0, "filler_events_dense")?;
        conn.execute_batch("BEGIN; INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('review-task','r1','s1','IMPLEMENTED','reviewer',2);")?;
        let mut ids = Vec::new();
        for i in 0..n {
            let id = format!("deferred-{i:06}");
            ids.push(id.clone());
            conn.execute("INSERT INTO evidence VALUES(?1,'c1','a1','art-1','unit','check','PASS','product','now')",[&id])?;
            conn.execute(
                "INSERT INTO acceptance_results VALUES('AC-2','s1','c1',?1,'PASS','ok')",
                [&id],
            )?;
            let payload = json!({"evidence_id":id,"candidate_id":"c1","deferred_rows":true});
            conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r1','evidence.recorded',?2,'now')",params![child_id(&id,"evidence"),payload.to_string()])?;
            super::super::ui::inserted(
                &conn,
                conn.last_insert_rowid(),
                Some("r1"),
                "evidence.recorded",
                &payload,
            )?;
        }
        let old_h: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        let payload = json!({"round_id":"arbitrary/round/100","candidate_id":"c1","tasks":{"qa":"t1","reviewer":"review-task"},"published":ids});
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','noncanonical-published','r1','verification.round_closed',?1,'now')",[payload.to_string()])?;
        let published = conn.last_insert_rowid();
        super::super::ui::inserted(
            &conn,
            published,
            Some("r1"),
            "verification.round_closed",
            &payload,
        )?;
        conn.execute_batch("COMMIT")?;
        let mut cases = Vec::new();
        for h in [old_h, published] {
            for limit in [1, 500] {
                for deep in [false, true] {
                    let cursor = Cursor {
                        route: ROUTE.into(),
                        run: Some("r1".into()),
                        query_digest: query_digest(
                            &json!({"candidate_id":null,"test_id":null,"limit":limit}),
                        ),
                        h,
                        generation: 1,
                        position: if deep {
                            (n / 2 + 5).to_string()
                        } else {
                            "5".into()
                        },
                    }
                    .encode();
                    let (page, stats) =
                        query_with_stats(&conn, "r1", None, None, limit, Some(&cursor))
                            .expect("whole publication page");
                    assert_eq!(page.items.len(), limit);
                    assert!(
                        page.items
                            .iter()
                            .all(|i| i.results.len() == usize::from(h == published))
                    );
                    assert_eq!(stats.fullscan_steps, 0);
                    cases.push(stats);
                    eprintln!(
                        "CR044_PUBLICATION_BUDGET n={n} h={h} limit={limit} deep={deep} stats={stats:?}"
                    );
                }
            }
        }
        measured.push(cases);
    }
    for (a, b) in measured[0].iter().zip(&measured[1]) {
        assert!(b.vm_steps * 2 <= a.vm_steps * 3, "N={a:?};16N={b:?}");
        assert!(b.rows_read * 2 <= a.rows_read * 3);
        assert!(b.payloads_decoded * 2 <= a.payloads_decoded * 3);
    }
    Ok(())
}

mod cache;

/// (evidence, candidate, artifact, outcome, acceptance status or none, expected diagnostic)
type Row<'a> = (&'a str, &'a str, &'a str, &'a str, Option<&'a str>, &'a str);

/// M4T06S2-100: broken (unresolved candidate, missing artifact) is reachable under the one priority
/// stale > orphan > broken > current, and a row on another candidate is orphan only through a
/// current-revision PASS/DEGRADED result (CR-028 AC-013-03), never because its candidate differs.
/// DC-T06S2b: an evidence whose outcome is not PASS/DEGRADED, or whose candidate is INVALID, is no
/// complete chain either: broken, as the trace labels it, never current.
#[test]
fn s2_fix1_broken_is_reachable_and_orphan_needs_a_current_revision_pass() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let sha1 = "a".repeat(64);
    let sha_art = "c".repeat(64);
    let commit = "1".repeat(40);
    // Dangling references (a candidate with no row, an artifact with no row) are the state under
    // test; the schema's foreign keys are switched off only for this fixture.
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    conn.execute_batch(&format!(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','2026-11-26T00:00:00Z');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','p','{sha1}',1);
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES('REQ-1','s1','r1',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('AC-1','REQ-1','s1','{{\"test_id\":\"TEST-1\"}}','unit');
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r1','p','s1','RUNNING','BUILD','2026-11-26T00:00:00Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t1','r1','s1','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a1','t1','RUNNING',1,1,1);
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c-prev','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','FROZEN','2026-11-26T00:00:00Z');
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('c-cur','r1','{commit}','{commit}','{sha1}','{sha1}','{sha1}','/repo','FROZEN','2026-11-26T00:00:01Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES('art-1','{sha_art}','.hoh/objects/sha256/cc/{sha_art}',42,'application/json');
         INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
           VALUES('p','c-prev/frozen','r1','candidate.frozen','{{\"candidate_id\":\"c-prev\",\"superseded\":[]}}','2026-11-26T00:00:00Z');"
    ))?;
    // c-prev leaves the current states by a vetoed record before c-cur is frozen, so the later freeze does not make
    // it STALE (the product's replay: Frozen, InvalidEvidence, then SupersededOrStale keeps INVALID).
    let rows: [Row<'_>; 8] = [
        // The vetoing record of c-prev: an INVALID outcome on an INVALID candidate.
        ("ev-prev-veto", "c-prev", "art-1", "INVALID", None, "broken"),
        // The reviewer's probe E2: a FAIL on a candidate that has no row is broken, not orphan.
        (
            "ev-dangling-fail",
            "c-missing",
            "art-1",
            "FAIL",
            None,
            "broken",
        ),
        // The current candidate's PASS whose artifact row is missing is broken.
        (
            "ev-no-artifact",
            "c-cur",
            "art-missing",
            "PASS",
            Some("PASS"),
            "broken",
        ),
        // A FAIL on a resolved, not current candidate has no current-revision PASS: not orphan, and broken.
        (
            "ev-prev-fail",
            "c-prev",
            "art-1",
            "FAIL",
            Some("FAIL"),
            "broken",
        ),
        // A current-revision PASS on the old candidate is orphan.
        (
            "ev-prev-pass",
            "c-prev",
            "art-1",
            "PASS",
            Some("PASS"),
            "orphan",
        ),
        // Orphan wins over broken: a current-revision PASS bound to a candidate that has no row.
        (
            "ev-dangling-pass",
            "c-missing",
            "art-1",
            "PASS",
            Some("PASS"),
            "orphan",
        ),
        // The whole chain is current.
        ("ev-cur", "c-cur", "art-1", "PASS", Some("PASS"), "current"),
        // A FAIL on the current candidate, its artifact there: broken, not current.
        (
            "ev-cur-fail",
            "c-cur",
            "art-1",
            "FAIL",
            Some("FAIL"),
            "broken",
        ),
    ];
    for (n, (ev, cand, art, outcome, status, _)) in rows.iter().enumerate() {
        if n == 1 {
            conn.execute_batch(
                "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
                 VALUES('p','c-cur/frozen','r1','candidate.frozen','{\"candidate_id\":\"c-cur\",\"superseded\":[]}','2026-11-26T00:00:59Z');",
            )?;
        }
        let at = format!("2026-11-26T00:01:{n:02}Z");
        conn.execute(
            "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) \
             VALUES(?1,?2,'a1',?3,'unit','check',?4,'product',?5)",
            params![ev, cand, art, outcome, at],
        )?;
        if let Some(status) = status {
            conn.execute(
                "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) \
                 VALUES('AC-1','s1',?1,?2,?3,'fixture')",
                params![cand, ev, status],
            )?;
        }
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) \
             VALUES('p',?1,'r1','evidence.recorded',?2,?3)",
            params![
                child_id(ev, "evidence"),
                json!({"evidence_id": ev, "record_id": ev, "outcome": outcome, "deferred_rows": false})
                    .to_string(),
                at
            ],
        )?;
    }
    index_fixture_events(&conn)?;
    let page = query(&conn, "r1", None, None, 50, None).expect("page");
    let got: Vec<(&str, &str)> = page
        .items
        .iter()
        .map(|i| (i.evidence_id.as_str(), i.diagnostic.as_str()))
        .collect();
    let want: Vec<(&str, &str)> = rows.iter().map(|r| (r.0, r.5)).collect();
    assert_eq!(got, want);
    assert_eq!(page.items[0].candidate_state.as_deref(), Some("INVALID"));
    assert_eq!(page.items[3].candidate_state.as_deref(), Some("INVALID"));
    assert_eq!(
        page.items[1].candidate_state, None,
        "c-missing does not resolve"
    );
    assert!(page.items[2].artifact.is_none(), "art-missing has no row");
    Ok(())
}

/// CR-063: one page mixes classifications, a legacy object and a broken reference. Check the wire
/// shape as well: an explicit null classification is different from omitting the field.
#[test]
fn test_012_02_evidence_items_carry_the_registered_text_kind() -> R {
    let (conn, _, _) = seed_evidence_scale(0, "no_match_test_id")?;
    let text = "a".repeat(64);
    let binary = "b".repeat(64);
    conn.execute_batch(&format!(
        "INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES
            ('octets','{text}','payload',23,'application/octet-stream'),
            ('plain','{binary}','notes',23,'text/plain');
         INSERT INTO ui_object_metadata(object_sha256,bytes,text_kind,validated_at) VALUES
            ('{binary}',23,'binary','now'), ('{text}',23,'text','now');"
    ))?;
    // Only this fixture's last row has a dangling artifact id.
    conn.execute_batch("PRAGMA foreign_keys=OFF")?;
    for id in ["octets", "plain", "art-1", "missing"] {
        conn.execute(
            "INSERT INTO evidence VALUES(?1,'c1','a1',?1,'unit','check','FAIL','product','now')",
            [id],
        )?;
        conn.execute(
            "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at)
             VALUES('p',?1,'r1','evidence.recorded',?2,'now')",
            params![
                child_id(id, "evidence"),
                json!({"evidence_id":id}).to_string()
            ],
        )?;
    }
    index_fixture_events(&conn)?;
    let page =
        serde_json::to_value(query(&conn, "r1", None, None, 4, None).expect("evidence page"))?;
    let items = page["items"].as_array().ok_or("items")?;
    assert_eq!(items.len(), 4);
    for (id, sha, expected) in [
        ("octets", text, json!("text")),
        ("plain", binary, json!("binary")),
        ("art-1", "c".repeat(64), Value::Null),
    ] {
        let item = items.iter().find(|i| i["evidence_id"] == id).ok_or(id)?;
        let artifact = &item["artifact"];
        assert_eq!(artifact["artifact_id"], id);
        assert_eq!(artifact["sha256"], sha);
        assert_eq!(artifact.get("text_kind"), Some(&expected), "{id}");
    }
    let broken = items
        .iter()
        .find(|i| i["evidence_id"] == "missing")
        .ok_or("missing row")?;
    assert_eq!(broken.get("artifact"), Some(&Value::Null));
    Ok(())
}
