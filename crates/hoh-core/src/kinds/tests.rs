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

// ------------------------------------------------------------------------------------------------
// AC-013-04 / TEST-013-04 (M4-T06 S1). CR-028 §2 "分类表与完整集合": the produced kinds are enumerated from the one
// production definition, every dynamic producer branch outputs a registered and classified kind, and the classes the
// acceptance criterion names are exactly those of its table. The unclassified-variant negative is the
// `test_013_04_doctests` pair in `kinds.rs`; the construction/INSERT source guards are in `persistence::hold::tests`.
// ------------------------------------------------------------------------------------------------

/// The layers of a class in the order CR-028 lists them (Project before Iteration before Agent), each at most once.
fn well_formed(layers: &[Layer]) -> bool {
    layers.windows(2).all(|pair| pair[0] < pair[1])
}

/// A dynamic producer branch's output is registered under exactly one wire name and explicitly classified.
fn assert_registered(what: &str, kind: ProducedEventKind) {
    assert!(
        ProducedEventKind::ALL.contains(&kind),
        "{what}: {kind:?} is not in ProducedEventKind::ALL"
    );
    assert_eq!(
        ProducedEventKind::parse(kind.as_str()),
        Some(kind),
        "{what}: `{}` is not a registered kind name",
        kind.as_str()
    );
    let class = kind.class();
    assert!(
        !class.is_empty(),
        "{what}: `{}` has no class",
        kind.as_str()
    );
    assert!(
        well_formed(class),
        "{what}: `{}` has class {class:?}, not P<I<A",
        kind.as_str()
    );
}

/// Every identity shape a stored row can have (the four flags of `EventIdentity`, all combinations).
fn every_identity() -> Vec<EventIdentity> {
    (0..16u8)
        .map(|bits| EventIdentity {
            has_run: bits & 1 != 0,
            has_iteration: bits & 2 != 0,
            has_role_epoch: bits & 4 != 0,
            has_attempt: bits & 8 != 0,
        })
        .collect()
}

/// The registered kind of wire name `wire`; it must exist.
fn registered(wire: &str) -> ProducedEventKind {
    ProducedEventKind::parse(wire)
        .unwrap_or_else(|| panic!("`{wire}` is not a registered produced kind"))
}

#[test]
fn test_013_04_kind_registry_enumerates_every_produced_kind_with_an_explicit_class() {
    assert!(!ProducedEventKind::ALL.is_empty());
    let mut names = BTreeSet::new();
    for &kind in ProducedEventKind::ALL {
        let wire = kind.as_str();
        assert!(!wire.is_empty());
        assert!(
            names.insert(wire),
            "two variants share the wire name `{wire}`"
        );
        // One name everywhere: the wire string, Display and the serialized form.
        assert_eq!(kind.to_string(), wire);
        assert_eq!(
            serde_json::to_value(kind).ok(),
            Some(serde_json::Value::String(wire.to_owned()))
        );
        // An explicit class: not empty and P<I<A without a repeat. The arm is explicit, not a wildcard: without one
        // the `test_013_04_doctests` negative does not compile, and the source guard refuses a `_` arm.
        let class = kind.class();
        assert!(!class.is_empty(), "`{wire}` has no class");
        assert!(
            well_formed(class),
            "`{wire}` has class {class:?}, not P<I<A"
        );
        // The read side decodes the name as this produced kind, never as Unknown, with the same layers.
        let read = EventKind::from_wire(wire);
        assert_eq!(read, EventKind::Produced(kind));
        assert!(!read.is_unknown(), "`{wire}` is decoded as unknown");
        for id in every_identity() {
            assert_eq!(
                read.layers_for(id),
                kind.layers_for(id),
                "`{wire}` with {id:?}"
            );
        }
    }
    // `parse` inverts `as_str` exactly: every registered name, and nothing else.
    for &kind in ProducedEventKind::ALL {
        assert_eq!(ProducedEventKind::parse(kind.as_str()), Some(kind));
    }
    for unregistered in [
        "",
        "NotClassified",
        "candidate.ready",
        "candidate_ready ",
        " candidate_ready",
        "CandidateReady",
        "cancel",
        "cancel.",
        "public",
        "fixture.unknown",
        "verification.candidate_ready_for_join ",
    ] {
        assert_eq!(
            ProducedEventKind::parse(unregistered),
            None,
            "`{unregistered}` must not parse"
        );
        assert!(
            EventKind::from_wire(unregistered).is_unknown(),
            "`{unregistered}` must read as unknown"
        );
    }
    // The results producer's `candidate_ready` and verification's join notice are two registered names.
    assert_ne!(
        ProducedEventKind::CandidateReady,
        ProducedEventKind::VerificationCandidateReadyForJoin
    );
    assert_eq!(
        ProducedEventKind::VerificationCandidateReadyForJoin.as_str(),
        "verification.candidate_ready_for_join"
    );
}

#[test]
fn test_013_04_kind_registry_dynamic_branches_output_registered_classified_kinds() {
    // `from_cancel_signal`: the three cancel signals.
    for (signal, wire) in [
        (Signal::Native, "cancel.native_cancel"),
        (Signal::Term, "cancel.sigterm"),
        (Signal::Kill, "cancel.sigkill"),
    ] {
        let kind = ProducedEventKind::from_cancel_signal(signal);
        assert_registered("from_cancel_signal", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), &[Layer::Iteration]);
    }
    // `from_cancel_end`: the three pass outcomes.
    for (end, wire) in [
        (PassEnd::Empty, "cancel.reaped"),
        (PassEnd::Lost, "cancel.lost"),
        (PassEnd::Unreaped, "cancel.unreaped"),
    ] {
        let kind = ProducedEventKind::from_cancel_end(end);
        assert_registered("from_cancel_end", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), &[Layer::Iteration]);
    }
    // `from_effect_target`: three states name an event; two name none (no string is made up for them).
    for (state, wire) in [
        (EffectState::Started, "effect.started"),
        (EffectState::Observed, "effect.observed"),
        (EffectState::Committed, "effect.committed"),
    ] {
        let kind = ProducedEventKind::from_effect_target(state)
            .unwrap_or_else(|| panic!("no effect event for {state:?}"));
        assert_registered("from_effect_target", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), &[Layer::Iteration]);
    }
    for state in [EffectState::Prepared, EffectState::Unknown] {
        assert_eq!(
            ProducedEventKind::from_effect_target(state),
            None,
            "no effect event for {state:?}"
        );
    }
    // `from_input_state`: QUEUED and REJECTED share the refusal event.
    for (state, wire) in [
        (InputState::Delivered, "input.delivered"),
        (InputState::Applied, "input.applied"),
        (InputState::Queued, "input.rejected"),
        (InputState::Rejected, "input.rejected"),
    ] {
        let kind = ProducedEventKind::from_input_state(state);
        assert_registered("from_input_state", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), &[Layer::Iteration]);
    }
    // `from_public_kind`: the six public parts; `public.diagnostic` follows the CR-028 Unknown row.
    for (public, wire, class) in [
        (PublicKind::Message, "public.message", &[Layer::Agent][..]),
        (
            PublicKind::ToolStart,
            "public.tool_started",
            &[Layer::Agent][..],
        ),
        (
            PublicKind::ToolEnd,
            "public.tool_completed",
            &[Layer::Agent][..],
        ),
        (PublicKind::Activity, "public.activity", &[Layer::Agent][..]),
        (PublicKind::Gap, "public.gap", &[Layer::Agent][..]),
        (
            PublicKind::Diagnostic,
            "public.diagnostic",
            &[Layer::Project, Layer::Iteration, Layer::Agent][..],
        ),
    ] {
        let kind = ProducedEventKind::from_public_kind(public);
        assert_registered("from_public_kind", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(public.event_kind(), wire);
        assert_eq!(kind.class(), class);
    }
    // `from_runner_outside`.
    for (reaped, wire) in [(true, "runner.outside"), (false, "runner.unreaped")] {
        let kind = ProducedEventKind::from_runner_outside(reaped);
        assert_registered("from_runner_outside", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), &[Layer::Iteration]);
    }
    // `from_settle_step`: both prefixes over the typed step set, 30 distinct registered kinds.
    let mut closing = BTreeSet::new();
    for (lease_expired, prefix) in [(true, "lease"), (false, "runner")] {
        for &step in crate::reconcile::SettleStep::ALL {
            let kind = ProducedEventKind::from_settle_step(lease_expired, step);
            assert_registered("from_settle_step", kind);
            assert_eq!(kind.as_str(), format!("{prefix}.{}", step.as_str()));
            assert_eq!(kind.class(), &[Layer::Iteration]);
            assert!(
                closing.insert(kind),
                "duplicate settle kind `{}`",
                kind.as_str()
            );
        }
    }
    assert_eq!(closing.len(), 30);
    // `from_adapter_recorded`: the fourteen registered adapter names map to themselves; any other name is the
    // registered `adapter.unknown_event` carrying the sanitised original.
    let adapter_names = [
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
    ];
    for wire in adapter_names {
        let (kind, original) = ProducedEventKind::from_adapter_recorded(wire);
        assert_registered("from_adapter_recorded", kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(original, None);
    }
    let adapter_registered = ProducedEventKind::ALL
        .iter()
        .filter(|k| k.as_str().starts_with("adapter."))
        .count();
    assert_eq!(
        adapter_registered,
        adapter_names.len(),
        "the registered adapter.* kinds are exactly the mapped names"
    );
    for raw in ["adapter.future_kind", "turn.started", "x\u{1b}[31m", ""] {
        let (kind, original) = ProducedEventKind::from_adapter_recorded(raw);
        assert_registered("from_adapter_recorded(unknown)", kind);
        assert_eq!(kind, ProducedEventKind::AdapterUnknownEvent);
        assert_eq!(original.as_deref(), Some(sanitise_event_name(raw).as_str()));
    }
}

#[test]
fn test_013_04_kind_registry_classes_named_by_the_acceptance_criterion() {
    let iteration = |wire: &str| {
        let kind = registered(wire);
        assert_eq!(kind.class(), &[Layer::Iteration], "`{wire}`");
        kind
    };
    // cancel.<signal> and cancel.<end>, with the cancel diagnostics.
    for wire in [
        "cancel.native_cancel",
        "cancel.sigterm",
        "cancel.sigkill",
        "cancel.reaped",
        "cancel.lost",
        "cancel.unreaped",
        "cancel.diagnostic",
        "cancel.workspace",
    ] {
        iteration(wire);
    }
    // effect.committed with its two siblings.
    for wire in ["effect.started", "effect.observed", "effect.committed"] {
        iteration(wire);
    }
    iteration("integrity_violation");
    // The complete lease/runner closing set: exactly `lease.<step>` and `runner.<step>` over the typed steps, 30
    // registered names, every one Iteration, and no other `lease.*` / `runner.*` kind.
    let expected: BTreeSet<String> = ["lease", "runner"]
        .into_iter()
        .flat_map(|prefix| {
            crate::reconcile::SettleStep::ALL
                .iter()
                .map(move |step| format!("{prefix}.{}", step.as_str()))
        })
        .collect();
    let steps: BTreeSet<&str> = crate::reconcile::SettleStep::ALL
        .iter()
        .map(|step| step.as_str())
        .collect();
    let registered_closing: BTreeSet<String> = ProducedEventKind::ALL
        .iter()
        .map(|k| k.as_str().to_owned())
        .filter(|wire| {
            wire.split_once('.').is_some_and(|(prefix, suffix)| {
                (prefix == "lease" || prefix == "runner") && steps.contains(suffix)
            })
        })
        .collect();
    assert_eq!(registered_closing, expected);
    assert_eq!(registered_closing.len(), 30);
    for wire in &expected {
        iteration(wire);
    }
    // Every other registered `lease.*` / `runner.*` kind: none under `lease`, and under `runner` exactly the five
    // recovery diagnostics of the table's reconcile row, each Iteration.
    let other_runner: BTreeSet<String> = ProducedEventKind::ALL
        .iter()
        .map(|k| k.as_str().to_owned())
        .filter(|wire| wire.starts_with("lease.") || wire.starts_with("runner."))
        .filter(|wire| !registered_closing.contains(wire))
        .collect();
    let five = [
        "runner.diagnostic",
        "runner.outside",
        "runner.received",
        "runner.refused",
        "runner.unreaped",
    ];
    assert_eq!(other_runner, five.into_iter().map(str::to_owned).collect());
    for wire in five {
        iteration(wire);
    }
    // The original config / compat / session set.
    assert_eq!(
        registered("config.invalid").class(),
        &[Layer::Project],
        "config.invalid"
    );
    let compat = [
        "compat.suite_deferred",
        "compat.suite_opened",
        "compat.suite_started",
        "compat.suite_ended",
        "compat.suite_completed",
        "compat.manifest_unreadable",
    ];
    let registered_compat: BTreeSet<String> = ProducedEventKind::ALL
        .iter()
        .map(|k| k.as_str().to_owned())
        .filter(|wire| wire.starts_with("compat."))
        .collect();
    assert_eq!(
        registered_compat,
        compat.into_iter().map(str::to_owned).collect()
    );
    for wire in compat {
        let kind = registered(wire);
        assert_eq!(kind.class(), &[Layer::Project, Layer::Iteration], "{wire}");
        // P without a run, P and I with one.
        assert_eq!(
            kind.layers_for(EventIdentity::default()),
            vec![Layer::Project],
            "{wire} without a run"
        );
        assert_eq!(
            kind.layers_for(EventIdentity {
                has_run: true,
                has_iteration: true,
                ..Default::default()
            }),
            vec![Layer::Project, Layer::Iteration],
            "{wire} with a run"
        );
    }
    // session.native: Agent only with an explicit role/epoch, otherwise a Project diagnostic, never Iteration.
    let native = registered("session.native");
    assert_eq!(native.class(), &[Layer::Agent]);
    for id in every_identity() {
        let layers = native.layers_for(id);
        assert_eq!(
            layers,
            if id.has_role_epoch {
                vec![Layer::Agent]
            } else {
                vec![Layer::Project]
            },
            "session.native with {id:?}"
        );
    }
    // session.start is classified for its fields (I, A): it is an outbox notice today, so no test writes it as an
    // event. Like the handoffs it may have no Attempt, so a run-less row keeps Agent (matched only by its real
    // role/epoch), and a row with a run is in its iteration and in Agent whatever else it carries.
    let start = registered("session.start");
    assert_eq!(start.class(), &[Layer::Iteration, Layer::Agent]);
    assert_eq!(
        start.layers_for(EventIdentity::default()),
        vec![Layer::Agent]
    );
    assert_eq!(
        start.layers_for(EventIdentity {
            has_run: true,
            ..Default::default()
        }),
        vec![Layer::Iteration, Layer::Agent]
    );
    assert_eq!(
        start.layers_for(EventIdentity {
            has_run: true,
            has_iteration: true,
            ..Default::default()
        }),
        vec![Layer::Iteration, Layer::Agent]
    );
}

#[test]
fn test_013_04_candidate_ready_is_an_iteration_fact_never_a_diagnostic_class() {
    let kind = ProducedEventKind::CandidateReady;
    assert_eq!(kind.as_str(), "candidate_ready");
    let read = EventKind::from_wire("candidate_ready");
    assert_eq!(read, EventKind::Produced(kind));
    assert!(
        !read.is_unknown(),
        "candidate_ready must not take the Unknown row"
    );
    // Exactly Iteration: Project adds nothing, Agent adds nothing. Not "some class": this class.
    assert_eq!(kind.class(), &[Layer::Iteration]);
    let in_run = EventIdentity {
        has_run: true,
        has_iteration: true,
        has_role_epoch: true,
        has_attempt: true,
    };
    assert_eq!(kind.layers_for(in_run), vec![Layer::Iteration]);
    assert_eq!(read.layers_for(in_run), vec![Layer::Iteration]);
    // Not the diagnostic classes: neither the Unknown row (P, I with a run, A with an attempt) nor public.diagnostic.
    let unknown = EventKind::Unknown("anything.else".to_owned());
    assert_ne!(kind.layers_for(in_run), unknown.layers_for(in_run));
    assert_ne!(
        kind.layers_for(in_run),
        ProducedEventKind::PublicDiagnostic.layers_for(in_run)
    );
    // No identity shape puts it in Project or Agent; with a run it is Iteration, without one it falls back to
    // Project like every Iteration-only Record (it is never written project-scoped: Progress intent).
    for id in every_identity() {
        let layers = kind.layers_for(id);
        assert!(
            !layers.contains(&Layer::Agent),
            "candidate_ready reached Agent with {id:?}"
        );
        if id.has_run {
            assert_eq!(layers, vec![Layer::Iteration], "with {id:?}");
        } else {
            assert_eq!(layers, vec![Layer::Project], "with {id:?}");
        }
    }
}
