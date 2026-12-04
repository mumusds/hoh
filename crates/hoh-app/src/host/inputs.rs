//! Durable role input routing, isolated from control so a slow turn cannot hold pause/cancel.
use super::{
    control::Inflight,
    http::Shared,
    runner::{Executor, TickError, no_run},
};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use hoh_core::delivery::{Clock, DeliveryError, Dispatcher, Transport};
use hoh_core::persistence::{
    ChangeInput, InputOutcome, InputRouting, InputRow, OutboxRow, PersistError, SpecAction,
    SpecRequest,
};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::sync::watch;

pub(super) async fn run(
    shared: Arc<Shared>,
    clock: Arc<dyn Clock>,
    executor: Option<Arc<dyn Executor>>,
    inflight: Inflight,
    mut stop: watch::Receiver<bool>,
    max_attempts: i64,
) {
    let mut watermark = shared.store.watermark();
    let transport = HostTransport {
        shared: &shared,
        clock: clock.as_ref(),
        executor: executor.as_deref(),
        inflight: &inflight,
    };
    let mut deliveries: FuturesUnordered<BoxFuture<'_, (String, Result<(), TickError>)>> =
        FuturesUnordered::new();
    let mut active = BTreeSet::new();
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            biased;
            _=stop.changed()=>break,
            Some((role, outcome))=deliveries.next(), if !deliveries.is_empty()=> {
                active.remove(&role);
                if let Err(e)=outcome {eprintln!("hoh host: input delivery ({role}): {e}");}
                continue;
            },
            changed=watermark.changed()=>{if changed.is_err(){break;}},
            _=poll.tick()=>{}
        }
        let roles = tokio::select! {
            biased;
            _=stop.changed()=>break,
            result=async {
                no_run(shared.store.settle_ended_inputs(&shared.project_id).await)?;
                no_run(no_run(shared.store.reader())?.input_roles(&shared.project_id))
            }=>match result {
                Ok(roles)=>roles,
                Err(e)=>{eprintln!("hoh host: input delivery: {e}");continue;}
            },
        };
        for role in roles {
            // One serial dispatcher per role; a bounded set of borrowed futures, owned by this loop.
            // No detached deliveries survive shutdown. Claim/start/settle and their generation fences stay intact.
            if active.len() == 32 {
                break;
            }
            if !active.insert(role.clone()) {
                continue;
            }
            let transport = &transport;
            let store = &shared.store;
            let clock = clock.as_ref();
            deliveries.push(
                async move {
                    let result = no_run(
                        Dispatcher {
                            store,
                            clock,
                            transport,
                            roles: vec![role.clone()],
                            max_attempts,
                            batch: 32,
                        }
                        .tick()
                        .await,
                    )
                    .map(drop);
                    (role, result)
                }
                .boxed(),
            );
        }
    }
}
fn delivery_error(error: PersistError) -> DeliveryError {
    match error {
        PersistError::Held { run, state } => DeliveryError::Held { run, state },
        PersistError::KeyReuse(_) => DeliveryError::KeyReuse,
        PersistError::FirstInputPending => DeliveryError::Deferred,
        other => DeliveryError::Lost(other.to_string()),
    }
}
struct HostTransport<'a> {
    shared: &'a Arc<Shared>,
    clock: &'a dyn Clock,
    executor: Option<&'a dyn Executor>,
    inflight: &'a Inflight,
}
/// How a steer's text is handed to the attempt (AC-015-03): as itself, as the reference of its file, or not at
/// all (the file could not be made: the input is rejected by that reason).
enum Handed {
    Inline,
    File(super::input_transport::InputFile),
    Reject(String),
}

impl HostTransport<'_> {
    /// The text of `row`'s input as attempt `work` is to get it: inline, to a file (written and read back), or
    /// refused; `Deferred` when the store's low-space preflight kept it QUEUED.
    async fn handed(
        &self,
        row: &OutboxRow,
        work: &super::runner::Work,
    ) -> Result<Handed, DeliveryError> {
        let store = &self.shared.store;
        let text = store
            .reader()
            .map_err(delivery_error)?
            .input(&row.message_id)
            .map_err(delivery_error)?
            .and_then(|input| input.payload["text"].as_str().map(str::to_owned));
        let Some(text) = text else {
            // Nothing to carry: the reservation's own answer decides (it is not a steer of this text).
            return Ok(Handed::Inline);
        };
        use super::input_transport::{Refused, Sent};
        let sent = super::input_transport::send(
            store,
            &self.shared.root,
            &work.attempt_id,
            super::input_transport::plan(work.assignment.agent.as_deref(), &text),
            &row.message_id,
            &text,
        )
        .await;
        Ok(match sent {
            Ok(Sent::Inline) => Handed::Inline,
            Ok(Sent::Deferred) => return Err(DeliveryError::Deferred),
            Ok(Sent::File {
                reference,
                path,
                bytes,
                sha256,
            }) => Handed::File(super::input_transport::InputFile {
                reference,
                path,
                bytes,
                sha256,
            }),
            // The preflight itself, or the file's write, failed: nothing was decided, the delivery is tried again.
            Err(Refused::Store(e)) => {
                return Err(DeliveryError::Lost(format!(
                    "its input file's preflight: {e}"
                )));
            }
            Err(Refused::Write { path, error }) => {
                return Err(DeliveryError::Lost(format!(
                    "its input file {} could not be written: {error}",
                    path.display()
                )));
            }
            // The file cannot be read back, is not the text's, or cannot be named in 16 KiB: rejected by name.
            Err(refused) => Handed::Reject(refused.reason()),
        })
    }

    /// `file` read back once more right before its reference is sent; a debug-only hook runs before the read.
    fn rechecked(&self, file: &super::input_transport::InputFile) -> Result<(), String> {
        #[cfg(debug_assertions)]
        if let Some(hook) = self
            .shared
            .input_file_before_verify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            hook(&file.path);
        }
        super::input_transport::verify(file).map_err(|refused| refused.reason())
    }
}

impl Transport for HostTransport<'_> {
    fn inputs_only(&self) -> bool {
        true
    }
    async fn deliver(&self, row: &OutboxRow) -> Result<String, DeliveryError> {
        let store = &self.shared.store;
        let reply = if row.recipient_role == "runtime" && row.payload["kind"] == "CHANGE" {
            propose_change(self.shared, row).await?
        } else if row.recipient_role == "commander" {
            store
                .consume_input(row.clone(), self.clock.now())
                .await
                .map_err(delivery_error)?
                .ok_or(DeliveryError::Deferred)?
        } else {
            let works = self
                .inflight
                .lock()
                .map_err(|_| DeliveryError::Lost("inflight lock poisoned".into()))?
                .values()
                .filter(|e| {
                    Some(&e.work.run_id) == row.run_id.as_ref()
                        && e.work.role == row.recipient_role
                        && e.work.assignment.role_epoch == row.role_epoch
                })
                .map(|e| e.work.clone())
                .collect::<Vec<_>>();
            let work = if works.len() == 1 {
                works.first().filter(|w| {
                    w.assignment
                        .session_capabilities
                        .as_ref()
                        .is_some_and(|c| c["mid_turn_steer"] == true)
                })
            } else {
                None
            };
            // The text goes to the attempt inline or to a file in its readable root (AC-015-03), decided before the
            // reservation: the store's low-space preflight runs first, so a deferred input is still unreserved.
            let handed = match work.as_ref() {
                Some(work) => self.handed(row, work).await?,
                None => Handed::Inline,
            };
            let staged = store
                .route_input(InputRouting::Stage {
                    row: row.clone(),
                    attempt: work.map(|w| w.attempt_id.clone()),
                    now: self.clock.now(),
                })
                .await
                .map_err(delivery_error)?;
            if let Some(reply) = staged.reply {
                reply
            } else if let (Some(input), Some(work), Some(executor)) =
                (staged.steer, work, self.executor)
            {
                use hoh_agents::codex::SteerReceipt;
                // The file's last check is after the reservation and before the send: a file that cannot be read
                // back, or is not the text's, rejects the input by name (nothing is sent, nothing truncated).
                let sent = match handed {
                    Handed::Reject(reason) => Err(reason),
                    Handed::Inline => Ok(input.clone()),
                    Handed::File(file) => match self.rechecked(&file) {
                        Ok(()) => Ok(InputRow {
                            payload: json!({"text": file.reference}),
                            ..input.clone()
                        }),
                        Err(reason) => Err(reason),
                    },
                };
                let outcome = match sent {
                    Err(reason) => InputOutcome::Rejected(reason),
                    Ok(input) => match tokio::time::timeout(
                        Duration::from_secs(10),
                        executor.steer(work, &input),
                    )
                    .await
                    {
                        Ok(Ok(SteerReceipt::Delivered { .. })) => InputOutcome::Delivered,
                        Ok(Ok(SteerReceipt::NotNow | SteerReceipt::CapabilityUnsupported)) => {
                            InputOutcome::NextAttempt
                        }
                        Ok(Ok(SteerReceipt::Rejected { reason })) => InputOutcome::Rejected(reason),
                        _ => InputOutcome::Rejected("UNKNOWN_DELIVERY".into()),
                    },
                };
                // The agent was handed the input: its outcome is recorded even past a DB_BUSY (DC-FLK14b addendum).
                let finish = InputRouting::Finish {
                    input_id: input.input_id,
                    attempt: work.attempt_id.clone(),
                    outcome,
                };
                store
                    .lasting(|| store.route_input(finish.clone()), || {})
                    .await
                    .map_err(delivery_error)?
                    .reply
                    .ok_or(DeliveryError::Deferred)?
            } else {
                return Err(DeliveryError::Deferred);
            }
        };
        let hooks = self.shared.hooks.clone();
        let id = row.message_id.clone();
        super::begun::spawn_blocking(move || hooks.input_delivered(&id))
            .await
            .map_err(|e| DeliveryError::Lost(e.to_string()))?;
        Ok(reply)
    }
}

async fn propose_change(shared: &Arc<Shared>, row: &OutboxRow) -> Result<String, DeliveryError> {
    let input = shared
        .store
        .reader()
        .map_err(delivery_error)?
        .input(&row.message_id)
        .map_err(delivery_error)?
        .ok_or_else(|| DeliveryError::Lost("missing CHANGE input".into()))?;
    let request = if input.state == hoh_core::lifecycle::InputState::Queued {
        let root = shared.root.clone();
        let files = super::begun::spawn_blocking(move || super::spec::files(&root))
            .await
            .map_err(|e| DeliveryError::Lost(e.to_string()))?;
        let files = files.and_then(|files| {
            hoh_core::specindex::generate_index(&files.sources)
                .map(|index| (files, index.sha256()))
                .map_err(Into::into)
        });
        let (files, digest) = match files {
            Ok((files, digest)) => (Ok(files), digest),
            Err(error) => (Err(error), String::new()),
        };
        Some(SpecRequest {
            origin: hoh_core::origin::Origin::Unknown,
            action: SpecAction::Propose(hoh_core::protocol::ProposeSpecChange {
                reason: input.payload["text"]
                    .as_str()
                    .ok_or_else(|| DeliveryError::Lost("CHANGE has no text".into()))?
                    .to_owned(),
                spec_sha256: digest,
            }),
            files,
        })
    } else {
        None
    };
    let prepared = shared
        .store
        .change_input(ChangeInput::Prepare {
            row: row.clone(),
            request,
        })
        .await
        .map_err(delivery_error)?;
    if let Some(reply) = prepared.reply {
        return Ok(reply);
    }
    let snapshot = prepared
        .publication
        .ok_or_else(|| DeliveryError::Lost("CHANGE has no publication".into()))?;
    let root = shared.root.clone();
    super::begun::spawn_blocking(move || super::spec::publish(&root, &snapshot))
        .await
        .map_err(|e| DeliveryError::Lost(e.to_string()))?
        .map_err(DeliveryError::Lost)?;
    shared
        .store
        .change_input(ChangeInput::Published { row: row.clone() })
        .await
        .map_err(delivery_error)?
        .reply
        .ok_or_else(|| DeliveryError::Lost("CHANGE has no receipt".into()))
}
