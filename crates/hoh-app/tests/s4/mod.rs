//! Shared S4 synchronization. Gates or unanswered questions hold producers; quiescence drains
//! their preceding writes (for a gated attempt: what its agent wrote before parking, FLAKE-32);
//! S4Hold then rejects the first write during every dependent UI wait.

use crate::{
    pty::{self, Pty, R},
    world,
};
use std::time::Duration;

// The runner can deliver these even when their run is BLOCKED. A team checkpoint only
// prepares them; receipt + ACKED + handoff.delivered commit later (FLAKE-20).
const PENDING_SESSION_STARTS: &str = "FROM outbox o JOIN runs r ON r.run_id = o.run_id \
     WHERE r.state NOT IN ('CANCELLED', 'FAILED', 'COMPLETED', 'INCOMPLETE') \
       AND o.state <> 'ACKED' AND json_extract(o.payload_json, '$.notice') = 'runtime' \
       AND json_extract(o.payload_json, '$.kind') = 'session.start'";

/// Whether a repeat of this pre-gate frame publishes nothing (FLAKE-32, R-100/R-201, R-300).
///
/// The only accepted shape is a Pi `response` the normaliser publishes nothing for on repeat.
/// `frame` is the shape the scripted agent recorded (`kind`, top-level `keys`, `success` when
/// present, `error_is_string` when `error` is present). Proof, `crates/hoh-agents/src/public_stream.rs`:
/// - `success` is boolean true, so the error part at :1093-1113 is not published;
/// - every top-level key is reviewed (`type` / `success` / `error` mapped, `command` / `data` / `id`
///   ignored; pi-rpc-v1 `reviewed-keys.json` `response`) and `error`, when present, is a string, so
///   the key check has no non-frame finding and :1063's `reject` does not publish the gap at :634
///   (`blocks` names nothing for a response, so the gap is unnamed);
/// - `pi` (:1546) maps no `response`, so the frame reaches `record_unmapped` at :1115-1116, and a
///   later frame of that kind returns nothing (:943-945).
///
/// A `success: false` response is not this shape: with a non-empty error it publishes that error
/// every time (:1093-1113). A response with an unreviewed key publishes a gap every time
/// (:1063 -> :634). The scripted pi's get_state and prompt responses are this shape.
fn silent_repeat(agent: &str, frame: &serde_json::Value) -> bool {
    if agent != "pi" || frame["kind"] != "response" {
        return false;
    }
    let Some(keys) = frame["keys"].as_array() else {
        return false;
    };
    // Reviewed top-level keys of a Pi response. Any other key is `Finding::Unreviewed`.
    const REVIEWED: &[&str] = &["command", "data", "error", "id", "success", "type"];
    if keys
        .iter()
        .any(|key| key.as_str().is_none_or(|key| !REVIEWED.contains(&key)))
    {
        return false;
    }
    // Boolean true. Absent, non-bool, or false is not the shape :1115-1116 proves silent.
    if frame["success"].as_bool() != Some(true) {
        return false;
    }
    // A non-string `error` is `Finding::Type` and :1063 rejects it on every frame.
    !matches!(
        frame.get("error_is_string"),
        Some(serde_json::Value::Bool(false))
    )
}

/// DC-T06S4-HOLD start facts (FLAKE-32): which in-flight attempts of the World (PREPARED,
/// STARTING, RUNNING) are held. An attempt is held only when
/// (a) it is RUNNING (it is RUNNING before its first frame: the start gate opens after the
///     RUNNING commit, so this alone proves nothing);
/// (b) its scripted agent's last `parked.jsonl` record parks it at a test gate whose file does
///     not exist, and it has not left that gate (R-102: its `left` record, written before
///     anything after the gate, ends the park even when the test removes the file again);
/// (c) with L the receive offset of its last pre-gate frame of a kind new to the attempt, every
///     later pre-gate frame (its tail) is one [`silent_repeat`] accepts for its agent, and
///     its committed parts reach L.
/// Proven then, for the scripted claude and pi (no S4 hold parks another agent): every part its
/// pre-gate frames publish is committed. A part at offset >= L is the L frame's own (the tail
/// publishes nothing); each Claude and Pi path that publishes it first flushes pending coalesced
/// text (public_stream.rs:930, :1134; a streamed delta's own part is that text), and the drain
/// commits in publish order. Any other tail is refused, not waited for: a repeated mapped kind
/// publishes again (each Claude assistant text, :1133), and streamed text can be published after
/// a later frame by the 50 ms timer (process.rs:833) under an earlier receive offset, so no
/// offset proves it written. An L frame that publishes nothing yet keeps (c) waiting, never admits.
/// Outside this rule: stderr (no event), lease renewals (an `UPDATE leases`, no snapshot column),
/// the `public_storage_backpressure` diagnostic a retried SQLITE_BUSY writes after its part row is
/// visible (host/public_stream.rs:351; R-103, low, deferred), and the window after `park` sees the
/// gate file and before it writes the `left` line (R-301). `S4Hold::check` does not read
/// `parked.jsonl`, so that line itself is not seen there. A capture in the window can satisfy (b);
/// the hold then breaks only at the next product event.
/// Returns (held, unwritten).
fn start_facts(world: &world::World) -> R<(Vec<serde_json::Value>, Vec<serde_json::Value>)> {
    let parks = parked(world)?;
    let inflight = world.rows(
        "SELECT a.attempt_id, a.state, (SELECT max(p.received_offset) FROM public_native_parts p \
                                       WHERE p.attempt_id = a.attempt_id) AS committed_offset \
         FROM attempts a WHERE a.state IN ('PREPARED', 'STARTING', 'RUNNING') ORDER BY a.attempt_id",
    )?;
    let (mut held, mut unwritten) = (Vec::new(), Vec::new());
    for row in inflight {
        let attempt = row["attempt_id"].as_str().ok_or("in-flight attempt id")?;
        let committed = row["committed_offset"].as_i64();
        let park = parks.get(attempt);
        let agent = park.and_then(|p| p["agent"].as_str()).unwrap_or("");
        let gate = park.and_then(|p| p["gate"].as_str());
        let left = park.is_some_and(|p| p["left"] == true);
        let kinds = park
            .and_then(|p| p["kinds"].as_array())
            .cloned()
            .unwrap_or_default();
        let frames = park
            .and_then(|p| p["frames"].as_array())
            .cloned()
            .unwrap_or_default();
        let last_new_kind = (0..kinds.len())
            .rev()
            .find(|&at| !kinds[..at].contains(&kinds[at]))
            .map(|at| at as i64);
        // The first tail frame the predicate does not prove silent. A missing shape is not silent.
        let tail = last_new_kind.and_then(|last| {
            (last as usize + 1..kinds.len()).find(|&at| match frames.get(at) {
                Some(frame) => !silent_repeat(agent, frame),
                None => true,
            })
        });
        let reason = if row["state"] != "RUNNING" {
            Some("not running")
        } else if park.is_none() {
            Some("not parked at a test gate")
        } else if gate.is_none_or(|gate| world.fakes().join(gate).exists()) {
            Some("its gate is open")
        } else if left {
            Some("left its gate")
        } else if tail.is_some() {
            Some("pre-gate tail may still publish")
        } else if last_new_kind.is_some_and(|last| committed.is_none_or(|got| got < last)) {
            Some("pre-gate public facts not committed")
        } else {
            None
        };
        let fact = serde_json::json!({
            "attempt_id": attempt, "state": row["state"], "agent": agent, "gate": gate,
            "left": left, "pre_gate_kinds": kinds, "last_new_kind_offset": last_new_kind,
            "tail_offset": tail, "tail_kind": tail.map(|at| &kinds[at]),
            "committed_offset": committed,
        });
        match reason {
            Some(reason) => unwritten.push(serde_json::json!({"reason": reason, "attempt": fact})),
            None => held.push(fact),
        }
    }
    Ok((held, unwritten))
}

/// The last record of each attempt in the scripted agents' `parked.jsonl`: a park, or the `left`
/// record of the gate it parked at (R-102). A last line without its newline is still being
/// appended and is not a record yet; any complete line must parse.
fn parked(world: &world::World) -> R<std::collections::BTreeMap<String, serde_json::Value>> {
    let text = match std::fs::read_to_string(world.fakes().join("parked.jsonl")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let mut parks = std::collections::BTreeMap::new();
    for line in text
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
    {
        let park: serde_json::Value = serde_json::from_str(line)?;
        let attempt = park["attempt_id"]
            .as_str()
            .ok_or_else(|| format!("park without attempt_id: {line}"))?
            .to_owned();
        parks.insert(attempt, park);
    }
    Ok(parks)
}

/// FLAKE-32 probes: wait, by the scripted agents' own `parked.jsonl` and not by time, until each
/// named attempt's last record parks it at the named gate. The 60 s bound only ends the test.
#[allow(dead_code)] // Used by the tui_pty probes, not by m4t06_s4.
pub(super) fn s4_await_parked(world: &world::World, parks: &[(&str, &str)]) -> R {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let last = parked(world)?;
        let missing: Vec<&(&str, &str)> = parks
            .iter()
            .filter(|(attempt, gate)| {
                last.get(*attempt)
                    .is_none_or(|park| park["gate"] != *gate || park["left"] == true)
            })
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            return Err(
                format!("not parked within 60s: {missing:?}; last records {last:?}").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// FLAKE-32 probes: what [`S4Hold::capture`]'s start-fact refusal `error` names, per refused
/// attempt (`{reason, attempt: <its fact>}`). Any other error is no refusal.
#[allow(dead_code)] // Used by the tui_pty probes, not by m4t06_s4.
pub(super) fn s4_refusals(error: &str) -> R<std::collections::BTreeMap<String, serde_json::Value>> {
    let facts = error
        .strip_prefix("cannot enter S4 hold: unwritten start facts ")
        .ok_or_else(|| format!("not a start-fact refusal: {error}"))?;
    let facts: Vec<serde_json::Value> = serde_json::from_str(facts)?;
    facts
        .into_iter()
        .map(|refusal| {
            let attempt = refusal["attempt"]["attempt_id"]
                .as_str()
                .ok_or_else(|| format!("refusal without attempt id: {refusal}"))?
                .to_owned();
            Ok((attempt, refusal))
        })
        .collect()
}

/// Wait until Commander supervision has settled for `run` (FLAKE-17 / T06S4-105 pattern):
/// at least `min_iterations` `iteration.completed` events committed, zero PENDING supervisor triggers,
/// zero open commander tasks, zero in-flight attempts except an optional `held_task` parked on its
/// gate with its pre-gate public facts committed ([`start_facts`]),
/// `supervisor_cursor.last_handled_seq >= max(seq)` for the run, and zero undisposed
/// `supervisor.output` events. When `expect_end_triggers` is true (all work tasks accepted), also
/// requires `iteration.completed`, `milestone_ready`, and `release_request` triggers to be HANDLED
/// with SETTLED commander turns. Every other run must be BLOCKED on its test-controlled
/// question or ended, with no in-flight attempt. Checkpoints, session.start deliveries and
/// supervision are drained across the whole World before any global hold is captured.
pub(super) fn s4_await_quiescent(
    world: &world::World,
    run: &str,
    held_task: Option<&str>,
    min_iterations: i64,
    expect_end_triggers: bool,
) -> R {
    s4_await_quiescent_tasks(
        world,
        run,
        &held_task.into_iter().collect::<Vec<_>>(),
        min_iterations,
        expect_end_triggers,
    )
}

/// FLAKE-32 probes only: [`s4_await_quiescent_tasks`] for held attempts the probe itself keeps
/// from proving their start facts (their public drains held, or their agents kept off a closed
/// gate), so those are not waited for. The probe must then show that [`S4Hold::capture`] refuses;
/// nothing else may use this wait.
#[allow(dead_code)] // Used by the tui_pty probe, not by m4t06_s4.
pub(super) fn s4_await_quiescent_tasks_drains_held(
    world: &world::World,
    run: &str,
    held_tasks: &[&str],
    min_iterations: i64,
    expect_end_triggers: bool,
) -> R {
    await_quiescent(
        world,
        run,
        held_tasks,
        min_iterations,
        expect_end_triggers,
        false,
    )
}

/// [`s4_await_quiescent`] for several held tasks. Also waits until no in-flight attempt of the
/// World has an unwritten start fact ([`start_facts`]).
pub(super) fn s4_await_quiescent_tasks(
    world: &world::World,
    run: &str,
    held_tasks: &[&str],
    min_iterations: i64,
    expect_end_triggers: bool,
) -> R {
    await_quiescent(
        world,
        run,
        held_tasks,
        min_iterations,
        expect_end_triggers,
        true,
    )
}

fn await_quiescent(
    world: &world::World,
    run: &str,
    held_tasks: &[&str],
    min_iterations: i64,
    expect_end_triggers: bool,
    require_start_facts: bool,
) -> R {
    let end_clause = if expect_end_triggers {
        format!(
            "AND (SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'milestone_ready') >= 1 \
             AND (SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'release_request') >= 1 \
             AND (SELECT count(DISTINCT fingerprint) FROM supervisor_triggers st \
                  WHERE st.run_id = '{run}' AND st.state = 'HANDLED' \
                  AND (st.fingerprint LIKE 'iteration.completed/%' \
                       OR st.fingerprint LIKE 'milestone_ready/%' \
                       OR st.fingerprint LIKE 'release_request/%') \
                  AND EXISTS (SELECT 1 FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
                              WHERE t.task_id LIKE st.trigger_id || '/turn/%' AND a.state = 'SETTLED')) >= 3 "
        )
    } else {
        String::new()
    };
    let inflight_clause = if !held_tasks.is_empty() {
        let tids = held_tasks
            .iter()
            .map(|tid| format!("'{tid}'"))
            .collect::<Vec<_>>()
            .join(",");
        let count = held_tasks.len();
        format!(
            "AND (SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                  WHERE t.run_id = '{run}' AND t.task_id NOT IN ({tids}) \
                    AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) = 0 \
             AND (SELECT count(*) FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
                  WHERE t.run_id = '{run}' AND t.task_id IN ({tids}) \
                    AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) = {count} \
             AND (SELECT count(DISTINCT t.task_id) FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
                  WHERE t.run_id = '{run}' AND t.task_id IN ({tids}) \
                    AND t.state = 'RUNNING' AND a.state = 'RUNNING') = {count} "
        )
    } else {
        // No unfinished work is only a transient gap in RUNNING: the last runner step can
        // still emit STALLED. The unanswered BLOCKED question is the test-controlled hold.
        format!(
            "AND (SELECT state FROM runs WHERE run_id = '{run}') = 'BLOCKED' \
             AND (SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                  WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) = 0 "
        )
    };
    let quiet = format!(
        "SELECT CASE WHEN \
         (SELECT count(*) FROM events WHERE run_id = '{run}' AND kind = 'iteration.completed') >= {min_iterations} \
         {end_clause}\
         AND NOT EXISTS (SELECT 1 FROM runs r WHERE r.state NOT IN ('CANCELLED', 'FAILED', 'COMPLETED', 'INCOMPLETE') \
             AND r.config_revision < (SELECT coalesce(max(tr.revision), 0) FROM team_revisions tr \
                                      WHERE tr.project_id = r.project_id AND tr.state = 'APPLIED')) \
         AND NOT EXISTS (SELECT 1 {PENDING_SESSION_STARTS}) \
         AND NOT EXISTS (SELECT 1 FROM runs r WHERE r.run_id <> '{run}' \
             AND r.state NOT IN ('BLOCKED', 'CANCELLED', 'FAILED', 'COMPLETED', 'INCOMPLETE')) \
         AND NOT EXISTS (SELECT 1 FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id <> '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) \
         AND (SELECT count(*) FROM supervisor_triggers WHERE state = 'PENDING') = 0 \
         {inflight_clause}\
         AND (SELECT count(*) FROM tasks WHERE role = 'commander' \
              AND state NOT IN ('IMPLEMENTED', 'CANCELLED', 'ACCEPTED')) = 0 \
         AND NOT EXISTS (SELECT 1 FROM runs r \
             WHERE r.state NOT IN ('CANCELLED', 'FAILED', 'COMPLETED', 'INCOMPLETE') \
               AND coalesce((SELECT last_handled_seq FROM supervisor_cursor WHERE run_id = r.run_id), -1) \
                   < (SELECT coalesce(max(seq), 0) FROM events WHERE run_id = r.run_id)) \
         AND (SELECT count(*) FROM events o WHERE o.kind = 'supervisor.output' \
              AND NOT EXISTS (SELECT 1 FROM events e WHERE e.run_id = o.run_id \
                  AND e.kind IN ('supervisor.output_disposed', 'decision.applied', 'decision.rejected') \
                  AND json_extract(e.payload_json, '$.output_id') = json_extract(o.payload_json, '$.output_id'))) = 0 \
         THEN '1' ELSE '0' END"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        // Start facts first: once proven, the held attempts cannot commit before their gates open,
        // so the quiet read that follows also covers whatever their drains committed.
        let unwritten = if require_start_facts {
            start_facts(world)?.1
        } else {
            Vec::new()
        };
        if unwritten.is_empty() && world.query(&quiet)? == "1" {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            let pending = world.query(&format!(
                "SELECT count(*) FROM supervisor_triggers WHERE run_id = '{run}' AND state = 'PENDING'"
            ))?;
            let inflight = world.query(&format!(
                "SELECT group_concat(t.task_id || ':' || a.state, ',') FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
            ))?;
            let cursor = world.query(&format!(
                "SELECT coalesce(last_handled_seq, -1) FROM supervisor_cursor WHERE run_id = '{run}'"
            ))?;
            let max_seq = world.query(&format!(
                "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}'"
            ))?;
            let pending_starts = world.rows(&format!(
                "SELECT o.run_id, o.message_id, o.state {PENDING_SESSION_STARTS}"
            ))?;
            let runs =
                world.rows("SELECT run_id, state, config_revision FROM runs ORDER BY run_id")?;
            return Err(format!(
                "s4 run {run} not quiescent within 60s: pending_triggers={pending} \
                 inflight={inflight} cursor={cursor} max_seq={max_seq}; runs={runs:?}; pending session.start={pending_starts:?}; \
                 unwritten start facts={}",
                serde_json::to_string(&unwritten)?
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// DC-T06S4-HOLD: the committed boundary and attempt states of a held run, read together.
pub(super) struct S4Hold<'a> {
    pub(super) world: &'a world::World,
    pub(super) run: String,
    pub(super) max_seq: i64,
    pub(super) run_seq: i64,
    pub(super) attempts: serde_json::Value,
    pending_session_starts: Vec<serde_json::Value>,
}

impl<'a> S4Hold<'a> {
    pub(super) fn capture(world: &'a world::World, run: &str) -> R<Self> {
        // Before the snapshot: proven start facts cannot move it; facts committed after the
        // snapshot but before this check would.
        let (held_facts, unwritten) = start_facts(world)?;
        if !unwritten.is_empty() {
            return Err(format!(
                "cannot enter S4 hold: unwritten start facts {}",
                serde_json::to_string(&unwritten)?
            )
            .into());
        }
        let held = Self::read(world, run)?;
        if !held.pending_session_starts.is_empty() {
            return Err(format!(
                "cannot enter S4 hold: pending session.start {}",
                serde_json::to_string(&held.pending_session_starts)?
            )
            .into());
        }
        eprintln!(
            "S4 hold: run={} max_seq={} run_seq={} pending_session_starts=[] attempts={} held_start_facts={}",
            held.run,
            held.max_seq,
            held.run_seq,
            held.attempts,
            serde_json::to_string(&held_facts)?
        );
        Ok(held)
    }

    fn read(world: &'a world::World, run: &str) -> R<Self> {
        let row = world
            .rows(&format!(
                "SELECT (SELECT coalesce(max(seq), 0) FROM events) AS max_seq, \
                 (SELECT coalesce(max(seq), 0) FROM events WHERE run_id = '{run}') AS run_seq, \
                 (SELECT json_group_array(json_object('message_id', o.message_id, 'run_id', o.run_id, \
                     'role_epoch', o.role_epoch, 'state', o.state)) {PENDING_SESSION_STARTS}) AS pending_session_starts, \
                 (SELECT json_group_array(json_object('attempt_id', a.attempt_id, 'role', t.role, \
                     'role_epoch', a.role_epoch, 'state', a.state, 'task_state', t.state, 'started_at', a.started_at, 'ended_at', a.ended_at)) \
                  FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = '{run}') AS attempts"
            ))?
            .pop()
            .ok_or("hold snapshot missing")?;
        let mut attempts: Vec<serde_json::Value> =
            serde_json::from_str(row["attempts"].as_str().ok_or("hold attempts missing")?)?;
        attempts.sort_by(|a, b| a["attempt_id"].as_str().cmp(&b["attempt_id"].as_str()));
        Ok(Self {
            world,
            run: run.to_owned(),
            max_seq: row["max_seq"].as_i64().ok_or("hold max seq missing")?,
            run_seq: row["run_seq"].as_i64().ok_or("hold run seq missing")?,
            attempts: serde_json::Value::Array(attempts),
            pending_session_starts: serde_json::from_str(
                row["pending_session_starts"]
                    .as_str()
                    .ok_or("hold pending session starts missing")?,
            )?,
        })
    }

    // The scenario deliberately advances another run before capturing the final global H1.
    // Only that setup window uses this run-scoped check; every held screen uses check().
    #[allow(dead_code)] // Used by the other-run setup in tui_pty, not by m4t06_s4.
    pub(super) fn check_run(&self) -> R {
        self.check_run_at(&Self::read(self.world, &self.run)?)
    }

    pub(super) fn check(&self) -> R {
        let now = Self::read(self.world, &self.run)?;
        if now.max_seq != self.max_seq {
            let first = self.world.query(&format!(
                "SELECT seq || ' ' || kind || ' run_id=' || coalesce(run_id, '<global>') \
                 FROM events WHERE seq > {} ORDER BY seq LIMIT 1",
                self.max_seq
            ))?;
            return Err(format!(
                "hold broken by #{first}: held run={} max_seq={} -> {} run_seq={} -> {}; held attempts={}; current attempts={}",
                self.run, self.max_seq, now.max_seq, self.run_seq, now.run_seq, self.attempts, now.attempts
            ).into());
        }
        self.check_run_at(&now)
    }

    fn check_run_at(&self, now: &Self) -> R {
        if now.run_seq != self.run_seq {
            let first = self.world.query(&format!(
                "SELECT seq || ' ' || kind FROM events WHERE run_id = '{}' \
                 AND seq > {} ORDER BY seq LIMIT 1",
                self.run, self.run_seq
            ))?;
            return Err(format!(
                "hold broken by #{first}: run={} held max_seq={} run_seq={}; held attempts={}; current attempts={}",
                self.run, self.max_seq, self.run_seq, self.attempts, now.attempts
            )
            .into());
        }
        if now.attempts != self.attempts {
            return Err(format!(
                "hold broken without a run event: run={} held attempts={}; current attempts={}",
                self.run, self.attempts, now.attempts
            )
            .into());
        }
        Ok(())
    }

    pub(super) fn screen_until(
        &self,
        pty: &Pty,
        rows: u16,
        cols: u16,
        timeout: Duration,
        want: impl Fn(&str) -> bool,
    ) -> R<String> {
        pty::screen_until_checked(pty, rows, cols, timeout, &|| self.check(), want)
    }

    pub(super) fn status_page(&self, pty: &mut Pty, rows: u16, cols: u16) -> R<String> {
        pty::read_status_page_checked(pty, rows, cols, &|| self.check())
    }

    pub(super) fn focus_role(&self, pty: &mut Pty, rows: u16, cols: u16, role: &str) -> R<String> {
        pty::focus_role_checked(pty, rows, cols, role, &|| self.check())
    }
}

#[cfg(test)]
mod parked_tests {
    use super::{R, parked, world::World};
    use serde_json::json;

    /// FLK3639-R-200 (review round 1): [`parked`] is polled while a fake appends to `parked.jsonl`, whose records carry
    /// frames written as they are (`ensure_ascii=False`), so a snapshot can end at a page boundary inside a multibyte
    /// character, where decoding the whole of it fails before the cut at the last LF. The bytes are cut first: the
    /// records before the last LF are returned, and a finished line that is not UTF-8 is an error.
    #[test]
    fn parked_reads_only_the_records_a_fake_finished() -> R {
        let world = World::new()?;
        let log = world.fakes().join("parked.jsonl");
        let first = json!({"attempt_id": "p/T/attempt-1", "gate": "hold-1"});
        let second =
            json!({"attempt_id": "p/T/attempt-2", "gate": "hold-2", "prompt": "中".repeat(4096)});
        let text = format!("{first}\n{second}\n");
        let bytes = text.as_bytes();
        let cut = (4096..bytes.len())
            .step_by(4096)
            .find(|&at| std::str::from_utf8(&bytes[..at]).is_err())
            .expect("a page boundary inside a character");
        // Read inside the fake's write of the second record.
        std::fs::write(&log, &bytes[..cut])?;
        assert_eq!(
            parked(&world)?,
            [("p/T/attempt-1".to_owned(), first.clone())]
                .into_iter()
                .collect()
        );
        // Its write finished.
        std::fs::write(&log, bytes)?;
        assert_eq!(
            parked(&world)?,
            [
                ("p/T/attempt-1".to_owned(), first),
                ("p/T/attempt-2".to_owned(), second)
            ]
            .into_iter()
            .collect()
        );
        // A finished line that is not UTF-8 is an error, never a record left out.
        std::fs::write(
            &log,
            b"{\"attempt_id\":\"p/T/attempt-1\"}\n{\"attempt_id\":\"\xff\"}\n",
        )?;
        assert!(parked(&world).is_err());
        Ok(())
    }
}
