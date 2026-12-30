//! ADR-044 D2: the closed registers of the statements getRun's chain may run.
//! G2 pins this file as a template: only the variants, the `ALL` arrays and the match arms vary.
use super::StmtId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum ReadSql {
    ActiveRoles,
    /// H: getRun's watermark, the first read of its transaction (commands::max_seq).
    H,
    SnapshotRunSpec,
    SnapshotScope,
    SnapshotCandidates,
    SnapshotStanding,
    SnapshotRows,
    SnapshotClaimed,
    ScenarioChecks,
    EvidenceLinks,
    SnapshotTaskState,
    SnapshotSpecDigest,
    ResultRun,
    ResultRequirements,
    ResultAcceptedCandidates,
    ClosingRounds,
    ClosingClosed,
    ClosingAttempts,
    CandidateEvidence,
    CriteriaCandidate,
    CriteriaScope,
    CriteriaRows,
    TaskRound,
    RefusedTasks,
    ReportStatus,
    RunPriceKnown,
    RunCost,
    QuestionBlockedTasks,
    QuestionDecision,
    QuestionAskedSeq,
    QuestionClaimSeq,
    RuntimeQuestion,
    TaskRefusalQuestion,
    TaskQuestion,
    QuestionCandidateState,
    ClaimsRunState,
    ClaimsSnapshot,
    ClaimsEvents,
    PendingFirstInput,
    TeamAtRevision,
    TeamBindings,
    TeamVerdictCount,
    TeamLastVerdict,
    ResourceLagProject,
    TeamLatest,
    TeamViewBindings,
    SeriesLatest,
    ResourceLatest,
    SpecAuthors,
    SpecIdentities,
    SpecQuestions,
    RunSpecId,
    ReadinessRevision,
    RevisionRequirements,
    RevisionCriteria,
    PlanRequirements,
    PlanDependencies,
    PlanTaskIds,
    SpecReviewOpened,
    ReviewSpecDigest,
    SpecReviewRun,
    IndexedRequirements,
    IndexedCriteria,
    TraceRun,
    TraceLatestCandidate,
    TraceCandidates,
    TraceEvidence,
    TraceResults,
    TraceTasks,
    BaselineUnsettled,
    BaselineTestsAsked,
    BaselineTestEvent,
    BaselineCandidate,
    BaselineEvidence,
    RunSnapshot,
    DegradedTracking,
    RunLiveAttempts,
    ActivityLatestRoundWaited,
    ActivityLatestRunWaiting,
    ActivityBindingWindow,
    ActivityInFlight,
    ActivityLatestSessionModel,
    IssueCandidateOrder,
    IssueVetoes,
    IssueObservations,
    IssueAcceptanceRows,
    RunIssues,
    ProgressTaskRequirements,
    PreviousSpec,
    StatusBlockedTasks,
    StatusRunTimes,
    StatusBudgetRisks,
    StatusProjectRepo,
    StatusLastAcceptedCandidate,
    StatusSpecBySha,
    StatusSpecTaskRequirements,
    StatusCandidateAcRows,
    BudgetAmounts,
    BaselineUnsettledOfRun,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum RouteSql {
    Watermark,
    UiRunSpec,
    ServingGeneration,
    UiProjectBaselineAtH,
    UiEventPayloadAtH,
    UiRunBaselineUnsettledAtH,
    UiRunLastActivityAtH,
    TaskWinnerAtH,
    TaskStateAtH,
    ImmutableTaskMeta,
    ModePending,
    TaskWorkOf,
    TaskRework,
}

impl ReadSql {
    pub(in crate::persistence) const ALL: [ReadSql; 99] = [
        ReadSql::ActiveRoles,
        ReadSql::H,
        ReadSql::SnapshotRunSpec,
        ReadSql::SnapshotScope,
        ReadSql::SnapshotCandidates,
        ReadSql::SnapshotStanding,
        ReadSql::SnapshotRows,
        ReadSql::SnapshotClaimed,
        ReadSql::ScenarioChecks,
        ReadSql::EvidenceLinks,
        ReadSql::SnapshotTaskState,
        ReadSql::SnapshotSpecDigest,
        ReadSql::ResultRun,
        ReadSql::ResultRequirements,
        ReadSql::ResultAcceptedCandidates,
        ReadSql::ClosingRounds,
        ReadSql::ClosingClosed,
        ReadSql::ClosingAttempts,
        ReadSql::CandidateEvidence,
        ReadSql::CriteriaCandidate,
        ReadSql::CriteriaScope,
        ReadSql::CriteriaRows,
        ReadSql::TaskRound,
        ReadSql::RefusedTasks,
        ReadSql::ReportStatus,
        ReadSql::RunPriceKnown,
        ReadSql::RunCost,
        ReadSql::QuestionBlockedTasks,
        ReadSql::QuestionDecision,
        ReadSql::QuestionAskedSeq,
        ReadSql::QuestionClaimSeq,
        ReadSql::RuntimeQuestion,
        ReadSql::TaskRefusalQuestion,
        ReadSql::TaskQuestion,
        ReadSql::QuestionCandidateState,
        ReadSql::ClaimsRunState,
        ReadSql::ClaimsSnapshot,
        ReadSql::ClaimsEvents,
        ReadSql::PendingFirstInput,
        ReadSql::TeamAtRevision,
        ReadSql::TeamBindings,
        ReadSql::TeamVerdictCount,
        ReadSql::TeamLastVerdict,
        ReadSql::ResourceLagProject,
        ReadSql::TeamLatest,
        ReadSql::TeamViewBindings,
        ReadSql::SeriesLatest,
        ReadSql::ResourceLatest,
        ReadSql::SpecAuthors,
        ReadSql::SpecIdentities,
        ReadSql::SpecQuestions,
        ReadSql::RunSpecId,
        ReadSql::ReadinessRevision,
        ReadSql::RevisionRequirements,
        ReadSql::RevisionCriteria,
        ReadSql::PlanRequirements,
        ReadSql::PlanDependencies,
        ReadSql::PlanTaskIds,
        ReadSql::SpecReviewOpened,
        ReadSql::ReviewSpecDigest,
        ReadSql::SpecReviewRun,
        ReadSql::IndexedRequirements,
        ReadSql::IndexedCriteria,
        ReadSql::TraceRun,
        ReadSql::TraceLatestCandidate,
        ReadSql::TraceCandidates,
        ReadSql::TraceEvidence,
        ReadSql::TraceResults,
        ReadSql::TraceTasks,
        ReadSql::BaselineUnsettled,
        ReadSql::BaselineTestsAsked,
        ReadSql::BaselineTestEvent,
        ReadSql::BaselineCandidate,
        ReadSql::BaselineEvidence,
        ReadSql::RunSnapshot,
        ReadSql::DegradedTracking,
        ReadSql::RunLiveAttempts,
        ReadSql::ActivityLatestRoundWaited,
        ReadSql::ActivityLatestRunWaiting,
        ReadSql::ActivityBindingWindow,
        ReadSql::ActivityInFlight,
        ReadSql::ActivityLatestSessionModel,
        ReadSql::IssueCandidateOrder,
        ReadSql::IssueVetoes,
        ReadSql::IssueObservations,
        ReadSql::IssueAcceptanceRows,
        ReadSql::RunIssues,
        ReadSql::ProgressTaskRequirements,
        ReadSql::PreviousSpec,
        ReadSql::StatusBlockedTasks,
        ReadSql::StatusRunTimes,
        ReadSql::StatusBudgetRisks,
        ReadSql::StatusProjectRepo,
        ReadSql::StatusLastAcceptedCandidate,
        ReadSql::StatusSpecBySha,
        ReadSql::StatusSpecTaskRequirements,
        ReadSql::StatusCandidateAcRows,
        ReadSql::BudgetAmounts,
        ReadSql::BaselineUnsettledOfRun,
    ];

    pub(in crate::persistence) const fn sql(self) -> &'static str {
        match self {
            ReadSql::ActiveRoles => {
                "SELECT t.role, a.role_epoch, a.attempt_id FROM tasks t JOIN attempts a ON a.task_id=t.task_id \
             JOIN role_bindings b ON b.run_id=t.run_id AND b.role=t.role AND b.role_epoch=a.role_epoch \
             WHERE t.run_id=?1 AND t.state='RUNNING' AND a.state='RUNNING' ORDER BY t.role, a.attempt_id"
            }
            ReadSql::H => "SELECT coalesce(max(seq), 0) FROM events",
            ReadSql::SnapshotRunSpec => {
                "SELECT r.spec_id, s.revision FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1"
            }
            ReadSql::SnapshotScope => {
                "SELECT a.ac_id,a.requirement_id,q.release_class='degradable',\
         CASE WHEN json_valid(a.body) THEN json_extract(a.body,'$.test_id') END \
         FROM acceptance_criteria a \
         JOIN requirements q ON q.requirement_id=a.requirement_id AND q.spec_id=a.spec_id \
         WHERE a.spec_id=?1 ORDER BY a.ac_id"
            }
            ReadSql::SnapshotCandidates => {
                "SELECT c.candidate_id, c.state, coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id \
               AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) \
               AS frozen, c.rowid, c.spec_sha256 \
             FROM candidates c WHERE c.run_id = ?1 ORDER BY frozen DESC, c.rowid DESC"
            }
            ReadSql::SnapshotStanding => {
                "SELECT EXISTS(SELECT 1 FROM evidence WHERE candidate_id = ?1 AND outcome = 'INVALID')"
            }
            ReadSql::SnapshotRows => {
                "SELECT status, evidence_id, reason FROM acceptance_results WHERE candidate_id = ?1 AND ac_id = ?2 \
             AND spec_id = ?3 ORDER BY rowid"
            }
            ReadSql::SnapshotClaimed => {
                "SELECT EXISTS(SELECT 1 FROM independent_reports r JOIN attempts a ON a.attempt_id = r.attempt_id \
                   WHERE a.task_id = ?1 AND r.role = 'qa' AND r.state <> 'REJECTED'), \
                 (SELECT json_group_array(DISTINCT check_id) FROM evidence \
                   WHERE attempt_id IN (SELECT value FROM json_each(?2))), \
                 (SELECT json_group_array(DISTINCT ar.ac_id) FROM acceptance_results ar \
                   JOIN evidence ev ON ev.evidence_id = ar.evidence_id \
                   WHERE ar.candidate_id = ?3 AND ev.attempt_id IN (SELECT value FROM json_each(?2)))"
            }
            ReadSql::ScenarioChecks => {
                "SELECT ac_id, check_id FROM acceptance_criteria WHERE spec_id = ?1"
            }
            ReadSql::EvidenceLinks => {
                "SELECT e.evidence_id, e.candidate_id, c.state, e.outcome, a.artifact_id IS NOT NULL FROM evidence e \
             LEFT JOIN candidates c ON c.candidate_id = e.candidate_id \
             LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id \
             WHERE e.evidence_id IN (SELECT value FROM json_each(?1))"
            }
            ReadSql::SnapshotTaskState => "SELECT state FROM tasks WHERE task_id = ?1",
            ReadSql::SnapshotSpecDigest => "SELECT sha256 FROM specs WHERE spec_id=?1",
            ReadSql::ResultRun => {
                "SELECT r.state, r.blocked_reason, r.spec_id, s.revision FROM runs r \
             LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1"
            }
            ReadSql::ResultRequirements => {
                "SELECT requirement_id FROM requirements WHERE spec_id = ?1 ORDER BY requirement_id"
            }
            ReadSql::ResultAcceptedCandidates => {
                "SELECT candidate_id FROM candidates WHERE run_id = ?1 AND state = 'ACCEPTED' \
                 ORDER BY candidate_id"
            }
            ReadSql::ClosingRounds => {
                "SELECT seq, payload_json FROM events WHERE kind = ?1 AND run_id = ?2 ORDER BY seq"
            }
            ReadSql::ClosingClosed => {
                "SELECT json_extract(payload_json, '$.round_id'), json_extract(payload_json, '$.verdict') FROM events \
             WHERE kind = ?1 AND run_id = ?2"
            }
            ReadSql::ClosingAttempts => {
                "SELECT attempt_id FROM attempts WHERE task_id IN (?1, ?2) ORDER BY rowid"
            }
            ReadSql::CandidateEvidence => {
                "SELECT ev.evidence_id, ev.check_id, ev.outcome, \
     (SELECT payload_json FROM events WHERE event_id = ev.evidence_id || '/evidence') \
     FROM evidence ev WHERE ev.candidate_id = ?1 AND ev.kind = 'check' ORDER BY ev.rowid"
            }
            ReadSql::CriteriaCandidate => {
                "SELECT c.state, c.spec_sha256 = s.sha256, EXISTS(SELECT 1 FROM evidence e \
               WHERE e.candidate_id = c.candidate_id AND e.outcome = 'INVALID') \
             FROM candidates c JOIN specs s ON s.spec_id = ?2 WHERE c.candidate_id = ?3 AND c.run_id = ?1"
            }
            ReadSql::CriteriaScope => {
                "SELECT q.requirement_id, q.release_class = 'degradable', a.ac_id, a.check_id FROM requirements q \
             JOIN acceptance_criteria a ON a.requirement_id = q.requirement_id AND a.spec_id = q.spec_id \
             WHERE q.spec_id = ?1 ORDER BY q.requirement_id, a.ac_id"
            }
            ReadSql::CriteriaRows => {
                "SELECT x.status, e.candidate_id = x.candidate_id AND e.check_id = ?4 AND e.outcome = x.status \
             FROM acceptance_results x LEFT JOIN evidence e ON e.evidence_id = x.evidence_id \
             WHERE x.ac_id = ?1 AND x.spec_id = ?2 AND x.candidate_id = ?3"
            }
            ReadSql::TaskRound => {
                "SELECT json_extract(payload_json, '$.round_id'), \
         coalesce(json_extract(payload_json, '$.chain_root'), json_extract(payload_json, '$.round_id')) \
         FROM events WHERE kind = ?1 AND run_id = ?2 \
         AND ?3 IN (json_extract(payload_json, '$.tasks.qa'), json_extract(payload_json, '$.tasks.reviewer'))"
            }
            ReadSql::RefusedTasks => {
                "SELECT DISTINCT json_extract(n.payload_json, '$.task_id') FROM events n WHERE n.kind = 'need_decision' \
             AND n.run_id = ?1 AND json_extract(n.payload_json, '$.reason') IN \
               ('local_repairs_exhausted', 'protocol_repairs_exhausted', 'reverify_exhausted') \
             AND n.seq > coalesce((SELECT max(c.seq) FROM events c WHERE c.kind = 'repair.refusal_cleared' \
               AND c.run_id = ?1 AND json_extract(c.payload_json, '$.task_id') = json_extract(n.payload_json, '$.task_id')), 0)"
            }
            ReadSql::ReportStatus => {
                "SELECT r.status, (SELECT json_extract(e.payload_json, '$.findings') FROM events e \
                       WHERE e.run_id = r.run_id AND e.kind = 'verification.report' \
                       AND json_extract(e.payload_json, '$.attempt_id') = r.attempt_id \
                       ORDER BY e.seq DESC LIMIT 1) \
                     FROM independent_reports r WHERE r.attempt_id = ?1 AND r.role = ?2 AND r.state = 'CURRENT' \
                     ORDER BY r.rowid DESC LIMIT 1"
            }
            ReadSql::RunPriceKnown => {
                "SELECT price_known FROM budgets WHERE scope_kind = 'run' AND scope_id = ?1 AND kind = 'usd'"
            }
            ReadSql::RunCost => {
                "SELECT count(*) FILTER (WHERE a.cost_usd IS NULL), COALESCE(sum(a.cost_usd), 0) FROM attempts a \
             JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1"
            }
            ReadSql::QuestionBlockedTasks => {
                "SELECT task_id FROM tasks WHERE run_id = ?1 AND state = 'BLOCKED' \
                 AND blocked_reason = 'NEED_DECISION' ORDER BY created_seq, task_id"
            }
            ReadSql::QuestionDecision => {
                "SELECT payload_json, state FROM decisions WHERE decision_id = ?1 AND run_id = ?2"
            }
            ReadSql::QuestionAskedSeq => {
                "SELECT min(seq) FROM events WHERE run_id = ?1 AND kind = ?2 \
             AND json_extract(payload_json, '$.question_id') = ?3"
            }
            ReadSql::QuestionClaimSeq => {
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = ?1 AND kind = 'run.blocker_claimed' \
         AND json_extract(payload_json, '$.source') = ?2"
            }
            ReadSql::RuntimeQuestion => {
                "SELECT seq, event_id, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 \
             AND json_extract(payload_json, '$.reason') = ?3 ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::TaskRefusalQuestion => {
                "SELECT seq, event_id, payload_json FROM events n WHERE run_id = ?1 AND kind = 'need_decision' \
             AND json_extract(payload_json, '$.task_id') = ?2 AND json_extract(payload_json, '$.reason') IN \
             ('local_repairs_exhausted', 'protocol_repairs_exhausted', 'reverify_exhausted') \
             AND seq > coalesce((SELECT max(c.seq) FROM events c WHERE c.kind = 'repair.refusal_cleared' \
             AND c.run_id = ?1 AND json_extract(c.payload_json, '$.task_id') = ?2), 0) ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::TaskQuestion => {
                "SELECT seq, event_id, payload_json FROM events n WHERE run_id = ?1 AND kind = 'need_decision' \
             AND json_extract(payload_json, '$.task_id') = ?2 AND json_extract(payload_json, '$.reason') <> 'repair_refused' \
             ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::QuestionCandidateState => {
                "SELECT state FROM candidates WHERE candidate_id = ?1"
            }
            ReadSql::ClaimsRunState => "SELECT blocked_reasons_json FROM runs WHERE run_id = ?1",
            ReadSql::ClaimsSnapshot => {
                "SELECT seq, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::ClaimsEvents => {
                "SELECT kind, payload_json FROM events WHERE run_id = ?1 AND kind IN (?2, ?3) ORDER BY seq"
            }
            ReadSql::PendingFirstInput => {
                "SELECT EXISTS(SELECT 1 FROM outbox WHERE message_id = ?1 AND state <> 'ACKED')"
            }
            ReadSql::TeamAtRevision => {
                "SELECT config_json FROM team_revisions WHERE project_id = ?1 AND revision = ?2"
            }
            ReadSql::TeamBindings => {
                "SELECT role, agent, model, role_epoch, config_revision, session_id \
             FROM role_bindings WHERE run_id = ?1 AND (?2 IS NULL OR role = ?2)"
            }
            ReadSql::TeamVerdictCount => {
                "SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) \
             AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3"
            }
            ReadSql::TeamLastVerdict => {
                "SELECT kind, json_extract(payload_json, '$.reason'), json_extract(payload_json, '$.detail') \
             FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) AND json_extract(payload_json, '$.role') = ?2 \
             AND json_extract(payload_json, '$.config_revision') = ?3 ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::ResourceLagProject => "SELECT project_id FROM runs WHERE run_id = ?1",
            ReadSql::TeamLatest => {
                "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' \
             ORDER BY revision DESC LIMIT 1"
            }
            ReadSql::TeamViewBindings => {
                "SELECT role, agent, model, role_epoch, config_revision, session_id, state, blocked_reason, missing_json \
             FROM role_bindings WHERE run_id = ?1"
            }
            ReadSql::SeriesLatest => {
                "SELECT kind, payload_json FROM events WHERE event_id >= ?1 AND event_id < ?2 \
             AND length(event_id) > ?3 AND substr(event_id, ?3 + 1) NOT GLOB '*[^0-9]*' ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::ResourceLatest => {
                "SELECT payload_json FROM events WHERE run_id = ?1 AND kind = 'resource.pinned' AND json_extract(payload_json, '$.role') = ?2 AND (?3 IS NULL OR json_extract(payload_json, '$.resource_bundle_version') = ?3) ORDER BY seq DESC LIMIT 1"
            }
            ReadSql::SpecAuthors => {
                "WITH roles(run_id, role) AS (\
               SELECT ?1, 'commander' \
               UNION SELECT t.run_id, t.role FROM tasks t WHERE t.task_id IN (\
                 SELECT json_extract(payload_json, '$.task_id') FROM events INDEXED BY events_kind_seq WHERE project_id = ?2 \
                   AND kind IN ('spec.draft_completed','spec.drafting') AND json_extract(payload_json, '$.spec_sha256') = ?3)) \
             SELECT b.session_id FROM role_bindings b JOIN roles r ON r.run_id = b.run_id AND r.role = b.role \
               WHERE b.session_id IS NOT NULL \
             UNION SELECT a.session_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
               JOIN roles r ON r.run_id = t.run_id AND r.role = t.role WHERE a.session_id IS NOT NULL \
             UNION SELECT s.session_id FROM events e JOIN sessions s \
               ON s.session_id = json_extract(e.payload_json, '$.session_id') \
               JOIN roles r ON r.run_id = e.run_id AND r.role = s.role WHERE e.kind = 'session.native'"
            }
            ReadSql::SpecIdentities => {
                "SELECT s.agent, s.native_id FROM sessions s WHERE s.session_id = ?1 AND s.native_id IS NOT NULL \
             UNION SELECT s.agent, json_extract(e.payload_json, '$.native_id') FROM events e JOIN sessions s \
               ON s.session_id = json_extract(e.payload_json, '$.session_id') \
               WHERE s.session_id = ?1 AND e.kind = 'session.native' \
                 AND json_extract(e.payload_json, '$.native_id') IS NOT NULL"
            }
            ReadSql::SpecQuestions => {
                "SELECT payload_json FROM events WHERE event_id = ?1 AND kind = ?2"
            }
            ReadSql::RunSpecId => "SELECT spec_id FROM runs WHERE run_id = ?1",
            ReadSql::ReadinessRevision => "SELECT revision, sha256 FROM specs WHERE spec_id = ?1",
            ReadSql::RevisionRequirements => {
                "SELECT requirement_id, release_class FROM requirements WHERE spec_id = ?1 ORDER BY requirement_id"
            }
            ReadSql::RevisionCriteria => {
                "SELECT ac_id, body, check_id FROM acceptance_criteria WHERE spec_id = ?1 AND requirement_id = ?2 \
             ORDER BY ac_id"
            }
            ReadSql::PlanRequirements => {
                "SELECT requirement_id FROM task_requirements WHERE task_id = ?1 AND spec_id = ?2 ORDER BY requirement_id"
            }
            ReadSql::PlanDependencies => {
                "SELECT depends_on FROM task_dependencies WHERE task_id = ?1 ORDER BY depends_on"
            }
            ReadSql::PlanTaskIds => {
                "SELECT DISTINCT json_extract(j.value, '$.task_id') FROM events e, \
             json_each(json_extract(e.payload_json, '$.tasks')) j \
             WHERE e.run_id = ?1 AND e.kind = 'plan.imported' \
             AND json_extract(j.value, '$.task_id') IN (SELECT task_id FROM tasks WHERE run_id = ?1)"
            }
            ReadSql::SpecReviewOpened => {
                "SELECT project_id, payload_json FROM events WHERE kind = ?1 \
             AND json_extract(payload_json, '$.spec_id') = ?2 \
             ORDER BY json_extract(payload_json, '$.state') = 'CURRENT' DESC, seq DESC LIMIT 1"
            }
            ReadSql::ReviewSpecDigest => "SELECT sha256 FROM specs WHERE spec_id = ?1",
            ReadSql::SpecReviewRun => {
                "SELECT json_extract(payload_json, '$.run_id') FROM events WHERE event_id = ?1 AND kind = ?2"
            }
            ReadSql::IndexedRequirements => {
                "SELECT requirement_id,title,release_class FROM requirements WHERE spec_id=?1 ORDER BY requirement_id"
            }
            ReadSql::IndexedCriteria => {
                "SELECT ac_id,body,check_id FROM acceptance_criteria WHERE spec_id=?1 AND requirement_id=?2 ORDER BY ac_id"
            }
            ReadSql::TraceRun => {
                "SELECT r.spec_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id \
             WHERE r.run_id = ?1"
            }
            ReadSql::TraceLatestCandidate => {
                "SELECT c.candidate_id, c.spec_sha256, coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id \
               AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) \
               AS frozen FROM candidates c WHERE c.run_id = ?1 ORDER BY frozen DESC, c.rowid DESC LIMIT 1"
            }
            ReadSql::TraceCandidates => {
                "SELECT candidate_id, state FROM candidates WHERE run_id = ?1 ORDER BY rowid"
            }
            ReadSql::TraceEvidence => {
                "SELECT e.evidence_id, e.candidate_id, e.check_id, e.outcome FROM evidence e \
             LEFT JOIN candidates c ON c.candidate_id = e.candidate_id \
             LEFT JOIN attempts p ON p.attempt_id = e.attempt_id LEFT JOIN tasks t ON t.task_id = p.task_id \
             WHERE c.run_id = ?1 OR (c.candidate_id IS NULL AND t.run_id = ?1) ORDER BY e.rowid"
            }
            ReadSql::TraceResults => {
                "SELECT a.ac_id, s.revision, a.candidate_id, a.evidence_id, a.status FROM acceptance_results a \
             JOIN specs s ON s.spec_id = a.spec_id LEFT JOIN candidates c ON c.candidate_id = a.candidate_id \
             LEFT JOIN evidence e ON e.evidence_id = a.evidence_id LEFT JOIN attempts p ON p.attempt_id = e.attempt_id \
             LEFT JOIN tasks t ON t.task_id = p.task_id \
             WHERE c.run_id = ?1 OR (c.candidate_id IS NULL AND t.run_id = ?1) ORDER BY a.rowid"
            }
            ReadSql::TraceTasks => {
                "SELECT t.task_id, (SELECT json_group_array(requirement_id) FROM (SELECT DISTINCT requirement_id \
           FROM task_requirements q WHERE q.task_id = t.task_id ORDER BY requirement_id)) \
         FROM tasks t WHERE t.run_id = ?1 ORDER BY t.created_seq, t.task_id"
            }
            ReadSql::BaselineUnsettled => {
                "SELECT e.run_id, e.event_id, json_extract(e.payload_json, '$.pid'), \
           json_extract(e.payload_json, '$.boot_id'), json_extract(e.payload_json, '$.process_start_id'), \
           json_extract(e.payload_json, '$.log') FROM events e \
         WHERE e.kind = ?1 AND (?2 IS NULL OR e.project_id = ?2) AND (?3 IS NULL OR e.run_id = ?3) \
           AND NOT EXISTS (SELECT 1 FROM events x WHERE x.kind = ?4 AND x.run_id = e.run_id \
             AND json_extract(x.payload_json, '$.process') = e.event_id) ORDER BY e.seq"
            }
            ReadSql::BaselineTestsAsked => {
                "SELECT EXISTS (SELECT 1 FROM events WHERE run_id = ?1 AND (event_id = ?2 OR (kind = 'question.answered' \
           AND json_extract(payload_json, '$.question_id') = ?2)))"
            }
            ReadSql::BaselineTestEvent => "SELECT payload_json FROM events WHERE event_id = ?1",
            ReadSql::BaselineCandidate => {
                "SELECT c.candidate_id FROM candidates c WHERE c.run_id = ?1 ORDER BY coalesce((SELECT max(e.seq) \
               FROM events e WHERE e.run_id = c.run_id AND e.kind = 'candidate.frozen' \
               AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) DESC, c.rowid DESC LIMIT 1"
            }
            ReadSql::BaselineEvidence => {
                "SELECT a.path FROM evidence e JOIN artifacts a ON a.artifact_id = e.artifact_id \
             WHERE e.candidate_id = ?1 ORDER BY e.rowid"
            }
            ReadSql::RunSnapshot => {
                "SELECT run_id, project_id, state, mode, revision, resume_state, blocked_reason FROM runs \
                 WHERE run_id = ?1"
            }
            ReadSql::DegradedTracking => {
                "SELECT json_extract(payload_json, '$.attempt_id'), coalesce(json_extract(payload_json, '$.reason'), '') \
             FROM events WHERE run_id = ?1 AND kind = 'attempt.tracking' \
             AND json_extract(payload_json, '$.tracking') = 'proc' ORDER BY seq"
            }
            ReadSql::RunLiveAttempts => {
                "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 \
             AND a.state IN ('PREPARED', 'STARTING', 'RUNNING') ORDER BY a.attempt_id"
            }
            ReadSql::ActivityLatestRoundWaited => {
                "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'schedule.round' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waited') JOIN tasks t ON t.task_id = json_each.value"
            }
            ReadSql::ActivityLatestRunWaiting => {
                "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'run.waiting' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waiting') JOIN tasks t ON t.task_id = json_each.value"
            }
            ReadSql::ActivityBindingWindow => {
                "SELECT w.seq, e.kind, e.payload_json, e.created_at FROM (SELECT i.seq FROM ui_event_index i INDEXED BY ui_events_binding_seq WHERE i.generation = ?1 AND i.run_id = ?4 AND i.role = ?2 AND i.role_epoch = ?5 AND i.seq <= ?3 ORDER BY i.seq DESC LIMIT 256) w JOIN events e ON e.seq = w.seq ORDER BY w.seq"
            }
            ReadSql::ActivityInFlight => {
                "SELECT t.role, a.role_epoch, a.state, a.pid, a.resolved_model, a.attempt_id FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE t.run_id = ?1 AND t.state IN ('LEASED', 'RUNNING') AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
            }
            ReadSql::ActivityLatestSessionModel => {
                "WITH matched AS MATERIALIZED (SELECT w.role_epoch, w.resolved_model, w.attempt_id FROM (SELECT role_epoch, resolved_model, attempt_id FROM attempts WHERE session_id = ?4 ORDER BY rowid DESC LIMIT 1) w JOIN attempt_bindings s ON s.attempt_id=w.attempt_id WHERE s.run_id=?1 AND s.role=?2 AND w.role_epoch = ?3) SELECT * FROM matched UNION ALL SELECT * FROM (SELECT a.role_epoch, a.resolved_model, a.attempt_id FROM attempt_bindings b JOIN attempts a ON a.attempt_id=b.attempt_id WHERE b.run_id=?1 AND b.role=?2 AND b.role_epoch=?3 ORDER BY b.seq DESC LIMIT 1) fallback WHERE NOT EXISTS (SELECT 1 FROM matched)"
            }
            ReadSql::IssueCandidateOrder => {
                "SELECT json_extract(payload_json, '$.candidate_id'), min(seq) FROM events \
             WHERE run_id = ?1 AND kind = 'candidate.frozen' GROUP BY 1"
            }
            ReadSql::IssueVetoes => {
                "SELECT DISTINCT ev.candidate_id FROM evidence ev JOIN candidates c ON c.candidate_id = ev.candidate_id \
             WHERE c.run_id = ?1 AND ev.outcome = 'INVALID'"
            }
            ReadSql::IssueObservations => {
                "SELECT event_id, kind, payload_json FROM events WHERE run_id = ?1 AND (kind = ?2 OR (kind = 'issue.opened' \
             AND json_extract(payload_json, '$.source') = 'change_request')) ORDER BY seq"
            }
            ReadSql::IssueAcceptanceRows => {
                "SELECT ar.ac_id, ar.candidate_id, ar.status, ar.reason, \
                 coalesce(s.sha256 = c.spec_sha256, 0), \
                 coalesce((SELECT r.release_class FROM acceptance_criteria a JOIN requirements r \
                   ON r.requirement_id = a.requirement_id AND r.spec_id = a.spec_id \
                   WHERE a.ac_id = ar.ac_id AND a.spec_id = ar.spec_id), '') = 'degradable', \
                 (SELECT payload_json FROM events WHERE event_id = ar.evidence_id || '/evidence') \
                 FROM acceptance_results ar JOIN candidates c ON c.candidate_id = ar.candidate_id \
                 LEFT JOIN specs s ON s.spec_id = ar.spec_id WHERE c.run_id = ?1 ORDER BY ar.rowid"
            }
            ReadSql::RunIssues => {
                "SELECT i.issue_id, coalesce(i.candidate_id, ''), i.fingerprint, i.state, \
             (SELECT e.payload_json FROM events e WHERE e.run_id = i.run_id AND e.kind = 'issue.opened' \
               AND json_extract(e.payload_json, '$.issue_id') = i.issue_id ORDER BY e.seq LIMIT 1) \
             FROM issues i WHERE i.run_id = ?1 ORDER BY i.issue_id"
            }
            ReadSql::ProgressTaskRequirements => {
                "SELECT DISTINCT q.requirement_id FROM task_requirements q JOIN tasks t ON t.task_id = q.task_id WHERE t.run_id = ?1"
            }
            ReadSql::PreviousSpec => {
                "SELECT spec_id FROM specs WHERE project_id = ?1 AND revision < ?2 ORDER BY revision DESC LIMIT 1"
            }
            ReadSql::StatusBlockedTasks => {
                "SELECT count(*) FROM tasks WHERE run_id = ?1 AND state = 'BLOCKED'"
            }
            ReadSql::StatusRunTimes => "SELECT created_at, deadline_at FROM runs WHERE run_id = ?1",
            ReadSql::StatusBudgetRisks => {
                "SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'budget.risk' AND seq <= ?2 ORDER BY seq DESC LIMIT 8"
            }
            ReadSql::StatusProjectRepo => "SELECT repo_path FROM projects WHERE project_id = ?1",
            ReadSql::StatusLastAcceptedCandidate => {
                "SELECT c.candidate_id, c.spec_sha256 FROM events e JOIN candidates c ON c.candidate_id = json_extract(e.payload_json, '$.candidate_id') AND c.run_id = e.run_id WHERE e.run_id = ?1 AND e.kind = 'candidate.accepted' AND e.seq <= ?2 ORDER BY e.seq DESC LIMIT 1"
            }
            ReadSql::StatusSpecBySha => {
                "SELECT spec_id, revision FROM specs WHERE project_id = ?1 AND sha256 = ?2 ORDER BY revision DESC LIMIT 1"
            }
            ReadSql::StatusSpecTaskRequirements => {
                "SELECT DISTINCT q.requirement_id FROM task_requirements q JOIN tasks t ON t.task_id = q.task_id WHERE t.run_id = ?1 AND q.spec_id = ?2"
            }
            ReadSql::StatusCandidateAcRows => {
                "SELECT ar.ac_id, ar.status, e.candidate_id = ar.candidate_id AND e.outcome = ar.status AND a.artifact_id IS NOT NULL FROM acceptance_results ar LEFT JOIN evidence e ON e.evidence_id = ar.evidence_id LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE ar.candidate_id = ?1 AND ar.spec_id = ?2 ORDER BY ar.rowid"
            }
            ReadSql::BudgetAmounts => {
                "SELECT kind,limit_value,used_value,reserved_value,price_known FROM budgets WHERE scope_kind=?1 AND scope_id=?2 ORDER BY kind"
            }
            ReadSql::BaselineUnsettledOfRun => {
                "SELECT e.run_id, e.event_id, json_extract(e.payload_json, '$.pid'), \
           json_extract(e.payload_json, '$.boot_id'), json_extract(e.payload_json, '$.process_start_id'), \
           json_extract(e.payload_json, '$.log') FROM events e \
         WHERE e.run_id = ?1 AND e.kind = ?2 \
           AND NOT EXISTS (SELECT 1 FROM events x WHERE x.kind = ?3 AND x.run_id = e.run_id \
             AND json_extract(x.payload_json, '$.process') = e.event_id) ORDER BY e.seq"
            }
        }
    }
}

impl RouteSql {
    pub(in crate::persistence) const ALL: [RouteSql; 13] = [
        RouteSql::Watermark,
        RouteSql::UiRunSpec,
        RouteSql::ServingGeneration,
        RouteSql::UiProjectBaselineAtH,
        RouteSql::UiEventPayloadAtH,
        RouteSql::UiRunBaselineUnsettledAtH,
        RouteSql::UiRunLastActivityAtH,
        RouteSql::TaskWinnerAtH,
        RouteSql::TaskStateAtH,
        RouteSql::ImmutableTaskMeta,
        RouteSql::ModePending,
        RouteSql::TaskWorkOf,
        RouteSql::TaskRework,
    ];

    pub(in crate::persistence) const fn id(self) -> StmtId {
        match self {
            RouteSql::Watermark => StmtId::Watermark,
            RouteSql::UiRunSpec => StmtId::UiRunSpec,
            RouteSql::ServingGeneration => StmtId::ServingGeneration,
            RouteSql::UiProjectBaselineAtH => StmtId::UiProjectBaselineAtH,
            RouteSql::UiEventPayloadAtH => StmtId::UiEventPayloadAtH,
            RouteSql::UiRunBaselineUnsettledAtH => StmtId::UiRunBaselineUnsettledAtH,
            RouteSql::UiRunLastActivityAtH => StmtId::UiRunLastActivityAtH,
            RouteSql::TaskWinnerAtH => StmtId::TaskWinnerAtH,
            RouteSql::TaskStateAtH => StmtId::TaskStateAtH,
            RouteSql::ImmutableTaskMeta => StmtId::ImmutableTaskMeta,
            RouteSql::ModePending => StmtId::ModePending,
            RouteSql::TaskWorkOf => StmtId::TaskWorkOf,
            RouteSql::TaskRework => StmtId::TaskRework,
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < ReadSql::ALL.len() {
        assert!(
            ReadSql::ALL[i] as usize == i,
            "ReadSql::ALL is not the declaration order"
        );
        i += 1;
    }
    let mut j = 0;
    while j < RouteSql::ALL.len() {
        assert!(
            RouteSql::ALL[j] as usize == j,
            "RouteSql::ALL is not the declaration order"
        );
        j += 1;
    }
};
