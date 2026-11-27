//! Collection is scheduled after reconcile, then once an hour, and accounted for during shutdown.
use super::http::Shared;
use super::{HostHooks, begun};
use std::sync::Arc;
use std::time::Duration;

pub(super) async fn run(
    shared: Arc<Shared>,
    grace: Duration,
    clock: Arc<dyn hoh_core::delivery::Clock>,
    hooks: Arc<dyn HostHooks>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    loop {
        if *stop.borrow() {
            return;
        }
        let next = clock.now() + Duration::from_secs(3600);
        let owner = shared.clone();
        let root = shared.root.clone();
        let runtime = tokio::runtime::Handle::current();
        // The mark phase reads a snapshot off the writer. Keep the complete operation counted, even if stopping
        // cancels this loop while a blocking filesystem read or an already-enqueued writer transaction finishes.
        let work = begun::spawn_blocking(move || {
            let report = owner
                .store
                .collect_objects_blocking(&root, grace, &runtime)?;
            // The library returns diagnostics; only the host owns stderr. Emit off the async runtime and after
            // the database writer/pin transaction has finished, including when shutdown stops awaiting this job.
            for diagnostic in &report.diagnostics {
                eprintln!("hoh host: {diagnostic}");
            }
            Ok::<_, hoh_core::persistence::PersistError>(report)
        });
        tokio::select! {
            _ = stop.changed() => return,
            result = work => {
                match result {
                    Ok(Ok(_)) => {},
                    Ok(Err(e)) => eprintln!("hoh host: object GC retained objects: {e}"),
                    Err(e) => eprintln!("hoh host: object GC worker: {e}"),
                }
                hooks.object_gc_finished();
            }
        }
        loop {
            if *stop.borrow() {
                return;
            }
            let remaining = next.duration_since(clock.now()).unwrap_or_default();
            if remaining.is_zero() {
                break;
            }
            // The clock seam controls scheduling as well as orphan age. Product's clock advances monotonically.
            tokio::select! {
                _ = stop.changed() => return,
                _ = tokio::time::sleep(remaining.min(Duration::from_secs(1))) => {},
            }
        }
    }
}
