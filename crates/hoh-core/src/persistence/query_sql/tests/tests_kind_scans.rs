//! S2CP-07 Slice A (DC-S2CP07 R1-R4; S2CPROBE-02): the reads of `events` by kind that an existing index serves, on the
//! readiness step, the per-run baseline read, the consult lookups and the Task compare-and-set. Component tests of
//! AC-064-02's cause: they assert plans, rows and SQLite's work counters, never wall time; they are not TEST-064-02.
use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

use super::super::read_sql::ReadSql;
use crate::ids::child_id;
use crate::persistence::{MIGRATIONS, PersistError, baseline, consult, migrate, readiness};

mod tests_kind_index;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Unrelated events of the small store; the big one has 16 times as many.
const N: usize = 500;

const OLD_SPEC_QUESTIONS: &str = "SELECT payload_json FROM events WHERE kind = ?1 \
    AND json_extract(payload_json, '$.spec_id') = ?2 ORDER BY seq DESC LIMIT 1";
const OLD_SPEC_REVIEW_RUN: &str = "SELECT json_extract(payload_json, '$.run_id') FROM events WHERE kind = ?1 \
    AND json_extract(payload_json, '$.review_id') = ?2 ORDER BY seq LIMIT 1";
const OLD_BASELINE_UNSETTLED: &str = "SELECT e.run_id, e.event_id, json_extract(e.payload_json, '$.pid'), \
    json_extract(e.payload_json, '$.boot_id'), json_extract(e.payload_json, '$.process_start_id'), \
    json_extract(e.payload_json, '$.log') FROM events e \
    WHERE e.kind = ?1 AND (?2 IS NULL OR e.project_id = ?2) AND (?3 IS NULL OR e.run_id = ?3) \
    AND NOT EXISTS (SELECT 1 FROM events x WHERE x.kind = ?4 AND x.run_id = e.run_id \
    AND json_extract(x.payload_json, '$.process') = e.event_id) ORDER BY e.seq";

const QUESTIONS: &str = "spec.open_questions";
const OPENED: &str = "spec_review.opened";
const PROCESS: &str = "run.baseline_process";
const ENDED: &str = "run.baseline_process_ended";

/// Run R (spec s1) has a settled readiness: planned task T READY, non-blocking open questions, review s1/review/1
/// reported PASS, review s1/review/2 opened by R2 and not reported. Run R2 (spec s2) has no open questions and a review
/// that is opened, not reported. Baseline processes of R: p1 ended, p2 and p3 not (an end recorded in R2 names p2), and
/// p4 of R2 not ended. Consults: task C is R's open child, D is R2's finished one.
const WORLD: &str = "
INSERT INTO projects(project_id, repo_path, host_epoch, created_at) VALUES ('p', '/repo', 1, 'now');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES
  ('s1', 'p', printf('%.64c', '1'), 1), ('s2', 'p', printf('%.64c', '2'), 2);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', 'p', 's1', 'RUNNING', 'AUTO', 1, 'now'), ('R2', 'p', 's2', 'RUNNING', 'AUTO', 1, 'now');
INSERT INTO requirements(requirement_id, spec_id, title, required_release, release_class) VALUES
  ('REQ-1', 's1', 'a', 1, 'required'), ('REQ-2', 's1', 'b', 1, 'required'), ('REQ-3', 's1', 'c', 1, 'required'),
  ('REQ-1', 's2', 'a', 1, 'required');
INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id)
  SELECT 'AC-' || substr(requirement_id, 5), requirement_id, spec_id, json_object('then', 't'), 'unit' FROM requirements;
INSERT INTO sessions(session_id, agent, role, native_id, agent_version, capabilities_json) VALUES
  ('commander', 'claude', 'commander', 'N-commander', '1', '{}'), ('reviewer', 'codex', 'reviewer', 'N-reviewer', '1', '{}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'commander', 'claude', 'commander', 1, 1, 'now');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
  ('T', 'R', 's1', 'READY', 0, 'developer', 1, 1), ('C', 'R', 's1', 'READY', 0, 'research', 0, 2),
  ('T2', 'R2', 's2', 'RUNNING', 0, 'developer', 1, 1), ('D', 'R2', 's2', 'CANCELLED', 3, 'research', 0, 2);
INSERT INTO task_requirements(task_id, requirement_id, spec_id) VALUES ('T', 'REQ-1', 's1');
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
  ('p', 'plan', 'R', 'plan.imported', '{\"run_id\":\"R\",\"tasks\":[{\"task_id\":\"T\",\"paths\":[\"src\"]}]}', 'now'),
  ('p', 's1/open_questions', 'R', 'spec.open_questions', json_object('spec_id', 's1', 'spec_revision', 1, 'questions',
     json_array(json_object('id', 'Q-1', 'text', 'q', 'blocking', json('false')))), 'now'),
  ('p', 's1/review/1/opened', 'R', 'spec_review.opened',
     json_object('review_id', 's1/review/1', 'run_id', 'R', 'spec_id', 's1'), 'now'),
  ('p', 's1/review/2/opened', 'R2', 'spec_review.opened',
     json_object('review_id', 's1/review/2', 'run_id', 'R2', 'spec_id', 's1'), 'now'),
  ('p', 's2/review/1/opened', 'R2', 'spec_review.opened',
     json_object('review_id', 's2/review/1', 'run_id', 'R2', 'spec_id', 's2'), 'now'),
  ('p', 'A/spec-review/reported', 'R', 'spec_review.reported', json_object('review_id', 's1/review/1', 'spec_id', 's1',
     'spec_revision', 1, 'status', 'PASS', 'state', 'CURRENT', 'reasons', json_array(), 'session_id', 'reviewer',
     'findings', json_array()), 'now'),
  ('p', 'p1', 'R', 'run.baseline_process', json_object('pid', 1, 'boot_id', 'b', 'process_start_id', 's', 'log', 'l1'), 'now'),
  ('p', 'p2', 'R', 'run.baseline_process', json_object('pid', 2, 'boot_id', 'b', 'process_start_id', 's', 'log', 'l2'), 'now'),
  ('p', 'p4', 'R2', 'run.baseline_process', json_object('pid', 4, 'boot_id', 'b', 'process_start_id', 's', 'log', 'l4'), 'now'),
  ('p', 'p3', 'R', 'run.baseline_process', json_object('pid', 3), 'now'),
  ('p', 'p1/ended', 'R', 'run.baseline_process_ended', json_object('process', 'p1'), 'now'),
  ('p', 'stray-end', 'R2', 'run.baseline_process_ended', json_object('process', 'p2'), 'now'),
  ('p', 'C/created', 'R', 'task.consult', json_object('task_id', 'C', 'parent_task_id', 'T'), 'now'),
  ('p', 'D/created', 'R2', 'task.consult', json_object('task_id', 'D', 'parent_task_id', 'T2'), 'now'),
  ('p', 'D/consult/finished', 'R2', 'task.consult_finished', json_object('task_id', 'D', 'status', 'CANCELLED'), 'now');
";

/// A specification whose id is so long that its questions' event id is shortened ([`child_id`]).
fn long_spec() -> String {
    "s".repeat(170)
}

/// The world with `unrelated` further events: of no run, of R and of R2, in kinds none of these reads names.
fn fill(conn: &Connection, unrelated: usize) -> R {
    migrate(conn, MIGRATIONS)?;
    // As every production connection is configured.
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
        true,
    )?;
    conn.execute_batch(WORLD)?;
    let spec = long_spec();
    conn.execute(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES (?1, 'p', printf('%.64c', '3'), 3)",
        [&spec],
    )?;
    conn.execute(
        "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
         VALUES ('p', ?1, 'R', 'spec.open_questions', json_object('spec_id', ?2, 'spec_revision', 3, 'questions', \
         json_array(json_object('id', 'Q-long', 'text', 'long'))), 'now')",
        params![child_id(&spec, "open_questions"), spec],
    )?;
    conn.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
         SELECT 'p', 'unrelated/' || i, CASE i % 3 WHEN 0 THEN NULL WHEN 1 THEN 'R' ELSE 'R2' END, \
           CASE i % 2 WHEN 0 THEN 'adapter.item' ELSE 'adapter.usage' END, \
           json_object('spec_id', 's1', 'review_id', 's1/review/1', 'task_id', 'T', 'i', i), 'now' FROM n",
        [i64::try_from(unrelated)?],
    )?;
    Ok(())
}

fn world(unrelated: usize) -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    fill(&conn, unrelated)?;
    Ok(conn)
}

/// The registered variant of that name; its absence is the caller's failure, not a compile error.
fn variant(name: &str) -> Option<ReadSql> {
    ReadSql::ALL.into_iter().find(|v| format!("{v:?}") == name)
}

/// `sql` with each run of white space as one space.
fn words(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// Every row `sql` gives for `args`, in order.
fn rows(conn: &Connection, sql: &str, args: &[Value]) -> R<Vec<Vec<Value>>> {
    let mut statement = conn.prepare(sql)?;
    let columns = statement.column_count();
    Ok(statement
        .query_map(params_from_iter(args), |r| {
            (0..columns).map(|i| r.get(i)).collect()
        })?
        .collect::<Result<_, _>>()?)
}

fn plan(conn: &Connection, sql: &str) -> R<Vec<String>> {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let nulls = vec![Value::Null; statement.parameter_count()];
    Ok(statement
        .query_map(params_from_iter(nulls), |r| r.get(3))?
        .collect::<Result<_, _>>()?)
}

/// The plan's lines that walk `events` (by its name or an alias this module's statements use) without an index search.
fn event_scans(plan: &[String]) -> Vec<&String> {
    plan.iter()
        .filter(|line| {
            ["events", "e", "x", "n", "c", "f"]
                .iter()
                .any(|t| *line == &format!("SCAN {t}") || line.starts_with(&format!("SCAN {t} ")))
        })
        .collect()
}

/// The closed list of Slice A and the plan line each statement must show (study 5.1 red 1). Every `ReadSql` variant has
/// its plan in `tests_kind_index::PLANS`. Both lists stand beside the register because read_sql.rs is ADR-044 D2's
/// whole-file template.
const READ_PLANS: &[(&str, &[&str])] = &[
    (
        "SpecQuestions",
        &["SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)"],
    ),
    (
        "SpecReviewRun",
        &["SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)"],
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
fn s2cp07a_read_plans_search_events_and_never_scan_them() -> R {
    let conn = world(N)?;
    let mut wrong = Vec::new();
    for qpsg in [false, true] {
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
            qpsg,
        )?;
        for (name, searches) in READ_PLANS {
            let Some(read) = variant(name) else {
                wrong.push(format!("qpsg={qpsg} {name}: not a variant of ReadSql::ALL"));
                continue;
            };
            let plan = plan(&conn, read.sql())?;
            println!("S2CP07A_PLAN qpsg={qpsg} {name}: {plan:?}");
            for scan in event_scans(&plan) {
                wrong.push(format!("qpsg={qpsg} {name}: {scan}"));
            }
            for search in *searches {
                if !plan.iter().any(|line| line == search) {
                    wrong.push(format!(
                        "qpsg={qpsg} {name}: no line {search:?} in {plan:?}"
                    ));
                }
            }
            if plan.iter().any(|line| line.contains("TEMP B-TREE")) {
                wrong.push(format!("qpsg={qpsg} {name}: sorts: {plan:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Study 5.1 red 2 for A1-A3: the registered text against the text it replaced, on the same store: the same rows in the
/// same order, the negatives included (a specification without questions, a review that is reported or not, another
/// run's process).
#[test]
fn s2cp07a_rewritten_reads_give_the_old_rows_in_the_old_order() -> R {
    let conn = world(N)?;
    let mut wrong = Vec::new();
    let mut found = std::collections::BTreeMap::<&str, usize>::new();
    let long = long_spec();
    let mut compare = |name: &'static str, old: (&str, Vec<Value>), new: Vec<Value>| -> R {
        let Some(read) = variant(name) else {
            wrong.push(format!("{name}: not a variant of ReadSql::ALL"));
            return Ok(());
        };
        if words(read.sql()) == words(old.0) {
            wrong.push(format!("{name}: still the old text"));
            return Ok(());
        }
        let (before, after) = (rows(&conn, old.0, &old.1)?, rows(&conn, read.sql(), &new)?);
        *found.entry(name).or_default() += before.len();
        if before != after {
            wrong.push(format!("{name} {new:?}: old {before:?}, new {after:?}"));
        }
        Ok(())
    };
    for spec in ["s1", "s2", long.as_str(), "absent"] {
        compare(
            "SpecQuestions",
            (OLD_SPEC_QUESTIONS, vec![text(QUESTIONS), text(spec)]),
            vec![text(&child_id(spec, "open_questions")), text(QUESTIONS)],
        )?;
    }
    for review in ["s1/review/1", "s1/review/2", "s2/review/1", "absent"] {
        compare(
            "SpecReviewRun",
            (OLD_SPEC_REVIEW_RUN, vec![text(OPENED), text(review)]),
            vec![text(&child_id(review, "opened")), text(OPENED)],
        )?;
    }
    // A report that names no review.
    compare(
        "SpecReviewRun",
        (OLD_SPEC_REVIEW_RUN, vec![text(OPENED), Value::Null]),
        vec![Value::Null, text(OPENED)],
    )?;
    for run in ["R", "R2", "absent"] {
        compare(
            "BaselineUnsettledOfRun",
            (
                OLD_BASELINE_UNSETTLED,
                vec![text(PROCESS), Value::Null, text(run), text(ENDED)],
            ),
            vec![text(run), text(PROCESS), text(ENDED)],
        )?;
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // Not vacuous: s1 and the long id have questions, three reviews are opened, R has two open processes and R2 one.
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        [
            ("BaselineUnsettledOfRun", 3),
            ("SpecQuestions", 2),
            ("SpecReviewRun", 3)
        ]
    );
    Ok(())
}

/// The functions on those reads, whatever text they run: the open questions, the review with its authors, a run's
/// baseline processes oldest first, and the project-wide read of the control loop, whose text and rows stay.
#[test]
fn s2cp07a_the_callers_read_what_they_read_before() -> R {
    let conn = world(N)?;
    let ids = |spec: &str| -> R<Vec<String>> {
        Ok(readiness::spec_questions(&conn, spec)?
            .into_iter()
            .map(|q| q.id)
            .collect())
    };
    assert_eq!(ids("s1")?, ["Q-1"]);
    assert_eq!(ids(&long_spec())?, ["Q-long"]);
    assert!(ids("s2")?.is_empty() && ids("absent")?.is_empty());

    let reported = readiness::review(&conn, "s1")?;
    assert!(reported.latest.is_some());
    // The authors are read through the run that opened the review: R's Commander.
    let mut commander = crate::verification::identity::Identities::default();
    commander.add_hoh("commander");
    commander.add_native("claude", "N-commander");
    assert_eq!(reported.authors, commander);
    assert!(readiness::review(&conn, "s2")?.latest.is_none());

    let processes = |project: Option<&str>, run: Option<&str>| -> R<Vec<String>> {
        Ok(baseline::unsettled(&conn, project, run)?
            .into_iter()
            .map(|p| format!("{} {} {:?} {:?}", p.run_id, p.process_id, p.pid, p.log))
            .collect())
    };
    let (p2, p3, p4) = (
        "R p2 Some(2) Some(\"l2\")",
        "R p3 Some(3) None",
        "R2 p4 Some(4) Some(\"l4\")",
    );
    assert_eq!(processes(None, Some("R"))?, [p2, p3]);
    assert_eq!(processes(None, Some("R2"))?, [p4]);
    assert!(processes(None, Some("absent"))?.is_empty());
    assert_eq!(baseline::unsettled_count(&conn, "R")?, 2);
    assert_eq!(processes(Some("p"), None)?, [p2, p4, p3]);
    assert_eq!(processes(Some("p"), Some("R"))?, [p2, p3]);
    assert!(processes(Some("other"), Some("R"))?.is_empty());
    assert_eq!(
        words(ReadSql::BaselineUnsettled.sql()),
        words(OLD_BASELINE_UNSETTLED),
        "the control loop's project-wide read keeps its text"
    );
    Ok(())
}

/// DC-S2CP07 R3 for A5: the consult lookups read their task's run only, so a consult event of no run, or of another run
/// than its task's, is refused by the audit every test commit runs (`questions::check_invariants`).
#[test]
fn s2cp07a_a_consult_event_outside_its_tasks_run_is_refused() -> R {
    consult::check_terminals(&world(0)?)?;
    let mut accepted = Vec::new();
    for (event, run) in [
        ("C/created", None),
        ("C/created", Some("R2")),
        ("D/created", None),
        ("D/consult/finished", None),
        ("D/consult/finished", Some("R")),
    ] {
        let conn = world(0)?;
        conn.execute(
            "UPDATE events SET run_id = ?2 WHERE event_id = ?1",
            params![event, run],
        )?;
        match consult::check_terminals(&conn) {
            Err(PersistError::IntegrityViolation(why))
                if why.contains("outside its task's run") => {}
            other => accepted.push(format!("{event} in run {run:?}: {other:?}")),
        }
    }
    assert!(accepted.is_empty(), "{accepted:#?}");
    Ok(())
}

/// The statements the product's functions really run, taken from SQLite's statement trace (CR-047's one observer, debug
/// builds only), then measured one by one with [`QueryStats`].
#[cfg(debug_assertions)]
mod traced {
    use super::*;
    use crate::persistence::get_run_trace::{self, Sink};
    use crate::persistence::pages::QueryStats;
    use crate::persistence::spec_review;
    use crate::persistence::writer::{self, Change, Commit, Ctx, StateCas};
    use crate::protocol::TaskState;
    use std::collections::{BTreeMap, BTreeSet};

    const OLD_IS_CHILD: &str = "SELECT EXISTS(SELECT 1 FROM events WHERE kind='task.consult' \
        AND json_extract(payload_json,'$.task_id')=?1)";
    const OLD_FINISHED: &str = "SELECT EXISTS(SELECT 1 FROM events WHERE kind='task.consult_finished' \
        AND json_extract(payload_json,'$.task_id')=?1)";
    const OLD_CAS: &str = "UPDATE tasks SET state = ?1, revision = revision + 1 WHERE task_id = ?2 \
        AND revision = ?3 AND state = ?4 AND NOT EXISTS(SELECT 1 FROM events WHERE kind='task.consult' \
        AND json_extract(payload_json,'$.task_id')=?2)";

    /// A traced connection on the world.
    fn traced_world(unrelated: usize) -> R<(Connection, Sink)> {
        let mut conn = Connection::open_in_memory()?;
        let sink = get_run_trace::install(&mut conn)?;
        fill(&conn, unrelated)?;
        Ok((conn, sink))
    }

    /// What `run` gives, and the distinct statements the traced connection ran meanwhile, in order.
    fn record<T>(sink: &Sink, what: &str, run: impl FnOnce() -> R<T>) -> R<(T, Vec<String>)> {
        let observer = get_run_trace::observe(what);
        let recording = sink.record(0, what);
        let out = run()?;
        drop(recording);
        let mut seen = BTreeSet::new();
        let statements = observer
            .take()
            .into_iter()
            .flat_map(|trace| trace.statements)
            .filter(|sql| !sql.starts_with("--") && seen.insert(sql.clone()))
            .collect::<Vec<_>>();
        assert!(!statements.is_empty(), "{what}: nothing was traced");
        Ok((out, statements))
    }

    /// The work of one execution of `sql` with `args`, rolled back.
    fn measure(conn: &Connection, sql: &str, args: &[Value]) -> R<QueryStats> {
        conn.execute_batch("SAVEPOINT measured")?;
        let mut statement = conn.prepare(sql)?;
        assert_eq!(statement.parameter_count(), args.len(), "{sql}");
        let mut found = statement.query(params_from_iter(args))?;
        while found.next()?.is_some() {}
        drop(found);
        let mut stats = QueryStats::default();
        stats.record_stmt(&statement);
        drop(statement);
        conn.execute_batch("ROLLBACK TO measured; RELEASE measured")?;
        Ok(stats)
    }

    /// A readiness or baseline statement's name and arguments in run `run` on specification `spec`; none for a
    /// statement this test does not know, which fails it. The arguments are the rewritten texts': the old texts of
    /// SpecQuestions and SpecReviewRun find no row with them and walk the whole table.
    fn known(sql: &str, run: &str, spec: &str) -> Option<(String, Vec<Value>)> {
        let Some(read) = ReadSql::ALL.into_iter().find(|v| v.sql() == sql) else {
            let inline = words(sql);
            return if inline
                .starts_with("SELECT project_id, state, revision, spec_id, resume_state FROM runs")
            {
                Some(("judged: the run".to_owned(), vec![text(run)]))
            } else if inline.starts_with("SELECT task_id, state, revision FROM tasks") {
                Some((
                    "judged: its tasks".to_owned(),
                    vec![text(run), text(spec), text("READINESS_NOT_MET")],
                ))
            } else if inline.starts_with("SELECT mode='BUILD'") {
                Some(("build_content_gaps: the mode".to_owned(), vec![text(run)]))
            } else {
                None
            };
        };
        let name = format!("{read:?}");
        let args = match name.as_str() {
            "ReadinessRevision" | "RevisionRequirements" | "ReviewSpecDigest" => vec![text(spec)],
            "RevisionCriteria" => vec![text(spec), text("REQ-1")],
            "SpecQuestions" => vec![text(&child_id(spec, "open_questions")), text(QUESTIONS)],
            "PlanTaskIds" => vec![text(run)],
            "PlanRequirements" => vec![text("T"), text(spec)],
            "PlanDependencies" => vec![text("T")],
            "SpecReviewOpened" => vec![text("spec_review.reported"), text(spec)],
            "SpecIdentities" => vec![text("reviewer")],
            "SpecReviewRun" => vec![text(&child_id("s1/review/1", "opened")), text(OPENED)],
            "SpecAuthors" => vec![text(run), text("p"), text(&"1".repeat(64))],
            "BaselineUnsettled" => vec![text(PROCESS), Value::Null, text(run), text(ENDED)],
            "BaselineUnsettledOfRun" => vec![text(run), text(PROCESS), text(ENDED)],
            _ => return None,
        };
        Some((name, args))
    }

    /// Each statement's work at N and at 16N.
    type Work = BTreeMap<String, (QueryStats, QueryStats)>;

    /// DC-S2CP07 R1 red 3: what grows with the unrelated events. `allowed` statements may; every other one's steps stay
    /// within 1.5 times plus a constant.
    fn growing(label: &str, work: &Work) -> BTreeSet<String> {
        let mut grown = BTreeSet::new();
        for (name, (small, big)) in work {
            println!(
                "S2CP07A_WORK {label} {name}: N={N} fullscan={} vm={}; 16N={} fullscan={} vm={}",
                small.fullscan_steps,
                small.vm_steps,
                16 * N,
                big.fullscan_steps,
                big.vm_steps
            );
            assert!(
                small.vm_steps > 0 && big.vm_steps > 0,
                "{label} {name}: ran"
            );
            if big.fullscan_steps != small.fullscan_steps
                || big.vm_steps > small.vm_steps * 3 / 2 + 250
            {
                grown.insert(name.clone());
            }
        }
        grown
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    /// The judgement's statements that scan a specification table (its key leads with the requirement's or the
    /// criterion's id): their work is the project's specification rows', not the events'.
    const SPECIFICATION_ROWS: [&str; 2] = ["RevisionCriteria", "RevisionRequirements"];

    /// Run `run`'s readiness step with nothing to change (readiness.rs `settle`: one judgement outside a write), its
    /// statements measured at N and 16N.
    fn settle_work(run: &str, spec: &str) -> R<Work> {
        let mut work = Work::new();
        for (big, unrelated) in [(false, N), (true, 16 * N)] {
            let (mut conn, sink) = traced_world(unrelated)?;
            let (changed, statements) = record(&sink, &format!("s2cp07a-settle-{run}"), || {
                Ok(readiness::settle(&mut conn, run, &Ctx::quiet())?)
            })?;
            assert!(!changed, "{run}'s readiness is settled");
            for sql in &statements {
                let (name, args) = known(sql, run, spec)
                    .ok_or_else(|| format!("{run}: unknown statement {sql}"))?;
                let stats = measure(&conn, sql, &args)?;
                let entry = work.entry(name).or_default();
                if big {
                    entry.1 = stats
                } else {
                    entry.0 = stats
                }
            }
        }
        Ok(work)
    }

    #[test]
    fn s2cp07a_the_settle_judgement_reads_events_by_index() -> R {
        for (run, spec) in [
            // With a review report: every read of the judgement.
            ("R", "s1"),
            // Without one: the judgement stops at the report.
            ("R2", "s2"),
        ] {
            let work = settle_work(run, spec)?;
            let grown = growing(run, &work);
            let scanning = |of: fn(&(QueryStats, QueryStats)) -> u64| -> BTreeSet<String> {
                work.iter()
                    .filter(|(_, stats)| of(stats) > 0)
                    .map(|(name, _)| name.clone())
                    .collect()
            };
            assert_eq!(
                grown,
                set(&[]),
                "{run}: the statements whose work grows with the unrelated events"
            );
            let expected = set(&SPECIFICATION_ROWS);
            assert_eq!(
                scanning(|s| s.0.fullscan_steps),
                expected,
                "{run}: full scans at N"
            );
            assert_eq!(
                scanning(|s| s.1.fullscan_steps),
                expected,
                "{run}: full scans at 16N"
            );
        }
        // The readiness reads slice A rewrote, and those CR-067's index serves, are in the judgement of a reported
        // specification.
        let reads = settle_work("R", "s1")?;
        for name in [
            "SpecQuestions",
            "SpecReviewRun",
            "SpecReviewOpened",
            "SpecIdentities",
            "SpecAuthors",
        ] {
            assert!(reads.contains_key(name), "{name}");
        }
        Ok(())
    }

    /// CR-067 decision 4: whether a run's specification review is due. R2's is, so both of its searches of `events` run to
    /// their end: no CURRENT report of s2, and no opened review of it with a task that has not ended.
    #[test]
    fn s2cp07b_the_review_due_read_does_not_grow_with_the_events() -> R {
        let mut work = Work::new();
        for (big, unrelated) in [(false, N), (true, 16 * N)] {
            let (conn, sink) = traced_world(unrelated)?;
            assert_eq!(spec_review::due(&conn, "R")?, None, "R's review reported");
            let (due, statements) = record(&sink, "s2cp07b-due", || {
                Ok(spec_review::due(&conn, "R2")?.map(|due| due.spec_id))
            })?;
            assert_eq!(due.as_deref(), Some("s2"));
            assert_eq!(statements.len(), 1, "{statements:?}");
            let args = [text("R2"), text(spec_review::REPORTED), text(OPENED)];
            let stats = measure(&conn, &statements[0], &args)?;
            let entry = work.entry("SpecReviewDue".to_owned()).or_default();
            if big {
                entry.1 = stats
            } else {
                entry.0 = stats
            }
        }
        assert_eq!(growing("due(R2)", &work), set(&[]), "grows with the events");
        for (name, (small, big)) in &work {
            assert_eq!(
                (small.fullscan_steps, big.fullscan_steps),
                (0, 0),
                "{name}: full scans"
            );
        }
        Ok(())
    }

    /// CR-067 decision 4: the consult lookups stay on their run's index at the product's schemas 7 and 8, so they name no
    /// index (naming the kind index would lose `run_id`).
    #[test]
    fn s2cp07b_the_consult_lookups_search_their_run_at_schemas_7_and_8() -> R {
        let (conn, sink) = traced_world(0)?;
        let ((), lookups) = record(&sink, "s2cp07b-consult", || {
            assert!(consult::is_child(&conn, "D")? && consult::finished(&conn, "D")?);
            Ok(())
        })?;
        assert_eq!(lookups.len(), 2, "{lookups:?}");
        let mut wrong = Vec::new();
        for version in [7, 8] {
            let conn = tests_kind_index::product_schema(version)?;
            for qpsg in [false, true] {
                for (name, sql) in ["ConsultChild", "ConsultFinished"].iter().zip(&lookups) {
                    let found = tests_kind_index::reads(&conn, qpsg, sql)?;
                    println!("S2CP07B_PLAN schema={version} qpsg={qpsg} {name}: {found:?}");
                    if found
                        != [
                            "SCAN CONSTANT ROW",
                            "SEARCH events USING INDEX events_run_kind (run_id=? AND kind=?)",
                            "SEARCH tasks USING INDEX sqlite_autoindex_tasks_1 (task_id=?)",
                        ]
                    {
                        wrong.push(format!("schema {version} qpsg={qpsg} {name}: {found:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        Ok(())
    }

    #[test]
    fn s2cp07a_a_runs_unsettled_baseline_read_does_not_grow_with_the_events() -> R {
        let mut work = Work::new();
        let mut regression = Vec::new();
        for (big, unrelated) in [(false, N), (true, 16 * N)] {
            let (conn, sink) = traced_world(unrelated)?;
            let (count, statements) = record(&sink, "s2cp07a-unsettled", || {
                Ok(baseline::unsettled_count(&conn, "R")?)
            })?;
            assert_eq!(count, 2);
            assert_eq!(statements.len(), 1, "{statements:?}");
            let (name, args) = known(&statements[0], "R", "s1").ok_or("unknown statement")?;
            let stats = measure(&conn, &statements[0], &args)?;
            let entry = work.entry(name).or_default();
            if big {
                entry.1 = stats
            } else {
                entry.0 = stats
            }
            // getRun's regression judgement reads the same statement and scans events in no other one.
            let (_, ran) = record(&sink, "s2cp07a-regression", || {
                Ok(baseline::regression(&conn, "R")?)
            })?;
            if !ran.contains(&statements[0]) {
                regression.push("it does not read the per-run statement".to_owned());
            }
            for sql in &ran {
                for scan in event_scans(&plan(&conn, sql)?) {
                    regression.push(format!("{scan} in {}", words(sql)));
                }
            }
        }
        let grown = growing("unsettled(R)", &work);
        assert!(
            grown.is_empty(),
            "grows with the unrelated events: {grown:?}"
        );
        for (name, (small, big)) in &work {
            assert_eq!(
                (small.fullscan_steps, big.fullscan_steps),
                (0, 0),
                "{name}: full scans"
            );
        }
        assert!(
            regression.is_empty(),
            "baseline::regression: {regression:#?}"
        );
        Ok(())
    }

    /// While alive, this thread's commits skip the test builds' per-commit audit, which scans `events` by kind: what is
    /// traced is the product's write path (as `public::tests::ProductTiming`).
    struct ProductOnly;

    impl ProductOnly {
        fn start() -> Self {
            writer::TIMING_WITHOUT_TEST_INVARIANTS.with(|skip| skip.set(true));
            ProductOnly
        }
    }

    impl Drop for ProductOnly {
        fn drop(&mut self) {
            writer::TIMING_WITHOUT_TEST_INVARIANTS.with(|skip| skip.set(false));
        }
    }

    /// The statements of one commit that moves Task `task` (READY at revision 0) to LEASED, from its first write to its
    /// end.
    fn cas_statements(conn: &mut Connection, sink: &Sink, task: &str) -> R<Vec<String>> {
        let ctx = Ctx::quiet();
        let _product = ProductOnly::start();
        let tx = writer::begin(conn, &ctx)?;
        let ((), statements) = record(sink, &format!("s2cp07a-cas-{task}"), || {
            let commit = Commit {
                cas: vec![StateCas {
                    id: task.to_owned(),
                    expected_revision: 0,
                    change: Change::Task(TaskState::Leased),
                }],
                ..Commit::default()
            };
            writer::write(&tx, &commit, &ctx)?;
            writer::commit(tx, &ctx)?;
            Ok(())
        })?;
        Ok(statements)
    }

    /// The consult lookups and the state updates among `statements`, with the arguments of a next move of `task`.
    fn cas_args(statements: &[String], task: &str) -> Vec<(String, Vec<Value>)> {
        statements
            .iter()
            .filter_map(|sql| {
                let update = sql.starts_with("UPDATE tasks SET state");
                let args = match (update, sql.matches("?4").count()) {
                    (true, 0) => vec![text("RUNNING"), text(task), Value::Integer(1)],
                    (true, _) => vec![
                        text("RUNNING"),
                        text(task),
                        Value::Integer(1),
                        text("LEASED"),
                    ],
                    (false, _) if sql.contains("'task.consult") => vec![text(task)],
                    (false, _) => return None,
                };
                Some((sql.clone(), args))
            })
            .collect()
    }

    /// DC-S2CP07 R1 red 4: the commit of one Task compare-and-set, its consult lookups included, walks no table of the
    /// history, for a task of the plan and for a consult child.
    #[test]
    fn s2cp07a_one_task_cas_commit_scans_no_events() -> R {
        let mut wrong = Vec::new();
        for (task, lookups) in [("T", 1), ("C", 2)] {
            let mut work = Work::new();
            for (big, unrelated) in [(false, N), (true, 16 * N)] {
                let (mut conn, sink) = traced_world(unrelated)?;
                let statements = cas_statements(&mut conn, &sink, task)?;
                assert_eq!(
                    statements.last().map(String::as_str),
                    Some("COMMIT"),
                    "the whole commit was traced"
                );
                for sql in &statements {
                    if !["SELECT", "INSERT", "UPDATE", "DELETE", "WITH"]
                        .iter()
                        .any(|verb| sql.starts_with(verb))
                        || !sql.contains("events")
                    {
                        continue;
                    }
                    for scan in event_scans(&plan(&conn, sql)?) {
                        wrong.push(format!(
                            "{task}, {unrelated} events: {scan} in {}",
                            words(sql)
                        ));
                    }
                }
                let measured = cas_args(&statements, task);
                let consults = measured
                    .iter()
                    .filter(|(sql, _)| sql.starts_with("SELECT"))
                    .count();
                assert_eq!(
                    (consults, measured.len()),
                    (lookups, lookups + 1),
                    "{task}: its consult lookups and its one update: {statements:#?}"
                );
                for (sql, args) in measured {
                    let stats = measure(&conn, &sql, &args)?;
                    let entry = work.entry(words(&sql)).or_default();
                    if big {
                        entry.1 = stats
                    } else {
                        entry.0 = stats
                    }
                }
            }
            for name in growing(task, &work) {
                wrong.push(format!("{task}: grows with the unrelated events: {name}"));
            }
            for (name, (small, big)) in &work {
                if (small.fullscan_steps, big.fullscan_steps) != (0, 0) {
                    wrong.push(format!(
                        "{task}: {} and {} full scan steps: {name}",
                        small.fullscan_steps, big.fullscan_steps
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        Ok(())
    }

    /// Study 5.1 red 2 for A4 and A5: the traced texts against the texts they replaced, for every task of the world: a
    /// consult child in its run, another run's consult, a finished one, and a task that is no child.
    #[test]
    fn s2cp07a_the_consult_lookups_and_the_task_cas_match_the_old_texts() -> R {
        let (mut conn, sink) = traced_world(N)?;
        let of_task = cas_statements(&mut conn, &sink, "T")?;
        let of_child = cas_statements(&mut conn, &sink, "C")?;
        let only = |statements: &[String], found: &dyn Fn(&str) -> bool| -> R<String> {
            match statements.iter().filter(|s| found(s)).collect::<Vec<_>>()[..] {
                [one] => Ok(one.clone()),
                ref other => Err(format!("expected one statement, got {other:?}").into()),
            }
        };
        let is_lookup = |sql: &str| sql.starts_with("SELECT") && sql.contains("'task.consult'");
        let is_child = only(&of_task, &is_lookup)?;
        assert_eq!(only(&of_child, &is_lookup)?, is_child);
        let finished = only(&of_child, &|sql| {
            sql.starts_with("SELECT") && sql.contains("'task.consult_finished'")
        })?;
        let cas = only(&of_task, &|sql| sql.starts_with("UPDATE tasks SET state"))?;
        let mut wrong = Vec::new();
        for (name, old, new) in [
            ("is_child", OLD_IS_CHILD, &is_child),
            ("finished", OLD_FINISHED, &finished),
            ("the Task compare-and-set", OLD_CAS, &cas),
        ] {
            if words(old) == words(new) {
                wrong.push(format!("{name}: still the old text"));
            }
        }
        // The text without its own consult test never runs for a child: `move_task` takes the child's move.
        if of_child.contains(&cas) {
            wrong.push("a consult child's move ran the Task compare-and-set".to_owned());
        }
        let mut answers = Vec::new();
        for task in ["T", "T2", "C", "D", "absent"] {
            for (name, old, new) in [
                ("is_child", OLD_IS_CHILD, &is_child),
                ("finished", OLD_FINISHED, &finished),
            ] {
                let (before, after) = (
                    rows(&conn, old, &[text(task)])?,
                    rows(&conn, new, &[text(task)])?,
                );
                if before == [[Value::Integer(1)]] {
                    answers.push(format!("{name}({task})"));
                }
                if before != after {
                    wrong.push(format!("{name}({task}): old {before:?}, new {after:?}"));
                }
            }
            assert_eq!(
                rows(&conn, OLD_IS_CHILD, &[text(task)])? == [[Value::Integer(1)]],
                consult::is_child(&conn, task)?,
                "{task}"
            );
            assert_eq!(
                rows(&conn, OLD_FINISHED, &[text(task)])? == [[Value::Integer(1)]],
                consult::finished(&conn, task)?,
                "{task}"
            );
        }
        assert_eq!(answers, ["is_child(C)", "is_child(D)", "finished(D)"]);
        // The update of a task that is no child: the same rows changed and left, at its revision and state and beside them.
        for (task, revision, state) in [
            ("T", 1, "LEASED"),
            ("T", 0, "LEASED"),
            ("T", 1, "READY"),
            ("T2", 0, "RUNNING"),
            ("absent", 0, "READY"),
        ] {
            let after = |sql: &str| -> R<(usize, Vec<Vec<Value>>)> {
                conn.execute_batch("SAVEPOINT compared")?;
                let changed = conn.execute(sql, params!["BLOCKED", task, revision, state])?;
                let left = rows(
                    &conn,
                    "SELECT task_id, state, revision FROM tasks ORDER BY task_id",
                    &[],
                )?;
                conn.execute_batch("ROLLBACK TO compared; RELEASE compared")?;
                Ok((changed, left))
            };
            let (old, new) = (after(OLD_CAS)?, after(&cas)?);
            if old != new {
                wrong.push(format!(
                    "the update of {task} at {revision} {state}: old {old:?}, new {new:?}"
                ));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        Ok(())
    }
}
