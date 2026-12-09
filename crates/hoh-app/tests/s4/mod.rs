//! Shared S4 synchronization. Gates or unanswered questions hold producers; quiescence drains
//! their preceding writes; S4Hold then rejects the first write during every dependent UI wait.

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

/// Wait until Commander supervision has settled for `run` (FLAKE-17 / T06S4-105 pattern):
/// at least `min_iterations` `iteration.completed` events committed, zero PENDING supervisor triggers,
/// zero open commander tasks, zero in-flight attempts except an optional `held_task` parked on its
/// gate, `supervisor_cursor.last_handled_seq >= max(seq)` for the run, and zero undisposed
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

/// FLAKE-32 probe only: [`s4_await_quiescent_tasks`] for held attempts whose public drains the
/// probe itself holds. The probe must then show that [`S4Hold::capture`] refuses; nothing else
/// may use this wait.
#[allow(dead_code)] // Used by the tui_pty probe, not by m4t06_s4.
pub(super) fn s4_await_quiescent_tasks_drains_held(
    world: &world::World,
    run: &str,
    held_tasks: &[&str],
    min_iterations: i64,
    expect_end_triggers: bool,
) -> R {
    s4_await_quiescent_tasks(world, run, held_tasks, min_iterations, expect_end_triggers)
}

pub(super) fn s4_await_quiescent_tasks(
    world: &world::World,
    run: &str,
    held_tasks: &[&str],
    min_iterations: i64,
    expect_end_triggers: bool,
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
        if world.query(&quiet)? == "1" {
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
                 inflight={inflight} cursor={cursor} max_seq={max_seq}; runs={runs:?}; pending session.start={pending_starts:?}"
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
        let held = Self::read(world, run)?;
        if !held.pending_session_starts.is_empty() {
            return Err(format!(
                "cannot enter S4 hold: pending session.start {}",
                serde_json::to_string(&held.pending_session_starts)?
            )
            .into());
        }
        eprintln!(
            "S4 hold: run={} max_seq={} run_seq={} pending_session_starts=[] attempts={}",
            held.run, held.max_seq, held.run_seq, held.attempts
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
