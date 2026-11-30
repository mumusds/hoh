//! One worker thread owns every command POST (ADR-041 S4, decision 30).
//!
//! The draw loop sends a [`Job`] and keeps polling the terminal. It never joins this thread:
//! joining would wait out `busy_timeout` or the ten-second retry window, and detach would miss
//! its order against the writer lock. The worker does not touch the terminal, stdout, or stderr.
//! A late [`Effect`] is discarded when the draw loop drops the receiver or the generation moved.

use crate::client::{Failure, HostInfo};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::app::Request;

/// Where a command is sent. Moved into the job so the worker does not borrow the draw loop.
pub(super) struct Endpoint {
    pub(super) project: PathBuf,
    pub(super) host: Arc<Mutex<HostInfo>>,
    pub(super) run_id: String,
}

/// A host command, or Pause/Cancel, which is not a [`Request`].
pub(super) enum Work {
    Bound(Request),
    Control(String),
}

/// One command submission. `generation` is the draw loop's epoch; a detach bumps it and drops
/// the receiver so an effect from the old epoch cannot paint.
pub(super) struct Job {
    pub(super) generation: u64,
    pub(super) exchange_id: String,
    pub(super) endpoint: Endpoint,
    pub(super) work: Work,
    /// Minted on the draw thread and bound to the exchange before this job is queued.
    /// `None` for Pause/Cancel and for commands that do not echo a user block.
    /// The worker's first POST uses this id; a stale-revision retry still mints another.
    pub(super) command_id: Option<String>,
}

/// What the worker hands back. The draw thread turns it into `outcome` calls.
pub(super) struct Effect {
    pub(super) generation: u64,
    pub(super) exchange_id: String,
    pub(super) work: Work,
    pub(super) done: Done,
}

/// The HTTP result, with no `App` and no terminal handle.
pub(super) enum Done {
    Start(Result<String, Failure>),
    SetMode {
        mode: String,
        result: Result<serde_json::Value, Failure>,
        run: Option<serde_json::Value>,
    },
    Input(super::Sent),
    Answer {
        question_id: String,
        choice: String,
        result: Result<serde_json::Value, Failure>,
        run: Option<serde_json::Value>,
    },
    /// Pause or Cancel. The draw thread opens the exchange when this arrives.
    Control {
        kind: String,
        line: String,
    },
}

pub(super) fn spawn() -> (Sender<Job>, Receiver<Effect>) {
    spawn_with(super::execute)
}

/// `run` performs the job. Production passes [`super::execute`]. The draw test passes a job that
/// blocks, then drops the receiver without joining: detach must not wait for the command.
pub(super) fn spawn_with(
    run: impl Fn(Job) -> Effect + Send + 'static,
) -> (Sender<Job>, Receiver<Effect>) {
    let (jobs_tx, jobs_rx) = mpsc::channel();
    let (effects_tx, effects_rx) = mpsc::channel();
    // Detach by dropping `JoinHandle`. `event_loop` also drops both channels and does not join;
    // joining here would pin detach to the in-flight POST.
    std::thread::spawn(move || {
        while let Ok(job) = jobs_rx.recv() {
            let effect = run(job);
            if effects_tx.send(effect).is_err() {
                break;
            }
        }
    });
    (jobs_tx, effects_rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// Decision 30. Enqueueing returns while the job is still blocked, `try_recv` sees nothing,
    /// and dropping the receiver (detach) does not wait for the job. The late effect is discarded.
    #[test]
    fn worker_draw_split_does_not_wait_and_detach_discards_the_result() {
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let entered_job = Arc::clone(&entered);
        let release_job = Arc::clone(&release);
        let (tx, rx) = spawn_with(move |job| {
            entered_job.store(true, Ordering::SeqCst);
            let started = Instant::now();
            while !release_job.load(Ordering::SeqCst) {
                if started.elapsed() > Duration::from_secs(5) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Effect {
                generation: job.generation,
                exchange_id: job.exchange_id,
                work: job.work,
                done: Done::Control {
                    kind: "PauseRun".to_owned(),
                    line: "late".to_owned(),
                },
            }
        });
        let job = Job {
            generation: 1,
            exchange_id: "ex".to_owned(),
            endpoint: Endpoint {
                project: PathBuf::from("/nowhere"),
                host: Arc::new(Mutex::new(HostInfo {
                    pid: 1,
                    socket: PathBuf::from("/nowhere/host.sock"),
                    token: "t".to_owned(),
                })),
                run_id: "R".to_owned(),
            },
            work: Work::Bound(Request::Input("blocked".to_owned())),
            command_id: None,
        };
        let sent = Instant::now();
        tx.send(job).expect("enqueue");
        while !entered.load(Ordering::SeqCst) {
            assert!(
                sent.elapsed() < Duration::from_secs(2),
                "the worker did not start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            rx.try_recv().is_err(),
            "the draw side observed a result before the command finished"
        );
        let detached = Instant::now();
        drop(rx);
        drop(tx);
        let waited = detached.elapsed();
        release.store(true, Ordering::SeqCst);
        assert!(
            waited < Duration::from_millis(200),
            "detach waited for the in-flight command: {waited:?}"
        );
    }
}
