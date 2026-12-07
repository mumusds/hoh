use super::super::faults::{Rule, Tag};
use super::*;
fn controlled() -> TurnFacts {
    let mut f = TurnFacts::new("cancel", "claude", Family::Claude, Probe::LoggedIn);
    f.attempts =
        vec![json!({"attempt_id":"A-cancel","pid":42,"state":"CANCELLED","cancel_requested":1})];
    f.raw_log = true;
    f.raw_file = "stdout.jsonl".into();
    f.cancel_accepted = Some(true);
    f.cancel = Some(Cancel::Controlled("observed tool, sleep and detach".into()));
    f
}
fn fault(family: Family) -> Fault {
    Fault {
        family,
        rule: Rule {
            id: "recorded_auth",
            tag: Tag::Auth,
        },
        attempt: "A-prior".into(),
        at: "stdout.jsonl:2@101".into(),
    }
}
#[test]
fn fix2_turn_unknown_probe_and_staffing_refusal_p6a_a2_a2c() {
    for probe in [Probe::Unknown, Probe::Missing, Probe::LoggedIn] {
        for binding in [true, false] {
            let mut f = TurnFacts::new("cancel", "claude", Family::Claude, probe);
            if binding {
                f.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH","missing_json":"[]"}));
            } else {
                f.attempts = vec![json!({"state":"FAILED","failure_reason":"BLOCKED_AUTH"})];
            }
            assert_eq!(f.turn().probe, probe);
            let got = judge_turns(std::slice::from_ref(&f));
            assert_eq!(
                got[0].row,
                match probe {
                    Probe::Unknown => verdict::Row::G,
                    Probe::Missing => verdict::Row::D,
                    Probe::LoggedIn => verdict::Row::B,
                }
            );
            f.prior_frames = vec![fault(Family::Claude)];
            assert_eq!(judge_turns(&[f])[0].row, verdict::Row::D);
        }
    }
    assert!(
        staffing_refusal(Some(
            &json!({"missing_json":"[{\"reason\":\"LoginMissing\"}]"})
        ))
        .is_some()
    );
    assert!(
        staffing_refusal(Some(
            &json!({"state":"ACTIVE","blocked_reason":null,"missing_json":"[]"})
        ))
        .is_none()
    );
}
#[test]
fn fix2_turn_foreign_auth_never_latches_claude_a1() {
    let mut f = controlled();
    f.prior_frames = vec![fault(Family::Pi)];
    assert!(f.turn().latch.is_none());
    assert_eq!(
        judge_turns(std::slice::from_ref(&f))[0].status,
        Status::Pass
    );
    f.prior_frames = vec![fault(Family::Claude)];
    assert!(
        f.turn().latch.is_none(),
        "a started turn is not a pre-start latch refusal"
    );
    assert_eq!(
        judge_turns(std::slice::from_ref(&f))[0].status,
        Status::Pass
    );
    f.attempts.clear();
    f.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH"}));
    assert_eq!(f.turn().latch, Some(fault(Family::Claude)));
}
#[test]
fn fix2_turn_rule5_uses_verdict_pass_including_cancelled_p6c() {
    let cancel = controlled();
    assert_eq!(
        cancel.turn().outcome,
        Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled)
        }
    );
    let mut missing = TurnFacts::new("claude", "claude", Family::Claude, Probe::Missing);
    missing.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH"}));
    assert_eq!(judge_turns(&[missing.clone()])[0].row, verdict::Row::D);
    let got = judge_turns(&[missing.clone(), cancel.clone()]);
    assert_eq!(got[0].row, verdict::Row::B);
    assert_eq!(got[1].status, Status::Pass);
    let mut failed = cancel;
    failed.assertions = vec![Assertion::new(
        "prefix",
        Class::ProductAction,
        Seen::Fails("changed".into()),
    )];
    assert_eq!(judge_turns(&[missing, failed])[0].row, verdict::Row::D);
}
#[test]
fn fix2_turn_controlled_cancel_keeps_real_terminal_and_record_p6b() {
    let f = controlled();
    assert_eq!(
        judge_turns(std::slice::from_ref(&f))[0].status,
        Status::Pass
    );
    for state in ["RUNNING", "SETTLED", "FAILED"] {
        let mut bad = f.clone();
        bad.attempts[0]["state"] = json!(state);
        assert_eq!(judge_turns(&[bad])[0].status, Status::Fail, "{state}");
    }
    let mut bad = f;
    bad.attempts[0]["cancel_requested"] = json!(0);
    assert_eq!(judge_turns(&[bad])[0].row, verdict::Row::A);
}
#[test]
fn fix2_fault_intake_composition_ra_m9_site() {
    for requested in [true, false] {
        for reason in [None, Some("PROTOCOL_BROKEN"), Some("DEADLINE_EXPIRED")] {
            for native_cancel in [true, false] {
                let expected = !requested && reason.is_none() && !native_cancel;
                assert_eq!(
                    fault_action(None, requested, reason, native_cancel),
                    expected
                );
            }
        }
    }
    assert!(!fault_action(
        Some(&Cancel::Controlled("observed".into())),
        false,
        None,
        false
    ));
    assert!(!fault_action(
        Some(&Cancel::Fault(fault(Family::Claude))),
        false,
        None,
        false
    ));
}
#[test]
fn fix2_assertion_composition_n2_site_n2_judge_reconnect_and_cleanup() {
    for cancelled in [false, true] {
        for cleanup in [
            None,
            Some(Duration::from_secs(17)),
            Some(Duration::from_secs(1)),
        ] {
            let mut f = controlled();
            if !cancelled {
                f.cancel = None;
                f.attempts[0]["state"] = json!("SETTLED");
            }
            f.assertions = turn_assertions(
                true,
                f.cancel.as_ref(),
                Vec::new(),
                Some(&json!({"holds":true})),
                Some(Cleanup {
                    gone_after: cleanup,
                }),
            );
            let got = judge_turns(std::slice::from_ref(&f))[0].clone();
            assert_eq!(
                got.status,
                if cleanup.is_some_and(|d| d <= Duration::from_secs(16)) {
                    Status::Pass
                } else {
                    Status::Fail
                }
            );
            if got.status == Status::Fail {
                assert_eq!(got.row, verdict::Row::A);
            }
            f.assertions = turn_assertions(
                true,
                f.cancel.as_ref(),
                Vec::new(),
                Some(&json!({"holds":false})),
                Some(Cleanup {
                    gone_after: Some(Duration::from_secs(1)),
                }),
            );
            assert_eq!(judge_turns(&[f])[0].row, verdict::Row::A);
        }
    }
}
#[test]
fn fix2_assertion_faults_do_not_hide_product_actions() {
    let fault = fault(Family::Claude);
    let mut f = controlled();
    f.frames = vec![fault.clone()];
    f.cancel = Some(Cancel::Fault(fault));
    let checks = || {
        vec![(
            "reply",
            Class::NeedsAgentOutputAfterF,
            Err("not sent".into()),
        )]
    };
    f.assertions = turn_assertions(
        true,
        f.cancel.as_ref(),
        checks(),
        None,
        Some(Cleanup {
            gone_after: Some(Duration::from_secs(1)),
        }),
    );
    assert_eq!(
        judge_turns(std::slice::from_ref(&f))[0].row,
        verdict::Row::E
    );
    f.assertions = turn_assertions(
        true,
        f.cancel.as_ref(),
        checks(),
        None,
        Some(Cleanup { gone_after: None }),
    );
    assert_eq!(judge_turns(&[f])[0].row, verdict::Row::A);
}
#[test]
fn fix2_finalize_composition_ra_m1_site_n1_site() {
    for status in ["PASS", "BLOCKED", "FAIL"] {
        for stopped in [false, true] {
            for cleared in [false, true] {
                let (value, fate) = finalize_check(
                    json!({"status":status,"detail":"observed"}),
                    stopped,
                    cleared,
                );
                if stopped && cleared {
                    assert_eq!(value["status"], status);
                    assert!(matches!(fate, super::super::driver::WorldFate::Remove));
                } else {
                    assert_eq!(value["status"], "FAIL");
                    assert_eq!(value["observations"]["world_removed"], false);
                    assert!(matches!(fate, super::super::driver::WorldFate::Keep { .. }));
                }
            }
        }
    }
}

#[test]
fn fix2_cleanup_observation_n2_site_r304() {
    assert!(cleanup_sample(Duration::from_secs(1), false).is_none());
    assert_eq!(
        cleanup_sample(Duration::from_secs(1), true)
            .unwrap()
            .gone_after,
        Some(Duration::from_secs(1))
    );
    for clear in [false, true] {
        assert_eq!(
            cleanup_sample(Duration::from_secs(17), clear)
                .unwrap()
                .gone_after,
            None
        );
    }
}

#[test]
fn fix2_cancel_reconnect_remains_mandatory_while_normal_short_turn_can_end() {
    let mut cancel = controlled();
    cancel.assertions = turn_assertions(
        true,
        cancel.cancel.as_ref(),
        Vec::new(),
        Some(&json!({"not_observed":true})),
        Some(Cleanup {
            gone_after: Some(Duration::from_secs(1)),
        }),
    );
    assert_eq!(judge_turns(&[cancel.clone()])[0].row, verdict::Row::A);
    let mut normal = cancel;
    normal.cancel = None;
    normal.attempts[0]["state"] = json!("SETTLED");
    normal.assertions = turn_assertions(
        true,
        None,
        Vec::new(),
        Some(&json!({"not_observed":true})),
        None,
    );
    assert_eq!(judge_turns(&[normal])[0].status, Status::Pass);
}

#[test]
fn fix2_any_staffing_refusal_returns_before_wait() {
    for binding in [
        json!({"blocked_reason":"model unavailable", "missing_json":"[]"}),
        json!({"blocked_reason":null, "missing_json":"[{\"reason\":\"CapabilitiesMissing\"}]"}),
        json!({"state":"BLOCKED", "blocked_reason":null, "missing_json":"[]"}),
    ] {
        assert!(
            matches!(
                staffing_refusal(Some(&binding)),
                Some(Outcome::RefusedBeforeStart { login: false, .. })
            ),
            "non-login staffing refusal must leave the wait immediately: {binding}"
        );
        let mut facts = TurnFacts::new("cancel", "claude", Family::Claude, Probe::Unknown);
        facts.staffing = Some(binding);
        assert!(matches!(
            facts.turn().outcome,
            Outcome::RefusedBeforeStart { login: false, .. }
        ));
        assert_eq!(judge_turns(&[facts])[0].row, verdict::Row::G);
    }
    assert!(
        staffing_refusal(Some(
            &json!({"state":"ACTIVE", "blocked_reason":null,"missing_json":"[]"})
        ))
        .is_none()
    );
}

/// S2C-R-400 (round 3 half A, Pi's OBS-RETRY probe R1/R2 asserted): every attempt row of a turn counts.
#[test]
fn fix3_every_attempt_row_counts_obs_retry_r400() {
    // R1: attempt 1 FAILED with an untagged transient failure, attempt 2 SETTLED with every check holding, no fault
    // cancel: a second attempt outside any fault cancel is row (a) (ADR-045 table row (a); decision 6 fixture).
    let mut r1 = TurnFacts::new("codex", "codex", Family::CodexAppServer, Probe::LoggedIn);
    r1.attempts = vec![
        json!({"attempt_id":"A-rv-1","pid":11,"state":"FAILED","failure_reason":"TRANSIENT_EXTERNAL"}),
        json!({"attempt_id":"A-rv-2","pid":12,"state":"SETTLED"}),
    ];
    r1.cancel = Some(Cancel::AfterEnd("the three turns SETTLED".into()));
    r1.raw_log = true;
    r1.raw_file = "app-server.stdout.jsonl".into();
    r1.assertions = vec![Assertion::new(
        "tool_pairs",
        Class::NeedsAgentOutputAfterF,
        Seen::Holds,
    )];
    let v = judge_turns(std::slice::from_ref(&r1));
    assert_eq!(v[0].status, Status::Fail, "R1: {v:?}");
    // R2: inside a fault cancel the first attempt ended PROTOCOL_* after its own quota frame: (c), never (e).
    let quota = Fault {
        family: Family::Claude,
        rule: Rule {
            id: "claude.assistant.rate_limit",
            tag: Tag::Quota,
        },
        attempt: "A-dev-1".into(),
        at: "stdout.jsonl:2@300".into(),
    };
    let mut r2 = TurnFacts::new("claude", "claude", Family::Claude, Probe::LoggedIn);
    r2.attempts = vec![
        json!({"attempt_id":"A-dev-1","pid":21,"state":"FAILED","failure_reason":"PROTOCOL_FRAME_TOO_LARGE"}),
        json!({"attempt_id":"A-dev-2","pid":22,"state":"CANCELLED","cancel_requested":1}),
    ];
    r2.frames = vec![quota.clone()];
    r2.cancel = Some(Cancel::Fault(quota));
    r2.cancel_accepted = Some(true);
    r2.raw_log = true;
    r2.raw_file = "stdout.jsonl".into();
    r2.assertions = vec![Assertion::new(
        "tool_pairs",
        Class::NeedsAgentOutputAfterF,
        Seen::Fails("not sent".into()),
    )];
    let v = judge_turns(std::slice::from_ref(&r2));
    assert_eq!(
        (v[0].status, v[0].row),
        (Status::Fail, verdict::Row::C),
        "R2: {v:?}"
    );
}
