//! The UI index worker's memory across wakes: slice 5's supervised loop (CR-044 104/105) with main's error backoff
//! (M4-T09). Kept apart from the loop in `mod.rs` so a test can drive one wake's decision without a Host.

use super::public_stream::BackfillBackoff;
use hoh_core::persistence::{PersistError, UiIndexStatus};
use std::time::Duration;

/// What the worker does after one `ui_backfill()` result.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Wake {
    /// A batch progressed: yield the single writer briefly, then take the next batch.
    Progress,
    /// A batch failed: retry after the backoff delay.
    Retry(Duration),
    /// Ready or stalled: a supervised wait for a durable change (or the stop).
    Wait,
}

type ProgressKey = (i64, i64, Option<i64>, Option<String>);

/// One worker's state: the progress key of the last batch that was not ready, the error backoff, and the stall
/// diagnostic it logged last.
#[derive(Debug, Default)]
pub(super) struct IndexWorker {
    last: Option<ProgressKey>,
    backoff: BackfillBackoff,
    stall_logged: Option<String>,
}

impl IndexWorker {
    /// The wake and the diagnostic to log (once per distinct text) after one `ui_backfill()` result. A generation
    /// whose progress key did not move is stalled: backfill reports a real stall as an error, so this is defensive.
    pub(super) fn after(
        &mut self,
        result: Result<UiIndexStatus, PersistError>,
    ) -> (Wake, Option<String>) {
        match result {
            Ok(s) if s.index_ready => {
                self.last = None;
                self.stall_logged = None;
                self.backoff.on_ok();
                (Wake::Wait, None)
            }
            Ok(s) => {
                self.backoff.on_ok();
                let progress = s.progress_key();
                if self.last.as_ref() == Some(&progress) {
                    let text = format!(
                        "generation {} has no committed checkpoint progress; waiting for a durable change",
                        s.generation
                    );
                    // Logged once per distinct text (M4T03I2-201): every commit wakes the worker, and a
                    // stalled key would otherwise put the same line on stderr once per commit.
                    let diagnostic = logged_once(&mut self.stall_logged, text);
                    (Wake::Wait, diagnostic)
                } else {
                    self.last = Some(progress);
                    self.stall_logged = None;
                    (Wake::Progress, None)
                }
            }
            Err(error) => {
                let error = error.to_string();
                let (delay, log) = self.backoff.on_err(&error);
                (Wake::Retry(delay), log.then_some(error))
            }
        }
    }
}

/// `Some(text)` when `text` was not the last one logged, which then becomes it; `None` for a repeat.
fn logged_once(last: &mut Option<String>, text: String) -> Option<String> {
    if last.as_deref() == Some(&text) {
        None
    } else {
        *last = Some(text.clone());
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn building(
        generation: i64,
        indexed_through: i64,
        key: &str,
    ) -> Result<UiIndexStatus, PersistError> {
        Ok(UiIndexStatus {
            generation,
            indexed_through,
            target_watermark: 100,
            index_ready: false,
            pending_seq: Some(indexed_through + 1),
            pending_key: Some(key.into()),
        })
    }
    fn ready() -> Result<UiIndexStatus, PersistError> {
        Ok(UiIndexStatus {
            generation: 2,
            indexed_through: 100,
            target_watermark: 100,
            index_ready: true,
            pending_seq: None,
            pending_key: None,
        })
    }

    /// M4T03I2-201: a stalled generation is diagnosed once per distinct text while events keep committing (each
    /// commit wakes the worker and the key still does not move), not once per wake.
    #[test]
    fn m4t03i2_201_stall_diagnostic_is_logged_once_per_distinct_text() {
        let mut worker = IndexWorker::default();
        let (wake, logged) = worker.after(building(3, 40, "k1"));
        assert_eq!((wake, logged), (Wake::Progress, None));
        let text =
            "generation 3 has no committed checkpoint progress; waiting for a durable change";
        let (wake, logged) = worker.after(building(3, 40, "k1"));
        assert_eq!(
            (wake, logged.as_deref()),
            (Wake::Wait, Some(text)),
            "the first stall is diagnosed"
        );
        // Every later wake with the same key (one per commit) is no news: no new line.
        for wake_in in 2..=5 {
            let (wake, logged) = worker.after(building(3, 40, "k1"));
            assert_eq!(wake, Wake::Wait, "wake {wake_in}");
            assert_eq!(
                logged, None,
                "the same stall text is not logged again (wake {wake_in})"
            );
        }
        // A different stall (another generation) is its own text, logged once.
        assert_eq!(worker.after(building(4, 7, "k2")).0, Wake::Progress);
        let (_, other) = worker.after(building(4, 7, "k2"));
        assert_eq!(
            other.as_deref(),
            Some("generation 4 has no committed checkpoint progress; waiting for a durable change")
        );
        assert_eq!(worker.after(building(4, 7, "k2")).1, None);
        // Progress forgets the stall: the same generation stalling again later is news again.
        assert_eq!(worker.after(building(4, 9, "k3")).0, Wake::Progress);
        assert_eq!(
            worker.after(building(4, 9, "k3")).1.as_deref(),
            Some("generation 4 has no committed checkpoint progress; waiting for a durable change")
        );
        assert_eq!(worker.after(building(4, 9, "k3")).1, None);
        // Ready forgets it too.
        assert_eq!(worker.after(ready()), (Wake::Wait, None));
        assert_eq!(worker.after(building(4, 9, "k3")).0, Wake::Progress);
        assert_eq!(
            worker.after(building(4, 9, "k3")).1.as_deref(),
            Some("generation 4 has no committed checkpoint progress; waiting for a durable change")
        );
    }

    /// The error path as main wrote it (M4-T09): exponential, capped, each distinct text logged once, reset by Ok.
    #[test]
    fn m4t03i2_201_errors_back_off_log_once_and_reset_after_progress() {
        let mut worker = IndexWorker::default();
        let (wake, logged) = worker.after(Err(PersistError::Storage("disk full".into())));
        assert_eq!(wake, Wake::Retry(Duration::from_millis(10)));
        assert_eq!(
            logged.as_deref(),
            Some(
                PersistError::Storage("disk full".into())
                    .to_string()
                    .as_str()
            )
        );
        let (wake, logged) = worker.after(Err(PersistError::Storage("disk full".into())));
        assert_eq!(wake, Wake::Retry(Duration::from_millis(20)));
        assert_eq!(logged, None);
        let (wake, logged) = worker.after(Err(PersistError::Storage("busy".into())));
        assert_eq!(wake, Wake::Retry(Duration::from_millis(40)));
        assert_eq!(
            logged.as_deref(),
            Some(PersistError::Storage("busy".into()).to_string().as_str())
        );
        assert_eq!(worker.after(building(1, 5, "k")).0, Wake::Progress);
        let (wake, logged) = worker.after(Err(PersistError::Storage("busy".into())));
        assert_eq!(
            wake,
            Wake::Retry(Duration::from_millis(10)),
            "the delay resets after a batch that progressed"
        );
        assert_eq!(
            logged.as_deref(),
            Some(PersistError::Storage("busy".into()).to_string().as_str())
        );
    }
}
