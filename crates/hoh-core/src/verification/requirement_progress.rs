//! Requirement progress for `getRun.projection.progress` (CR-028 §3, AC-014-02).
//!
//! One pure aggregation. The host calls it inside the getRun read transaction; unit tests call the same function.
//! Labels are the acceptance display projection ([`super::acceptance::Label`]). This module does not reimplement the
//! gate: a compliant DEGRADED is already [`Label::Degraded`], and a non-degradable DEGRADED row has already become
//! [`Label::Fail`].
//!
//! `complete` is not a ProgressProjection field. It is false when there is no approved spec, so 0/0 is not 100%, and
//! serde skips it.

use super::acceptance::Label;
use super::issues::{self, Judged};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Where an acceptance-shaped fact came from. Only [`FactSource::Acceptance`] on the current spec can move a count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactSource {
    /// An acceptance row of this candidate under the current spec.
    Acceptance,
    /// A PASS recorded against an older spec. Never counts.
    OldSpec,
    /// A `spec_review` PASS. Never counts.
    SpecReview,
    /// A TaskResult COMPLETED. Never counts.
    TaskResultCompleted,
}

/// One fact about an AC. Repeated facts for the same `ac_id` count once; disagreeing labels count as neither.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcFact {
    pub ac_id: String,
    pub label: Label,
    pub source: FactSource,
}

/// One requirement of the current approved spec, with the facts the caller chose to show the aggregator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementInput {
    pub requirement_id: String,
    /// `release_class == "degradable"`.
    pub degradable: bool,
    /// Some task of this run lists the requirement. Out of scope stays in the denominator only.
    pub in_task_scope: bool,
    pub acs: Vec<AcFact>,
}

/// One issue of the run, as stored, plus the state function's judgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueInput {
    pub issue_id: String,
    /// Stored column: `OPEN`, `RESOLVED` or `REOPENED`.
    pub stored_state: String,
    pub judged: Judged,
}

/// The run's latest candidate. `n` moves only when `state == "ACCEPTED"` and `matches_current_spec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateInput {
    pub candidate_id: String,
    pub state: String,
    /// The candidate's spec identity matches the bound spec. A mismatch is a spec change: `n` is 0, the id stays.
    pub matches_current_spec: bool,
}

/// Everything the aggregation reads. No I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressInput {
    pub spec_id: Option<String>,
    pub spec_revision: Option<i64>,
    pub candidate: Option<CandidateInput>,
    pub requirements: Vec<RequirementInput>,
    /// Unique by `issue_id` (first one wins). Counted even when there is no spec.
    pub issues: Vec<IssueInput>,
    /// Requirement ids of the previous approved spec revision of the same project.
    /// `None` (no earlier approved revision, including the first approval) is 0 added and 0 removed, not "everything
    /// is new". `Some` is the set difference against the current spec. Ignored when there is no current spec.
    pub previous_requirement_ids: Option<BTreeSet<String>>,
}

/// CR-028 `ProgressProjection` plus `complete`, which the wire object omits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementProgress {
    pub spec_id: Option<String>,
    pub spec_revision: Option<i64>,
    pub candidate_id: Option<String>,
    pub requirements_total: i64,
    pub requirements_accepted: i64,
    pub requirements_degraded: i64,
    pub issues_open: i64,
    pub issues_reopened: i64,
    pub scope_added: i64,
    pub scope_removed: i64,
    /// False when there is no approved spec. Not serialized.
    #[serde(skip)]
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bucket {
    Accepted,
    Degraded,
    Neither,
}

/// Aggregate requirement progress. Same function the host uses for `getRun.projection.progress`.
pub fn aggregate(input: &ProgressInput) -> RequirementProgress {
    let has_spec = input.spec_id.is_some();
    let candidate_counts = input
        .candidate
        .as_ref()
        .is_some_and(|c| c.state == "ACCEPTED" && c.matches_current_spec);

    let mut seen_requirements: BTreeSet<&str> = BTreeSet::new();
    let mut current_ids: BTreeSet<String> = BTreeSet::new();
    let mut requirements_total = 0i64;
    let mut requirements_accepted = 0i64;
    let mut requirements_degraded = 0i64;
    if has_spec {
        for requirement in &input.requirements {
            if !seen_requirements.insert(requirement.requirement_id.as_str()) {
                continue;
            }
            current_ids.insert(requirement.requirement_id.clone());
            requirements_total += 1;
            if !candidate_counts || !requirement.in_task_scope {
                continue;
            }
            match classify(requirement) {
                Bucket::Accepted => requirements_accepted += 1,
                Bucket::Degraded => requirements_degraded += 1,
                Bucket::Neither => {}
            }
        }
    }

    let mut seen_issues: BTreeSet<&str> = BTreeSet::new();
    let mut issues_open = 0i64;
    let mut issues_reopened = 0i64;
    for issue in &input.issues {
        if !seen_issues.insert(issue.issue_id.as_str()) {
            continue;
        }
        match effective_issue_state(&issue.stored_state, &issue.judged) {
            Some("OPEN") => issues_open += 1,
            Some("REOPENED") => issues_reopened += 1,
            _ => {}
        }
    }

    let (scope_added, scope_removed) = match (has_spec, &input.previous_requirement_ids) {
        (true, Some(previous)) => (
            count_as_i64(current_ids.difference(previous).count()),
            count_as_i64(previous.difference(&current_ids).count()),
        ),
        _ => (0, 0),
    };
    let complete = has_spec
        && requirements_total > 0
        && requirements_accepted == requirements_total
        && requirements_degraded == 0;

    RequirementProgress {
        spec_id: input.spec_id.clone(),
        spec_revision: if has_spec { input.spec_revision } else { None },
        candidate_id: input.candidate.as_ref().map(|c| c.candidate_id.clone()),
        requirements_total,
        requirements_accepted,
        requirements_degraded,
        issues_open,
        issues_reopened,
        scope_added,
        scope_removed,
        complete,
    }
}

/// Current-spec acceptance facts only. A repeated fact for one AC counts once. Disagreeing labels,
/// a missing AC, or any label that is not an all-PASS (or a compliant all-satisfied DEGRADED) count
/// as neither.
fn classify(req: &RequirementInput) -> Bucket {
    let mut labels: BTreeMap<&str, Label> = BTreeMap::new();
    for fact in &req.acs {
        if fact.source != FactSource::Acceptance {
            continue;
        }
        // get/insert, not `Entry`: matching `BTreeMap::Entry` names `std::alloc::Global`
        // in release MIR, which the glyph inventory refuses as an unlisted external const.
        match labels.get(fact.ac_id.as_str()) {
            Some(existing) if *existing != fact.label => return Bucket::Neither,
            Some(_) => {}
            None => {
                labels.insert(fact.ac_id.as_str(), fact.label);
            }
        }
    }
    if labels.is_empty() {
        return Bucket::Neither;
    }
    if labels.values().all(|label| *label == Label::Pass) {
        return Bucket::Accepted;
    }
    if req.degradable
        && labels.values().all(|label| label.satisfied())
        && labels.values().any(|label| *label == Label::Degraded)
    {
        Bucket::Degraded
    } else {
        Bucket::Neither
    }
}

/// The state function's effective state (`issues::transition`), else the stored state when it is already one of
/// OPEN, RESOLVED or REOPENED. Anything else is not counted.
fn effective_issue_state(stored: &str, judged: &Judged) -> Option<&'static str> {
    if let Some(change) = issues::transition(stored, judged, None) {
        return Some(change.to);
    }
    match stored {
        "OPEN" => Some("OPEN"),
        "RESOLVED" => Some("RESOLVED"),
        "REOPENED" => Some("REOPENED"),
        _ => None,
    }
}

fn count_as_i64(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
