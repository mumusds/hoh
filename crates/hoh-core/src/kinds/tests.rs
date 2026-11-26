use super::*;
use std::collections::BTreeSet;

#[test]
fn kind_registry_all_variants_unique_roundtrip_and_non_empty_class() {
    assert!(!ProducedEventKind::ALL.is_empty());
    let mut seen = BTreeSet::new();
    for &kind in ProducedEventKind::ALL {
        let wire = kind.as_str();
        assert!(!wire.is_empty(), "empty wire string for {kind:?}");
        assert!(seen.insert(wire), "duplicate wire string `{wire}`");
        assert_eq!(ProducedEventKind::parse(wire), Some(kind));
        assert!(
            !kind.class().is_empty(),
            "variant {kind:?} (`{wire}`) has empty class()"
        );
        let read = EventKind::from_wire(wire);
        assert_eq!(read, EventKind::Produced(kind));
        assert!(!read.is_unknown());
        assert_eq!(read.as_str(), wire);
    }
}

#[test]
fn kind_registry_candidate_ready_is_iteration_never_unknown() {
    let kind = ProducedEventKind::CandidateReady;
    assert_eq!(kind.as_str(), "candidate_ready");
    assert_eq!(kind.class(), &[Layer::Iteration]);
    assert_eq!(ProducedEventKind::parse("candidate_ready"), Some(kind));

    let read = EventKind::from_wire("candidate_ready");
    assert!(!read.is_unknown());
    assert_eq!(read, EventKind::Produced(kind));
    assert_eq!(
        read.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            ..Default::default()
        }),
        vec![Layer::Iteration]
    );
}

#[test]
fn kind_registry_dynamic_branches_produce_registered_variants() {
    // Cancel signals & pass ends.
    assert_eq!(
        ProducedEventKind::from_cancel_signal(Signal::Native),
        ProducedEventKind::CancelNativeCancel
    );
    assert_eq!(
        ProducedEventKind::from_cancel_signal(Signal::Term),
        ProducedEventKind::CancelSigterm
    );
    assert_eq!(
        ProducedEventKind::from_cancel_signal(Signal::Kill),
        ProducedEventKind::CancelSigkill
    );
    assert_eq!(
        ProducedEventKind::from_cancel_end(PassEnd::Empty),
        ProducedEventKind::CancelReaped
    );
    assert_eq!(
        ProducedEventKind::from_cancel_end(PassEnd::Lost),
        ProducedEventKind::CancelLost
    );
    assert_eq!(
        ProducedEventKind::from_cancel_end(PassEnd::Unreaped),
        ProducedEventKind::CancelUnreaped
    );

    // Effect transitions.
    assert_eq!(
        ProducedEventKind::from_effect_target(EffectState::Started),
        Some(ProducedEventKind::EffectStarted)
    );
    assert_eq!(
        ProducedEventKind::from_effect_target(EffectState::Observed),
        Some(ProducedEventKind::EffectObserved)
    );
    assert_eq!(
        ProducedEventKind::from_effect_target(EffectState::Committed),
        Some(ProducedEventKind::EffectCommitted)
    );
    assert_eq!(
        ProducedEventKind::from_effect_target(EffectState::Prepared),
        None
    );
    assert_eq!(
        ProducedEventKind::from_effect_target(EffectState::Unknown),
        None
    );

    // Input state transitions.
    assert_eq!(
        ProducedEventKind::from_input_state(InputState::Delivered),
        ProducedEventKind::InputDelivered
    );
    assert_eq!(
        ProducedEventKind::from_input_state(InputState::Applied),
        ProducedEventKind::InputApplied
    );
    assert_eq!(
        ProducedEventKind::from_input_state(InputState::Rejected),
        ProducedEventKind::InputRejected
    );

    // PublicKind variants (public.diagnostic follows the CR-028 Unknown row).
    for (pk, expected, expected_class) in [
        (
            PublicKind::Message,
            ProducedEventKind::PublicMessage,
            &[Layer::Agent][..],
        ),
        (
            PublicKind::ToolStart,
            ProducedEventKind::PublicToolStarted,
            &[Layer::Agent][..],
        ),
        (
            PublicKind::ToolEnd,
            ProducedEventKind::PublicToolCompleted,
            &[Layer::Agent][..],
        ),
        (
            PublicKind::Activity,
            ProducedEventKind::PublicActivity,
            &[Layer::Agent][..],
        ),
        (
            PublicKind::Gap,
            ProducedEventKind::PublicGap,
            &[Layer::Agent][..],
        ),
        (
            PublicKind::Diagnostic,
            ProducedEventKind::PublicDiagnostic,
            &[Layer::Project, Layer::Iteration, Layer::Agent][..],
        ),
    ] {
        assert_eq!(ProducedEventKind::from_public_kind(pk), expected);
        assert_eq!(expected.class(), expected_class);
    }

    // All 30 settle step combinations derived from typed SettleStep::ALL (no hand-written suffix list).
    let mut settle_kinds = BTreeSet::new();
    let mut step_wires = BTreeSet::new();
    for &step in crate::reconcile::SettleStep::ALL {
        assert!(
            step_wires.insert(step.as_str()),
            "duplicate SettleStep wire string `{}`",
            step.as_str()
        );
        assert_eq!(
            serde_json::to_value(step).expect("serialize SettleStep"),
            serde_json::Value::String(step.as_str().to_owned())
        );
    }
    for lease_expired in [true, false] {
        let prefix = if lease_expired { "lease" } else { "runner" };
        for &step in crate::reconcile::SettleStep::ALL {
            let kind = ProducedEventKind::from_settle_step(lease_expired, step);
            assert_eq!(kind.as_str(), format!("{prefix}.{}", step.as_str()));
            assert_eq!(kind.class(), &[Layer::Iteration]);
            assert!(settle_kinds.insert(kind));
        }
    }
    assert_eq!(
        settle_kinds.len(),
        crate::reconcile::SettleStep::ALL.len() * 2
    );
    assert_eq!(settle_kinds.len(), 30);

    // Runner outside helper.
    assert_eq!(
        ProducedEventKind::from_runner_outside(true),
        ProducedEventKind::RunnerOutside
    );
    assert_eq!(
        ProducedEventKind::from_runner_outside(false),
        ProducedEventKind::RunnerUnreaped
    );

    // Adapter recorded kinds: 14 known + unknown sanitised to adapter.unknown_event.
    for known in [
        "adapter.agent_start",
        "adapter.blocked",
        "adapter.degraded",
        "adapter.diagnostic",
        "adapter.error",
        "adapter.item",
        "adapter.prompt_refused",
        "adapter.result",
        "adapter.server_request",
        "adapter.turn",
        "adapter.turn_failed",
        "adapter.ui_data",
        "adapter.ui_request",
        "adapter.unknown_event",
    ] {
        let (kind, original) = ProducedEventKind::from_adapter_recorded(known);
        assert_eq!(kind.as_str(), known);
        assert_eq!(kind.class(), &[Layer::Agent]);
        assert_eq!(original, None);
    }
    let (unknown, sanitised) =
        ProducedEventKind::from_adapter_recorded("adapter.new\x1b[31m\n\0_mode");
    assert_eq!(unknown, ProducedEventKind::AdapterUnknownEvent);
    assert_eq!(sanitised.as_deref(), Some("adapter.new[31m_mode"));
}

#[test]
fn kind_registry_read_side_unknown_and_identity_rules() {
    let unknown = EventKind::from_wire("fixture.unknown");
    assert!(unknown.is_unknown());
    assert_eq!(unknown.as_str(), "fixture.unknown");
    assert_eq!(
        unknown.layers_for(EventIdentity::default()),
        vec![Layer::Project]
    );
    assert_eq!(
        unknown.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            ..Default::default()
        }),
        vec![Layer::Project, Layer::Iteration]
    );
    assert_eq!(
        unknown.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            has_role_epoch: true,
            has_attempt: true,
        }),
        vec![Layer::Project, Layer::Iteration, Layer::Agent]
    );

    // session.native: A with explicit role/epoch, otherwise P diagnostic.
    let session = EventKind::Produced(ProducedEventKind::SessionNative);
    assert_eq!(
        session.layers_for(EventIdentity {
            has_role_epoch: true,
            ..Default::default()
        }),
        vec![Layer::Agent]
    );
    assert_eq!(
        session.layers_for(EventIdentity::default()),
        vec![Layer::Project]
    );

    // Host diagnostics without run_id fall back to Project; with run_id stay Iteration.
    for diag in [
        ProducedEventKind::ReconcileStarted,
        ProducedEventKind::RunnerDiagnostic,
        ProducedEventKind::IntegrityViolation,
        ProducedEventKind::NeedDecision,
    ] {
        assert_eq!(
            diag.layers_for(EventIdentity::default()),
            vec![Layer::Project]
        );
        assert_eq!(
            diag.layers_for(EventIdentity {
                has_run: true,
                has_iteration: true,
                ..Default::default()
            }),
            vec![Layer::Iteration]
        );
    }

    // P,I events: P only without run, P+I with run.
    assert_eq!(
        ProducedEventKind::CandidateFrozen.layers_for(EventIdentity::default()),
        vec![Layer::Project]
    );
    assert_eq!(
        ProducedEventKind::CandidateFrozen.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            ..Default::default()
        }),
        vec![Layer::Project, Layer::Iteration]
    );
}

#[test]
fn kind_registry_layers_for_never_empty_and_falls_back_to_project() {
    let shapes = [
        EventIdentity::default(),
        EventIdentity {
            has_run: true,
            has_iteration: false,
            has_role_epoch: false,
            has_attempt: false,
        },
        EventIdentity {
            has_run: true,
            has_iteration: true,
            has_role_epoch: false,
            has_attempt: false,
        },
        EventIdentity {
            has_run: true,
            has_iteration: true,
            has_role_epoch: true,
            has_attempt: true,
        },
        EventIdentity {
            has_run: false,
            has_iteration: false,
            has_role_epoch: true,
            has_attempt: false,
        },
        EventIdentity {
            has_run: false,
            has_iteration: false,
            has_role_epoch: true,
            has_attempt: true,
        },
    ];
    for &kind in ProducedEventKind::ALL {
        for id in shapes {
            let layers = kind.layers_for(id);
            assert!(
                !layers.is_empty(),
                "{kind:?} (`{}`) returned empty layers for {id:?}",
                kind.as_str()
            );
        }
    }

    // I-only Record kinds written project-scoped (run_id NULL) after a run stops fall back to P,
    // and stay I when scoped to a run.
    for record_kind in [
        ProducedEventKind::InputRejected,
        ProducedEventKind::EvidenceRecorded,
        ProducedEventKind::OutboxDeadLetter,
        ProducedEventKind::OutboxRejected,
        ProducedEventKind::OutboxDeliveredLate,
        ProducedEventKind::MessageInvalid,
        ProducedEventKind::SupervisorStepFailed,
    ] {
        assert_eq!(
            record_kind.layers_for(EventIdentity::default()),
            vec![Layer::Project],
            "{record_kind:?} without run_id must fall back to Project"
        );
        assert_eq!(
            record_kind.layers_for(EventIdentity {
                has_run: true,
                has_iteration: true,
                ..Default::default()
            }),
            vec![Layer::Iteration],
            "{record_kind:?} with run_id must stay Iteration"
        );
    }
}

#[test]
fn kind_registry_public_diagnostic_follows_unknown_row() {
    let diag = ProducedEventKind::PublicDiagnostic;
    assert_eq!(
        diag.class(),
        &[Layer::Project, Layer::Iteration, Layer::Agent]
    );
    let unknown = EventKind::Unknown("unlisted.kind".to_owned());
    for has_run in [false, true] {
        for has_iteration in [false, true] {
            for has_role_epoch in [false, true] {
                for has_attempt in [false, true] {
                    let id = EventIdentity {
                        has_run,
                        has_iteration,
                        has_role_epoch,
                        has_attempt,
                    };
                    assert_eq!(
                        diag.layers_for(id),
                        unknown.layers_for(id),
                        "public.diagnostic must match Unknown row for {id:?}"
                    );
                }
            }
        }
    }
    assert_eq!(
        diag.layers_for(EventIdentity::default()),
        vec![Layer::Project]
    );
    assert_eq!(
        diag.layers_for(EventIdentity {
            has_run: true,
            ..Default::default()
        }),
        vec![Layer::Project, Layer::Iteration]
    );
    assert_eq!(
        diag.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            has_role_epoch: true,
            has_attempt: true,
        }),
        vec![Layer::Project, Layer::Iteration, Layer::Agent]
    );
    assert_eq!(
        diag.layers_for(EventIdentity {
            has_role_epoch: true,
            ..Default::default()
        }),
        vec![Layer::Project]
    );
}

#[test]
fn kind_registry_settle_steps_are_typed_and_derived_from_enum() {
    let mapper: fn(bool, crate::reconcile::SettleStep) -> ProducedEventKind =
        ProducedEventKind::from_settle_step;
    let process = crate::reconcile::Process::Stopped {
        steps: crate::reconcile::SettleStep::ALL.to_vec(),
        reaped: true,
    };
    let crate::reconcile::Process::Stopped { steps, .. } = process else {
        unreachable!();
    };
    assert_eq!(steps.len(), crate::reconcile::SettleStep::ALL.len());
    let mut kinds = BTreeSet::new();
    for lease_expired in [true, false] {
        for &step in &steps {
            assert!(kinds.insert(mapper(lease_expired, step)));
        }
    }
    assert_eq!(kinds.len(), crate::reconcile::SettleStep::ALL.len() * 2);
}
