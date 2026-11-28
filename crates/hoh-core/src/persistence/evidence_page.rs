//! Read-only paginated evidence queries (CR-028 §2, OpenAPI `listEvidence`, DC-M4T03S5a).

use super::candidates::{CandidateTransition, apply_transition};
use super::pages::{Cursor, QueryError, QueryStats, query_digest};
use super::query_sql::{StmtId, stmt};
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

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
/// Maximum `evidence` index entries visited per page before returning a window-end continuation
/// cursor (DC-M4T03S5a Rule 2, M4T03S5-401).
const EVIDENCE_WINDOW_ENTRIES: usize = 512;

struct RawEvidenceRow {
    rowid: i64,
    evidence_id: String,
    candidate_id: String,
    cand_run_id: Option<String>,
    cand_state: Option<String>,
    attempt_id: String,
    task_id: Option<String>,
    task_run_id: Option<String>,
    check_id: String,
    kind: String,
    outcome: String,
    mode: String,
    created_at: String,
    artifact: Option<EvidenceArtifactRef>,
}

struct RawAcceptanceRow {
    ac_id: String,
    test_id: Option<String>,
    spec_id: String,
    spec_revision: i64,
    status: String,
    reason: Option<String>,
}

pub(super) fn query(
    conn: &Connection,
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<EvidencePage, QueryError> {
    query_with_stats(conn, run_id, candidate_id, test_id, limit, cursor).map(|(p, _)| p)
}

pub(super) fn query_with_stats(
    conn: &Connection,
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<(EvidencePage, QueryStats), QueryError> {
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
) -> Result<(EvidencePage, QueryStats), QueryError> {
    let mut stats = QueryStats::default();
    let run_spec: Option<(String, Option<i64>, Option<String>)> = stats.query_row_optional(
        conn,
        "SELECT r.project_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id \
         WHERE r.run_id = ?1",
        params![run_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let Some((project_id, live_revision, live_spec_sha)) = run_spec else {
        return Err(QueryError::RunNotFound(run_id.to_owned()));
    };

    let current_max: i64 =
        stats.query_row(conn, "SELECT coalesce(max(seq), 0) FROM events", [], |r| {
            r.get(0)
        })?;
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
        &mut stats,
    )?;

    let current_candidate = current_candidate_at_h(
        conn,
        run_id,
        watermark,
        current_max,
        current_spec_sha.as_deref(),
        &mut stats,
    )?;

    // Row order follows evidence.recorded commit order. The two producing scopes are the
    // run and project-scoped recovery Records. Each frontier is an exact indexed seek at H;
    // their maximum covers every visible row of this run without consulting future rows.
    let mut max_evidence_rowid = 0;
    for scope in [Some(run_id), None] {
        let mut statement = stmt(conn, StmtId::EvidenceFrontier)?;
        let rowid: Option<i64> = statement
            .query_row(params![scope, watermark], |r| r.get(0))
            .optional()
            .map_err(sqlite_error)?;
        stats.record_stmt(&statement);
        max_evidence_rowid = max_evidence_rowid.max(rowid.unwrap_or(0));
    }
    if after_rowid >= max_evidence_rowid {
        return Ok((
            EvidencePage {
                items: Vec::new(),
                next_cursor: None,
                watermark,
            },
            stats,
        ));
    }

    // Bounded indexed seek window on `evidence.rowid` (INTEGER PRIMARY KEY range seek, zero
    // fullscan steps, zero correlated subqueries over `events`).
    let window_cap = EVIDENCE_WINDOW_ENTRIES.max(limit.saturating_add(1));
    let mut selected: Vec<(i64, EvidenceItem)> = Vec::with_capacity(limit);
    let mut scan_after = after_rowid;
    let mut entries_visited: usize = 0;
    let mut batch_win: usize = limit.saturating_add(1).min(window_cap);
    let mut cursor_pos: Option<i64> = None;

    // Per-page caches so repeated candidates / rounds never re-query the DB.
    let mut frozen_seq_cache: HashMap<String, Option<i64>> = HashMap::new();
    let mut cand_state_cache: HashMap<String, String> = HashMap::new();
    let mut round_published_cache: HashMap<String, HashSet<String>> = HashMap::new();

    const WINDOW_SQL: &str = "\
        SELECT e.rowid, e.evidence_id, e.candidate_id, c.run_id, c.state, \
               e.attempt_id, p.task_id, t.run_id, e.check_id, e.kind, e.outcome, e.mode, e.created_at, \
               a.artifact_id, a.sha256, a.path, a.bytes, a.mime \
        FROM evidence e \
        LEFT JOIN candidates c ON c.candidate_id = e.candidate_id \
        LEFT JOIN attempts p ON p.attempt_id = e.attempt_id \
        LEFT JOIN tasks t ON t.task_id = p.task_id \
        LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id \
        WHERE e.rowid > ?1 AND e.rowid <= ?3 \
        ORDER BY e.rowid ASC \
        LIMIT ?2";

    while cursor_pos.is_none() && scan_after < max_evidence_rowid && entries_visited < window_cap {
        let rem = window_cap - entries_visited;
        let take = batch_win.min(rem);
        let batch: Vec<RawEvidenceRow> = {
            let mut stmt = conn.prepare_cached(WINDOW_SQL).map_err(sqlite_error)?;
            let out = stmt
                .query_map(
                    params![
                        scan_after,
                        i64::try_from(take).unwrap_or(512),
                        max_evidence_rowid
                    ],
                    |r| {
                        let artifact_id: Option<String> = r.get(13)?;
                        let artifact = match artifact_id {
                            Some(id) => Some(EvidenceArtifactRef {
                                artifact_id: id,
                                sha256: r.get(14)?,
                                path: r.get(15)?,
                                bytes: r.get(16)?,
                                mime: r.get(17)?,
                            }),
                            None => None,
                        };
                        Ok(RawEvidenceRow {
                            rowid: r.get(0)?,
                            evidence_id: r.get(1)?,
                            candidate_id: r.get(2)?,
                            cand_run_id: r.get(3)?,
                            cand_state: r.get(4)?,
                            attempt_id: r.get(5)?,
                            task_id: r.get(6)?,
                            task_run_id: r.get(7)?,
                            check_id: r.get(8)?,
                            kind: r.get(9)?,
                            outcome: r.get(10)?,
                            mode: r.get(11)?,
                            created_at: r.get(12)?,
                            artifact,
                        })
                    },
                )
                .map_err(sqlite_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sqlite_error)?;
            stats.record_stmt(&stmt);
            out
        };

        let fetched = batch.len();
        if fetched == 0 {
            break;
        }

        let mut overflowed = false;
        for row in batch {
            entries_visited += 1;
            scan_after = row.rowid;

            // 1. Run & candidate_id filter (all from O(1) PK joins).
            let belongs_to_run = row.cand_run_id.as_deref() == Some(run_id)
                || (row.cand_state.is_none() && row.task_run_id.as_deref() == Some(run_id));
            if !belongs_to_run {
                continue;
            }
            if let Some(want_cand) = candidate_id
                && row.candidate_id != want_cand
            {
                continue;
            }

            // 2. If test_id filter is active, fetch acceptance_results first (via
            //    `acceptance_results_evidence` index) so non-matching rows skip event lookups.
            let raw_acc = fetch_acceptance_rows(conn, &row.evidence_id, &mut stats)?;
            if let Some(want_tid) = test_id
                && !raw_acc
                    .iter()
                    .any(|ar| ar.test_id.as_deref() == Some(want_tid))
            {
                continue;
            }

            // 3. Watermark H visibility and deferred-row check via O(1) UNIQUE event_id lookup
            //    (`child_id(evidence_id, "evidence")`, the sole production writer).
            let (visible_at_h, deferred_rows) = evidence_visibility_at_h(
                conn,
                &row.evidence_id,
                &row.candidate_id,
                watermark,
                &mut frozen_seq_cache,
                &mut stats,
            )?;
            if !visible_at_h {
                continue;
            }

            let rows_published_at_h = if !deferred_rows || raw_acc.is_empty() {
                true
            } else {
                is_deferred_evidence_published_at_h(
                    conn,
                    &row.evidence_id,
                    &row.candidate_id,
                    row.task_id.as_deref(),
                    watermark,
                    &mut round_published_cache,
                    &mut stats,
                )?
            };

            if test_id.is_some() && !rows_published_at_h {
                continue;
            }

            stats.rows_read += 1;
            if selected.len() >= limit {
                cursor_pos = selected.last().map(|(rid, _)| *rid);
                overflowed = true;
                break;
            }

            // 4. Per-candidate state at H (O(1) per distinct candidate on the returned page;
            //    never scans full run history).
            let resolved_state = match row.cand_state.as_deref() {
                None => None,
                Some(live_state) if watermark == current_max => Some(live_state.to_owned()),
                Some(live_state) => {
                    if let Some(cached) = cand_state_cache.get(&row.candidate_id) {
                        Some(cached.clone())
                    } else {
                        let st = reconstruct_candidate_state_at_h(
                            conn,
                            run_id,
                            &row.candidate_id,
                            live_state,
                            watermark,
                            &mut frozen_seq_cache,
                            &mut stats,
                        )?;
                        cand_state_cache.insert(row.candidate_id.clone(), st.clone());
                        Some(st)
                    }
                }
            };

            let visible_acc = if rows_published_at_h {
                raw_acc
            } else {
                Vec::new()
            };
            let results: Vec<EvidenceAcceptanceRow> = visible_acc
                .into_iter()
                .map(|ar| {
                    let stale = Some(ar.spec_revision) != current_revision
                        || resolved_state.as_deref() == Some("STALE");
                    let orphan = matches!(ar.status.as_str(), "PASS" | "DEGRADED")
                        && (current_candidate.as_deref() != Some(row.candidate_id.as_str())
                            || Some(ar.spec_revision) != current_revision);
                    EvidenceAcceptanceRow {
                        ac_id: ar.ac_id,
                        test_id: ar.test_id,
                        spec_id: ar.spec_id,
                        spec_revision: ar.spec_revision,
                        status: ar.status,
                        reason: ar.reason,
                        stale,
                        orphan,
                    }
                })
                .collect();

            let (spec_id, spec_revision) = match results.first() {
                Some(first) => (Some(first.spec_id.clone()), Some(first.spec_revision)),
                None => (None, None),
            };
            // Single deterministic diagnostic label (CR-028 AC-013-03 precedence: broken -> stale -> orphan -> current).
            let diagnostic = if resolved_state.is_none() || row.artifact.is_none() {
                "broken".to_owned()
            } else if resolved_state.as_deref() == Some("STALE") || results.iter().any(|r| r.stale)
            {
                "stale".to_owned()
            } else if current_candidate.as_deref() != Some(row.candidate_id.as_str())
                || results.iter().any(|r| r.orphan)
            {
                "orphan".to_owned()
            } else {
                "current".to_owned()
            };

            selected.push((
                row.rowid,
                EvidenceItem {
                    evidence_id: row.evidence_id,
                    candidate_id: row.candidate_id,
                    candidate_state: resolved_state,
                    attempt_id: row.attempt_id,
                    check_id: row.check_id,
                    kind: row.kind,
                    outcome: row.outcome,
                    mode: row.mode,
                    created_at: row.created_at,
                    spec_id,
                    spec_revision,
                    artifact: row.artifact,
                    results,
                    diagnostic,
                },
            ));
        }

        if overflowed {
            break;
        }
        if fetched < take {
            break;
        }
        if entries_visited >= window_cap && scan_after < max_evidence_rowid {
            cursor_pos = Some(scan_after);
            break;
        }
        batch_win = (batch_win * 2).min(window_cap);
    }

    let next_cursor = cursor_pos.map(|rowid| {
        Cursor {
            route: ROUTE.to_owned(),
            run: Some(run_id.to_owned()),
            query_digest: digest,
            h: watermark,
            generation: 0,
            position: rowid.to_string(),
        }
        .encode()
    });

    Ok((
        EvidencePage {
            items: selected.into_iter().map(|(_, item)| item).collect(),
            next_cursor,
            watermark,
        },
        stats,
    ))
}

fn fetch_acceptance_rows(
    conn: &Connection,
    evidence_id: &str,
    stats: &mut QueryStats,
) -> Result<Vec<RawAcceptanceRow>, PersistError> {
    let mut stmt = conn
        .prepare_cached(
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
    let rows = stmt
        .query_map(params![evidence_id], |r| {
            Ok(RawAcceptanceRow {
                ac_id: r.get(0)?,
                test_id: r.get(1)?,
                spec_id: r.get(2)?,
                spec_revision: r.get(3)?,
                status: r.get(4)?,
                reason: r.get(5)?,
            })
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    stats.record_stmt(&stmt);
    Ok(rows)
}

/// O(1) UNIQUE `event_id` lookup for `evidence.recorded` (`child_id(evidence_id, "evidence")`),
/// falling back to `child_id(candidate_id, "frozen")` when a fixture has no `evidence.recorded` row.
fn evidence_visibility_at_h(
    conn: &Connection,
    evidence_id: &str,
    candidate_id: &str,
    watermark: i64,
    frozen_seq_cache: &mut HashMap<String, Option<i64>>,
    stats: &mut QueryStats,
) -> Result<(bool, bool), PersistError> {
    let ev_eid = child_id(evidence_id, "evidence");
    let found: Option<(i64, bool)> = stats.query_row_optional(
        conn,
        "SELECT seq, coalesce(json_extract(payload_json, '$.deferred_rows') = 1, 0) \
         FROM events WHERE event_id = ?1 AND kind = 'evidence.recorded'",
        params![ev_eid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let Some((seq, deferred)) = found {
        return Ok((seq <= watermark, deferred));
    }
    let frozen_seq = lookup_candidate_frozen_seq(conn, candidate_id, frozen_seq_cache, stats)?;
    Ok((frozen_seq.unwrap_or(0) <= watermark, false))
}

fn lookup_candidate_frozen_seq(
    conn: &Connection,
    candidate_id: &str,
    cache: &mut HashMap<String, Option<i64>>,
    stats: &mut QueryStats,
) -> Result<Option<i64>, PersistError> {
    if let Some(&cached) = cache.get(candidate_id) {
        return Ok(cached);
    }
    let eid = child_id(candidate_id, "frozen");
    let seq: Option<i64> = stats.query_row_optional(
        conn,
        "SELECT seq FROM events WHERE event_id = ?1 AND kind = 'candidate.frozen'",
        params![eid],
        |r| r.get(0),
    )?;
    cache.insert(candidate_id.to_owned(), seq);
    Ok(seq)
}

/// O(1) lookup of `verification.round_closed` at `seq <= watermark` via UNIQUE `event_id = child_id(round_id, "closed")`.
fn is_deferred_evidence_published_at_h(
    conn: &Connection,
    evidence_id: &str,
    candidate_id: &str,
    task_id: Option<&str>,
    watermark: i64,
    cache: &mut HashMap<String, HashSet<String>>,
    stats: &mut QueryStats,
) -> Result<bool, PersistError> {
    let mut candidate_rounds: Vec<String> = Vec::with_capacity(5);
    if let Some(tid) = task_id
        && let Some(rid) = tid
            .strip_suffix("/task/qa")
            .or_else(|| tid.strip_suffix("/task/reviewer"))
    {
        candidate_rounds.push(rid.to_owned());
    }
    if candidate_rounds.is_empty() {
        for n in 1..=4 {
            candidate_rounds.push(child_id(candidate_id, &format!("round/{n}")));
        }
    }
    for round_id in candidate_rounds {
        if let Some(published) = cache.get(&round_id) {
            if published.contains(evidence_id) {
                return Ok(true);
            }
            continue;
        }
        let closed_eid = child_id(&round_id, "closed");
        let raw: Option<String> = stats.query_row_optional(
            conn,
            "SELECT payload_json FROM events \
             WHERE event_id = ?1 AND kind = 'verification.round_closed' AND seq <= ?2",
            params![closed_eid, watermark],
            |r| r.get(0),
        )?;
        let mut set = HashSet::new();
        if let Some(raw_json) = raw {
            stats.payloads_decoded += 1;
            if let Ok(p) = serde_json::from_str::<Value>(&raw_json)
                && let Some(arr) = p["published"].as_array()
            {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        set.insert(s.to_owned());
                    }
                }
            }
        }
        let hit = set.contains(evidence_id);
        cache.insert(round_id, set);
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Resolve the run's active spec `(revision, sha256)` at committed watermark `watermark` in O(1)
/// indexed seeks via `events_run_kind(run_id, 'spec.changed', seq)`.
#[allow(clippy::too_many_arguments)]
fn run_spec_at_h(
    conn: &Connection,
    project_id: &str,
    run_id: &str,
    watermark: i64,
    current_max: i64,
    live_revision: Option<i64>,
    live_spec_sha: Option<String>,
    stats: &mut QueryStats,
) -> Result<(Option<i64>, Option<String>), PersistError> {
    if watermark == current_max {
        return Ok((live_revision, live_spec_sha));
    }
    let at_or_before: Option<(Option<i64>, Option<String>)> = stats.query_row_optional(
        conn,
        "SELECT json_extract(payload_json, '$.spec_revision'), json_extract(payload_json, '$.spec_sha256') \
         FROM events \
         WHERE run_id = ?1 AND kind = 'spec.changed' AND seq <= ?2 \
         ORDER BY seq DESC LIMIT 1",
        params![run_id, watermark],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let Some((Some(rev), Some(sha))) = at_or_before {
        return Ok((Some(rev), Some(sha)));
    }
    // Check if the first spec.changed after H tells us what revision preceded it.
    let first_after: Option<Option<i64>> = stats.query_row_optional(
        conn,
        "SELECT json_extract(payload_json, '$.from') \
         FROM events \
         WHERE run_id = ?1 AND kind = 'spec.changed' AND seq > ?2 \
         ORDER BY seq ASC LIMIT 1",
        params![run_id, watermark],
        |r| r.get(0),
    )?;
    match first_after {
        Some(Some(prev_rev)) => {
            let prev_sha: Option<String> = stats.query_row_optional(
                conn,
                "SELECT sha256 FROM specs WHERE project_id = ?1 AND revision = ?2",
                params![project_id, prev_rev],
                |r| r.get(0),
            )?;
            Ok((Some(prev_rev), prev_sha))
        }
        Some(None) => Ok((None, None)),
        None => Ok((live_revision, live_spec_sha)),
    }
}

/// Resolve the run's current candidate at watermark `watermark` in O(1) indexed seeks via
/// `events_run_kind(run_id, 'candidate.frozen', seq <= H) ORDER BY seq DESC LIMIT 1`.
fn current_candidate_at_h(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
    current_max: i64,
    current_spec_sha: Option<&str>,
    stats: &mut QueryStats,
) -> Result<Option<String>, PersistError> {
    let latest_frozen_raw: Option<String> = stats.query_row_optional(
        conn,
        "SELECT payload_json FROM events \
         WHERE run_id = ?1 AND kind = 'candidate.frozen' AND seq <= ?2 \
         ORDER BY seq DESC LIMIT 1",
        params![run_id, watermark],
        |r| r.get(0),
    )?;
    if let Some(raw) = latest_frozen_raw {
        stats.payloads_decoded += 1;
        if let Ok(p) = serde_json::from_str::<Value>(&raw)
            && let Some(cid) = p["candidate_id"].as_str()
        {
            let sha: Option<String> = stats.query_row_optional(
                conn,
                "SELECT spec_sha256 FROM candidates WHERE candidate_id = ?1",
                params![cid],
                |r| r.get(0),
            )?;
            return Ok(sha
                .filter(|s| current_spec_sha == Some(s.as_str()))
                .map(|_| cid.to_owned()));
        }
    }
    // Fixture fallback when candidates exist without `candidate.frozen` events: O(1) seek on
    // `candidates_run(run_id, created_at)`.
    let latest_row: Option<(String, String)> = stats.query_row_optional(
        conn,
        "SELECT candidate_id, spec_sha256 FROM candidates \
         WHERE run_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![run_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some((cid, sha)) = latest_row else {
        return Ok(None);
    };
    if watermark < current_max {
        let frozen_seq: Option<i64> = stats.query_row_optional(
            conn,
            "SELECT seq FROM events WHERE event_id = ?1 AND kind = 'candidate.frozen'",
            params![child_id(&cid, "frozen")],
            |r| r.get(0),
        )?;
        if frozen_seq.is_some_and(|s| s > watermark) {
            return Ok(None);
        }
    }
    Ok((current_spec_sha == Some(sha.as_str())).then_some(cid))
}

/// Reconstruct ONE candidate's state at watermark `watermark` using ONLY bounded O(1) per-candidate
/// indexed lookups and the shared production transition rule `candidates::apply_transition`
/// (DC-M4T03S5a Rules 3 & 4, M4T03S5-302).
fn reconstruct_candidate_state_at_h(
    conn: &Connection,
    run_id: &str,
    candidate_id: &str,
    live_state: &str,
    watermark: i64,
    frozen_seq_cache: &mut HashMap<String, Option<i64>>,
    stats: &mut QueryStats,
) -> Result<String, PersistError> {
    let frozen_seq = lookup_candidate_frozen_seq(conn, candidate_id, frozen_seq_cache, stats)?;
    let Some(frozen_seq) = frozen_seq.filter(|&s| s <= watermark) else {
        return Ok(live_state.to_owned());
    };

    let mut transitions: Vec<(i64, CandidateTransition)> = Vec::with_capacity(8);
    transitions.push((frozen_seq, CandidateTransition::Frozen));

    // 1. Canonical per-candidate lifecycle events via UNIQUE `events(event_id)` index.
    let round1_opened_eid = child_id(&child_id(candidate_id, "round/1"), "opened");
    let accepted_eid = child_id(candidate_id, "accepted");
    let rejected_eid = child_id(candidate_id, "rejected");
    let (stale_eid, stale_kind) = super::recovery::judgment(candidate_id);

    let mut found_round_open = false;
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, event_id, kind, run_id, payload_json FROM events \
                 WHERE event_id IN (?1, ?2, ?3, ?4) AND seq <= ?5 \
                 ORDER BY seq ASC",
            )
            .map_err(sqlite_error)?;
        let rows: Vec<(i64, String, String, Option<String>, String)> = stmt
            .query_map(
                params![
                    round1_opened_eid,
                    accepted_eid,
                    rejected_eid,
                    stale_eid,
                    watermark
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&stmt);
        for (seq, eid, kind, ev_run, raw) in rows {
            if eid == round1_opened_eid && kind == "verification.round_opened" {
                found_round_open = true;
                transitions.push((seq, CandidateTransition::RoundOpened));
            } else if eid == accepted_eid && kind == "candidate.accepted" {
                transitions.push((seq, CandidateTransition::Accepted));
            } else if eid == rejected_eid && kind == "candidate.rejected" {
                transitions.push((seq, CandidateTransition::Rejected));
            } else if eid == stale_eid && kind == stale_kind.as_str() {
                let belongs = match ev_run.as_deref() {
                    Some(r) => r == run_id,
                    None => {
                        stats.payloads_decoded += 1;
                        serde_json::from_str::<Value>(&raw)
                            .ok()
                            .and_then(|v| v["run_id"].as_str().map(|s| s == run_id))
                            .unwrap_or(false)
                    }
                };
                if belongs {
                    stats.payloads_decoded += 1;
                    let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                    let transition = if payload["reason"] == "evidence_unrecoverable" {
                        CandidateTransition::EvidenceUnrecoverable
                    } else {
                        CandidateTransition::SupersededOrStale
                    };
                    transitions.push((seq, transition));
                }
            }
        }
    }

    // 2. Bounded O(1) fallback for synthetic fixtures with non-canonical `verification.round_opened`
    //    event_id right after `candidate.frozen` (e.g. `round-1/open`).
    if !found_round_open {
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, payload_json FROM events \
                 WHERE run_id = ?1 AND kind = 'verification.round_opened' AND seq > ?2 AND seq <= ?3 \
                 ORDER BY seq ASC LIMIT 4",
            )
            .map_err(sqlite_error)?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(params![run_id, frozen_seq, watermark], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&stmt);
        for (seq, raw) in rows {
            stats.payloads_decoded += 1;
            if let Ok(p) = serde_json::from_str::<Value>(&raw)
                && p["candidate_id"].as_str() == Some(candidate_id)
            {
                transitions.push((seq, CandidateTransition::RoundOpened));
                break;
            }
        }
    }

    // 3. Earliest newer `candidate.frozen` on the same run in `(frozen_seq, watermark]` supersedes
    //    this candidate if it is still in `('FROZEN', 'VERIFYING', 'ACCEPTED')` (1 O(1) index seek).
    let next_freeze_seq: Option<i64> = stats.query_row_optional(
        conn,
        "SELECT seq FROM events \
         WHERE run_id = ?1 AND kind = 'candidate.frozen' AND seq > ?2 AND seq <= ?3 \
         ORDER BY seq ASC LIMIT 1",
        params![run_id, frozen_seq, watermark],
        |r| r.get(0),
    )?;
    if let Some(sup_seq) = next_freeze_seq {
        transitions.push((sup_seq, CandidateTransition::SupersededOrStale));
    }

    // 4. `INVALID` is a terminal state (`evidence.rs`): a candidate whose live state is not
    //    `INVALID` was never `INVALID` at any `H <= current_max` (including a `REJECTED` candidate
    //    that received late `INVALID` evidence, M4T03S5-302). Only when `live_state == "INVALID"`
    //    do we look up its earliest `INVALID` evidence seq.
    if live_state == "INVALID" {
        let inv_ev_id: Option<String> = stats.query_row_optional(
            conn,
            "SELECT evidence_id FROM evidence \
             WHERE candidate_id = ?1 AND outcome = 'INVALID' \
             ORDER BY rowid ASC LIMIT 1",
            params![candidate_id],
            |r| r.get(0),
        )?;
        if let Some(ev_id) = inv_ev_id {
            let inv_seq: Option<i64> = stats.query_row_optional(
                conn,
                "SELECT seq FROM events WHERE event_id = ?1 AND kind = 'evidence.recorded' AND seq <= ?2",
                params![child_id(&ev_id, "evidence"), watermark],
                |r| r.get(0),
            )?;
            if let Some(seq) = inv_seq {
                transitions.push((seq, CandidateTransition::InvalidEvidence));
            }
        }
    }

    transitions.sort_by_key(|(seq, _)| *seq);
    let mut state: Option<&'static str> = None;
    for (_, ev) in transitions {
        state = apply_transition(state, ev);
    }
    Ok(state.unwrap_or(live_state).to_owned())
}

#[cfg(test)]
mod tests;
