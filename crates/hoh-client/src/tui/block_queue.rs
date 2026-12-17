//! The content blocks' one job queue (M4-T05 S5a, DC-T05S5A-FIX1 rule 1): segment pages, evidence and task
//! resolutions, Focus length probes and copies to `.hoh/exports`, and the Status page's count of `.hoh/exports`.
//!
//! The event loop owns it. Jobs run first in, first out, on at most [`MAX_WORKERS`] worker threads (S2's two in
//! flight); a worker ends when the queue is empty and is never joined, so the loop's exit is not ordered behind a
//! request in flight (ADR-041 S4: a late answer goes to a dropped channel). A job is handed over with the block-state
//! generation it belongs to (rule 2): [`BlockQueue::drop_older`] drops the queued jobs of an older one.

use rustix::event::{EventfdFlags, eventfd};
use rustix::io::{Errno, retry_on_intr};
use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Worker threads at most: S2's bound of reads in flight.
pub(crate) const MAX_WORKERS: usize = crate::block_action::MAX_IN_FLIGHT_PAGES;

/// One job: it reads or writes what it needs and sends its own answer.
pub(crate) type Task = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct State {
    tasks: VecDeque<(u64, Task)>,
    workers: usize,
    /// Jobs of a generation below this one are not run.
    floor: u64,
    closed: bool,
    wake_error: Option<Errno>,
}

/// A handle on the content blocks' job queue; clones share it.
#[derive(Clone, Default)]
pub(crate) struct BlockQueue {
    state: Arc<Mutex<State>>,
    /// Only the event loop's queue has a poller. The counter holds no answers or job identities.
    wake: Option<Arc<OwnedFd>>,
}

impl std::fmt::Debug for BlockQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.lock();
        f.debug_struct("BlockQueue")
            .field("queued", &state.tasks.len())
            .field("workers", &state.workers)
            .field("floor", &state.floor)
            .field("closed", &state.closed)
            .finish()
    }
}

impl BlockQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// One nonblocking, coalescing signal shared by the loop and all its block jobs.
    pub(crate) fn waking() -> std::io::Result<Self> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        Ok(Self {
            wake: Some(Arc::new(fd)),
            ..Self::default()
        })
    }

    pub(crate) fn wake_fd(&self) -> std::io::Result<Option<&OwnedFd>> {
        if let Some(error) = self.lock().wake_error {
            return Err(error.into());
        }
        Ok(self.wake.as_deref())
    }

    fn notify(&self) {
        if let Some(fd) = self.wake.as_deref()
            && let Err(error) = retry_on_intr(|| rustix::io::write(fd, &1_u64.to_ne_bytes()))
            && error != Errno::AGAIN
        {
            // A full counter is already readable. Report any other failure on the next wait.
            self.lock().wake_error = Some(error);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue `task` of block-state generation `generation`; a worker takes it in turn. Dropped when the queue is
    /// closed or `generation` is older than the last [`BlockQueue::drop_older`].
    pub(crate) fn submit(&self, generation: u64, task: Task) {
        let mut state = self.lock();
        if state.closed || generation < state.floor {
            return;
        }
        state.tasks.push_back((generation, task));
        if state.workers >= MAX_WORKERS {
            return;
        }
        state.workers += 1;
        drop(state);
        let queue = self.clone();
        let spawned = std::thread::Builder::new()
            .name("block-job".to_owned())
            .spawn(move || queue.work());
        if spawned.is_err() {
            // The job stays queued: the next submit or the worker still running takes it.
            self.lock().workers -= 1;
        }
    }

    /// The queued jobs of a generation older than `generation` are dropped (their answers never come); a job a worker
    /// runs already ends, and its answer is dropped by its receiver.
    pub(crate) fn drop_older(&self, generation: u64) {
        let mut state = self.lock();
        state.floor = state.floor.max(generation);
        state.tasks.retain(|(g, _)| *g >= generation);
    }

    /// The loop ends: the queued jobs are dropped and the workers end after the job they run, never joined.
    pub(crate) fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.tasks.clear();
    }

    /// Workers alive now (tests).
    #[cfg(test)]
    pub(crate) fn workers(&self) -> usize {
        self.lock().workers
    }

    fn work(&self) {
        loop {
            let task = {
                let mut state = self.lock();
                match state.tasks.pop_front() {
                    Some((_, task)) if !state.closed => task,
                    _ => {
                        state.workers -= 1;
                        return;
                    }
                }
            };
            // A job that panics ends only itself: its answer's sender is dropped, which its receiver reads as no
            // answer, and the worker goes on.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
            // Publish (or drop) the sender first. A wake between the loop's last try_recv
            // and its poll must remain readable until that loop comes back for the answer.
            self.notify();
        }
    }
}

/// Closes the queue when the event loop returns, whichever way.
pub(crate) struct CloseOnDrop(pub(crate) BlockQueue);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    /// A gate the test opens: every job waits on it.
    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        opened: Condvar,
    }

    impl Gate {
        fn wait(&self) {
            let mut open = self.open.lock().expect("gate");
            while !*open {
                open = self.opened.wait(open).expect("gate");
            }
        }

        fn open(&self) {
            *self.open.lock().expect("gate") = true;
            self.opened.notify_all();
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn s5a_fix1_r103_block_jobs_run_two_at_a_time_in_order_on_two_threads() {
        // DC-T05S5A-FIX1 rule 1 (S5A1-R-103): every block job counts against S2's bound of two in flight; the others
        // wait, first in first out; at most two worker threads are alive. Each job waits on its own gate, so which
        // jobs have started is known at every step: always the first ones, never more than two beyond those done.
        let queue = BlockQueue::new();
        let gates: Vec<Arc<Gate>> = (0..13).map(|_| Arc::new(Gate::default())).collect();
        let live = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Mutex::new(Vec::new()));
        let finished = Arc::new(AtomicUsize::new(0));
        let threads = Arc::new(Mutex::new(HashSet::new()));
        for (i, gate) in gates.iter().enumerate() {
            let (gate, live, most, started, finished, threads) = (
                gate.clone(),
                live.clone(),
                most.clone(),
                started.clone(),
                finished.clone(),
                threads.clone(),
            );
            queue.submit(
                1,
                Box::new(move || {
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    threads
                        .lock()
                        .expect("threads")
                        .insert(std::thread::current().id());
                    started.lock().expect("started").push(i);
                    gate.wait();
                    live.fetch_sub(1, Ordering::SeqCst);
                    finished.fetch_add(1, Ordering::SeqCst);
                }),
            );
        }
        let started_set = || {
            let mut set = started.lock().expect("started").clone();
            set.sort_unstable();
            set
        };
        until("two jobs start", || {
            started.lock().expect("started").len() >= 2
        });
        // Long enough for a third to start if anything let it.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(started_set(), [0, 1], "two in flight, the others wait");
        for (done, gate) in gates.iter().enumerate() {
            gate.open();
            // Job `done` ended: the next queued job, and only it, takes its slot.
            let expect = (done + 3).min(13);
            until("the next job starts", || {
                started.lock().expect("started").len() >= expect
            });
            assert_eq!(
                started_set(),
                (0..expect).collect::<Vec<_>>(),
                "first in, first out: after job {done} ended"
            );
            assert!(
                most.load(Ordering::SeqCst) <= 2,
                "never more than two in flight"
            );
        }
        until("every job ran", || finished.load(Ordering::SeqCst) == 13);
        assert!(
            threads.lock().expect("threads").len() <= 2,
            "at most two worker threads"
        );
        until("the workers end when the queue is empty", || {
            queue.workers() == 0
        });
    }

    #[test]
    fn s5a_fix2_m02_a_job_after_two_panics_still_runs() {
        // S5AMEM-R-104 / Codex M02: a job that panics ends only itself. After two panicking jobs (one per worker) a job
        // enqueued later still runs, and the workers end when the queue is empty (no worker count leaked by a panic).
        let queue = BlockQueue::new();
        let panicked = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let panicked = panicked.clone();
            queue.submit(
                1,
                Box::new(move || {
                    panicked.fetch_add(1, Ordering::SeqCst);
                    panic!("s5a_fix2_m02: an injected block job panic");
                }),
            );
        }
        until("both panicking jobs ran", || {
            panicked.load(Ordering::SeqCst) == 2
        });
        until("the workers of the panicked jobs end", || {
            queue.workers() == 0
        });
        let ran = Arc::new(AtomicUsize::new(0));
        let flag = ran.clone();
        queue.submit(
            1,
            Box::new(move || {
                flag.fetch_add(1, Ordering::SeqCst);
            }),
        );
        until("a job enqueued after the panics runs", || {
            ran.load(Ordering::SeqCst) == 1
        });
        until("its worker ends", || queue.workers() == 0);
    }

    #[test]
    fn s5a_fix1_r102_jobs_of_an_older_generation_are_dropped_from_the_queue() {
        // DC-T05S5A-FIX1 rule 2: a reset drops the queued jobs of the older generation; the job a worker runs ends,
        // and nothing older is taken after it.
        let queue = BlockQueue::new();
        let gate = Arc::new(Gate::default());
        let ran = Arc::new(Mutex::new(Vec::new()));
        for (generation, name) in [(1, "old-1"), (1, "old-2"), (1, "old-3"), (2, "new-1")] {
            let (gate, ran) = (gate.clone(), ran.clone());
            queue.submit(
                generation,
                Box::new(move || {
                    gate.wait();
                    ran.lock().expect("ran").push(name);
                }),
            );
        }
        queue.drop_older(2);
        queue.submit(1, Box::new(|| panic!("a job of a dropped generation ran")));
        gate.open();
        until("the jobs ran", || {
            ran.lock().expect("ran").contains(&"new-1")
        });
        until("the workers end", || queue.workers() == 0);
        let ran = ran.lock().expect("ran").clone();
        assert!(ran.contains(&"new-1"), "{ran:?}");
        assert!(
            !ran.contains(&"old-3"),
            "a queued job of the older generation is dropped: {ran:?}"
        );
    }
}
