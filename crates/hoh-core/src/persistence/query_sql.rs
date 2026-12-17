//! Declared query access paths (DC-M4T03S5b). Blocked paths are not registered as bounded.
use super::{PersistError, sqlite_error};
use crate::kinds::{Layer, ProducedEventKind};
use rusqlite::{Connection, StatementStatus};
pub(super) mod counted;
pub(super) mod read_sql;
use std::sync::{LazyLock, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StmtId {
    InputBirthWindow,
    InputLifecycle,
    InputAnswer,
    InputPublicIdentity,
    RunSpec,
    EvidenceWindow,
    EvidenceVisibility,
    CandidateFrozenSeq,
    RunSpecAtH,
    RunSpecAfterH,
    SpecSha,
    CandidateSpec,
    CandidateLifecycle,
    CandidateNextFreeze,

    InputEarlierBirth,
    InputReserved,
    CandidateRound,
    TaskRework,
    TaskWorkOf,
    InvalidEvidence,
    InvalidEventAtH,
    EvidencePublishedAtH,
    HistoricalTaskPage,
    HistoricalTaskSameSeq,
    TaskStateAtH,
    TaskWinnerAtH,
    TaskHeadWinner,
    TaskHeadGet,
    RunningAttemptSummary,
    ImmutableTaskMeta,
    AttemptStartSource,
    SourceEventById,
    BackfillSourceNext,
    BackfillSourceAt,
    EffectiveEventAtH,
    CurrentCandidateFact,
    AcceptanceForEvidence,
    ServingGeneration,
    BuildStatus,
    PendingRunPage,
    ProjectionInsert,
    TaskHeadUpsert,
    AttemptHeadUpsert,
    TaskFactUpsert,
    PublicationInsert,
    WinnerInsert,
    GenerationCreate,
    GenerationAdvance,
    LiveGenerationAdvance,
    GenerationDeactivate,
    GenerationReady,
    PendingRunInsert,
    PendingRunDelete,

    EvidenceFrontier,
    Watermark,
    RunExists,
    EventScope,
    EventScopeDesc,
    EventAttempt,
    EventAttemptDesc,
    EventKind,
    EventKindDesc,
    EventAttemptKind,
    EventAttemptKindDesc,
    EventBySeq,
    IterationRange,
    IterationRun,
    LegacyIterationRun,
    AttemptRun,
    TailKind,
    TailResumed,
    TailReconcile,
    TimelineProject,
    TimelineAttempt,
    TimelineIteration,
    TimelineRun,
    TimelineSession,
    TimelineRole,
    TimelineEpoch,
    TimelineH13Session,
    TimelineH13FromSession,
    TimelineH13ToSession,
    TimelineH13FromEpoch,
    TimelineH13ToEpoch,
    TimelineProjectDesc,
    TimelineAttemptDesc,
    TimelineIterationDesc,
    TimelineRunDesc,
    TimelineSessionDesc,
    TimelineRoleDesc,
    TimelineEpochDesc,
    TimelineH13SessionDesc,
    TimelineH13FromSessionDesc,
    TimelineH13ToSessionDesc,
    TimelineH13FromEpochDesc,
    TimelineH13ToEpochDesc,

    GenerationInvalidate,
    UiRunSpec,
    UiProjectBaselineAtH,
    UiRunBaselineUnsettledAtH,
    UiRunLastActivityAtH,
    UiEventPayloadAtH,
    ProjectBaselineRunGet,
    ProjectBaselineRunUpsert,
    ProjectBaselineHeadWinner,
    ProjectBaselineFactInsert,
    RunBaselineProcessFactInsert,
    RunLastActivityFactInsert,
    ImmutableRunProject,
    ImmutableCandidateMeta,
    ImmutableEvidenceCandidate,
    UiIndexSchemaReady,
    LiveFailureProject,
    LiveBoundaryInvalidate,
    IterationBounds,
    IterationRangeInsert,
    IterationRangeClose,
    AttemptRoleFacts,
    SessionKnown,

    SpecReviewDue,
    DraftRevisionInput,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct AccessPath {
    pub id: StmtId,
    pub sql: String,
    pub purpose: &'static str,
    pub indexes: &'static [&'static str],
    pub equality_keys: &'static [&'static str],
    pub searches: &'static [&'static str],
    pub bound: &'static str,
}

pub(super) static REGISTER: LazyLock<Vec<AccessPath>> = LazyLock::new(|| {
    let mut paths = vec![AccessPath {
    id: StmtId::EvidenceFrontier,
    sql: "SELECT ev.rowid FROM ( \
            SELECT payload_json FROM events INDEXED BY events_run_kind \
            WHERE run_id IS ?1 AND kind = 'evidence.recorded' AND seq <= ?2 \
            ORDER BY seq DESC LIMIT 1 \
          ) last_event \
          JOIN evidence ev ON ev.evidence_id = json_extract(last_event.payload_json, '$.evidence_id')".to_owned(),
    purpose: "Last committed evidence row for one run (or project-scoped records) at H",
    indexes: &["events_run_kind", "sqlite_autoindex_evidence_1"],
    equality_keys: &["run_id", "kind", "evidence_id"],
    searches: &[
        "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)",
        "SEARCH ev USING COVERING INDEX sqlite_autoindex_evidence_1 (evidence_id=?)",
    ],
    bound: "seq <= H; LIMIT 1 for one run/kind, then one UNIQUE evidence_id lookup",
}];
    paths.extend(identities::paths());
    paths.extend(readers::paths());
    paths.extend(fixed_paths());
    paths.extend(kind_paths());
    paths.extend(event_paths(false));
    paths.extend(event_paths(true));
    paths.extend(timeline_paths(false));
    paths.extend(timeline_paths(true));
    paths
});

/// The SQL text of the registered statement whose `StmtId` is `name`: a test matches getRun's statement trace
/// against the register with it (CR-047, DC-CR046d). Reads the register only; issues no SQL.
#[cfg(debug_assertions)]
pub fn debug_registered_sql(name: &str) -> Option<String> {
    REGISTER
        .iter()
        .find(|path| format!("{:?}", path.id) == name)
        .map(|path| path.sql.clone())
}

/// ADR-044 D2 (DCT-RR1-301): the REGISTER text a route variant runs, kept outside the pinned read_sql.rs. Test and
/// debug builds only; the execution path never uses it (it prepares through `stmt`). No unwrap: G2 asserts that every
/// variant has one.
#[cfg(any(test, debug_assertions))]
impl read_sql::RouteSql {
    pub(in crate::persistence) fn text(self) -> Option<&'static str> {
        let id = self.id();
        REGISTER
            .iter()
            .find(|path| path.id == id)
            .map(|path| path.sql.as_str())
    }
}

/// ADR-044 D6: the text the variant named `name` of either getRun register runs, for G3 and the trace comparison.
/// Reads the registers only; issues no SQL.
#[cfg(debug_assertions)]
pub fn debug_get_run_sql(name: &str) -> Option<String> {
    let plain = read_sql::ReadSql::ALL
        .iter()
        .find(|variant| format!("{variant:?}") == name)
        .map(|variant| variant.sql());
    let route = read_sql::RouteSql::ALL
        .iter()
        .find(|variant| format!("{variant:?}") == name)
        .and_then(|variant| variant.text());
    plain.or(route).map(str::to_owned)
}

/// ADR-044 D6: every variant's name of the two getRun registers, ReadSql's then RouteSql's, in declaration order.
#[cfg(debug_assertions)]
pub fn debug_get_run_sql_names() -> Vec<String> {
    read_sql::ReadSql::ALL
        .iter()
        .map(|variant| format!("{variant:?}"))
        .chain(
            read_sql::RouteSql::ALL
                .iter()
                .map(|variant| format!("{variant:?}")),
        )
        .collect()
}

pub(super) fn stmt(
    conn: &Connection,
    id: StmtId,
) -> Result<counted::CountedStatement<'_>, PersistError> {
    let path = REGISTER
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| {
            PersistError::Storage(format!("query statement {id:?} is not registered"))
        })?;
    let statement = conn.prepare_cached(&path.sql).map_err(sqlite_error)?;
    // Cached helpers also run without a measurement hook. Discard their previous work before
    // this execution; retain Run so QueryStats can distinguish a new compilation from cache reuse.
    for status in [
        StatementStatus::VmStep,
        StatementStatus::FullscanStep,
        StatementStatus::RePrepare,
    ] {
        statement.reset_status(status);
    }
    // ADR-044 D4 (DCT-RR3-551): counted.rs gets the connection's address, never the connection.
    Ok(counted::CountedStatement::new(
        statement,
        std::ptr::from_ref(conn) as usize,
        id,
    ))
}

/// Pre-formatted SQL kind lists derived directly from the central slice-2 [`ProducedEventKind`]
/// classification registry (never hand-maintained).
struct KindSqlSets {
    all_known: String,
    project: String,
    iteration: String,
    agent: String,
    iteration_only: String,
}

fn kind_sql_sets() -> &'static KindSqlSets {
    static SETS: OnceLock<KindSqlSets> = OnceLock::new();
    SETS.get_or_init(|| {
        let quote = |k: ProducedEventKind| format!("'{}'", k.as_str().replace('\'', "''"));
        let join = |iter: Vec<String>| iter.join(",");
        let all_known = join(ProducedEventKind::ALL.iter().copied().map(quote).collect());
        let project = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Project)
                })
                .map(quote)
                .collect(),
        );
        let iteration = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Iteration)
                })
                .map(quote)
                .collect(),
        );
        let agent = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class().contains(&Layer::Agent)
                })
                .map(quote)
                .collect(),
        );
        let iteration_only = join(
            ProducedEventKind::ALL
                .iter()
                .copied()
                .filter(|&k| {
                    k != ProducedEventKind::SessionNative
                        && k != ProducedEventKind::PublicDiagnostic
                        && k.class() == [Layer::Iteration]
                })
                .map(quote)
                .collect(),
        );
        KindSqlSets {
            all_known,
            project,
            iteration,
            agent,
            iteration_only,
        }
    })
}

fn fixed_paths() -> Vec<AccessPath> {
    vec![
        AccessPath { id: StmtId::Watermark, sql: "SELECT coalesce((SELECT seq FROM events WHERE seq <= 9223372036854775807 ORDER BY seq DESC LIMIT 1),0)".into(), purpose: "Committed project watermark", indexes: &["INTEGER PRIMARY KEY"], equality_keys: &[], searches: &["SEARCH events USING INTEGER PRIMARY KEY (rowid<?)"], bound: "One last-row B-tree seek" },
        AccessPath {
            id: StmtId::EventBySeq,
            sql: "SELECT project_id,event_id,run_id,kind,payload_json,created_at FROM events WHERE seq=?1 AND run_id IS ?2".into(),
            purpose: "Protocol Event source for one selected position",
            indexes: &["INTEGER PRIMARY KEY"],
            equality_keys: &["rowid"],
            searches: &["SEARCH events USING INTEGER PRIMARY KEY (rowid=?)"],
            bound: "One primary-key lookup in the page snapshot",
        },
        AccessPath { id: StmtId::RunExists, sql: "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id=?1)".into(), purpose: "Run existence", indexes: &["sqlite_autoindex_runs_1"], equality_keys: &["run_id"], searches: &["SEARCH runs USING COVERING INDEX sqlite_autoindex_runs_1 (run_id=?)"], bound: "One unique run_id" },
        AccessPath { id: StmtId::IterationRange, sql: "SELECT run_id,close_seq FROM ui_iteration_ranges WHERE generation=?1 AND iteration_key=?2".into(), purpose: "Iteration interval", indexes: &["sqlite_autoindex_ui_iteration_ranges_2"], equality_keys: &["generation", "iteration_key"], searches: &["SEARCH ui_iteration_ranges USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?)"], bound: "One unique generation/iteration_key" },
        AccessPath { id: StmtId::IterationRun, sql: "SELECT run_id FROM ui_iteration_ranges WHERE generation=?1 AND iteration_key=?2 LIMIT 1".into(), purpose: "Iteration ownership", indexes: &["sqlite_autoindex_ui_iteration_ranges_2"], equality_keys: &["generation", "iteration_key"], searches: &["SEARCH ui_iteration_ranges USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?)"], bound: "One unique generation/iteration_key" },
        AccessPath { id: StmtId::LegacyIterationRun, sql: "SELECT run_id FROM iterations WHERE iteration_id=?1 LIMIT 1".into(), purpose: "Legacy iteration ownership", indexes: &["sqlite_autoindex_iterations_1"], equality_keys: &["iteration_id"], searches: &["SEARCH iterations USING INDEX sqlite_autoindex_iterations_1 (iteration_id=?)"], bound: "One unique iteration_id" },
        AccessPath { id: StmtId::AttemptRun, sql: "SELECT t.run_id FROM attempts a JOIN tasks t USING(task_id) WHERE a.attempt_id=?1 LIMIT 1".into(), purpose: "Attempt ownership", indexes: &["sqlite_autoindex_attempts_1", "sqlite_autoindex_tasks_1"], equality_keys: &["attempt_id", "task_id"], searches: &["SEARCH a USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)", "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)"], bound: "One unique attempt_id and task_id" },
        AccessPath { id: StmtId::TailKind, sql: "SELECT i.seq,e.payload_json FROM ui_event_index i INDEXED BY ui_events_effective_kind_h JOIN events e ON e.seq=i.seq WHERE i.run_id=?1 AND i.kind=?2 AND i.effective=1 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq DESC LIMIT 1".into(), purpose: "Latest effective lifecycle fact for one run/kind", indexes: &["ui_events_effective_kind_h","INTEGER PRIMARY KEY"], equality_keys: &["run_id", "kind", "effective"], searches: &["SEARCH i USING INDEX ui_events_effective_kind_h (run_id=? AND kind=? AND effective=? AND seq<?)","SEARCH e USING INTEGER PRIMARY KEY (rowid=?)"], bound: "Serving generation; effective=1; seq <= H; LIMIT 1" },
        AccessPath { id: StmtId::TailResumed, sql: "SELECT i.seq,e.payload_json FROM ui_event_index i INDEXED BY ui_events_effective_kind_h JOIN events e ON e.seq=i.seq WHERE i.run_id=?1 AND i.kind='run.resumed' AND i.effective=1 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq ASC LIMIT 4".into(), purpose: "Effective run resume following incomplete", indexes: &["ui_events_effective_kind_h","INTEGER PRIMARY KEY"], equality_keys: &["run_id", "kind", "effective"], searches: &["SEARCH i USING INDEX ui_events_effective_kind_h (run_id=? AND kind=? AND effective=? AND seq>? AND seq<?)","SEARCH e USING INTEGER PRIMARY KEY (rowid=?)"], bound: "Serving generation; effective=1; incomplete < seq <= H; LIMIT 4" },
        AccessPath { id: StmtId::TailReconcile, sql: "SELECT payload_json FROM events INDEXED BY events_run_kind WHERE run_id=?1 AND kind='reconcile.run' AND seq<?2 ORDER BY seq DESC LIMIT 1".into(), purpose: "Reconciled resume predecessor", indexes: &["events_run_kind"], equality_keys: &["run_id", "kind"], searches: &["SEARCH events USING INDEX events_run_kind (run_id=? AND kind=? AND seq<?)"], bound: "seq < resume <= H, LIMIT 1 for exact run/kind" },
    ]
}

// CR-067 decision 4: the hot inline reads of `events` by kind, on migration 8's index by name: a store without it
// refuses them at prepare instead of scanning its history.
fn kind_paths() -> Vec<AccessPath> {
    vec![
        AccessPath {
            id: StmtId::SpecReviewDue,
            sql: "SELECT r.project_id, s.spec_id, s.revision, s.sha256 FROM runs r JOIN specs s ON s.spec_id = r.spec_id \
                 WHERE r.run_id = ?1 AND r.state IN ('SPECIFYING', 'READY', 'RUNNING', 'VERIFYING') \
                 AND NOT EXISTS(SELECT 1 FROM events e INDEXED BY events_kind_seq WHERE e.kind = ?2 \
                   AND json_extract(e.payload_json, '$.spec_id') = s.spec_id \
                   AND json_extract(e.payload_json, '$.state') = 'CURRENT') \
                 AND NOT EXISTS(SELECT 1 FROM events e INDEXED BY events_kind_seq \
                   JOIN tasks t ON t.task_id = json_extract(e.payload_json, '$.task_id') \
                   WHERE e.kind = ?3 AND json_extract(e.payload_json, '$.spec_id') = s.spec_id \
                   AND t.state NOT IN ('ACCEPTED', 'CANCELLED'))"
                .into(),
            purpose: "The specification review due in one run",
            indexes: &[
                "sqlite_autoindex_runs_1",
                "sqlite_autoindex_specs_1",
                "events_kind_seq",
                "sqlite_autoindex_tasks_1",
            ],
            equality_keys: &["run_id", "spec_id", "kind", "task_id"],
            searches: &[
                "SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)",
                "SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)",
                "SEARCH e USING INDEX events_kind_seq (kind=?)",
                "SEARCH t USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
            ],
            bound: "One run and its specification; the store's review reports and openings, one task each",
        },
        AccessPath {
            id: StmtId::DraftRevisionInput,
            sql: "SELECT i.input_id,i.payload_json FROM input_queue i JOIN events e INDEXED BY events_kind_seq \
                 ON json_extract(e.payload_json,'$.input_id')=i.input_id \
                 WHERE i.run_id=?1 AND ?3='PLAN' AND i.kind='STEER' AND i.state<>'REJECTED' AND i.target_role IS NULL \
                 AND e.kind='input.queued' AND e.seq>?2 AND e.seq>(SELECT coalesce(max(seq),0) FROM events WHERE run_id=?1 AND kind='question.answered') \
                 AND e.seq>(SELECT coalesce(max(seq),0) FROM events WHERE run_id=?1 AND kind='run.mode_changed' AND json_extract(payload_json,'$.to')='PLAN' AND json_extract(payload_json,'$.from')<>'PLAN') \
                 ORDER BY e.seq DESC LIMIT 1"
                .into(),
            purpose: "The latest untargeted PLAN steer since the run's last draft request",
            indexes: &["events_kind_seq", "events_run_kind", "sqlite_autoindex_input_queue_1"],
            equality_keys: &["kind", "run_id", "input_id"],
            searches: &[
                "SEARCH e USING INDEX events_kind_seq (kind=? AND seq>?)",
                "SEARCH events USING COVERING INDEX events_run_kind (run_id=? AND kind=?)",
                "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
                "SEARCH i USING INDEX sqlite_autoindex_input_queue_1 (input_id=?)",
            ],
            bound: "The store's queued inputs after the last request, newest first; LIMIT 1",
        },
    ]
}

// CR-062. Fetch cheap positions first. The NULL binding of IS ?1 selects
// exactly the project events through the same index as a named Run.
fn event_paths(descending: bool) -> Vec<AccessPath> {
    let order = if descending { "DESC" } else { "ASC" };
    let direction = |asc, desc| if descending { desc } else { asc };
    vec![
        AccessPath {
            id: direction(StmtId::EventScope, StmtId::EventScopeDesc),
            sql: format!(
                "SELECT i.seq FROM ui_event_index i INDEXED BY ui4_events_run_seq \
                 WHERE i.run_id IS ?1 AND i.generation=?2 AND i.seq>?3 AND i.seq<=?4 \
                 ORDER BY i.seq {order} LIMIT ?5"
            ),
            purpose: "Run or run-less event positions",
            indexes: &["ui4_events_run_seq"],
            equality_keys: &["generation", "run_id"],
            searches: &[
                "SEARCH i USING COVERING INDEX ui4_events_run_seq (generation=? AND run_id=? AND seq>? AND seq<?)",
            ],
            bound: "One generation and scope within (after, through], limit + one position",
        },
        AccessPath {
            id: direction(StmtId::EventAttempt, StmtId::EventAttemptDesc),
            sql: format!(
                "SELECT i.seq FROM ui_event_index i INDEXED BY ui4_events_attempt_seq \
                 WHERE i.attempt_id=?1 AND i.generation=?2 AND i.seq>?3 AND i.seq<=?4 AND i.run_id=?6 \
                 ORDER BY i.seq {order} LIMIT ?5"
            ),
            purpose: "Attempt event positions",
            indexes: &["ui4_events_attempt_seq"],
            equality_keys: &["generation", "attempt_id"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_attempt_seq (generation=? AND attempt_id=? AND seq>? AND seq<?)",
            ],
            bound: "One generation and owned Attempt within (after, through], limit + one position",
        },
        AccessPath {
            id: direction(StmtId::EventKind, StmtId::EventKindDesc),
            sql: format!(
                "SELECT e.seq FROM events e INDEXED BY events_run_kind \
                 WHERE e.run_id IS ?1 AND e.kind=?2 AND e.seq>?3 AND e.seq<=?4 \
                 ORDER BY e.seq {order} LIMIT ?5"
            ),
            purpose: "Run or run-less event positions for one exact kind",
            indexes: &["events_run_kind"],
            equality_keys: &["run_id", "kind"],
            searches: &[
                "SEARCH e USING COVERING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)",
            ],
            bound: "One scope and kind within (after, through], limit + one position",
        },
        // Keep the kind seek outermost. The inner probe tests membership in
        // the Attempt by all three keys before LIMIT, even for sparse matches.
        AccessPath {
            id: direction(StmtId::EventAttemptKind, StmtId::EventAttemptKindDesc),
            sql: format!(
                "SELECT e.seq FROM events e INDEXED BY events_run_kind \
                 CROSS JOIN ui_event_index i INDEXED BY ui4_events_attempt_seq \
                 WHERE e.run_id IS ?1 AND e.kind=?2 AND e.seq>?3 AND e.seq<=?4 \
                 AND i.generation=?6 AND i.attempt_id=?7 AND i.seq=e.seq \
                 ORDER BY e.seq {order} LIMIT ?5"
            ),
            purpose: "One kind intersected with one owned Attempt",
            indexes: &["events_run_kind", "ui4_events_attempt_seq"],
            equality_keys: &["run_id", "kind", "generation", "attempt_id", "seq"],
            searches: &[
                "SEARCH e USING COVERING INDEX events_run_kind (run_id=? AND kind=? AND seq>? AND seq<?)",
                "SEARCH i USING COVERING INDEX ui4_events_attempt_seq (generation=? AND attempt_id=? AND seq=?)",
            ],
            bound: "One scope/kind range, one exact Attempt probe per candidate, limit + one matching position",
        },
    ]
}

fn timeline_paths(descending: bool) -> Vec<AccessPath> {
    // Generate both registered statements at initialization. Preserve the exact
    // ascending SQL (including its implicit ASC) in the measurement register.
    let order = if descending { " DESC" } else { "" };
    let direction = |asc, desc| if descending { desc } else { asc };
    let sets = kind_sql_sets();
    let matches = format!(
        "(?5 IS NULL OR i.run_id=?5) AND (?6 IS NULL OR i.attempt_id=?6) \
        AND (?7 IS NULL OR i.iteration_key=?7) AND (?8 IS NULL OR i.role=?8) \
        AND (?9 IS NULL OR i.role_epoch=?9 OR e.kind='handoff.prepared') \
        AND (?10 IS NULL OR i.session_id=?10 OR e.kind IN ('handoff.prepared','handoff.delivered','handoff.undelivered','handoff.superseded','session.start')) \
        AND (?11 IS NULL \
         OR (?11='agent' AND (?12 IS NOT 1 OR NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13))) \
             AND (e.kind IN ({agent}) OR (e.kind='session.native' AND i.role IS NOT NULL AND i.role_epoch IS NOT NULL) OR (i.attempt_id IS NOT NULL AND (e.kind='public.diagnostic' OR e.kind NOT IN ({all}))))) \
         OR (?11='iteration' AND (?12 IS NOT 1 OR NOT (i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13))) \
             AND i.run_id IS NOT NULL AND (e.kind IN ({iter}) OR e.kind='public.diagnostic' OR e.kind NOT IN ({all}))) \
         OR (?11='project' AND (e.kind IN ({proj}) OR (e.kind='session.native' AND (i.role IS NULL OR i.role_epoch IS NULL)) \
             OR (i.run_id IS NULL AND e.kind IN ({iter_only})) OR e.kind='public.diagnostic' OR e.kind NOT IN ({all}) \
             OR (?12 IS NOT 0 AND i.iteration_key IS NOT NULL AND (r.close_seq IS NULL OR r.close_seq>?13)))))",
        agent = sets.agent,
        all = sets.all_known,
        iter = sets.iteration,
        proj = sets.project,
        iter_only = sets.iteration_only
    );
    let columns = format!(
        "i.seq,i.run_id,i.iteration_key,r.close_seq,i.attempt_id,i.role,i.role_epoch,i.session_id,e.project_id,e.kind,CASE WHEN ({matches}) THEN e.payload_json ELSE NULL END"
    );
    // Every branch is a separately registered exact-identity window. A shared consumed
    // seq frontier is merged by the reader; no SQL predicate scans other identities.
    vec![
        AccessPath {
            id: direction(StmtId::TimelineProject, StmtId::TimelineProjectDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY sqlite_autoindex_ui_event_index_1 \
            JOIN events e ON e.seq=i.seq \
            LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
            WHERE i.generation=?1 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "Project window only when no identity filter is supplied",
            indexes: &[
                "sqlite_autoindex_ui_event_index_1",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX sqlite_autoindex_ui_event_index_1 (generation=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "after < seq <= H; LIMIT <= TIMELINE_WINDOW_ENTRIES; filters only select payloads inside the window",
        },
        AccessPath {
            id: direction(StmtId::TimelineAttempt, StmtId::TimelineAttemptDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_attempt_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.attempt_id=?6 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineAttempt",
            indexes: &[
                "ui4_events_attempt_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "attempt_id", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_attempt_seq (generation=? AND attempt_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineIteration, StmtId::TimelineIterationDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_iteration_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.iteration_key=?7 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineIteration",
            indexes: &[
                "ui4_events_iteration_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "iteration_key", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_iteration_seq (generation=? AND iteration_key=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineRun, StmtId::TimelineRunDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_run_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.run_id=?5 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineRun",
            indexes: &[
                "ui4_events_run_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "run_id", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_run_seq (generation=? AND run_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineSession, StmtId::TimelineSessionDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_session_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.session_id=?10 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineSession",
            indexes: &[
                "ui4_events_session_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "session_id", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_session_seq (generation=? AND session_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineRole, StmtId::TimelineRoleDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_role_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.role=?8 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineRole",
            indexes: &[
                "ui4_events_role_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "role", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_role_seq (generation=? AND role=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineEpoch, StmtId::TimelineEpochDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_epoch_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.role_epoch=?9 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineEpoch",
            indexes: &[
                "ui4_events_epoch_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "role_epoch", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_epoch_seq (generation=? AND role_epoch=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineH13Session, StmtId::TimelineH13SessionDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_h13_session_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.h13_session_id=?10 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineH13Session",
            indexes: &[
                "ui4_events_h13_session_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "h13_session_id", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_h13_session_seq (generation=? AND h13_session_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(
                StmtId::TimelineH13FromSession,
                StmtId::TimelineH13FromSessionDesc,
            ),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_h13_from_session_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.h13_from_session_id=?10 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineH13FromSession",
            indexes: &[
                "ui4_events_h13_from_session_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &[
                "generation",
                "h13_from_session_id",
                "rowid",
                "iteration_key",
            ],
            searches: &[
                "SEARCH i USING INDEX ui4_events_h13_from_session_seq (generation=? AND h13_from_session_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(
                StmtId::TimelineH13ToSession,
                StmtId::TimelineH13ToSessionDesc,
            ),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_h13_to_session_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.h13_to_session_id=?10 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineH13ToSession",
            indexes: &[
                "ui4_events_h13_to_session_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "h13_to_session_id", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_h13_to_session_seq (generation=? AND h13_to_session_id=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(
                StmtId::TimelineH13FromEpoch,
                StmtId::TimelineH13FromEpochDesc,
            ),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_h13_from_epoch_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.h13_from_role_epoch=?9 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineH13FromEpoch",
            indexes: &[
                "ui4_events_h13_from_epoch_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &[
                "generation",
                "h13_from_role_epoch",
                "rowid",
                "iteration_key",
            ],
            searches: &[
                "SEARCH i USING INDEX ui4_events_h13_from_epoch_seq (generation=? AND h13_from_role_epoch=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
        AccessPath {
            id: direction(StmtId::TimelineH13ToEpoch, StmtId::TimelineH13ToEpochDesc),
            sql: format!(
                "SELECT {columns} FROM ui_event_index i INDEXED BY ui4_events_h13_to_epoch_seq \
                 JOIN events e ON e.seq=i.seq \
                 LEFT JOIN ui_iteration_ranges r ON r.generation=i.generation AND r.iteration_key=i.iteration_key \
                 WHERE i.generation=?1 AND i.h13_to_role_epoch=?9 AND i.seq>?2 AND i.seq<=?3 AND i.generation=?4 ORDER BY i.seq{order} LIMIT ?14"
            ),
            purpose: "TimelineH13ToEpoch",
            indexes: &[
                "ui4_events_h13_to_epoch_seq",
                "INTEGER PRIMARY KEY",
                "sqlite_autoindex_ui_iteration_ranges_2",
            ],
            equality_keys: &["generation", "h13_to_role_epoch", "rowid", "iteration_key"],
            searches: &[
                "SEARCH i USING INDEX ui4_events_h13_to_epoch_seq (generation=? AND h13_to_role_epoch=? AND seq>? AND seq<?)",
                "SEARCH e USING INTEGER PRIMARY KEY (rowid=?)",
                "SEARCH r USING INDEX sqlite_autoindex_ui_iteration_ranges_2 (generation=? AND iteration_key=?) LEFT-JOIN",
            ],
            bound: "Exact generation/identity; after < seq <= H; LIMIT <=768 index entries; residuals only inside window",
        },
    ]
}

mod identities;
mod readers;

#[cfg(test)]
pub(super) mod tests;

#[cfg(test)]
pub(super) fn assert_cr046_maintenance_registered() {
    tests::assert_cr046_maintenance_registered();
}
