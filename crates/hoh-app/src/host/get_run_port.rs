//! ADR-044 D5: the request's single projection capability (TCB, pinned by G5).
use super::http::{Shared, read, store_error};
use axum::extract::FromRef;
use axum::response::Response;
use hoh_core::persistence::RunProjection;
use serde_json::Value;
use std::sync::Arc;

pub(super) struct GetRunPort {
    shared: Arc<Shared>,
}

pub(super) enum GetRunRead {
    Found {
        projection: Box<RunProjection>,
        proof_held: Value,
    },
    Missing,
    Refused(Response),
}

impl FromRef<Arc<Shared>> for GetRunPort {
    fn from_ref(shared: &Arc<Shared>) -> Self {
        Self {
            shared: Arc::clone(shared),
        }
    }
}

impl GetRunPort {
    pub(super) async fn projection(self, run_id: String) -> GetRunRead {
        let wanted = run_id.clone();
        match read(&self.shared, move |r| r.run_projection(&wanted)).await {
            Ok(Some(projection)) => {
                let (_, _, _, _, _, _, _, _, _, _, _, _, _, live, _, _, _, _) = &projection;
                // The projection determines which held proofs still belong to a live attempt at H.
                // This book is in memory; consulting it does not perform another database read.
                let proof_held = self
                    .shared
                    .held
                    .of_run(&run_id, |attempt| live.iter().any(|id| id == attempt));
                GetRunRead::Found {
                    projection: Box::new(projection),
                    proof_held,
                }
            }
            Ok(None) => GetRunRead::Missing,
            Err(e) => GetRunRead::Refused(store_error(&self.shared, &run_id, e).await),
        }
    }
}
