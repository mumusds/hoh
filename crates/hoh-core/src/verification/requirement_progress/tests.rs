//! AC-014-02 / TEST-014-02. Each test names the mutation it kills. Product behavior, not a mock.

use super::*;
use crate::verification::acceptance::Label;
use std::collections::BTreeSet;

fn ac(id: &str, label: Label, source: FactSource) -> AcFact {
    AcFact {
        ac_id: id.to_owned(),
        label,
        source,
    }
}

fn pass(id: &str) -> AcFact {
    ac(id, Label::Pass, FactSource::Acceptance)
}

fn req(id: &str, degradable: bool, in_scope: bool, acs: Vec<AcFact>) -> RequirementInput {
    RequirementInput {
        requirement_id: id.to_owned(),
        degradable,
        in_task_scope: in_scope,
        acs,
    }
}

fn candidate(state: &str, matches: bool) -> CandidateInput {
    CandidateInput {
        candidate_id: "C1".to_owned(),
        state: state.to_owned(),
        matches_current_spec: matches,
    }
}

fn spec(requirements: Vec<RequirementInput>, state: &str) -> ProgressInput {
    ProgressInput {
        spec_id: Some("spec-r1".to_owned()),
        spec_revision: Some(1),
        candidate: Some(candidate(state, true)),
        requirements,
        issues: Vec::new(),
        previous_requirement_ids: None,
    }
}

fn issue(id: &str, stored: &str, judged: Judged) -> IssueInput {
    IssueInput {
        issue_id: id.to_owned(),
        stored_state: stored.to_owned(),
        judged,
    }
}

fn unresolved() -> Judged {
    Judged::Unresolved { basis: None }
}

fn resolved() -> Judged {
    Judged::Resolved {
        basis: "basis-1".to_owned(),
    }
}

#[test]
fn test_014_02_no_spec_is_zero_of_zero_and_not_complete() {
    // Kills: a missing spec reported complete (0/0 shown as 100%), and stray requirements counted with no spec.
    // Also kills: no spec zeroes the run's issue counts, and a stray previous revision becomes scope_removed.
    let mut previous = BTreeSet::new();
    previous.insert("RQ-old".to_owned());
    let input = ProgressInput {
        spec_id: None,
        spec_revision: Some(7),
        candidate: Some(candidate("ACCEPTED", true)),
        requirements: vec![req("RQ1", false, true, vec![pass("AC1")])],
        issues: vec![issue("I1", "OPEN", unresolved())],
        previous_requirement_ids: Some(previous),
    };
    let got = aggregate(&input);
    assert!(!got.complete, "no spec is not complete");
    assert_eq!(got.spec_id, None);
    assert_eq!(
        got.spec_revision, None,
        "a stray revision is not an approved spec"
    );
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
    assert_eq!(got.requirements_total, 0);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
    assert_eq!(got.scope_added, 0);
    assert_eq!(got.scope_removed, 0);
    assert_eq!(got.issues_open, 1, "issues are the run's, not the spec's");
    assert_eq!(got.issues_reopened, 0);
}

#[test]
fn test_014_02_zero_ac_does_not_count() {
    // Kills: a requirement with no AC counted as accepted (vacuous PASS).
    let got = aggregate(&spec(vec![req("RQ1", false, true, vec![])], "ACCEPTED"));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
    assert!(!got.complete);
}

#[test]
fn test_014_02_ac_fail_does_not_count() {
    // Kills: any labelled fact, including FAIL, counted as accepted.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![ac("AC1", Label::Fail, FactSource::Acceptance)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_frozen_candidate_does_not_count() {
    // Kills: a FROZEN candidate's all-PASS requirement counted. The candidate id stays visible.
    let got = aggregate(&spec(
        vec![req("RQ1", false, true, vec![pass("AC1")])],
        "FROZEN",
    ));
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_stale_candidate_does_not_count() {
    // Kills: a STALE candidate's all-PASS requirement counted.
    let got = aggregate(&spec(
        vec![req("RQ1", false, true, vec![pass("AC1")])],
        "STALE",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
}

#[test]
fn test_014_02_invalid_candidate_does_not_count() {
    // Kills: an INVALID candidate's all-PASS requirement counted.
    let got = aggregate(&spec(
        vec![req("RQ1", false, true, vec![pass("AC1")])],
        "INVALID",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
}

#[test]
fn test_014_02_old_spec_pass_does_not_count() {
    // Kills: an old spec's PASS counted in the numerator.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![ac("AC1", Label::Pass, FactSource::OldSpec)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_spec_review_pass_does_not_count() {
    // Kills: a spec_review PASS counted in the numerator, including one that would override an acceptance FAIL.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![
                ac("AC1", Label::Fail, FactSource::Acceptance),
                ac("AC1", Label::Pass, FactSource::SpecReview),
            ],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_total, 1);
}

#[test]
fn test_014_02_task_result_completed_does_not_count() {
    // Kills: a TaskResult COMPLETED counted in the numerator.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![ac("AC1", Label::Pass, FactSource::TaskResultCompleted)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_three_requirements_accepted_one_degraded_one() {
    // Kills: DEGRADED counted in the numerator, and an out-of-scope unsatisfied requirement dropped from the
    // denominator. The example is one all-PASS, one compliant DEGRADED, one outside the run's task scope.
    let got = aggregate(&spec(
        vec![
            req("RQ1", false, true, vec![pass("AC1")]),
            req(
                "RQ2",
                true,
                true,
                vec![ac("AC2", Label::Degraded, FactSource::Acceptance)],
            ),
            req(
                "RQ3",
                false,
                false,
                vec![ac("AC3", Label::Fail, FactSource::Acceptance)],
            ),
        ],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 3);
    assert_eq!(got.requirements_accepted, 1);
    assert_eq!(got.requirements_degraded, 1);
    assert!(!got.complete, "1 of 3 is not complete");
    assert_eq!(got.spec_id.as_deref(), Some("spec-r1"));
    assert_eq!(got.spec_revision, Some(1));
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
}

#[test]
fn test_014_02_repeated_acceptance_fact_does_not_count_twice() {
    // Kills: a duplicate acceptance fact counted as a second accepted requirement (or as two ACs in the numerator).
    let got = aggregate(&spec(
        vec![req("RQ1", false, true, vec![pass("AC1"), pass("AC1")])],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 1);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_duplicate_requirement_id_counts_once() {
    // Kills: the same requirement id counted twice in the denominator or the numerator.
    let got = aggregate(&spec(
        vec![
            req("RQ1", false, true, vec![pass("AC1")]),
            req("RQ1", false, true, vec![pass("AC1")]),
        ],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 1);
}

#[test]
fn test_014_02_degradable_all_pass_counts_in_numerator() {
    // Kills: a degradable requirement excluded from the numerator even when every AC is PASS.
    let got = aggregate(&spec(
        vec![req("RQ1", true, true, vec![pass("AC1"), pass("AC2")])],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 1);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_degraded_mixed_with_fail_counts_neither() {
    // Kills: any DEGRADED label incrementing degraded when another AC of that requirement is FAIL (Q6).
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            true,
            true,
            vec![
                ac("AC1", Label::Degraded, FactSource::Acceptance),
                ac("AC2", Label::Fail, FactSource::Acceptance),
            ],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_pass_and_compliant_degraded_is_degraded_not_accepted() {
    // Kills: a degradable requirement with PASS and compliant DEGRADED counted as accepted.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            true,
            true,
            vec![
                pass("AC1"),
                ac("AC2", Label::Degraded, FactSource::Acceptance),
            ],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 1);
    assert_eq!(got.requirements_total, 1);
}

#[test]
fn test_014_02_outside_scope_all_pass_stays_in_denominator() {
    // Kills: an out-of-scope PASS counted in the numerator. It stays in the denominator.
    let got = aggregate(&spec(
        vec![req("RQ1", false, false, vec![pass("AC1")])],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
}

#[test]
fn test_014_02_spec_mismatch_does_not_count() {
    // Kills: a PASS whose candidate does not match the current spec counted. The new candidate id stays, n is 0.
    let mut input = spec(vec![req("RQ1", false, true, vec![pass("AC1")])], "ACCEPTED");
    input.candidate = Some(candidate("ACCEPTED", false));
    let got = aggregate(&input);
    assert_eq!(got.candidate_id.as_deref(), Some("C1"));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
}

#[test]
fn test_014_02_partial_pass_does_not_count() {
    // Kills: a requirement counted when only some of its ACs are PASS.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![pass("AC1"), ac("AC2", Label::Fail, FactSource::Acceptance)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
}

#[test]
fn test_014_02_numerator_counts_requirements_not_acs() {
    // Kills: the numerator counting ACs (two PASS ACs of one requirement would become 2).
    let got = aggregate(&spec(
        vec![req("RQ1", false, true, vec![pass("AC1"), pass("AC2")])],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 1);
}

#[test]
fn test_014_02_each_all_pass_requirement_adds_one() {
    // Kills: only the first all-PASS requirement counted.
    let got = aggregate(&spec(
        vec![
            req("RQ1", false, true, vec![pass("AC1")]),
            req("RQ2", false, true, vec![pass("AC2")]),
        ],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_total, 2);
    assert_eq!(got.requirements_accepted, 2);
    assert_eq!(got.requirements_degraded, 0);
    assert!(got.complete);
}

#[test]
fn test_014_02_required_degraded_label_does_not_increment_degraded() {
    // Kills: a DEGRADED label on a non-degradable requirement counted as degraded. The gate is not reimplemented
    // here; only a degradable requirement with every AC satisfied and at least one DEGRADED increments degraded.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![ac("AC1", Label::Degraded, FactSource::Acceptance)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_degraded, 0);
    assert_eq!(got.requirements_total, 1);
}

#[test]
fn test_014_02_non_pass_labels_do_not_count() {
    // Kills: UNKNOWN, BLOCKED, FLAKY, NOT_RUN (the SKIPPED bucket), STALE or INVALID counted as PASS or degraded.
    for label in [
        Label::Unknown,
        Label::Blocked,
        Label::Flaky,
        Label::NotRun,
        Label::Stale,
        Label::Invalid,
    ] {
        let got = aggregate(&spec(
            vec![req(
                "RQ1",
                true,
                true,
                vec![ac("AC1", label, FactSource::Acceptance)],
            )],
            "ACCEPTED",
        ));
        assert_eq!(got.requirements_accepted, 0, "{}", label.code());
        assert_eq!(got.requirements_degraded, 0, "{}", label.code());
        assert_eq!(got.requirements_total, 1, "{}", label.code());
    }
}

#[test]
fn test_014_02_disagreeing_duplicate_facts_count_neither() {
    // Kills: two current facts for one AC, PASS and FAIL, resolved by picking PASS.
    let got = aggregate(&spec(
        vec![req(
            "RQ1",
            false,
            true,
            vec![pass("AC1"), ac("AC1", Label::Fail, FactSource::Acceptance)],
        )],
        "ACCEPTED",
    ));
    assert_eq!(got.requirements_accepted, 0);
    assert_eq!(got.requirements_total, 1);
}

#[test]
fn test_014_02_issues_open_and_reopened_follow_state_function() {
    // Kills: stored OPEN counted while the state function says RESOLVED; stored RESOLVED counted as open;
    // a duplicate issue_id counted twice; REOPENED collapsed into open.
    let input = ProgressInput {
        spec_id: Some("spec-r1".to_owned()),
        spec_revision: Some(1),
        candidate: Some(candidate("ACCEPTED", true)),
        requirements: vec![req("RQ1", false, true, vec![pass("AC1")])],
        issues: vec![
            issue("I-open", "OPEN", unresolved()),
            issue("I-reopened", "REOPENED", unresolved()),
            issue("I-settled", "OPEN", resolved()),
            issue("I-back", "RESOLVED", unresolved()),
            issue("I-open", "RESOLVED", resolved()),
            issue("I-closed", "RESOLVED", resolved()),
            issue("I-bogus", "BOGUS", unresolved()),
        ],
        previous_requirement_ids: None,
    };
    let got = aggregate(&input);
    assert_eq!(got.issues_open, 1);
    assert_eq!(got.issues_reopened, 2);
    assert_eq!(
        got.requirements_accepted, 1,
        "issue rows do not move accepted"
    );
}

#[test]
fn test_014_02_scope_diff_against_previous_approved_revision() {
    // Kills: a first approval (no previous revision) reported as every current id added, and the set difference
    // taken in the wrong direction.
    let current = vec![
        req("RQ1", false, true, vec![pass("AC1")]),
        req("RQ2", false, true, vec![pass("AC2")]),
    ];
    let first = aggregate(&spec(current.clone(), "ACCEPTED"));
    assert_eq!(first.scope_added, 0);
    assert_eq!(first.scope_removed, 0);

    let mut previous = BTreeSet::new();
    previous.insert("RQ1".to_owned());
    previous.insert("RQ3".to_owned());
    let mut changed = spec(current, "ACCEPTED");
    changed.spec_revision = Some(2);
    changed.previous_requirement_ids = Some(previous);
    let got = aggregate(&changed);
    assert_eq!(got.spec_revision, Some(2));
    assert_eq!(got.scope_added, 1, "RQ2 added");
    assert_eq!(got.scope_removed, 1, "RQ3 removed");
    assert_eq!(got.requirements_total, 2);
}

#[test]
fn test_014_02_no_candidate_keeps_denominator() {
    // Kills: a missing candidate dropping the denominator, or a missing candidate filled from a PASS.
    let mut input = spec(vec![req("RQ1", false, true, vec![pass("AC1")])], "ACCEPTED");
    input.candidate = None;
    let got = aggregate(&input);
    assert_eq!(got.candidate_id, None);
    assert_eq!(got.requirements_total, 1);
    assert_eq!(got.requirements_accepted, 0);
}

#[test]
fn test_014_02_wire_omits_complete_and_keeps_ten_fields() {
    // Kills: `complete` serialized onto ProgressProjection, or a required field omitted or renamed.
    let got = aggregate(&spec(
        vec![
            req("RQ1", false, true, vec![pass("AC1")]),
            req(
                "RQ2",
                true,
                true,
                vec![ac("AC2", Label::Degraded, FactSource::Acceptance)],
            ),
            req(
                "RQ3",
                false,
                false,
                vec![ac("AC3", Label::NotRun, FactSource::Acceptance)],
            ),
        ],
        "ACCEPTED",
    ));
    let value = serde_json::to_value(&got).expect("serialize");
    let object = value.as_object().expect("object");
    assert!(
        !object.contains_key("complete"),
        "complete is not a ProgressProjection field"
    );
    assert_eq!(
        value,
        serde_json::json!({
            "spec_id": "spec-r1",
            "spec_revision": 1,
            "candidate_id": "C1",
            "requirements_total": 3,
            "requirements_accepted": 1,
            "requirements_degraded": 1,
            "issues_open": 0,
            "issues_reopened": 0,
            "scope_added": 0,
            "scope_removed": 0
        })
    );
}
