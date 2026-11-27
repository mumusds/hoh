use super::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

    let p1 = query(&conn, "r1", None, Some("TEST-1"), 1, None).expect("p1");
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.items[0].evidence_id, "ev-1");
    assert_eq!(p1.items[0].diagnostic, "stale");
    assert_eq!(p1.items[0].spec_revision, Some(1));
    assert!(p1.items[0].artifact.is_some());
    let cursor = p1.next_cursor.as_deref().expect("next_cursor");

    let p2 = query(&conn, "r1", None, Some("TEST-1"), 1, Some(cursor)).expect("p2");
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.items[0].evidence_id, "ev-2");
    assert_eq!(p2.items[0].diagnostic, "current");
    assert_eq!(p2.items[0].spec_revision, Some(2));
    assert!(p2.next_cursor.is_none());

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

    let p1 = query(&conn, "r1", None, Some("TEST-1"), 1, None).expect("p1");
    assert_eq!(p1.watermark, h);
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.items[0].evidence_id, "ev-1");
    assert_eq!(p1.items[0].diagnostic, "current");
    assert_eq!(p1.items[0].candidate_state.as_deref(), Some("VERIFYING"));
    let c_p1 = p1.next_cursor.clone().expect("p1 next_cursor");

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
    let p2_replay = query(&conn, "r1", None, Some("TEST-1"), 1, Some(&c_p1)).expect("p2_replay");
    assert_eq!(
        p2_replay, p2,
        "replaying old evidence cursor after newer commits must not drift rows, diagnostics, or next_cursor"
    );

    // Fresh query at the new watermark sees all 3 rows as stale under s2/c2.
    let h_new: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
    let fresh = query(&conn, "r1", None, Some("TEST-1"), 10, None).expect("fresh");
    assert_eq!(fresh.watermark, h_new);
    let fresh_ids: Vec<&str> = fresh.items.iter().map(|i| i.evidence_id.as_str()).collect();
    assert_eq!(fresh_ids, vec!["ev-1", "ev-2", "ev-3"]);
    assert!(fresh.items.iter().all(|i| i.diagnostic == "stale"));
    assert!(fresh.next_cursor.is_none());
    Ok(())
}
