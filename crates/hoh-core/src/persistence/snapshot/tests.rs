//! The acceptance snapshot, the two HTTP lists and the issue chain against a real database (docs/adr/ADR-029.md
//! decisions 3, 4, 5, 10 and 15; J2, J7): the latest candidate's labels and counts, a vetoed, INVALID or STALE
//! candidate, the counting set, the QA summary's downgrade, the unobserved claim and the reverification's context, each
//! candidate's projection and the Issues' states evaluated now.

use super::*;
use crate::ids::child_id;
use crate::persistence::Store;
use crate::persistence::completion::tests::{R, evidence_of, evidence_with, open, texts};
use crate::persistence::issues::tests::{
    finding, freeze_d, pass, reconcile, settle, start, state_of,
};
use crate::persistence::join::tests::{attempts_of, two_sources, verify};
use crate::verification::acceptance::{Label, Why};
use crate::verification::classify::Report;
use rusqlite::{Connection, params};
use serde_json::json;
use std::path::Path;

/// Run R's snapshot.
fn snapshot(store: &Store) -> R<AcceptanceView> {
    Ok(store.reader()?.acceptance("R")?.ok_or("no run R")?)
}

/// Each AC of `view`: (AC, label, reason, counted).
fn shown(view: &AcceptanceView) -> Vec<(String, Label, Option<Why>, bool)> {
    view.acs
        .iter()
        .map(|a| (a.ac_id.clone(), a.label, a.why, a.counted))
        .collect()
}

/// `ac` shown with `label`, `why`, counted.
fn ac(ac: &str, label: Label, why: Option<Why>) -> (String, Label, Option<Why>, bool) {
    (ac.to_owned(), label, why, true)
}

/// (passing, accepted, total) of `view`.
fn counts(view: &AcceptanceView) -> (usize, usize, usize) {
    (view.passing, view.accepted, view.total)
}

/// D's C1 (tree b) verified passable (QA's PASS row of AC-1-01, both reports PASS) and joined: C1 and D ACCEPTED.
async fn accepted_c1(store: &Store, path: &Path) -> R<String> {
    let c1 = freeze_d(store, path, 0, 'b').await?;
    let r1 = child_id(&c1, "round/1");
    let (qa, reviewer) = start(store, path, &r1, &[]).await?;
    pass(path, &qa, &c1, "rec-1")?;
    settle(store, path, &qa, ("qa", "PASS"), &[], &[]).await?;
    settle(store, path, &reviewer, ("reviewer", "PASS"), &[], &[]).await?;
    reconcile(store).await?;
    assert_eq!(texts(path, "SELECT state FROM candidates")?, ["ACCEPTED"]);
    Ok(c1)
}

/// The mandatory scope verifier attempt `attempt` of round `round`'s `role` is given.
fn scope_of(path: &Path, round: &str, attempt: &str, role: &str) -> R<Vec<String>> {
    let assigned = crate::persistence::team::assignment(
        &Connection::open(path)?,
        "p1",
        "R",
        &child_id(round, &format!("task/{role}")),
        attempt,
        role,
    )?;
    Ok(assigned.context.ok_or("a verifier has a context")?.scope)
}

/// QA's line of a reverification (docs/adr/ADR-029.md decision 4, -261).
const QA_RERUN: &str = "本轮须重跑范围内每个 AC 的场景检查：轮次只看本轮的证据";

#[tokio::test]
async fn the_snapshot_shows_the_latest_candidate_and_counts_an_ac_accepted_only_once_its_candidate_is()
-> R {
    // Decision 5 (AC-053-04): before any candidate every AC in the scope is NOT_RUN and nothing counts; on C1 under
    // verification QA's PASS while AC-1-01 has no row yet is UNKNOWN (-163) and the check PASS; once the round closes
    // and the join accepts C1, AC-1-01 is PASS from its row, counted passing and accepted.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let before = snapshot(&store)?;
    assert_eq!(before.candidate, None);
    assert_eq!(shown(&before), [ac("AC-1-01", Label::NotRun, None)]);
    assert_eq!(counts(&before), (0, 0, 1));
    assert_eq!((before.qa, before.review), (Report::NotRun, Report::NotRun));
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let r1 = child_id(&c1, "round/1");
    let (qa, reviewer) = start(&store, &path, &r1, &[]).await?;
    pass(&path, &qa, &c1, "rec-1")?;
    settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer, ("reviewer", "PASS"), &[], &[]).await?;
    let verifying = snapshot(&store)?;
    assert_eq!(
        verifying.candidate,
        Some(CandidateShown {
            candidate_id: c1.clone(),
            state: "VERIFYING".to_owned()
        })
    );
    assert_eq!(shown(&verifying), [ac("AC-1-01", Label::NotRun, None)]);
    assert_eq!(
        (verifying.qa, verifying.review),
        (Report::Unknown, Report::Pass)
    );
    assert_eq!(
        verifying.checks,
        [CheckShown {
            check_id: "unit".to_owned(),
            label: Label::Pass
        }]
    );
    assert_eq!(counts(&verifying), (0, 0, 1));
    reconcile(&store).await?;
    let accepted = snapshot(&store)?;
    assert_eq!(
        accepted.candidate.as_ref().map(|c| c.state.as_str()),
        Some("ACCEPTED")
    );
    assert_eq!(shown(&accepted), [ac("AC-1-01", Label::Pass, None)]);
    assert_eq!(accepted.acs[0].requirement_id, "REQ-1");
    assert_eq!(
        accepted.acs[0]
            .rows
            .iter()
            .map(|r| (r.status.as_str(), r.evidence_id.as_str()))
            .collect::<Vec<_>>(),
        [("PASS", "rec-1")]
    );
    assert_eq!(counts(&accepted), (1, 1, 1));
    assert_eq!((accepted.qa, accepted.review), (Report::Pass, Report::Pass));
    assert!(accepted.watermark > verifying.watermark);
    println!(
        "{}",
        json!({"before": before, "verifying": verifying, "accepted": accepted})
    );
    Ok(())
}

#[tokio::test]
async fn an_invalid_or_vetoed_candidate_shows_every_ac_invalid_and_counts_none() -> R {
    // Decision 2's standing in the snapshot (J2): an ACCEPTED C1 with its PASS row that then gets an INVALID evidence
    // is vetoed: AC-1-01 INVALID(CANDIDATE_INVALID), passing and accepted 0, its state still ACCEPTED. A candidate whose
    // state is INVALID shows the same.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = accepted_c1(&store, &path).await?;
    let (qa, _) = attempts_of(&path, &child_id(&c1, "round/1"))?;
    evidence_of(
        &path,
        (&qa, &c1, "rec-veto"),
        ("unit", "INVALID"),
        &[],
        false,
    )?;
    let vetoed = snapshot(&store)?;
    assert_eq!(
        vetoed.candidate.as_ref().map(|c| c.state.as_str()),
        Some("ACCEPTED")
    );
    assert_eq!(
        shown(&vetoed),
        [ac("AC-1-01", Label::Invalid, Some(Why::CandidateInvalid))]
    );
    assert_eq!(counts(&vetoed), (0, 0, 1));
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = accepted_c1(&store, &path).await?;
    Connection::open(&path)?.execute(
        "UPDATE candidates SET state = 'INVALID' WHERE candidate_id = ?1",
        [&c1],
    )?;
    let invalid = snapshot(&store)?;
    assert_eq!(
        shown(&invalid),
        [ac("AC-1-01", Label::Invalid, Some(Why::CandidateInvalid))]
    );
    assert_eq!(counts(&invalid), (0, 0, 1));
    Ok(())
}

#[tokio::test]
async fn a_rejected_latest_candidate_vetoed_afterwards_is_invalid_in_the_snapshot_and_the_list() -> R
{
    // -752: C1's round fails on the reviewer's FAIL (QA's PASS row of AC-1-01 written at the close): C1 REJECTED, the
    // latest, AC-1-01 PASS, passing 1 and accepted 0. An INVALID evidence after it (C1 stays REJECTED) vetoes it: the
    // snapshot and `/acceptance` show AC-1-01 INVALID(CANDIDATE_INVALID), passing 0.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let r1 = child_id(&c1, "round/1");
    let (qa, reviewer) = start(&store, &path, &r1, &[]).await?;
    pass(&path, &qa, &c1, "rec-1")?;
    settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer, ("reviewer", "FAIL"), &[], &[]).await?;
    reconcile(&store).await?;
    let rejected = snapshot(&store)?;
    assert_eq!(
        rejected.candidate,
        Some(CandidateShown {
            candidate_id: c1.clone(),
            state: "REJECTED".to_owned()
        })
    );
    assert_eq!(shown(&rejected), [ac("AC-1-01", Label::Pass, None)]);
    assert_eq!(counts(&rejected), (1, 0, 1));
    assert_eq!(rejected.review, Report::Fail);
    evidence_of(
        &path,
        (&qa, &c1, "rec-veto"),
        ("unit", "INVALID"),
        &[],
        false,
    )?;
    assert_eq!(texts(&path, "SELECT state FROM candidates")?, ["REJECTED"]);
    let vetoed = snapshot(&store)?;
    assert_eq!(
        shown(&vetoed),
        [ac("AC-1-01", Label::Invalid, Some(Why::CandidateInvalid))]
    );
    assert_eq!(counts(&vetoed), (0, 0, 1));
    let page = store
        .reader()?
        .acceptance_page("R", 100, None)?
        .ok_or("no run R")?;
    assert_eq!(
        page.items,
        [AcceptanceItem {
            spec_id: "s1".to_owned(),
            spec_revision: 1,
            candidate_id: Some(c1.clone()),
            candidate_state: Some("REJECTED".to_owned()),
            ac_id: "AC-1-01".to_owned(),
            test_id: None,
            label: Label::Invalid,
            why: Some(Why::CandidateInvalid),
            evidence_ids: vec!["rec-1".to_owned()],
            latest: true,
        }]
    );
    assert_eq!(page.next, None);
    Ok(())
}

#[tokio::test]
async fn a_stale_candidate_without_a_successor_shows_every_ac_stale_and_counts_none() -> R {
    // Decision 2's standing: C1 ACCEPTED, then made STALE by `candidate.stale` (a specification change) with no newer
    // candidate: still the latest, AC-1-01 STALE(CANDIDATE_STALE), passing and accepted 0.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = accepted_c1(&store, &path).await?;
    Connection::open(&path)?.execute(
        "UPDATE candidates SET state = 'STALE' WHERE candidate_id = ?1",
        [&c1],
    )?;
    Connection::open(&path)?.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES ('p1', ?2, \
         'R', 'candidate.stale', json_object('candidate_id', ?1, 'reason', 'spec_changed'), '2026-11-12T00:00:09Z')",
        [&c1, &child_id(&c1, "stale")],
    )?;
    let stale = snapshot(&store)?;
    assert_eq!(
        stale.candidate,
        Some(CandidateShown {
            candidate_id: c1,
            state: "STALE".to_owned()
        })
    );
    assert_eq!(
        shown(&stale),
        [ac("AC-1-01", Label::Stale, Some(Why::CandidateStale))]
    );
    assert_eq!(counts(&stale), (0, 0, 1));
    Ok(())
}

#[tokio::test]
async fn a_verifier_tasks_acceptance_changes_neither_accepted_nor_total() -> R {
    // J7 and ADR-033 Q4: the revision owns the counting scope. Adding a verifier mapping and accepting that
    // task changes neither the existing PASS nor the unobserved AC, already included in the denominator.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = accepted_c1(&store, &path).await?;
    let qa_task = child_id(&child_id(&c1, "round/1"), "task/qa");
    Connection::open(&path)?.execute_batch(
        "INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-3', 's1', 'r3', 1);
         INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES
           ('AC-3-01', 'REQ-3', 's1', 'b3', 'unit');"
    )?;
    let before = snapshot(&store)?;
    Connection::open(&path)?.execute_batch(&format!(
        "INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('{qa_task}', 'REQ-3', 's1');
         UPDATE tasks SET state = 'ACCEPTED' WHERE task_id = '{qa_task}';"
    ))?;
    let after = snapshot(&store)?;
    assert_eq!(shown(&after), shown(&before));
    assert_eq!(
        shown(&after),
        [
            ac("AC-1-01", Label::Pass, None),
            ac("AC-3-01", Label::NotRun, None)
        ]
    );
    assert_eq!(counts(&after), (1, 1, 2));
    Ok(())
}

#[tokio::test]
async fn the_snapshots_qa_pass_is_unknown_over_an_empty_scope_or_an_ac_without_rows_and_fail_and_not_run_stay()
-> R {
    // Decision 5 (-163, -203, -255, -352, -852; REQ-053 behaviour 8): no report yet is NOT_RUN; QA's PASS with AC-1-01's
    // row in place is PASS and the reviewer's FAIL is FAIL; the round's scope empty (no product path opens one: a
    // fixture), QA's PASS is UNKNOWN and FAIL stays. QA's FAIL while AC-1-01 has no row stays FAIL.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let r1 = child_id(&c1, "round/1");
    let (qa, reviewer) = start(&store, &path, &r1, &[]).await?;
    let none = snapshot(&store)?;
    assert_eq!((none.qa, none.review), (Report::NotRun, Report::NotRun));
    evidence_of(
        &path,
        (&qa, &c1, "rec-1"),
        ("unit", "PASS"),
        &[("AC-1-01", "PASS")],
        false,
    )?;
    settle(&store, &path, &qa, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer, ("reviewer", "FAIL"), &[], &[]).await?;
    let reported = snapshot(&store)?;
    assert_eq!((reported.qa, reported.review), (Report::Pass, Report::Fail));
    Connection::open(&path)?.execute(
        "UPDATE events SET payload_json = json_set(payload_json, '$.acceptance_ids', json('[]')) \
         WHERE kind = 'verification.round_opened'",
        [],
    )?;
    let empty = snapshot(&store)?;
    assert_eq!((empty.qa, empty.review), (Report::Unknown, Report::Fail));
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let (qa, _) = start(&store, &path, &child_id(&c1, "round/1"), &[]).await?;
    settle(&store, &path, &qa, ("qa", "FAIL"), &[], &[]).await?;
    let failed = snapshot(&store)?;
    assert_eq!((failed.qa, failed.review), (Report::Fail, Report::NotRun));
    Ok(())
}

#[tokio::test]
async fn an_unobserved_claim_is_invalid_insufficient_until_a_later_round_observes_the_ac() -> R {
    // Decision 3 (REQ-053 failure mode 2): QA reports PASS on round 1 without any evidence of AC-1-01's scenario check:
    // the round is verified again (no rework) and the snapshot shows AC-1-01 INVALID(INSUFFICIENT), no row written.
    // Round 2's verifiers are told to run `unit` again (decision 4's reverification context; QA alone is told every
    // in-scope AC's scenario check; round 1 had none of it). Its QA's PASS row makes AC-1-01 PASS (J2) and the join
    // accepts C1.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let (r1, r2) = (child_id(&c1, "round/1"), child_id(&c1, "round/2"));
    let (qa1, reviewer1) = start(&store, &path, &r1, &[]).await?;
    settle(&store, &path, &qa1, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer1, ("reviewer", "PASS"), &[], &[]).await?;
    let done = reconcile(&store).await?;
    assert_eq!(done.closed, [(r1.clone(), "reverify".to_owned())]);
    assert_eq!(done.opened, std::slice::from_ref(&r2));
    let claimed = snapshot(&store)?;
    assert_eq!(
        shown(&claimed),
        [ac("AC-1-01", Label::Invalid, Some(Why::Insufficient))]
    );
    assert_eq!(counts(&claimed), (0, 0, 1));
    assert_eq!(
        texts(
            &path,
            "SELECT CAST(count(*) AS TEXT) FROM acceptance_results"
        )?,
        ["0"]
    );
    let (qa2, reviewer2) = start(&store, &path, &r2, &[]).await?;
    let rerun = "本轮须重跑 AC-1-01 的场景检查 unit：该 AC 在候选上的投影未定";
    let qa_scope = scope_of(&path, &r2, &qa2, "qa")?;
    assert!(
        qa_scope.iter().any(|l| l == rerun) && qa_scope.iter().any(|l| l == QA_RERUN),
        "{qa_scope:?}"
    );
    let review_scope = scope_of(&path, &r2, &reviewer2, "reviewer")?;
    assert!(
        review_scope.iter().any(|l| l == rerun) && !review_scope.iter().any(|l| l == QA_RERUN),
        "{review_scope:?}"
    );
    let first = scope_of(&path, &r1, &qa1, "qa")?;
    assert!(
        !first.iter().any(|l| l.starts_with("本轮须重跑")),
        "{first:?}"
    );
    pass(&path, &qa2, &c1, "rec-2")?;
    settle(&store, &path, &qa2, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer2, ("reviewer", "PASS"), &[], &[]).await?;
    let done = reconcile(&store).await?;
    assert_eq!(done.closed, [(r2, "passable".to_owned())]);
    let observed = snapshot(&store)?;
    assert_eq!(shown(&observed), [ac("AC-1-01", Label::Pass, None)]);
    assert_eq!(counts(&observed), (1, 1, 1));
    println!(
        "{}",
        json!({"claimed": claimed, "observed": observed, "qa_scope": qa_scope, "review_scope": review_scope})
    );
    Ok(())
}

#[tokio::test]
async fn a_scenario_check_that_ran_without_a_row_is_not_run_and_its_check_is_listed_for_the_next_round()
-> R {
    // Decision 3 (ADR-027 -651): QA ran AC-1-01's scenario check, which timed out (evidence, no row), and reported PASS:
    // no unobserved claim, AC-1-01 NOT_RUN, the check UNKNOWN. The round is verified again; its verifiers are told to
    // run `unit` again with its latest reason (decision 4), once.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let (r1, r2) = (child_id(&c1, "round/1"), child_id(&c1, "round/2"));
    let (qa1, reviewer1) = start(&store, &path, &r1, &[]).await?;
    evidence_of(&path, (&qa1, &c1, "rec-1"), ("unit", "FAIL"), &[], true)?;
    Connection::open(&path)?.execute(
        "UPDATE events SET payload_json = json_set(payload_json, '$.outcome_reason', 'TIMED_OUT') \
         WHERE event_id = 'rec-1/evidence'",
        [],
    )?;
    settle(&store, &path, &qa1, ("qa", "PASS"), &[], &[]).await?;
    settle(&store, &path, &reviewer1, ("reviewer", "PASS"), &[], &[]).await?;
    let done = reconcile(&store).await?;
    assert_eq!(done.closed, [(r1, "reverify".to_owned())]);
    let ran = snapshot(&store)?;
    assert_eq!(shown(&ran), [ac("AC-1-01", Label::NotRun, None)]);
    assert_eq!(
        ran.checks,
        [CheckShown {
            check_id: "unit".to_owned(),
            label: Label::Unknown
        }]
    );
    let (qa2, reviewer2) = start(&store, &path, &r2, &[]).await?;
    let line = "本轮须重跑检查 unit：它在候选上为 UNKNOWN（最近的原因：TIMED_OUT）";
    for (attempt, role) in [(&qa2, "qa"), (&reviewer2, "reviewer")] {
        let scope = scope_of(&path, &r2, attempt, role)?;
        assert_eq!(
            scope
                .iter()
                .filter(|l| l.contains(" unit"))
                .collect::<Vec<_>>(),
            [line],
            "{role}: {scope:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancelling_a_task_does_not_remove_its_current_revision_ac_from_the_counts() -> R {
    // ADR-033 Q4 supersedes the task-derived denominator: cancelling D does not remove AC-1-01 from the
    // approved revision. E's QA observes both ACs on the accepted C, so both count, independently of D's state.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let (c, r1, r2) = two_sources(&store, &path).await?;
    Connection::open(&path)?.execute_batch(
        "UPDATE tasks SET state = 'CANCELLED', revision = revision + 1 WHERE task_id = 'D';",
    )?;
    verify(
        &store,
        &path,
        (&r2, &c, "rec-2"),
        &["AC-1-01", "AC-2-01"],
        ("PASS", "PASS"),
    )
    .await?;
    verify(
        &store,
        &path,
        (&r1, &c, "rec-1"),
        &["AC-1-01"],
        ("PASS", "PASS"),
    )
    .await?;
    reconcile(&store).await?;
    assert_eq!(texts(&path, "SELECT state FROM candidates")?, ["ACCEPTED"]);
    let view = snapshot(&store)?;
    assert_eq!(
        shown(&view),
        [
            ac("AC-1-01", Label::Pass, None),
            ac("AC-2-01", Label::Pass, None)
        ]
    );
    assert_eq!(counts(&view), (2, 2, 2));
    Ok(())
}

#[tokio::test]
async fn the_lists_give_each_candidates_projection_newest_first_and_each_issues_state_evaluated_now()
-> R {
    // Decisions 5 and 10 (the HTTP lists): C1's round fails on AC-1-01 (its acceptance Issue OPEN; the reviewer's low
    // finding an Issue too); D reworked into C2, whose PASS row of AC-1-01 is written straight in (nothing settles: the
    // materialised state stays OPEN). `/acceptance` pages C2 then C1, each with its own label and `latest`; `/issues`
    // pages newest first and shows the acceptance Issue RESOLVED by the state function while its column says OPEN.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let (qa, reviewer) = start(&store, &path, &child_id(&c1, "round/1"), &[]).await?;
    evidence_with(
        &path,
        (&qa, &c1, "rec-1"),
        ("unit", "FAIL"),
        &[("AC-1-01", "TEST-001-01", "FAIL")],
        &[("TEST-001-01", "test_001_01_x", "FAIL")],
    )?;
    settle(&store, &path, &qa, ("qa", "FAIL"), &[], &[]).await?;
    let f2 = "[建议] src/b.rs:3 — 命名";
    settle(
        &store,
        &path,
        &reviewer,
        ("reviewer", "PASS"),
        &[finding("F2", "low", f2, &["src/b.rs"])],
        &[],
    )
    .await?;
    reconcile(&store).await?;
    let acceptance_issue = child_id(&c1, "acceptance/AC-1-01/test_001_01_x");
    let finding_issue = child_id(&child_id(&reviewer, "report"), "finding/F2");
    let c2 = freeze_d(&store, &path, 1, 'c').await?;
    evidence_of(
        &path,
        ("A1", &c2, "rec-2"),
        ("unit", "PASS"),
        &[("AC-1-01", "PASS")],
        false,
    )?;
    assert_eq!(state_of(&path, &acceptance_issue)?, "OPEN");
    let reader = store.reader()?;
    let item =
        |candidate: &str, state: &str, label: Label, latest: bool, evidence: &str| AcceptanceItem {
            spec_id: "s1".to_owned(),
            spec_revision: 1,
            candidate_id: Some(candidate.to_owned()),
            candidate_state: Some(state.to_owned()),
            ac_id: "AC-1-01".to_owned(),
            test_id: None,
            label,
            why: None,
            evidence_ids: vec![evidence.to_owned()],
            latest,
        };
    let first = reader.acceptance_page("R", 1, None)?.ok_or("no run R")?;
    assert_eq!(
        first.items,
        [item(&c2, "VERIFYING", Label::Pass, true, "rec-2")]
    );
    let second = reader
        .acceptance_page("R", 1, first.next.clone())?
        .ok_or("no run R")?;
    assert_eq!(
        second.items,
        [item(&c1, "REJECTED", Label::Fail, false, "rec-1")]
    );
    assert_eq!(second.next, None);
    let whole = reader.acceptance_page("R", 500, None)?.ok_or("no run R")?;
    assert_eq!(whole.items, [first.items, second.items].concat());
    assert_eq!(whole.next, None);
    let issues = reader.issues_page("R", 500, None)?.ok_or("no run R")?;
    assert_eq!(
        issues
            .items
            .iter()
            .map(|i| (i.issue_id.as_str(), i.state.as_str()))
            .collect::<Vec<_>>(),
        [
            (acceptance_issue.as_str(), "RESOLVED"),
            (finding_issue.as_str(), "OPEN")
        ]
    );
    assert_eq!(
        (
            &issues.items[1].report_id,
            &issues.items[1].finding_id,
            &issues.items[1].severity,
            &issues.items[1].candidate_id
        ),
        (
            &Some(child_id(&reviewer, "report")),
            &Some("F2".to_owned()),
            &"low".to_owned(),
            &Some(c1.clone())
        )
    );
    assert_eq!(
        (&issues.items[0].report_id, &issues.items[0].finding_id),
        (&None, &None)
    );
    let one = reader.issues_page("R", 1, None)?.ok_or("no run R")?;
    assert_eq!(one.items, issues.items[..1]);
    let rest = reader.issues_page("R", 1, one.next)?.ok_or("no run R")?;
    assert_eq!(rest.items, issues.items[1..]);
    let past = reader.issues_page("R", 1, rest.next)?.ok_or("no run R")?;
    assert!(past.items.is_empty() && past.next.is_none(), "{past:?}");
    assert_eq!(state_of(&path, &acceptance_issue)?, "OPEN");
    // M2T18R-53: candidates without a `candidate.frozen` (imported or older data) share the freeze seq 0; the cursor
    // still names one item, so paging one by one gives every item once.
    drop(reader);
    Connection::open(&path)?.execute("DELETE FROM ui_event_index WHERE seq IN (SELECT seq FROM events WHERE kind = 'candidate.frozen')", [])?;
    Connection::open(&path)?.execute("DELETE FROM events WHERE kind = 'candidate.frozen'", [])?;
    let reader = store.reader()?;
    let whole = reader.acceptance_page("R", 500, None)?.ok_or("no run R")?;
    assert_eq!(whole.items.len(), 2, "{whole:?}");
    let mut paged = Vec::new();
    let mut next = None;
    loop {
        let page = reader.acceptance_page("R", 1, next)?.ok_or("no run R")?;
        paged.extend(page.items);
        next = page.next;
        if next.is_none() || paged.len() > 4 {
            break;
        }
    }
    assert_eq!(paged, whole.items);
    assert_eq!(reader.acceptance("NO-RUN")?, None);
    assert_eq!(reader.acceptance_page("NO-RUN", 1, None)?, None);
    assert_eq!(reader.issues_page("NO-RUN", 1, None)?, None);
    Ok(())
}

#[tokio::test]
async fn an_issues_chain_names_its_report_and_the_raw_session_and_native_attempt_registered_with_it()
-> R {
    // Decision 15 at the store (TEST-054-04's chain; the product path checks the objects): the reviewer's finding F1's
    // Issue traces to its CURRENT report row, the report object, raw session and native attempt artifacts its settle
    // registered. Here the objects are names only, so `verify_chain` finds no report object (a negative control); an
    // acceptance failure's Issue and an unknown id have no chain.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let c1 = freeze_d(&store, &path, 0, 'b').await?;
    let (qa, reviewer) = start(&store, &path, &child_id(&c1, "round/1"), &[]).await?;
    evidence_with(
        &path,
        (&qa, &c1, "rec-1"),
        ("unit", "FAIL"),
        &[("AC-1-01", "TEST-001-01", "FAIL")],
        &[("TEST-001-01", "test_001_01_x", "FAIL")],
    )?;
    settle(&store, &path, &qa, ("qa", "FAIL"), &[], &[]).await?;
    let f1 = "[缺陷] src/a.rs:12 — 越界访问";
    settle(
        &store,
        &path,
        &reviewer,
        ("reviewer", "FAIL"),
        &[finding("F1", "critical", f1, &["src/a.rs"])],
        &[],
    )
    .await?;
    let report = child_id(&reviewer, "report");
    let issue = child_id(&report, "finding/F1");
    let chain = store
        .reader()?
        .issue_chain(&issue)?
        .ok_or("F1's Issue has a chain")?;
    let artifact = |column: &str| -> R<(String, String)> {
        let found = texts(
            &path,
            &format!(
                "SELECT a.path || ' ' || a.sha256 FROM independent_reports r JOIN artifacts a \
                 ON a.artifact_id = r.{column} WHERE r.report_id = '{report}'"
            ),
        )?;
        let (p, s) = found
            .first()
            .and_then(|f| f.split_once(' '))
            .ok_or("no artifact")?;
        Ok((p.to_owned(), s.to_owned()))
    };
    let native: Vec<String> = texts(
        &path,
        &format!(
            "SELECT json_extract(payload_json, '$.native_attempt.path') || ' ' || \
             json_extract(payload_json, '$.native_attempt.sha256') FROM events WHERE kind = 'verification.report' \
             AND json_extract(payload_json, '$.report_id') = '{report}'"
        ),
    )?;
    let (native_path, native_sha256) = native
        .first()
        .and_then(|n| n.split_once(' '))
        .ok_or("no native attempt")?;
    let (report_path, report_sha256) = artifact("report_artifact_id")?;
    let (raw_path, raw_sha256) = artifact("raw_session_artifact_id")?;
    assert_eq!(
        (
            chain.issue.issue_id.as_str(),
            chain.issue.finding_id.as_str(),
            chain.issue.severity.as_str(),
            chain.issue.candidate_id.as_deref()
        ),
        (issue.as_str(), "F1", "critical", Some(c1.as_str()))
    );
    assert_eq!(
        (
            chain.report.report_id.as_str(),
            chain.report.state.as_str(),
            &chain.report.path,
            &chain.report.sha256
        ),
        (report.as_str(), "CURRENT", &report_path, &report_sha256)
    );
    assert_eq!(
        (&chain.raw.path, &chain.raw.sha256),
        (&raw_path, &raw_sha256)
    );
    assert_eq!(
        chain
            .native
            .as_ref()
            .map(|n| (n.path.as_str(), n.sha256.as_str())),
        Some((native_path, native_sha256))
    );
    let check = crate::verification::report::verify_chain(dir.path(), &chain);
    assert!(!check.report_digest && !check.holds(), "{check:?}");
    reconcile(&store).await?;
    let acceptance = texts(&path, "SELECT issue_id FROM issues WHERE report_id IS NULL")?;
    assert_eq!(acceptance.len(), 1, "{acceptance:?}");
    for id in acceptance
        .iter()
        .map(String::as_str)
        .chain(["no-such-issue"])
    {
        assert_eq!(store.reader()?.issue_chain(id)?, None, "{id}");
    }
    Ok(())
}

fn candidate_place(path: &Path, id: &str) -> R<(i64, i64)> {
    Ok(Connection::open(path)?.query_row(
        "SELECT coalesce((SELECT max(seq) FROM events WHERE kind = 'candidate.frozen' \
         AND json_extract(payload_json, '$.candidate_id') = ?1), 0), rowid \
         FROM candidates WHERE candidate_id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// M3B-53a: an old cursor whose third part is a bare AC id must not skip the page.
/// A canonical `20 digits:ac` cursor still skips that item.
#[tokio::test]
async fn test_033_04_old_acceptance_cursor_does_not_skip_the_page() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'changed-s1', 'R', 'spec.changed', '{\"spec_id\":\"s1\",\"spec_revision\":1}', '2026-11-12T00:00:03Z'),
           ('p1', 'frozen-cold', 'R', 'candidate.frozen', '{\"candidate_id\":\"cold\"}', '2026-11-12T00:00:05Z');
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at)
         VALUES ('cold', 'R', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', printf('%.64c', '1'), printf('%.64c', 'e'), printf('%.64c', 'f'), 'export', 'FROZEN', '2026-11-12T00:00:04Z');",
    )?;
    let (seq, row) = candidate_place(&path, "cold")?;
    let reader = store.reader()?;
    let bare = reader
        .acceptance_page("R", 100, Some((seq, row, "AC-1-01".to_owned())))?
        .ok_or("no run R")?;
    assert_eq!(
        bare.items.len(),
        1,
        "a pre-revision cursor must not drop the item: {bare:?}"
    );
    assert_eq!(bare.items[0].ac_id, "AC-1-01");
    let order = format!("{:020}:{}", i64::MAX - 1, "AC-1-01");
    let skipped = reader
        .acceptance_page("R", 100, Some((seq, row, order)))?
        .ok_or("no run R")?;
    assert!(
        skipped.items.is_empty(),
        "the canonical cursor still skips that item: {skipped:?}"
    );
    Ok(())
}

/// M3B-53b: a row-less candidate keeps the revision whose bytes it froze against.
/// A later revision that restores those bytes does not relabel it as current.
#[tokio::test]
async fn test_033_04_rowless_candidate_stays_on_the_revision_it_froze_against() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES
           ('s2', 'p1', printf('%.64c', '2'), 2),
           ('s3', 'p1', printf('%.64c', '1'), 3);
         INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-1', 's3', 'r', 1);
         INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id)
           VALUES ('AC-1-01', 'REQ-1', 's3', 'b', 'unit');
         UPDATE runs SET spec_id = 's3' WHERE run_id = 'R';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'changed-s1', 'R', 'spec.changed', '{\"spec_id\":\"s1\",\"spec_revision\":1}', '2026-11-12T00:00:03Z'),
           ('p1', 'frozen-cold', 'R', 'candidate.frozen', '{\"candidate_id\":\"cold\"}', '2026-11-12T00:00:04Z'),
           ('p1', 'changed-s2', 'R', 'spec.changed', '{\"spec_id\":\"s2\",\"spec_revision\":2}', '2026-11-12T00:00:05Z'),
           ('p1', 'changed-s3', 'R', 'spec.changed', '{\"spec_id\":\"s3\",\"spec_revision\":3}', '2026-11-12T00:00:06Z'),
           ('p1', 'frozen-warm', 'R', 'candidate.frozen', '{\"candidate_id\":\"warm\"}', '2026-11-12T00:00:07Z');
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at) VALUES
           ('cold', 'R', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', printf('%.64c', '1'), printf('%.64c', 'e'), printf('%.64c', 'f'), 'cold', 'FROZEN', '2026-11-12T00:00:04Z'),
           ('warm', 'R', 'cccccccccccccccccccccccccccccccccccccccc', 'dddddddddddddddddddddddddddddddddddddddd', printf('%.64c', '1'), printf('%.64c', 'e'), printf('%.64c', 'f'), 'warm', 'FROZEN', '2026-11-12T00:00:07Z');",
    )?;
    let page = store
        .reader()?
        .acceptance_page("R", 100, None)?
        .ok_or("no run R")?;
    let item = |candidate: &str,
                spec: &str,
                revision: i64,
                label: Label,
                why: Option<Why>,
                latest: bool| {
        AcceptanceItem {
            spec_id: spec.to_owned(),
            spec_revision: revision,
            candidate_id: Some(candidate.to_owned()),
            candidate_state: Some("FROZEN".to_owned()),
            ac_id: "AC-1-01".to_owned(),
            test_id: None,
            label,
            why,
            evidence_ids: Vec::new(),
            latest,
        }
    };
    assert_eq!(
        page.items,
        vec![
            item("warm", "s3", 3, Label::NotRun, None, true),
            item(
                "cold",
                "s1",
                1,
                Label::Stale,
                Some(Why::CandidateStale),
                false
            ),
        ],
        "{page:?}"
    );
    Ok(())
}

/// M3LA-01 / M3LA-51: the row-less binding looks up `candidate.frozen` inside the candidate's run.
/// An unrelated run's events do not change the page, and the plan uses `events_run_kind`
/// (no `SCAN frozen`).
#[tokio::test]
async fn test_033_04_rowless_binding_uses_the_run_index_beside_another_runs_events() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES
           ('s2', 'p1', printf('%.64c', '2'), 2),
           ('s3', 'p1', printf('%.64c', '1'), 3);
         INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-1', 's3', 'r', 1);
         INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id)
           VALUES ('AC-1-01', 'REQ-1', 's3', 'b', 'unit');
         UPDATE runs SET spec_id = 's3' WHERE run_id = 'R';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'changed-s1', 'R', 'spec.changed', '{\"spec_id\":\"s1\",\"spec_revision\":1}', '2026-11-12T00:00:03Z'),
           ('p1', 'frozen-cold', 'R', 'candidate.frozen', '{\"candidate_id\":\"cold\"}', '2026-11-12T00:00:04Z'),
           ('p1', 'changed-s2', 'R', 'spec.changed', '{\"spec_id\":\"s2\",\"spec_revision\":2}', '2026-11-12T00:00:05Z'),
           ('p1', 'changed-s3', 'R', 'spec.changed', '{\"spec_id\":\"s3\",\"spec_revision\":3}', '2026-11-12T00:00:06Z'),
           ('p1', 'frozen-warm', 'R', 'candidate.frozen', '{\"candidate_id\":\"warm\"}', '2026-11-12T00:00:07Z');
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256, source_path, state, created_at) VALUES
           ('cold', 'R', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', printf('%.64c', '1'), printf('%.64c', 'e'), printf('%.64c', 'f'), 'cold', 'FROZEN', '2026-11-12T00:00:04Z'),
           ('warm', 'R', 'cccccccccccccccccccccccccccccccccccccccc', 'dddddddddddddddddddddddddddddddddddddddd', printf('%.64c', '1'), printf('%.64c', 'e'), printf('%.64c', 'f'), 'warm', 'FROZEN', '2026-11-12T00:00:07Z');",
    )?;
    let before = store
        .reader()?
        .acceptance_page("R", 100, None)?
        .ok_or("no run R")?;
    // 100×100 events on another run. A recursive CTE alone stops at SQLite's recursion depth.
    Connection::open(&path)?.execute_batch(
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at)
           VALUES ('other', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-12T00:00:08Z');
         WITH RECURSIVE
           a(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a WHERE n < 100),
           b(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM b WHERE n < 100)
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
         SELECT 'p1', 'noise-' || a.n || '-' || b.n, 'other', 'tick', '{}', '2026-11-12T00:00:09Z'
         FROM a, b;",
    )?;
    let after = store
        .reader()?
        .acceptance_page("R", 100, None)?
        .ok_or("no run R")?;
    assert_eq!(
        (after.items.clone(), after.next.clone()),
        (before.items, before.next),
        "another run's events must not change the binding: {after:?}"
    );
    assert_eq!(after.items.len(), 2, "{after:?}");
    assert_eq!(after.items[0].candidate_id.as_deref(), Some("warm"));
    assert_eq!(after.items[0].spec_id, "s3");
    assert_eq!(after.items[1].candidate_id.as_deref(), Some("cold"));
    assert_eq!(after.items[1].spec_id, "s1");
    assert_eq!(after.items[1].label, Label::Stale);
    let plan = binding_plan(&path, "cold")?;
    let frozen: Vec<_> = plan.iter().filter(|step| step.contains("frozen")).collect();
    assert!(
        !frozen.is_empty() && frozen.iter().all(|step| !step.contains("SCAN")),
        "candidate.frozen lookups must not scan every run: {plan:?}"
    );
    assert!(
        frozen.iter().all(|step| step.contains("events_run_kind")),
        "candidate.frozen lookups must use the run index: {plan:?}"
    );
    Ok(())
}

fn binding_plan(path: &Path, candidate: &str) -> R<Vec<String>> {
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(&format!(
        "EXPLAIN QUERY PLAN {}",
        super::ROWLESS_BINDING_SQL
    ))?;
    Ok(statement
        .query_map(params![candidate], |row| row.get(3))?
        .collect::<Result<Vec<_>, _>>()?)
}

/// Each counted AC as (AC, counts in `passing`, its result current), and `passing`.
#[cfg(debug_assertions)]
type ChainCounts = (Vec<(String, Option<bool>, bool)>, usize);

/// DC-T06S2c item 2 on run R at one read (getRun's: the snapshot and the trace export together): each counted AC as
/// (AC, whether it counts in `passing` as the serialised snapshot says, whether its result nodes on the snapshot's
/// candidate under its revision are all labelled current by the trace and it has one), and `passing`. Each evidence's
/// ArtifactRef as the database resolves it.
#[cfg(debug_assertions)]
fn chain_counts(store: &Store, path: &Path) -> R<ChainCounts> {
    let projection = store.reader()?.run_projection("R")?.ok_or("no run R")?;
    let (view, trace) = (&projection.2, &projection.10);
    let conn = Connection::open(path)?;
    let resolves = |evidence: &str| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM evidence e JOIN artifacts a ON a.artifact_id = e.artifact_id \
             WHERE e.evidence_id = ?1)",
            params![evidence],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    };
    let nodes = crate::trace::labelled_nodes(trace, |_, _| None, resolves);
    let shown = serde_json::to_value(view)?;
    let candidate = view.candidate.as_ref().map(|c| c.candidate_id.as_str());
    let mut out = Vec::new();
    for (a, json) in view.acs.iter().zip(shown["acs"].as_array().ok_or("acs")?) {
        assert!(a.counted, "every AC of the fixture counts");
        let prefix = format!(
            "{}@{}/{}/",
            a.ac_id,
            view.spec_revision.unwrap_or_default(),
            candidate.unwrap_or_default()
        );
        let results: Vec<crate::trace::TraceLabel> = nodes
            .iter()
            .filter(|n| n.kind == crate::trace::NodeKind::Result && n.id.starts_with(&prefix))
            .map(|n| n.label)
            .collect();
        out.push((
            a.ac_id.clone(),
            json["passing"].as_bool(),
            !results.is_empty()
                && results
                    .iter()
                    .all(|l| *l == crate::trace::TraceLabel::Current),
        ));
    }
    Ok((out, view.passing))
}

/// M4T06S2-300 (Codex's round-2 probe; DC-T06S2c items 1 and 2): C1 verified, joined and ACCEPTED, then its only
/// record's ArtifactRef is lost (the debug-only fault seam). Its AC's chain is broken: it counts in neither `passing`
/// nor `accepted`, while the candidate's recorded state stays ACCEPTED and the display label is the projection's. Each
/// AC counts exactly when its result node is current, before and after.
#[cfg(debug_assertions)]
#[tokio::test]
async fn s2_fix4_an_accepted_candidates_lost_artifact_is_counted_no_more() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    accepted_c1(&store, &path).await?;
    let before = snapshot(&store)?;
    assert_eq!(counts(&before), (1, 1, 1));
    let chains_before = chain_counts(&store, &path)?;
    let evidence = before.acs[0].rows[0].evidence_id.clone();
    let artifact = store.debug_drop_evidence_artifact(&evidence).await?;
    assert!(!artifact.is_empty(), "the record named an artifact");
    let after = snapshot(&store)?;
    assert_eq!(
        counts(&after),
        (0, 0, 1),
        "the accepted candidate's only evidence no longer resolves: not counted"
    );
    assert_eq!(
        texts(&path, "SELECT state FROM candidates")?,
        ["ACCEPTED"],
        "the recorded state is not changed"
    );
    assert_eq!(
        shown(&after),
        shown(&before),
        "the display labels are unchanged"
    );
    let chains_after = chain_counts(&store, &path)?;
    for (at, (acs, passing), want) in [
        ("before", &chains_before, vec![before.acs[0].ac_id.clone()]),
        ("after", &chains_after, Vec::new()),
    ] {
        let current: Vec<String> = acs.iter().filter(|a| a.2).map(|a| a.0.clone()).collect();
        assert_eq!(current, want, "{at}: the ACs whose result is current");
        assert_eq!(*passing, current.len(), "{at}: passing is their number");
        let differ: Vec<_> = acs.iter().filter(|a| a.1 != Some(a.2)).collect();
        assert!(
            differ.is_empty(),
            "{at}: an AC counts in passing exactly when its result is current: {differ:?}"
        );
    }
    Ok(())
}

/// A release build does not compile the debug-only fault seam that loses the artifact (CR-028 §5.1): the test is listed,
/// not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the lost artifact needs the debug-only fault seam (CR-028 §5.1); run the debug build's tests"]
async fn s2_fix4_an_accepted_candidates_lost_artifact_is_counted_no_more() -> R {
    Ok(())
}

/// M4T06S2-401 (DC-T06S2d item 3): getRun reads the bound evidence metadata of every row of its latest candidate in one
/// statement, however often a check ran. The same AC's check is recorded 1, 4 and 8 times on one candidate through the
/// evidence producer (`Store::record_evidence`, by a qa attempt outside any round, so each record writes its row at
/// once); each getRun projection then runs one evidence-link statement, while the AC's rows keep the full history and
/// it still counts (its chains are current).
#[cfg(debug_assertions)]
#[tokio::test]
async fn s2_fix5_get_run_reads_the_evidence_links_in_one_statement() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(dir.path())?;
    let candidate = freeze_d(&store, &path, 0, 'b').await?;
    store.debug_insert_unplanned_task("R", "T-qa", "qa").await?;
    store
        .create_attempt(crate::persistence::NewAttempt {
            attempt_id: "A-qa".to_owned(),
            task_id: "T-qa".to_owned(),
            session_id: None,
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 1,
            agent: None,
        })
        .await?;
    let mut seen = Vec::new();
    for n in 1..=8 {
        let mut record =
            crate::persistence::evidence::tests::recording(&format!("rec-{n}"), &candidate, "A-qa");
        record.rows[0].ac_id = "AC-1-01".to_owned();
        store.record_evidence(record).await?;
        if [1, 4, 8].contains(&n) {
            let before = super::LINK_STATEMENTS.with(std::cell::Cell::get);
            let projection = store.reader()?.run_projection("R")?.ok_or("no run R")?;
            let ran = super::LINK_STATEMENTS.with(std::cell::Cell::get) - before;
            let view = &projection.2;
            let ac = view
                .acs
                .iter()
                .find(|a| a.ac_id == "AC-1-01")
                .ok_or("AC-1-01 shown")?;
            seen.push((n, ac.rows.len(), ac.passing, ran));
        }
    }
    assert_eq!(
        seen,
        [(1, 1, true, 1), (4, 4, true, 1), (8, 8, true, 1)],
        "(checks, rows of the AC, it counts, evidence-link statements of one getRun)"
    );
    Ok(())
}

/// A release build does not compile the debug-only seam for the qa task outside any plan (CR-028 §5.1): the test is
/// listed, not run.
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the qa task outside any plan needs the debug-only fixture seam (CR-028 §5.1); run the debug build's tests"]
async fn s2_fix5_get_run_reads_the_evidence_links_in_one_statement() -> R {
    Ok(())
}
