//! Read-only paginated evidence queries (CR-028 §2, OpenAPI `listEvidence`).

use super::pages::{Cursor, QueryError, query_digest};
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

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
    let run_spec: Option<(String, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT r.project_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id \
             WHERE r.run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((project_id, live_revision, live_spec_sha)) = run_spec else {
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
        if parsed.h > current_max {
            return Err(QueryError::Invalid {
                param: "cursor",
                message: format!(
                    "cursor watermark {} exceeds committed watermark {current_max}",
                    parsed.h
                ),
            });
        }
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

    let (current_revision, current_spec_sha) = run_spec_at_h(
        conn,
        &project_id,
        run_id,
        watermark,
        current_max,
        live_revision,
        live_spec_sha,
    )?;

    // Determine current candidate for this run AT watermark H (only candidates frozen at seq <= H).
    let current_candidate: Option<String> = conn
        .query_row(
            "SELECT c.candidate_id, c.spec_sha256, \
                    coalesce((SELECT min(e.seq) FROM events e WHERE e.run_id = c.run_id \
                      AND e.kind = 'candidate.frozen' \
                      AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) AS frozen \
             FROM candidates c \
             WHERE c.run_id = ?1 \
               AND coalesce((SELECT min(e.seq) FROM events e WHERE e.run_id = c.run_id \
                     AND e.kind = 'candidate.frozen' \
                     AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) <= ?2 \
             ORDER BY frozen DESC, c.rowid DESC LIMIT 1",
            params![run_id, watermark],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?
        .filter(|(_, sha)| current_spec_sha.as_deref() == Some(sha.as_str()))
        .map(|(id, _)| id);

    let candidate_states = candidate_states_at_h(conn, run_id, watermark, current_max)?;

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
               AND coalesce( \
                    (SELECT min(ev.seq) FROM events ev \
                     WHERE ev.kind = 'evidence.recorded' \
                       AND (ev.event_id = e.evidence_id || '/evidence' \
                            OR json_extract(ev.payload_json, '$.evidence_id') = e.evidence_id \
                            OR json_extract(ev.payload_json, '$.record_id') = e.evidence_id)), \
                    (SELECT min(cf.seq) FROM events cf \
                     WHERE cf.run_id = ?1 AND cf.kind = 'candidate.frozen' \
                       AND json_extract(cf.payload_json, '$.candidate_id') = e.candidate_id), \
                    0 \
               ) <= ?5 \
               AND (?4 IS NULL OR EXISTS( \
                    SELECT 1 FROM acceptance_results ar \
                    JOIN acceptance_criteria ac ON ac.ac_id = ar.ac_id AND ac.spec_id = ar.spec_id \
                    WHERE ar.evidence_id = e.evidence_id \
                      AND json_valid(ac.body) \
                      AND json_extract(ac.body, '$.test_id') = ?4 \
                      AND ( \
                        NOT EXISTS( \
                          SELECT 1 FROM events ev \
                          WHERE ev.kind = 'evidence.recorded' \
                            AND (ev.event_id = ar.evidence_id || '/evidence' \
                                 OR json_extract(ev.payload_json, '$.evidence_id') = ar.evidence_id \
                                 OR json_extract(ev.payload_json, '$.record_id') = ar.evidence_id) \
                            AND json_extract(ev.payload_json, '$.deferred_rows') = 1 \
                        ) \
                        OR EXISTS( \
                          SELECT 1 FROM events rc, json_each(rc.payload_json, '$.published') pub \
                          WHERE rc.kind = 'verification.round_closed' \
                            AND rc.seq <= ?5 \
                            AND pub.value = ar.evidence_id \
                        ) \
                      ) \
               )) \
             ORDER BY e.rowid ASC \
             LIMIT ?6",
        )
        .map_err(sqlite_error)?;

    let raw_rows: Vec<(i64, EvidenceItem)> = stmt
        .query_map(
            params![
                run_id,
                after_rowid,
                candidate_id,
                test_id,
                watermark,
                fetch_limit
            ],
            |r| {
                let rowid: i64 = r.get(0)?;
                let cand_id: String = r.get(2)?;
                let raw_cand_state: Option<String> = r.get(3)?;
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
                        candidate_id: cand_id,
                        candidate_state: raw_cand_state,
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
               AND ( \
                 NOT EXISTS( \
                   SELECT 1 FROM events ev \
                   WHERE ev.kind = 'evidence.recorded' \
                     AND (ev.event_id = ar.evidence_id || '/evidence' \
                          OR json_extract(ev.payload_json, '$.evidence_id') = ar.evidence_id \
                          OR json_extract(ev.payload_json, '$.record_id') = ar.evidence_id) \
                     AND json_extract(ev.payload_json, '$.deferred_rows') = 1 \
                 ) \
                 OR EXISTS( \
                   SELECT 1 FROM events rc, json_each(rc.payload_json, '$.published') pub \
                   WHERE rc.kind = 'verification.round_closed' \
                     AND rc.seq <= ?2 \
                     AND pub.value = ar.evidence_id \
                 ) \
               ) \
             ORDER BY ar.rowid ASC",
        )
        .map_err(sqlite_error)?;

    for (_, item) in &mut rows {
        if item.candidate_state.is_some()
            && let Some(state_at_h) = candidate_states.get(&item.candidate_id)
        {
            item.candidate_state = Some(state_at_h.clone());
        }
        let results: Vec<EvidenceAcceptanceRow> = res_stmt
            .query_map(params![&item.evidence_id, watermark], |r| {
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

/// Resolve the run's active spec `(revision, sha256)` at committed watermark `watermark`.
fn run_spec_at_h(
    conn: &Connection,
    project_id: &str,
    run_id: &str,
    watermark: i64,
    current_max: i64,
    live_revision: Option<i64>,
    live_spec_sha: Option<String>,
) -> Result<(Option<i64>, Option<String>), PersistError> {
    if watermark == current_max {
        return Ok((live_revision, live_spec_sha));
    }
    let at_or_before: Option<(Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT json_extract(payload_json, '$.spec_revision'), json_extract(payload_json, '$.spec_sha256') \
             FROM events \
             WHERE run_id = ?1 AND kind = 'spec.changed' AND seq <= ?2 \
             ORDER BY seq DESC LIMIT 1",
            params![run_id, watermark],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    if let Some((Some(rev), Some(sha))) = at_or_before {
        return Ok((Some(rev), Some(sha)));
    }
    // Check if the first spec.changed after H tells us what revision preceded it.
    let first_after: Option<Option<i64>> = conn
        .query_row(
            "SELECT json_extract(payload_json, '$.from') \
             FROM events \
             WHERE run_id = ?1 AND kind = 'spec.changed' AND seq > ?2 \
             ORDER BY seq ASC LIMIT 1",
            params![run_id, watermark],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    match first_after {
        Some(Some(prev_rev)) => {
            let prev_sha: Option<String> = conn
                .query_row(
                    "SELECT sha256 FROM specs WHERE project_id = ?1 AND revision = ?2",
                    params![project_id, prev_rev],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sqlite_error)?;
            Ok((Some(prev_rev), prev_sha))
        }
        Some(None) => Ok((None, None)),
        None => Ok((live_revision, live_spec_sha)),
    }
}

/// Reconstruct each candidate's state for `run_id` at committed watermark `watermark`.
fn candidate_states_at_h(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
    current_max: i64,
) -> Result<HashMap<String, String>, PersistError> {
    let mut live: HashMap<String, String> = conn
        .prepare("SELECT candidate_id, state FROM candidates WHERE run_id = ?1")
        .map_err(sqlite_error)?
        .query_map(params![run_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sqlite_error)?
        .collect::<Result<HashMap<_, _>, _>>()
        .map_err(sqlite_error)?;
    if watermark == current_max {
        return Ok(live);
    }

    let sql = format!(
        "SELECT e.seq, e.kind, e.payload_json \
         FROM events e \
         WHERE {} \
           AND e.seq <= ?2 \
           AND e.kind IN ( \
             'candidate.frozen', 'verification.round_opened', \
             'candidate.accepted', 'candidate.rejected', 'evidence.recorded' \
           ) \
         ORDER BY e.seq ASC",
        super::hold::of_run("e", "?1")
    );
    let mut stmt = conn.prepare(&sql).map_err(sqlite_error)?;
    let mut rows = stmt
        .query(params![run_id, watermark])
        .map_err(sqlite_error)?;
    let mut reconstructed: HashMap<String, (i64, String)> = HashMap::new();
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        let seq: i64 = row.get(0).map_err(sqlite_error)?;
        let kind: String = row.get(1).map_err(sqlite_error)?;
        let raw: String = row.get(2).map_err(sqlite_error)?;
        let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        match kind.as_str() {
            "candidate.frozen" => {
                if let Some(superseded) = payload["superseded"].as_array() {
                    for s in superseded {
                        if let Some(sid) = s.as_str()
                            && matches!(
                                reconstructed.get(sid).map(|(_, st)| st.as_str()),
                                Some("FROZEN" | "VERIFYING" | "ACCEPTED")
                            )
                        {
                            reconstructed.insert(sid.to_owned(), (seq, "STALE".to_owned()));
                        }
                    }
                }
                if let Some(cid) = payload["candidate_id"].as_str() {
                    reconstructed.insert(cid.to_owned(), (seq, "FROZEN".to_owned()));
                }
            }
            "verification.round_opened" => {
                if let Some(cid) = payload["candidate_id"].as_str()
                    && reconstructed.get(cid).map(|(_, st)| st.as_str()) == Some("FROZEN")
                {
                    reconstructed.insert(cid.to_owned(), (seq, "VERIFYING".to_owned()));
                }
            }
            "candidate.accepted" => {
                if let Some(cid) = payload["candidate_id"].as_str() {
                    reconstructed.insert(cid.to_owned(), (seq, "ACCEPTED".to_owned()));
                }
            }
            "candidate.rejected" => {
                if let Some(cid) = payload["candidate_id"].as_str() {
                    reconstructed.insert(cid.to_owned(), (seq, "REJECTED".to_owned()));
                }
            }
            "evidence.recorded" if payload["outcome"].as_str() == Some("INVALID") => {
                let cid = payload["candidate_id"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| {
                        let ev_id = payload["evidence_id"]
                            .as_str()
                            .or_else(|| payload["record_id"].as_str())?;
                        conn.query_row(
                            "SELECT candidate_id FROM evidence WHERE evidence_id = ?1",
                            params![ev_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten()
                    });
                if let Some(cid) = cid {
                    reconstructed.insert(cid, (seq, "INVALID".to_owned()));
                }
            }
            _ => {}
        }
    }
    drop(rows);
    drop(stmt);

    // Apply per-candidate stale judgments committed at seq <= watermark via recovery's id lookup.
    for cid in live.keys() {
        if let Some(stale_seq) = super::recovery::judgment_seq(conn, cid, run_id)?
            && stale_seq <= watermark
        {
            match reconstructed.get(cid) {
                Some((_, st)) if st == "INVALID" => {}
                Some((prev_seq, _)) if *prev_seq > stale_seq => {}
                _ => {
                    reconstructed.insert(cid.clone(), (stale_seq, "STALE".to_owned()));
                }
            }
        }
    }
    for (cid, (_, state)) in reconstructed {
        live.insert(cid, state);
    }
    Ok(live)
}

#[cfg(test)]
mod tests;
