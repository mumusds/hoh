//! The cancel of one attempt's processes (REQ-043 behaviour 3-5 and failure modes 1-2, docs/adr/ADR-021.md decision
//! 8c): the native interrupt first, SIGTERM to the group after its grace, SIGKILL after the next, SIGKILL again while
//! the group still lives. Only a look that found the group empty ends it; a timeout is not a cancel. Pure: the host
//! looks at the processes and sends the signals through a [`ProcessControl`], on its clock.

use crate::delivery::Clock;
use std::time::{Duration, SystemTime};

/// What a look at the attempt's processes found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Its group is still its own and alive.
    Held,
    /// Its group is empty: nothing of it runs.
    Empty,
    /// Its group can no longer be told apart: no signal may be sent to it (ADR-019 decision 8).
    Lost,
}

/// A step of the escalation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// The agent's own interrupt (its executor's cancel).
    Native,
    Term,
    Kill,
}

impl Signal {
    /// As its event names it (`cancel.<name>`).
    pub fn as_str(self) -> &'static str {
        match self {
            Signal::Native => "native_cancel",
            Signal::Term => "sigterm",
            Signal::Kill => "sigkill",
        }
    }
}

/// The graces between the steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Graces {
    /// After the native interrupt, before SIGTERM.
    pub native: Duration,
    /// After SIGTERM, before SIGKILL.
    pub term: Duration,
    /// Between two SIGKILLs while the group lives; also how long a pass waits after its SIGKILL.
    pub kill_every: Duration,
}

/// REQ-043 decision 1's initial values (the host's come from `execution.cancel_*_grace_seconds`, docs/adr/ADR-022.md
/// decision 17).
pub const GRACES: Graces = Graces {
    native: Duration::from_secs(10),
    term: Duration::from_secs(5),
    kill_every: Duration::from_secs(5),
};

/// When each step was sent, across passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub native_at: Option<SystemTime>,
    pub term_at: Option<SystemTime>,
    pub kill_at: Option<SystemTime>,
}

/// What to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Send(Signal),
    /// Look again, at the latest at this time.
    Wait(SystemTime),
    /// The look ended it.
    Ended(Look),
}

/// What to do at `now` after a look found `look`; `native` says whether the attempt has a native interrupt.
pub fn next(
    progress: &Progress,
    now: SystemTime,
    look: Look,
    graces: &Graces,
    native: bool,
) -> Next {
    if look != Look::Held {
        return Next::Ended(look);
    }
    let due = |at: Option<SystemTime>, grace: Duration| match at {
        Some(at) if now < at + grace => Next::Wait(at + grace),
        _ => Next::Send(Signal::Kill),
    };
    match (progress.native_at, progress.term_at, progress.kill_at) {
        (None, None, None) if native => Next::Send(Signal::Native),
        (native_at, None, None) => match native_at {
            Some(at) if now < at + graces.native => Next::Wait(at + graces.native),
            _ => Next::Send(Signal::Term),
        },
        (_, term_at, None) => due(term_at, graces.term),
        (_, _, kill_at) => due(kill_at, graces.kill_every),
    }
}

/// What held an attempt's termination proof when a pass ended (DC-FLAKE35, docs/adr/ADR-021.md decision 8d, option 3):
/// the holders as an event shows them (at most 8), how many more, and who each listed one is (its pid and start time;
/// `None`: no process in particular, a scan that could not be completed), which is what tells two of them apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    pub holders: Vec<serde_json::Value>,
    pub more: usize,
    pub who: std::collections::BTreeSet<Option<(u32, u64)>>,
}

impl Held {
    /// Whether it names the same holders as `other` (by pid and start time) and as many more.
    pub fn same(&self, other: &Held) -> bool {
        self.who == other.who && self.more == other.more
    }

    /// Whether nothing holds the proof.
    pub fn is_empty(&self) -> bool {
        self.who.is_empty() && self.more == 0
    }
}

/// How far apart two records of what holds an attempt's proof are at least: a change within it is merged into the
/// next, recorded only if it still differs then (DC-FLAKE35; the proof itself is not throttled).
pub const HELD_APART: Duration = Duration::from_secs(5);

/// Looks at and signals one attempt's processes.
pub trait ProcessControl {
    fn look(&mut self) -> Look;
    /// Send `signal`; `false` when it was not sent (the group no longer held, so no signal may go to its number).
    fn send(&mut self, signal: Signal) -> bool;
    /// Whether the SIGTERM just sent may have missed some of the attempt's processes: its cgroup's walk left part of
    /// the subtree to the SIGKILL step (docs/adr/ADR-021.md decision 8d, CGW-50). The pass records it.
    fn sigterm_incomplete(&mut self) -> bool {
        false
    }
    /// What held its termination proof at the last look, when that look's scan counted for the proof and could not
    /// complete it (DC-FLAKE35): `None` when nothing outside its group held it.
    fn held(&mut self) -> Option<Held> {
        None
    }
}

/// How a pass ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassEnd {
    Empty,
    Lost,
    /// Its group still lives a grace after this pass's SIGKILL: the run stays cancelling, another pass follows.
    Unreaped,
}

/// One pass: what was sent when, how it ended, and the progress the next pass starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pass {
    pub sent: Vec<(Signal, SystemTime)>,
    /// Its SIGTERM may have missed some of the attempt's processes ([`ProcessControl::sigterm_incomplete`]).
    pub term_incomplete: bool,
    pub end: PassEnd,
    pub progress: Progress,
    /// What held its termination proof when it ended Unreaped ([`ProcessControl::held`]); `None` otherwise.
    pub held: Option<Held>,
}

impl Pass {
    /// Whether it has nothing to record but how it ended: no signal sent and no diagnostic. Every field is named, so a
    /// new part of a pass's outcome must be decided on here (docs/adr/ADR-021.md decision 8d, CGW-101's rule).
    pub fn only_its_end(&self) -> bool {
        let Pass {
            sent,
            term_incomplete,
            end: _,
            progress: _,
            held,
        } = self;
        sent.is_empty() && !term_incomplete && held.is_none()
    }
}

/// Drive `control` from `progress` until a look ends it or the group outlives this pass's SIGKILL by its grace.
/// Between steps it looks at least every `poll` (`wait` sleeps, or advances a test's clock).
pub fn pass(
    control: &mut dyn ProcessControl,
    clock: &dyn Clock,
    wait: &mut dyn FnMut(Duration),
    graces: &Graces,
    native: bool,
    mut progress: Progress,
    poll: Duration,
) -> Pass {
    let mut sent = Vec::new();
    let mut term_incomplete = false;
    // A SIGKILL step taken in this pass, whether or not it reached a process.
    let mut killed = false;
    loop {
        let look = control.look();
        let now = clock.now();
        match next(&progress, now, look, graces, native) {
            Next::Ended(Look::Empty) => {
                return Pass {
                    sent,
                    term_incomplete,
                    end: PassEnd::Empty,
                    progress,
                    held: None,
                };
            }
            Next::Ended(_) => {
                return Pass {
                    sent,
                    term_incomplete,
                    end: PassEnd::Lost,
                    progress,
                    held: None,
                };
            }
            Next::Send(Signal::Kill) if killed => {
                return Pass {
                    sent,
                    term_incomplete,
                    end: PassEnd::Unreaped,
                    progress,
                    held: control.held(),
                };
            }
            Next::Send(signal) => {
                let reached = control.send(signal);
                // The step's time is when it happened, once its send returned, not when it was decided: a slow native
                // interrupt does not eat its grace, nor is a slow SIGTERM recorded early (docs/adr/ADR-021.md decision
                // 8c, CIRF-01). Its event's time, the next grace's start and the progress kept across passes.
                let at = clock.now();
                if reached {
                    sent.push((signal, at));
                }
                if signal == Signal::Term {
                    term_incomplete |= control.sigterm_incomplete();
                }
                // A step counts for the ladder's times even when it reached nothing (its group empty, nothing pinned,
                // a scan incomplete): the pass then waits its grace and ends Unreaped at the second SIGKILL instead of
                // trying again at once (docs/adr/ADR-021.md decision 8d, M2T06R-201). Only what reached a process is
                // recorded as sent.
                match signal {
                    Signal::Native => progress.native_at = Some(at),
                    Signal::Term => progress.term_at = Some(at),
                    Signal::Kill => {
                        progress.kill_at = Some(at);
                        killed = true;
                    }
                }
            }
            Next::Wait(until) => wait(until.duration_since(now).unwrap_or_default().min(poll)),
        }
    }
}

/// What the host gives the cancel of a run's processes (docs/adr/ADR-021.md decision 8).
pub trait Processes: Send + Sync {
    /// The control of `attempt`'s processes and whether it has a native interrupt; `None` when it has none to cancel.
    /// Called before each pass, once nothing else runs the attempt (the host stopped its runner task first).
    fn control(
        &self,
        attempt: &crate::persistence::AttemptRow,
    ) -> Option<(Box<dyn ProcessControl + Send>, bool)>;
    /// The workspace's record, taken before the run is CANCELLED (ADR-021 decision 8g), and before an interrupted
    /// writer's lease goes (docs/adr/ADR-024.md decision 9); called on a blocking thread.
    fn workspace(&self) -> serde_json::Value;
    /// The candidates with check records still to be recorded (`.hoh/pending/`), whose rounds the cancel's last
    /// transaction does not close (docs/adr/ADR-031.md decision 4); called on a blocking thread. None from processes of
    /// no project (a test's).
    fn pending_candidates(&self) -> std::collections::BTreeSet<String> {
        std::collections::BTreeSet::new()
    }
}

/// The cancels in progress: where each attempt's escalation stands between passes.
#[derive(Debug)]
pub struct Canceller {
    progress: std::sync::Mutex<std::collections::BTreeMap<String, Progress>>,
    /// The attempts whose last recorded pass found their group lost track of: another such pass with nothing else to
    /// record is not recorded again (one record per finding; CGW-101's rule).
    lost: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// What held each attempt's proof as last recorded (`PROOF_HELD`), and when (DC-FLAKE35): a pass records it again
    /// only when it changed, at least [`HELD_APART`] after (CGW-101's rule: only what was committed is compared).
    held: std::sync::Mutex<std::collections::BTreeMap<String, (Held, SystemTime)>>,
    pub graces: Graces,
    /// How often a pass looks at least.
    pub poll: Duration,
}

/// Whether a single-attempt pass ran, and the workspace record it needed to release a writer's lease.
#[derive(Debug)]
pub enum AttemptPass {
    /// No process control was available; an earlier pass's workspace record is still current.
    Skipped,
    Passed(Option<serde_json::Value>),
}

impl Canceller {
    pub fn new(graces: Graces, poll: Duration) -> Canceller {
        Canceller {
            progress: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            lost: std::sync::Mutex::new(std::collections::BTreeSet::new()),
            held: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            graces,
            poll,
        }
    }

    /// One step of cancelling `run_id`: a pass over each of its attempts that starts or runs, recorded as it ended;
    /// once none does, the run's last transaction with its workspace record. A timeout is not a cancel: the run stays
    /// CANCEL_REQUESTED while any group lives (REQ-043 behaviour 5, failure mode 2).
    pub async fn step(
        &self,
        store: &crate::persistence::Store,
        run_id: &str,
        processes: std::sync::Arc<dyn Processes>,
        clock: std::sync::Arc<dyn Clock>,
        wait: std::sync::Arc<dyn Fn(Duration) + Send + Sync>,
    ) -> Result<crate::persistence::Finished, crate::persistence::PersistError> {
        // The workspace's record a writer's end took, while no pass came after it: the run's record is then the same
        // (docs/adr/ADR-024.md decision 9), not taken a second time.
        let mut last_record: Option<serde_json::Value> = None;
        for attempt in store.running_attempts(run_id).await? {
            if let AttemptPass::Passed(record) = self
                .step_attempt(
                    store,
                    &attempt,
                    processes.clone(),
                    clock.clone(),
                    wait.clone(),
                )
                .await?
            {
                last_record = record;
            }
        }
        if !store.running_attempts(run_id).await?.is_empty() {
            return Ok(crate::persistence::Finished::Running(1));
        }
        let workspace = match last_record {
            Some(record) => record,
            None => workspace_of(processes.clone()).await?,
        };
        let pending = tokio::task::spawn_blocking(move || processes.pending_candidates())
            .await
            .map_err(|e| {
                crate::persistence::PersistError::IntegrityViolation(format!(
                    "the pending records' look-up failed: {e}"
                ))
            })?;
        store
            .finish_cancel(run_id, workspace, pending, clock.now())
            .await
    }

    /// One attempt's existing cancellation ladder and proof, without any run-state transition or round closure.
    /// The caller first stops the host task that owns this attempt. Used for specification changes (ADR-033 Q10).
    /// The optional workspace record is only for a writer whose lease required it.
    pub async fn step_attempt(
        &self,
        store: &crate::persistence::Store,
        attempt: &crate::persistence::AttemptRow,
        processes: std::sync::Arc<dyn Processes>,
        clock: std::sync::Arc<dyn Clock>,
        wait: std::sync::Arc<dyn Fn(Duration) + Send + Sync>,
    ) -> Result<AttemptPass, crate::persistence::PersistError> {
        let Some((mut control, native)) = processes.control(attempt) else {
            return Ok(AttemptPass::Skipped);
        };
        let mut last_record = None;
        let from = self
            .progress
            .lock()
            .map(|p| p.get(&attempt.attempt_id).copied().unwrap_or_default())
            .unwrap_or_default();
        let (graces, poll, at) = (self.graces, self.poll, clock.clone());
        let wait = wait.clone();
        let done = tokio::task::spawn_blocking(move || {
            let mut wait = |d: Duration| wait(d);
            pass(
                control.as_mut(),
                at.as_ref(),
                &mut wait,
                &graces,
                native,
                from,
                poll,
            )
        })
        .await
        .map_err(|e| {
            crate::persistence::PersistError::IntegrityViolation(format!(
                "a cancel pass failed: {e}"
            ))
        })?;
        if let Ok(mut progress) = self.progress.lock() {
            if done.end == PassEnd::Unreaped {
                progress.insert(attempt.attempt_id.clone(), done.progress);
            } else {
                progress.remove(&attempt.attempt_id);
            }
        }
        // A lost pass after a recorded lost one is the same finding when it has nothing else to record: its
        // whole outcome is compared, and only what was committed is remembered (CGW-101's rule).
        let repeated = done.end == PassEnd::Lost
            && done.only_its_end()
            && self
                .lost
                .lock()
                .is_ok_and(|lost| lost.contains(&attempt.attempt_id));
        if repeated {
            return Ok(AttemptPass::Passed(None));
        }
        let Pass {
            sent,
            term_incomplete,
            end,
            progress: _,
            held,
        } = done;
        let at = clock.now();
        let held = self.held_to_record(&attempt.attempt_id, end, held, at);
        let mut pass = crate::persistence::CancelPass {
            attempt_id: attempt.attempt_id.clone(),
            sent,
            term_incomplete,
            end,
            at,
            workspace: None,
            held: held.clone(),
        };
        match store.cancel_pass(pass.clone()).await {
            // The pass ends the writer lease's RUNNING holder, its group proven empty: its lease goes only with the
            // workspace's record, taken now and written in the same end (REQ-019 behaviour 6, decision 9).
            Err(crate::persistence::PersistError::WorkspaceRecordRequired(_)) => {
                let record = workspace_of(processes.clone()).await?;
                pass.workspace = Some(record.clone());
                store.cancel_pass(pass).await?;
                last_record = Some(record);
            }
            other => {
                other?;
            }
        }
        if let Ok(mut lost) = self.lost.lock() {
            if end == PassEnd::Lost {
                lost.insert(attempt.attempt_id.clone());
            } else {
                lost.remove(&attempt.attempt_id);
            }
        }
        if let Ok(mut recorded) = self.held.lock() {
            if end == PassEnd::Empty {
                recorded.remove(&attempt.attempt_id);
            } else if let Some(held) = held {
                recorded.insert(attempt.attempt_id.clone(), (held, at));
            }
        }
        Ok(AttemptPass::Passed(last_record))
    }

    /// What a pass of `attempt` that ended `end` at `at` with `held` records of what holds its proof (DC-FLAKE35): only
    /// a pass that leaves the proof incomplete (Unreaped), only when the holders differ from those last recorded (by
    /// pid and start time; none recorded: none), and at least [`HELD_APART`] after that record (a change within it is
    /// merged: the next pass compares again). When nothing holds it any more while the proof is still incomplete, an
    /// empty list. A wall clock stepped back counts as apart.
    fn held_to_record(
        &self,
        attempt: &str,
        end: PassEnd,
        held: Option<Held>,
        at: SystemTime,
    ) -> Option<Held> {
        if end != PassEnd::Unreaped {
            return None;
        }
        let now = held.unwrap_or_default();
        let last = self.held.lock().ok()?.get(attempt).cloned();
        match last {
            None if now.is_empty() => None,
            Some((last, _)) if last.same(&now) => None,
            Some((_, when)) if at.duration_since(when).is_ok_and(|d| d < HELD_APART) => None,
            _ => Some(now),
        }
    }
}

/// The workspace's record: it reads git and files, so off the async workers (M2T06R-06).
async fn workspace_of(
    processes: std::sync::Arc<dyn Processes>,
) -> Result<serde_json::Value, crate::persistence::PersistError> {
    tokio::task::spawn_blocking(move || processes.workspace())
        .await
        .map_err(|e| {
            crate::persistence::PersistError::IntegrityViolation(format!(
                "the workspace record failed: {e}"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::UNIX_EPOCH;

    #[derive(Default)]
    struct FakeClock(Mutex<Duration>);

    impl FakeClock {
        fn advance(&self, by: Duration) {
            if let Ok(mut at) = self.0.lock() {
                *at += by;
            }
        }
        fn secs(&self) -> u64 {
            self.0.lock().map(|d| d.as_secs()).unwrap_or(0)
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> SystemTime {
            UNIX_EPOCH + self.0.lock().map(|d| *d).unwrap_or_default()
        }
    }

    /// A group that lives until `empty_at` (seconds on the clock), and what it was sent.
    struct Group<'a> {
        clock: &'a FakeClock,
        empty_at: u64,
        lost: bool,
        sent: Vec<(Signal, u64)>,
    }

    impl ProcessControl for Group<'_> {
        fn look(&mut self) -> Look {
            if self.clock.secs() >= self.empty_at {
                Look::Empty
            } else if self.lost {
                Look::Lost
            } else {
                Look::Held
            }
        }
        fn send(&mut self, signal: Signal) -> bool {
            self.sent.push((signal, self.clock.secs()));
            true
        }
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn the_escalation_waits_each_grace_before_the_next_signal() {
        let held = Look::Held;
        let none = Progress::default();
        assert_eq!(
            next(&none, at(0), held, &GRACES, true),
            Next::Send(Signal::Native)
        );
        // Without a native interrupt (no executor) SIGTERM comes first.
        assert_eq!(
            next(&none, at(0), held, &GRACES, false),
            Next::Send(Signal::Term)
        );
        let native = Progress {
            native_at: Some(at(0)),
            ..none
        };
        assert_eq!(
            next(&native, at(9), held, &GRACES, true),
            Next::Wait(at(10))
        );
        assert_eq!(
            next(&native, at(10), held, &GRACES, true),
            Next::Send(Signal::Term)
        );
        let term = Progress {
            term_at: Some(at(10)),
            ..native
        };
        assert_eq!(next(&term, at(14), held, &GRACES, true), Next::Wait(at(15)));
        assert_eq!(
            next(&term, at(15), held, &GRACES, true),
            Next::Send(Signal::Kill)
        );
        let kill = Progress {
            kill_at: Some(at(15)),
            ..term
        };
        assert_eq!(next(&kill, at(19), held, &GRACES, true), Next::Wait(at(20)));
        assert_eq!(
            next(&kill, at(20), held, &GRACES, true),
            Next::Send(Signal::Kill)
        );
        // Only a look ends it.
        assert_eq!(
            next(&kill, at(16), Look::Empty, &GRACES, true),
            Next::Ended(Look::Empty)
        );
        assert_eq!(
            next(&none, at(0), Look::Lost, &GRACES, true),
            Next::Ended(Look::Lost)
        );
    }

    /// Looks held for ever and takes no signal (its group empty, nothing pinned, a scan that stays incomplete); counts
    /// its looks and fails the test past a budget rather than spin.
    struct Unreachable<'a> {
        clock: &'a FakeClock,
        looks: usize,
    }

    impl ProcessControl for Unreachable<'_> {
        fn look(&mut self) -> Look {
            self.looks += 1;
            assert!(
                self.looks < 10_000,
                "the pass looks again and again at {} s",
                self.clock.secs()
            );
            Look::Held
        }
        fn send(&mut self, _signal: Signal) -> bool {
            false
        }
    }

    #[test]
    fn a_pass_whose_signals_reach_nothing_still_keeps_its_graces_and_ends_unreaped() {
        // M2T06R-201: every step reaches nothing; the pass waits each grace (native 10 s, SIGTERM 5 s, SIGKILL 5 s) and
        // ends Unreaped at the second SIGKILL with nothing recorded as sent, after a bounded number of looks.
        let clock = FakeClock::default();
        let mut control = Unreachable {
            clock: &clock,
            looks: 0,
        };
        let mut wait = |d: Duration| clock.advance(d);
        let done = pass(
            &mut control,
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            Duration::from_secs(1),
        );
        assert_eq!(done.end, PassEnd::Unreaped);
        assert!(done.sent.is_empty(), "{:?}", done.sent);
        assert_eq!(clock.secs(), 20);
        assert_eq!(done.progress.kill_at, Some(at(15)));
        assert!(control.looks <= 30, "{} looks", control.looks);
    }

    #[test]
    fn a_group_that_outlives_sigkill_keeps_the_cancel_going_pass_after_pass_until_it_is_empty() {
        // REQ-043 failure mode 2: a group still alive after SIGKILL is no cancel; each pass ends a grace after its
        // SIGKILL and the next sends it again, until a look finds the group empty.
        let clock = FakeClock::default();
        let mut group = Group {
            clock: &clock,
            empty_at: 45,
            lost: false,
            sent: Vec::new(),
        };
        let mut wait = |d: Duration| clock.advance(d);
        let poll = Duration::from_millis(10);
        let first = pass(
            &mut group,
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            poll,
        );
        assert_eq!(first.end, PassEnd::Unreaped);
        assert_eq!(
            first.sent,
            vec![
                (Signal::Native, at(0)),
                (Signal::Term, at(10)),
                (Signal::Kill, at(15))
            ]
        );
        assert_eq!(clock.secs(), 20);
        let mut progress = first.progress;
        let mut passes = Vec::new();
        loop {
            let next = pass(&mut group, &clock, &mut wait, &GRACES, true, progress, poll);
            progress = next.progress;
            passes.push((next.end, next.sent.clone()));
            if next.end != PassEnd::Unreaped {
                break;
            }
        }
        // SIGKILL again at 20, 25, 30, 35 (each pass unreaped 5 s later) and 40, after which the group is empty at 45.
        assert_eq!(passes.len(), 5, "{passes:?}");
        assert_eq!(passes[0], (PassEnd::Unreaped, vec![(Signal::Kill, at(20))]));
        assert_eq!(passes[4], (PassEnd::Empty, vec![(Signal::Kill, at(40))]));
        assert_eq!(group.sent.len(), 3 + 5);
        // Looked at least every poll interval: the end is found within one of it.
        assert!(clock.0.lock().map(|d| *d).unwrap_or_default() < Duration::from_secs(45) + poll);
    }

    /// A group that lives until `empty_at` (seconds on the clock), each of whose sends takes the time `slow` gives that
    /// signal (the clock moves on during it), and when each send began and returned.
    struct SlowSends<'a> {
        clock: &'a FakeClock,
        empty_at: u64,
        slow: fn(Signal) -> Duration,
        sends: Vec<(Signal, u64, u64)>,
    }

    impl ProcessControl for SlowSends<'_> {
        fn look(&mut self) -> Look {
            if self.clock.secs() >= self.empty_at {
                Look::Empty
            } else {
                Look::Held
            }
        }
        fn send(&mut self, signal: Signal) -> bool {
            let began = self.clock.secs();
            self.clock.advance((self.slow)(signal));
            self.sends.push((signal, began, self.clock.secs()));
            true
        }
    }

    #[test]
    fn a_slow_native_interrupt_still_gets_its_whole_grace_before_sigterm() {
        // CIRF-01: a step's time is when it happened. A native interrupt whose send takes 11 s (longer than its 10 s
        // grace) is recorded at 11, and SIGTERM comes a whole grace after it, at 21, not at once.
        let clock = FakeClock::default();
        let mut group = SlowSends {
            clock: &clock,
            empty_at: 60,
            slow: |s| match s {
                Signal::Native => Duration::from_secs(11),
                _ => Duration::ZERO,
            },
            sends: Vec::new(),
        };
        let mut wait = |d: Duration| clock.advance(d);
        let done = pass(
            &mut group,
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            Duration::from_millis(10),
        );
        assert_eq!(
            group.sends[..2],
            [(Signal::Native, 0, 11), (Signal::Term, 21, 21)],
            "{:?}",
            group.sends
        );
        assert_eq!(
            done.sent[..2],
            [(Signal::Native, at(11)), (Signal::Term, at(21))]
        );
    }

    #[test]
    fn a_slow_sigterm_is_recorded_when_it_was_sent_and_sigkill_waits_its_grace_from_then() {
        // CIRF-01: a SIGTERM whose send takes 9 s is recorded when it returned (10 + 9 = 19), not when it was decided
        // (10); SIGKILL comes 5 s after that, at 24.
        let clock = FakeClock::default();
        let mut group = SlowSends {
            clock: &clock,
            empty_at: 60,
            slow: |s| match s {
                Signal::Term => Duration::from_secs(9),
                _ => Duration::ZERO,
            },
            sends: Vec::new(),
        };
        let mut wait = |d: Duration| clock.advance(d);
        let done = pass(
            &mut group,
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            Duration::from_millis(10),
        );
        assert_eq!(
            done.sent,
            vec![
                (Signal::Native, at(0)),
                (Signal::Term, at(19)),
                (Signal::Kill, at(24))
            ]
        );
        assert_eq!(done.progress.term_at, Some(at(19)));
    }

    #[test]
    fn a_lost_group_gets_no_further_signal_and_ends_the_pass() {
        let clock = FakeClock::default();
        let mut group = Group {
            clock: &clock,
            empty_at: u64::MAX,
            lost: true,
            sent: Vec::new(),
        };
        let mut wait = |d: Duration| clock.advance(d);
        let lost = pass(
            &mut group,
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            Duration::from_millis(10),
        );
        assert_eq!(
            (lost.end, lost.sent.len(), group.sent.len()),
            (PassEnd::Lost, 0, 0)
        );
    }

    #[test]
    fn a_pass_whose_sigterm_missed_part_of_the_cgroup_says_so_and_still_sends_sigkill() {
        // CGW-50: the control says the SIGTERM it just sent may have missed some of the attempt's processes (its
        // cgroup's walk left part of the subtree to the SIGKILL step): the pass carries it, and the ladder goes on,
        // SIGKILL at 15. Asked after SIGTERM only: a pass the native interrupt ends says nothing of it. CGW-150: the
        // control knows only once its SIGTERM was sent, and says so also when that SIGTERM reached nobody.
        struct Partial<'a> {
            group: Group<'a>,
            reaches: bool,
            termed: bool,
        }
        impl ProcessControl for Partial<'_> {
            fn look(&mut self) -> Look {
                self.group.look()
            }
            fn send(&mut self, signal: Signal) -> bool {
                let reached = self.group.send(signal);
                if signal == Signal::Term {
                    self.termed = true;
                    return reached && self.reaches;
                }
                reached
            }
            fn sigterm_incomplete(&mut self) -> bool {
                self.termed
            }
        }
        for (empty_at, reaches, incomplete, sent) in [
            (
                18,
                true,
                true,
                vec![
                    (Signal::Native, at(0)),
                    (Signal::Term, at(10)),
                    (Signal::Kill, at(15)),
                ],
            ),
            (
                18,
                false,
                true,
                vec![(Signal::Native, at(0)), (Signal::Kill, at(15))],
            ),
            (5, true, false, vec![(Signal::Native, at(0))]),
        ] {
            let clock = FakeClock::default();
            let mut control = Partial {
                group: Group {
                    clock: &clock,
                    empty_at,
                    lost: false,
                    sent: Vec::new(),
                },
                reaches,
                termed: false,
            };
            let mut wait = |d: Duration| clock.advance(d);
            let done = pass(
                &mut control,
                &clock,
                &mut wait,
                &GRACES,
                true,
                Progress::default(),
                Duration::from_millis(10),
            );
            assert_eq!(
                (done.end, done.term_incomplete, done.sent),
                (PassEnd::Empty, incomplete, sent),
                "empty at {empty_at}, its SIGTERM reaching some: {reaches}"
            );
        }
    }

    #[test]
    fn a_signal_that_reached_nothing_is_not_recorded_but_keeps_the_ladders_time() {
        // A step refused (its group found empty at the signal) is not recorded as sent, and it counts for the ladder's
        // times (M2T06R-201: it is not tried again at once): native at 0 refused, the grace waited, SIGTERM at 10
        // refused, then the group is seen empty.
        struct Refusing(u32);
        impl ProcessControl for Refusing {
            fn look(&mut self) -> Look {
                if self.0 >= 2 { Look::Empty } else { Look::Held }
            }
            fn send(&mut self, _signal: Signal) -> bool {
                self.0 += 1;
                false
            }
        }
        let clock = FakeClock::default();
        let mut wait = |d: Duration| clock.advance(d);
        let ended = pass(
            &mut Refusing(0),
            &clock,
            &mut wait,
            &GRACES,
            true,
            Progress::default(),
            Duration::from_millis(10),
        );
        assert_eq!(
            (ended.end, ended.sent, ended.progress),
            (
                PassEnd::Empty,
                Vec::new(),
                Progress {
                    native_at: Some(at(0)),
                    term_at: Some(at(10)),
                    kill_at: None
                }
            )
        );
    }
}
