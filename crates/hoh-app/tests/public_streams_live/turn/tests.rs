use super::super::faults::{Rule, Tag};
use super::*;

/// DC-S2C-ROWS rev 2 (4): these tests' `judge_turns` shadows the module's; every verdict it gives with a BLOCKED field
/// is also written by the driver's serialisation and checked through adapter_live.py.
fn judge_turns(facts: &[Vec<TurnFacts>]) -> Vec<Verdict> {
    let v = super::judge_turns(facts);
    let names: Vec<(String, String)> = facts
        .iter()
        .filter_map(|t| t.first().map(|f| (f.name.clone(), f.agent.clone())))
        .collect();
    super::super::parity::exported(&names, &v).unwrap();
    v
}

/// S2C-R-550: a direct `verdict::verdict` never crosses to adapter_live.py. `judge_turns` above is the shadow;
/// this wrapper is the same hook for one turn. It must not be named `verdict` (`use super::*` would hide the module).
fn parity_verdict(turn: &Turn, upstream: Option<&Verdict>) -> Verdict {
    let v = super::super::verdict::verdict(turn, upstream);
    super::super::parity::exported(
        &[(turn.name.clone(), turn.family.agent().to_owned())],
        std::slice::from_ref(&v),
    )
    .unwrap();
    v
}
fn controlled() -> TurnFacts {
    let mut f = TurnFacts::new("cancel", "claude", Family::Claude, Probe::LoggedIn);
    f.attempt =
        Some(json!({"attempt_id":"A-cancel","pid":42,"state":"CANCELLED","cancel_requested":1}));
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
                f.attempt = Some(json!({"state":"FAILED","failure_reason":"BLOCKED_AUTH"}));
            }
            assert_eq!(f.turn().probe, probe);
            let got = judge_turns(&[vec![f.clone()]]);
            assert_eq!(
                got[0].row(),
                match probe {
                    Probe::Unknown => verdict::Row::G,
                    Probe::Missing => verdict::Row::D,
                    Probe::LoggedIn => verdict::Row::B,
                }
            );
            f.prior_frames = vec![fault(Family::Claude)];
            assert_eq!(judge_turns(&[vec![f]])[0].row(), verdict::Row::D);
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
    assert_eq!(judge_turns(&[vec![f.clone()]])[0].status(), Status::Pass);
    f.prior_frames = vec![fault(Family::Claude)];
    assert!(
        f.turn().latch.is_none(),
        "a started turn is not a pre-start latch refusal"
    );
    assert_eq!(judge_turns(&[vec![f.clone()]])[0].status(), Status::Pass);
    f.attempt = None;
    f.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH"}));
    assert_eq!(f.turn().latch, Some(fault(Family::Claude)));
}
#[test]
fn fix2_turn_rule5_uses_verdict_pass_including_cancelled_p6c() {
    let cancel = controlled();
    assert_eq!(
        cancel.turn().outcome,
        Outcome::Started {
            pid: Some(42),
            terminal: Some(End::Cancelled)
        }
    );
    let mut missing = TurnFacts::new("claude", "claude", Family::Claude, Probe::Missing);
    missing.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH"}));
    assert_eq!(
        judge_turns(&[vec![missing.clone()]])[0].row(),
        verdict::Row::D
    );
    let got = judge_turns(&[vec![missing.clone()], vec![cancel.clone()]]);
    assert_eq!(got[0].row(), verdict::Row::B);
    assert_eq!(got[1].status(), Status::Pass);
    let mut failed = cancel;
    failed.assertions = vec![Assertion::new(
        "prefix",
        Class::ProductAction,
        Seen::Fails("changed".into()),
    )];
    assert_eq!(
        judge_turns(&[vec![missing], vec![failed]])[0].row(),
        verdict::Row::D
    );
}
#[test]
fn fix2_turn_controlled_cancel_keeps_real_terminal_and_record_p6b() {
    let f = controlled();
    assert_eq!(judge_turns(&[vec![f.clone()]])[0].status(), Status::Pass);
    for state in ["RUNNING", "SETTLED", "FAILED"] {
        let mut bad = f.clone();
        bad.attempt.as_mut().unwrap()["state"] = json!(state);
        assert_eq!(
            judge_turns(&[vec![bad]])[0].status(),
            Status::Fail,
            "{state}"
        );
    }
    let mut bad = f;
    bad.attempt.as_mut().unwrap()["cancel_requested"] = json!(0);
    assert_eq!(judge_turns(&[vec![bad]])[0].row(), verdict::Row::A);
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
                f.attempt.as_mut().unwrap()["state"] = json!("SETTLED");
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
            let got = judge_turns(&[vec![f.clone()]])[0].clone();
            assert_eq!(
                got.status(),
                if cleanup.is_some_and(|d| d <= Duration::from_secs(16)) {
                    Status::Pass
                } else {
                    Status::Fail
                }
            );
            if got.status() == Status::Fail {
                assert_eq!(got.row(), verdict::Row::A);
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
            assert_eq!(judge_turns(&[vec![f]])[0].row(), verdict::Row::A);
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
    assert_eq!(judge_turns(&[vec![f.clone()]])[0].row(), verdict::Row::E);
    f.assertions = turn_assertions(
        true,
        f.cancel.as_ref(),
        checks(),
        None,
        Some(Cleanup { gone_after: None }),
    );
    assert_eq!(judge_turns(&[vec![f]])[0].row(), verdict::Row::A);
}
#[test]
fn fix2_finalize_composition_ra_m1_site_n1_site() {
    for status in ["PASS", "BLOCKED", "FAIL"] {
        for stopped in [false, true] {
            for cleared in [false, true] {
                let (value, fate) = finalize_check(
                    json!({"status":status,"detail":"observed"}),
                    Some(stopped),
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
    assert_eq!(
        judge_turns(&[vec![cancel.clone()]])[0].row(),
        verdict::Row::A
    );
    let mut normal = cancel;
    normal.cancel = None;
    normal.attempt.as_mut().unwrap()["state"] = json!("SETTLED");
    normal.assertions = turn_assertions(
        true,
        None,
        Vec::new(),
        Some(&json!({"not_observed":true})),
        None,
    );
    assert_eq!(judge_turns(&[vec![normal]])[0].status(), Status::Pass);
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
        assert_eq!(judge_turns(&[vec![facts]])[0].row(), verdict::Row::G);
    }
    assert!(
        staffing_refusal(Some(
            &json!({"state":"ACTIVE", "blocked_reason":null,"missing_json":"[]"})
        ))
        .is_none()
    );
}

/// One attempt of `base`'s turn with its own row, frames and assertions.
fn attempt(
    base: &TurnFacts,
    row: Value,
    frames: Vec<Fault>,
    assertions: Vec<Assertion>,
) -> TurnFacts {
    let mut a = base.clone();
    // A started attempt has its raw log; one without a pid has none.
    a.raw_log = row["pid"].is_u64();
    a.attempt = Some(row);
    a.frames = frames;
    a.assertions = assertions;
    a
}

fn quota_on(attempt: &str) -> Fault {
    Fault {
        family: Family::Claude,
        rule: Rule {
            id: "claude.assistant.rate_limit",
            tag: Tag::Quota,
        },
        attempt: attempt.into(),
        at: "stdout.jsonl:2@300".into(),
    }
}

/// S2C-R-400 (round 3 half A, Pi's OBS-RETRY probe R1/R2 asserted): every attempt row of a turn counts.
#[test]
fn fix3_every_attempt_row_counts_obs_retry_r400() {
    // R1: attempt 1 FAILED with an untagged transient failure, attempt 2 SETTLED with every check holding, no fault
    // cancel: a second attempt outside any fault cancel is row (a) (ADR-045 table row (a); decision 6 fixture).
    let mut base = TurnFacts::new("codex", "codex", Family::CodexAppServer, Probe::LoggedIn);
    base.cancel = Some(Cancel::AfterEnd("the three turns SETTLED".into()));
    base.raw_file = "app-server.stdout.jsonl".into();
    let holds = || {
        vec![Assertion::new(
            "tool_pairs",
            Class::NeedsAgentOutputAfterF,
            Seen::Holds,
        )]
    };
    let r1 = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-rv-1","pid":11,"state":"FAILED","failure_reason":"TRANSIENT_EXTERNAL"}),
                Vec::new(),
                holds(),
            ),
            attempt(
                &base,
                json!({"attempt_id":"A-rv-2","pid":12,"state":"SETTLED"}),
                Vec::new(),
                holds(),
            ),
        ],
    );
    let v = judge_turns(std::slice::from_ref(&r1));
    assert_eq!(v[0].status(), Status::Fail, "R1: {v:?}");
    // The retry is (a) by itself: alone it would have passed.
    let second = parity_verdict(&r1[1].turn(), None);
    assert_eq!(
        (second.status(), second.row()),
        (Status::Fail, verdict::Row::A),
        "{second:?}"
    );
    assert!(
        second.reasons()[0].starts_with("second_attempt: attempt A-rv-2 is attempt 2"),
        "{second:?}"
    );
    let mut alone = r1[1].clone();
    alone.earlier.clear();
    assert_eq!(judge_turns(&[vec![alone]])[0].status(), Status::Pass);
    // R2: inside a fault cancel the first attempt ended PROTOCOL_* after its own quota frame: (c), never (e); the
    // retry covered by the same CancelRun is no (a) input of its own.
    let quota = quota_on("A-dev-1");
    let mut base = TurnFacts::new("claude", "claude", Family::Claude, Probe::LoggedIn);
    base.cancel = Some(Cancel::Fault(quota.clone()));
    base.cancel_accepted = Some(true);
    base.raw_file = "stdout.jsonl".into();
    let unsent = || {
        vec![Assertion::new(
            "tool_pairs",
            Class::NeedsAgentOutputAfterF,
            Seen::Fails("not sent".into()),
        )]
    };
    let r2 = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-dev-1","pid":21,"state":"FAILED","failure_reason":"PROTOCOL_FRAME_TOO_LARGE"}),
                vec![quota.clone()],
                unsent(),
            ),
            attempt(
                &base,
                json!({"attempt_id":"A-dev-2","pid":22,"state":"CANCELLED","cancel_requested":1}),
                Vec::new(),
                unsent(),
            ),
        ],
    );
    let v = judge_turns(std::slice::from_ref(&r2));
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Fail, verdict::Row::C),
        "R2: {v:?}"
    );
    let covered = parity_verdict(&r2[1].turn(), None);
    assert_eq!(
        (covered.status(), covered.row()),
        (Status::Blocked, verdict::Row::E),
        "{covered:?}"
    );
    // A retry inside the fault cancel whose first attempt's terminal is allowed: the turn is (e).
    let mut allowed = r2.clone();
    allowed[0].attempt =
        Some(json!({"attempt_id":"A-dev-1","pid":21,"state":"FAILED","failure_reason":"is_error"}));
    assert_eq!(judge_turns(&[allowed])[0].row(), verdict::Row::E);
    // The fault on the retry itself is no cover for it: the second attempt arose outside a fault cancel.
    let late = quota_on("A-dev-2");
    base.cancel = Some(Cancel::Fault(late.clone()));
    let own = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-dev-1","pid":21,"state":"FAILED","failure_reason":"TRANSIENT_EXTERNAL"}),
                Vec::new(),
                unsent(),
            ),
            attempt(
                &base,
                json!({"attempt_id":"A-dev-2","pid":22,"state":"CANCELLED","cancel_requested":1}),
                vec![late],
                unsent(),
            ),
        ],
    );
    let v = judge_turns(std::slice::from_ref(&own));
    assert_eq!(v[0].status(), Status::Fail, "{v:?}");
    assert_eq!(
        parity_verdict(&own[1].turn(), None).row(),
        verdict::Row::A,
        "the retry is outside any fault cancel"
    );
}

/// S2C-R-400: a retry the same fault cancel kept from starting (CANCELLED, no pid) is (e), and a retry refused by the
/// latch of the first attempt's own auth frame is (d).
#[test]
fn fix3_a_retry_kept_from_starting_or_latched_is_judged_by_the_table_r400() {
    let quota = quota_on("A-dev-1");
    let mut base = TurnFacts::new("claude", "claude", Family::Claude, Probe::LoggedIn);
    base.cancel = Some(Cancel::Fault(quota.clone()));
    base.cancel_accepted = Some(true);
    let unsent = vec![Assertion::new(
        "tool_pairs",
        Class::NeedsAgentOutputAfterF,
        Seen::Fails("not sent".into()),
    )];
    let kept = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-dev-1","pid":21,"state":"CANCELLED","cancel_requested":1}),
                vec![quota.clone()],
                unsent.clone(),
            ),
            attempt(
                &base,
                json!({"attempt_id":"A-dev-2","pid":null,"state":"CANCELLED","cancel_requested":1}),
                Vec::new(),
                Vec::new(),
            ),
        ],
    );
    assert!(matches!(kept[1].turn().outcome, Outcome::NotStarted { .. }));
    let v = judge_turns(std::slice::from_ref(&kept));
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Blocked, verdict::Row::E),
        "{v:?}"
    );
    // The same pid-less CANCELLED row without a fault cancel is turn_not_started (g).
    let mut other = kept[1].clone();
    other.cancel = Some(Cancel::Other("qa FAILED".into()));
    other.earlier.clear();
    let v = judge_turns(&[vec![other]]);
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Fail, verdict::Row::G),
        "{v:?}"
    );
    assert!(v[0].reasons()[0].starts_with("turn_not_started"), "{v:?}");
    // The latch: attempt 1's own auth frame, attempt 2 refused before start.
    let auth = fault(Family::Claude);
    let mut base = TurnFacts::new("claude", "claude", Family::Claude, Probe::LoggedIn);
    let mut auth_on_1 = auth.clone();
    auth_on_1.attempt = "A-dev-1".into();
    base.cancel = Some(Cancel::Fault(auth_on_1.clone()));
    base.cancel_accepted = Some(true);
    let latched = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-dev-1","pid":31,"state":"FAILED","failure_reason":"BLOCKED_AUTH"}),
                vec![auth_on_1.clone()],
                unsent.clone(),
            ),
            attempt(
                &base,
                json!({"attempt_id":"A-dev-2","pid":null,"state":"FAILED","failure_reason":"BLOCKED_AUTH"}),
                Vec::new(),
                Vec::new(),
            ),
        ],
    );
    assert_eq!(latched[1].prior_frames, vec![auth_on_1.clone()]);
    assert_eq!(
        latched[1].turn().latch.map(|f| f.attempt),
        Some("A-dev-1".to_owned())
    );
    let second = parity_verdict(&latched[1].turn(), None);
    assert_eq!(
        (second.status(), second.row()),
        (Status::Blocked, verdict::Row::D),
        "{second:?}"
    );
    let v = judge_turns(std::slice::from_ref(&latched));
    assert_eq!(v[0].status(), Status::Blocked, "{v:?}");
    // A started retry the driver never followed: inside the fault cancel of attempt 1's frame it is (e), never a
    // borrowed PASS; a first attempt never followed, or a retry outside a fault cancel, is (a).
    let late = turn_attempts(
        base.clone(),
        vec![
            attempt(
                &base,
                json!({"attempt_id":"A-dev-1","pid":31,"state":"CANCELLED","cancel_requested":1}),
                vec![auth_on_1.clone()],
                unsent.clone(),
            ),
            unfollowed(
                &base,
                json!({"attempt_id":"A-dev-2","pid":32,"state":"CANCELLED","cancel_requested":1}),
                "stdout.jsonl",
                true,
            ),
        ],
    );
    let second = parity_verdict(&late[1].turn(), None);
    assert_eq!(
        (second.status(), second.row()),
        (Status::Blocked, verdict::Row::E),
        "{second:?}"
    );
    let v = judge_turns(std::slice::from_ref(&late));
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Blocked, verdict::Row::E),
        "{v:?}"
    );
    let first = turn_attempts(
        base.clone(),
        vec![unfollowed(
            &base,
            json!({"attempt_id":"A-dev-1","pid":31,"state":"CANCELLED","cancel_requested":1}),
            "stdout.jsonl",
            true,
        )],
    );
    let v = judge_turns(std::slice::from_ref(&first));
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Fail, verdict::Row::A),
        "{v:?}"
    );
    assert!(
        v[0].reasons()[0].starts_with("followed: attempt A-dev-1 was not followed"),
        "{v:?}"
    );
    let mut outside = late.clone();
    for a in &mut outside {
        a.cancel = Some(Cancel::Other("qa FAILED".into()));
    }
    let v = judge_turns(std::slice::from_ref(&outside));
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Fail, verdict::Row::A),
        "{v:?}"
    );
    // No attempt row: the template alone.
    let lone = turn_attempts(
        TurnFacts::new("pi", "pi", Family::Pi, Probe::LoggedIn),
        Vec::new(),
    );
    assert_eq!(lone.len(), 1);
    assert!(lone[0].attempt.is_none() && lone[0].earlier.is_empty());
}

/// S2C-R-500 (round 4 half A, probe P1): an attempt row without a pid whose own raw log has content ran; the product did
/// not record its pid (ADR-045 table row (a), "产品没记 pid"). That is a failing ProductAction `pid_recorded` with the
/// attempt's own checks kept: row (a) under a fault cancel or another one, followed or not, whatever its state. Only a row
/// with neither a pid nor raw log content was kept from starting ((e) under the fault cancel) or refused before start
/// ((d) with the probe's MISSING).
#[test]
fn fix4_a_pidless_attempt_with_its_raw_log_ran_r500() {
    let f = Fault {
        family: Family::CodexAppServer,
        rule: Rule {
            id: "codex.app.usageLimitExceeded",
            tag: Tag::Quota,
        },
        attempt: "A-rv-1".into(),
        at: "app-server.stdout.jsonl:9@900".into(),
    };
    let mut qa = TurnFacts::new("pi", "pi", Family::Pi, Probe::LoggedIn);
    qa.cancel = Some(Cancel::Fault(f));
    qa.cancel_accepted = Some(true);
    let cancelled =
        || json!({"attempt_id":"A-qa-1","pid":null,"state":"CANCELLED","cancel_requested":1});
    // P1: followed, its own raw file read and not empty, its own checks as judge_check gives them.
    let mut p1 = qa.clone();
    p1.attempt = Some(cancelled());
    p1.raw_log = true;
    p1.raw_file = "stdout.jsonl".into();
    p1.assertions = vec![
        Assertion::new(
            "closure",
            Class::ProductAction,
            Seen::Fails("process_observation: no sample during the live turn".into()),
        ),
        Assertion::new(
            "native_session",
            Class::PreFFact,
            Seen::Fails("native session \"\" is not in stdout.jsonl".into()),
        ),
    ];
    let turn = p1.turn();
    assert!(
        matches!(
            turn.outcome,
            Outcome::Started {
                terminal: Some(verdict::End::Cancelled),
                ..
            }
        ),
        "a pid-less row with its raw log ran: {turn:?}"
    );
    let ran = |v: &[Verdict]| {
        assert_eq!(
            (v[0].status(), v[0].row()),
            (Status::Fail, verdict::Row::A),
            "{v:?}"
        );
        assert!(
            v[0].reasons()
                .iter()
                .any(|r| r.starts_with("pid_recorded: attempt A-qa-1")),
            "{v:?}"
        );
    };
    let v = judge_turns(&[turn_attempts(qa.clone(), vec![p1.clone()])]);
    ran(&v);
    assert!(
        v[0].reasons().iter().any(|r| r.starts_with("closure: ")),
        "its own checks are kept: {v:?}"
    );
    // The same row under another cancel: (a), never (g).
    let mut other = p1.clone();
    other.cancel = Some(Cancel::Other("qa FAILED".into()));
    ran(&judge_turns(&[vec![other]]));
    // A pid-less FAILED row with its raw log is no refusal before start: no (d), whatever the probe.
    let mut refused = qa.clone();
    refused.cancel = None;
    refused.probe = Probe::Missing;
    refused.attempt = Some(
        json!({"attempt_id":"A-qa-1","pid":null,"state":"FAILED","failure_reason":"BLOCKED_AUTH"}),
    );
    refused.raw_log = true;
    refused.raw_file = "stdout.jsonl".into();
    ran(&judge_turns(&[vec![refused.clone()]]));
    // Never followed: judged by its row and its own raw log (judge_check reads that log by the same rule).
    let u = unfollowed(&qa, cancelled(), "stdout.jsonl", true);
    ran(&judge_turns(&[turn_attempts(qa.clone(), vec![u])]));
    // Never started: no pid and no raw log content (absent or empty) keeps its verdict.
    for followed in [true, false] {
        let kept = if followed {
            let mut k = qa.clone();
            k.attempt = Some(cancelled());
            k.raw_file = "stdout.jsonl".into();
            k
        } else {
            unfollowed(&qa, cancelled(), "", false)
        };
        assert!(matches!(kept.turn().outcome, Outcome::NotStarted { .. }));
        let v = judge_turns(&[turn_attempts(qa.clone(), vec![kept])]);
        assert_eq!(
            (v[0].status(), v[0].row()),
            (Status::Blocked, verdict::Row::E),
            "kept from starting by the fault cancel: {v:?}"
        );
    }
    refused.raw_log = false;
    let v = judge_turns(&[vec![refused]]);
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Blocked, verdict::Row::D),
        "refused before start with the probe's MISSING: {v:?}"
    );
}

/// S2C-R-402 (R-300's regression, mutant A3-M01): a login refusal before start latches only an auth frame of its own
/// family. With another family's auth frame alone it latches nothing and is the probe's to judge: LOGGED_IN gives (b)
/// `missing_contradicted`; with its own family's auth frame it latches it, (d).
#[test]
fn low11_r402_a_refusal_with_only_a_foreign_auth_frame_latches_nothing() {
    let mut refused = TurnFacts::new("claude", "claude", Family::Claude, Probe::LoggedIn);
    refused.staffing = Some(json!({"blocked_reason":"BLOCKED_AUTH","missing_json":"[]"}));
    assert!(matches!(
        refused.turn().outcome,
        Outcome::RefusedBeforeStart { login: true, .. }
    ));
    for foreign in [Family::Pi, Family::CodexAppServer, Family::CodexExec] {
        refused.prior_frames = vec![fault(foreign)];
        assert_eq!(
            refused.turn().latch,
            None,
            "{foreign:?}'s auth frame latched"
        );
        let v = judge_turns(&[vec![refused.clone()]]);
        assert_eq!(
            (v[0].status(), v[0].row()),
            (Status::Fail, verdict::Row::B),
            "{foreign:?}: {v:?}"
        );
    }
    refused.prior_frames = vec![fault(Family::Pi), fault(Family::Claude)];
    assert_eq!(refused.turn().latch, Some(fault(Family::Claude)));
    let v = judge_turns(&[vec![refused]]);
    assert_eq!(
        (v[0].status(), v[0].row()),
        (Status::Blocked, verdict::Row::D),
        "{v:?}"
    );
}

/// S2C-R-402 (mutant A3-M08): a controlled cancel whose CancelRun acceptance was not observed (`cancel_accepted` None)
/// or was refused fails its `cancel_accepted` assertion, row (a); the accepted one passes.
#[test]
fn low11_r402_a_controlled_cancel_without_an_observed_acceptance_is_row_a() {
    let accepted = controlled();
    assert_eq!(
        judge_turns(&[vec![accepted.clone()]])[0].status(),
        Status::Pass
    );
    for seen in [None, Some(false)] {
        let mut f = accepted.clone();
        f.cancel_accepted = seen;
        let fails = f
            .turn()
            .assertions
            .into_iter()
            .find(|a| a.name == "cancel_accepted")
            .map(|a| a.seen);
        assert!(matches!(fails, Some(Seen::Fails(_))), "{seen:?}: {fails:?}");
        let v = judge_turns(&[vec![f]]);
        assert_eq!(
            (v[0].status(), v[0].row()),
            (Status::Fail, verdict::Row::A),
            "{seen:?}: {v:?}"
        );
        assert!(
            v[0].reasons()
                .iter()
                .any(|r| r.starts_with("cancel_accepted: ")),
            "{v:?}"
        );
    }
}

/// S2C-R-550: `verdict::verdict` in this file bypasses the parity hook (`judge_turns` is shadowed;
/// these direct calls are not). Only the shadow's own delegation may name it.
#[test]
fn low19_r550_direct_verdict_calls_bypass_the_parity_hook() {
    let src = include_str!("tests.rs");
    let call = format!("verdict::{}", "verdict(");
    let n = src.matches(&call).count();
    assert_eq!(
        n, 1,
        "direct verdict::verdict calls bypass parity::exported; only the shadow may call it ({n} sites)"
    );
}
