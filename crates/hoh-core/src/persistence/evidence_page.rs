//! Read-only paginated evidence queries (CR-028 §2, OpenAPI `listEvidence`).

use super::pages::{Cursor, QueryError, query_digest};
use super::sqlite_error;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceArtifactRef {
    pub artifact_id: String,
    pub sha256: String,
    pub path: String,
    pub bytes: i64,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceAcceptanceRow {
    pub ac_id: String,
    pub test_id: Option<String>,
    pub spec_id: String,
    pub spec_revision: i64,
    pub status: String,
    pub reason: Option<String>,
    pub stale: bool,
    pub orphan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceItem {
    pub evidence_id: String,
    pub candidate_id: String,
    pub candidate_state: Option<String>,
    pub attempt_id: String,
    pub check_id: String,
    pub kind: String,
    pub outcome: String,
    pub mode: String,
    pub created_at: String,
    pub spec_id: Option<String>,
    pub spec_revision: Option<i64>,
    pub artifact: Option<EvidenceArtifactRef>,
    pub results: Vec<EvidenceAcceptanceRow>,
    pub diagnostic: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidencePage {
    pub items: Vec<EvidenceItem>,
    pub next_cursor: Option<String>,
    pub watermark: i64,
}

const ROUTE: &str = "evidence";

pub(super) fn query(
    conn: &Connection,
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<EvidencePage, QueryError> {
    if !(1..=500).contains(&limit) {
        return Err(QueryError::Invalid {
            param: "limit",
            message: "limit must be between 1 and 500".to_owned(),
        });
    }
    conn.execute_batch("BEGIN").map_err(sqlite_error)?;
    let res = query_in_tx(conn, run_id, candidate_id, test_id, limit, cursor);
    let _ = conn.execute_batch("COMMIT");
    res
}

fn query_in_tx(
    conn: &Connection,
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<EvidencePage, QueryError> {
    let run_spec: Option<(Option<String>, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT r.spec_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id \
             WHERE r.run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((_run_spec_id, current_revision, current_spec_sha)) = run_spec else {
        return Err(QueryError::RunNotFound(run_id.to_owned()));
    };

    let current_max = super::commands::max_seq(conn)?;
    let digest = query_digest(&json!({
        "candidate_id": candidate_id,
        "test_id": test_id,
        "limit": limit,
    }));

    let (watermark, after_rowid) = if let Some(raw) = cursor {
        let parsed = Cursor::decode(raw).map_err(|e| QueryError::Invalid {
            param: "cursor",
            message: e.to_string(),
        })?;
        parsed
            .verify(ROUTE, Some(run_id), &digest, None, 0)
            .map_err(|e| QueryError::Invalid {
                param: "cursor",
                message: e.to_string(),
            })?;
        let rowid = parsed
            .position
            .parse::<i64>()
            .map_err(|_| QueryError::Invalid {
                param: "cursor",
                message: "cursor position is invalid".to_owned(),
            })?;
        if rowid < 0 {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: "cursor position is negative".to_owned(),
            });
        }
        (parsed.h, rowid)
    } else {
        (current_max, 0)
    };

    // Determine current candidate for this run (matches persistence/trace.rs).
    let current_candidate: Option<String> = conn
        .query_row(
            "SELECT c.candidate_id, c.spec_sha256, coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id \
               AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) \
               AS frozen FROM candidates c WHERE c.run_id = ?1 ORDER BY frozen DESC, c.rowid DESC LIMIT 1",
            params![run_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?
        .filter(|(_, sha)| current_spec_sha.as_deref() == Some(sha.as_str()))
        .map(|(id, _)| id);

    let fetch_limit = i64::try_from(limit).unwrap_or(500).saturating_add(1);
    let mut stmt = conn
        .prepare(
            "SELECT e.rowid, e.evidence_id, e.candidate_id, c.state, e.attempt_id, e.check_id, \
                    e.kind, e.outcome, e.mode, e.created_at, \
                    a.artifact_id, a.sha256, a.path, a.bytes, a.mime \
             FROM evidence e \
             LEFT JOIN candidates c ON c.candidate_id = e.candidate_id \
             LEFT JOIN attempts p ON p.attempt_id = e.attempt_id \
             LEFT JOIN tasks t ON t.task_id = p.task_id \
             LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id \
             WHERE (c.run_id = ?1 OR (c.candidate_id IS NULL AND t.run_id = ?1)) \
               AND e.rowid > ?2 \
               AND (?3 IS NULL OR e.candidate_id = ?3) \
               AND (?4 IS NULL OR EXISTS( \
                    SELECT 1 FROM acceptance_results ar \
                    JOIN acceptance_criteria ac ON ac.ac_id = ar.ac_id AND ac.spec_id = ar.spec_id \
                    WHERE ar.evidence_id = e.evidence_id \
                      AND json_valid(ac.body) \
                      AND json_extract(ac.body, '$.test_id') = ?4 \
               )) \
             ORDER BY e.rowid ASC \
             LIMIT ?5",
        )
        .map_err(sqlite_error)?;

    let raw_rows: Vec<(i64, EvidenceItem)> = stmt
        .query_map(
            params![run_id, after_rowid, candidate_id, test_id, fetch_limit],
            |r| {
                let rowid: i64 = r.get(0)?;
                let artifact_id: Option<String> = r.get(10)?;
                let artifact = match artifact_id {
                    Some(id) => Some(EvidenceArtifactRef {
                        artifact_id: id,
                        sha256: r.get(11)?,
                        path: r.get(12)?,
                        bytes: r.get(13)?,
                        mime: r.get(14)?,
                    }),
                    None => None,
                };
                Ok((
                    rowid,
                    EvidenceItem {
                        evidence_id: r.get(1)?,
                        candidate_id: r.get(2)?,
                        candidate_state: r.get(3)?,
                        attempt_id: r.get(4)?,
                        check_id: r.get(5)?,
                        kind: r.get(6)?,
                        outcome: r.get(7)?,
                        mode: r.get(8)?,
                        created_at: r.get(9)?,
                        spec_id: None,
                        spec_revision: None,
                        artifact,
                        results: Vec::new(),
                        diagnostic: String::new(),
                    },
                ))
            },
        )
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;

    let has_more = raw_rows.len() > limit;
    let mut rows = raw_rows;
    rows.truncate(limit);

    let mut res_stmt = conn
        .prepare(
            "SELECT ar.ac_id, \
                    CASE WHEN json_valid(ac.body) THEN json_extract(ac.body, '$.test_id') END, \
                    ar.spec_id, s.revision, ar.status, ar.reason \
             FROM acceptance_results ar \
             JOIN specs s ON s.spec_id = ar.spec_id \
             LEFT JOIN acceptance_criteria ac ON ac.ac_id = ar.ac_id AND ac.spec_id = ar.spec_id \
             WHERE ar.evidence_id = ?1 \
             ORDER BY ar.rowid ASC",
        )
        .map_err(sqlite_error)?;

    for (_, item) in &mut rows {
        let results: Vec<EvidenceAcceptanceRow> = res_stmt
            .query_map(params![&item.evidence_id], |r| {
                let spec_rev: i64 = r.get(3)?;
                let status: String = r.get(4)?;
                let stale = Some(spec_rev) != current_revision
                    || item.candidate_state.as_deref() == Some("STALE");
                let orphan = matches!(status.as_str(), "PASS" | "DEGRADED")
                    && (current_candidate.as_deref() != Some(item.candidate_id.as_str())
                        || Some(spec_rev) != current_revision);
                Ok(EvidenceAcceptanceRow {
                    ac_id: r.get(0)?,
                    test_id: r.get(1)?,
                    spec_id: r.get(2)?,
                    spec_revision: spec_rev,
                    status,
                    reason: r.get(5)?,
                    stale,
                    orphan,
                })
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;

        if let Some(first) = results.first() {
            item.spec_id = Some(first.spec_id.clone());
            item.spec_revision = Some(first.spec_revision);
        }
        // Single deterministic diagnostic label (CR-028 AC-013-03 precedence: broken -> stale -> orphan -> current).
        item.diagnostic = if item.candidate_state.is_none() || item.artifact.is_none() {
            "broken".to_owned()
        } else if item.candidate_state.as_deref() == Some("STALE")
            || results.iter().any(|r| r.stale)
        {
            "stale".to_owned()
        } else if current_candidate.as_deref() != Some(item.candidate_id.as_str())
            || results.iter().any(|r| r.orphan)
        {
            "orphan".to_owned()
        } else {
            "current".to_owned()
        };
        item.results = results;
    }

    let next_cursor = if has_more {
        rows.last().map(|(rowid, _)| {
            Cursor {
                route: ROUTE.to_owned(),
                run: Some(run_id.to_owned()),
                query_digest: digest,
                h: watermark,
                generation: 0,
                position: rowid.to_string(),
            }
            .encode()
        })
    } else {
        None
    };

    Ok(EvidencePage {
        items: rows.into_iter().map(|(_, item)| item).collect(),
        next_cursor,
        watermark,
    })
}

#[cfg(test)]
mod tests {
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
}
