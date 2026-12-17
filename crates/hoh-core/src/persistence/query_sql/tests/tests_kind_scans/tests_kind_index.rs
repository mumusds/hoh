//! S2CP-07 Slice B (CR-067; S2CPROBE-02): the plans of the reads of `events` with migration 8's `events_kind_seq`, on
//! the product's SQLite with the query planner stability guarantee off and on. The guard of CR-067 decision 2: a plan
//! stays or gets better. Component tests of AC-064-02's cause: plans only, never wall time; they are not TEST-064-02.
use super::super::super::REGISTER;
use super::*;

/// The contract's migration 8, to see the planner's choice with the index beside a product's statement whatever the
/// product's migrations are.
const KIND_INDEX: &str =
    include_str!("../../../../../../../contracts/sql/008_events_kind_index.sql");
const NO_KIND_INDEX: &str = "no such index: events_kind_seq";

/// An empty store at the product's schema `version`.
pub(super) fn product_schema(version: usize) -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    let migrations = MIGRATIONS
        .get(..version)
        .ok_or_else(|| format!("the product has no migration {version}"))?;
    assert_eq!(migrate(&conn, migrations)?, i64::try_from(version)?);
    Ok(conn)
}

/// The plan of `sql` with the query planner stability guarantee as `qpsg`: the lines that read a table or an index and
/// the sorts, in order. The lines left out only number subqueries and join their results.
pub(super) fn reads(conn: &Connection, qpsg: bool, sql: &str) -> R<Vec<String>> {
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
        qpsg,
    )?;
    Ok(plan(conn, sql)?
        .into_iter()
        .filter(|line| {
            ["SEARCH ", "SCAN ", "USE TEMP B-TREE "]
                .iter()
                .any(|node| line.starts_with(node))
        })
        .collect())
}

/// The registered inline statement of that name; its absence is the caller's failure, not a compile error.
fn registered(name: &str) -> Option<&'static str> {
    REGISTER
        .iter()
        .find(|path| format!("{:?}", path.id) == name)
        .map(|path| path.sql.as_str())
}

/// The closed list: every variant of `ReadSql::ALL` in its order, with what its plan reads at the product's schema. A new
/// variant, or a plan that changes, is a change of this list to be judged: a read of `events` that leaves its index or
/// grows with another key is a regression (CR-067 decision 2).
const PLANS: &[(&str, &[&str])] = &[
    (
        "ActiveRoles",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=? AND state=?)",
            "SEARCH b USING INDEX sqlite_autoindex_role_bindings_1 (run_id=? AND role=?)",
            "SEARCH a USING INDEX attempts_task (task_id=? AND state=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    ("H", &["SEARCH events"]),
    (
        "SnapshotRunSpec",
        &[
            "SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?) LEFT-JOIN",
        ],
    ),
    (
        "SnapshotScope",
        &[
            "SCAN a USING INDEX sqlite_autoindex_acceptance_criteria_1",
            "SEARCH q USING INDEX sqlite_autoindex_requirements_1 (requirement_id=? AND spec_id=?)",
        ],
    ),
    (
        "SnapshotCandidates",
        &[
            "SEARCH c USING INDEX candidates_run (run_id=?)",
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "SnapshotStanding",
        &[
            "SCAN CONSTANT ROW",
            "SEARCH evidence USING COVERING INDEX evidence_candidate_outcome (candidate_id=? AND outcome=?)",
        ],
    ),
    (
        "SnapshotRows",
        &[
            "SEARCH acceptance_results USING INDEX sqlite_autoindex_acceptance_results_1 (ac_id=? AND spec_id=? AND candidate_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "SnapshotClaimed",
        &[
            "SCAN CONSTANT ROW",
            "SEARCH a USING COVERING INDEX sqlite_autoindex_attempts_2 (task_id=?)",
            "SEARCH r USING INDEX independent_reports_attempt (attempt_id=?)",
            "USE TEMP B-TREE FOR json_group_array(DISTINCT)",
            "SEARCH evidence USING INDEX evidence_attempt (attempt_id=?)",
            "SCAN json_each VIRTUAL TABLE INDEX 1:",
            "USE TEMP B-TREE FOR json_group_array(DISTINCT)",
            "SEARCH ar USING INDEX acceptance_results_candidate (candidate_id=?)",
            "SEARCH ev USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?)",
            "SCAN json_each VIRTUAL TABLE INDEX 1:",
        ],
    ),
    ("ScenarioChecks", &["SCAN acceptance_criteria"]),
    (
        "EvidenceLinks",
        &[
            "SEARCH e USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?)",
            "SCAN json_each VIRTUAL TABLE INDEX 1:",
            "SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?) LEFT-JOIN",
            "SEARCH a USING COVERING INDEX sqlite_autoindex_artifacts_1 (artifact_id=?) LEFT-JOIN",
        ],
    ),
    (
        "SnapshotTaskState",
        &["SEARCH tasks USING INDEX sqlite_autoindex_tasks_1 (task_id=?)"],
    ),
    (
        "SnapshotSpecDigest",
        &["SEARCH specs USING INDEX sqlite_autoindex_specs_1 (spec_id=?)"],
    ),
    (
        "ResultRun",
        &[
            "SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?) LEFT-JOIN",
        ],
    ),
    (
        "ResultRequirements",
        &["SCAN requirements USING COVERING INDEX sqlite_autoindex_requirements_1"],
    ),
    (
        "ResultAcceptedCandidates",
        &[
            "SEARCH candidates USING INDEX candidates_run (run_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ClosingRounds",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "ClosingClosed",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "ClosingAttempts",
        &[
            "SEARCH attempts USING COVERING INDEX sqlite_autoindex_attempts_2 (task_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "CandidateEvidence",
        &[
            "SEARCH ev USING INDEX evidence_candidate_outcome (candidate_id=?)",
            "SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "CriteriaCandidate",
        &[
            "SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)",
            "SEARCH e USING COVERING INDEX evidence_candidate_outcome (candidate_id=? AND outcome=?)",
        ],
    ),
    (
        "CriteriaScope",
        &[
            "SCAN a",
            "SEARCH q USING INDEX sqlite_autoindex_requirements_1 (requirement_id=? AND spec_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "CriteriaRows",
        &[
            "SEARCH x USING INDEX sqlite_autoindex_acceptance_results_1 (ac_id=? AND spec_id=? AND candidate_id=?)",
            "SEARCH e USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?) LEFT-JOIN",
        ],
    ),
    (
        "TaskRound",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "RefusedTasks",
        &[
            "SEARCH n USING INDEX events_run_kind (run_id=? AND kind=?)",
            "SEARCH c USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    (
        "ReportStatus",
        &[
            "SEARCH r USING INDEX independent_reports_attempt (attempt_id=?)",
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
        ],
    ),
    (
        "RunPriceKnown",
        &[
            "SEARCH budgets USING INDEX sqlite_autoindex_budgets_1 (scope_kind=? AND scope_id=? AND kind=?)",
        ],
    ),
    (
        "RunCost",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=?)",
            "SEARCH a USING INDEX attempts_task (task_id=?)",
        ],
    ),
    (
        "QuestionBlockedTasks",
        &[
            "SEARCH tasks USING INDEX tasks_run_state (run_id=? AND state=?)",
            "USE TEMP B-TREE FOR LAST TERM OF ORDER BY",
        ],
    ),
    (
        "QuestionDecision",
        &["SEARCH decisions USING INDEX sqlite_autoindex_decisions_1 (decision_id=?)"],
    ),
    (
        "QuestionAskedSeq",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "QuestionClaimSeq",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "RuntimeQuestion",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "TaskRefusalQuestion",
        &[
            "SEARCH n USING INDEX events_run_kind (run_id=? AND kind=? AND seq>?)",
            "SEARCH c USING INDEX events_run_kind (run_id=? AND kind=?)",
        ],
    ),
    (
        "TaskQuestion",
        &["SEARCH n USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "QuestionCandidateState",
        &["SEARCH candidates USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?)"],
    ),
    (
        "ClaimsRunState",
        &["SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)"],
    ),
    (
        "ClaimsSnapshot",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "ClaimsEvents",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "PendingFirstInput",
        &[
            "SCAN CONSTANT ROW",
            "SEARCH outbox USING INDEX sqlite_autoindex_outbox_1 (message_id=?)",
        ],
    ),
    (
        "TeamAtRevision",
        &[
            "SEARCH team_revisions USING INDEX sqlite_autoindex_team_revisions_1 (project_id=? AND revision=?)",
        ],
    ),
    (
        "TeamBindings",
        &["SEARCH role_bindings USING INDEX sqlite_autoindex_role_bindings_1 (run_id=?)"],
    ),
    (
        "TeamVerdictCount",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "TeamLastVerdict",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ResourceLagProject",
        &["SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)"],
    ),
    (
        "TeamLatest",
        &["SEARCH team_revisions USING INDEX sqlite_autoindex_team_revisions_1 (project_id=?)"],
    ),
    (
        "TeamViewBindings",
        &["SEARCH role_bindings USING INDEX sqlite_autoindex_role_bindings_1 (run_id=?)"],
    ),
    (
        "SeriesLatest",
        &[
            "SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id>? AND event_id<?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ResourceLatest",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "SpecAuthors",
        &[
            "SCAN CONSTANT ROW",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
            "SEARCH events USING INDEX events_kind_seq (kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
            "SCAN r",
            "SEARCH b USING INDEX sqlite_autoindex_role_bindings_1 (run_id=? AND role=?)",
            "USE TEMP B-TREE FOR ORDER BY",
            "SEARCH a USING INDEX attempts_session (session_id>?)",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
            "SEARCH r USING AUTOMATIC COVERING INDEX (run_id=? AND role=?)",
            "SEARCH e USING INDEX events_kind_seq (kind=?)",
            "SEARCH s USING INDEX sqlite_autoindex_sessions_1 (session_id=?)",
            "SEARCH r USING AUTOMATIC COVERING INDEX (run_id=? AND role=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "SpecIdentities",
        &[
            "SEARCH s USING INDEX sqlite_autoindex_sessions_1 (session_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_sessions_1 (session_id=?)",
            "SEARCH e USING INDEX events_kind_seq (kind=?)",
            "USE TEMP B-TREE FOR LAST TERM OF ORDER BY",
        ],
    ),
    (
        "SpecQuestions",
        &["SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)"],
    ),
    (
        "RunSpecId",
        &["SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)"],
    ),
    (
        "ReadinessRevision",
        &["SEARCH specs USING INDEX sqlite_autoindex_specs_1 (spec_id=?)"],
    ),
    (
        "RevisionRequirements",
        &["SCAN requirements USING INDEX sqlite_autoindex_requirements_1"],
    ),
    (
        "RevisionCriteria",
        &["SCAN acceptance_criteria USING INDEX sqlite_autoindex_acceptance_criteria_1"],
    ),
    (
        "PlanRequirements",
        &[
            "SEARCH task_requirements USING COVERING INDEX sqlite_autoindex_task_requirements_1 (task_id=?)",
        ],
    ),
    (
        "PlanDependencies",
        &[
            "SEARCH task_dependencies USING COVERING INDEX sqlite_autoindex_task_dependencies_1 (task_id=?)",
        ],
    ),
    (
        "PlanTaskIds",
        &[
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "SCAN j VIRTUAL TABLE INDEX 1:",
            "SEARCH tasks USING INDEX tasks_run_state (run_id=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    (
        "SpecReviewOpened",
        &[
            "SEARCH events USING INDEX events_kind_seq (kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ReviewSpecDigest",
        &["SEARCH specs USING INDEX sqlite_autoindex_specs_1 (spec_id=?)"],
    ),
    (
        "SpecReviewRun",
        &["SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)"],
    ),
    (
        "IndexedRequirements",
        &["SCAN requirements USING INDEX sqlite_autoindex_requirements_1"],
    ),
    (
        "IndexedCriteria",
        &["SCAN acceptance_criteria USING INDEX sqlite_autoindex_acceptance_criteria_1"],
    ),
    (
        "TraceRun",
        &[
            "SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?) LEFT-JOIN",
        ],
    ),
    (
        "TraceLatestCandidate",
        &[
            "SEARCH c USING INDEX candidates_run (run_id=?)",
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "TraceCandidates",
        &[
            "SEARCH candidates USING INDEX candidates_run (run_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "TraceEvidence",
        &[
            "SCAN e",
            "SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?) LEFT-JOIN",
            "SEARCH p USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?) LEFT-JOIN",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?) LEFT-JOIN",
        ],
    ),
    (
        "TraceResults",
        &[
            "SCAN a",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)",
            "SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?) LEFT-JOIN",
            "SEARCH e USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?) LEFT-JOIN",
            "SEARCH p USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?) LEFT-JOIN",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?) LEFT-JOIN",
        ],
    ),
    (
        "TraceTasks",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=?)",
            "SEARCH q USING COVERING INDEX sqlite_autoindex_task_requirements_1 (task_id=?)",
            "SCAN (subquery-1)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "BaselineUnsettled",
        &[
            "SEARCH e USING INDEX events_kind_seq (kind=?)",
            "SEARCH x USING INDEX events_run_kind (run_id=? AND kind=?)",
        ],
    ),
    (
        "BaselineTestsAsked",
        &[
            "SCAN CONSTANT ROW",
            "SEARCH events USING INDEX events_run_kind (run_id=?)",
        ],
    ),
    (
        "BaselineTestEvent",
        &["SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)"],
    ),
    (
        "BaselineCandidate",
        &[
            "SEARCH c USING INDEX candidates_run (run_id=?)",
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "BaselineEvidence",
        &[
            "SEARCH e USING INDEX evidence_candidate_outcome (candidate_id=?)",
            "SEARCH a USING INDEX sqlite_autoindex_artifacts_1 (artifact_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "RunSnapshot",
        &["SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)"],
    ),
    (
        "DegradedTracking",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)"],
    ),
    (
        "RunLiveAttempts",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=?)",
            "SEARCH a USING INDEX attempts_task (task_id=? AND state=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ActivityLatestRoundWaited",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)",
            "SCAN r",
            "SCAN json_each VIRTUAL TABLE INDEX 3:",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
        ],
    ),
    (
        "ActivityLatestRunWaiting",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)",
            "SCAN r",
            "SCAN json_each VIRTUAL TABLE INDEX 3:",
            "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
        ],
    ),
    (
        "ActivityBindingWindow",
        &[
            "SEARCH i USING COVERING INDEX ui_events_binding_seq (generation=? AND run_id=? AND role=? AND role_epoch=? AND seq<?)",
            "SCAN w",
            "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ActivityInFlight",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=? AND state=?)",
            "SEARCH a USING INDEX attempts_task (task_id=? AND state=?)",
        ],
    ),
    (
        "ActivityLatestSessionModel",
        &[
            "SEARCH attempts USING INDEX attempts_session (session_id=?)",
            "SCAN w",
            "SEARCH s USING INDEX sqlite_autoindex_attempt_bindings_1 (attempt_id=?)",
            "SCAN matched",
            "SEARCH b USING INDEX attempt_bindings_binding (run_id=? AND role=? AND role_epoch=?)",
            "SEARCH a USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)",
            "SCAN fallback",
            "SCAN matched",
        ],
    ),
    (
        "IssueCandidateOrder",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR GROUP BY",
        ],
    ),
    (
        "IssueVetoes",
        &[
            "SEARCH c USING INDEX candidates_run (run_id=?)",
            "SEARCH ev USING COVERING INDEX evidence_candidate_outcome (candidate_id=? AND outcome=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    (
        "IssueObservations",
        &[
            "SEARCH events USING INDEX events_run_kind (run_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "IssueAcceptanceRows",
        &[
            "SEARCH c USING INDEX candidates_run (run_id=?)",
            "SEARCH ar USING INDEX acceptance_results_candidate (candidate_id=?)",
            "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?) LEFT-JOIN",
            "SEARCH a USING INDEX sqlite_autoindex_acceptance_criteria_1 (ac_id=? AND spec_id=?)",
            "SEARCH r USING INDEX sqlite_autoindex_requirements_1 (requirement_id=? AND spec_id=?)",
            "SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "RunIssues",
        &[
            "SEARCH i USING INDEX issues_run_state (run_id=?)",
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "ProgressTaskRequirements",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=?)",
            "SEARCH q USING COVERING INDEX sqlite_autoindex_task_requirements_1 (task_id=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    (
        "PreviousSpec",
        &["SEARCH specs USING INDEX sqlite_autoindex_specs_2 (project_id=? AND revision<?)"],
    ),
    (
        "StatusBlockedTasks",
        &["SEARCH tasks USING COVERING INDEX tasks_run_state (run_id=? AND state=?)"],
    ),
    (
        "StatusRunTimes",
        &["SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)"],
    ),
    (
        "StatusBudgetRisks",
        &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)"],
    ),
    (
        "StatusProjectRepo",
        &["SEARCH projects USING INDEX sqlite_autoindex_projects_1 (project_id=?)"],
    ),
    (
        "StatusLastAcceptedCandidate",
        &[
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)",
            "SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?)",
        ],
    ),
    (
        "StatusSpecBySha",
        &["SEARCH specs USING INDEX sqlite_autoindex_specs_2 (project_id=?)"],
    ),
    (
        "StatusSpecTaskRequirements",
        &[
            "SEARCH t USING INDEX tasks_run_state (run_id=?)",
            "SEARCH q USING COVERING INDEX sqlite_autoindex_task_requirements_1 (task_id=?)",
            "USE TEMP B-TREE FOR DISTINCT",
        ],
    ),
    (
        "StatusCandidateAcRows",
        &[
            "SEARCH ar USING INDEX acceptance_results_candidate (candidate_id=?)",
            "SEARCH e USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?) LEFT-JOIN",
            "SEARCH a USING COVERING INDEX sqlite_autoindex_artifacts_1 (artifact_id=?) LEFT-JOIN",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
    ),
    (
        "BudgetAmounts",
        &["SEARCH budgets USING INDEX sqlite_autoindex_budgets_1 (scope_kind=? AND scope_id=?)"],
    ),
    (
        "BaselineUnsettledOfRun",
        &[
            "SEARCH e USING INDEX events_run_kind (run_id=? AND kind=?)",
            "SEARCH x USING INDEX events_run_kind (run_id=? AND kind=?)",
        ],
    ),
];

#[test]
fn s2cp07b_every_read_sql_variant_has_its_named_plan() -> R {
    assert_eq!(
        PLANS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        ReadSql::ALL.map(|read| format!("{read:?}")),
        "the closed list names every variant, in order"
    );
    let conn = product_schema(MIGRATIONS.len())?;
    let mut wrong = Vec::new();
    for qpsg in [false, true] {
        for (read, (name, expected)) in ReadSql::ALL.into_iter().zip(PLANS) {
            let found = reads(&conn, qpsg, read.sql())?;
            println!("S2CP07B_PLAN qpsg={qpsg} {name}: {found:?}");
            if found != *expected {
                wrong.push(format!(
                    "qpsg={qpsg} {name}: {found:?}, expected {expected:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// CR-067 decisions 3 and 4: a statement sent to `events_kind_seq` by name does not prepare on schema 7, so a store
/// without migration 8 refuses it instead of scanning the history.
#[test]
fn s2cp07b_the_statements_sent_to_the_kind_index_do_not_prepare_without_it() -> R {
    let conn = product_schema(7)?;
    let mut wrong = Vec::new();
    for (name, sql) in [
        ("SpecAuthors", variant("SpecAuthors").map(ReadSql::sql)),
        ("SpecReviewDue", registered("SpecReviewDue")),
        ("DraftRevisionInput", registered("DraftRevisionInput")),
    ] {
        let Some(sql) = sql else {
            wrong.push(format!("{name}: not registered"));
            continue;
        };
        for qpsg in [false, true] {
            match reads(&conn, qpsg, sql) {
                Err(e) if e.to_string().contains(NO_KIND_INDEX) => {}
                Err(e) => wrong.push(format!("qpsg={qpsg} {name}: {e}")),
                Ok(found) => wrong.push(format!("qpsg={qpsg} {name}: prepares: {found:?}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// CR-067 decision 2: CR-044's Q10 finds its at most two events by their unique ids, without the kind index and with it.
#[test]
fn s2cp07b_input_answer_searches_by_event_id_without_and_with_the_kind_index() -> R {
    let sql = registered("InputAnswer").ok_or("InputAnswer is not registered")?;
    let mut wrong = Vec::new();
    for kind_index in [false, true] {
        let conn = product_schema(7)?;
        if kind_index {
            conn.execute_batch(KIND_INDEX)?;
        }
        for qpsg in [false, true] {
            let found = reads(&conn, qpsg, sql)?;
            println!("S2CP07B_PLAN kind_index={kind_index} qpsg={qpsg} InputAnswer: {found:?}");
            if found
                != [
                    "SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=? AND rowid<?)",
                    "USE TEMP B-TREE FOR ORDER BY",
                ]
            {
                wrong.push(format!("kind_index={kind_index} qpsg={qpsg}: {found:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}
