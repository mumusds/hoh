//! The getRun read of CR-028 `projection.progress` (AC-014-02). One call inside `run_projection`'s read
//! transaction. Counts come from [`crate::verification::requirement_progress::aggregate`], the same function the
//! unit tests call. This module only loads the committed facts that function reads.

use super::query_sql::read_sql::ReadSql;
use super::read_handle::Reads;
use super::{AcShown, AcceptanceView, PersistError, sqlite_error};
use crate::verification::acceptance::Label;
use crate::verification::requirement_progress::{
    AcFact, CandidateInput, FactSource, IssueInput, ProgressInput, RequirementInput,
    RequirementProgress, aggregate,
};
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};

/// Requirement progress of run `run_id` at the caller's snapshot. `acceptance` is the view just read in this
/// transaction. Issue counts are the state function's (`issues::judged`), not the stored column alone.
pub(super) fn load(
    conn: &dyn Reads,
    run_id: &str,
    project_id: &str,
    acceptance: &AcceptanceView,
) -> Result<RequirementProgress, PersistError> {
    let issues = judged_issues(conn, run_id)?;
    let Some(spec_id) = acceptance.spec_id.clone() else {
        return Ok(aggregate(&ProgressInput {
            spec_id: None,
            spec_revision: None,
            candidate: acceptance.candidate.as_ref().map(candidate_of),
            requirements: Vec::new(),
            issues,
            previous_requirement_ids: None,
        }));
    };
    // These two statements run for every getRun that has an approved spec, including one that adds or removes nothing.
    let in_scope = task_requirement_ids(conn, run_id)?;
    let revision = super::readiness::revision(conn, &spec_id)?;
    let matches = super::snapshot::latest_matches_spec(conn, run_id, &revision.sha256)?;
    let previous = previous_requirement_ids(conn, project_id, revision.revision)?;
    let labels = effective_labels(&acceptance.acs);
    let requirements = revision
        .requirements
        .into_iter()
        .map(|requirement| RequirementInput {
            in_task_scope: in_scope.contains(&requirement.id),
            degradable: !requirement.required,
            acs: requirement
                .criteria
                .into_iter()
                .map(|criterion| AcFact {
                    label: labels.get(&criterion.id).copied().unwrap_or(Label::NotRun),
                    ac_id: criterion.id,
                    source: FactSource::Acceptance,
                })
                .collect(),
            requirement_id: requirement.id,
        })
        .collect();
    let mut candidate = acceptance.candidate.as_ref().map(candidate_of);
    if let Some(shown) = candidate.as_mut() {
        shown.matches_current_spec = matches;
    }
    Ok(aggregate(&ProgressInput {
        spec_id: Some(spec_id),
        spec_revision: Some(revision.revision),
        candidate,
        requirements,
        issues,
        previous_requirement_ids: previous,
    }))
}

fn candidate_of(candidate: &super::CandidateShown) -> CandidateInput {
    CandidateInput {
        candidate_id: candidate.candidate_id.clone(),
        state: candidate.state.clone(),
        matches_current_spec: false,
    }
}

/// A satisfied label counts only when the acceptance view's chain is current (`AcShown::passing`). A PASS or
/// compliant DEGRADED whose evidence is not current is not a valid acceptance (AC-013-03).
fn effective_labels(acs: &[AcShown]) -> BTreeMap<String, Label> {
    acs.iter()
        .map(|ac| {
            let label = if ac.passing {
                ac.label
            } else if ac.label.satisfied() {
                Label::NotRun
            } else {
                ac.label
            };
            (ac.ac_id.clone(), label)
        })
        .collect()
}

fn judged_issues(conn: &dyn Reads, run_id: &str) -> Result<Vec<IssueInput>, PersistError> {
    Ok(super::issues::judged(conn, run_id)?
        .into_iter()
        .map(|(row, judged)| IssueInput {
            issue_id: row.issue.id,
            stored_state: row.state,
            judged,
        })
        .collect())
}

fn task_requirement_ids(conn: &dyn Reads, run_id: &str) -> Result<BTreeSet<String>, PersistError> {
    let mut statement = conn.statement(ReadSql::ProgressTaskRequirements)?;
    let rows = statement
        .query_map(params![run_id], |row| row.get(0))
        .map_err(sqlite_error)?;
    rows.collect::<Result<_, _>>().map_err(sqlite_error)
}

/// Requirement ids of the previous approved revision of `project_id`, if this revision is not the first.
/// `None` is not an empty set: a first approval adds and removes nothing.
fn previous_requirement_ids(
    conn: &dyn Reads,
    project_id: &str,
    revision: i64,
) -> Result<Option<BTreeSet<String>>, PersistError> {
    let previous: Option<String> = conn
        .statement(ReadSql::PreviousSpec)?
        .query_row(params![project_id, revision], |row| row.get(0))
        .optional()
        .map_err(sqlite_error)?;
    let Some(spec_id) = previous else {
        return Ok(None);
    };
    let mut statement = conn.statement(ReadSql::ResultRequirements)?;
    let rows = statement
        .query_map(params![spec_id], |row| row.get::<_, String>(0))
        .map_err(sqlite_error)?;
    Ok(Some(rows.collect::<Result<_, _>>().map_err(sqlite_error)?))
}
