//! REQ-064: engine work and compatibility of acceptance publication lookup. These query fixtures use the real
//! migrations, without foreign keys so unrelated candidate/attempt parents do not obscure the measured read.

use super::*;
use crate::persistence::recovery::Work;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn database() -> R<(tempfile::TempDir, Connection)> {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-closing-")
        .tempdir()?;
    let conn = Connection::open(dir.path().join("state.db"))?;
    for (_, sql) in crate::persistence::MIGRATIONS {
        conn.execute_batch(sql)?;
    }
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO requirements(requirement_id, spec_id, title, required_release, release_class)
           VALUES ('REQ', 'S', 'Query fixture', 1, 'required');
         INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id)
           VALUES ('AC', 'REQ', 'S', 'Query fixture', 'unit');",
    )?;
    Ok((dir, conn))
}

fn event(
    conn: &Connection,
    seq: Option<i64>,
    id: &str,
    run: &str,
    kind: &str,
    payload: Value,
) -> R<i64> {
    conn.execute(
        "INSERT INTO events(seq, project_id, event_id, run_id, kind, payload_json, created_at)
         VALUES (?1, 'p', ?2, ?3, ?4, ?5, '2026-11-29T00:00:00Z')",
        params![seq, id, run, kind, payload.to_string()],
    )?;
    Ok(conn.last_insert_rowid())
}

fn acceptance(conn: &Connection, id: &str, status: &str, reason: Option<&str>) -> R {
    conn.execute(
        "INSERT INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason)
         VALUES ('AC', 'S', 'C', ?1, ?2, ?3)",
        params![id, status, reason],
    )?;
    Ok(())
}

#[test]
fn ac_rows_publication_seq_work_stays_within_budget() -> R {
    // Inventory budget 1: A and R grow together by 16, P stays 8. The current round's rows have not been published
    // yet (classification precedes its close); every row falls back to its evidence event. No wall-clock assertion.
    let mut steps = Vec::new();
    for rounds in [16, 256] {
        let (_dir, mut conn) = database()?;
        let tx = conn.transaction()?;
        for round in 0..rounds {
            for noise in 0..20 {
                event(
                    &tx,
                    None,
                    &format!("noise-{round}-{noise}"),
                    "R",
                    "noise",
                    json!({}),
                )?;
            }
            let published: Vec<_> = (0..8).map(|p| format!("old-{round}-{p}")).collect();
            event(
                &tx,
                None,
                &format!("close-{round}"),
                "R",
                ROUND_CLOSED,
                json!({"published": published}),
            )?;
        }
        let mut expected = Vec::new();
        for row in 0..rounds {
            let id = format!("e{row:04}");
            let seq = event(
                &tx,
                None,
                &format!("{id}/evidence"),
                "R",
                "evidence.recorded",
                json!({}),
            )?;
            acceptance(&tx, &id, "PASS", Some("observed"))?;
            expected.push((id, seq));
        }
        tx.commit()?;
        let mut work = Work::default();
        let seqs = PublicationSeqs::load(&conn, &mut work)?;
        let rows = ac_rows(&conn, "C", "AC", Some("S"), &seqs, &mut work)?;
        assert_eq!(rows.len(), rounds);
        for (row, (id, seq)) in rows.iter().zip(expected) {
            assert_eq!((&row.evidence, row.seq), (&id, seq));
            assert_eq!(
                (&*row.status, row.degradable, &*row.reason),
                ("PASS", false, "observed")
            );
        }
        steps.push(work.0);
    }
    eprintln!(
        "publication VM steps: R=16 A=16 P=8: {}; R=256 A=256 P=8: {}; ratio={:.3}",
        steps[0],
        steps[1],
        steps[1] as f64 / steps[0] as f64
    );
    assert!(
        steps[1] <= 32 * steps[0],
        "publication lookup repeated the history scan per acceptance row: {steps:?}"
    );
    Ok(())
}

/// The exact pre-fix query from 36081f71, retained only as a differential test oracle.
fn legacy_ac_rows(
    conn: &Connection,
    candidate: &str,
    ac: &str,
    spec: Option<&str>,
) -> R<Vec<RowAt>> {
    let mut statement = conn.prepare(
        "SELECT ar.status, ar.evidence_id, \
         coalesce((SELECT c.seq FROM events c, json_each(c.payload_json, '$.published') p \
           WHERE c.kind = 'verification.round_closed' AND p.value = ar.evidence_id), \
           (SELECT seq FROM events WHERE event_id = ar.evidence_id || '/evidence'), 0), \
         (SELECT r.release_class FROM acceptance_criteria c JOIN requirements r ON r.requirement_id = \
          c.requirement_id AND r.spec_id = c.spec_id WHERE c.ac_id = ar.ac_id AND c.spec_id = ar.spec_id), \
         ar.reason \
         FROM acceptance_results ar WHERE ar.candidate_id = ?1 AND ar.ac_id = ?2 AND ar.spec_id = ?3",
    )?;
    Ok(statement
        .query_map(params![candidate, ac, spec], |r| {
            Ok(RowAt {
                status: r.get(0)?,
                evidence: r.get(1)?,
                seq: r.get(2)?,
                degradable: r.get::<_, Option<String>>(3)?.as_deref() == Some("degradable"),
                reason: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            })
        })?
        .collect::<Result<_, _>>()?)
}

pub(in crate::persistence) fn assert_matches_legacy(
    conn: &Connection,
    candidate: &str,
    ac: &str,
    spec: Option<&str>,
    case: &str,
) -> R<Vec<RowAt>> {
    let old = legacy_ac_rows(conn, candidate, ac, spec)?;
    let mut work = Work::default();
    let seqs = PublicationSeqs::load(conn, &mut work)?;
    let new = ac_rows(conn, candidate, ac, spec, &seqs, &mut work)?;
    let without_seq = ac_rows_without_seq(conn, candidate, ac, spec)?;
    assert_eq!(without_seq.len(), old.len(), "{case}: seq-free row count");
    for (index, (new, old)) in without_seq.iter().zip(&old).enumerate() {
        assert_eq!(
            (&new.status, &new.evidence, new.degradable, &new.reason),
            (&old.status, &old.evidence, old.degradable, &old.reason),
            "{case} row {index}: seq-free fields/order"
        );
    }
    assert_eq!(new.len(), old.len(), "{case}: row count");
    for (index, (new, old)) in new.iter().zip(&old).enumerate() {
        assert_eq!(new.status, old.status, "{case} row {index}: status");
        assert_eq!(
            new.evidence, old.evidence,
            "{case} row {index}: evidence/order"
        );
        assert_eq!(new.seq, old.seq, "{case} row {index}: seq");
        assert_eq!(
            new.degradable, old.degradable,
            "{case} row {index}: degradable"
        );
        assert_eq!(new.reason, old.reason, "{case} row {index}: reason");
    }
    Ok(new)
}

#[test]
fn ac_rows_matches_legacy_publication_edge_cases() -> R {
    for case in [
        "duplicate_rounds",
        "duplicate_members",
        "cross_run",
        "missing_key",
        "empty_array",
        "null",
        "numeric_mismatch",
        "zero_seq",
        "fallback",
        "no_event",
        "later_unrelated",
        "row_order",
    ] {
        let (_dir, conn) = database()?;
        let id = if case == "numeric_mismatch" { "1" } else { "e" };
        acceptance(&conn, id, "FAIL", Some("reason"))?;
        let expected = match case {
            "duplicate_rounds" => {
                // Insert the larger seq first to prove that rowid order, not insertion order, wins.
                event(
                    &conn,
                    Some(20),
                    "second",
                    "R",
                    ROUND_CLOSED,
                    json!({"published": [id]}),
                )?;
                event(
                    &conn,
                    Some(10),
                    "first",
                    "R",
                    ROUND_CLOSED,
                    json!({"published": [id]}),
                )?
            }
            "duplicate_members" => event(
                &conn,
                None,
                "close",
                "R",
                ROUND_CLOSED,
                json!({"published": [id, id]}),
            )?,
            "cross_run" => event(
                &conn,
                None,
                "other",
                "OTHER",
                ROUND_CLOSED,
                json!({"published": [id]}),
            )?,
            "zero_seq" => event(
                &conn,
                Some(0),
                "zero",
                "R",
                ROUND_CLOSED,
                json!({"published": [id]}),
            )?,
            "later_unrelated" => {
                let first = event(
                    &conn,
                    None,
                    "first",
                    "R",
                    ROUND_CLOSED,
                    json!({"published": [id]}),
                )?;
                event(
                    &conn,
                    None,
                    "later",
                    "R",
                    ROUND_CLOSED,
                    json!({"published": ["other"]}),
                )?;
                first
            }
            "missing_key" | "empty_array" | "null" | "numeric_mismatch" => {
                let payload = match case {
                    "missing_key" => json!({}),
                    "empty_array" => json!({"published": []}),
                    "null" => json!({"published": null}),
                    _ => json!({"published": [1, null, true]}),
                };
                event(&conn, None, "close", "R", ROUND_CLOSED, payload)?;
                0 // The fallback's actual seq is asserted below.
            }
            _ => 0,
        };
        let fallback = if case == "no_event" {
            0
        } else {
            event(
                &conn,
                None,
                &format!("{id}/evidence"),
                "R",
                "evidence.recorded",
                json!({}),
            )?
        };
        if case == "row_order" {
            for (id, status, reason) in [
                ("z", "UNKNOWN", None),
                ("a", "DEGRADED", Some("upstream")),
                ("m", "PASS", Some("")),
            ] {
                acceptance(&conn, id, status, reason)?;
            }
            conn.execute("UPDATE requirements SET release_class = 'degradable'", [])?;
        }
        let rows = assert_matches_legacy(&conn, "C", "AC", Some("S"), case)?;
        let row = rows
            .iter()
            .find(|r| r.evidence == id)
            .ok_or("missing row")?;
        assert_eq!(
            row.seq,
            if expected != 0 || case == "zero_seq" {
                expected
            } else {
                fallback
            },
            "{case}"
        );
        if case == "row_order" {
            assert_eq!(
                rows.iter().map(|r| r.evidence.as_str()).collect::<Vec<_>>(),
                ["a", "e", "m", "z"]
            );
            assert!(rows.iter().all(|r| r.degradable));
        }
        assert!(assert_matches_legacy(&conn, "C", "AC", None, case)?.is_empty());
        assert!(assert_matches_legacy(&conn, "other", "AC", Some("S"), case)?.is_empty());
        eprintln!("publication oracle: {case}: PASS");
    }
    Ok(())
}

#[test]
fn publication_seqs_record_keeps_the_smallest_seq_of_a_duplicate_id() -> R {
    // M4T03CL-001: a round this reconcile closes republishes an id the history already published; the
    // map keeps the history's (smaller) seq, 0 included (mutation M3B: `.max` passed every other test).
    let (_dir, conn) = database()?;
    acceptance(&conn, "e", "PASS", Some("observed"))?;
    event(
        &conn,
        Some(10),
        "first",
        "R",
        ROUND_CLOSED,
        json!({"published": ["e"]}),
    )?;
    event(
        &conn,
        Some(20),
        "second",
        "R",
        ROUND_CLOSED,
        json!({"published": ["e"]}),
    )?;
    event(
        &conn,
        Some(0),
        "zero",
        "R",
        ROUND_CLOSED,
        json!({"published": ["z"]}),
    )?;
    let mut work = Work::default();
    let mut seqs = PublicationSeqs::load(&conn, &mut work)?;
    assert_eq!(
        seqs.0.get("e"),
        Some(&10),
        "rowid order keeps the smaller seq"
    );
    assert_eq!(seqs.0.get("z"), Some(&0));
    seqs.record(["e", "fresh"], 30);
    assert_eq!(
        seqs.0.get("e"),
        Some(&10),
        "a larger seq does not replace the history's"
    );
    assert_eq!(
        seqs.0.get("fresh"),
        Some(&30),
        "an unpublished id takes the closing round's seq"
    );
    seqs.record(["z"], 7);
    assert_eq!(
        seqs.0.get("z"),
        Some(&0),
        "0 is a published seq, not a missing one"
    );
    seqs.record(["e"], 5);
    assert_eq!(seqs.0.get("e"), Some(&5), "a smaller seq wins");
    seqs.record(["dup", "dup"], 40);
    assert_eq!(seqs.0.get("dup"), Some(&40));
    Ok(())
}

#[test]
fn publication_seqs_loaded_once_serve_every_ac_of_the_candidate() -> R {
    // M4T03CL-002: the reconcile classifies each AC with the one map it loaded for the candidate. The budget
    // test above covers one call; here the same map serves several ACs and the history is not rescanned per AC.
    const ROUNDS: usize = 256;
    const ACS: usize = 4;
    let (_dir, mut conn) = database()?;
    conn.execute_batch(&format!(
        "INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES {}",
        (1..ACS)
            .map(|n| format!("('AC{n}', 'REQ', 'S', 'Query fixture {n}', 'unit')"))
            .collect::<Vec<_>>()
            .join(",")
    ))?;
    let tx = conn.transaction()?;
    for round in 0..ROUNDS {
        for noise in 0..20 {
            event(
                &tx,
                None,
                &format!("noise-{round}-{noise}"),
                "R",
                "noise",
                json!({}),
            )?;
        }
        event(
            &tx,
            None,
            &format!("close-{round}"),
            "R",
            ROUND_CLOSED,
            json!({"published": (0..8).map(|p| format!("old-{round}-{p}")).collect::<Vec<_>>()}),
        )?;
    }
    for ac in 0..ACS {
        for row in 0..16 {
            let id = format!("e{ac}-{row:04}");
            event(
                &tx,
                None,
                &format!("{id}/evidence"),
                "R",
                "evidence.recorded",
                json!({}),
            )?;
            acceptance_for(&tx, &format!("AC{ac}"), &id)?;
        }
    }
    tx.commit()?;
    let history = {
        let mut w = Work::default();
        PublicationSeqs::load(&conn, &mut w)?;
        w.0
    };
    assert!(history > 0);
    // The candidate's ACs classified with one map (what reconcile does) ...
    let mut shared = Work::default();
    let seqs = PublicationSeqs::load(&conn, &mut shared)?;
    let mut rows = Vec::new();
    for ac in 0..ACS {
        rows.push(ac_rows(
            &conn,
            "C",
            &format!("AC{ac}"),
            Some("S"),
            &seqs,
            &mut shared,
        )?);
    }
    assert!(rows.iter().all(|r| r.len() == 16), "every AC has its rows");
    // ... and the whole candidate costs less than two more history loads: a rescan per AC (or per row) would
    // multiply the history scan by the number of ACs (rows).
    eprintln!(
        "publication VM steps: history={history} one map over {ACS} ACs={} (a load per AC would be >= {})",
        shared.0,
        history * (ACS as i64 + 1)
    );
    assert!(
        shared.0 <= 3 * history,
        "the map loaded once was not reused across the ACs: {shared:?} (history {history})"
    );
    Ok(())
}

fn acceptance_for(conn: &Connection, ac: &str, id: &str) -> R {
    conn.execute(
        "INSERT INTO acceptance_results(ac_id, spec_id, candidate_id, evidence_id, status, reason)
         VALUES (?1, 'S', 'C', ?2, 'PASS', 'observed')",
        params![ac, id],
    )?;
    Ok(())
}
