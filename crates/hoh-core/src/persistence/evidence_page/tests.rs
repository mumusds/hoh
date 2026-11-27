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
