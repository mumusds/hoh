//! ADR-044 D2: the closed registers of the statements getRun's chain may run.
//! G2 pins this file as a template: only the variants, the `ALL` arrays and the match arms vary.
use super::StmtId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum ReadSql {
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
    TaskWorkOf,
    TaskRework,
}

impl ReadSql {
    pub(in crate::persistence) const ALL: [ReadSql; 26] = [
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
    ];

    pub(in crate::persistence) const fn sql(self) -> &'static str {
        match self {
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
        }
    }
}

impl RouteSql {
    pub(in crate::persistence) const ALL: [RouteSql; 12] = [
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
