//! S2D-RCA-003 (AC-011-05): how an attempt's public stream reaches the runner's drain. An executor that wraps the
//! product's and passes on only its start, as the live drivers' wrappers did before S2-d0, must not leave the stdout
//! reader waiting on a public queue nobody drains.
use super::*;
use hoh_app::host::{Executor, Refusal, Started, Work};
use std::sync::Arc;

/// The product's executor behind a wrapper that passes on only the five methods the live drivers' wrappers passed on
/// before S2-d0 (registry, deliver, start, open_session, cancel); every other method is the trait's default.
#[derive(Debug)]
struct StartOnly(Arc<dyn Executor>);

impl Executor for StartOnly {
    fn registry(&self) -> Option<Arc<hoh_app::host::agents::Registry>> {
        self.0.registry()
    }

    fn deliver(&self, work: &Work) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.0.deliver(work)
    }

    fn start(&self, work: &Work) -> Result<Started, Refusal> {
        self.0.start(work)
    }

    fn open_session(
        &self,
        start: &hoh_core::persistence::SessionStart,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.0.open_session(start)
    }

    fn cancel(&self, work: &Work) -> bool {
        self.0.cancel(work)
    }
}

/// TEST-011-05 (S2D-RCA-003): a turn with more public parts than the public stream's queue holds, started through an
/// executor that passes on only the product's start, still has its public stream drained and its stdout read to its
/// end: the attempt settles within its bound with more than 64 public.* events and no RAW_LOG_INCOMPLETE.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_011_05_an_executor_that_passes_on_only_its_start_still_drains_the_public_stream() -> R
{
    crate::live_executor::drains(|product| Arc::new(StartOnly(product))).await
}
