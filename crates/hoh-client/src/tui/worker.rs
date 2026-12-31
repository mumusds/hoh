//! One worker thread owns command POSTs and Timeline GETs (ADR-041 S4, decision 30).
//!
//! The draw loop sends a [`Job`] and keeps polling the terminal. It never joins this thread:
//! joining would wait out `busy_timeout` or the ten-second retry window, and detach would miss
//! its order against the writer lock. The worker does not touch the terminal, stdout, or stderr.
//! Detach drops the receiver, so a late [`Effect`] is discarded unsent. A panicking job is
//! caught here and comes back as [`Done::Panicked`]; the worker keeps serving (M4T02S4-105).

use crate::client::Failure;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use super::app::Request;

/// Where a command is sent. Moved into the job so the worker does not borrow the draw loop.
pub(super) struct Endpoint {
    pub(super) connection: Arc<crate::connection::Connection>,
    pub(super) run_id: String,
}

/// A host command, or Pause/Cancel, which is not a [`Request`].
#[derive(Clone)]
pub(super) enum Work {
    Bound(Request),
    /// Shift+Tab: SetMode for the mode after the one its own read says, in this order of modes.
    NextMode(Vec<String>),
    Control(String),
    /// A read-only Timeline snapshot on the existing worker.
    Timeline(crate::timeline::TimelineQuery),
    /// The read-only sources of a Timeline detail, on the same worker.
    TimelineDetail(crate::timeline::detail::DetailQuery),
}

/// One command submission, named by the exchange its effect answers.
pub(super) struct Job {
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
    pub(super) exchange_id: String,
    pub(super) work: Work,
    pub(super) done: Done,
}

/// The HTTP result, with no `App` and no terminal handle.
pub(super) enum Done {
    Timeline(Result<crate::timeline::TimelineFold, String>),
    TimelineDetail(Result<crate::timeline::detail::DetailSources, String>),
    Start(Result<String, Failure>),
    SetMode {
        mode: String,
        result: Result<serde_json::Value, Failure>,
        /// The newest getRun answer the job read, whatever became of the command.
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
    /// The job panicked. Whether its POST reached the host is unknown.
    Panicked(String),
}

pub(super) fn spawn() -> (Sender<Job>, Receiver<Effect>) {
    spawn_with(super::execute)
}

/// `run` performs the job. Production passes [`super::execute`]. The draw test passes a job that
/// blocks, then drops the receiver without joining: detach must not wait for the command.
pub(super) fn spawn_with(
    run: impl Fn(Job) -> Effect + Send + 'static,
) -> (Sender<Job>, Receiver<Effect>) {
    let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
    let (effects_tx, effects_rx) = mpsc::channel();
    // Detach by dropping `JoinHandle`. `event_loop` also drops both channels and does not join;
    // joining here would pin detach to the in-flight POST.
    std::thread::spawn(move || {
        while let Ok(job) = jobs_rx.recv() {
            let (exchange_id, work) = (job.exchange_id.clone(), job.work.clone());
            let effect = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
                .unwrap_or_else(|payload| Effect {
                    exchange_id,
                    work,
                    done: Done::Panicked(panic_text(payload.as_ref())),
                });
            // Debug builds: a PTY test holds the finished result here until it has seen what
            // reached the draw thread first (`HOH_DEBUG_HOLD_DIR`, the point `worker-effect`).
            crate::debug_hold::at("worker-effect");
            if effects_tx.send(effect).is_err() {
                break;
            }
        }
    });
    (jobs_tx, effects_rx)
}

/// The message a panic carried, or a generic one.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::HostInfo;
    use crate::connection::Connection;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// Diagnostic for decision 30, not the product proof (M4T02S4-111): it drives the channel
    /// pair, not `event_loop`. Enqueueing returns while the job is still blocked, `try_recv`
    /// sees nothing, and dropping the receiver does not wait for the job. The PTY tests
    /// `test_010_03_busy_control_*` and `test_010_03_detach_*` drive the real draw loop.
    #[test]
    fn diagnostic_worker_channel_enqueue_does_not_wait_and_drop_discards_the_result() {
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
                exchange_id: job.exchange_id,
                work: job.work,
                done: Done::Control {
                    kind: "PauseRun".to_owned(),
                    line: "late".to_owned(),
                },
            }
        });
        let job = Job {
            exchange_id: "ex".to_owned(),
            endpoint: Endpoint {
                connection: Connection::open(
                    Path::new("/nowhere"),
                    HostInfo {
                        pid: 1,
                        socket: PathBuf::from("/nowhere/host.sock"),
                        token: "t".to_owned(),
                    },
                ),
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

    /// M4T02S4-105. A job that panics comes back as `Done::Panicked` for its exchange, and the
    /// worker serves the next job.
    #[test]
    fn a_panicking_job_is_an_effect_and_the_worker_keeps_serving() {
        let (tx, rx) = spawn_with(|job| {
            if job.exchange_id == "boom" {
                panic!("worker job failed");
            }
            Effect {
                exchange_id: job.exchange_id,
                work: job.work,
                done: Done::Control {
                    kind: "PauseRun".to_owned(),
                    line: "ok".to_owned(),
                },
            }
        });
        let endpoint = || Endpoint {
            connection: Connection::open(
                Path::new("/nowhere"),
                HostInfo {
                    pid: 1,
                    socket: PathBuf::from("/nowhere/host.sock"),
                    token: "t".to_owned(),
                },
            ),
            run_id: "R".to_owned(),
        };
        for id in ["boom", "next"] {
            tx.send(Job {
                exchange_id: id.to_owned(),
                endpoint: endpoint(),
                work: Work::Control("PauseRun".to_owned()),
                command_id: None,
            })
            .expect("enqueue");
        }
        let first = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("panic effect");
        assert_eq!(first.exchange_id, "boom");
        assert!(
            matches!(&first.done, Done::Panicked(text) if text.contains("worker job failed")),
            "the panic was not returned as an effect"
        );
        let second = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("next effect");
        assert_eq!(second.exchange_id, "next");
        assert!(matches!(second.done, Done::Control { .. }));
    }
}
