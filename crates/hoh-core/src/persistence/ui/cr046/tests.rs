//! CR-046 proofs: the N/16N plan, live/backfill equivalence and the named tests of its section 8.2.
//! Self-test, not acceptance.
use super::super::super::pages::QueryStats;
use super::super::super::query_sql::{REGISTER, StmtId};
use super::super::baseline::activity_current;
use super::super::{backfill, begin_new_generation, inserted, status};
use crate::ids::child_id;
use crate::persistence::ui_projection::{UiServingIndexStatus, read_in_tx_counted};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn cr046_rev1_activity_current_is_bool_only() {
    assert_eq!(activity_current(&Value::Bool(true)), 1);
    assert_eq!(activity_current(&Value::Bool(false)), 0);
    assert_eq!(
        activity_current(&json!(0.0)),
        1,
        "JSON 0.0 is not bool false"
    );
    assert_eq!(activity_current(&json!(0)), 1);
    assert_eq!(activity_current(&Value::Null), 1);
    assert_eq!(activity_current(&json!({})["current"]), 1);
}

#[test]
fn cr046_rev1_empty_store_005_reaches_index_ready() -> R {
    let mut conn = Connection::open_in_memory()?;
    assert_eq!(
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?,
        6
    );
    let ready = status(&conn)?;
    assert!(ready.index_ready, "empty 005 generation must already serve");
    assert_eq!(
        (
            ready.generation,
            ready.indexed_through,
            ready.target_watermark
        ),
        (1, 0, 0)
    );
    let version: i64 = conn.query_row(
        "SELECT access_version FROM ui_index_generations WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(version, 5);
    let again = backfill(&mut conn, &crate::persistence::writer::Ctx::quiet())?;
    assert!(again.index_ready);
    assert_eq!(
        again.generation, 1,
        "early return must not open another generation"
    );
    assert_eq!(again.indexed_through, 0);
    for path in REGISTER.iter() {
        if matches!(
            path.id,
            StmtId::ServingGeneration
                | StmtId::GenerationAdvance
                | StmtId::LiveGenerationAdvance
                | StmtId::GenerationReady
        ) {
            assert!(
                path.sql.contains("access_version=5"),
                "{:?} still compares access_version=4",
                path.id
            );
            assert!(!path.sql.contains("access_version=4"));
        }
    }
    let create = REGISTER
        .iter()
        .find(|p| p.id == StmtId::GenerationCreate)
        .unwrap();
    assert!(create.sql.contains(",5,"), "{}", create.sql);
    assert!(!create.sql.contains(",4,"));
    Ok(())
}

#[test]
fn cr046_rev1_rebuilding_skips_facts_and_lower_h_errors() -> R {
    let conn = db()?;
    add_run(&conn, "r0")?;
    finish_winner(&conn, "r0", "c0", 1)?;
    conn.execute_batch("BEGIN")?;
    let max = crate::persistence::commands::max_seq(&conn)?;
    let err = read_in_tx_counted(&conn, "r0", "p", max - 1, 0, &mut QueryStats::default());
    assert!(
        matches!(err, Err(crate::persistence::PersistError::IntegrityViolation(ref m)) if m.contains("H equal")),
        "{err:?}"
    );
    conn.execute(
        "UPDATE ui_index_generations SET active=0,index_ready=0 WHERE generation=1",
        [],
    )?;
    let mut stats = QueryStats::default();
    let ui = read_in_tx_counted(&conn, "r0", "p", max, 0, &mut stats)?;
    assert!(matches!(
        ui.index_status,
        UiServingIndexStatus::Rebuilding {
            generation: None,
            indexed_through: None
        }
    ));
    assert!(ui.baseline.commit.is_none() && ui.baseline.source.is_none());
    assert!(ui.run_baseline.is_none());
    assert!(ui.last_activity.is_none());
    assert!(ui.task.is_none());
    let wire = serde_json::to_value(&ui)?;
    assert_eq!(wire["baseline"], json!({"commit":null,"source":null}));
    for field in ["run_baseline", "last_activity", "task"] {
        assert!(wire[field].is_null(), "{field}");
    }
    assert!(ui.spec.is_some());
    assert_eq!(
        stats.statements, 3,
        "watermark + spec + serving, no fact query"
    );
    assert_eq!(stats.fullscan_steps, 0);
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}

/// CR046-403: an active ready generation that has not indexed through H does not serve H.
#[test]
fn cr046_403_active_ready_index_behind_h_reads_as_rebuilding() -> R {
    let conn = db()?;
    add_run(&conn, "r0")?;
    finish_winner(&conn, "r0", "c0", 1)?;
    conn.execute_batch("BEGIN")?;
    let max = crate::persistence::commands::max_seq(&conn)?;
    let ready = status(&conn)?;
    assert!(
        ready.index_ready && ready.indexed_through == max,
        "{ready:?}"
    );
    let mut stats = QueryStats::default();
    let ui = read_in_tx_counted(&conn, "r0", "p", max, 0, &mut stats)?;
    assert!(
        ui.baseline.commit.is_some(),
        "fixture serves H while indexed through H"
    );
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1 WHERE generation=?2 AND active=1 AND index_ready=1",
        params![max - 1, ready.generation],
    )?;
    let behind = status(&conn)?;
    assert!(
        behind.index_ready && behind.indexed_through == max - 1,
        "{behind:?}"
    );
    let mut stats = QueryStats::default();
    let ui = read_in_tx_counted(&conn, "r0", "p", max, 0, &mut stats)?;
    let wire = serde_json::to_value(&ui)?;
    assert_eq!(
        wire["index_status"],
        json!({"state":"rebuilding","generation":null,"indexed_through":null}),
        "{wire}"
    );
    assert_eq!(wire["baseline"], json!({"commit":null,"source":null}));
    for field in ["run_baseline", "last_activity", "task"] {
        assert!(wire[field].is_null(), "{field}: {wire}");
    }
    assert_eq!(
        stats.statements, 3,
        "watermark + spec + serving, no fact query"
    );
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}

#[test]
fn cr046_rev1_live_equals_backfill_on_the_review_sequences() -> R {
    let mut conn = db()?;
    // B1: B is accepted later and completed first, so B wins; completing A later does not.
    add_run(&conn, "a")?;
    add_run(&conn, "b")?;
    prepare(&conn, "a", "ca", 1)?;
    prepare(&conn, "b", "cb", 2)?;
    ev(
        &conn,
        Some("a"),
        "a/frozen",
        "candidate.frozen",
        frozen("ca", &[]),
    )?;
    ev(
        &conn,
        Some("a"),
        "a/round",
        "verification.round_opened",
        round("a", "ca"),
    )?;
    let a_accept = ev(
        &conn,
        Some("a"),
        "a/accepted",
        "candidate.accepted",
        accepted("ca"),
    )?;
    ev(
        &conn,
        Some("b"),
        "b/frozen",
        "candidate.frozen",
        frozen("cb", &[]),
    )?;
    ev(
        &conn,
        Some("b"),
        "b/round",
        "verification.round_opened",
        round("b", "cb"),
    )?;
    let b_accept = ev(
        &conn,
        Some("b"),
        "b/accepted",
        "candidate.accepted",
        accepted("cb"),
    )?;
    let b_done = ev(
        &conn,
        Some("b"),
        "b/result",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    assert_eq!(winner(&conn, 1, b_done)?.unwrap().0, "b");
    let a_done = ev(
        &conn,
        Some("a"),
        "a/result",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    let after_a = winner(&conn, 1, a_done)?.unwrap();
    assert_eq!(
        after_a.0, "b",
        "later completion must not beat a higher accepted_seq"
    );
    assert_eq!(after_a.3, b_accept);
    let facts_before_repeat: i64 = conn.query_row(
        "SELECT count(*) FROM ui_project_baseline_facts WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    ev(
        &conn,
        Some("b"),
        "b/result-2",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    let facts_after_repeat: i64 = conn.query_row(
        "SELECT count(*) FROM ui_project_baseline_facts WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        facts_before_repeat, facts_after_repeat,
        "duplicate COMPLETED is idempotent"
    );

    // B2/B3: NULL-run INVALID of the winner falls back; INVALID of a non-winner writes nothing;
    // INVALID of the last winner writes an all-NULL fact. Both also publish the evidence row.
    evidence_row(&conn, "eb", "cb", "b")?;
    evidence_row(&conn, "ea", "ca", "a")?;
    add_candidate(&conn, "a", "cz", 9)?;
    evidence_row(&conn, "ez", "cz", "a")?;
    let pubs_before: i64 = conn.query_row(
        "SELECT count(*) FROM ui_evidence_publications WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    let facts_before_noise = facts_after_repeat;
    ev(
        &conn,
        None,
        "ez/recorded",
        "evidence.recorded",
        json!({"evidence_id":"ez","outcome":"INVALID","deferred_rows":false}),
    )?;
    let facts_after_noise: i64 = conn.query_row(
        "SELECT count(*) FROM ui_project_baseline_facts WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        facts_before_noise, facts_after_noise,
        "INVALID of a non-winner writes no fact"
    );
    ev(
        &conn,
        None,
        "eb/recorded",
        "evidence.recorded",
        json!({"evidence_id":"eb","outcome":"INVALID","deferred_rows":false}),
    )?;
    assert_eq!(
        winner(&conn, 1, crate::persistence::commands::max_seq(&conn)?)?
            .unwrap()
            .0,
        "a"
    );
    ev(
        &conn,
        None,
        "ea/recorded",
        "evidence.recorded",
        json!({"evidence_id":"ea","outcome":"INVALID","deferred_rows":false}),
    )?;
    let null_fact: i64 = conn.query_row(
        "SELECT count(*) FROM ui_project_baseline_facts WHERE generation=1 AND run_id IS NULL AND candidate_id IS NULL",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(null_fact, 1, "full invalidation writes one all-NULL fact");
    assert!(winner(&conn, 1, crate::persistence::commands::max_seq(&conn)?)?.is_none());
    let pubs: i64 = conn.query_row(
        "SELECT count(*) FROM ui_evidence_publications WHERE generation=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        pubs,
        pubs_before + 3,
        "INVALID stacks a publication and a baseline change"
    );

    // Frozen in the same run: accepted C1, then C2 supersedes it and never accepts.
    add_run(&conn, "c")?;
    prepare(&conn, "c", "c1", 3)?;
    add_candidate(&conn, "c", "c2", 4)?;
    ev(
        &conn,
        Some("c"),
        "c/frozen-1",
        "candidate.frozen",
        frozen("c1", &[]),
    )?;
    ev(
        &conn,
        Some("c"),
        "c/round-1",
        "verification.round_opened",
        round("c", "c1"),
    )?;
    ev(
        &conn,
        Some("c"),
        "c/accepted",
        "candidate.accepted",
        accepted("c1"),
    )?;
    ev(
        &conn,
        Some("c"),
        "c/frozen-2",
        "candidate.frozen",
        frozen("c2", &["c1"]),
    )?;
    ev(
        &conn,
        Some("c"),
        "c/round-2",
        "verification.round_opened",
        round("c", "c2"),
    )?;
    let c_done = ev(
        &conn,
        Some("c"),
        "c/result",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    assert!(
        winner(&conn, 1, c_done)?.is_none(),
        "superseded accept is not a baseline"
    );
    let c_state: String = conn.query_row(
        "SELECT candidate_id||':'||candidate_state||':'||completed FROM ui_project_baseline_runs WHERE generation=1 AND run_id='c'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(c_state, "c2:VERIFYING:1");

    // Stale reasons on a fresh winner.
    add_run(&conn, "d")?;
    prepare(&conn, "d", "cd", 5)?;
    ev(
        &conn,
        Some("d"),
        "d/frozen",
        "candidate.frozen",
        frozen("cd", &[]),
    )?;
    ev(
        &conn,
        Some("d"),
        "d/round",
        "verification.round_opened",
        round("d", "cd"),
    )?;
    let d_accept = ev(
        &conn,
        Some("d"),
        "d/accepted",
        "candidate.accepted",
        accepted("cd"),
    )?;
    let d_done = ev(
        &conn,
        Some("d"),
        "d/result",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    assert_eq!(winner(&conn, 1, d_done)?.unwrap().3, d_accept);
    ev(
        &conn,
        Some("d"),
        "d/stale-unrecoverable",
        "candidate.stale",
        json!({"candidate_id":"cd","reason":"evidence_unrecoverable"}),
    )?;
    assert_eq!(
        winner(&conn, 1, crate::persistence::commands::max_seq(&conn)?)?
            .unwrap()
            .0,
        "d",
        "evidence_unrecoverable leaves ACCEPTED in place"
    );
    ev(
        &conn,
        Some("d"),
        "d/stale-spec",
        "candidate.stale",
        json!({"candidate_id":"cd","reason":"spec_changed"}),
    )?;
    assert!(
        winner(&conn, 1, crate::persistence::commands::max_seq(&conn)?)?.is_none(),
        "spec_changed is SupersededOrStale and drops the winner"
    );
    let d_state: String = conn.query_row(
        "SELECT candidate_state||':'||CASE WHEN accepted_seq IS NULL THEN 'null' ELSE 'set' END FROM ui_project_baseline_runs WHERE generation=1 AND run_id='d'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(d_state, "STALE:null");

    // Baseline processes: 0→1→2→1→0, then an end with no start does not go negative.
    let p1 = child_id("a", "baseline/process/1/n");
    let p2 = child_id("a", "baseline/process/2/n");
    let s1 = ev(
        &conn,
        Some("a"),
        &p1,
        "run.baseline_process",
        json!({"process": p1}),
    )?;
    let s2 = ev(
        &conn,
        Some("a"),
        &p2,
        "run.baseline_process",
        json!({"process": p2}),
    )?;
    let e1 = ev(
        &conn,
        Some("a"),
        &child_id(&p1, "ended"),
        "run.baseline_process_ended",
        json!({"process": p1}),
    )?;
    let e2 = ev(
        &conn,
        Some("a"),
        &child_id(&p2, "ended"),
        "run.baseline_process_ended",
        json!({"process": p2}),
    )?;
    assert_eq!(counts_at(&conn, 1, &[s1, s2, e1, e2])?, vec![1, 2, 1, 0]);
    let bogus = "missing-process";
    let bad = ev(
        &conn,
        Some("a"),
        &child_id(bogus, "ended"),
        "run.baseline_process_ended",
        json!({"process": bogus}),
    )?;
    assert!(
        conn.query_row(
            "SELECT count(*) FROM ui_run_baseline_process_facts WHERE generation=1 AND seq=?1",
            [bad],
            |r| r.get::<_, i64>(0),
        )? == 0,
        "an end without a start does not decrement"
    );
    let effective: i64 = conn.query_row(
        "SELECT effective FROM ui_event_index WHERE generation=1 AND seq=?1",
        [bad],
        |r| r.get(0),
    )?;
    assert_eq!(effective, 0);
    let diagnostics: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND payload_json LIKE '%baseline_process_end_not_effective%'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(diagnostics, 1);

    // current=false is stored and is not the last activity. NULL run_id is skipped.
    let cur = ev(
        &conn,
        Some("a"),
        "a/act-1",
        "public.activity",
        json!({"current": true, "activity": "work", "role": "qa"}),
    )?;
    let stale = ev(
        &conn,
        Some("a"),
        "a/act-0",
        "public.activity",
        json!({"current": false, "activity": "old", "role": "qa"}),
    )?;
    ev(
        &conn,
        Some("a"),
        "a/use-0",
        "public.usage",
        json!({"current": false, "activity": "usage"}),
    )?;
    ev(
        &conn,
        None,
        "late/act",
        "public.activity",
        json!({"current": true, "activity": "late"}),
    )?;
    let stored: Vec<(i64, i64)> = conn
        .prepare("SELECT current, seq FROM ui_run_last_activity_facts WHERE generation=1 AND run_id='a' ORDER BY seq")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    assert!(stored.contains(&(1, cur)) && stored.contains(&(0, stale)));
    let late: i64 = conn.query_row(
        "SELECT count(*) FROM ui_run_last_activity_facts WHERE generation=1 AND seq=(SELECT seq FROM events WHERE event_id='late/act')",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(late, 0, "null-run activity is not stored");

    let _ = (a_accept, a_done);
    let live = snapshot(&conn, 1)?;
    let max = crate::persistence::commands::max_seq(&conn)?;
    begin_new_generation(&conn, 1, max)?;
    let mut rebuilt = backfill(&mut conn, &crate::persistence::writer::Ctx::quiet())?;
    let mut spins = 0;
    while !rebuilt.index_ready {
        let prev = rebuilt.indexed_through;
        rebuilt = backfill(&mut conn, &crate::persistence::writer::Ctx::quiet())?;
        spins += 1;
        assert!(spins < 30 && rebuilt.indexed_through >= prev, "{rebuilt:?}");
    }
    let back = snapshot(&conn, rebuilt.generation)?;
    assert_eq!(
        back, live,
        "live rows must equal the backfill of the same events"
    );
    eprintln!(
        "CR046_EQ live_gen=1 backfill_gen={} rows={} spins={spins}",
        rebuilt.generation,
        live.len()
    );
    Ok(())
}

#[test]
fn cr046_rev2_seven_axis_n_over_16n() -> R {
    let axes = [
        ("completed_runs", Axis::Completed),
        ("non_completed_runs", Axis::NonCompleted),
        ("baseline_processes", Axis::Processes),
        ("current0_activity", Axis::CurrentZero),
        ("invalidated_candidates", Axis::Invalidated),
        ("generations", Axis::Generations),
        ("write_side", Axis::WriteSide),
    ];
    for (name, axis) in axes {
        let small = measure(name, axis, 16)?;
        let large = measure(name, axis, 256)?;
        let ratio = large.vm as f64 / small.vm as f64;
        eprintln!(
            "CR046_AXIS axis={name} n16=16 vm16={} st16={} fs16={} comp16={} n256=256 vm256={} st256={} fs256={} comp256={} ratio={ratio:.4}",
            small.vm,
            small.statements,
            small.fullscan,
            small.compiled,
            large.vm,
            large.statements,
            large.fullscan,
            large.compiled,
        );
        assert!(
            small.statements > 0 && large.statements as f64 / small.statements as f64 <= 1.5,
            "{name} statement growth"
        );
        assert_eq!(small.fullscan, 0, "{name} N fullscan");
        assert_eq!(large.fullscan, 0, "{name} 16N fullscan");
        assert_eq!(small.compiled, 0, "{name} N compiled");
        assert_eq!(large.compiled, 0, "{name} 16N compiled");
        assert!(small.vm > 0 && large.vm > 0, "{name}");
        assert!(
            ratio <= 1.5,
            "{name} ratio {ratio} ({} -> {})",
            small.vm,
            large.vm
        );
    }
    super::super::super::query_sql::assert_cr046_maintenance_registered();
    Ok(())
}

#[derive(Clone, Copy)]
enum Axis {
    Completed,
    NonCompleted,
    Processes,
    CurrentZero,
    Invalidated,
    Generations,
    WriteSide,
}

struct Sample {
    vm: u64,
    fullscan: u64,
    statements: u64,
    compiled: u64,
}

fn measure(name: &str, axis: Axis, n: usize) -> R<Sample> {
    let mut conn = db()?;
    add_run(&conn, "r0")?;
    finish_winner(&conn, "r0", "c0", 1)?;
    ev(
        &conn,
        Some("r0"),
        "r0/baseline",
        "run.baseline",
        json!({"root": true}),
    )?;
    ev(
        &conn,
        Some("r0"),
        &child_id("r0", "baseline/commands"),
        "run.baseline",
        json!({"commands": []}),
    )?;
    ev(
        &conn,
        Some("r0"),
        "r0/act",
        "public.activity",
        json!({"current": true, "activity": "work", "role": "qa"}),
    )?;
    match axis {
        Axis::Completed => add_completed(&conn, 1, n, true)?,
        Axis::NonCompleted => add_completed(&conn, 1, n, false)?,
        Axis::Processes => add_processes(&conn, n)?,
        Axis::CurrentZero => add_stale_activity(&conn, n)?,
        Axis::Invalidated => add_invalidated(&conn, n)?,
        Axis::Generations => add_generations(&conn, n)?,
        Axis::WriteSide => {
            add_completed(&conn, 1, n, true)?;
            evidence_row(&conn, "e-write", "c0", "r0")?;
        }
    }
    if matches!(axis, Axis::WriteSide) {
        write_sample(&mut conn)
    } else {
        let sample = read_sample(&conn)?;
        assert!(
            sample.statements >= 3,
            "{name} n={n} statements {}",
            sample.statements
        );
        Ok(sample)
    }
}

fn read_sample(conn: &Connection) -> R<Sample> {
    conn.execute_batch("BEGIN")?;
    let max = crate::persistence::commands::max_seq(conn)?;
    let _ = read_in_tx_counted(conn, "r0", "p", max, 0, &mut QueryStats::default())?;
    let mut stats = QueryStats::default();
    let ui = read_in_tx_counted(conn, "r0", "p", max, 0, &mut stats)?;
    assert!(
        ui.baseline.commit.is_some(),
        "subject run lost its project winner"
    );
    conn.execute_batch("ROLLBACK")?;
    Ok(Sample {
        vm: stats.vm_steps,
        fullscan: stats.fullscan_steps,
        statements: stats.statements,
        compiled: stats.compiled_statements,
    })
}

fn write_sample(conn: &mut Connection) -> R<Sample> {
    // Warm and measured batches take the SAME production writer route and cache, on one connection.
    // Each has its own immutable identities, but the same kinds and statement execution counts.
    let cold = real_maintenance_batch(conn, "warm")?;
    let measured = real_maintenance_batch(conn, "measured")?;
    assert!(cold.stats.statements > 10);
    assert_eq!(
        cold.by_id, measured.by_id,
        "same maintenance paths must execute in both batches"
    );
    eprintln!(
        "CR046_WRITE actual_registered_maintenance={:?}",
        measured.by_id
    );
    Ok(Sample {
        vm: measured.stats.vm_steps,
        fullscan: measured.stats.fullscan_steps,
        statements: measured.stats.statements,
        compiled: measured.stats.compiled_statements,
    })
}

fn real_maintenance_batch(
    conn: &mut Connection,
    name: &str,
) -> R<super::super::super::query_sql::counted::Totals> {
    use super::super::super::query_sql::counted::Capture;
    use crate::kinds::ProducedEventKind;
    use crate::persistence::writer::{self, Change, Commit, Ctx, Intent, NewEvent, StateCas};
    use crate::protocol::RunState;
    let run = format!("write-{name}");
    let c1 = format!("{run}-c1");
    let c2 = format!("{run}-c2");
    let evidence = format!("{run}-invalid");
    let evidence_c1 = format!("{run}-invalid-c1");
    add_run(conn, &run)?;
    prepare(conn, &run, &c1, 1001)?;
    add_candidate(conn, &run, &c2, 1002)?;
    evidence_row(conn, &evidence, &c2, &run)?;
    evidence_row(conn, &evidence_c1, &c1, &run)?;
    let process = child_id(&run, "baseline/process");
    let some = Some(run.as_str());
    // (run, event id, kind, payload, expected multiset). The run is not COMPLETED during these
    // events, so the project winner does not change and no fact row is written.
    let events = [
        (
            some,
            format!("{run}/f1"),
            "candidate.frozen",
            frozen(&c1, &[]),
            Expect::current("candidate.frozen", 0),
        ),
        (
            some,
            format!("{run}/v1"),
            "verification.round_opened",
            round(&run, &c1),
            Expect::current("verification.round_opened", 0),
        ),
        (
            some,
            child_id(&c1, "accepted"),
            "candidate.accepted",
            accepted(&c1),
            Expect::current("candidate.accepted", 0),
        ),
        (
            some,
            process.clone(),
            "run.baseline_process",
            json!({"process":process}),
            Expect::plain("run.baseline_process"),
        ),
        (
            some,
            child_id(&process, "ended"),
            "run.baseline_process_ended",
            json!({"process":process}),
            Expect::plain("run.baseline_process_ended"),
        ),
        // CR046-701: an invalid end leaves screen at the canonical-id check, diagnoses it and
        // changes no count.
        (
            some,
            child_id(&process, "late"),
            "run.baseline_process_ended",
            json!({"process":process}),
            Expect {
                branch: Branch::InvalidEnd,
                ..Expect::plain("run.baseline_process_ended")
            },
        ),
        (
            some,
            format!("{run}/act"),
            "public.activity",
            json!({"current":true}),
            Expect::plain("public.activity"),
        ),
        (
            some,
            format!("{run}/use"),
            "public.usage",
            json!({"current":false}),
            Expect::plain("public.usage"),
        ),
        // CR046-701: a late frame of a stopped run (run_id NULL) and any other kind reach no
        // CR-046 statement.
        (
            None,
            format!("{run}/late-act"),
            "public.activity",
            json!({"current":true}),
            Expect {
                branch: Branch::NullRun,
                ..Expect::plain("public.activity")
            },
        ),
        (
            some,
            format!("{run}/item"),
            "adapter.item",
            json!({"item":"fill"}),
            Expect::plain("adapter.item"),
        ),
        (
            some,
            format!("{run}/f2"),
            "candidate.frozen",
            frozen(&c2, &[&c1]),
            Expect {
                superseded: 1,
                ..Expect::current("candidate.frozen", 0)
            },
        ),
        (
            some,
            format!("{run}/v2"),
            "verification.round_opened",
            round(&run, &c2),
            Expect::current("verification.round_opened", 0),
        ),
        (
            some,
            format!("{run}/old"),
            "candidate.stale",
            json!({"candidate_id":c1,"reason":"evidence_unrecoverable"}),
            Expect::plain("candidate.stale"),
        ),
        // CR046-701: INVALID evidence of a candidate that is no longer current keeps only its
        // Publication.
        (
            some,
            format!("{run}/invalid-c1"),
            "evidence.recorded",
            json!({"evidence_id":evidence_c1,"outcome":"INVALID","deferred_rows":false}),
            Expect::plain("evidence.recorded"),
        ),
        (
            some,
            child_id(&c2, "accepted"),
            "candidate.accepted",
            accepted(&c2),
            Expect::current("candidate.accepted", 0),
        ),
        // CR046-701: a judgment of the current candidate takes the whole winner path.
        (
            some,
            child_id(&c2, "stale"),
            "candidate.stale",
            json!({"candidate_id":c2,"reason":"evidence_unrecoverable"}),
            Expect::current("candidate.stale", 0),
        ),
    ];
    let ctx = Ctx::quiet();
    let tx = writer::begin(conn, &ctx)?;
    let capture = Capture::start(&tx);
    for (run_id, event_id, kind, payload, expect) in events {
        let before = capture.snapshot();
        writer::insert_event(
            &tx,
            &NewEvent {
                project_id: "p".into(),
                run_id: run_id.map(str::to_owned),
                event_id,
                kind: ProducedEventKind::parse(kind).ok_or("unknown kind")?,
                payload,
                intent: if run_id.is_some() {
                    Intent::Progress
                } else {
                    Intent::Record
                },
            },
        )?;
        let after = capture.snapshot();
        rev2_write_delta(name, &expect, &before, &after);
    }
    let before_result = capture.snapshot();
    writer::write(
        &tx,
        &Commit {
            cas: vec![
                StateCas {
                    id: run.clone(),
                    expected_revision: 0,
                    change: Change::Run(RunState::Verifying),
                },
                StateCas {
                    id: run.clone(),
                    expected_revision: 1,
                    change: Change::Run(RunState::Completed),
                },
            ],
            ..Default::default()
        },
        &ctx,
    )?;
    writer::commit(tx, &ctx)?; // This emits the real run.result and calls the same maintenance path.
    let mut total = capture.snapshot();
    rev2_write_delta(
        name,
        &Expect::current("run.result", 1),
        &before_result,
        &total,
    );
    drop(capture);
    let tx = writer::begin(conn, &ctx)?;
    let capture = Capture::start(&tx);
    writer::insert_event(
        &tx,
        &NewEvent {
            project_id: "p".into(),
            run_id: Some(run),
            event_id: format!("{name}/invalid"),
            kind: ProducedEventKind::EvidenceRecorded,
            payload: json!({"evidence_id":evidence,"outcome":"INVALID","deferred_rows":false}),
            intent: Intent::Record,
        },
    )?;
    writer::commit(tx, &ctx)?;
    let late = capture.snapshot();
    // A Record of a stopped run is written with run_id NULL (writer::insert), so this event has no
    // iteration range; its baseline identity comes from the evidence row (section 3.2).
    rev2_write_delta(
        name,
        &Expect {
            run: false,
            ..Expect::current("evidence.recorded", 1)
        },
        &Default::default(),
        &late,
    );
    total.stats.statements += late.stats.statements;
    total.stats.vm_steps += late.stats.vm_steps;
    total.stats.fullscan_steps += late.stats.fullscan_steps;
    total.stats.compiled_statements += late.stats.compiled_statements;
    for (id, count) in late.by_id {
        *total.by_id.entry(id).or_default() += count;
    }
    Ok(total)
}

/// Which section 4.3-C path one measured live event takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    /// The row of its kind.
    Normal,
    /// CR046-701: `run.baseline_process_ended` refused at the canonical-id check.
    InvalidEnd,
    /// CR046-701: `public.activity` / `public.usage` whose run_id is NULL.
    NullRun,
}

/// The expected multiset of one event: its kind, how many ids `superseded` lists, whether it
/// names the frontier's current candidate, how many fact rows it writes, its branch, and whether
/// it is stored with a run_id (the iteration-range statements of the frame).
#[derive(Clone, Copy, Debug)]
struct Expect {
    kind: &'static str,
    superseded: u64,
    current: bool,
    fact: u64,
    branch: Branch,
    run: bool,
}

impl Expect {
    fn current(kind: &'static str, fact: u64) -> Self {
        Self {
            kind,
            superseded: 0,
            current: true,
            fact,
            branch: Branch::Normal,
            run: true,
        }
    }
    fn plain(kind: &'static str) -> Self {
        Self {
            kind,
            superseded: 0,
            current: false,
            fact: 0,
            branch: Branch::Normal,
            run: true,
        }
    }
}

fn rev2_write_delta(
    name: &str,
    expect: &Expect,
    before: &super::super::super::query_sql::counted::Totals,
    after: &super::super::super::query_sql::counted::Totals,
) {
    let delta: std::collections::BTreeMap<_, _> = after
        .by_id
        .iter()
        .filter_map(|(id, count)| {
            let delta = count - before.by_id.get(id).copied().unwrap_or(0);
            (delta > 0).then(|| (id.clone(), delta))
        })
        .collect();
    eprintln!(
        "CR046_WRITE_EVENT batch={name} kind={} branch={:?} statements={} vm={} compiled={} by_id={delta:?}",
        expect.kind,
        expect.branch,
        after.stats.statements - before.stats.statements,
        after.stats.vm_steps - before.stats.vm_steps,
        after.stats.compiled_statements - before.stats.compiled_statements
    );
    let expected = rev3_event_multiset(expect);
    assert_eq!(
        delta, expected,
        "{name} {expect:?}: the registered statements of one event are exactly the CR-046 section 4.3-C budget plus the existing CR-044 path"
    );
}

/// CR046-502/701: the complete multiset of registered statement executions of one live event.
/// Every indexed event first takes the existing CR-044 path (outside section 4.3-C and unchanged
/// by CR-046), including the live-path statements CR046-501 registered; the rest is the section
/// 4.3-C row of its kind. One more execution of any registered statement, or a statement not
/// listed here, fails the assertion.
fn rev3_event_multiset(expect: &Expect) -> std::collections::BTreeMap<String, u64> {
    fn bump(m: &mut std::collections::BTreeMap<String, u64>, id: &str, n: u64) {
        if n > 0 {
            *m.entry(id.to_owned()).or_default() += n;
        }
    }
    fn winner_path(m: &mut std::collections::BTreeMap<String, u64>, fact: u64) {
        for id in [
            "ProjectBaselineHeadWinner",
            "UiProjectBaselineAtH",
            "ProjectBaselineRunUpsert",
        ] {
            bump(m, id, 1);
        }
        bump(m, "ProjectBaselineFactInsert", fact);
    }
    /// One live event's CR-044 frame: the schema probe, the build and serving status, the
    /// iteration range of its run, the projection row and the generation advance; `applied`
    /// when its classification succeeded (the winners page of `reducer::apply`).
    fn frame(m: &mut std::collections::BTreeMap<String, u64>, run: bool, applied: bool) {
        for id in [
            "UiIndexSchemaReady",
            "BuildStatus",
            "ServingGeneration",
            "ProjectionInsert",
            "LiveGenerationAdvance",
        ] {
            bump(m, id, 1);
        }
        if run {
            bump(m, "IterationBounds", 1);
            bump(m, "IterationRangeInsert", 1);
        }
        if applied {
            bump(m, "PendingRunPage", 1);
        }
    }
    let (kind, superseded, current, fact) =
        (expect.kind, expect.superseded, expect.current, expect.fact);
    let mut m = std::collections::BTreeMap::new();
    match expect.branch {
        Branch::NullRun => {
            frame(&mut m, false, true);
            return m;
        }
        Branch::InvalidEnd => {
            // Screen reads the end's event_id, then refuses it: no count change, no apply.
            frame(&mut m, true, false);
            bump(&mut m, "BackfillSourceAt", 1);
            // M4T03S5-951: `ui::diagnose` (`crates/hoh-core/src/persistence/ui.rs:817`) checks whether the diagnostic already exists via registered `StmtId::SourceEventById`.
            bump(&mut m, "SourceEventById", 1);
            // M4T03S5-951: `ui::diagnose` (`crates/hoh-core/src/persistence/ui.rs:823`) looks up the source event's project via registered `StmtId::LiveFailureProject`.
            bump(&mut m, "LiveFailureProject", 1);
            // `diagnose` writes one runner.diagnostic (run_id NULL), indexed in the same transaction.
            frame(&mut m, false, true);
            return m;
        }
        Branch::Normal => frame(&mut m, expect.run, true),
    }
    match kind {
        "candidate.frozen" => {
            bump(&mut m, "ImmutableCandidateMeta", 2 + superseded);
            bump(&mut m, "ProjectBaselineRunGet", 1);
            winner_path(&mut m, fact);
        }
        "verification.round_opened" | "candidate.accepted" | "candidate.stale" => {
            bump(&mut m, "ImmutableCandidateMeta", 2);
            bump(&mut m, "ProjectBaselineRunGet", 1);
            if current {
                winner_path(&mut m, fact);
            }
            if kind == "verification.round_opened" {
                // Existing CR-044 Task maintenance of the round's qa and reviewer Tasks.
                for (id, n) in [
                    ("ImmutableTaskMeta", 4),
                    ("PendingRunDelete", 1),
                    ("PendingRunInsert", 2),
                    ("PendingRunPage", 1),
                    ("RunningAttemptSummary", 2),
                    ("TaskFactUpsert", 2),
                    ("TaskHeadGet", 2),
                    ("TaskHeadUpsert", 2),
                    ("TaskHeadWinner", 1),
                    ("WinnerInsert", 1),
                ] {
                    bump(&mut m, id, n);
                }
            }
        }
        "evidence.recorded" => {
            bump(&mut m, "ImmutableEvidenceCandidate", 2);
            bump(&mut m, "ProjectBaselineRunGet", 1);
            if current {
                winner_path(&mut m, fact);
            }
            bump(&mut m, "PublicationInsert", 1);
        }
        "run.result" => {
            bump(&mut m, "ImmutableRunProject", 2);
            bump(&mut m, "ProjectBaselineRunGet", 1);
            winner_path(&mut m, fact);
        }
        "run.baseline_process" => {
            for id in [
                "ImmutableRunProject",
                "UiRunBaselineUnsettledAtH",
                "RunBaselineProcessFactInsert",
            ] {
                bump(&mut m, id, 1);
            }
        }
        "run.baseline_process_ended" => {
            for id in [
                "BackfillSourceAt",
                "SourceEventById",
                "EffectiveEventAtH",
                "ImmutableRunProject",
                "RunBaselineProcessFactInsert",
            ] {
                bump(&mut m, id, 1);
            }
            bump(&mut m, "UiRunBaselineUnsettledAtH", 2);
        }
        "public.activity" | "public.usage" => {
            bump(&mut m, "ImmutableRunProject", 1);
            bump(&mut m, "RunLastActivityFactInsert", 1);
        }
        // Any other kind: no CR-046 statement.
        "adapter.item" => {}
        _ => panic!("unmeasured event {kind}"),
    }
    m
}

fn add_completed(conn: &Connection, from: usize, to: usize, complete: bool) -> R {
    for n in from..to {
        let run = format!("x{n:04}");
        let cand = format!("k{n:04}");
        add_run(conn, &run)?;
        finish_progress(conn, &run, &cand, n as u64 + 10, complete)?;
    }
    Ok(())
}

fn add_invalidated(conn: &Connection, n: usize) -> R {
    for i in 0..n {
        let run = format!("v{i:04}");
        let cand = format!("iv{i:04}");
        add_run(conn, &run)?;
        finish_winner(conn, &run, &cand, i as u64 + 20)?;
        ev(
            conn,
            Some(&run),
            &format!("{run}/stale"),
            "candidate.stale",
            json!({"candidate_id": cand, "reason": "spec_changed"}),
        )?;
    }
    Ok(())
}

fn add_processes(conn: &Connection, n: usize) -> R {
    for i in 0..n {
        let process = child_id("r0", &format!("baseline/process/{i}/n"));
        ev(
            conn,
            Some("r0"),
            &process,
            "run.baseline_process",
            json!({"process": process}),
        )?;
        ev(
            conn,
            Some("r0"),
            &child_id(&process, "ended"),
            "run.baseline_process_ended",
            json!({"process": process}),
        )?;
    }
    Ok(())
}

fn add_stale_activity(conn: &Connection, n: usize) -> R {
    for i in 0..n {
        ev(
            conn,
            Some("r0"),
            &format!("r0/old-{i}"),
            "public.activity",
            json!({"current": false, "activity": "old", "role": "qa"}),
        )?;
    }
    Ok(())
}

fn add_generations(conn: &Connection, n: usize) -> R {
    for g in 2..=n + 1 {
        conn.execute(
            "INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active) VALUES(?1,0,5,0,0)",
            [g as i64],
        )?;
    }
    Ok(())
}

pub(in super::super) fn snapshot(conn: &Connection, generation: i64) -> R<Vec<String>> {
    let mut rows = Vec::new();
    for sql in [
        "SELECT json_array('run',project_id,run_id,completed,candidate_id,git_commit,accepted_seq,candidate_state) FROM ui_project_baseline_runs WHERE generation=?1 ORDER BY run_id",
        "SELECT json_array('fact',project_id,seq,run_id,candidate_id,git_commit,accepted_seq) FROM ui_project_baseline_facts WHERE generation=?1 ORDER BY seq",
        "SELECT 'proc|'||run_id||'|'||seq||'|'||unsettled_count FROM ui_run_baseline_process_facts WHERE generation=?1 ORDER BY seq",
        "SELECT 'act|'||run_id||'|'||current||'|'||seq FROM ui_run_last_activity_facts WHERE generation=?1 ORDER BY seq,current",
        "SELECT 'pub|'||evidence_id||'|'||seq FROM ui_evidence_publications WHERE generation=?1 ORDER BY seq,evidence_id",
    ] {
        let mut statement = conn.prepare(sql)?;
        let part = statement
            .query_map([generation], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.extend(part);
    }
    Ok(rows)
}

fn winner(
    conn: &Connection,
    generation: i64,
    seq: i64,
) -> R<Option<(String, String, String, i64)>> {
    let row = conn
        .query_row(
            "SELECT run_id,candidate_id,git_commit,accepted_seq FROM ui_project_baseline_facts WHERE generation=?1 AND project_id='p' AND seq<=?2 ORDER BY seq DESC LIMIT 1",
            params![generation, seq],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .ok();
    Ok(match row {
        Some((Some(run), Some(cand), Some(commit), Some(seq))) => Some((run, cand, commit, seq)),
        _ => None,
    })
}

fn counts_at(conn: &Connection, generation: i64, seqs: &[i64]) -> R<Vec<i64>> {
    let mut out = Vec::new();
    for seq in seqs {
        out.push(conn.query_row(
            "SELECT unsettled_count FROM ui_run_baseline_process_facts WHERE generation=?1 AND seq=?2",
            params![generation, seq],
            |r| r.get(0),
        )?);
    }
    Ok(out)
}

fn db() -> R<Connection> {
    let conn = Connection::open_in_memory()?;
    // Same reader settings as persistence::configure. Without QPSG, rebinding a
    // plan-sensitive host parameter expires the cached statement; QueryStats
    // counts that SQLITE_STMTSTATUS_REPREPARE as a compilation on every run,
    // so the warm read cannot reach compiled_statements == 0. Capacity 128 is
    // the production cache; rusqlite's default of 16 is smaller than the
    // writer statements this fixture leaves cached.
    conn.set_prepared_statement_cache_capacity(128);
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
        true,
    )?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now')",
        [],
    )?;
    conn.execute(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s','p',?1,1)",
        [format!("{:064x}", 1)],
    )?;
    Ok(conn)
}

fn add_run(conn: &Connection, run: &str) -> R {
    conn.execute(
        "INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES(?1,'p','s','RUNNING','AUTO','now')",
        [run],
    )?;
    Ok(())
}

fn prepare(conn: &Connection, run: &str, cand: &str, n: u64) -> R {
    for (role, suffix) in [("qa", "qa"), ("reviewer", "rv")] {
        conn.execute(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES(?1,?2,'s','READY',?3,0,0)",
            params![format!("{run}-{suffix}"), run, role],
        )?;
    }
    add_candidate(conn, run, cand, n)
}

fn add_candidate(conn: &Connection, run: &str, cand: &str, n: u64) -> R {
    conn.execute(
        "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES(?1,?2,?3,?3,?4,?4,?4,'/c','FROZEN','now')",
        params![cand, run, format!("{n:040x}"), format!("{n:064x}")],
    )?;
    Ok(())
}

fn finish_winner(conn: &Connection, run: &str, cand: &str, n: u64) -> R {
    finish_progress(conn, run, cand, n, true)
}

fn finish_progress(conn: &Connection, run: &str, cand: &str, n: u64, complete: bool) -> R {
    prepare(conn, run, cand, n)?;
    ev(
        conn,
        Some(run),
        &format!("{run}/frozen"),
        "candidate.frozen",
        frozen(cand, &[]),
    )?;
    ev(
        conn,
        Some(run),
        &format!("{run}/round"),
        "verification.round_opened",
        round(run, cand),
    )?;
    ev(
        conn,
        Some(run),
        &format!("{run}/accepted"),
        "candidate.accepted",
        accepted(cand),
    )?;
    if complete {
        ev(
            conn,
            Some(run),
            &format!("{run}/result"),
            "run.result",
            json!({"state":"COMPLETED"}),
        )?;
    }
    Ok(())
}

fn evidence_row(conn: &Connection, evidence: &str, cand: &str, run: &str) -> R {
    let task = format!("{evidence}-task");
    let attempt = format!("{evidence}-attempt");
    let artifact = format!("{evidence}-art");
    conn.execute(
        "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES(?1,?2,'s','READY','qa',0,0)",
        params![task, run],
    )?;
    conn.execute(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES(?1,?2,'SETTLED',1,1,1)",
        params![attempt, task],
    )?;
    conn.execute(
        "INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES(?1,?2,?3,1,'application/json')",
        params![artifact, format!("{:064x}", 7), artifact],
    )?;
    conn.execute(
        "INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES(?1,?2,?3,?4,'check','unit','INVALID','product','now')",
        params![evidence, cand, attempt, artifact],
    )?;
    Ok(())
}

fn ev(conn: &Connection, run: Option<&str>, event_id: &str, kind: &str, payload: Value) -> R<i64> {
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,?2,?3,?4,'now')",
        params![event_id, run, kind, payload.to_string()],
    )?;
    inserted(conn, seq, run, kind, &payload)?;
    Ok(seq)
}

fn frozen(cand: &str, superseded: &[&str]) -> Value {
    json!({"candidate_id": cand, "superseded": superseded, "source_path": "/c"})
}
fn round(run: &str, cand: &str) -> Value {
    json!({"round_id": format!("{run}/round"), "candidate_id": cand, "tasks": {"qa": format!("{run}-qa"), "reviewer": format!("{run}-rv")}})
}
fn accepted(cand: &str) -> Value {
    json!({"candidate_id": cand, "join_id": format!("{cand}/join")})
}

#[test]
fn cr046_rev2_non_current_candidate_events_are_noops() -> R {
    let mut conn = db()?;
    add_run(&conn, "a")?;
    prepare(&conn, "a", "c1", 11)?;
    add_candidate(&conn, "a", "c2", 12)?;
    ev(
        &conn,
        Some("a"),
        "c1/frozen",
        "candidate.frozen",
        frozen("c1", &[]),
    )?;
    ev(
        &conn,
        Some("a"),
        "c1/round",
        "verification.round_opened",
        round("a", "c1"),
    )?;
    // The writer rejects C1. No candidate.accepted is emitted for that failed join.
    conn.execute(
        "UPDATE candidates SET state='REJECTED' WHERE candidate_id='c1'",
        [],
    )?;
    ev(
        &conn,
        Some("a"),
        "c2/frozen",
        "candidate.frozen",
        frozen("c2", &[]),
    )?;
    ev(
        &conn,
        Some("a"),
        "c2/round",
        "verification.round_opened",
        round("a", "c2"),
    )?;
    let before = snapshot(&conn, 1)?;
    ev(
        &conn,
        Some("a"),
        "c1/recovery",
        "candidate.stale",
        json!({"candidate_id":"c1","reason":"evidence_unrecoverable"}),
    )?;
    assert_eq!(
        snapshot(&conn, 1)?,
        before,
        "non-current C1 recovery must not stale C2"
    );
    let seq = ev(
        &conn,
        Some("a"),
        "c2/accepted",
        "candidate.accepted",
        accepted("c2"),
    )?;
    let done = ev(
        &conn,
        Some("a"),
        "a/result",
        "run.result",
        json!({"state":"COMPLETED"}),
    )?;
    let value = winner(&conn, 1, done)?.expect("C2 must remain eligible");
    assert_eq!(
        (value.0.as_str(), value.1.as_str(), value.3),
        ("a", "c2", seq)
    );
    let live = snapshot(&conn, 1)?;
    let g = rev2_rebuild(&mut conn)?;
    assert_eq!(snapshot(&conn, g)?, live);
    assert_eq!(winner(&conn, g, done)?, Some(value));
    eprintln!("CR046_EQ non_current_candidate live=backfill winner=c2");
    Ok(())
}

fn rev2_rebuild(conn: &mut Connection) -> R<i64> {
    let ready = status(conn)?;
    let max = crate::persistence::commands::max_seq(conn)?;
    begin_new_generation(conn, ready.generation, max)?;
    for _ in 0..100 {
        let progress = backfill(conn, &crate::persistence::writer::Ctx::quiet())?;
        if progress.index_ready {
            return Ok(progress.generation);
        }
    }
    Err("CR046 test backfill did not finish".into())
}

fn rev2_count(conn: &Connection, g: i64, run: &str) -> R<i64> {
    use rusqlite::OptionalExtension;
    Ok(conn.query_row("SELECT unsettled_count FROM ui_run_baseline_process_facts WHERE generation=?1 AND run_id=?2 ORDER BY seq DESC LIMIT 1", params![g,run], |r|r.get(0)).optional()?.unwrap_or(0))
}

#[test]
fn cr046_rev2_process_end_validation_live_and_backfill() -> R {
    for case in [
        "noncanonical",
        "cross_run",
        "early",
        "missing_field",
        "missing_start",
    ] {
        let mut conn = db()?;
        add_run(&conn, "a")?;
        add_run(&conn, "b")?;
        let process = child_id("a", "baseline/process");
        if case != "early" && case != "missing_start" {
            ev(
                &conn,
                Some("a"),
                &process,
                "run.baseline_process",
                json!({"process":process}),
            )?;
        }
        let other = child_id("b", "baseline/process");
        ev(
            &conn,
            Some("b"),
            &other,
            "run.baseline_process",
            json!({"process":other}),
        )?;
        let id = if case == "noncanonical" {
            "not-the-canonical-end".to_owned()
        } else {
            child_id(&process, "ended")
        };
        let run = if case == "cross_run" { "b" } else { "a" };
        let payload = if case == "missing_field" {
            json!({})
        } else {
            json!({"process":process})
        };
        let bad = ev(&conn, Some(run), &id, "run.baseline_process_ended", payload)?;
        if case == "early" {
            ev(
                &conn,
                Some("a"),
                &process,
                "run.baseline_process",
                json!({"process":process}),
            )?;
        }
        let expected = i64::from(case != "missing_start");
        assert_eq!(rev2_count(&conn, 1, "a")?, expected, "{case}: own count");
        assert_eq!(
            rev2_count(&conn, 1, "b")?,
            1,
            "{case}: other run has its own open process"
        );
        let live = snapshot(&conn, 1)?;
        let g = rev2_rebuild(&mut conn)?;
        assert_eq!(snapshot(&conn, g)?, live, "{case}: live/backfill");
        for generation in [1, g] {
            let effective: i64 = conn.query_row(
                "SELECT effective FROM ui_event_index WHERE generation=?1 AND seq=?2",
                params![generation, bad],
                |r| r.get(0),
            )?;
            assert_eq!(effective, 0, "{case}: generation={generation}");
            assert_eq!(rev2_count(&conn, generation, "a")?, expected, "{case}");
            assert_eq!(rev2_count(&conn, generation, "b")?, 1, "{case}");
        }
        eprintln!("CR046_EQ process_case={case} live=backfill effective=0 a={expected} b=1");
    }
    // CR046I-202: the end of a start that is not effective at seq-1 is refused even while
    // another process of the same Run is open, so the count check alone would pass it. No
    // producer writes a start with a run that classification refuses, so its index row is
    // written as screen or resolve would leave it (effective=0); a backfill of the same events
    // would index that start, so this case is live only.
    let conn = db()?;
    add_run(&conn, "a")?;
    let open = child_id("a", "baseline/process/open");
    ev(
        &conn,
        Some("a"),
        &open,
        "run.baseline_process",
        json!({"process":open}),
    )?;
    let ineffective = child_id("a", "baseline/process/ineffective");
    let start: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'a','run.baseline_process',?2,'now')",
        params![ineffective, json!({"process": ineffective}).to_string()],
    )?;
    conn.execute(
        "INSERT INTO ui_event_index(generation,seq,run_id,kind,effective) VALUES(1,?1,'a','run.baseline_process',0)",
        [start],
    )?;
    conn.execute(
        "UPDATE ui_index_generations SET indexed_through=?1,target_watermark=?1 WHERE generation=1",
        [start],
    )?;
    assert_eq!(rev2_count(&conn, 1, "a")?, 1, "ineffective_start: one open");
    let end = ev(
        &conn,
        Some("a"),
        &child_id(&ineffective, "ended"),
        "run.baseline_process_ended",
        json!({"process": ineffective}),
    )?;
    let effective: i64 = conn.query_row(
        "SELECT effective FROM ui_event_index WHERE generation=1 AND seq=?1",
        [end],
        |r| r.get(0),
    )?;
    assert_eq!(effective, 0, "ineffective_start: the end is refused");
    assert_eq!(
        rev2_count(&conn, 1, "a")?,
        1,
        "ineffective_start: the open process stays counted"
    );
    eprintln!("CR046_EQ process_case=ineffective_start live effective=0 a=1");
    Ok(())
}

#[test]
fn cr046_rev2_activity_numbers_and_bools_live_and_backfill() -> R {
    let mut conn = db()?;
    add_run(&conn, "a")?;
    let values = [
        (json!(true), 1),
        (json!(false), 0),
        (json!(0), 1),
        (json!(0.0), 1),
        (Value::Null, 1),
    ];
    let mut expected = Vec::new();
    for (i, (value, current)) in values.into_iter().enumerate() {
        for kind in ["public.activity", "public.usage"] {
            let seq = ev(
                &conn,
                Some("a"),
                &format!("a/{kind}/{i}"),
                kind,
                json!({"current":value}),
            )?;
            expected.push((seq, current));
        }
    }
    let seq = ev(
        &conn,
        Some("a"),
        "a/missing-current",
        "public.activity",
        json!({}),
    )?;
    expected.push((seq, 1));
    let g = rev2_rebuild(&mut conn)?;
    for generation in [1, g] {
        let actual:Vec<(i64,i64)>=conn.prepare("SELECT seq,current FROM ui_run_last_activity_facts WHERE generation=?1 AND run_id='a' ORDER BY seq")?.query_map([generation],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<Result<_,_>>()?;
        assert_eq!(actual, expected);
    }
    eprintln!(
        "CR046_EQ activity_bool_integer_float_null_missing live=backfill rows={}",
        expected.len()
    );
    Ok(())
}

#[test]
fn cr046_rev2_missing_close_remains_unknown_after_full_backfill() -> R {
    let mut conn = db()?;
    add_run(&conn, "r0")?;
    finish_winner(&conn, "r0", "c0", 1)?;
    conn.execute_batch("INSERT INTO iterations VALUES('closed-but-event-missing','r0',1)")?;
    for pass in 1..=3 {
        let status = backfill(&mut conn, &crate::persistence::writer::Ctx::quiet())?;
        assert!(!status.index_ready);
        if pass >= 2 {
            assert_eq!(status.indexed_through, status.target_watermark);
        }
        eprintln!(
            "CR046_UNKNOWN pass={pass} generation={} indexed={} target={} ready={}",
            status.generation, status.indexed_through, status.target_watermark, status.index_ready
        );
    }
    let diagnostics:i64=conn.query_row("SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='ui_missing_close'",[],|r|r.get(0))?;
    assert!(
        diagnostics > 0,
        "missing authoritative close must retain its diagnostic"
    );
    conn.execute_batch("BEGIN")?;
    let h = crate::persistence::commands::max_seq(&conn)?;
    let ui = read_in_tx_counted(&conn, "r0", "p", h, 0, &mut QueryStats::default())?;
    assert!(matches!(
        ui.index_status,
        UiServingIndexStatus::Rebuilding { .. }
    ));
    let wire = serde_json::to_value(&ui)?;
    assert_eq!(wire["baseline"], json!({"commit":null,"source":null}));
    for field in ["run_baseline", "last_activity", "task"] {
        assert!(wire[field].is_null(), "{field}");
    }
    eprintln!("CR046_UNKNOWN H={h} diagnostics={diagnostics} json={wire}");
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}

/// CR046-400: `candidate.stale{evidence_unrecoverable}` on a COMPLETED Run's ACCEPTED candidate
/// keeps it ACCEPTED with its original accepted_seq (CR section 3.2 state table). Run d is accepted
/// at S and COMPLETED; run e is accepted at U > S and COMPLETED, so (e, ce, U) is the winner. The
/// judgment on cd at T > U must not re-stamp d's accepted_seq to T, which would make d the winner.
/// Every expectation is a literal from the CR text, not a reducer result.
#[test]
fn cr046_rev3_unrecoverable_judgment_keeps_winner_and_accepted_seq() -> R {
    type Fact = (
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
    );
    fn facts(conn: &Connection, g: i64) -> R<Vec<Fact>> {
        let mut statement = conn.prepare(
            "SELECT seq,run_id,candidate_id,git_commit,accepted_seq FROM ui_project_baseline_facts WHERE generation=?1 ORDER BY seq",
        )?;
        let rows = statement
            .query_map([g], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
    fn frontier(conn: &Connection, g: i64, run: &str) -> R<String> {
        Ok(conn.query_row(
            "SELECT json_array(completed,candidate_id,git_commit,accepted_seq,candidate_state) FROM ui_project_baseline_runs WHERE generation=?1 AND run_id=?2",
            params![g, run],
            |r| r.get(0),
        )?)
    }
    let seq_of = |conn: &Connection, id: &str| -> R<i64> {
        Ok(
            conn.query_row("SELECT seq FROM events WHERE event_id=?1", [id], |r| {
                r.get(0)
            })?,
        )
    };
    let mut conn = db()?;
    add_run(&conn, "d")?;
    add_run(&conn, "e")?;
    finish_winner(&conn, "d", "cd", 31)?;
    finish_winner(&conn, "e", "ce", 32)?;
    let (s, d_done) = (seq_of(&conn, "d/accepted")?, seq_of(&conn, "d/result")?);
    let (u, e_done) = (seq_of(&conn, "e/accepted")?, seq_of(&conn, "e/result")?);
    assert!(s < d_done && d_done < u && u < e_done);
    let commit = |n: u64| Some(format!("{n:040x}"));
    let expected = vec![
        (
            d_done,
            Some("d".to_owned()),
            Some("cd".to_owned()),
            commit(31),
            Some(s),
        ),
        (
            e_done,
            Some("e".to_owned()),
            Some("ce".to_owned()),
            commit(32),
            Some(u),
        ),
    ];
    assert_eq!(facts(&conn, 1)?, expected);
    let t = ev(
        &conn,
        Some("d"),
        "cd/unrecoverable",
        "candidate.stale",
        json!({"candidate_id":"cd","reason":"evidence_unrecoverable"}),
    )?;
    assert!(t > e_done);
    assert_eq!(
        frontier(&conn, 1, "d")?,
        format!("[1,\"cd\",\"{:040x}\",{s},\"ACCEPTED\"]", 31),
        "the judgment keeps d ACCEPTED with its original accepted_seq S"
    );
    assert_eq!(
        facts(&conn, 1)?,
        expected,
        "no fact row is written or changed"
    );
    conn.execute_batch("BEGIN")?;
    let h = crate::persistence::commands::max_seq(&conn)?;
    let ui = read_in_tx_counted(&conn, "d", "p", h, 0, &mut QueryStats::default());
    conn.execute_batch("ROLLBACK")?;
    let wire = serde_json::to_value(&ui?)?;
    assert_eq!(
        wire["baseline"],
        json!({"commit": format!("{:040x}", 32), "source": format!("run:e/candidate:ce/seq:{u}")})
    );
    let live = snapshot(&conn, 1)?;
    let g = rev2_rebuild(&mut conn)?;
    assert_eq!(snapshot(&conn, g)?, live);
    assert_eq!(facts(&conn, g)?, expected);
    assert_eq!(
        frontier(&conn, g, "d")?,
        format!("[1,\"cd\",\"{:040x}\",{s},\"ACCEPTED\"]", 31)
    );
    eprintln!(
        "CR046_REV3 unrecoverable_keeps_winner S={s} U={u} T={t} facts={} live=backfill",
        expected.len()
    );
    Ok(())
}

/// CR046I-101, the eighth N/16N axis: one Run's own iteration history grows from 16 to 256
/// closed iterations. The registered `IterationBounds` read and the real live maintenance of one
/// more event of that Run stay flat: ratio <= 1.5, no full scan, nothing compiled when warm.
#[test]
fn cr046i_101_iteration_history_axis_n_over_16n() -> R {
    use super::super::super::query_sql::counted::Capture;
    let mut samples = Vec::new();
    for n in [16usize, 256] {
        let conn = db()?;
        add_run(&conn, "r0")?;
        let mut last_close = 0;
        for i in 1..=n {
            last_close = ev(
                &conn,
                Some("r0"),
                &format!("r0/close-{i}"),
                "iteration.completed",
                json!({"iteration": i}),
            )?;
        }
        let generation = status(&conn)?.generation;
        // Warm: the live path runs this statement on every event of the Run.
        for _ in 0..2 {
            super::super::iteration_bounds(&conn, generation, "r0")?;
        }
        conn.execute_batch("BEGIN")?;
        let capture = Capture::start(&conn);
        let bounds = super::super::iteration_bounds(&conn, generation, "r0")?;
        let query = capture.snapshot();
        drop(capture);
        assert_eq!(bounds, (n as i64 + 1, last_close), "n={n}");
        ev(
            &conn,
            Some("r0"),
            "r0/warm-activity",
            "public.activity",
            json!({"current": true}),
        )?;
        let capture = Capture::start(&conn);
        ev(
            &conn,
            Some("r0"),
            "r0/measured-activity",
            "public.activity",
            json!({"current": true}),
        )?;
        let live = capture.snapshot();
        drop(capture);
        conn.execute_batch("COMMIT")?;
        assert_eq!(query.by_id.get("IterationBounds"), Some(&1), "n={n}");
        assert_eq!(live.by_id.get("IterationBounds"), Some(&1), "n={n}");
        samples.push((query, live));
    }
    let [(query16, live16), (query256, live256)] = &samples[..] else {
        return Err("two samples".into());
    };
    assert_eq!(live16.by_id, live256.by_id, "same live statements");
    for (name, small, large) in [
        ("iteration_history_bounds", &query16.stats, &query256.stats),
        ("iteration_history_live", &live16.stats, &live256.stats),
    ] {
        let ratio = large.vm_steps as f64 / small.vm_steps as f64;
        eprintln!(
            "CR046_AXIS axis={name} n16=16 vm16={} st16={} fs16={} comp16={} n256=256 vm256={} st256={} fs256={} comp256={} ratio={ratio:.4}",
            small.vm_steps,
            small.statements,
            small.fullscan_steps,
            small.compiled_statements,
            large.vm_steps,
            large.statements,
            large.fullscan_steps,
            large.compiled_statements,
        );
        assert!(
            small.statements > 0 && large.statements as f64 / small.statements as f64 <= 1.5,
            "{name} statement growth"
        );
        assert_eq!(small.fullscan_steps, 0, "{name} N fullscan");
        assert_eq!(large.fullscan_steps, 0, "{name} 16N fullscan");
        assert_eq!(small.compiled_statements, 0, "{name} N compiled");
        assert_eq!(large.compiled_statements, 0, "{name} 16N compiled");
        assert!(small.vm_steps > 0 && large.vm_steps > 0, "{name}");
        assert!(
            ratio <= 1.5,
            "{name} ratio {ratio} ({} -> {})",
            small.vm_steps,
            large.vm_steps
        );
    }
    Ok(())
}

/// The pre-CR046I-101 aggregate form of `IterationBounds`: the oracle the bounded read must equal.
const ITERATION_BOUNDS_AGGREGATE: &str = "SELECT coalesce(max(number),0)+1,coalesce(max(close_seq),0) FROM ui_iteration_ranges WHERE generation=?1 AND run_id=?2 AND close_seq IS NOT NULL";

/// One iteration range: run, number, start_seq, close_seq.
type Range = (String, i64, i64, Option<i64>);

/// The writer's iteration-range invariant for every Run of `generation`: its closed ranges are
/// numbered 1..K and their close_seq rises with the number, its only open range is K+1, and the
/// registered `IterationBounds` read equals the aggregate oracle. Returns the ranges it checked.
fn iteration_invariant(conn: &Connection, generation: i64) -> R<Vec<Range>> {
    let mut statement = conn.prepare(
        "SELECT run_id,number,start_seq,close_seq FROM ui_iteration_ranges WHERE generation=?1 ORDER BY run_id,number",
    )?;
    let ranges = statement
        .query_map([generation], |r| {
            Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<Vec<Range>, _>>()?;
    let mut runs: Vec<&str> = ranges.iter().map(|r| r.0.as_str()).collect();
    runs.dedup();
    for run in runs {
        let mine: Vec<_> = ranges.iter().filter(|r| r.0 == run).collect();
        let closed: Vec<_> = mine.iter().filter(|r| r.3.is_some()).collect();
        let open: Vec<_> = mine.iter().filter(|r| r.3.is_none()).collect();
        let numbers: Vec<i64> = closed.iter().map(|r| r.1).collect();
        assert_eq!(
            numbers,
            (1..=closed.len() as i64).collect::<Vec<_>>(),
            "{run}: closed ranges are 1..K: {mine:?}"
        );
        assert!(
            closed.windows(2).all(|w| w[0].3 < w[1].3),
            "{run}: close_seq rises with the number: {mine:?}"
        );
        let k = closed.len() as i64;
        assert!(
            open.len() <= 1 && open.iter().all(|r| r.1 == k + 1),
            "{run}: the only open range is K+1: {mine:?}"
        );
        let start = closed.last().and_then(|r| r.3).unwrap_or(0);
        assert!(open.iter().all(|r| r.2 == start), "{run}: start: {mine:?}");
        let oracle: (i64, i64) =
            conn.query_row(ITERATION_BOUNDS_AGGREGATE, params![generation, run], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let bounded = super::super::iteration_bounds(conn, generation, run)?;
        assert_eq!(
            bounded, oracle,
            "{run}: IterationBounds equals the aggregate"
        );
        assert_eq!(bounded, (k + 1, start), "{run}");
    }
    Ok(ranges)
}

/// CR046I-101: the bounded `IterationBounds` read relies on the writer's invariant that a Run's
/// ranges close in number order. The live writer and the backfill run interleaved Runs with
/// opening events, in-order closes and closes of the wrong number; after every event the ranges
/// keep the invariant and the bounded read equals the aggregate. The writer refuses a close of
/// any other number, and a range table that breaks the invariant makes the two reads differ.
#[test]
fn cr046i_101_writer_keeps_iteration_ranges_in_number_order() -> R {
    let mut conn = db()?;
    let runs = ["ra", "rb", "rc"];
    for run in runs {
        add_run(&conn, run)?;
    }
    let mut closed = [0i64; 3];
    // A fixed pseudo-random walk: no clock, no seed from the environment.
    let mut x: u64 = 0x5eed_cafe;
    for step in 0..240 {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let pick = (x >> 33) as usize % 3;
        let run = runs[pick];
        if (x >> 40).is_multiple_of(3) {
            ev(
                &conn,
                Some(run),
                &format!("{run}/act-{step}"),
                "public.activity",
                json!({"current": true}),
            )?;
        } else {
            closed[pick] += 1;
            ev(
                &conn,
                Some(run),
                &format!("{run}/close-{step}"),
                "iteration.completed",
                json!({"iteration": closed[pick]}),
            )?;
        }
        iteration_invariant(&conn, 1)?;
    }
    assert!(closed.iter().all(|k| *k >= 20), "{closed:?}");
    let live = iteration_invariant(&conn, 1)?;
    // The backfill writes the same ranges through the same index_base, in seq order.
    let g = rev2_rebuild(&mut conn)?;
    assert_eq!(iteration_invariant(&conn, g)?, live, "backfill ranges");
    // index_base refuses a close of any number but K+1; the writer's source transaction then
    // rolls back, so no range changes.
    let next = closed[0] + 1;
    for wrong in [next + 1, next - 1, 0] {
        conn.execute_batch("SAVEPOINT refuse")?;
        let refused = super::super::index_event(
            &conn,
            g,
            1,
            Some("ra"),
            "iteration.completed",
            &json!({"iteration": wrong}),
        );
        conn.execute_batch("ROLLBACK TO refuse; RELEASE refuse")?;
        assert!(refused.is_err(), "close of {wrong} with K+1={next}");
        assert_eq!(
            iteration_invariant(&conn, g)?,
            live,
            "after refusing {wrong}"
        );
    }
    // The live path refuses it as a missing close: it diagnoses and stops serving that
    // generation, and changes no range.
    let seq = ev(
        &conn,
        Some("ra"),
        "ra/close-skipped",
        "iteration.completed",
        json!({"iteration": next + 1}),
    )?;
    assert!(!status(&conn)?.index_ready, "missing close at {seq}");
    assert_eq!(
        iteration_invariant(&conn, g)?,
        live,
        "after the live refusal"
    );
    // Sensitivity: ranges that close out of number order make the bounded read and the
    // aggregate differ, so the equality above depends on the writer's invariant.
    add_run(&conn, "rd")?;
    conn.execute_batch(&format!(
        "INSERT INTO ui_iteration_ranges(generation,run_id,number,iteration_key,start_seq,close_seq)
           VALUES({g},'rd',1,'rd/iteration/1',0,9),({g},'rd',2,'rd/iteration/2',2,5);"
    ))?;
    let oracle: (i64, i64) = conn.query_row(ITERATION_BOUNDS_AGGREGATE, params![g, "rd"], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    assert_eq!(oracle, (3, 9));
    assert_ne!(super::super::iteration_bounds(&conn, g, "rd")?, oracle);
    Ok(())
}
