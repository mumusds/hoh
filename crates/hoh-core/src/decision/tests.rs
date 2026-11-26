//! The verdict rules on in-memory snapshots; the database-backed acceptance tests are in persistence.

use super::*;
use crate::protocol::AllVariants;
use RejectionReason::*;
use serde_json::json;

fn caps(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn task(id: &str, state: TaskState) -> TaskView {
    TaskView {
        task_id: id.to_owned(),
        state,
        revision: 4,
        spec_id: Some("s2".to_owned()),
        kind: TaskKind::Work,
        role: "developer".to_owned(),
        cost_estimate: 1,
        writer: true,
        dependencies: vec![("T0".to_owned(), TaskState::Accepted)],
        requirements: caps(&["REQ-1"]),
        retry_at: None,
        runtime_owned: false,
        held_by_open_round: false,
    }
}

/// Run at revision 7, epoch 3, RUNNING on spec s2; T1 READY; developer bound with what it needs; budget 1.
fn snapshot() -> Snapshot {
    Snapshot {
        run: RunView {
            state: RunState::Running,
            revision: 7,
            spec_id: Some("s2".to_owned()),
            spec_sha256: Some("b".repeat(64)),
        },
        commander_epoch: Some(3),
        task: Some(task("T1", TaskState::Ready)),
        target: Some(BindingView {
            role_epoch: 5,
            active: true,
            blocked: false,
            pending: Vec::new(),
            capabilities: caps(&["structured_events", "command_exec"]),
        }),
        required_capabilities: Some(caps(&["structured_events", "command_exec"])),
        budget_headroom: Some(1),
        budget_stop: None,
        free_slot: Some("writer".to_owned()),
        // C1 is the run's one candidate in use; it has no passing evidence yet.
        evidence: Evidence {
            live: caps(&["C1"]),
            ..Evidence::default()
        },
        quiet: crate::decision::Quiet::default(),
        assumptions: None,
        readiness: None,
        admission: None,
        baselined: true,
        low_space: None,
    }
}

fn proposal(payload: serde_json::Value) -> Proposal {
    Proposal {
        decision_id: "d1".to_owned(),
        run_id: "R".to_owned(),
        role_epoch: 3,
        expected_revision: 7,
        spec_sha256: "b".repeat(64),
        candidate_id: Some("C1".to_owned()),
        causation_id: None,
        payload: serde_json::from_value(payload).expect("payload"),
    }
}

fn dispatch_t1() -> Proposal {
    proposal(json!({"kind": "dispatch", "task_id": "T1", "role": "developer"}))
}

fn reason(p: &Proposal, s: &Snapshot) -> RejectionReason {
    match validate(p, s) {
        Err(r) => r.reason,
        Ok(effect) => panic!("expected a rejection, got {effect:?}"),
    }
}

#[test]
fn a_valid_dispatch_leases_the_task_for_the_bound_epoch() {
    assert_eq!(
        validate(&dispatch_t1(), &snapshot()),
        Ok(Effect::Dispatch {
            task_id: "T1".to_owned(),
            task_revision: 4,
            role: "developer".to_owned(),
            role_epoch: 5,
            lease_kind: "writer".to_owned(),
        })
    );
}

#[test]
fn a_dispatch_whose_lease_is_held_is_refused_last() {
    // CR-007: the slot the task needs is held, so the proposal is refused and nothing moves.
    let mut held = snapshot();
    held.free_slot = None;
    let rejection = validate(&dispatch_t1(), &held).expect_err("dispatched without a lease");
    assert_eq!(rejection.reason, RejectionReason::LeaseUnavailable);
    // Every other reason comes first: a busy slot does not hide an unreachable budget.
    held.budget_headroom = Some(0);
    let rejection = validate(&dispatch_t1(), &held).expect_err("dispatched over budget");
    assert_eq!(rejection.reason, RejectionReason::BudgetNotReservable);
}

#[test]
fn a_run_whose_budget_stops_it_dispatches_nothing_by_decision_either() {
    // M2T19R-01: the run's persisted budget (a stop, or a cost limit with an unknown price) refuses a Commander's
    // dispatch as it stops the rounds.
    let mut stopped = snapshot();
    stopped.budget_stop = Some("deadline_at".to_owned());
    let rejection = validate(&dispatch_t1(), &stopped).expect_err("dispatched past its budget");
    assert_eq!(rejection.reason, RejectionReason::BudgetNotReservable);
    assert!(
        rejection.detail.contains("deadline_at"),
        "{}",
        rejection.detail
    );
}

#[test]
fn a_task_waiting_for_its_retry_is_not_dispatched_before_it() {
    // REQ-042 behaviour 2, CR-009: a READY task whose next_retry_at is still ahead is refused, before its lease is
    // looked at; once due (no retry_at), it is dispatched.
    let mut waiting = snapshot();
    if let Some(t) = &mut waiting.task {
        t.retry_at = Some("2026-11-07T00:02:41Z".to_owned());
    }
    let rejection = validate(&dispatch_t1(), &waiting).expect_err("dispatched before its retry");
    assert_eq!(rejection.reason, RejectionReason::RetryNotDue);
    assert!(
        rejection.detail.contains("2026-11-07T00:02:41Z"),
        "{}",
        rejection.detail
    );
    waiting.free_slot = None;
    let rejection = validate(&dispatch_t1(), &waiting).expect_err("dispatched without a lease");
    assert_eq!(rejection.reason, RejectionReason::RetryNotDue);
    assert!(validate(&dispatch_t1(), &snapshot()).is_ok());
}

#[test]
fn the_fences_come_first_in_order() {
    // A proposal stale in every way is refused for its epoch, then its revision, then its specification.
    let mut p = dispatch_t1();
    p.role_epoch = 2;
    p.expected_revision = 6;
    p.spec_sha256 = "a".repeat(64);
    let mut s = snapshot();
    s.task = None;
    assert_eq!(reason(&p, &s), StaleRoleEpoch);
    p.role_epoch = 3;
    assert_eq!(reason(&p, &s), StaleRevision);
    p.expected_revision = 7;
    assert_eq!(reason(&p, &s), SpecMismatch);
    // No commander binding: no epoch is current.
    let mut unbound = snapshot();
    unbound.commander_epoch = None;
    assert_eq!(reason(&dispatch_t1(), &unbound), StaleRoleEpoch);
    // A run without a specification yet has nothing to be stale against.
    let mut early = snapshot();
    early.run.spec_sha256 = None;
    assert!(
        validate(
            &proposal(json!({"kind": "record_assumption", "statement": "s", "basis": "b"})),
            &early
        )
        .is_ok()
    );
}

#[test]
fn decisions_apply_to_working_runs_only() {
    for state in [
        RunState::PauseRequested,
        RunState::Paused,
        RunState::WaitingExternal,
        RunState::Blocked,
        RunState::CancelRequested,
        RunState::Incomplete,
        RunState::Completed,
        RunState::Cancelled,
        RunState::Failed,
    ] {
        let mut s = snapshot();
        s.run.state = state;
        assert_eq!(reason(&dispatch_t1(), &s), IllegalTransition, "{state:?}");
    }
}

#[test]
fn a_dispatch_needs_accepted_dependencies_a_ready_task_capabilities_and_budget() {
    let check = |edit: fn(&mut Snapshot), expected: RejectionReason| {
        let mut s = snapshot();
        edit(&mut s);
        assert_eq!(reason(&dispatch_t1(), &s), expected);
    };
    check(|s| s.task = None, IllegalTransition);
    check(
        |s| {
            if let Some(t) = &mut s.task {
                t.spec_id = Some("s1".to_owned());
            }
        },
        SpecMismatch,
    );
    // A PENDING task whose dependency runs: the dependency is the reason, not the state.
    check(
        |s| {
            if let Some(t) = &mut s.task {
                t.state = TaskState::Pending;
                t.dependencies.push(("T3".to_owned(), TaskState::Running));
            }
        },
        DependencyNotAccepted,
    );
    check(
        |s| {
            if let Some(t) = &mut s.task {
                t.state = TaskState::Leased;
            }
        },
        IllegalTransition,
    );
    check(|s| s.target = None, RoleCapabilityMissing);
    check(
        |s| {
            if let Some(b) = &mut s.target {
                b.active = false;
            }
        },
        RoleCapabilityMissing,
    );
    check(
        |s| {
            s.target = Some(BindingView {
                role_epoch: 1,
                active: true,
                blocked: false,
                pending: Vec::new(),
                capabilities: caps(&["structured_events"]),
            })
        },
        RoleCapabilityMissing,
    );
    check(|s| s.required_capabilities = None, RoleCapabilityMissing);
    check(
        |s| {
            if let Some(t) = &mut s.task {
                t.cost_estimate = 3;
            }
        },
        BudgetNotReservable,
    );
    // No limit: any cost.
    let mut s = snapshot();
    s.budget_headroom = None;
    if let Some(t) = &mut s.task {
        t.cost_estimate = 5;
    }
    assert!(validate(&dispatch_t1(), &s).is_ok());
}

/// The snapshot with its target binding ACTIVE but held by `pending`, its session's capabilities `capabilities`.
fn held(pending: &[Pending], capabilities: &[&str]) -> Snapshot {
    let mut s = snapshot();
    s.target = Some(BindingView {
        role_epoch: 5,
        active: pending.is_empty(),
        blocked: false,
        pending: pending.to_vec(),
        capabilities: caps(capabilities),
    });
    s
}

#[test]
fn a_binding_changing_by_itself_is_role_binding_pending_in_the_crs_order() {
    // CR-025 (ROLE_BINDING_PENDING): each of the five changes alone is ROLE_BINDING_PENDING, its detail saying which; no
    // binding, a BLOCKED one and no role contract stay ROLE_CAPABILITY_MISSING whatever is pending; a capability the
    // session lacks beats a handover of that session (it is the one that will serve) and is not judged under a team
    // change, a rebind or no session; no session with an undelivered handover is pending.
    use Pending::*;
    let all = ["structured_events", "command_exec"];
    let lacking = ["structured_events"];
    for one in [
        TeamChange,
        ResourceUpgrade,
        Rebind,
        NoSession,
        HandoverUndelivered,
        FirstInputInFlight,
    ] {
        let rejection = validate(&dispatch_t1(), &held(&[one], &all)).err();
        assert_eq!(
            rejection.as_ref().map(|r| r.reason),
            Some(RoleBindingPending),
            "{one:?}"
        );
        assert!(
            rejection.is_some_and(|r| r.detail.contains(one.describe())),
            "{one:?}: detail"
        );
        let mut s = held(&[one], &all);
        s.required_capabilities = None;
        assert_eq!(
            reason(&dispatch_t1(), &s),
            RoleCapabilityMissing,
            "{one:?} without a role contract"
        );
        let mut s = held(&[one], &all);
        if let Some(b) = &mut s.target {
            b.blocked = true;
        }
        assert_eq!(
            reason(&dispatch_t1(), &s),
            RoleCapabilityMissing,
            "{one:?} and BLOCKED"
        );
    }
    for (pending, expected) in [
        (vec![HandoverUndelivered], RoleCapabilityMissing),
        (vec![FirstInputInFlight], RoleCapabilityMissing),
        (vec![TeamChange], RoleBindingPending),
        (vec![ResourceUpgrade], RoleBindingPending),
        (vec![Rebind], RoleBindingPending),
        (vec![NoSession], RoleBindingPending),
        (vec![TeamChange, FirstInputInFlight], RoleBindingPending),
    ] {
        assert_eq!(
            reason(&dispatch_t1(), &held(&pending, &lacking)),
            expected,
            "{pending:?} with a capability lacking"
        );
    }
    assert_eq!(
        reason(
            &dispatch_t1(),
            &held(&[NoSession, HandoverUndelivered], &[])
        ),
        RoleBindingPending
    );
    let mut s = snapshot();
    s.target = None;
    assert_eq!(
        reason(&dispatch_t1(), &s),
        RoleCapabilityMissing,
        "no binding"
    );
    // Nothing pending: dispatched as before.
    assert!(validate(&dispatch_t1(), &held(&[], &all)).is_ok());
}

#[test]
fn the_commander_proposes_only_its_task_moves() {
    for &from in TaskState::ALL {
        for &to in TaskState::ALL {
            let mut s = snapshot();
            if let Some(t) = &mut s.task {
                t.state = from;
            }
            s.evidence
                .candidates
                .insert("C1".to_owned(), caps(&["REQ-1"]));
            let p = proposal(json!({"kind": "transition_task", "task_id": "T1", "to_state": to}));
            let verdict = validate(&p, &s);
            // ADR-011 §3.3, stated here independently of the implementation's table (M2T02R-05).
            use TaskState::*;
            let expected = matches!(
                (from, to),
                (Pending, Ready)
                    | (Pending, Cancelled)
                    | (Ready, Pending)
                    | (Ready, Cancelled)
                    | (Implemented, Ready)
                    | (Implemented, Cancelled)
                    | (Verifying, Accepted)
            );
            assert_eq!(verdict.is_ok(), expected, "{from:?} -> {to:?}: {verdict:?}");
            if !expected {
                assert_eq!(reason(&p, &s), IllegalTransition);
            }
        }
    }
}

#[test]
fn leasing_goes_through_dispatch_only() {
    // READY -> LEASED is in the table, but only a dispatch, with its dependency, capability and budget checks, takes it.
    let lease = proposal(json!({"kind": "transition_task", "task_id": "T1", "to_state": "LEASED"}));
    assert_eq!(reason(&lease, &snapshot()), IllegalTransition);
    assert!(validate(&dispatch_t1(), &snapshot()).is_ok());
}

#[test]
fn a_task_is_accepted_only_on_evidence_and_ready_only_on_accepted_dependencies() {
    let accept =
        proposal(json!({"kind": "transition_task", "task_id": "T1", "to_state": "ACCEPTED"}));
    let mut s = snapshot();
    if let Some(t) = &mut s.task {
        t.state = TaskState::Verifying;
    }
    assert_eq!(reason(&accept, &s), EvidenceGateUnmet);
    // Evidence for another requirement, or a task without requirements, is not enough.
    s.evidence
        .candidates
        .insert("C1".to_owned(), caps(&["REQ-2"]));
    assert_eq!(reason(&accept, &s), EvidenceGateUnmet);
    let mut none = s.clone();
    if let Some(t) = &mut none.task {
        t.requirements.clear();
    }
    assert_eq!(reason(&accept, &none), EvidenceGateUnmet);
    s.evidence
        .candidates
        .insert("C1".to_owned(), caps(&["REQ-1", "REQ-2"]));
    assert!(validate(&accept, &s).is_ok());
    // Only the candidate the proposal names counts, and only as the run's one candidate in use (M2T02R-01).
    let mut unnamed = accept.clone();
    unnamed.candidate_id = None;
    assert_eq!(reason(&unnamed, &s), EvidenceGateUnmet);
    let mut other = accept.clone();
    other.candidate_id = Some("C2".to_owned());
    assert_eq!(reason(&other, &s), CandidateMismatch);
    let mut two = s.clone();
    two.evidence.live.insert("C2".to_owned());
    assert_eq!(reason(&accept, &two), CandidateMismatch);

    let ready = proposal(json!({"kind": "transition_task", "task_id": "T1", "to_state": "READY"}));
    let mut s = snapshot();
    if let Some(t) = &mut s.task {
        t.state = TaskState::Pending;
        t.dependencies.push(("T3".to_owned(), TaskState::Running));
    }
    assert_eq!(reason(&ready, &s), DependencyNotAccepted);
}

#[test]
fn the_commander_cannot_complete_a_run_without_evidence_or_drive_suspension() {
    let complete = |accepted: serde_json::Value| {
        proposal(
            json!({"kind": "transition_run", "to_state": "COMPLETED", "accepted_requirements": accepted}),
        )
    };
    let mut s = snapshot();
    s.run.state = RunState::Verifying;
    s.evidence.required = caps(&["REQ-1", "REQ-2"]);
    assert_eq!(reason(&complete(json!(["REQ-1"])), &s), EvidenceGateUnmet);
    s.evidence
        .candidates
        .insert("C1".to_owned(), caps(&["REQ-1"]));
    assert_eq!(reason(&complete(json!([])), &s), EvidenceGateUnmet);
    // Evidence of another candidate does not count for the named one (M2T02R-01).
    s.evidence
        .candidates
        .insert("C0".to_owned(), caps(&["REQ-1", "REQ-2"]));
    assert_eq!(reason(&complete(json!([])), &s), EvidenceGateUnmet);
    s.evidence
        .candidates
        .insert("C1".to_owned(), caps(&["REQ-1", "REQ-2"]));
    assert_eq!(
        validate(&complete(json!(["REQ-1"])), &s),
        Ok(Effect::TransitionRun {
            from: RunState::Verifying,
            to: RunState::Completed
        })
    );
    // An older candidate that passed is not the current one while a newer one is in use.
    let mut stale = complete(json!([]));
    stale.candidate_id = Some("C0".to_owned());
    assert_eq!(reason(&stale, &s), CandidateMismatch);
    let mut two = s.clone();
    two.evidence.live.insert("C0".to_owned());
    assert_eq!(reason(&complete(json!([])), &two), CandidateMismatch);
    // Claiming an extra requirement needs its evidence too.
    assert_eq!(reason(&complete(json!(["REQ-3"])), &s), EvidenceGateUnmet);
    // A specification without required requirements gives nothing to complete.
    s.evidence.required.clear();
    assert_eq!(reason(&complete(json!([])), &s), EvidenceGateUnmet);
    // Only from VERIFYING (the table), and never into or out of suspension (the Commander's boundary).
    let mut running = snapshot();
    running.evidence.required = caps(&["REQ-1"]);
    running
        .evidence
        .candidates
        .insert("C1".to_owned(), caps(&["REQ-1"]));
    assert_eq!(reason(&complete(json!([])), &running), IllegalTransition);
    for to in [
        RunState::PauseRequested,
        RunState::WaitingExternal,
        RunState::Blocked,
        RunState::CancelRequested,
    ] {
        let p = proposal(json!({"kind": "transition_run", "to_state": to}));
        assert_eq!(reason(&p, &running), IllegalTransition, "{to:?}");
    }
    let verify = proposal(json!({"kind": "transition_run", "to_state": "VERIFYING"}));
    assert!(validate(&verify, &running).is_ok());
    let claim = proposal(
        json!({"kind": "transition_run", "to_state": "VERIFYING", "accepted_requirements": ["REQ-9"]}),
    );
    assert_eq!(reason(&claim, &running), EvidenceGateUnmet);
    for to in [RunState::Incomplete, RunState::Failed] {
        let p = proposal(json!({"kind": "transition_run", "to_state": to}));
        assert!(validate(&p, &running).is_ok(), "{to:?}");
    }
}

#[test]
fn a_request_for_a_person_is_reported_not_judged_and_create_tasks_is_applied() {
    // A request for a person passes the fences and is applied by its answer (docs/adr/ADR-031.md decision 7);
    // create_tasks is applied by the decision itself (decision 2).
    let ask = proposal(
        json!({"kind": "request_user_decision", "question_id": "q", "question": "?", "requires_user": true}),
    );
    assert!(!ask.applicable());
    assert_eq!(
        validate(&ask, &snapshot()),
        Ok(Effect::Unsupported("request_user_decision"))
    );
    let plan = proposal(json!({"kind": "create_tasks", "plan": {"tasks": [{
        "task_id": "T9", "title": "t", "role": "developer", "writer": true, "depends_on": [], "requirement_ids": []}]}}));
    assert!(plan.applicable());
    assert_eq!(validate(&plan, &snapshot()), Ok(Effect::CreateTasks));
    assert!(dispatch_t1().applicable());
}

fn message(payload: serde_json::Value) -> Message {
    serde_json::from_value(json!({
        "schema_version": "1.0", "message_id": "m1", "run_id": "R", "task_id": "T1", "attempt_id": "A1",
        "sender_role": "commander", "recipient_role": "runtime", "role_epoch": 3, "correlation_id": "c1",
        "causation_id": null, "idempotency_key": "k1", "expected_revision": 7, "spec_sha256": "b".repeat(64),
        "candidate_id": "C1", "kind": "decision", "payload": payload
    }))
    .expect("message")
}

#[test]
fn a_proposal_is_read_from_a_commander_decision_message_with_a_schema_valid_payload() {
    let p = Proposal::from_message(&message(
        json!({"kind": "dispatch", "task_id": "T1", "role": "developer"}),
    ))
    .expect("proposal");
    assert_eq!(
        (
            p.decision_id.as_str(),
            p.run_id.as_str(),
            p.role_epoch,
            p.expected_revision
        ),
        ("m1", "R", 3, 7)
    );
    assert_eq!(p.candidate_id.as_deref(), Some("C1"));
    assert_eq!(
        (p.kind(), p.task_id(), p.target_role()),
        ("dispatch", Some("T1"), Some("developer"))
    );
    for bad in [
        json!({"kind": "dispatch", "task_id": "", "role": "developer"}),
        json!({"kind": "dispatch", "task_id": "T1"}),
        json!({"kind": "dispatch", "task_id": "T1", "role": "developer", "extra": 1}),
        json!({"kind": "transition_task", "task_id": "T1", "to_state": "DONE"}),
        json!({"kind": "launch"}),
    ] {
        assert!(
            matches!(
                Proposal::from_message(&message(bad.clone())),
                Err(ProposalError::Payload(DecodeError::Schema(_)))
            ),
            "{bad}"
        );
    }
    let mut m = message(json!({"kind": "record_assumption", "statement": "s", "basis": "b"}));
    m.kind = MessageKind::Steer;
    assert!(matches!(
        Proposal::from_message(&m),
        Err(ProposalError::NotADecision(MessageKind::Steer))
    ));
    m.kind = MessageKind::Decision;
    m.sender_role = "developer".to_owned();
    assert!(matches!(
        Proposal::from_message(&m),
        Err(ProposalError::NotFromCommander(_))
    ));
}

#[test]
fn a_supervision_task_is_moved_by_no_decision() {
    // docs/adr/ADR-025.md appendix: a supervision task (role commander) is the Commander's own turn: no dispatch and
    // no task move of it is applied.
    let mut s = snapshot();
    let mut own = task("W/turn/0", TaskState::Ready);
    own.role = "commander".to_owned();
    s.task = Some(own);
    assert_eq!(
        reason(
            &proposal(json!({"kind": "dispatch", "task_id": "W/turn/0", "role": "commander"})),
            &s
        ),
        IllegalTransition
    );
    assert_eq!(
        reason(
            &proposal(
                json!({"kind": "transition_task", "task_id": "W/turn/0", "to_state": "CANCELLED", "reason": "x"})
            ),
            &s
        ),
        IllegalTransition
    );
}

#[test]
fn a_verifier_task_is_the_runtimes_and_moved_or_dispatched_by_no_decision() {
    // docs/adr/ADR-028.md decision 10: a round's verifier task (runtime_owned) is ILLEGAL_TRANSITION for every
    // Commander dispatch and task move, whatever its state.
    for state in [TaskState::Ready, TaskState::Blocked, TaskState::Running] {
        let mut s = snapshot();
        let mut verifier = task("C/round/1/task/qa", state);
        (verifier.role, verifier.writer, verifier.runtime_owned) = ("qa".to_owned(), false, true);
        s.task = Some(verifier);
        assert_eq!(
            reason(
                &proposal(
                    json!({"kind": "dispatch", "task_id": "C/round/1/task/qa", "role": "qa"})
                ),
                &s
            ),
            IllegalTransition,
            "{state:?}"
        );
        for to in ["CANCELLED", "READY", "BLOCKED"] {
            assert_eq!(
                reason(
                    &proposal(
                        json!({"kind": "transition_task", "task_id": "C/round/1/task/qa", "to_state": to,
                        "reason": "x"})
                    ),
                    &s
                ),
                IllegalTransition,
                "{state:?} -> {to}"
            );
        }
    }
}

#[test]
fn test_008_02_draft_kind_refuses_every_commander_task_operation() {
    for kind in [TaskKind::Work, TaskKind::SpecDraft] {
        assert_eq!(TaskKind::from_name(kind.as_str()), Some(kind));
    }
    assert_eq!(TaskKind::from_name("unknown"), None);
    for spec in [None, Some("s2".to_owned())] {
        for state in TaskState::ALL {
            let mut s = snapshot();
            let mut draft = task("T1", *state);
            draft.kind = TaskKind::SpecDraft;
            draft.spec_id = spec.clone();
            // Kind is authoritative even when a caller omitted the derived runtime_owned flag.
            draft.runtime_owned = false;
            s.task = Some(draft);
            assert_eq!(reason(&dispatch_t1(), &s), IllegalTransition);
            for target in TaskState::ALL {
                let p = proposal(
                    json!({"kind":"transition_task","task_id":"T1","to_state":target,"reason":"fixture"}),
                );
                assert_eq!(reason(&p, &s), IllegalTransition, "{state:?} -> {target:?}");
            }
        }
    }
    let mut s = snapshot();
    s.run.spec_id = None;
    s.task.as_mut().unwrap().spec_id = None;
    assert_eq!(
        reason(&dispatch_t1(), &s),
        SpecMismatch,
        "two absent specs are not a dispatch match"
    );
}

#[test]
fn a_blocked_or_waiting_run_takes_task_moves_and_assumptions_only() {
    // docs/adr/ADR-025.md decision 6 (-101, -153, -254): BLOCKED and WAITING_EXTERNAL judge transition_task and
    // record_assumption; dispatch and transition_run are ILLEGAL_TRANSITION there; a paused run takes none.
    let assumption = proposal(json!({"kind": "record_assumption", "statement": "s", "basis": "b"}));
    let to_ready = proposal(
        json!({"kind": "transition_task", "task_id": "T1", "to_state": "CANCELLED", "reason": "not needed"}),
    );
    let run = proposal(json!({"kind": "transition_run", "to_state": "VERIFYING", "reason": "r"}));
    for state in [RunState::Blocked, RunState::WaitingExternal] {
        let mut s = snapshot();
        s.run.state = state;
        assert!(validate(&assumption, &s).is_ok(), "{state:?}");
        assert!(validate(&to_ready, &s).is_ok(), "{state:?}");
        assert_eq!(reason(&dispatch_t1(), &s), IllegalTransition, "{state:?}");
        assert_eq!(reason(&run, &s), IllegalTransition, "{state:?}");
    }
    let mut paused = snapshot();
    paused.run.state = RunState::Paused;
    assert_eq!(reason(&assumption, &paused), IllegalTransition);
}

#[test]
fn a_blocked_or_waiting_run_judges_a_request_for_a_person() {
    // M2T08R-02 (docs/adr/ADR-025.md v13 decision 6): asking a person moves no run, and BLOCKED is when one is
    // asked: request_user_decision passes the fences on a BLOCKED or WAITING_EXTERNAL run (unsupported, not applied);
    // stale, it is rejected like any decision.
    let ask = proposal(
        json!({"kind": "request_user_decision", "question_id": "q", "question": "?", "requires_user": true}),
    );
    for state in [RunState::Blocked, RunState::WaitingExternal] {
        let mut s = snapshot();
        s.run.state = state;
        assert_eq!(
            validate(&ask, &s),
            Ok(Effect::Unsupported("request_user_decision")),
            "{state:?}"
        );
        s.commander_epoch = Some(ask.role_epoch + 1);
        assert_eq!(reason(&ask, &s), StaleRoleEpoch, "{state:?}");
    }
}

#[test]
fn an_unattended_assumption_must_cite_a_listed_key() {
    // REQ-030 behaviour 4 (AC-030-02, CR-033): in an unattended run a record_assumption's basis is
    // `assumptions.<class>` with the class listed in the run's configuration snapshot, else it is REJECTED
    // ASSUMPTION_NOT_LISTED and its details name the key; an interactive run's basis is not checked.
    let assume = |basis: &str| {
        proposal(json!({"kind": "record_assumption", "statement": "s", "basis": basis}))
    };
    let mut s = snapshot();
    assert_eq!(s.assumptions, None, "an interactive run");
    assert_eq!(
        validate(&assume("anything"), &s),
        Ok(Effect::RecordAssumption)
    );
    s.assumptions = Some(caps(&["language"]));
    assert_eq!(
        validate(&assume("assumptions.language"), &s),
        Ok(Effect::RecordAssumption)
    );
    for (basis, key) in [
        ("assumptions.product_direction", Some("product_direction")),
        ("assumptions.Language", Some("Language")),
        ("assumptions.", Some("")),
        ("language", None),
        ("项目的 contracts/requirements.json", None),
        (" assumptions.language", None),
    ] {
        let rejection = validate(&assume(basis), &s).expect_err(basis);
        assert_eq!(rejection.reason, AssumptionNotListed, "{basis}");
        assert!(
            rejection.detail.contains(basis),
            "{basis}: {}",
            rejection.detail
        );
        assert_eq!(
            rejection.details,
            Some(json!({"basis": basis, "key": key, "listed": ["language"]})),
            "{basis}"
        );
    }
    s.assumptions = Some(BTreeSet::new());
    let rejection = validate(&assume("assumptions.language"), &s).expect_err("empty table");
    assert_eq!(rejection.reason, AssumptionNotListed);
    assert_eq!(
        rejection.details,
        Some(json!({"basis": "assumptions.language", "key": "language", "listed": []}))
    );
}

/// REQ-031 failure mode 3 (docs/adr/ADR-035.md decision 4): a transition_run to READY while readiness does not pass
/// is ILLEGAL_TRANSITION with its reasons as details; with readiness passed it is applied; a run with no readiness
/// judged (none read) is not refused for it.
#[test]
fn a_transition_to_ready_is_refused_while_readiness_does_not_pass() {
    use crate::readiness::{Code, Readiness, Reason};
    let mut specifying = snapshot();
    specifying.run.state = RunState::Specifying;
    let ready = proposal(json!({"kind": "transition_run", "to_state": "READY"}));
    specifying.readiness = Some(Readiness::NotReady(vec![Reason {
        code: Code::MissingAc,
        ids: vec!["REQ-B1".to_owned()],
        detail: None,
    }]));
    let refused = validate(&ready, &specifying).expect_err("not ready");
    assert_eq!(refused.reason, IllegalTransition);
    assert_eq!(
        refused.details,
        Some(json!({"reasons": [{"reason": "missing_ac", "ids": ["REQ-B1"]}]}))
    );
    assert!(refused.detail.contains("missing_ac"), "{}", refused.detail);
    specifying.readiness = Some(Readiness::Ready);
    assert!(validate(&ready, &specifying).is_ok());
    specifying.readiness = None;
    assert!(validate(&ready, &specifying).is_ok());
}

#[test]
fn leaving_discovering_before_the_baseline_is_an_illegal_transition() {
    // REQ-028 behaviour 1 (CR26D-151): the Commander cannot move a run out of DISCOVERING before run.baseline.
    let mut s = snapshot();
    s.run.state = RunState::Discovering;
    s.baselined = false;
    let specify = proposal(json!({"kind": "transition_run", "to_state": "SPECIFYING"}));
    assert_eq!(reason(&specify, &s), IllegalTransition);
    s.baselined = true;
    assert_eq!(
        validate(&specify, &s),
        Ok(Effect::TransitionRun {
            from: RunState::Discovering,
            to: RunState::Specifying
        })
    );
    // Entering it needs no baseline.
    let mut created = snapshot();
    created.run.state = RunState::Created;
    created.baselined = false;
    let discover = proposal(json!({"kind": "transition_run", "to_state": "DISCOVERING"}));
    assert!(validate(&discover, &created).is_ok());
}

#[test]
fn role_binding_pending_outranks_storage_low_space_and_readonly_bypasses_low_space() {
    let low = crate::space::LowSpace {
        available_bytes: 1_000,
        required_bytes: 34_603_008,
        min_free_bytes: 33_554_432,
    };
    let req = proposal(json!({"kind": "dispatch", "task_id": "T1", "role": "developer"}));
    let mut s = held(
        &[Pending::NoSession],
        &["structured_events", "command_exec"],
    );
    s.low_space = Some(low);
    let err = validate(&req, &s).expect_err("must reject");
    assert_eq!(err.reason, RejectionReason::RoleBindingPending);

    let mut s2 = snapshot();
    s2.low_space = Some(low);
    let err2 = validate(&req, &s2).expect_err("must reject low space");
    assert_eq!(err2.reason, RejectionReason::StorageLowSpace);
    assert_eq!(err2.details, Some(low.details_json()));

    let mut s3 = snapshot();
    s3.low_space = Some(low);
    if let Some(task) = &mut s3.task {
        task.writer = false;
    }
    assert!(validate(&req, &s3).is_ok());
}
