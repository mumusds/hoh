//! Same-watermark statusline and status-page facts for one `getRun` (REQ-014, REQ-011; CR-028 §3).
//!
//! One call inside `commands::run_projection`'s read transaction. Sibling of the closed
//! `UiProjection` and `ProgressProjection` objects. Reads only committed facts at `watermark`:
//! - `blocked_tasks`: unique `tasks` rows of the Run in state `BLOCKED` (never mixed with Run-level `blocked_reason`).
//! - `started_at` and `budget`: `runs.created_at`/`deadline_at`, `budgets` caps, and latest `budget.risk` events at `seq <= H`.
//! - `git_branch`: read directly from `<repo_path>/.git/HEAD` (or linked worktree `gitdir`); zero subprocesses.
//! - `last_accepted`: newest `candidate.accepted` event at `seq <= H`, with its historical requirement acceptance count
//!   computed under that candidate's own spec via [`crate::verification::requirement_progress::aggregate`].

use super::{PersistError, sqlite_error};
use crate::verification::acceptance::Label;
use crate::verification::requirement_progress::{
    AcFact, CandidateInput, FactSource, ProgressInput, RequirementInput, aggregate,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// `getRun.projection.status`: same-H facts needed by the statusline and status page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatusView {
    pub blocked_tasks: i64,
    pub started_at: String,
    pub git_branch: Option<String>,
    pub budget: BudgetStatusView,
    pub last_accepted: Option<LastAcceptedView>,
}

/// Budget caps, deadline and `budget.risk` events at `seq <= H`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BudgetStatusView {
    pub deadline_at: Option<String>,
    pub caps: Vec<BudgetCapView>,
    pub risks: Vec<BudgetRiskView>,
}

/// One Run-level row from `budgets`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BudgetCapView {
    pub kind: String,
    pub limit: Option<f64>,
    pub used: f64,
    pub reserved: f64,
    pub price_known: bool,
}

/// One `budget.risk` event committed at `seq <= H`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BudgetRiskView {
    pub seq: i64,
    pub kind: String,
    pub used: Value,
    pub limit: Value,
    pub unit: String,
    pub threshold: Option<f64>,
    pub at: String,
}

/// The Run's latest historically `ACCEPTED` candidate at `seq <= H` and its own spec's counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastAcceptedView {
    pub candidate_id: String,
    pub spec_id: String,
    pub spec_revision: i64,
    pub requirements_total: i64,
    pub requirements_accepted: i64,
    pub requirements_degraded: i64,
}

const BLOCKED_TASKS: &str = "SELECT count(*) FROM tasks WHERE run_id = ?1 AND state = 'BLOCKED'";
const RUN_TIMES: &str = "SELECT created_at, deadline_at FROM runs WHERE run_id = ?1";
const BUDGET_CAPS: &str = "SELECT kind, limit_value, used_value, reserved_value, price_known FROM budgets WHERE scope_kind = 'run' AND scope_id = ?1 ORDER BY kind";
const BUDGET_RISKS: &str = "SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'budget.risk' AND seq <= ?2 ORDER BY seq DESC LIMIT 8";
const PROJECT_REPO: &str = "SELECT repo_path FROM projects WHERE project_id = ?1";
const LAST_ACCEPTED_CANDIDATE: &str = "SELECT c.candidate_id, c.spec_sha256 FROM events e JOIN candidates c ON c.candidate_id = json_extract(e.payload_json, '$.candidate_id') AND c.run_id = e.run_id WHERE e.run_id = ?1 AND e.kind = 'candidate.accepted' AND e.seq <= ?2 ORDER BY e.seq DESC LIMIT 1";
const SPEC_BY_SHA: &str = "SELECT spec_id, revision FROM specs WHERE project_id = ?1 AND sha256 = ?2 ORDER BY revision DESC LIMIT 1";
const SPEC_TASK_REQUIREMENTS: &str = "SELECT DISTINCT q.requirement_id FROM task_requirements q JOIN tasks t ON t.task_id = q.task_id WHERE t.run_id = ?1 AND q.spec_id = ?2";
const CANDIDATE_AC_ROWS: &str = "SELECT ar.ac_id, ar.status, e.candidate_id = ar.candidate_id AND e.outcome = ar.status AND a.artifact_id IS NOT NULL FROM acceptance_results ar LEFT JOIN evidence e ON e.evidence_id = ar.evidence_id LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE ar.candidate_id = ?1 AND ar.spec_id = ?2 ORDER BY ar.rowid";

/// Load `projection.status` for `run_id` at `watermark` inside `run_projection`'s read transaction.
pub(super) fn load(
    conn: &Connection,
    run_id: &str,
    project_id: &str,
    watermark: i64,
) -> Result<StatusView, PersistError> {
    let blocked_tasks = blocked_tasks(conn, run_id)?;
    let (started_at, deadline_at) = run_times(conn, run_id)?;
    let caps = budget_caps(conn, run_id)?;
    let risks = budget_risks(conn, run_id, watermark)?;
    let repo_path = project_repo(conn, project_id)?;
    let git_branch = repo_path
        .as_deref()
        .and_then(|p| git_branch_at(Path::new(p)));
    let last_accepted = last_accepted(conn, run_id, project_id, watermark)?;
    Ok(StatusView {
        blocked_tasks,
        started_at,
        git_branch,
        budget: BudgetStatusView {
            deadline_at,
            caps,
            risks,
        },
        last_accepted,
    })
}

fn blocked_tasks(conn: &Connection, run_id: &str) -> Result<i64, PersistError> {
    conn.query_row(BLOCKED_TASKS, params![run_id], |r| r.get(0))
        .map_err(sqlite_error)
}

fn run_times(conn: &Connection, run_id: &str) -> Result<(String, Option<String>), PersistError> {
    conn.query_row(RUN_TIMES, params![run_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sqlite_error)
}

fn budget_caps(conn: &Connection, run_id: &str) -> Result<Vec<BudgetCapView>, PersistError> {
    let mut stmt = conn.prepare(BUDGET_CAPS).map_err(sqlite_error)?;
    let rows = stmt
        .query_map(params![run_id], |r| {
            Ok(BudgetCapView {
                kind: r.get(0)?,
                limit: r.get(1)?,
                used: r.get(2)?,
                reserved: r.get(3)?,
                price_known: r.get(4)?,
            })
        })
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

fn budget_risks(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
) -> Result<Vec<BudgetRiskView>, PersistError> {
    let mut stmt = conn.prepare(BUDGET_RISKS).map_err(sqlite_error)?;
    let rows = stmt
        .query_map(params![run_id, watermark], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sqlite_error)?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, raw, at) = row.map_err(sqlite_error)?;
        let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let kind = payload["kind"].as_str().unwrap_or("unknown").to_owned();
        let unit = payload["unit"].as_str().unwrap_or("").to_owned();
        let threshold = payload["threshold"].as_f64();
        out.push(BudgetRiskView {
            seq,
            kind,
            used: payload["used"].clone(),
            limit: payload["limit"].clone(),
            unit,
            threshold,
            at,
        });
    }
    Ok(out)
}

fn project_repo(conn: &Connection, project_id: &str) -> Result<Option<String>, PersistError> {
    conn.query_row(PROJECT_REPO, params![project_id], |r| r.get(0))
        .optional()
        .map_err(sqlite_error)
}

fn last_accepted(
    conn: &Connection,
    run_id: &str,
    project_id: &str,
    watermark: i64,
) -> Result<Option<LastAcceptedView>, PersistError> {
    let found: Option<(String, String)> = conn
        .query_row(LAST_ACCEPTED_CANDIDATE, params![run_id, watermark], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(sqlite_error)?;
    let Some((candidate_id, spec_sha)) = found else {
        return Ok(None);
    };
    let Some((spec_id, spec_revision)) = spec_by_sha(conn, project_id, &spec_sha)? else {
        return Ok(None);
    };
    let revision = super::readiness::revision(conn, &spec_id)?;
    let in_scope = spec_task_requirements(conn, run_id, &spec_id)?;
    let labels = candidate_ac_rows(conn, &candidate_id, &spec_id)?;
    let requirements = revision
        .requirements
        .into_iter()
        .map(|req| RequirementInput {
            in_task_scope: in_scope.contains(&req.id),
            degradable: !req.required,
            acs: req
                .criteria
                .into_iter()
                .map(|c| AcFact {
                    label: labels.get(&c.id).copied().unwrap_or(Label::NotRun),
                    ac_id: c.id,
                    source: FactSource::Acceptance,
                })
                .collect(),
            requirement_id: req.id,
        })
        .collect();
    let progress = aggregate(&ProgressInput {
        spec_id: Some(spec_id.clone()),
        spec_revision: Some(spec_revision),
        candidate: Some(CandidateInput {
            candidate_id: candidate_id.clone(),
            state: "ACCEPTED".to_owned(),
            matches_current_spec: true,
        }),
        requirements,
        issues: Vec::new(),
        previous_requirement_ids: None,
    });
    Ok(Some(LastAcceptedView {
        candidate_id,
        spec_id,
        spec_revision,
        requirements_total: progress.requirements_total,
        requirements_accepted: progress.requirements_accepted,
        requirements_degraded: progress.requirements_degraded,
    }))
}

fn spec_by_sha(
    conn: &Connection,
    project_id: &str,
    spec_sha: &str,
) -> Result<Option<(String, i64)>, PersistError> {
    conn.query_row(SPEC_BY_SHA, params![project_id, spec_sha], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
    .map_err(sqlite_error)
}

fn spec_task_requirements(
    conn: &Connection,
    run_id: &str,
    spec_id: &str,
) -> Result<BTreeSet<String>, PersistError> {
    let mut stmt = conn.prepare(SPEC_TASK_REQUIREMENTS).map_err(sqlite_error)?;
    let rows = stmt
        .query_map(params![run_id, spec_id], |r| r.get(0))
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

fn candidate_ac_rows(
    conn: &Connection,
    candidate_id: &str,
    spec_id: &str,
) -> Result<BTreeMap<String, Label>, PersistError> {
    let mut stmt = conn.prepare(CANDIDATE_AC_ROWS).map_err(sqlite_error)?;
    let rows = stmt
        .query_map(params![candidate_id, spec_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<bool>>(2)?,
            ))
        })
        .map_err(sqlite_error)?;
    let mut labels = BTreeMap::new();
    for row in rows {
        let (ac_id, status, valid) = row.map_err(sqlite_error)?;
        let parsed = parse_label(&status);
        let effective = if parsed.satisfied() && valid != Some(true) {
            Label::NotRun
        } else {
            parsed
        };
        labels.insert(ac_id, effective);
    }
    Ok(labels)
}

fn parse_label(code: &str) -> Label {
    match code {
        "PASS" => Label::Pass,
        "DEGRADED" => Label::Degraded,
        "FLAKY" => Label::Flaky,
        "FAIL" => Label::Fail,
        "UNKNOWN" => Label::Unknown,
        "BLOCKED" => Label::Blocked,
        "INVALID" => Label::Invalid,
        "STALE" => Label::Stale,
        _ => Label::NotRun,
    }
}

/// Pure filesystem `.git/HEAD` read (supports normal repos and linked worktrees); zero subprocesses.
fn git_branch_at(repo_root: &Path) -> Option<String> {
    let dot_git = repo_root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).ok()?;
        let line = content.lines().next()?.trim();
        let target = line.strip_prefix("gitdir:")?.trim();
        let path = PathBuf::from(target);
        if path.is_absolute() {
            path
        } else {
            repo_root.join(path)
        }
    } else {
        return None;
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let line = head.lines().next()?.trim();
    if let Some(rest) = line.strip_prefix("ref:") {
        let reference = rest.trim();
        let branch = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        return (!branch.is_empty()).then(|| branch.to_owned());
    }
    let short: String = line.chars().take(8).collect();
    (!short.is_empty()).then_some(short)
}
