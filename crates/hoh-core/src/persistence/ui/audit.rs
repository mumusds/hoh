//! Optional test-only transaction oracle. It observes real Store commits, never supplies reducer input.
use super::super::{PersistError, sqlite_error};
use rusqlite::{Connection, params, types::ValueRef};
use std::collections::{BTreeMap, BTreeSet};
type Rows = BTreeMap<String, Vec<Option<String>>>;
#[derive(Default)]
struct Snapshot {
    tasks: Rows,
    attempts: Rows,
    heads: Rows,
    attempt_heads: Rows,
    seq: i64,
    full: bool,
}
thread_local! { static BEFORE:std::cell::RefCell<Option<Snapshot>>=const {std::cell::RefCell::new(None)}; }
fn rows(c: &Connection, sql: &str) -> Result<Rows, PersistError> {
    let mut s = c.prepare(sql).map_err(sqlite_error)?;
    let n = s.column_count();
    s.query_map([], |r| {
        let mut values = Vec::new();
        for i in 1..n {
            values.push(match r.get_ref(i)? {
                ValueRef::Null => None,
                ValueRef::Integer(v) => Some(v.to_string()),
                ValueRef::Text(v) => Some(String::from_utf8_lossy(v).into_owned()),
                _ => unreachable!("audit scalar"),
            });
        }
        Ok((r.get(0)?, values))
    })
    .map_err(sqlite_error)?
    .collect::<Result<_, _>>()
    .map_err(sqlite_error)
}
fn snapshot(c: &Connection) -> Result<Snapshot, PersistError> {
    Ok(Snapshot {
        tasks: rows(
            c,
            "SELECT task_id,run_id,state FROM tasks WHERE role<>'doctor'",
        )?,
        attempts: rows(
            c,
            "SELECT attempt_id,task_id,state,started_at FROM attempts WHERE task_id IN (SELECT task_id FROM tasks WHERE role<>'doctor')",
        )?,
        heads: rows(
            c,
            "SELECT task_id,run_id,state FROM ui_task_heads WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1 AND index_ready=1 AND access_version=5)",
        )?,
        attempt_heads: rows(
            c,
            "SELECT attempt_id,task_id,state,started_at FROM ui_attempt_heads WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1 AND index_ready=1 AND access_version=5)",
        )?,
        seq: super::super::commands::max_seq(c)?,
        full: false,
    })
}
#[derive(Debug)]
pub(in super::super) struct Enabled;
impl super::super::FaultHooks for Enabled {
    fn ui_equivalence(&self) -> bool {
        true
    }
}
pub(in super::super) fn begin(c: &Connection, enabled: bool) -> Result<(), PersistError> {
    if enabled || std::env::var_os("HOH_CR044_EQUIVALENCE").is_some() {
        let mut before = snapshot(c)?;
        before.full = enabled;
        BEFORE.with(|b| *b.borrow_mut() = Some(before));
    }
    Ok(())
}
fn changed(before: &Rows, after: &Rows) -> BTreeSet<String> {
    after
        .iter()
        .filter(|(id, row)| before.get(*id) != Some(*row))
        .map(|(id, _)| id.clone())
        .collect()
}
/// CR046-700: the facts that make an event-less STALE of a judged ACCEPTED candidate legitimate.
fn event_less_stale(
    c: &Connection,
    run: &str,
    candidate: &str,
    accepted_seq: i64,
) -> Result<bool, PersistError> {
    use rusqlite::OptionalExtension as _;
    let accepted: Option<i64> = c
        .query_row(
            "SELECT seq FROM events WHERE event_id=?1 AND kind='candidate.accepted'",
            [crate::ids::child_id(candidate, "accepted")],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    if accepted != Some(accepted_seq) {
        return Ok(false);
    }
    let (judgment_id, judgment_kind) = super::super::recovery::judgment(candidate);
    let judgment: Option<(i64, Option<String>)> = c
        .query_row(
            "SELECT seq,json_extract(payload_json,'$.reason') FROM events WHERE event_id=?1 AND kind=?2",
            params![judgment_id, judgment_kind.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((judged, Some(reason))) = judgment else {
        return Ok(false);
    };
    if judged <= accepted_seq || reason != "evidence_unrecoverable" {
        return Ok(false);
    }
    let refrozen: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE run_id=?1 AND kind='candidate.frozen' AND seq>?2)",
            params![run, accepted_seq],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    Ok(!refrozen)
}

pub(in super::super) fn verify(c: &Connection) -> Result<(), PersistError> {
    let Some(before) = BEFORE.with(|b| b.borrow_mut().take()) else {
        return Ok(());
    };
    if !super::status_counted(c, &mut Default::default())?.index_ready {
        return Ok(());
    }
    let after = snapshot(c)?;
    let kinds: Vec<String> = c
        .prepare("SELECT kind FROM events WHERE seq>?1 ORDER BY seq")
        .map_err(sqlite_error)?
        .query_map([before.seq], |r| r.get(0))
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    // Independent authority oracle, at this commit H: do not use the reducer to construct expected values.
    // Per Run, `completed` equals the authority. The authority's ACCEPTED candidate (at most one) must be the
    // frontier's candidate, ACCEPTED, with accepted_seq equal to the seq of its `child_id(c,"accepted")` event
    // (CR046-400). A frontier ACCEPTED without an authority ACCEPTED candidate is refused, with one stated
    // exclusion (CR046-401, narrowed by CR046-700): on a Run that is not COMPLETED, recovery's spec_changed
    // turns a judged ACCEPTED candidate STALE without an event, so there the frontier may stay ACCEPTED while
    // the authority is STALE. It holds only when the candidate's `child_id(c,"accepted")` event has the
    // frontier's accepted_seq, its judgment `child_id(c,"stale")` is a later `evidence_unrecoverable` (which
    // keeps ACCEPTED), and the Run has no `candidate.frozen` after the acceptance (which would replace the
    // frontier). Other candidate states are intentionally collapsed (REJECTED is not a frontier event).
    let mut run_query = c.prepare("SELECT r.run_id, r.state='COMPLETED', coalesce(h.completed,0), coalesce(h.candidate_state='ACCEPTED',0), h.candidate_id, h.accepted_seq, (SELECT x.state FROM candidates x WHERE x.candidate_id=h.candidate_id) FROM runs r LEFT JOIN ui_project_baseline_runs h ON h.run_id=r.run_id AND h.generation=(SELECT generation FROM ui_index_generations WHERE active=1 AND index_ready=1 AND access_version=5) ORDER BY r.run_id").map_err(sqlite_error)?;
    type RunRow = (
        String,
        bool,
        bool,
        bool,
        Option<String>,
        Option<i64>,
        Option<String>,
    );
    let run_rows: Vec<RunRow> = run_query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    let mut run_count = 0;
    for (
        run,
        completed,
        derived_completed,
        derived_accepted,
        candidate,
        accepted_seq,
        authority_state,
    ) in run_rows
    {
        let accepted: Vec<String> = c
            .prepare("SELECT candidate_id FROM candidates WHERE run_id=?1 AND state='ACCEPTED' ORDER BY candidate_id LIMIT 2")
            .map_err(sqlite_error)?
            .query_map([&run], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?;
        let authority = match accepted.as_slice() {
            [] => None,
            [id] => {
                use rusqlite::OptionalExtension as _;
                let seq: Option<i64> = c
                    .query_row(
                        "SELECT seq FROM events WHERE event_id=?1",
                        [crate::ids::child_id(id, "accepted")],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(sqlite_error)?;
                Some((id.clone(), seq))
            }
            _ => {
                return Err(PersistError::IntegrityViolation(format!(
                    "CR046_EQUIVALENCE Run {run}: more than one ACCEPTED candidate {accepted:?}"
                )));
            }
        };
        let frontier = derived_accepted.then(|| (candidate.clone(), accepted_seq));
        let equal = completed == derived_completed
            && match (&authority, &frontier) {
                (Some((id, seq)), Some((frontier_id, frontier_seq))) => {
                    frontier_id.as_ref() == Some(id) && seq.is_some() && seq == frontier_seq
                }
                (None, None) => accepted_seq.is_none(),
                (None, Some((Some(frontier_id), Some(frontier_seq)))) => {
                    !completed
                        && authority_state.as_deref() == Some("STALE")
                        && event_less_stale(c, &run, frontier_id, *frontier_seq)?
                }
                (None, Some(_)) => false,
                (Some(_), None) => false,
            };
        if !equal {
            let detail = format!(
                "CR046_EQUIVALENCE Run {run}: authority completed={completed} accepted={authority:?}, frontier completed={derived_completed} accepted={frontier:?} candidate={candidate:?} accepted_seq={accepted_seq:?} candidate_authority_state={authority_state:?}, events={kinds:?}"
            );
            eprintln!("{detail}");
            return Err(PersistError::IntegrityViolation(detail));
        }
        run_count += 1;
    }
    eprintln!(
        "CR046_EQUIVALENCE H={} runs={run_count} accepted_completed=equal candidate_and_accepted_seq=equal",
        after.seq
    );

    let mut tasks = changed(&before.tasks, &after.tasks)
        .union(&changed(&before.heads, &after.heads))
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut attempts = changed(&before.attempts, &after.attempts)
        .union(&changed(&before.attempt_heads, &after.attempt_heads))
        .cloned()
        .collect::<BTreeSet<_>>();
    if before.full {
        tasks = after
            .tasks
            .keys()
            .chain(after.heads.keys())
            .cloned()
            .collect();
        attempts = after
            .attempts
            .keys()
            .chain(after.attempt_heads.keys())
            .cloned()
            .collect();
    }
    for id in &attempts {
        if let Some(Some(task)) = after.attempts.get(id).and_then(|r| r.first())
            && after.heads.contains_key(task)
        {
            tasks.insert(task.clone());
        }
    }
    for (label, ids, authority, derived) in [
        ("Task", &tasks, &after.tasks, &after.heads),
        ("Attempt", &attempts, &after.attempts, &after.attempt_heads),
    ] {
        for id in ids {
            if authority.get(id) != derived.get(id) {
                let detail = format!(
                    "CR044_EQUIVALENCE {label} {id}: authority={:?}, derived={:?}, events={kinds:?}",
                    authority.get(id),
                    derived.get(id)
                );
                eprintln!("{detail}");
                return Err(PersistError::IntegrityViolation(detail));
            }
        }
    }
    for id in &tasks {
        let equal:bool=c.query_row("SELECT h.state=f.state AND h.known=f.rank_known AND h.started_sec=f.started_sec AND h.started_ns=f.started_ns FROM ui_task_heads h JOIN ui_task_facts f ON f.generation=h.generation AND f.task_id=h.task_id WHERE h.generation=(SELECT generation FROM ui_index_generations WHERE active=1) AND h.task_id=?1 ORDER BY f.seq DESC LIMIT 1",[id],|r|r.get(0)).map_err(sqlite_error)?;
        if !equal {
            return Err(PersistError::IntegrityViolation(format!(
                "CR044_EQUIVALENCE latest fact {id}"
            )));
        }
    }
    // Cover the exact derived ranking against authoritative Attempts, including unknown and ties.
    for id in &tasks {
        let (count,attempt):(i64,Option<String>)=c.query_row("SELECT min(count(*),2),CASE count(*) WHEN 1 THEN min(attempt_id) END FROM attempts WHERE task_id=?1 AND state='RUNNING'",[id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sqlite_error)?;
        let fact:(i64,Option<String>)=c.query_row("SELECT running_count,running_attempt_id FROM ui_task_facts WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1) AND task_id=?1 ORDER BY seq DESC LIMIT 1",params![id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sqlite_error)?;
        if fact != (count, attempt) {
            return Err(PersistError::IntegrityViolation(format!(
                "CR044_EQUIVALENCE running summary {id}"
            )));
        }
    }
    for id in &tasks {
        let starts: Vec<Option<String>> = c
            .prepare("SELECT started_at FROM attempts WHERE task_id=?1 AND state='RUNNING'")
            .map_err(sqlite_error)?
            .query_map([id], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?;
        let time = if starts.len() == 1 {
            starts[0]
                .as_deref()
                .and_then(super::super::ui_task::parse_utc_instant)
        } else {
            None
        };
        let expected = (
            time.is_some(),
            time.map_or(0, |t| t.0 as i64),
            time.map_or(0, |t| i64::from(t.1)),
        );
        let rank:(bool,i64,i64)=c.query_row("SELECT known,started_sec,started_ns FROM ui_task_heads WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1) AND task_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(sqlite_error)?;
        if rank != expected {
            return Err(PersistError::IntegrityViolation(format!(
                "CR044_EQUIVALENCE rank {id}: {rank:?} != {expected:?}"
            )));
        }
    }
    if before.full {
        let runs = after
            .tasks
            .values()
            .filter_map(|r| r[0].clone())
            .collect::<BTreeSet<_>>();
        for run in runs {
            let ids = after
                .tasks
                .iter()
                .filter(|(_, r)| {
                    r[0].as_deref() == Some(&run) && r[1].as_deref() == Some("RUNNING")
                })
                .map(|(id, _)| id)
                .collect::<Vec<_>>();
            let mut ranked = Vec::new();
            for id in ids {
                let starts = after
                    .attempts
                    .values()
                    .filter(|r| r[0].as_deref() == Some(id) && r[1].as_deref() == Some("RUNNING"))
                    .collect::<Vec<_>>();
                let rank = if starts.len() == 1 {
                    starts[0][2]
                        .as_deref()
                        .and_then(super::super::ui_task::parse_utc_instant)
                } else {
                    None
                };
                ranked.push((rank, id.clone()));
            }
            ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let expected = ranked.first().map(|r| r.1.clone());
            use rusqlite::OptionalExtension as _;
            let actual:Option<Option<String>>=c.query_row("SELECT task_id FROM ui_run_winner_facts WHERE generation=(SELECT generation FROM ui_index_generations WHERE active=1) AND run_id=?1 ORDER BY seq DESC LIMIT 1",[&run],|r|r.get(0)).optional().map_err(sqlite_error)?;
            if actual != Some(expected.clone()) {
                return Err(PersistError::IntegrityViolation(format!(
                    "CR044_EQUIVALENCE winner {run}: {actual:?} != {expected:?}"
                )));
            }
        }
    }
    eprintln!(
        "CR044_EQUIVALENCE {}",
        serde_json::json!({"through":after.seq,"events":kinds,"tasks":tasks,"attempts":attempts})
    );
    Ok(())
}

/// Query-only fixtures start at H=0. Production birth/transition completeness is tested by Enabled
/// Store sequences, while these fixtures retain the original ranking and phase assertions.
pub(in crate::persistence) fn query_fixture(
    c: &Connection,
    id: &str,
    attempt: bool,
) -> Result<(), PersistError> {
    let change = if attempt {
        let (task, state): (String, String) = c
            .query_row(
                "SELECT task_id,state FROM attempts WHERE attempt_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sqlite_error)?;
        super::reducer::Change::Attempt {
            id: id.into(),
            task: Some(task),
            state,
        }
    } else {
        let state: String = c
            .query_row("SELECT state FROM tasks WHERE task_id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(sqlite_error)?;
        super::reducer::Change::Task {
            id: id.into(),
            state,
            birth: true,
            guard: super::reducer::Guard::Always,
        }
    };
    c.execute(
        "DELETE FROM ui_run_winner_facts WHERE generation=1 AND seq=0",
        [],
    )
    .map_err(sqlite_error)?;
    super::reducer::apply(c, 1, 0, &[change])
}
