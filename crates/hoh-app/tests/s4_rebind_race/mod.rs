//! Deterministic scheduling of the real rebind producer (FLAKE-20). No event or SQL seeding.

use crate::pty::R;
use hoh_app::host::{HostHooks, RunnerPoint};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct State {
    armed: usize,
    arrived: usize,
    released: usize,
    failed: bool,
}

/// Hold selected runner ticks after staffing and before session.start delivery. The test owns
/// release; the deadline is a failure backstop, never evidence that a producer has settled.
#[derive(Debug, Default)]
pub(super) struct RebindTicks {
    state: Mutex<State>,
    changed: Condvar,
}

impl RebindTicks {
    // Recover the lock for cleanup, but keep poisoning as a test failure.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| {
            let mut state = error.into_inner();
            state.failed = true;
            state
        })
    }

    pub(super) fn arm(&self, tick: usize) {
        self.lock().armed = tick;
    }

    pub(super) fn wait(&self, tick: usize) -> R {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut state = self.lock();
        while state.arrived < tick {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("rebind tick {tick} never arrived").into());
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .map_err(|_| "rebind tick condition poisoned")?
                .0;
        }
        assert!(!state.failed, "rebind tick hold failed");
        Ok(())
    }

    pub(super) fn release(&self, tick: usize) {
        self.lock().released = tick;
        self.changed.notify_all();
    }

    pub(super) fn check(&self) {
        assert!(!self.lock().failed, "rebind tick hold failed");
    }
}

impl HostHooks for RebindTicks {
    fn runner(&self, point: RunnerPoint) {
        if point != RunnerPoint::AfterStaffing {
            return;
        }
        let mut state = self.lock();
        if state.arrived >= state.armed {
            return;
        }
        state.arrived += 1;
        let tick = state.arrived;
        self.changed.notify_all();
        tokio::task::block_in_place(|| {
            match self
                .changed
                .wait_timeout_while(state, Duration::from_secs(60), |s| s.released < tick)
            {
                Ok((mut state, timeout)) => {
                    if timeout.timed_out() && state.released < tick {
                        state.failed = true;
                    }
                }
                Err(error) => error.into_inner().0.failed = true,
            }
        });
    }
}

/// Release even if a scenario assertion unwinds before its normal host shutdown.
pub(super) struct ReleaseOnDrop(pub(super) Arc<RebindTicks>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release(usize::MAX);
    }
}
