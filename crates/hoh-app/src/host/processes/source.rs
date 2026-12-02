//! The host's live source of the other owners' roots (DC-FLAKE35, docs/adr/ADR-021.md decision 8d, "各条路径";
//! DCF35R-300, -607): this process's spawn ledger as it is now (hoh-core's lock), and the project's STARTING and
//! RUNNING attempts with a recorded leader and their launcher records, read from the store when a pass first needs
//! them. Read through the host's readers (`Shared.readers`, a new one when none is free, as `http::read`), or, for the
//! reconcile at the start, before they exist, through a reader of its own. A read that fails gives `None`: that pass
//! does without (b1) or (b2).

use std::sync::{Arc, Mutex, PoisonError};

use hoh_core::lifecycle::AttemptState;
use hoh_core::persistence::Reader;

use super::super::http::Shared;
use super::lineage::{Identity, Launcher, Leader, LineageSource, Registered};

/// Where the store is read.
enum Readers {
    /// The host's readers.
    Shared(Arc<Shared>),
    /// One reader of its own (the reconcile at the start).
    Own(Mutex<Reader>),
}

/// The live source of a host.
pub(in crate::host) struct HostSource {
    readers: Readers,
}

impl HostSource {
    /// Through the host's readers.
    pub(in crate::host) fn of(shared: &Arc<Shared>) -> Arc<dyn LineageSource> {
        Arc::new(HostSource {
            readers: Readers::Shared(shared.clone()),
        })
    }

    /// Through `reader`, its own (DCF35R-607).
    pub(in crate::host) fn reading(reader: Reader) -> Arc<dyn LineageSource> {
        Arc::new(HostSource {
            readers: Readers::Own(Mutex::new(reader)),
        })
    }

    fn read<T>(&self, f: impl FnOnce(&Reader) -> Option<T>) -> Option<T> {
        match &self.readers {
            Readers::Own(reader) => f(&reader.lock().unwrap_or_else(PoisonError::into_inner)),
            Readers::Shared(shared) => {
                let pooled = shared
                    .readers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop();
                let reader = match pooled {
                    Some(reader) => reader,
                    None => shared.store.reader().ok()?,
                };
                let found = f(&reader);
                shared
                    .readers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(reader);
                found
            }
        }
    }
}

impl LineageSource for HostSource {
    fn registrations(&self) -> Option<Vec<Registered>> {
        Some(
            hoh_core::spawn::registrations()
                .into_iter()
                .map(|r| Registered {
                    pid: r.pid,
                    start: r.start,
                    owner: r.owner,
                })
                .collect(),
        )
    }

    fn leaders(&self) -> Option<Vec<Leader>> {
        self.read(|reader| {
            let mut leaders = Vec::new();
            for id in reader.live_attempts().ok()? {
                let Some(row) = reader.attempt(&id).ok()? else {
                    continue;
                };
                if !matches!(row.state, AttemptState::Starting | AttemptState::Running) {
                    continue;
                }
                let (Some(pid), Some(boot_id), Some(start)) = (
                    row.pid.and_then(|p| u32::try_from(p).ok()),
                    row.boot_id,
                    row.process_start_id.and_then(|s| s.parse::<u64>().ok()),
                ) else {
                    continue;
                };
                let launcher = Launcher::of(
                    reader.attempt_event("attempt.tracking", &id).ok()?.as_ref(),
                )
                .map(|l| Identity {
                    pid: l.pid,
                    start: l.start,
                    boot_id: l.boot_id,
                });
                leaders.push(Leader {
                    attempt_id: id,
                    pid,
                    start,
                    boot_id,
                    launcher,
                });
            }
            Some(leaders)
        })
    }
}
