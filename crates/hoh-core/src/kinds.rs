//! Central registry of produced event kinds and query-time Timeline classification (CR-028 §2, REQ-064, REQ-013).
//!
//! One macro (`define_produced_event_kinds!`) generates [`ProducedEventKind`], [`ProducedEventKind::ALL`],
//! [`ProducedEventKind::as_str`] and [`ProducedEventKind::class`] with no wildcard arm. Adding a variant without a
//! classification arm fails to compile (`E0004`). Read-side historic/corrupt rows decode into [`EventKind`].

use crate::cancel::{PassEnd, Signal};
use crate::lifecycle::InputState;
use crate::public_output::PublicKind;
use crate::reconcile::{EffectState, SettleStep};
use serde::Serialize;

/// Timeline layer (CR-028 §2 / REQ-013): Project (`P`), Iteration (`I`), Agent (`A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    Project,
    Iteration,
    Agent,
}

impl Layer {
    pub const fn as_str(self) -> &'static str {
        match self {
            Layer::Project => "project",
            Layer::Iteration => "iteration",
            Layer::Agent => "agent",
        }
    }
}

/// Generates the closed produced-event-kind enum, `ALL`, `as_str`, `parse`, and `class() -> &'static [Layer]`
/// with no wildcard arm. Pass `, extra: VariantName` in compile-fail tests to prove that any unclassified variant
/// triggers `E0004` on this exact production definition; a count check also refuses (`E0080`) any build whose enum has a
/// variant `ALL` does not register, so an `extra` variant compiles nowhere.
///
/// ```compile_fail,E0004
/// hoh_core::define_produced_event_kinds!(UnclassifiedKind, extra: MissingClassification);
/// ```
#[macro_export]
macro_rules! define_produced_event_kinds {
    (@impl $enum_name:ident [ $( $variant:ident => ($wire:literal, $layers:expr) ),* $(,)? ] [ $( $extra:ident ),* ]) => {
        /// Every event kind HoH production code is allowed to write to `events`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $enum_name {
            $( $variant, )*
            $( $extra, )*
        }

        impl $enum_name {
            /// Every registered produced event kind in definition order.
            pub const ALL: &'static [Self] = &[
                $( Self::$variant, )*
            ];

            /// The persisted wire string of this event kind.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $wire, )*
                    $( Self::$extra => stringify!($extra), )*
                }
            }

            /// Static Timeline classification layers from CR-028 §2 (no wildcard arm).
            pub const fn class(self) -> &'static [$crate::kinds::Layer] {
                use $crate::kinds::Layer;
                match self {
                    $( Self::$variant => $layers, )*
                }
            }

            /// Parses a persisted wire string into a registered produced event kind, if known.
            pub fn parse(wire: &str) -> Option<Self> {
                match wire {
                    $( $wire => Some(Self::$variant), )*
                    _ => None,
                }
            }
        }

        // Every variant of the enum is in ALL: no build carries an `extra` variant (E0080 here, besides class()'s
        // E0004), whatever arms class() might be given.
        const _: () = assert!(
            $enum_name::ALL.len() == [$( $enum_name::$variant, )* $( $enum_name::$extra, )*].len(),
            "every variant of the produced-kind enum is registered in ALL"
        );
    };
    ($enum_name:ident $(, extra: $( $extra:ident ),+ $(,)? )?) => {
        $crate::define_produced_event_kinds!(@impl $enum_name [
            SpecChanged => ("spec.changed", &[Layer::Project]),
            SpecIndexFailed => ("spec.index_failed", &[Layer::Project]),
            SpecGeneratedDrift => ("spec.generated_drift", &[Layer::Project]),
            SpecDrafting => ("spec.drafting", &[Layer::Project]),
            SpecReviewOpened => ("spec_review.opened", &[Layer::Project]),
            SpecReviewReported => ("spec_review.reported", &[Layer::Project]),
            RunCreated => ("run.created", &[Layer::Project]),
            RunStarted => ("run.started", &[Layer::Project]),
            RunResult => ("run.result", &[Layer::Project]),
            RunIncomplete => ("run.incomplete", &[Layer::Project]),
            RunCancelRequested => ("run.cancel_requested", &[Layer::Project]),
            RunCancelled => ("run.cancelled", &[Layer::Project]),
            RunPauseRequested => ("run.pause_requested", &[Layer::Project]),
            RunPaused => ("run.paused", &[Layer::Project]),
            RunResumed => ("run.resumed", &[Layer::Project]),
            RunWaiting => ("run.waiting", &[Layer::Project]),
            RunBlocked => ("run.blocked", &[Layer::Project]),
            RunBlockerClaimed => ("run.blocker_claimed", &[Layer::Project]),
            RunBlockerReleased => ("run.blocker_released", &[Layer::Project]),
            RunControl => ("run.control", &[Layer::Project]),
            RunBaseline => ("run.baseline", &[Layer::Project]),
            RunModeChangePending => ("run.mode_change_pending", &[Layer::Project]),
            RunModeChanged => ("run.mode_changed", &[Layer::Project]),
            CandidateFrozen => ("candidate.frozen", &[Layer::Project, Layer::Iteration]),
            CandidateAccepted => ("candidate.accepted", &[Layer::Project, Layer::Iteration]),
            CandidateRejected => ("candidate.rejected", &[Layer::Project, Layer::Iteration]),
            CandidateStale => ("candidate.stale", &[Layer::Project, Layer::Iteration]),
            CandidateReconcileFailed => ("candidate.reconcile_failed", &[Layer::Project, Layer::Iteration]),
            CandidateReconcileRecovered => ("candidate.reconcile_recovered", &[Layer::Project, Layer::Iteration]),
            IssueOpened => ("issue.opened", &[Layer::Project, Layer::Iteration]),
            IssueReopened => ("issue.reopened", &[Layer::Project, Layer::Iteration]),
            IssueResolved => ("issue.resolved", &[Layer::Project, Layer::Iteration]),
            IssueConsumedByRework => ("issue.consumed_by_rework", &[Layer::Project, Layer::Iteration]),
            IssueObservation => ("issue.observation", &[Layer::Project, Layer::Iteration]),
            DecisionApplied => ("decision.applied", &[Layer::Project, Layer::Iteration]),
            DecisionRejected => ("decision.rejected", &[Layer::Project, Layer::Iteration]),
            IterationCompleted => ("iteration.completed", &[Layer::Project, Layer::Iteration]),
            BudgetRisk => ("budget.risk", &[Layer::Project, Layer::Iteration]),
            NoProgress => ("no_progress", &[Layer::Project, Layer::Iteration]),
            MilestoneReady => ("milestone_ready", &[Layer::Project, Layer::Iteration]),
            ReleaseRequest => ("release_request", &[Layer::Project, Layer::Iteration]),
            CandidateReady => ("candidate_ready", &[Layer::Iteration]),
            TaskAccepted => ("task.accepted", &[Layer::Iteration]),
            TaskBlocked => ("task.blocked", &[Layer::Iteration]),
            TaskCancelled => ("task.cancelled", &[Layer::Iteration]),
            TaskImplemented => ("task.implemented", &[Layer::Iteration]),
            TaskProtocolCorrection => ("task.protocol_correction", &[Layer::Iteration]),
            TaskRetryScheduled => ("task.retry_scheduled", &[Layer::Iteration]),
            TaskReverify => ("task.reverify", &[Layer::Iteration]),
            TaskRework => ("task.rework", &[Layer::Iteration]),
            TaskSuperseded => ("task.superseded", &[Layer::Iteration]),
            TaskUnblocked => ("task.unblocked", &[Layer::Iteration]),
            TaskMigrated => ("task.migrated", &[Layer::Iteration]),
            TaskReplaced => ("task.replaced", &[Layer::Iteration]),
            AttemptCreated => ("attempt.created", &[Layer::Iteration]),
            AttemptStartRefused => ("attempt.start_refused", &[Layer::Iteration]),
            AttemptArtifacts => ("attempt.artifacts", &[Layer::Iteration]),
            AttemptOutputs => ("attempt.outputs", &[Layer::Iteration]),
            AttemptWorkspace => ("attempt.workspace", &[Layer::Iteration]),
            AttemptWorkspaceStart => ("attempt.workspace_start", &[Layer::Iteration]),
            AttemptTracking => ("attempt.tracking", &[Layer::Iteration]),
            AttemptMoved => ("attempt.moved", &[Layer::Iteration]),
            AttemptInactive => ("attempt.inactive", &[Layer::Iteration]),
            AttemptInactiveCleared => ("attempt.inactive_cleared", &[Layer::Iteration]),
            AttemptProviderReset => ("attempt.provider_reset", &[Layer::Iteration]),
            ScheduleRound => ("schedule.round", &[Layer::Iteration]),
            PlanImported => ("plan.imported", &[Layer::Iteration]),
            PlanWriteViolation => ("plan.write_violation", &[Layer::Iteration]),
            ReadinessPassed => ("readiness.passed", &[Layer::Iteration]),
            ContextPacked => ("context.packed", &[Layer::Iteration]),
            EvidenceRecorded => ("evidence.recorded", &[Layer::Iteration]),
            EffectStarted => ("effect.started", &[Layer::Iteration]),
            EffectObserved => ("effect.observed", &[Layer::Iteration]),
            EffectCommitted => ("effect.committed", &[Layer::Iteration]),
            RepairLocal => ("repair.local", &[Layer::Iteration]),
            RepairProtocol => ("repair.protocol", &[Layer::Iteration]),
            RepairRefusalCleared => ("repair.refusal_cleared", &[Layer::Iteration]),
            RepairReverify => ("repair.reverify", &[Layer::Iteration]),
            VerificationAttemptStarted => ("verification.attempt_started", &[Layer::Iteration]),
            VerificationCandidateReadyForJoin => ("verification.candidate_ready_for_join", &[Layer::Iteration]),
            VerificationCheckRefused => ("verification.check_refused", &[Layer::Iteration]),
            VerificationConfirmationsDropped => ("verification.confirmations_dropped", &[Layer::Iteration]),
            VerificationFailures => ("verification.failures", &[Layer::Iteration]),
            VerificationFailuresAbandoned => ("verification.failures_abandoned", &[Layer::Iteration]),
            VerificationFailuresAttached => ("verification.failures_attached", &[Layer::Iteration]),
            VerificationFailuresConsumed => ("verification.failures_consumed", &[Layer::Iteration]),
            VerificationHandoffReissued => ("verification.handoff_reissued", &[Layer::Iteration]),
            VerificationJoined => ("verification.joined", &[Layer::Iteration]),
            VerificationOutputInvalid => ("verification.output_invalid", &[Layer::Iteration]),
            VerificationReport => ("verification.report", &[Layer::Iteration]),
            VerificationResult => ("verification.result", &[Layer::Iteration]),
            VerificationRoundClosed => ("verification.round_closed", &[Layer::Iteration]),
            VerificationRoundOpened => ("verification.round_opened", &[Layer::Iteration]),
            VerificationTreeChecked => ("verification.tree_checked", &[Layer::Iteration]),
            ReportRejected => ("report.rejected", &[Layer::Iteration]),
            ReportStale => ("report.stale", &[Layer::Iteration]),
            TaskResultRejected => ("task_result.rejected", &[Layer::Iteration]),
            ConfigInvalid => ("config.invalid", &[Layer::Project]),
            CompatSuiteDeferred => ("compat.suite_deferred", &[Layer::Project, Layer::Iteration]),
            CompatSuiteOpened => ("compat.suite_opened", &[Layer::Project, Layer::Iteration]),
            CompatSuiteStarted => ("compat.suite_started", &[Layer::Project, Layer::Iteration]),
            CompatSuiteEnded => ("compat.suite_ended", &[Layer::Project, Layer::Iteration]),
            CompatSuiteCompleted => ("compat.suite_completed", &[Layer::Project, Layer::Iteration]),
            CompatManifestUnreadable => ("compat.manifest_unreadable", &[Layer::Project, Layer::Iteration]),
            SessionNative => ("session.native", &[Layer::Agent]),
            TeamConfigured => ("team.configured", &[Layer::Project]),
            TeamBindingApplied => ("team.binding_applied", &[Layer::Project]),
            TeamBindingBlocked => ("team.binding_blocked", &[Layer::Project]),
            TeamBindingChangePending => ("team.binding_change_pending", &[Layer::Project]),
            TeamBindingChangeWithdrawn => ("team.binding_change_withdrawn", &[Layer::Project]),
            TeamBindingExcluded => ("team.binding_excluded", &[Layer::Project]),
            TeamBindingFallback => ("team.binding_fallback", &[Layer::Project]),
            TeamBindingPending => ("team.binding_pending", &[Layer::Project]),
            TeamBindingRefused => ("team.binding_refused", &[Layer::Project]),
            TeamBindingUnblocked => ("team.binding_unblocked", &[Layer::Project]),
            TeamExclusionSkipped => ("team.exclusion_skipped", &[Layer::Project]),
            TeamSessionBound => ("team.session_bound", &[Layer::Project]),
            InputAccepted => ("input.accepted", &[Layer::Iteration]),
            InputQueued => ("input.queued", &[Layer::Iteration]),
            InputMoved => ("input.moved", &[Layer::Iteration]),
            InputDelivered => ("input.delivered", &[Layer::Iteration]),
            MessageApplied => ("message.applied", &[Layer::Iteration]),
            MessageInvalid => ("message.invalid", &[Layer::Iteration]),
            MessageRejected => ("message.rejected", &[Layer::Iteration]),
            QuestionAsked => ("question.asked", &[Layer::Iteration]),
            QuestionAnswerAccepted => ("question.answer_accepted", &[Layer::Iteration]),
            QuestionAnswered => ("question.answered", &[Layer::Iteration]),
            NeedDecisionAppended => ("need_decision.appended", &[Layer::Iteration]),
            RequestDeferred => ("request.deferred", &[Layer::Iteration]),
            RequestRejected => ("request.rejected", &[Layer::Iteration]),
            BlockedWithdrawn => ("blocked.withdrawn", &[Layer::Iteration]),
            PauseWithdrawn => ("pause.withdrawn", &[Layer::Iteration]),
            OutboxDeadLetter => ("outbox.dead_letter", &[Layer::Iteration]),
            OutboxDeliveredLate => ("outbox.delivered_late", &[Layer::Iteration]),
            HandoffPrepared => ("handoff.prepared", &[Layer::Iteration, Layer::Agent]),
            HandoffDelivered => ("handoff.delivered", &[Layer::Iteration, Layer::Agent]),
            HandoffSuperseded => ("handoff.superseded", &[Layer::Iteration, Layer::Agent]),
            HandoffUndelivered => ("handoff.undelivered", &[Layer::Iteration, Layer::Agent]),
            SessionStart => ("session.start", &[Layer::Iteration, Layer::Agent]),
            PublicMessage => ("public.message", &[Layer::Agent]),
            PublicToolStarted => ("public.tool_started", &[Layer::Agent]),
            PublicToolCompleted => ("public.tool_completed", &[Layer::Agent]),
            PublicSegmentSealed => ("public.segment_sealed", &[Layer::Agent]),
            PublicActivity => ("public.activity", &[Layer::Agent]),
            PublicUsage => ("public.usage", &[Layer::Agent]),
            PublicGap => ("public.gap", &[Layer::Agent]),
            AdapterAgentStart => ("adapter.agent_start", &[Layer::Agent]),
            AdapterBlocked => ("adapter.blocked", &[Layer::Agent]),
            AdapterDegraded => ("adapter.degraded", &[Layer::Agent]),
            AdapterDiagnostic => ("adapter.diagnostic", &[Layer::Agent]),
            AdapterError => ("adapter.error", &[Layer::Agent]),
            AdapterItem => ("adapter.item", &[Layer::Agent]),
            AdapterPromptRefused => ("adapter.prompt_refused", &[Layer::Agent]),
            AdapterResult => ("adapter.result", &[Layer::Agent]),
            AdapterServerRequest => ("adapter.server_request", &[Layer::Agent]),
            AdapterTurn => ("adapter.turn", &[Layer::Agent]),
            AdapterTurnFailed => ("adapter.turn_failed", &[Layer::Agent]),
            AdapterUiData => ("adapter.ui_data", &[Layer::Agent]),
            AdapterUiRequest => ("adapter.ui_request", &[Layer::Agent]),
            AdapterUnknownEvent => ("adapter.unknown_event", &[Layer::Agent]),
            SupervisorAllocated => ("supervisor.allocated", &[Layer::Iteration]),
            SupervisorAvailable => ("supervisor.available", &[Layer::Iteration]),
            SupervisorBlocked => ("supervisor.blocked", &[Layer::Iteration]),
            SupervisorBridgeIgnored => ("supervisor.bridge_ignored", &[Layer::Iteration]),
            SupervisorClosed => ("supervisor.closed", &[Layer::Iteration]),
            SupervisorDeferred => ("supervisor.deferred", &[Layer::Iteration]),
            SupervisorHorizon => ("supervisor.horizon", &[Layer::Iteration]),
            SupervisorOutput => ("supervisor.output", &[Layer::Iteration]),
            SupervisorOutputDiscarded => ("supervisor.output_discarded", &[Layer::Iteration]),
            SupervisorOutputDisposed => ("supervisor.output_disposed", &[Layer::Iteration]),
            SupervisorOutputFailed => ("supervisor.output_failed", &[Layer::Iteration]),
            SupervisorPreempt => ("supervisor.preempt", &[Layer::Iteration]),
            SupervisorProbe => ("supervisor.probe", &[Layer::Iteration]),
            SupervisorRearmed => ("supervisor.rearmed", &[Layer::Iteration]),
            SupervisorRetrigger => ("supervisor.retrigger", &[Layer::Iteration]),
            SupervisorStepFailed => ("supervisor.step_failed", &[Layer::Iteration]),
            SupervisorSuperseded => ("supervisor.superseded", &[Layer::Iteration]),
            SupervisorTurnFailed => ("supervisor.turn_failed", &[Layer::Iteration]),
            SupervisorTurnLimit => ("supervisor.turn_limit", &[Layer::Iteration]),
            SupervisorUnavailable => ("supervisor.unavailable", &[Layer::Iteration]),
            SupervisorWithdrawn => ("supervisor.withdrawn", &[Layer::Iteration]),
            SupervisorWoken => ("supervisor.woken", &[Layer::Iteration]),
            ReconcileAttempt => ("reconcile.attempt", &[Layer::Iteration]),
            ReconcileCompleted => ("reconcile.completed", &[Layer::Iteration]),
            ReconcileDiagnostic => ("reconcile.diagnostic", &[Layer::Iteration]),
            ReconcileRun => ("reconcile.run", &[Layer::Iteration]),
            ReconcileStarted => ("reconcile.started", &[Layer::Iteration]),
            RunnerDiagnostic => ("runner.diagnostic", &[Layer::Iteration]),
            RunnerOutside => ("runner.outside", &[Layer::Iteration]),
            RunnerReceived => ("runner.received", &[Layer::Iteration]),
            RunnerRefused => ("runner.refused", &[Layer::Iteration]),
            RunnerUnreaped => ("runner.unreaped", &[Layer::Iteration]),
            CancelDiagnostic => ("cancel.diagnostic", &[Layer::Iteration]),
            CancelWorkspace => ("cancel.workspace", &[Layer::Iteration]),
            CancelNativeCancel => ("cancel.native_cancel", &[Layer::Iteration]),
            CancelSigterm => ("cancel.sigterm", &[Layer::Iteration]),
            CancelSigkill => ("cancel.sigkill", &[Layer::Iteration]),
            CancelReaped => ("cancel.reaped", &[Layer::Iteration]),
            CancelLost => ("cancel.lost", &[Layer::Iteration]),
            CancelUnreaped => ("cancel.unreaped", &[Layer::Iteration]),
            IntegrityViolation => ("integrity_violation", &[Layer::Iteration]),
            BridgeRejected => ("bridge.rejected", &[Layer::Iteration]),
            RegistryTurnAuthIgnored => ("registry.turn_auth_ignored", &[Layer::Iteration]),
            LeaseInspected => ("lease.inspected", &[Layer::Iteration]),
            LeaseNativeCancel => ("lease.native_cancel", &[Layer::Iteration]),
            LeaseSigterm => ("lease.sigterm", &[Layer::Iteration]),
            LeaseSigkill => ("lease.sigkill", &[Layer::Iteration]),
            LeaseReaped => ("lease.reaped", &[Layer::Iteration]),
            LeaseLostTrack => ("lease.lost_track", &[Layer::Iteration]),
            LeaseCgroupSigterm => ("lease.cgroup_sigterm", &[Layer::Iteration]),
            LeaseCgroupSigtermIncomplete => ("lease.cgroup_sigterm_incomplete", &[Layer::Iteration]),
            LeaseCgroupKill => ("lease.cgroup_kill", &[Layer::Iteration]),
            LeaseCgroupReaped => ("lease.cgroup_reaped", &[Layer::Iteration]),
            LeaseCgroupUnreadable => ("lease.cgroup_unreadable", &[Layer::Iteration]),
            LeaseOutsideSigterm => ("lease.outside_sigterm", &[Layer::Iteration]),
            LeaseOutsideSigkill => ("lease.outside_sigkill", &[Layer::Iteration]),
            LeaseOutsideReaped => ("lease.outside_reaped", &[Layer::Iteration]),
            LeaseOutsideUnreadable => ("lease.outside_unreadable", &[Layer::Iteration]),
            RunnerInspected => ("runner.inspected", &[Layer::Iteration]),
            RunnerNativeCancel => ("runner.native_cancel", &[Layer::Iteration]),
            RunnerSigterm => ("runner.sigterm", &[Layer::Iteration]),
            RunnerSigkill => ("runner.sigkill", &[Layer::Iteration]),
            RunnerReaped => ("runner.reaped", &[Layer::Iteration]),
            RunnerLostTrack => ("runner.lost_track", &[Layer::Iteration]),
            RunnerCgroupSigterm => ("runner.cgroup_sigterm", &[Layer::Iteration]),
            RunnerCgroupSigtermIncomplete => ("runner.cgroup_sigterm_incomplete", &[Layer::Iteration]),
            RunnerCgroupKill => ("runner.cgroup_kill", &[Layer::Iteration]),
            RunnerCgroupReaped => ("runner.cgroup_reaped", &[Layer::Iteration]),
            RunnerCgroupUnreadable => ("runner.cgroup_unreadable", &[Layer::Iteration]),
            RunnerOutsideSigterm => ("runner.outside_sigterm", &[Layer::Iteration]),
            RunnerOutsideSigkill => ("runner.outside_sigkill", &[Layer::Iteration]),
            RunnerOutsideReaped => ("runner.outside_reaped", &[Layer::Iteration]),
            RunnerOutsideUnreadable => ("runner.outside_unreadable", &[Layer::Iteration]),
            SpecOpenQuestions => ("spec.open_questions", &[Layer::Project]),
            SpecReviewWaiting => ("spec_review.waiting", &[Layer::Project]),
            SpecReviewEnded => ("spec_review.ended", &[Layer::Project]),
            SpecReviewDispatchRefused => ("spec_review.dispatch_refused", &[Layer::Project]),
            SpecProposed => ("spec.proposed", &[Layer::Project]),
            SpecRegenerated => ("spec.regenerated", &[Layer::Project]),
            SpecRejected => ("spec.rejected", &[Layer::Project]),
            SpecDraftRequested => ("spec.draft_requested", &[Layer::Project]),
            SpecDraftDispatched => ("spec.draft_dispatched", &[Layer::Project]),
            SpecDraftStartRefused => ("spec.draft_start_refused", &[Layer::Project]),
            SpecDraftCompleted => ("spec.draft_completed", &[Layer::Project]),
            SpecDraftNote => ("spec.draft_note", &[Layer::Project]),
            SpecDraftRejected => ("spec.draft_rejected", &[Layer::Project]),
            SpecDraftUnchanged => ("spec.draft_unchanged", &[Layer::Project]),
            SpecTaskReplacementsOpened => ("spec.task_replacements_opened", &[Layer::Project]),
            SpecTaskReplacementsConsumed => ("spec.task_replacements_consumed", &[Layer::Project]),
            RunTransitioned => ("run.transitioned", &[Layer::Project]),
            RunBaselineTests => ("run.baseline_tests", &[Layer::Project]),
            RunBaselineProcess => ("run.baseline_process", &[Layer::Project]),
            RunBaselineProcessEnded => ("run.baseline_process_ended", &[Layer::Project]),
            ResourcePinned => ("resource.pinned", &[Layer::Project]),
            ResourceDrift => ("resource.drift", &[Layer::Project]),
            TemplatesInstantiated => ("templates.instantiated", &[Layer::Project]),
            InputApplied => ("input.applied", &[Layer::Iteration]),
            InputRejected => ("input.rejected", &[Layer::Iteration]),
            InputReserved => ("input.reserved", &[Layer::Iteration]),
            InputReleased => ("input.released", &[Layer::Iteration]),
            OutboxRejected => ("outbox.rejected", &[Layer::Iteration]),
            RequestRouted => ("request.routed", &[Layer::Iteration]),
            ConsultRequest => ("consult.request", &[Layer::Iteration]),
            DiscussionOpinion => ("discussion.opinion", &[Layer::Iteration]),
            DiscussionConclusion => ("discussion.conclusion", &[Layer::Iteration]),
            TaskConsult => ("task.consult", &[Layer::Iteration]),
            TaskConsultFinished => ("task.consult_finished", &[Layer::Iteration]),
            TaskConsultRecovered => ("task.consult_recovered", &[Layer::Iteration]),
            ProgressObserved => ("progress.observed", &[Layer::Iteration]),
            ProgressReset => ("progress.reset", &[Layer::Iteration]),
            ReportNativeSessions => ("report.native_sessions", &[Layer::Iteration]),
            CommanderWorkdir => ("commander.workdir", &[Layer::Iteration]),
            PlanWriteObservationFailed => ("plan.write_observation_failed", &[Layer::Iteration]),
            NeedDecision => ("need_decision", &[Layer::Iteration]),
            // Not listed in CR-028 §2 table: classified per the Unknown row (P; I with run; A with attempt).
            PublicDiagnostic => ("public.diagnostic", &[Layer::Project, Layer::Iteration, Layer::Agent]),
        ] [ $( $( $extra ),+ )? ]);
    };
}

define_produced_event_kinds!(ProducedEventKind);

/// The `test_013_04` doctests of AC-013-04 (CR-028 §2, REQ-013): the unclassified-variant negative and its compiling
/// twin both come from the one production definition above. `cfg(doctest)` keeps this module out of every build but
/// `cargo test --doc`, so it is never product code; its name carries the TEST id `test_results.py` looks for.
#[cfg(doctest)]
#[doc(hidden)]
pub mod test_013_04_doctests {
    //! The production definition plus one variant that has no classification arm does not compile: `class()` has no
    //! wildcard arm, so the match is non-exhaustive (`E0004`).
    //!
    //! ```compile_fail,E0004
    //! hoh_core::define_produced_event_kinds!(KindWithAnUnclassifiedVariant, extra: NotClassified);
    //! ```
    //!
    //! The twin: the same production definition on its own compiles, registers exactly the produced kinds with the
    //! same names and classes as `hoh_core::kinds::ProducedEventKind`, and refuses the unclassified name.
    //!
    //! ```
    //! hoh_core::define_produced_event_kinds!(KindFromTheProductionDefinition);
    //!
    //! use hoh_core::kinds::{Layer, ProducedEventKind};
    //! let all = KindFromTheProductionDefinition::ALL;
    //! assert_eq!(all.len(), ProducedEventKind::ALL.len());
    //! for (&mine, &production) in all.iter().zip(ProducedEventKind::ALL) {
    //!     assert_eq!(mine.as_str(), production.as_str());
    //!     assert_eq!(mine.class(), production.class());
    //!     assert!(!mine.class().is_empty());
    //!     assert_eq!(KindFromTheProductionDefinition::parse(mine.as_str()), Some(mine));
    //! }
    //! assert_eq!(
    //!     KindFromTheProductionDefinition::CandidateReady.class(),
    //!     &[Layer::Iteration]
    //! );
    //! assert_eq!(
    //!     KindFromTheProductionDefinition::parse("candidate_ready"),
    //!     Some(KindFromTheProductionDefinition::CandidateReady)
    //! );
    //! assert_eq!(KindFromTheProductionDefinition::parse("NotClassified"), None);
    //! ```
}

impl std::fmt::Display for ProducedEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ProducedEventKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Observed identity fields on a stored event row, used for query-time layer classification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventIdentity {
    pub has_run: bool,
    pub has_iteration: bool,
    pub has_role_epoch: bool,
    pub has_attempt: bool,
}

impl ProducedEventKind {
    /// Cancel escalation signal (`cancel.native_cancel`, `cancel.sigterm`, `cancel.sigkill`).
    pub const fn from_cancel_signal(signal: Signal) -> Self {
        match signal {
            Signal::Native => Self::CancelNativeCancel,
            Signal::Term => Self::CancelSigterm,
            Signal::Kill => Self::CancelSigkill,
        }
    }

    /// Cancel pass outcome (`cancel.reaped`, `cancel.lost`, `cancel.unreaped`).
    pub const fn from_cancel_end(end: PassEnd) -> Self {
        match end {
            PassEnd::Empty => Self::CancelReaped,
            PassEnd::Lost => Self::CancelLost,
            PassEnd::Unreaped => Self::CancelUnreaped,
        }
    }

    /// Effect transition target state (`effect.started`, `effect.observed`, `effect.committed`).
    pub const fn from_effect_target(state: EffectState) -> Option<Self> {
        match state {
            EffectState::Started => Some(Self::EffectStarted),
            EffectState::Observed => Some(Self::EffectObserved),
            EffectState::Committed => Some(Self::EffectCommitted),
            EffectState::Prepared | EffectState::Unknown => None,
        }
    }

    /// Input queue state transition (`input.delivered`, `input.applied`, `input.rejected`).
    pub const fn from_input_state(state: InputState) -> Self {
        match state {
            InputState::Delivered => Self::InputDelivered,
            InputState::Applied => Self::InputApplied,
            InputState::Queued | InputState::Rejected => Self::InputRejected,
        }
    }

    /// Public stream part kind (M4-T09 `PublicKind`).
    pub const fn from_public_kind(kind: PublicKind) -> Self {
        match kind {
            PublicKind::Message => Self::PublicMessage,
            PublicKind::ToolStart => Self::PublicToolStarted,
            PublicKind::ToolEnd => Self::PublicToolCompleted,
            PublicKind::Activity => Self::PublicActivity,
            PublicKind::Gap => Self::PublicGap,
            PublicKind::Diagnostic => Self::PublicDiagnostic,
        }
    }

    /// Whether a committed event's wire kind is the public gap: a reader's check (the Focus view shows gaps); it
    /// builds no event, so test_011_05 counts it as the registry's one reader mention of the kind.
    pub fn is_public_gap(wire: &str) -> bool {
        Self::parse(wire) == Some(Self::PublicGap)
    }

    /// Runner outside-process stop outcome (`runner.outside` or `runner.unreaped`).
    pub const fn from_runner_outside(reaped: bool) -> Self {
        if reaped {
            Self::RunnerOutside
        } else {
            Self::RunnerUnreaped
        }
    }

    /// Total 30-entry settle step mapping (`lease.*` for `lease_expired`, `runner.*` otherwise).
    pub const fn from_settle_step(lease_expired: bool, step: SettleStep) -> Self {
        if lease_expired {
            match step {
                SettleStep::Inspected => Self::LeaseInspected,
                SettleStep::NativeCancel => Self::LeaseNativeCancel,
                SettleStep::Sigterm => Self::LeaseSigterm,
                SettleStep::Sigkill => Self::LeaseSigkill,
                SettleStep::Reaped => Self::LeaseReaped,
                SettleStep::LostTrack => Self::LeaseLostTrack,
                SettleStep::CgroupSigterm => Self::LeaseCgroupSigterm,
                SettleStep::CgroupSigtermIncomplete => Self::LeaseCgroupSigtermIncomplete,
                SettleStep::CgroupKill => Self::LeaseCgroupKill,
                SettleStep::CgroupReaped => Self::LeaseCgroupReaped,
                SettleStep::CgroupUnreadable => Self::LeaseCgroupUnreadable,
                SettleStep::OutsideSigterm => Self::LeaseOutsideSigterm,
                SettleStep::OutsideSigkill => Self::LeaseOutsideSigkill,
                SettleStep::OutsideReaped => Self::LeaseOutsideReaped,
                SettleStep::OutsideUnreadable => Self::LeaseOutsideUnreadable,
            }
        } else {
            match step {
                SettleStep::Inspected => Self::RunnerInspected,
                SettleStep::NativeCancel => Self::RunnerNativeCancel,
                SettleStep::Sigterm => Self::RunnerSigterm,
                SettleStep::Sigkill => Self::RunnerSigkill,
                SettleStep::Reaped => Self::RunnerReaped,
                SettleStep::LostTrack => Self::RunnerLostTrack,
                SettleStep::CgroupSigterm => Self::RunnerCgroupSigterm,
                SettleStep::CgroupSigtermIncomplete => Self::RunnerCgroupSigtermIncomplete,
                SettleStep::CgroupKill => Self::RunnerCgroupKill,
                SettleStep::CgroupReaped => Self::RunnerCgroupReaped,
                SettleStep::CgroupUnreadable => Self::RunnerCgroupUnreadable,
                SettleStep::OutsideSigterm => Self::RunnerOutsideSigterm,
                SettleStep::OutsideSigkill => Self::RunnerOutsideSigkill,
                SettleStep::OutsideReaped => Self::RunnerOutsideReaped,
                SettleStep::OutsideUnreadable => Self::RunnerOutsideUnreadable,
            }
        }
    }

    /// Map an adapter-recorded event kind string into the finite registered `adapter.*` subset.
    /// Any unrecognised adapter event name becomes `(ProducedEventKind::AdapterUnknownEvent, Some(sanitised))`.
    pub fn from_adapter_recorded(kind: &str) -> (Self, Option<String>) {
        let mapped = match kind {
            "adapter.agent_start" => Some(Self::AdapterAgentStart),
            "adapter.blocked" => Some(Self::AdapterBlocked),
            "adapter.degraded" => Some(Self::AdapterDegraded),
            "adapter.diagnostic" => Some(Self::AdapterDiagnostic),
            "adapter.error" => Some(Self::AdapterError),
            "adapter.item" => Some(Self::AdapterItem),
            "adapter.prompt_refused" => Some(Self::AdapterPromptRefused),
            "adapter.result" => Some(Self::AdapterResult),
            "adapter.server_request" => Some(Self::AdapterServerRequest),
            "adapter.turn" => Some(Self::AdapterTurn),
            "adapter.turn_failed" => Some(Self::AdapterTurnFailed),
            "adapter.ui_data" => Some(Self::AdapterUiData),
            "adapter.ui_request" => Some(Self::AdapterUiRequest),
            "adapter.unknown_event" => Some(Self::AdapterUnknownEvent),
            _ => None,
        };
        match mapped {
            Some(k) => (k, None),
            None => (Self::AdapterUnknownEvent, Some(sanitise_event_name(kind))),
        }
    }

    /// Effective Timeline layers at query time given the stored event's identity (CR-028 §2).
    /// When identity filtering would yield an empty layer set (for example, an `I`-only Record
    /// kind stored project-scoped with `run_id = NULL` after a run stops, or a host diagnostic
    /// without a run), falls back to [`Layer::Project`] just like the Unknown row.
    pub fn layers_for(self, id: EventIdentity) -> Vec<Layer> {
        if self == Self::SessionNative {
            return if id.has_role_epoch {
                vec![Layer::Agent]
            } else {
                vec![Layer::Project]
            };
        }
        if self == Self::PublicDiagnostic {
            return unknown_layers(id);
        }
        let mut out = Vec::with_capacity(2);
        for &layer in self.class() {
            match layer {
                Layer::Iteration if !id.has_run => continue,
                _ => out.push(layer),
            }
        }
        if out.is_empty() {
            out.push(Layer::Project);
        }
        out
    }
}

/// Layer rule for the CR-028 §2 Unknown row: `P`; plus `I` with a Run/iteration; plus `A` with an Attempt.
fn unknown_layers(id: EventIdentity) -> Vec<Layer> {
    let mut layers = vec![Layer::Project];
    if id.has_run || id.has_iteration {
        layers.push(Layer::Iteration);
    }
    if id.has_attempt {
        layers.push(Layer::Agent);
    }
    layers
}

/// Strip control characters (including ESC/NUL/newlines) and cap length for unrecognised adapter event names.
pub fn sanitise_event_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && *c != '\u{2028}' && *c != '\u{2029}')
        .take(128)
        .collect()
}

/// Read-side event kind for historic, future or corrupt persisted rows (CR-028 §2).
/// Never constructed in production writes (`NewEvent.kind` is [`ProducedEventKind`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EventKind {
    Produced(ProducedEventKind),
    Unknown(String),
}

impl EventKind {
    /// Decode a persisted wire kind string from SQLite or HTTP JSON.
    pub fn from_wire(wire: &str) -> Self {
        match ProducedEventKind::parse(wire) {
            Some(known) => Self::Produced(known),
            None => Self::Unknown(wire.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Produced(k) => k.as_str(),
            Self::Unknown(s) => s.as_str(),
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }

    /// Query-time layers (CR-028 §2): unknown kinds appear in `P`, plus `I` when scoped to a Run,
    /// plus `A` when scoped to an explicit Attempt.
    pub fn layers_for(&self, id: EventIdentity) -> Vec<Layer> {
        match self {
            Self::Produced(k) => k.layers_for(id),
            Self::Unknown(_) => unknown_layers(id),
        }
    }
}

#[cfg(test)]
mod tests;
