//! The content blocks' read-only jobs off the draw thread (M4-T05 S5a): segment pages, evidence and task resolutions,
//! Focus length probes and copies to `.hoh/exports`.
//!
//! A job is handed over with the block-state generation it belongs to (DC-T05S5A-FIX1 rule 2).

/// One job: it reads or writes what it needs and sends its own answer.
pub(crate) type Task = Box<dyn FnOnce() + Send + 'static>;

/// The content blocks' job queue.
#[derive(Debug, Default)]
pub(crate) struct BlockQueue;

impl BlockQueue {
    pub(crate) fn new() -> Self {
        Self
    }

    /// Run `task` of block-state generation `generation` on a thread of its own.
    pub(crate) fn submit(&self, generation: u64, task: Task) {
        let _ = std::thread::Builder::new()
            .name(format!("block-job-{generation}"))
            .spawn(task);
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
        // wait, first in first out; at most two worker threads are alive.
        let queue = BlockQueue::new();
        let gate = Arc::new(Gate::default());
        let live = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Mutex::new(Vec::new()));
        let finished = Arc::new(AtomicUsize::new(0));
        let threads = Arc::new(Mutex::new(HashSet::new()));
        for i in 0..13usize {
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
        until("two jobs start", || {
            started.lock().expect("started").len() >= 2
        });
        // Long enough for a third to start if anything let it.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            started.lock().expect("started").len(),
            2,
            "two in flight, the others wait"
        );
        assert!(most.load(Ordering::SeqCst) <= 2);
        gate.open();
        until("every job ran", || finished.load(Ordering::SeqCst) == 13);
        assert!(most.load(Ordering::SeqCst) <= 2, "never more than two");
        assert_eq!(
            *started.lock().expect("started"),
            (0..13).collect::<Vec<_>>(),
            "first in, first out"
        );
        assert!(
            threads.lock().expect("threads").len() <= 2,
            "at most two worker threads"
        );
    }
}
